#!/usr/bin/env bash
# Runs the Windows Host in a throwaway Wine prefix with a fake Claude CLI and a fake PowerShell (no real model, no
# network): it starts without HOME, finds a CLI installed with npm, chats, and runs background commands.
set -euo pipefail
[[ $# == 1 && -f $1 ]] || { echo "Usage: $0 path/to/kotoyose-server.exe" >&2; exit 2; }
server=$(realpath -- "$1")
root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
port=${PORT:-18931}
scratch=$(mktemp -d)
export WINEPREFIX="$scratch/prefix" WINEDEBUG=-all
trap 'wineserver -k || true; rm -rf -- "$scratch"' EXIT
unset DISPLAY

rustc --edition 2024 --target x86_64-pc-windows-gnu "$root/scripts/tests/fake_windows_cli.rs" -o "$scratch/fake.exe"
wineboot -u
user=$(find "$WINEPREFIX/drive_c/users" -mindepth 1 -maxdepth 1 -type d ! -name Public)
npm="$user/AppData/Roaming/npm"
mkdir -p "$npm/node_modules/claude/bin" "$WINEPREFIX/drive_c/fakebin" "$user/work/sub"
cp "$scratch/fake.exe" "$npm/node_modules/claude/bin/claude.exe"
cp "$scratch/fake.exe" "$WINEPREFIX/drive_c/fakebin/powershell.exe"
# The shape npm writes. The folder is not on PATH, like in a session that started before npm was installed.
printf '@ECHO off\r\nSETLOCAL\r\nSET dp0=%%~dp0\r\n"%%dp0%%\\node_modules\\claude\\bin\\claude.exe"   %%*\r\n' > "$npm/claude.cmd"

cd "$user"
env -u HOME WINEPATH='C:\fakebin' HOST=127.0.0.1 PORT="$port" KOTOYOSE_CHILD_UPDATES_FETCH=0 \
    wine "$server" > "$scratch/host.log" 2>&1 &
check() { python3 -I "$root/scripts/tests/host_wine.py" "$@" || { tail -n 40 "$scratch/host.log" >&2; exit 1; }; }
check "http://127.0.0.1:$port" "$user"
# However the Host ends, its background commands end with it.
wine taskkill /f /im "$(basename "$server")" > /dev/null
check --stopped
