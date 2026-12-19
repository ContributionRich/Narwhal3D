//! Cross-crate drift check, kept out of `src/` because the mutation driver snapshots
//! only this crate's `src/` (a sibling-relative `include_str!` cannot build there).

use narwhal_automation::recipe_lineage::KNOWN_KINDS;

#[test]
fn known_kinds_match_geometry_core() {
    let source = include_str!("../../geometry_core/src/recipe.rs");
    let start = source
        .find("pub const NATIVE_KINDS: &[&str] = &[")
        .expect("geometry_core NATIVE_KINDS");
    let body = &source[start..];
    let body = &body[body.find("= &[").unwrap() + 4..body.find("];").unwrap()];
    let native: Vec<&str> = body
        .split(',')
        .map(|k| k.trim().trim_matches('"'))
        .filter(|k| !k.is_empty())
        .collect();
    assert!(native.len() > 30, "{native:?}");
    assert_eq!(
        KNOWN_KINDS,
        native.as_slice(),
        "KNOWN_KINDS drifted from NATIVE_KINDS"
    );
}
