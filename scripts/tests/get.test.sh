#!/usr/bin/env bash
#
# scripts/tests/get.test.sh
#
# get.sh の試験。curl・systemctl・loginctl・timeout は偽物に差し替え、HOME は使い捨てにするので、
# ネットワークも、この機械の systemd も触らない。

set -uo pipefail

SCRIPT=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)/get.sh
TMP=$(mktemp -d)
trap 'rm -rf "$TMP"' EXIT
failures=0

check() {
  local name=$1
  shift
  if "$@"; then
    echo "ok   - $name"
  else
    echo "FAIL - $name"
    sed 's/^/  | /' "$TMP/output" 2>/dev/null
    failures=$((failures + 1))
  fi
}
says() { grep -qF -- "$1" "$TMP/output"; }
called() { grep -qF -- "$1" "$TMP/calls"; }
not() { ! "$@"; }

# --- 偽のコマンド ---
mkdir -p "$TMP/fake" "$TMP/release"
cat > "$TMP/fake/curl" <<'FAKE'
#!/usr/bin/env bash
out="" url="" effective=false
while [[ $# -gt 0 ]]; do
  case $1 in
    -o) out=$2; shift ;;
    -w) effective=true; shift ;;
    --proto | --retry | --connect-timeout | --max-time) shift ;;
    http*) url=$1 ;;
  esac
  shift
