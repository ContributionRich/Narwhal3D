"""Unavoidable calls into retained Python bundle and Rust document-core self-check.

All source selection/audit/doc contracts live in Rust. This transport preserves
qualification of existing producers until those producers migrate too.
"""
import build_ui_bundle as bundle
import source_tools

preview = {'scripts/build_ui_bundle.py', 'scripts/ui_bundle_export.py',
           'scripts/ui_bundle_shots.py', 'scripts/ui_bundle/test_preview.cjs',
           'scripts/ui_bundle/index.html', 'docs/UI_DESIGNER_BUNDLE.md'}
preview.update('scripts/ui_bundle/' + name for name in bundle.PLAYGROUND_FILES)
preview.update(bundle.source_inventory())
preview.update(bundle.asset_inventory())
reply = source_tools._rpc('preview_check', paths=sorted(preview))
assert reply['ok'], reply
doc_reply = source_tools._rpc('document_core', action='self_check')
assert doc_reply['ok'], doc_reply
print('Public preview source/asset closure and actual document producer: PASS')
