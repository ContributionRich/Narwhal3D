#!/usr/bin/env bash
# Mutation check for native/host_document: each mutant must turn the suite RED.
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
    elif cargo +1.95.0 test --offline -q >/dev/null 2>&1; then
        echo "SURVIVED: $name"; fail=1
    else
        echo "RED: $name"
    fi
    mv "$file.orig" "$file"
    touch "$file"   # the restored copy is older than the mutant build: force a rebuild
}
mutant keeps-deleted-objects cpp/hostdoc.cpp 's/if \(!kept\.count\(c->Id\(\)\)\) remove\.push_back/if (false) remove.push_back/'
mutant ignores-layer-edits cpp/hostdoc.cpp 's/take_layer\(in, \*l\);\n                continue;/{ ON_Layer scratch; take_layer(in, scratch); }\n                continue;/'
mutant drops-attribute-edits src/codec.rs 's/\(Payload::Source, _\) => 2,/(Payload::Source, _) => 0,/'
mutant drop-does-not-cancel src/history.rs 's/if !self\.finished \{\n            self\.rollback\(\);/if !self.finished {\n            self.finished = true;/'
mutant cancel-keeps-changes src/history.rs 's/pub fn cancel\(mut self\) \{\n        self\.rollback\(\);/pub fn cancel(mut self) {\n        self.finished = true;/'
mutant empty-commit-records src/history.rs 's/if changes\.is_empty\(\) \{\n            return false;\n        \}//'
mutant commit-keeps-redo src/history.rs 's/self\.undo\.push\(record\);\n        self\.redo\.clear\(\);/self.undo.push(record);/'
mutant undo-keeps-selection src/history.rs 's/doc\.selection\.remove\(id\);/let _ = id;/'
mutant undo-loses-order src/history.rs 's/doc\.order\.insert\(\(\*at\)\.min\(doc\.order\.len\(\)\), \*id\);/doc.order.push(*id);/'
mutant no-sha-check src/narwhal.rs 's/if hex_sha\(&sha\) != digest \{/if false {/'
mutant no-digest-binding src/narwhal.rs 's/if object\.geometry\.user_string\(MASTER_DIGEST_KEY\) != Some\(digest\.as_str\(\)\) \{\n                let bytes/if false {\n                let bytes/'
mutant copy-keeps-key src/lib.rs 's/if copy\.master\.is_some\(\) \{/if false {/'
mutant no-honesty-check src/narwhal.rs 's/if declared == Some\(ANALYTIC_MASTER\) \{/if false {/'
mutant moves-master src/lib.rs 's/if source\.master\.is_some\(\) \{\n            return Err/if false {\n            return Err/'
exit $fail
