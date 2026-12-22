#!/usr/bin/env bash
set -euo pipefail
[[ $# == 1 && -f $1 ]] || { echo "Usage: $0 path/to/KotoyoseChild-Setup-<version>.exe" >&2; exit 2; }
# The desktop window stand-in needs a display to create its window, and so does whatever looks for it.
# Wine without a display cannot see those windows. Only those commands get one (xwine below): with a
# display the installed Child would stay up as a tray app, and "wineserver -w" would wait for it.
command -v Xvfb >/dev/null || { echo "Xvfb is required (Ubuntu package: xvfb)." >&2; exit 2; }
unset DISPLAY
installer=$(realpath -- "$1")
root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
version=$(python3 -c 'import sys,tomllib; print(tomllib.load(open(sys.argv[1], "rb"))["workspace"]["package"]["version"])' "$root/Cargo.toml")
scratch=$(mktemp -d)
xvfb_pid=
trap 'WINEPREFIX="$scratch/prefix" wineserver -k || true; [[ -z $xvfb_pid ]] || kill "$xvfb_pid" || true; rm -rf -- "$scratch"' EXIT
export WINEPREFIX="$scratch/prefix" WINEDEBUG=-all
# Setup opens Settings at the end, and Wine hands the URL to the host's xdg-open.
# Record it instead, so the test never launches a browser on the build machine.
mkdir -p "$scratch/host-bin"
printf '#!/bin/sh\nprintf "%%s\\n" "$*" >> "${0%%/*}/opened-urls"\n' > "$scratch/host-bin/xdg-open"
chmod +x "$scratch/host-bin/xdg-open"
export PATH="$scratch/host-bin:$PATH" BROWSER="$scratch/host-bin/xdg-open"
wineboot -u
install_dir='C:\KotoyoseChildTest'
wine "$installer" /S "/D=$install_dir"
installed="$WINEPREFIX/drive_c/KotoyoseChildTest/$version"
test -f "$installed/bin/kotoyose-child-app.exe"
test -f "$installed/bin/kotoyose-child-background.exe"
wine "$installed/bin/kotoyose-child-app.exe" --version | tr -d '\r' | grep -Fx "kotoyose-child-app $version"
uninstaller="$WINEPREFIX/drive_c/KotoyoseChildTest/Uninstall.exe"
test -f "$uninstaller"
install_root="$WINEPREFIX/drive_c/KotoyoseChildTest"
arp='HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\KotoyoseChild'
desktop_lnk() { find "$WINEPREFIX/drive_c/users" -name Kotoyose.lnk | head -n 1; }
desktop_value() { wine reg query "$arp" /v DesktopApp 2>/dev/null | tr -d '\r' | awk '/DesktopApp/ {print $3}'; }
# The launcher at a fixed path, which the Start menu shortcut and start at sign-in point at.
launcher="$install_root/KotoyoseDesktop.exe"
run_key='HKCU\Software\Microsoft\Windows\CurrentVersion\Run'
sign_in_registered() { wine reg query "$run_key" /v KotoyoseDesktop >/dev/null 2>&1; }
# What the setup screen of the Desktop app writes.
register_sign_in() {
    wine reg add "$run_key" /v KotoyoseDesktop /d '"C:\KotoyoseChildTest\KotoyoseDesktop.exe" --sign-in' /f >/dev/null
}
# A shortcut stores its target as ANSI and UTF-16 text, so look for both.
lnk_points_at() {
    python3 -I -c 'import sys
data = open(sys.argv[1], "rb").read().lower()
name = sys.argv[2].lower()
sys.exit(0 if name.encode() in data or name.encode("utf-16-le") in data else 1)' "$(desktop_lnk)" "$1"
}

setup_log() { find "$WINEPREFIX/drive_c/users" -name setup.log | head -n 1; }
# The Desktop app is off by default for a silent setup, and a silent /UPDATE keeps that.
test ! -e "$installed/bin/kotoyose-desktop.exe"
test ! -e "$installed/bin/WebView2Loader.dll"
test ! -e "$launcher"
test -f "$installed/licenses/WebView2-SDK-LICENSE.txt"
test -z "$(desktop_lnk)"
test "$(desktop_value)" = 0x0
# A Child-only setup does not run the desktop close helper.
grep -F 'desktop_stop: skipped (not installed)' "$(setup_log)"
wine "$installer" /S /UPDATE
wineserver -w
updated=$(find "$install_root" -mindepth 1 -maxdepth 1 -type d -name "$version-*" | head -n 1)
test -f "$updated/bin/kotoyose-child-app.exe"
test ! -e "$updated/bin/kotoyose-desktop.exe"
test ! -e "$launcher"
test -z "$(desktop_lnk)"
wine "$uninstaller" /S "_?=$install_dir"
wineserver -w
test ! -f "$installed/bin/kotoyose-child-app.exe"
test ! -e "$updated"
! wine reg query "$arp" >/dev/null 2>&1

# /DESKTOP=1 installs the window, its loader, and a Start menu shortcut.
wine "$installer" /S /DESKTOP=1 "/D=$install_dir"
wineserver -w
test -f "$installed/bin/kotoyose-desktop.exe"
test -f "$installed/bin/WebView2Loader.dll"
test -n "$(desktop_lnk)"
test "$(desktop_value)" = 0x1
test -f "$launcher"
test ! -e "$install_root/KotoyoseDesktop.new.exe"
lnk_points_at 'KotoyoseDesktop.exe'
grep -F 'desktop_shortcut: aumid=' "$(setup_log)"
# Setup never turns on start at sign-in for the Desktop app, and a reinstall or update keeps the owner's choice.
! sign_in_registered
register_sign_in
# A silent reinstall without /DESKTOP keeps an installed window.
wine "$installer" /S
wineserver -w
sign_in_registered
test -f "$launcher"
test -f "$installed/bin/kotoyose-desktop.exe"
test -f "$installed/bin/WebView2Loader.dll"
test -n "$(desktop_lnk)"
test "$(desktop_value)" = 0x1
# /UPDATE carries it over to the new version folder.
wine "$installer" /S /UPDATE
wineserver -w
updated=$(find "$install_root" -mindepth 1 -maxdepth 1 -type d -name "$version-*" | head -n 1)
test -f "$updated/bin/kotoyose-desktop.exe"
test -f "$updated/bin/WebView2Loader.dll"
test -n "$(desktop_lnk)"
test "$(desktop_value)" = 0x1
test -f "$launcher"
test ! -e "$install_root/KotoyoseDesktop.new.exe"
lnk_points_at 'KotoyoseDesktop.exe'
sign_in_registered

# stop-child.exe check-desktop / close-desktop: a window that closes on WM_CLOSE, and one that ignores it.
# The stand-in is installed as <root>\9.9.9\bin\kotoyose-desktop.exe, an older version folder.
cat > "$scratch/stub.c" <<'C'
#include <windows.h>
#include <wchar.h>
static BOOL stubborn;
static const wchar_t *marker;
static LRESULT CALLBACK proc(HWND w, UINT m, WPARAM a, LPARAM b)
{
    if (m == WM_CLOSE && marker) CloseHandle(CreateFileW(marker, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, 0, NULL));
    if (m == WM_CLOSE && !stubborn) { DestroyWindow(w); return 0; }
    if (m == WM_CLOSE) return 0;
    if (m == WM_DESTROY) { PostQuitMessage(0); return 0; }
    return DefWindowProcW(w, m, a, b);
}
int wmain(int argc, wchar_t **argv)
{
    stubborn = argc > 1 && wcscmp(argv[1], L"ignore-close") == 0;
    marker = argc > 2 ? argv[2] : NULL;
    WNDCLASSW c = { .lpfnWndProc = proc, .hInstance = GetModuleHandleW(NULL), .lpszClassName = L"Stub" };
    RegisterClassW(&c);
    CreateWindowW(L"Stub", L"Stub", WS_OVERLAPPEDWINDOW | WS_VISIBLE, 0, 0, 100, 100, NULL, NULL, c.hInstance, NULL);
    MSG msg;
    while (GetMessageW(&msg, NULL, 0, 0) > 0) DispatchMessageW(&msg);
    return 0;
}
C
x86_64-w64-mingw32-gcc -Os -s -municode "$scratch/stub.c" -o "$scratch/stub.exe" -luser32
x86_64-w64-mingw32-gcc -Os -s -Wall -Wextra -municode "$root/child-app/installer/stop_child.c" -o "$scratch/stop-child.exe" \
    -ladvapi32 -lole32 -luuid
mkdir -p "$install_root/9.9.9/bin"
cp "$scratch/stub.exe" "$install_root/9.9.9/bin/kotoyose-desktop.exe"
stub='C:\KotoyoseChildTest\9.9.9\bin\kotoyose-desktop.exe'
# A sibling folder whose name starts with the install root must not match it.
mkdir -p "$WINEPREFIX/drive_c/KotoyoseChildTest2/9.9.9/bin"
cp "$scratch/stub.exe" "$WINEPREFIX/drive_c/KotoyoseChildTest2/9.9.9/bin/kotoyose-desktop.exe"
sibling='C:\KotoyoseChildTest2\9.9.9\bin\kotoyose-desktop.exe'
Xvfb -displayfd 3 -screen 0 1280x1024x24 -nolisten tcp 3>"$scratch/display" &
xvfb_pid=$!
for _ in $(seq 20); do [[ -s $scratch/display ]] && break; sleep 0.5; done
display=:$(tr -d '\n' < "$scratch/display")
xwine() { DISPLAY=$display wine "$@"; }
helper() { xwine "$scratch/stop-child.exe" "$@"; }
# The launcher starts the recorded version's exe with the same arguments. It needs no WebView2Loader.dll beside it.
cat > "$scratch/echo.c" <<'C'
#include <windows.h>
#include <wchar.h>
int wmain(int argc, wchar_t **argv)
{
    wchar_t path[MAX_PATH];
    GetModuleFileNameW(NULL, path, MAX_PATH);
    HANDLE file = CreateFileW(L"C:\\kotoyose-launched.txt", GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, 0, NULL);
    DWORD written;
    WriteFile(file, path, (DWORD)(wcslen(path) * sizeof(wchar_t)), &written, NULL);
    for (int i = 1; i < argc; i++) {
        WriteFile(file, L"|", sizeof(wchar_t), &written, NULL);
        WriteFile(file, argv[i], (DWORD)(wcslen(argv[i]) * sizeof(wchar_t)), &written, NULL);
    }
    CloseHandle(file);
    return 0;
}
C
x86_64-w64-mingw32-gcc -Os -s -municode "$scratch/echo.c" -o "$scratch/echo.exe"
cp "$updated/bin/kotoyose-desktop.exe" "$scratch/real-desktop.exe"
cp "$scratch/echo.exe" "$updated/bin/kotoyose-desktop.exe"
launched="$WINEPREFIX/drive_c/kotoyose-launched.txt"
xwine "$launcher" --setup 'two words'
wineserver -w
test "$(iconv -f UTF-16LE -t UTF-8 "$launched")" = \
    "C:\\KotoyoseChildTest\\$(basename -- "$updated")\\bin\\kotoyose-desktop.exe|--setup|two words"
# Start at sign-in: the flag stays with the launcher.
rm "$launched"
xwine "$launcher" --sign-in
wineserver -w
test "$(iconv -f UTF-16LE -t UTF-8 "$launched")" = \
    "C:\\KotoyoseChildTest\\$(basename -- "$updated")\\bin\\kotoyose-desktop.exe"
# At sign-in a missing app is not reported (an error box would keep this command waiting), and the entry stays.
rm "$updated/bin/kotoyose-desktop.exe"
DISPLAY=$display timeout 60 wine "$launcher" --sign-in
sign_in_registered
cp "$launcher" "$scratch/launcher.exe"
cp "$scratch/real-desktop.exe" "$updated/bin/kotoyose-desktop.exe"
# The AppUserModelID helper accepts a real shortcut and refuses a missing one. Wine only stubs the property
# store, so the saved value cannot be read back here.
helper set-aumid "$(winepath -w "$(desktop_lnk)" | tr -d '\r')" Kotoyose.Desktop
rc=0; helper set-aumid 'C:\no-such.lnk' Kotoyose.Desktop || rc=$?
test "$rc" = 2
# The window checks below need a wineserver that starts with the display.
wineserver -w

running() { wine tasklist 2>/dev/null | tr -d '\r' | grep -c 'kotoyose-desktop.exe' || true; }
wait_running() { for _ in $(seq 20); do [[ $(running) == "$1" ]] && return 0; sleep 1; done; return 1; }
# Nothing is running, or the folder is missing: nothing to close.
helper check-desktop "$install_dir\\."
helper check-desktop 'C:\NoSuchKotoyoseRoot\.'
for mode in close ignore-close; do
    marker="$scratch/closed-$mode"
    xwine "$stub" "$mode" 'Z:'"${marker//\//\\}" &
    stub_pid=$!
    wait_running 1
    rc=0; helper check-desktop "$install_dir\\." || rc=$?
    test "$rc" = 1
    # Another root must not match.
    rc=0; helper check-desktop 'C:\Windows\.' || rc=$?
    test "$rc" = 0
    # A sibling folder whose name starts with the install root is not under it.
    xwine "$sibling" &
    sibling_pid=$!
    wait_running 2
    helper close-desktop "$install_dir\\."
    test -e "$marker"
    wait_running 1
    helper close-desktop 'C:\KotoyoseChildTest2\.'
    wait_running 0
    rc=0; helper check-desktop "$install_dir\\." || rc=$?
    test "$rc" = 0
    wait "$stub_pid" || true
    wait "$sibling_pid" || true
done
# The uninstaller closes a running window before it removes the files.
marker="$scratch/closed-uninstall"
xwine "$stub" close 'Z:'"${marker//\//\\}" &
wait_running 1
xwine "$uninstaller" /S "_?=$install_dir"
wineserver -w
test "$(running)" = 0
test -e "$marker"
test ! -e "$installed/bin/kotoyose-desktop.exe"
test ! -e "$updated"
test ! -e "$install_root/9.9.9"
test ! -e "$launcher"
test -z "$(desktop_lnk)"
! sign_in_registered
! wine reg query "$arp" >/dev/null 2>&1

# /DESKTOP=0 takes an installed window out: files in the current and the previous version folder, the
# shortcut, and the recorded choice.
wine "$installer" /S /DESKTOP=1 "/D=$install_dir"
wineserver -w
wine "$installer" /S /UPDATE
wineserver -w
updated=$(find "$install_root" -mindepth 1 -maxdepth 1 -type d -name "$version-*" | head -n 1)
test -f "$updated/bin/kotoyose-desktop.exe"
register_sign_in
wine "$installer" /S /DESKTOP=0
wineserver -w
test ! -e "$launcher"
! sign_in_registered
test "$(desktop_value)" = 0x0
test -z "$(desktop_lnk)"
test ! -e "$installed/bin/kotoyose-desktop.exe"
test ! -e "$installed/bin/WebView2Loader.dll"
test ! -e "$updated/bin/kotoyose-desktop.exe"
test ! -e "$updated/bin/WebView2Loader.dll"
test -f "$installed/bin/kotoyose-child-app.exe"
wine "$uninstaller" /S "_?=$install_dir"
wineserver -w
! wine reg query "$arp" >/dev/null 2>&1

# An uninstaller that does not know the launcher (2.5.9) leaves it and the Run value behind. The next sign-in
# removes the value and shows nothing.
mkdir -p "$install_root"
cp "$scratch/launcher.exe" "$launcher"
register_sign_in
DISPLAY=$display timeout 60 wine "$launcher" --sign-in
wineserver -w
! sign_in_registered
rm "$launcher"

# The launcher cannot be put in place (a folder has its name): setup and /UPDATE go on, and the Start menu points
# into the version folder.
mkdir -p "$launcher"
wine "$installer" /S /DESKTOP=1 "/D=$install_dir"
wineserver -w
test -f "$installed/bin/kotoyose-desktop.exe"
lnk_points_at "$version\\bin\\kotoyose-desktop.exe"
! lnk_points_at 'KotoyoseDesktop.exe'
test ! -e "$install_root/KotoyoseDesktop.new.exe"
grep -F 'desktop_launcher: missing' "$(setup_log)"
grep -F 'desktop_shortcut: aumid=' "$(setup_log)"
wine "$installer" /S /UPDATE
wineserver -w
updated=$(find "$install_root" -mindepth 1 -maxdepth 1 -type d -name "$version-*" | head -n 1)
test -f "$updated/bin/kotoyose-desktop.exe"
wine reg query "$arp" /v InstalledBuildDirectory | grep -F "$(basename -- "$updated")"
lnk_points_at "$(basename -- "$updated")\\bin\\kotoyose-desktop.exe"
grep -F 'install_section: done' "$(setup_log)"
rmdir "$launcher"
wine "$uninstaller" /S "_?=$install_dir"
wineserver -w
! wine reg query "$arp" >/dev/null 2>&1

# Rollback of /UPDATE after the launcher was replaced. A folder where the Desktop shortcut goes makes it fail.
wine "$installer" /S /DESKTOP=1 "/D=$install_dir"
wineserver -w
shortcut=$(desktop_lnk)
rm "$shortcut"
mkdir "$shortcut"
failed_update() {
    local rc=0
    wine "$installer" /S /UPDATE || rc=$?
    wineserver -w
    test "$rc" != 0
    grep -F 'desktop_shortcut: move_failed' "$(setup_log)"
    # The launcher had been replaced before the failure, so there was something to roll back.
    ! grep -F 'desktop_launcher: replace_failed' "$(setup_log)"
    test ! -e "$install_root/KotoyoseDesktop.new.exe"
    test -z "$(find "$install_root" -mindepth 1 -maxdepth 1 -type d -name "$version-*")"
}
# The earlier launcher comes back.
printf 'previous-launcher' > "$launcher"
failed_update
test "$(cat "$launcher")" = previous-launcher
# Without an earlier one, none is left.
rm "$launcher"
failed_update
test ! -e "$launcher"
# An earlier one that could not be backed up is not deleted: the new one stays.
printf 'unreadable-launcher' > "$launcher"
chmod 200 "$launcher"
failed_update
grep -F 'desktop_launcher: backup_failed' "$(setup_log)"
cmp "$launcher" "$scratch/launcher.exe"
rmdir "$shortcut"
wine "$uninstaller" /S "_?=$install_dir"
wineserver -w
! wine reg query "$arp" >/dev/null 2>&1
rm -rf -- "$WINEPREFIX/drive_c/KotoyoseChildTest2"
# The drive root is never an install target. Wine does not surface the exit code reliably.
wine "$installer" /S '/D=C:\.' || true
wineserver -w
test ! -e "$WINEPREFIX/drive_c/$version"
