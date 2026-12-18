#!/usr/bin/env bash
# Mutation qualification for the out-of-process save shadow (plan S2) and native writer (S4):
# each mutant edits a COPY of the source tree (outside the project) and the named case of
# spike/test_native_document_mirror_shadow.py must fail with an assertion (exit 1, "FAIL:").
#
#   native/document_mirror/mutate_shadow.sh --python PY [--work DIR]
#
# Requires NARWHAL_DOCUMENT_MIRROR (qualified library), NARWHAL_DOCUMENT_MIRROR_SDK (the
# snapshot SDK it was qualified against) and NARWHAL_DOCUMENT_CORE (with mirror-shadow-v1).
set -euo pipefail
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT="$(cd "$HERE/../.." && pwd)"
PY=""
WORK="${NARWHAL_MIRROR_WORK:-/var/tmp/nw-document-mirror}/shadow-mutants"
while [[ $# -gt 0 ]]; do
    case "$1" in
        --python) PY="$2"; shift 2 ;;
        --work) WORK="$2"; shift 2 ;;
        *) echo "unknown option: $1" >&2; exit 2 ;;
    esac
done
[[ -n "$PY" && -n "${NARWHAL_DOCUMENT_MIRROR:-}" && -n "${NARWHAL_DOCUMENT_MIRROR_SDK:-}" && -n "${NARWHAL_DOCUMENT_CORE:-}" ]] \
    || { echo "--python, NARWHAL_DOCUMENT_MIRROR, NARWHAL_DOCUMENT_MIRROR_SDK and NARWHAL_DOCUMENT_CORE are required" >&2; exit 2; }
