#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Headless Wine qualification of the Windows installer (native/narwhal_host_bundle/WINDOWS.md):
#
#   scripts/qualify_windows_installer.sh SETUP_EXE WORK
#
# In a fresh private WINEPREFIX: silent install (with its Start-menu shortcut and .3dm
# association); the installed narwhal-host.exe opens a fixture, draws a circle and saves;
# silent uninstall. Then every file under the prefix
# and every registry key is compared with the snapshot taken before installing: anything
# left behind fails. Runs on the caller's DISPLAY (use a private one). Exit 0 only on pass.
set -euo pipefail
if [[ $# != 2 ]]; then
    echo 'usage: qualify_windows_installer.sh SETUP_EXE WORK' >&2
    exit 2
fi
setup=$(realpath "$1")
mkdir -p "$2"; work=$(realpath "$2")
# winemenubuilder is Wine's mirror of Start-menu shortcuts into the Linux desktop's menus
# (with its own registry bookkeeping); Windows has no such thing, so it is switched off.
export HOME=$work/home WINEPREFIX=$work/wine WINEDEBUG=-all
export WINEDLLOVERRIDES='mscoree,mshtml=;winemenubuilder.exe=d'
rm -rf "$HOME" "$WINEPREFIX" "$work"/{fixture,saved}.3dm
mkdir -p "$HOME"
trap 'wineserver -k 2>/dev/null || true' EXIT
fail() { echo "FAIL: $*" >&2; exit 1; }

# Everything Windows sees: files (path and size) and registry keys with their values.
# Wine's .reg files stamp keys with times; the stamps are dropped. Wine rewrites the
# registry and its own logs on every start, so those files are compared as keys, not bytes.
snapshot() {
    wineserver -w
    (cd "$WINEPREFIX" && find drive_c -printf '%y %s %p\n' |
        sed -e 's/^d [0-9]* /d - /' -e 's/^\([a-z]\) [0-9]* \(.*\.log\)$/\1 - \2/' | sort)
    for hive in system.reg user.reg userdef.reg; do
        sed -e 's/^\(\[.*\]\) [0-9]*$/\1/' -e '/^#time=/d' "$WINEPREFIX/$hive" | sed "s|^|$hive |"
    done
}

wineboot -i >/dev/null 2>&1
# A clean Windows has this key; a fresh Wine prefix does not, and an uninstaller must never
# delete it (it holds every program's entry), so it is created before the snapshot.
wine reg add 'HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall' /f >/dev/null 2>&1
wine cmd /c exit >/dev/null 2>&1   # let Wine finish its first-start registry updates
snapshot | LC_ALL=C sort > "$work/before.txt"
local=$(wine cmd /c echo '%LOCALAPPDATA%' 2>/dev/null | tr -d '\r')
folder=$(winepath -u "$local\\Programs\\Narwhal3D")

wine "$setup" /S || fail "setup exited $?"
wineserver -w
[[ -f $folder/narwhal-host.exe && -f $folder/uninstall.exe ]] || fail "not installed in $folder"
wine reg query 'HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\Narwhal3D' /v UninstallString \
    >/dev/null 2>&1 || fail "no Apps & Features entry"
roaming=$(wine cmd /c echo '%APPDATA%' 2>/dev/null | tr -d '\r')
lnk=$(winepath -u "$roaming\\Microsoft\\Windows\\Start Menu\\Programs\\Narwhal3D.lnk")
[[ -s $lnk ]] || fail "no Start-menu shortcut at $lnk"
# The shortcut's target is stored as UTF-16 text inside the .lnk.
iconv -f UTF-16LE -t UTF-8 "$lnk" 2>/dev/null | tr -d '\0' | grep -aqi 'narwhal-host.exe' \
    || LC_ALL=C grep -aq 'narwhal-host.exe' "$lnk" || fail "the shortcut does not start narwhal-host.exe"
classes='HKCU\Software\Classes'
wine reg query "$classes\.3dm" /ve 2>/dev/null | grep -q 'Narwhal3D.3dm' || fail ".3dm is not associated"
wine reg query "$classes\Narwhal3D.3dm\shell\open\command" /ve 2>/dev/null | tr -d '\r' |
    grep -qiF 'narwhal-host.exe" "%1"' || fail ".3dm does not open with the installed narwhal-host.exe"

# The installed program runs on its own: open, edit, save.
wine "$folder/narwhal-host.exe" --write-fixture "Z:$work/fixture.3dm"
wine "$folder/narwhal-host.exe" "Z:$work/fixture.3dm" --headless --type 'Circle\n' --type '0,0,0\n' \
    --type '5\n' --type "SaveAs Z:$work/saved.3dm"'\n'
[[ -s $work/saved.3dm ]] || fail "installed host did not save"

wine "$folder/uninstall.exe" /S || fail "uninstall exited $?"
wineserver -w
snapshot | LC_ALL=C sort > "$work/after.txt"
# Left behind = present after uninstalling but not before. Lines that only disappeared are
# Wine's own housekeeping (it drops runtime keys on restart); they are shown, not failed.
LC_ALL=C comm -13 "$work/before.txt" "$work/after.txt" > "$work/left-behind.txt"
LC_ALL=C comm -23 "$work/before.txt" "$work/after.txt" > "$work/gone.txt"
[[ -s $work/gone.txt ]] && sed 's/^/note: no longer present: /' "$work/gone.txt" | head -5 >&2
if [[ -s $work/left-behind.txt ]]; then
    cat "$work/left-behind.txt" >&2
    fail "uninstall left the lines above behind"
fi
echo "installer: installed (shortcut, .3dm association), ran, saved and uninstalled; nothing left behind"
