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

setup_log() { find "$WINEPREFIX/drive_c/users" -name setup.log | head -n 1; }
# The Desktop app is off by default for a silent setup, and a silent /UPDATE keeps that.
test ! -e "$installed/bin/kotoyose-desktop.exe"
test ! -e "$installed/bin/WebView2Loader.dll"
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
# A silent reinstall without /DESKTOP keeps an installed window.
wine "$installer" /S
wineserver -w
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
x86_64-w64-mingw32-gcc -Os -s -Wall -Wextra -municode "$root/child-app/installer/stop_child.c" -o "$scratch/stop-child.exe" -ladvapi32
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
test -z "$(desktop_lnk)"
! wine reg query "$arp" >/dev/null 2>&1

# /DESKTOP=0 takes an installed window out: files in the current and the previous version folder, the
# shortcut, and the recorded choice.
wine "$installer" /S /DESKTOP=1 "/D=$install_dir"
wineserver -w
wine "$installer" /S /UPDATE
wineserver -w
updated=$(find "$install_root" -mindepth 1 -maxdepth 1 -type d -name "$version-*" | head -n 1)
test -f "$updated/bin/kotoyose-desktop.exe"
wine "$installer" /S /DESKTOP=0
wineserver -w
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
rm -rf -- "$WINEPREFIX/drive_c/KotoyoseChildTest2"
# The drive root is never an install target. Wine does not surface the exit code reliably.
wine "$installer" /S '/D=C:\.' || true
wineserver -w
test ! -e "$WINEPREFIX/drive_c/$version"
