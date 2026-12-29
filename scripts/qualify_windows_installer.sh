#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Headless Wine qualification of the Windows installer (native/narwhal_host_bundle/WINDOWS.md):
#
#   scripts/qualify_windows_installer.sh SETUP_EXE WORK
#
# In a fresh private WINEPREFIX: silent install (with its Start-menu shortcut and .3dm
# association), then the installed program is started the way the shortcut starts it:
#   exact release (windows-release assemble-exact): the shortcut and `.3dm` open command start
#     app\runtime\windows-x86_64\bin\narwhal-welcome.exe --launch --root FOLDER\app
#     --package-format windows-setup (so the update check offers Setup.exe); the
#     launcher resolves the packaged geometry core and its host preflight passes;
#   host bundle: the root narwhal-host.exe opens a fixture, draws a circle and saves.
# Silent uninstall. Then every file under the prefix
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
# QUALIFY_WINEPREFIX_TEMPLATE: an already initialised prefix to copy instead of `wineboot -i`
# (a fresh prefix can stall in wine.inf setup inside the cross-build container). The copy is
# private; the before/after comparison is the same.
if [[ -n ${QUALIFY_WINEPREFIX_TEMPLATE:-} ]]; then
    cp -a "$QUALIFY_WINEPREFIX_TEMPLATE" "$WINEPREFIX"
fi
trap 'wineserver -k 2>/dev/null || true' EXIT
fail() { echo "FAIL: $*" >&2; exit 1; }
# winepath is a Wine launcher script some packages leave out; its program is always there.
wpath() { wine winepath.exe -u "$1" 2>/dev/null | tr -d '\r'; }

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

[[ -n ${QUALIFY_WINEPREFIX_TEMPLATE:-} ]] || wineboot -i >/dev/null 2>&1
# A clean Windows has this key; a fresh Wine prefix does not, and an uninstaller must never
# delete it (it holds every program's entry), so it is created before the snapshot.
wine reg add 'HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall' /f >/dev/null 2>&1
# Likewise HKCU\Software\Classes (every Windows profile has it; a bare Wine prefix may not).
wine reg add 'HKCU\Software\Classes' /f >/dev/null 2>&1
wine cmd /c exit >/dev/null 2>&1   # let Wine finish its first-start registry updates
snapshot | LC_ALL=C sort > "$work/before.txt"
local=$(wine cmd /c echo '%LOCALAPPDATA%' 2>/dev/null | tr -d '\r')
folder=$(wpath "$local\\Programs\\Narwhal3D")

