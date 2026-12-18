// SPDX-License-Identifier: GPL-3.0-or-later
//! The fixture suite is compiled only with the openNURBS reader. When the runner demands
//! it, a build without the reader must fail here instead of passing with no tests.
#[test]
fn reader_is_built_when_required() {
    let required = std::env::var_os("NARWHAL_HOST_REQUIRE_OPENNURBS").is_some();
    if required && !cfg!(has_opennurbs) {
        panic!("NARWHAL_OPENNURBS_TREE / NARWHAL_OPENNURBS_BUILD were not provided");
    }
}
