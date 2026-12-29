#!/usr/bin/env bash
# Builds the Windows installer. It holds both roles, the Host and the Child, and Setup asks which one this PC gets.
set -euo pipefail

root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
cd "$root"
stage_only=false
if [[ ${1:-} == --stage-only && $# == 1 ]]; then
    stage_only=true
elif [[ $# != 0 ]]; then
    echo "Usage: $0 [--stage-only]" >&2
    exit 2
fi

version=$(python3 -c 'import tomllib; print(tomllib.load(open("Cargo.toml", "rb"))["workspace"]["package"]["version"])')
if [[ ! "$version" =~ ^([0-9]+\.[0-9]+\.[0-9]+)(-[0-9A-Za-z.-]+)?(\+[0-9A-Za-z.-]+)?$ ]]; then
    echo "Unsupported installer version: $version" >&2
    exit 1
fi
file_version=${BASH_REMATCH[1]}.0
export GIT_OPTIONAL_LOCKS=0 GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_SYSTEM=/dev/null
build_id=$(git rev-parse HEAD)
dirty=$(git -c core.fsmonitor=false -c core.excludesFile=/dev/null status --porcelain)
if [[ -n "$dirty" ]]; then build_id+=-dirty-000000000000; fi
export KOTOYOSE_CHILD_BUILD_ID="$build_id"
target=x86_64-pc-windows-gnu
cargo=${CARGO:-$HOME/.cargo/bin/cargo}
if [[ ! -x "$cargo" ]]; then
    cargo=${CARGO:-cargo}
fi

mkdir -p dist
stage=$(mktemp -d "$root/dist/.child-installer.XXXXXX")
keep_stage=false
trap 'if ! $keep_stage; then rm -rf -- "$stage"; fi' EXIT

cargo_target="$root/child-app/target"
build=("$cargo" build --locked --release --target "$target" --target-dir "$cargo_target"
    --config profile.release.strip=true -p kotoyose-child-app -p kotoyose-desktop -p kotoyose-host -p kotoyose-server)
"${build[@]}"
mkdir -p "$stage/bin" "$stage/licenses"
cp "$cargo_target/$target/release/"{kotoyose-child-app,kotoyose-child-background,kotoyose-desktop,kotoyose-desktop-launcher,kotoyose-host,kotoyose-server}.exe \
    "$stage/bin/"
python3 child-app/installer/check_relocations.py "$stage/bin/"*.exe
x86_64-w64-mingw32-gcc -Os -s -Wall -Wextra -Werror -municode \
    child-app/installer/stop_child.c -o "$stage/stop-child.exe" -ladvapi32 -lole32 -luuid
cp LICENSE "$stage/licenses/Kotoyose.txt"
"$cargo" metadata --locked --format-version 1 --filter-platform "$target" --manifest-path child-app/Cargo.toml \
    > "$stage/cargo-metadata.json"
# The desktop window loads WebView2Loader.dll from beside its exe (the gnu target cannot link it statically).
# Take it from the pinned webview2-com-sys crate, not from a build directory that may hold stale copies.
loader=$(python3 -I - "$stage/cargo-metadata.json" <<'PY'
import json, sys
from pathlib import Path
metadata = json.load(open(sys.argv[1], 'rb'))
crates = [p for p in metadata['packages'] if p['name'] == 'webview2-com-sys']
if len(crates) != 1:
    raise SystemExit(f'expected one webview2-com-sys package, found {len(crates)}')
print(Path(crates[0]['manifest_path']).parent / 'x64' / 'WebView2Loader.dll')
PY
)
[[ -f $loader ]] || { echo "Missing WebView2Loader.dll: $loader" >&2; exit 1; }
cp "$loader" "$stage/bin/WebView2Loader.dll"
cp child-app/installer/WebView2-SDK-LICENSE.txt "$stage/licenses/WebView2-SDK-LICENSE.txt"
python3 child-app/installer/rust_licenses.py "$stage" kotoyose-child-app kotoyose-desktop kotoyose-host kotoyose-server

: > "$stage/provider-repairs.nsh"

cp child-app/installer/{setup,strings}.ns[ih] "$stage/"
cp child-app/installer/kotoyose.ico "$stage/kotoyose.ico"
python3 child-app/installer/build_payload.py "$stage"

if [[ -n "$dirty" ]]; then
    build_id=$(python3 child-app/installer/payload_fingerprint.py "$stage" "$build_id" \
        bin licenses stop-child.exe provider-repairs.nsh setup.nsi strings.nsh kotoyose.ico)
fi
if $stage_only; then
    keep_stage=true
    printf 'Installer payload: %s\n' "$stage"
    du -sh "$stage/bin" "$stage/licenses"
    exit 0
fi
if ! command -v makensis >/dev/null; then
    echo 'makensis is required (Ubuntu package: nsis).' >&2
    exit 1
fi

name=Kotoyose-Setup-$version.exe
# -WX: a text that is missing in one language is only a warning otherwise.
makensis -V2 -WX -INPUTCHARSET UTF8 "-DPAYLOAD=$stage" "-DOUTPUT=$stage/$name" \
    "-DPRODUCT_VERSION=$version" "-DFILE_VERSION=$file_version" "-DBUILD_ID=$build_id" "$stage/setup.nsi"
(cd "$stage" && sha256sum "$name" > "$name.sha256")
python3 child-app/installer/package_metadata.py "$stage" "$name" "$version" "$build_id"
mv -- "$stage/$name" "$stage/$name.sha256" "$stage/$name.json" dist/
ls -lh "dist/$name" "dist/$name.sha256" "dist/$name.json"
