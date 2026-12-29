#!/usr/bin/env bash
# Installs the Host with the Windows installer in a throwaway Wine prefix, without a real model: it starts and is
# supervised, an update moves it to the new version folder, the role can be switched, and the uninstaller takes it out.
set -euo pipefail
[[ $# == 1 && -f $1 ]] || { echo "Usage: $0 path/to/Kotoyose-Setup-<version>.exe" >&2; exit 2; }
installer=$(realpath -- "$1")
root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
version=$(python3 -c 'import sys,tomllib; print(tomllib.load(open(sys.argv[1], "rb"))["workspace"]["package"]["version"])' "$root/Cargo.toml")
port=${PORT:-18932}
scratch=$(mktemp -d)
export WINEPREFIX="$scratch/prefix" WINEDEBUG=-all
# No display: the taskbar icon cannot be shown, and the Host has to run without it.
unset DISPLAY
data=
finish() {
    local status=$?
    if [[ $status != 0 && -n $data ]]; then tail -n 40 "$data/logs/setup.log" "$data/logs/host.log" >&2 || true; fi
    wineserver -k || true
    rm -rf -- "$scratch"
}
trap finish EXIT
mkdir -p "$scratch/host-bin"
printf '#!/bin/sh\nexit 0\n' > "$scratch/host-bin/xdg-open"
chmod +x "$scratch/host-bin/xdg-open"
export PATH="$scratch/host-bin:$PATH" BROWSER="$scratch/host-bin/xdg-open"
wineboot -u

ok() { echo "ok  $1"; }
user=$(find "$WINEPREFIX/drive_c/users" -mindepth 1 -maxdepth 1 -type d ! -name Public)
data="$user/AppData/Local/kotoyose"
install_root="$WINEPREFIX/drive_c/KotoyoseTest"
arp='HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\KotoyoseChild'
run_key='HKCU\Software\Microsoft\Windows\CurrentVersion\Run'
reg_value() { wine reg query "$1" /v "$2" 2>/dev/null | tr -d '\r' | sed -n "s/^ *$2 *REG_[A-Z]* *//p"; }
shortcut() { find "$user" -name "$1" | head -n 1; }
lnk_mentions() {
    python3 -I -c 'import sys
data = open(sys.argv[1], "rb").read().lower()
name = sys.argv[2].lower()
sys.exit(0 if name.encode() in data or name.encode("utf-16-le") in data else 1)' "$(shortcut "$1")" "$2"
}
supervisor() { wine "$(find "$install_root" -name kotoyose-host.exe | head -n 1)" "$@"; }
instance() {
    python3 -I -c 'import json, sys, urllib.request
print(json.load(urllib.request.urlopen(sys.argv[1], timeout=5))["instance"])' "http://127.0.0.1:$port/health" 2>/dev/null
}
# Wait until the Host answers as another process than "$1".
wait_for_host() {
    local now
    for _ in $(seq 120); do
        now=$(instance) && [[ -n $now && $now != "${1:-}" ]] && { echo "$now"; return 0; }
        sleep 0.5
    done
    echo "the Host did not answer" >&2
    return 1
}
post() { send POST "$@"; }
send() {
    curl -fsS -X "$1" -H "origin: http://127.0.0.1:$port" -H 'x-kotoyose-admin: 1' -H 'content-type: application/json' \
        -d "$3" "http://127.0.0.1:$port$2"
}

mkdir -p "$data"
printf 'PORT=%s\r\nKOTOYOSE_CHILD_UPDATES_FETCH=off\r\n' "$port" > "$data/host.env"
! wine "$installer" /S /ROLE=other '/D=C:\KotoyoseTest'
test ! -e "$install_root"
ok 'an unknown role is refused'

wine "$installer" /S /ROLE=host '/D=C:\KotoyoseTest'
first=$(wait_for_host)
bin="$install_root/$version/bin"
test -f "$bin/kotoyose-host.exe"
test -f "$bin/kotoyose-server.exe"
test ! -e "$bin/kotoyose-child-app.exe"
test ! -e "$bin/kotoyose-desktop.exe"
test "$(reg_value "$arp" Role)" = host
test "$(reg_value "$arp" DisplayName)" = Kotoyose
[[ $(reg_value "$run_key" KotoyoseHost) == *"$version\\bin\\kotoyose-host.exe"* ]]
test -z "$(reg_value "$run_key" KotoyoseChild)"
lnk_mentions Kotoyose.lnk kotoyose-host.exe
test -z "$(shortcut 'Kotoyose Child.lnk')"
ok 'the Host is installed and runs'
for _ in $(seq 20); do [[ -n $(reg_value "$arp" HostUrl) ]] && break; sleep 0.5; done
test "$(reg_value "$arp" HostUrl)" = "http://127.0.0.1:$port"
ok 'its address is recorded for the Desktop app'
rc=0; supervisor status || rc=$?
test "$rc" = 1
wine "$bin/kotoyose-host.exe"
test "$(instance)" = "$first"
ok 'a second start changes nothing'

wine taskkill /f /im kotoyose-server.exe > /dev/null
second=$(wait_for_host "$first")
ok 'a Host that stops is started again'
view=$(curl -fsS "http://127.0.0.1:$port/admin/host-update")
[[ $view == *'"supervised":true'* && $view == *'"supported":true'* ]]
post /admin/host-update/restart '{"interrupt":false}'
third=$(wait_for_host "$second")
ok 'it restarts from the Console, and can update itself'

wine "$installer" /S /UPDATE
updated=$(find "$install_root" -mindepth 1 -maxdepth 1 -type d -name "$version-*")
test -f "$updated/bin/kotoyose-server.exe"
test ! -e "$updated/kotoyose-child.pending"
test "$(instance)" = "$third"
ok 'an update is installed beside the running Host'
post /admin/host-update/restart '{"interrupt":false}'
fourth=$(wait_for_host "$third")
grep -F "started C:\\KotoyoseTest\\$(basename -- "$updated")\\bin\\kotoyose-server.exe" "$data/logs/host.log"
[[ $(reg_value "$run_key" KotoyoseHost) == *"$(basename -- "$updated")\\bin\\kotoyose-host.exe"* ]]
lnk_mentions Kotoyose.lnk "$(basename -- "$updated")"
ok 'after the restart the new version runs'
for _ in $(seq 90); do [[ -e $install_root/$version ]] || break; sleep 1; done
test ! -e "$install_root/$version"
test "$(instance)" = "$fourth"
ok 'the old version is removed later'

wine "$installer" /S /ROLE=child
rc=0; instance > /dev/null || rc=$?
test "$rc" != 0
test -f "$bin/kotoyose-child-app.exe"
test ! -e "$bin/kotoyose-server.exe"
test "$(reg_value "$arp" Role)" = child
test -z "$(reg_value "$arp" HostUrl)"
test -z "$(reg_value "$run_key" KotoyoseHost)"
test -n "$(reg_value "$run_key" KotoyoseChild)"
test -z "$(shortcut Kotoyose.lnk)"
test -f "$data/kotoyose.db"
ok 'switching to the Child stops the Host and keeps its data'

wine "$installer" /S /ROLE=host
wait_for_host > /dev/null
test ! -e "$bin/kotoyose-child-app.exe"
test -z "$(reg_value "$run_key" KotoyoseChild)"
test -z "$(shortcut 'Kotoyose Child.lnk')"
wine "$installer" /S
wait_for_host > /dev/null
test "$(reg_value "$arp" Role)" = host
ok 'switching back works, and a reinstall keeps the role'

before=$(instance)
send PUT /admin/password '{"password":"wine \"test\" #1"}' | grep -F '"waiting":true'
post /admin/host-update/restart '{"interrupt":false}'
wait_for_host "$before" > /dev/null
grep -F "PORT=$port" "$data/host.env"
url="http://127.0.0.1:$port/admin/secrets"
test "$(curl -s -o /dev/null -w '%{http_code}' "$url")" = 401
login='admin:wine "test" #1'
curl -fsS -u "$login" "$url" > /dev/null
ok 'a password set in the Console is asked for after the restart, and Secrets work'

wine "$install_root/Uninstall.exe" /S '_?=C:\KotoyoseTest'
rc=0; instance > /dev/null || rc=$?
test "$rc" != 0
test ! -e "$bin"
! wine reg query "$arp" > /dev/null 2>&1
test -z "$(reg_value "$run_key" KotoyoseHost)"
test -z "$(shortcut Kotoyose.lnk)"
test -f "$data/kotoyose.db"
ok 'the uninstaller stops the Host and keeps its data'