wine "$setup" /S || fail "setup exited $?"
wineserver -w
[[ -f $folder/uninstall.exe ]] || fail "no uninstall.exe in $folder"
welcome_rel='app\runtime\windows-x86_64\bin\narwhal-welcome.exe'
if [[ -f $folder/${welcome_rel//\\//} ]]; then
    layout=exact
    exe="$local\\Programs\\Narwhal3D\\$welcome_rel"
    args="--launch --root \"$local\\Programs\\Narwhal3D\\app\" --package-format windows-setup"
    command="\"$exe\" $args -- \"%1\""
elif [[ -f $folder/narwhal-host.exe ]]; then
    layout=bundle
    exe="$local\\Programs\\Narwhal3D\\narwhal-host.exe"
    args=
    command="\"$exe\" \"%1\""
else
    fail "neither the welcome launcher nor narwhal-host.exe was installed in $folder"
fi
wine reg query 'HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\Narwhal3D' /v UninstallString \
    >/dev/null 2>&1 || fail "no Apps & Features entry"
roaming=$(wine cmd /c echo '%APPDATA%' 2>/dev/null | tr -d '\r')
lnk=$(wpath "$roaming\\Microsoft\\Windows\\Start Menu\\Programs\\Narwhal3D.lnk")
[[ -s $lnk ]] || fail "no Start-menu shortcut at $lnk"
# The shortcut's target and arguments are stored as UTF-16 text inside the .lnk.
lnk_text() { iconv -f UTF-16LE -t UTF-8 "$lnk" 2>/dev/null | tr -d '\0'; LC_ALL=C tr -d '\0' < "$lnk"; }
target=${exe##*\\}
lnk_text | grep -aqiF "$target" || fail "the shortcut does not start $target"
[[ -z $args ]] || lnk_text | grep -aqF -- "$args" || fail "the shortcut does not pass: $args"
classes='HKCU\Software\Classes'
wine reg query "$classes\.3dm" /ve 2>/dev/null | grep -q 'Narwhal3D.3dm' || fail ".3dm is not associated"
wine reg query "$classes\Narwhal3D.3dm\shell\open\command" /ve 2>/dev/null | tr -d '\r' |
    grep -qiF -- "$command" || fail ".3dm does not open with: $command"

snapshot | LC_ALL=C sort > "$work/installed.txt"
if [[ $layout == exact ]]; then
    # Started exactly as the shortcut starts it. The launcher's own report first, then the
    # real launch: preflight, then the hand-over to the supervising window (which cannot
    # open without a display, so it is bounded; the preflight line is the evidence).
    root_win="$local\\Programs\\Narwhal3D\\app"
    NARWHAL3D_LAUNCHER_TEST=native-paths timeout 300 wine "$exe" --launch --root "$root_win" --package-format windows-setup \
        | tr -d '\r' > "$work/native-paths.txt" || true
    grep -q '^NARWHAL_GEOMETRY_CORE=.*narwhal_geometry_core.dll$' "$work/native-paths.txt" \
        || { cat "$work/native-paths.txt" >&2; fail "the installed launcher does not resolve the geometry core"; }
    timeout 300 wine "$exe" --launch --root "$root_win" --package-format windows-setup > "$work/launch.txt" 2>&1 || true
    wineserver -k 2>/dev/null || true
    grep -aq 'required native startup checks passed' "$work/launch.txt" \
        || { tr -d '\r' < "$work/launch.txt" | tail -20 >&2; fail "the installed launcher's preflight did not pass"; }
else
    # The installed program runs on its own: open, edit, save.
    wine "$exe" --write-fixture "Z:$work/fixture.3dm"
    wine "$exe" "Z:$work/fixture.3dm" --headless --type 'Circle\n' --type '0,0,0\n' \
        --type '5\n' --type "SaveAs Z:$work/saved.3dm"'\n'
    [[ -s $work/saved.3dm ]] || fail "installed host did not save"
fi
# What the running program itself wrote (its logs and settings under the user profile) is
# the user's, not the installer's: those lines are reported and excluded below.
snapshot | LC_ALL=C sort > "$work/ran.txt"
LC_ALL=C comm -13 "$work/installed.txt" "$work/ran.txt" | grep -v '/Programs/Narwhal3D' > "$work/app-wrote.txt" || true
[[ -s $work/app-wrote.txt ]] && sed 's/^/note: written by the running program: /' "$work/app-wrote.txt" | head -20 >&2

wine "$folder/uninstall.exe" /S || fail "uninstall exited $?"
wineserver -w
snapshot | LC_ALL=C sort > "$work/after.txt"
# Left behind = present after uninstalling but not before. Lines that only disappeared are
# Wine's own housekeeping (it drops runtime keys on restart); they are shown, not failed.
LC_ALL=C comm -13 "$work/before.txt" "$work/after.txt" | LC_ALL=C comm -23 - "$work/app-wrote.txt" \
    > "$work/left-behind.txt"
LC_ALL=C comm -23 "$work/before.txt" "$work/after.txt" > "$work/gone.txt"
[[ -s $work/gone.txt ]] && sed 's/^/note: no longer present: /' "$work/gone.txt" | head -5 >&2
if [[ -s $work/left-behind.txt ]]; then
    cat "$work/left-behind.txt" >&2
    fail "uninstall left the lines above behind"
fi
echo "installer ($layout): installed (shortcut, .3dm association -> $target), ran, uninstalled; nothing left behind"