done
echo "curl $url" >> "$FAKE_ROOT/calls"
if $effective; then printf 'https://github.com/waigoma-labs/kotoyose/releases/tag/v9.8.7'; exit; fi
if [[ $url == http://127.0.0.1:*/health ]]; then exit "${FAKE_HEALTH:-0}"; fi
[[ -f $FAKE_ROOT/release/${url##*/} ]] || exit 22
cp "$FAKE_ROOT/release/${url##*/}" "$out"
FAKE
cat > "$TMP/fake/systemctl" <<'FAKE'
#!/usr/bin/env bash
echo "systemctl $*" >> "$FAKE_ROOT/calls"
case "$*" in
  *show-environment*) exit "${FAKE_NO_SYSTEMD:-0}" ;;
  *is-active*) exit "${FAKE_INACTIVE:-1}" ;;
esac
FAKE
cat > "$TMP/fake/loginctl" <<'FAKE'
#!/usr/bin/env bash
echo "loginctl $*" >> "$FAKE_ROOT/calls"
[[ $1 == show-user ]] && { echo no; exit; }
exit "${FAKE_NO_LINGER:-0}"
FAKE
printf '#!/bin/sh\nexit 0\n' > "$TMP/fake/sleep"
chmod +x "$TMP/fake/"*

# --- 偽のパッケージ ---
pack() { # <folder>
  tar -C "$TMP/build" -czf "$TMP/release/$1-linux-x64.tar.gz" "$1"
  (cd "$TMP/release" && sha256sum "$1-linux-x64.tar.gz" > "$1-linux-x64.tar.gz.sha256")
}
host=$TMP/build/kotoyose-9.8.7
mkdir -p "$host/bin" "$host/licenses"
echo server > "$host/bin/kotoyose-server"
echo cli > "$host/bin/kotoyose-cli"
echo license > "$host/LICENSE"
pack kotoyose-9.8.7
child=$TMP/build/kotoyose-child-9.8.7
mkdir -p "$child"
cat > "$child/install.sh" <<'FAKE'
#!/bin/sh
echo "install.sh $*" >> "$FAKE_ROOT/calls"
mkdir -p "$HOME/.local/bin"
cat > "$HOME/.local/bin/kotoyose-child-app" <<'APP'
#!/bin/sh
echo "app $* home=${KOTOYOSE_CHILD_HOME:-default}" >> "$FAKE_ROOT/calls"
exit "${FAKE_ENROLL:-0}"
APP
chmod +x "$HOME/.local/bin/kotoyose-child-app"
FAKE
chmod +x "$child/install.sh"
pack kotoyose-child-9.8.7

fresh() { rm -rf "$TMP/user"; mkdir "$TMP/user"; }
# run [VAR=value …] -- <get.sh の引数> : 配布時と同じく標準入力から読ませる。
run() {
  local vars=()
  while [[ $1 != -- ]]; do vars+=("$1"); shift; done
  shift
  : > "$TMP/calls"
  env HOME="$TMP/user" FAKE_ROOT="$TMP" PATH="$TMP/fake:$PATH" "${vars[@]}" \
    bash -s -- "$@" < "$SCRIPT" > "$TMP/output" 2>&1
}

# 空いているポートを使う。8000 は開発機で使用中のことがある。
PORT=$(python3 -c 'import socket; s = socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1])')

# --- Host ---
fresh
check "引数が無ければ、最新版の Host を入れて起動する" run -- --port "$PORT"
unit=$TMP/user/.config/systemd/user/kotoyose.service
check "最新版を問い合わせて、その版を取得する" called "/v9.8.7/kotoyose-9.8.7-linux-x64.tar.gz"
check "サーバーを置く" test -x "$TMP/user/.local/lib/kotoyose/bin/kotoyose-server"
check "ポートを env に書く" grep -qx "PORT=$PORT" "$TMP/user/.config/kotoyose/env"
check "env は本人だけが読める" test "$(stat -c %a "$TMP/user/.config/kotoyose/env")" = 600
password=$(sed -n 's/^KOTOYOSE_TOKEN=//p' "$TMP/user/.config/kotoyose/env")
check "Console のパスワードを作って示す" eval '[[ $password =~ ^[0-9a-f]{32}$ ]] && says "Password: $password"'
check "示したユーザー名でログインできるように設定する" eval 'says "User name: admin" && grep -qx "KOTOYOSE_BASIC_USER=admin" "$TMP/user/.config/kotoyose/env"'
check "後から入れる AI CLI の場所も PATH に足す" grep -q "^Environment=\"PATH=.*:$TMP/user/.local/bin\"" "$unit"
check "入れたときの PATH をサービスへ渡す" grep -qF "Environment=\"PATH=$TMP/fake:" "$unit"
check "サービスを起動する" called "systemctl --user restart kotoyose.service"
check "開く URL を示す" says "http://localhost:$PORT/admin/ui"
check "作業用のフォルダを残さない" test -z "$(ls -A "$TMP/user/.cache")"

echo 'KOTOYOSE_CHILD_PORT=8443' >> "$TMP/user/.config/kotoyose/env"
check "動いている Host へ入れ直せる" run FAKE_INACTIVE=0 -- host
check "動いている Host を勝手に再起動しない" not called "restart kotoyose.service"
check "入れ直してもパスワードは変えない" grep -qx "KOTOYOSE_TOKEN=$password" "$TMP/user/.config/kotoyose/env"
check "書き足した設定を残す" grep -qx "KOTOYOSE_CHILD_PORT=8443" "$TMP/user/.config/kotoyose/env"
check "決まっているポートと違う指定は断る" not run -- --port 1
check "手で作った unit は上書きしない" eval 'echo "[Unit]" > "$unit"; ! run -- host && says "was not made by this installer"'

fresh
check "systemd が無ければ、起動の仕方を示す" run FAKE_NO_SYSTEMD=1 -- host --port "$PORT"
check "起動の行を出す" says ". ./env && set +a && ~/.local/lib/kotoyose/bin/kotoyose-server"
check "unit は作らない" test ! -e "$unit"
fresh
check "起動しなければ失敗にする" eval '! run FAKE_HEALTH=7 -- host --port "$PORT" && says "did not start"'
fresh
python3 -c 'import socket, sys, time
s = socket.socket(); s.bind(("127.0.0.1", 0)); s.listen(); print(s.getsockname()[1], flush=True); time.sleep(60)' > "$TMP/busy" &
busy=$!
while [[ ! -s $TMP/busy ]]; do sleep 0.1; done
check "使用中のポートでは、何も入れずに止める" eval '! run -- --port "$(cat "$TMP/busy")" && says "already in use" && [[ ! -e $TMP/user/.local ]]'
kill "$busy"

# --- Child ---
fresh
check "Child を入れて登録する" run KOTOYOSE_CHILD_HOME=/srv/elsewhere -- child --version 9.8.7 --enroll kyc1.code --name lab-1
check "版を指定したら最新版を問い合わせない" not called "releases/latest"
check "常駐として入れる" called "install.sh --systemd"
check "サービスと同じ場所へ登録する" called "app enroll kyc1.code --name lab-1 home=default"
check "登録の後に起動する" test "$(tail -n 3 "$TMP/calls" | head -n 1)" = "systemctl --user restart kotoyose-child.service"
check "ログアウト後も動くようにする" called "enable-linger"
check "常駐を許可できなければ、実行する行を示す" eval 'run FAKE_NO_LINGER=1 -- child --enroll c --name n && says "sudo loginctl enable-linger"'
fresh
check "登録に失敗したら、入れたことと次の操作を示す" eval '! run FAKE_ENROLL=1 -- child --enroll c --name n && says "Issue a new code"'
fresh
check "コードが無ければ登録しない" eval 'run -- child && ! called "app enroll" && says "Issue a code"'

# --- 断るもの ---
fresh
check "名前の無い登録は断る" eval '! run -- child --enroll c && says "--name"'
check "値の無い指定は断る" not run -- child --enroll
check "知らない指定は断る" not run -- --wat
check "版の形が違えば断る" not run -- --version ../x
check "無い版は取得で止まる" eval '! run -- --version 1.0.0 --port "$PORT" && says "could not download"'
echo tampered >> "$TMP/release/kotoyose-9.8.7-linux-x64.tar.gz"
check "SHA-256 が合わなければ何も入れない" eval '! run -- --port "$PORT" && says "does not match" && [[ ! -e $TMP/user/.local ]]'
printf '#!/bin/sh\n[ "$1" = -m ] && echo aarch64 || echo Linux\n' > "$TMP/fake/uname"
chmod +x "$TMP/fake/uname"
check "ほかの機種では止める" eval '! run -- host && says "only Linux x64"'

((failures == 0)) || { echo "$failures failed"; exit 1; }
echo "all passed"
