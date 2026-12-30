// SPDX-License-Identifier: GPL-3.0-or-later
//! The build-feature marker a release host carries (A2/A3). A release must be built
//! with both `exact` (the OCCT kernel) and `dialogs` (native file dialogs); the release
//! verifiers find [`RELEASE_MARKER`] in the binary's bytes without running it (so a
//! cross-built Windows host is checked too), and `narwhal-host --build-features`
//! prints [`MARKER`]. The marker is a whole literal chosen per feature set, so a
//! partial build cannot contain the release literal.

/// The literal a release (`exact` + `dialogs`) host contains.
pub const RELEASE_MARKER: &str = "NARWHAL_HOST_BUILD_FEATURES_V1=exact,dialogs;";

#[cfg(all(feature = "exact", feature = "dialogs"))]
pub const MARKER: &str = "NARWHAL_HOST_BUILD_FEATURES_V1=exact,dialogs;";
#[cfg(all(feature = "exact", not(feature = "dialogs")))]
pub const MARKER: &str = "NARWHAL_HOST_BUILD_FEATURES_V1=exact;";
#[cfg(all(not(feature = "exact"), feature = "dialogs"))]
pub const MARKER: &str = "NARWHAL_HOST_BUILD_FEATURES_V1=dialogs;";
#[cfg(not(any(feature = "exact", feature = "dialogs")))]
pub const MARKER: &str = "NARWHAL_HOST_BUILD_FEATURES_V1=;";

/// Keeps the marker in the stripped binary even if no code path reads it.
#[used]
static KEEP: &[u8] = MARKER.as_bytes();

/// Keeps host_document's geometry-core marker in the binary: the release verifiers refuse
/// a host whose document layer was built without exact OCCT (MEASURED 0.5.0 Windows/macOS).
#[used]
static KEEP_GEOMETRY_CORE: &[u8] = narwhal_host_document::GEOMETRY_CORE_MARKER.as_bytes();

/// The command-line flag that prints [`MARKER`] and exits.
pub const FLAG: &str = "--build-features";

/// Whether this build carries both release features.
pub fn is_release() -> bool {
    std::hint::black_box(KEEP) == RELEASE_MARKER.as_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marker_names_exactly_the_compiled_features() {
        assert_eq!(
            is_release(),
            cfg!(feature = "exact") && cfg!(feature = "dialogs")
        );
        assert_eq!(MARKER.contains("exact"), cfg!(feature = "exact"));
        assert_eq!(MARKER.contains("dialogs"), cfg!(feature = "dialogs"));
        assert!(MARKER.starts_with("NARWHAL_HOST_BUILD_FEATURES_V1=") && MARKER.ends_with(';'));
    }
}
