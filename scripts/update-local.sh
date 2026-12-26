#!/usr/bin/env bash
#
# scripts/update-local.sh
#
# この作業ツリーの Host をビルドし、この機械で動いている Host の実行ファイルと入れ替える (リリース前の試用)。
# 再起動はしない。Settings › Updates の `Restart` (または `Restart when chats finish`) を押すと、動いている会話を待ってから切り替わる。
#
#   ./scripts/update-local.sh              ビルドして入れ替える
#   ./scripts/update-local.sh --rollback   最初に入れ替える前の実行ファイルへ戻す
#
# 入れ替える先は harness.service か kotoyose.service (system / user) の ExecStart。違うときは KOTOYOSE_EXECUTABLE で指す。
#
set -euo pipefail

root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)

service_executable() {
    local scope unit path
    for scope in --system --user; do
        for unit in harness.service kotoyose.service; do
            path=$(systemctl "$scope" show "$unit" -p ExecStart --value 2>/dev/null | sed -n 's/^{ path=\([^ ;]*\) ;.*/\1/p')
            if [[ -n "$path" ]]; then
                echo "$path"
                return
            fi
        done
    done
}

hash_of() { sha256sum "$1" | cut -d ' ' -f 1; }

# 動いているファイルには書き込めないので、隣に置いてから名前を差し替える。
replace() {
    install -m 755 "$1" "$2.local.tmp"
    mv -f -- "$2.local.tmp" "$2"
}

# 空のホームで起動し、応答するかを見る。起動できないものを本番の場所へ置かない。
check_starts() {
    local home port pid i ok=1
    home=$(mktemp -d)
    port=$(python3 -c 'import socket; s = socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1])')
    (cd "$home" && exec env -i HOME="$home" PATH="$PATH" HOST=127.0.0.1 PORT="$port" KOTOYOSE_STORAGE=memory \
        KOTOYOSE_CHILD_UPDATES_FETCH=off "$1" >"$home/log" 2>&1) &
    pid=$!
    for ((i = 0; i < 40; i++)); do
        if curl -fsS --max-time 2 "http://127.0.0.1:$port/health" >/dev/null 2>&1; then
            ok=0
            break
        fi
        kill -0 "$pid" 2>/dev/null || break
        sleep 0.5
    done
    if ((ok != 0)); then tail -n 20 "$home/log" >&2; fi
    kill "$pid" 2>/dev/null || true
    wait "$pid" 2>/dev/null || true
    rm -rf -- "$home"
    return "$ok"
}

rollback=false
case "${1:-}" in
    "") ;;
    --rollback) rollback=true ;;
    *) echo "Usage: $0 [--rollback]" >&2; exit 2 ;;
esac

executable=${KOTOYOSE_EXECUTABLE:-$(service_executable)}
if [[ -z "$executable" || ! -f "$executable" ]]; then
    echo "動いている Host の実行ファイルが見つかりません。KOTOYOSE_EXECUTABLE で場所を指定してください。" >&2
    exit 1
fi
before=$executable.before-local
marker=$executable.local-build
next='Settings › Updates の `Restart` (または `Restart when chats finish`) を押すと切り替わります。'

if $rollback; then
    if [[ ! -f "$before" ]]; then
        echo "戻すための控え ($before) がありません。" >&2
        exit 1
    fi
    if [[ ! -f "$marker" || "$(cat "$marker")" != "$(hash_of "$executable")" ]]; then
        echo "今の実行ファイルは手元のビルドではありません (更新済みなど)。戻していません。" >&2
        exit 1
    fi
    replace "$before" "$executable"
    rm -f -- "$marker" "$before"
    echo "入れ替える前の実行ファイルに戻しました: $executable"
    echo "$next"
    exit 0
fi

cargo=${CARGO:-$HOME/.cargo/bin/cargo}
[[ -x "$cargo" ]] || cargo=cargo
built=${KOTOYOSE_BUILT:-}
if [[ -z "$built" ]]; then
    (cd "$root" && "$cargo" build --locked --release -p kotoyose-server)
    built=$root/target/release/kotoyose-server
fi
built=$(realpath "$built")
if [[ "$built" == "$(realpath "$executable")" ]]; then
    echo "この作業ツリーのビルド先が、動いている Host の実行ファイルです。別の作業ツリーで実行してください。" >&2
    exit 1
fi
if ! check_starts "$built"; then
    echo "ビルドした Host が起動しませんでした。入れ替えていません。" >&2
    exit 1
fi

# 控えるのは、手元のビルドでないものだけ。続けて試しても、戻る先は最初の版のまま変わらない。
if [[ ! -f "$before" || ! -f "$marker" || "$(cat "$marker")" != "$(hash_of "$executable")" ]]; then
    cp -p -- "$executable" "$before"
fi
hash_of "$built" > "$marker"
replace "$built" "$executable"
echo "入れ替えました: $executable ($(git -C "$root" rev-parse --short HEAD))"
echo "$next 戻すときは $0 --rollback です。"