case "$(realpath -m "$WORK")/" in "$ROOT"/*) echo "work must be outside the project" >&2; exit 1 ;; esac
rm -rf "$WORK"; mkdir -p "$WORK/root"
rsync -a --exclude .git --exclude 'target/' --exclude '/tools' --exclude '/vendor' --exclude '/More_Data' \
    --exclude '/runtime' --exclude '/tmp' --exclude '/artifacts' --exclude __pycache__ "$ROOT/" "$WORK/root/"
mkdir -p "$WORK/root/artifacts"
for staged in document-observer automation application-core; do
    [[ ! -d "$ROOT/artifacts/$staged" ]] || cp -r "$ROOT/artifacts/$staged" "$WORK/root/artifacts/"
done
FILES=(narwhal3d/native_document_mirror.py narwhal3d/mirror_job.py narwhal3d/narwhal_document.py
       narwhal3d/model.py narwhal3d/preferences.py)
for file in "${FILES[@]}"; do cp "$WORK/root/$file" "$WORK/$(basename "$file").orig"; done
restore() { local each; for each in "${FILES[@]}"; do cp "$WORK/$(basename "$each").orig" "$WORK/root/$each"; done; }

run_case() {   # run_case LOG CASE
    set +e
    (cd "$WORK/root" && NARWHAL_MIRROR_TEST_ROOT="$WORK/root" timeout 600 nice -n 19 "$PY" -B \
        spike/test_native_document_mirror_shadow.py -k "$2") > "$1" 2>&1
    local code=$?
    set -e
    return $code
}

mutant() {   # mutant NAME FILE CASE ANCHOR REPLACEMENT
    local name="$1" file="$WORK/root/$2" case="$3" anchor="$4" replacement="$5"
    restore
    [[ "$(grep -cF -- "$anchor" "$file")" == 1 ]] || { echo "nonunique/missing anchor in $name: $anchor" >&2; exit 1; }
    OLD="$anchor" NEW="$replacement" perl -0pi -e 's/\Q$ENV{OLD}\E/$ENV{NEW}/' "$file"
    local code=0
    run_case "$WORK/$name.log" "$case" || code=$?
    if [[ $code == 1 ]] && grep -q "^FAIL: " "$WORK/$name.log"; then
        echo "SHADOW MUTANT $name: RED ($(grep -m1 '^FAIL: ' "$WORK/$name.log" | cut -c1-140))"
    else
        echo "SHADOW MUTANT $name SURVIVED or crashed (exit $code); see $WORK/$name.log" >&2; exit 1
    fi
}

restore
run_case "$WORK/control.log" "test_" || { tail -30 "$WORK/control.log"; echo "control RED" >&2; exit 1; }
echo "control GREEN: $(tail -1 "$WORK/control.log")"

M=narwhal3d/native_document_mirror.py
J=narwhal3d/mirror_job.py
D=narwhal3d/narwhal_document.py
# A record that differs from the save is excused only when rhino3dm's own re-save changes it too.
mutant resave-excuses-everything $J test_a_corrupted_record_after \
    '    reference, compare = scratch / "reference.3dm", scratch / "native-compare.3dm"' '    return True'
# Safety (S2): the app never waits for, nor trusts, the job process.
mutant shadow-runs-inline $M test_native_hang_is_bounded \
    '            _shadow_queue.append((scratch, _job_env(library, sdk), "shadow"))' \
    '            _run_job("shadow", scratch, _job_env(library, sdk)); _shadow_queue.append((scratch, _job_env(library, sdk), "shadow"))'
mutant job-unbounded $M test_native_hang_is_bounded \
    '    timeout = float(env[TIMEOUT_ENV])' '    timeout = 3600.0'
mutant crash-counted-as-match $M test_native_crash_never_reaches \
    '        return "failed", stage, why, report' '        return "matched", stage, why, report'
mutant job-without-snapshot-sdk $M test_matching_saves_are_compared \
    '        env["PYTHONPATH"] = sdk' '        pass'
mutant shadow-writes-the-save $D test_writer_setting_reverts \
    '        mirror.shadow_capture(document, 8)' '        mirror.native_write(document)'
mutant stage-hook-dropped $D test_matching_saves_are_compared \
    '    _native_document_writer(staged)' '    pass'
mutant model-hook-dropped narwhal3d/model.py test_imported_names \
    '            self._mirror_shadow(path, version)' '            pass'
mutant default-off narwhal3d/preferences.py test_on_by_default \
    '    "document_save_shadow": True,' '    "document_save_shadow": False,'
mutant shadow-on-in-every-process $M test_default_off_outside \
    '    if not _application_process():' '    if False:'
mutant inherited-startup-marker $M test_default_off_outside \
    '            and os.environ.get(STARTUP_MARKER_ENV) == f"1:{os.getpid()}"' '            and os.environ.get(STARTUP_MARKER_ENV)'
mutant notice-dropped $D test_interactive_session \
    '    staged.notes.extend(mirror.take_notices())' '    pass'
mutant streams-not-recorded $M test_mismatch_names \
    '            args += [f"native={streams[0]}", f"rhino3dm={streams[1]}"]' '            pass'
# Evidence (S2): a difference must be found and named.
mutant job-skips-compare $J test_mismatch_names \
    '        if native_records != saved_records and not' '        if False and not'
# File references: the native copy is written FOR the save's path, not the scratch folder.
mutant job-writes-for-scratch $J test_textured_material_save \
    '        module.write(mirror, str(native), archive_path)' '        module.write(mirror, str(native))'
# Native writer (S4): only a verified file replaces the save; a refusal is never silent.
mutant writer-skips-readback $J test_the_rhino3dm_read_back \
    '        if module.digests(back) != module.digests(source) and not' '        if False and not'
mutant writer-skips-handover-hash $M test_a_file_changed_after_the_write \
    '            if digest != report.get("sha256"):' '            if False:'
mutant writer-keeps-rhino3dm-file $M test_native_writer_writes_the_saved \
    '                os.replace(native, document)' '                native.unlink()'
mutant writer-refusal-silent $D test_a_native_crash \
    '        if refusal is not None:' '        if False:'
# The job reads each file once (MEASURED: re-reads were 54 of 74 s on a 52 MB document).
mutant job-rereads-files $J test_the_job_reads_and_extracts \
    '        if path not in self._models:' '        if True:'
mutant job-reextracts-records $J test_the_job_reads_and_extracts \
    '        if key not in self._memo:' '        if True:'
mutant job-caches-across-writes $J test_the_job_reads_and_extracts \
    '        self._models.pop(str(path), None)' '        pass'
# S4 split: the blocking write checks counts; the full check runs after the save and is loud.
mutant writer-skips-count-readback $J test_a_short_native_file \
    '            if (want["objects"], want["layers"]) != (got["objects"], got["layers"]):' '            if False:'
mutant verify-not-queued $M test_a_corrupted_record_after \
    '                    _shadow_queue.append((scratch, env, "verify"))' '                    pass'
mutant failed-check-not-kept $M test_a_corrupted_record_after \
    '        shutil.copyfile(Path(scratch) / "rhino3dm.3dm", target)' '        pass'
mutant failed-check-silent $M test_the_rhino3dm_read_back_after \
    '        _notices.append(warning)' '        pass'
mutant verify-failure-ignored $M test_the_rhino3dm_read_back_after \
    '            if mode == "verify" and outcome != "written":' '            if False:'
restore
run_case "$WORK/restored.log" "test_" || { echo "restored control RED" >&2; exit 1; }
echo "ALL SHADOW MUTANTS RED; restored GREEN"
