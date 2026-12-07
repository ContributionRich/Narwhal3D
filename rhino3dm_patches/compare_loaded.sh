#!/usr/bin/env bash
# Compare what the dynamic loader maps from two ELF shared objects: every PT_LOAD segment,
# byte for byte, masking only (a) the GNU build-id note (a linker hash over the whole file,
# including unmapped annotation sections) and (b) the ELF header's section-table fields
# e_shoff/e_shnum/e_shstrndx, which the loader never reads. Prints the unmapped sections
# that differ.
#
#   rhino3dm_patches/compare_loaded.sh REFERENCE.so CANDIDATE.so
set -euo pipefail
ref="$1"; cand="$2"
loads() { readelf -lW "$1" | awk '$1=="LOAD"{print $2, $3, $5, $6}'; }
[[ "$(loads "$ref")" == "$(loads "$cand")" ]] || { echo "PT_LOAD layout differs"; diff <(loads "$ref") <(loads "$cand") || true; exit 1; }
note() { readelf -SW "$1" | awk '{sub(/^ *\[ *[0-9]+\] */,"")} $1==".note.gnu.build-id"{print strtonum("0x"$4), strtonum("0x"$5)}'; }
read -r noff nsize < <(note "$ref")
[[ "$(note "$ref")" == "$(note "$cand")" ]] || { echo "build-id note placement differs"; exit 1; }
tmp="$(mktemp -d)"; trap 'rm -rf "$tmp"' EXIT
status=0
while read -r off vaddr filesz memsz; do
    off=$((off)); filesz=$((filesz))
    for f in ref cand; do
        src="$ref"; [[ $f == cand ]] && src="$cand"
        dd if="$src" of="$tmp/$f" bs=4096 iflag=skip_bytes,count_bytes skip="$off" count="$filesz" status=none
        if (( noff >= off && noff + nsize <= off + filesz )); then
            dd if=/dev/zero of="$tmp/$f" bs=1 seek=$((noff - off)) count="$nsize" conv=notrunc status=none
        fi
        if (( off == 0 )); then   # Elf64_Ehdr: e_shoff @0x28 (8), e_shnum @0x3c (2), e_shstrndx @0x3e (2)
            dd if=/dev/zero of="$tmp/$f" bs=1 seek=$((0x28)) count=8 conv=notrunc status=none
            dd if=/dev/zero of="$tmp/$f" bs=1 seek=$((0x3c)) count=4 conv=notrunc status=none
        fi
    done
    if cmp -s "$tmp/ref" "$tmp/cand"; then echo "segment $vaddr identical ($filesz bytes)"
    else echo "segment $vaddr DIFFERS: $(cmp -l "$tmp/ref" "$tmp/cand" | wc -l) bytes"; status=1; fi
done < <(loads "$ref")
secs() { readelf -SW "$1" | awk '/^ *\[ *[0-9]+\]/ {sub(/^ *\[ *[0-9]+\] */,""); if ($6 !~ /A/) print $1, $5}'; }
echo "unmapped sections (name size): reference vs candidate"
diff <(secs "$ref") <(secs "$cand") | sed 's/^/  /' || true
(( status == 0 )) && echo "LOADED_IMAGE_IDENTICAL"
exit $status
