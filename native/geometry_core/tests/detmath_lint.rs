//! Every transcendental call in this crate must go through
//! `narwhal_detmath::DetMath` (see `narwhal_detmath::lint`).

#[test]
fn no_direct_platform_math_calls() {
    narwhal_detmath::lint::assert_crate_clean(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")),
        &["tests/detmath_lint.rs"],
    );
}
