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
mutant undo-not-scoped src/extension.rs 's/Some\(\(rev, depth\)\)\s+if rev == doc\.revision\(\) && depth == doc\.undo_count\(\) && doc\.can_undo\(\) =>/_ if doc.can_undo() =>/'
mutant redo-ignores-empty-stack src/extension.rs 's/if !doc\.can_redo\(\) \{\n            return Err\("redo_stack_empty"\);\n        \}//'
mutant no-revocation src/lib.rs 's/Some\(g\) if g != facts\.document_generation =>/Some(_) if false =>/'
mutant translation-sign src/exec.rs 's/let mut off = c\[i\] \+ t\[i\];/let mut off = c[i] - t[i];/'
mutant unsupported-solid-admitted src/exec.rs 's/if producer\.supports\(op\) \{\n                    continue;\n                \}/continue;/'
mutant selection-inverted src/reads.rs 's/filter\(\|id\| doc\.selection\(\)\.contains\(id\)\)/filter(|id| !doc.selection().contains(id))/'
mutant circle-not-closed src/exec.rs 's/named\(new\(circle\(\*center, \*radius\)\?\)\?, Some\(true\), None\)/named(new(circle(*center, *radius)?)?, Some(false), None)/'
mutant delete-not-committed src/extension.rs 's/tx\.delete_object\(\*id\)\.map_err\(\|_\| "object_not_found"\)\?;\n    \}\n    tx\.commit\(\);/tx.delete_object(*id).map_err(|_| "object_not_found")?;\n    }\n    drop(tx);/'
mutant command-ignores-options src/extension.rs 's/inputs\.push\(Owned::Text\(k\.clone\(\)\)\);\n        inputs\.push\(Owned::Text\(v\.clone\(\)\)\);/let _ = (k, v);/'
mutant receipt-not-checked-move src/exec.rs 's/object\.id = target;/object.id = Id::new_random();/'
mutant mirror-no-offset src/extension.rs 's/m\[i \* 4 \+ 3\] = 2\.0 \* d \* n\[i\];/m[i * 4 + 3] = 0.0 * d * n[i];/'
mutant array-one-short src/extension.rs 's/\(1\.\.count\)\.map/(1..count - 1).map/'
mutant hide-current-allowed src/extension.rs 's/if facts\.current_layer == Some\(layer\) && \(visible == Some\(false\)/if false \&\& (visible == Some(false)/'
mutant make-current-not-queued src/extension.rs 's/auto\.actions\.push\(crate::HostAction::SetCurrentLayer\(layer\)\);/let _ = layer;/'
mutant no-ai-tags src/exec.rs 's/let mut object = tag\(tx\.document\(\), &object, &step\.name, token\)\.map_err\(fail\)\?;/let mut object = object;/'
mutant unknown-named-view-accepted src/ui.rs 's/\.map\(\|n\| HostAction::NamedView\(n\.clone\(\)\)\)\n?\s*\.ok_or\("object_not_found"\)/.map(|n| HostAction::NamedView(n.clone())).or(Some(HostAction::NamedView(v.into()))).ok_or("object_not_found")/'
mutant history-unbounded src/ui.rs 's/let start = facts\.history\.len\(\)\.saturating_sub\(MAX_HISTORY\);/let start = 0;/'
mutant curve-edit-admitted src/extension.rs 's/Ext::Unavailable\(code\) => Some\(\*code\),/Ext::Unavailable(_) => None,/'
mutant mirror-not-reoriented src/extension.rs 's/let mut copy = doc\.object_oriented_outward\(&copy\)\.map_err\(\|_\| "modeling_publication_failed"\)\?;/let mut copy = copy;/'
mutant orient-wrong-sign ../host_document/cpp/hostdoc.cpp 's/signed_volume_of\(\*b\) < 0\.0\) b->Flip\(\)/signed_volume_of(*b) > 0.0) b->Flip()/'
mutant volume-ignores-reversed ../host_document/cpp/hostdoc.cpp 's/volume \+= f\.m_bRev \? -face : face;/volume += face;/'
exit $fail
