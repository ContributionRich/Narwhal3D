#!/usr/bin/env bash
# Mutation check for native/host_automation: each mutant must turn the suite RED.
# Needs NARWHAL_OPENNURBS_TREE / NARWHAL_OPENNURBS_BUILD (as run_tests.sh sets them).
set -u
cd "$(dirname "$0")"
export NARWHAL_HOSTDOC_REQUIRE_OPENNURBS=1
fail=0
mutant() {  # name file perl-substitution
    local name=$1 file=$2 expr=$3
    cp "$file" "$file.orig"
    perl -0pi -e "$expr" "$file"
    if cmp -s "$file" "$file.orig"; then
        echo "MUTANT NOT APPLIED: $name"; fail=1
    elif timeout 600 cargo +1.95.0 test --offline -q >/dev/null 2>&1; then
        echo "SURVIVED: $name"; fail=1
    else
        echo "RED: $name"
    fi
    mv "$file.orig" "$file"
    touch "$file"   # the restored copy is older than the mutant build: force a rebuild
}
mutant unknown-id-not-refused src/reads.rs 's/doc\.object\(wanted\)\.ok_or\("object_not_found"\)/doc.object(wanted).ok_or("read_failed")/'
mutant delete-skips-existence src/extension.rs 's/Ext::Delete\(ids\) => ids\.iter\(\)\.find_map\(\|id\| deletable\(doc, \*id\)\.err\(\)\),/Ext::Delete(_) => None,/'
mutant undo-not-scoped src/extension.rs 's/Some\(\(rev, depth\)\) if rev == doc\.revision\(\) && depth == doc\.undo_count\(\) && doc\.can_undo\(\) => Ok\(\(\)\),/_ if doc.can_undo() => Ok(()),/'
mutant redo-ignores-empty-stack src/extension.rs 's/if !doc\.can_redo\(\) \{\n            return Err\("redo_stack_empty"\);\n        \}//'
mutant no-revocation src/lib.rs 's/Some\(g\) if g != facts\.document_generation =>/Some(_) if false =>/'
mutant translation-sign src/exec.rs 's/let mut off = c\[i\] \+ t\[i\];/let mut off = c[i] - t[i];/'
mutant unsupported-solid-admitted src/exec.rs 's/if producer\.supports\(op\) \{\n                    continue;\n                \}/continue;/'
mutant selection-inverted src/reads.rs 's/filter\(\|id\| doc\.selection\(\)\.contains\(id\)\)/filter(|id| !doc.selection().contains(id))/'
mutant circle-not-closed src/exec.rs 's/named\(new\(circle\(\*center, \*radius\)\?\)\?, Some\(true\), None\)/named(new(circle(*center, *radius)?)?, Some(false), None)/'
mutant delete-not-committed src/extension.rs 's/tx\.delete_object\(\*id\)\.map_err\(\|_\| "object_not_found"\)\?;\n    \}\n    tx\.commit\(\);/tx.delete_object(*id).map_err(|_| "object_not_found")?;\n    }\n    drop(tx);/'
mutant command-ignores-options src/extension.rs 's/inputs\.push\(Owned::Text\(k\.clone\(\)\)\);\n        inputs\.push\(Owned::Text\(v\.clone\(\)\)\);/let _ = (k, v);/'
mutant receipt-not-checked-move src/exec.rs 's/object\.id = target;/object.id = Id::new_random();/'
exit $fail
