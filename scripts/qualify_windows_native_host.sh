#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Headless Wine qualification of the Windows native host against the Linux build
# (native/narwhal_host_bundle/WINDOWS.md):
#
#   scripts/qualify_windows_native_host.sh LINUX_HOST WINDOWS_EXE SAME_DOCUMENT ARIAL_DIR WORK
#
# Both hosts (built with the `exact` feature) open the same generated fixture, draw a circle
# (Circle, 0,0,0, 5) and an exact OCCT sphere (Sphere, 0,0,0, 5) and SaveAs;
# SAME_DOCUMENT (host_document's example) then compares the two saved files. ARIAL_DIR holds
# arial.ttf/arialbd.ttf/ariali.ttf/arialbi.ttf: a clean Windows has Arial, Wine does not.
# Runs on the caller's DISPLAY (use a private one) with a private WINEPREFIX under WORK.
# Exit 0 only when the documents match.
set -euo pipefail
if [[ $# != 5 ]]; then
    echo 'usage: qualify_windows_native_host.sh LINUX_HOST WINDOWS_EXE SAME_DOCUMENT ARIAL_DIR WORK' >&2
    exit 2
fi
linux=$(realpath "$1"); exe=$(realpath "$2"); same=$(realpath "$3"); fonts=$(realpath "$4")
mkdir -p "$5"; work=$(realpath "$5")
export HOME=$work/home WINEPREFIX=$work/wine WINEDEBUG=-all WINEDLLOVERRIDES='mscoree,mshtml='
mkdir -p "$HOME" "$WINEPREFIX/drive_c/windows/Fonts"
trap 'wineserver -k 2>/dev/null || true' EXIT
key='HKLM\Software\Microsoft\Windows NT\CurrentVersion\Fonts'
for pair in 'arial.ttf=Arial' 'arialbd.ttf=Arial Bold' 'ariali.ttf=Arial Italic' 'arialbi.ttf=Arial Bold Italic'; do
    file=${pair%%=*}
    cp "$fonts/$file" "$WINEPREFIX/drive_c/windows/Fonts/$file"
    wine reg add "$key" /v "${pair#*=} (TrueType)" /t REG_SZ /d "$file" /f >/dev/null 2>&1
done
rm -f "$work"/{fixture,linux,windows}.3dm
"$linux" --write-fixture "$work/fixture.3dm"
edit=(--headless --type 'Circle\n' --type '0,0,0\n' --type '5\n'
      --type 'Sphere\n' --type '0,0,0\n' --type '5\n')
"$linux" "$work/fixture.3dm" "${edit[@]}" --type "SaveAs $work/linux.3dm"'\n'
# Forward slashes: `--type` reads a backslash as an escape (\n is Enter).
wine "$exe" "Z:$work/fixture.3dm" "${edit[@]}" --type "SaveAs Z:$work/windows.3dm"'\n'
"$same" "$work/linux.3dm" "$work/windows.3dm"
