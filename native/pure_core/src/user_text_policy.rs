//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Deterministic key-classification and geometry-attached user-text policy.
//!
//! Pure policy rules for `SetUserText AttachTo=Object` so reserved internal
//! recipe/master/identity keys cannot be overwritten or deleted and display-only
//! proxies or unqualified SDK routes are refused explicitly without falling back
//! to `AttachTo=Attributes`.

/// Stable ABI version for the user-text policy interface.
pub const USER_TEXT_POLICY_ABI_VERSION: u32 = 1;

/// Attach target: `ObjectAttributes` (`AttachTo=Attributes`).
pub const ATTACH_ATTRIBUTES: u32 = 0;
/// Attach target: `GeometryBase` (`AttachTo=Object`).
pub const ATTACH_OBJECT: u32 = 1;

/// Key classification: ordinary user-defined key (including `.hidden` keys).
pub const KEY_ALLOWED: i32 = 0;
/// Key classification: empty string.
pub const KEY_EMPTY: i32 = 1;
/// Key classification: contains an embedded NUL byte.
pub const KEY_NUL_BYTE: i32 = 2;
/// Key classification: whitespace-only string.
pub const KEY_WHITESPACE_ONLY: i32 = 3;
/// Key classification: reserved construction recipe key (`Narwhal3D:Recipe`).
pub const KEY_RESERVED_RECIPE: i32 = 4;
/// Key classification: reserved kernel master / representation / digest key.
pub const KEY_RESERVED_MASTER: i32 = 5;
/// Key classification: reserved internal identity / metadata key (`Narwhal3D:*`, `NarwhalAI.*`).
pub const KEY_RESERVED_IDENTITY: i32 = 6;

/// Policy flag: focused actual-SDK persistence and clone/replace probes are qualified.
pub const FLAG_SDK_QUALIFIED: u32 = 1 << 0;
/// Policy flag: target document object was found.
pub const FLAG_OBJECT_FOUND: u32 = 1 << 1;
/// Policy flag: target object (or its layer) is locked.
pub const FLAG_OBJECT_LOCKED: u32 = 1 << 2;
/// Policy flag: target geometry is a display-only or master-backed proxy.
pub const FLAG_PROXY_ONLY: u32 = 1 << 3;
/// Policy flag: requested value is the documented removal sentinel `""`.
pub const FLAG_REMOVING: u32 = 1 << 4;
/// Policy flag: key already has a non-empty user string on the target.
pub const FLAG_HAS_EXISTING: u32 = 1 << 5;
/// Policy flag: new value matches the existing value.
pub const FLAG_SAME_VALUE: u32 = 1 << 6;
/// Bitmask of all valid policy flags.
pub const VALID_FLAGS_MASK: u32 = 0x7f;

/// Policy decision: allow writing the key/value pair.
pub const DECISION_ALLOW_SET: i32 = 0;
/// Policy decision: allow removing the existing key.
pub const DECISION_ALLOW_REMOVE: i32 = 1;
/// Policy decision: no-op because the key/value is unchanged (no Undo step).
pub const DECISION_NOOP_UNCHANGED: i32 = 2;
/// Policy decision: refuse because the named object does not exist.
pub const DECISION_REFUSE_MISSING_OBJECT: i32 = 10;
/// Policy decision: refuse because the target object is locked.
pub const DECISION_REFUSE_LOCKED_OBJECT: i32 = 11;
/// Policy decision: refuse because the key is empty.
pub const DECISION_REFUSE_EMPTY_KEY: i32 = 12;
/// Policy decision: refuse because the key contains an embedded NUL byte.
pub const DECISION_REFUSE_NUL_KEY: i32 = 13;
/// Policy decision: refuse because the key is whitespace-only.
pub const DECISION_REFUSE_WHITESPACE_KEY: i32 = 14;
/// Policy decision: refuse because the key is the reserved recipe key.
pub const DECISION_REFUSE_RESERVED_RECIPE_KEY: i32 = 15;
/// Policy decision: refuse because the key is a reserved master/representation/digest key.
pub const DECISION_REFUSE_RESERVED_MASTER_KEY: i32 = 16;
/// Policy decision: refuse because the key is a reserved internal identity/metadata key.
pub const DECISION_REFUSE_RESERVED_IDENTITY_KEY: i32 = 17;
/// Policy decision: refuse because mutating a display proxy alone cannot claim authoritative change.
pub const DECISION_REFUSE_PROXY_ONLY: i32 = 18;
/// Policy decision: refuse because actual-SDK geometry user-text probes are not yet qualified.
pub const DECISION_REFUSE_SDK_UNQUALIFIED: i32 = 19;
/// Policy decision: refuse because the attach target code is unrecognized.
pub const DECISION_REFUSE_INVALID_ATTACH_TARGET: i32 = 20;

const RESERVED_RECIPE_KEY: &str = "narwhal3d:recipe";
const RESERVED_MASTER_KEYS: &[&str] = &[
    "narwhal3d:kernelshape",
    "narwhal3d:representation",
    "narwhal3d:documentform",
    "narwhal3d:nativemastersha256",
];

/// Classify a user-text key against Narwhal3D's reserved internal metadata namespaces.
///
/// Reserved keys are matched case-insensitively after trimming surrounding whitespace
/// so padding or casing variants cannot overwrite or delete internal recipe, master,
/// representation, digest, or identity keys.
pub fn classify_key(key: &str) -> i32 {
    if key.is_empty() {
        return KEY_EMPTY;
    }
    if key.contains('\0') {
        return KEY_NUL_BYTE;
    }
    let trimmed = key.trim();
    if trimmed.is_empty() {
        return KEY_WHITESPACE_ONLY;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower == RESERVED_RECIPE_KEY {
        return KEY_RESERVED_RECIPE;
    }
    if RESERVED_MASTER_KEYS.contains(&lower.as_str()) {
        return KEY_RESERVED_MASTER;
    }
    if lower.starts_with("narwhal3d:") || lower.starts_with("narwhalai.") {
        return KEY_RESERVED_IDENTITY;
    }
    KEY_ALLOWED
}

/// Return `true` when `key` belongs to a reserved internal recipe, master, or identity namespace.
pub fn is_reserved_internal_key(key: &str) -> bool {
    matches!(
        classify_key(key),
        KEY_RESERVED_RECIPE | KEY_RESERVED_MASTER | KEY_RESERVED_IDENTITY
    )
}

/// Return `true` when a geometry user-string key should be preserved as user data
/// across geometry clones or proxy rebuilds (reserved internal keys are owned by the kernel).
pub fn should_preserve_on_geometry_clone(key: &str) -> bool {
    classify_key(key) == KEY_ALLOWED
}

/// Evaluate whether a `SetUserText` write/remove request is permitted under policy.
///
/// Returns `Err(-1)` when `flags` contains unknown bits.
pub fn qualify_write(attach_to: u32, flags: u32, key: &str) -> Result<i32, i32> {
    if flags & !VALID_FLAGS_MASK != 0 {
        return Err(-1);
    }
    if attach_to != ATTACH_ATTRIBUTES && attach_to != ATTACH_OBJECT {
        return Ok(DECISION_REFUSE_INVALID_ATTACH_TARGET);
    }
    let object_found = (flags & FLAG_OBJECT_FOUND) != 0;
    if !object_found {
        return Ok(DECISION_REFUSE_MISSING_OBJECT);
    }
    let key_class = classify_key(key);
    match key_class {
        KEY_EMPTY => return Ok(DECISION_REFUSE_EMPTY_KEY),
        KEY_NUL_BYTE => return Ok(DECISION_REFUSE_NUL_KEY),
        KEY_WHITESPACE_ONLY => return Ok(DECISION_REFUSE_WHITESPACE_KEY),
        KEY_RESERVED_RECIPE if attach_to == ATTACH_OBJECT => {
            return Ok(DECISION_REFUSE_RESERVED_RECIPE_KEY);
        }
        KEY_RESERVED_MASTER if attach_to == ATTACH_OBJECT => {
            return Ok(DECISION_REFUSE_RESERVED_MASTER_KEY);
        }
        KEY_RESERVED_IDENTITY if attach_to == ATTACH_OBJECT => {
            return Ok(DECISION_REFUSE_RESERVED_IDENTITY_KEY);
        }
        _ => {}
    }
    if attach_to == ATTACH_OBJECT {
        if (flags & FLAG_OBJECT_LOCKED) != 0 {
            return Ok(DECISION_REFUSE_LOCKED_OBJECT);
        }
        if (flags & FLAG_PROXY_ONLY) != 0 {
            return Ok(DECISION_REFUSE_PROXY_ONLY);
        }
        if (flags & FLAG_SDK_QUALIFIED) == 0 {
            return Ok(DECISION_REFUSE_SDK_UNQUALIFIED);
        }
    }
    let removing = (flags & FLAG_REMOVING) != 0;
    let has_existing = (flags & FLAG_HAS_EXISTING) != 0;
    let same_value = (flags & FLAG_SAME_VALUE) != 0;
    if (removing && !has_existing) || (!removing && same_value) {
        return Ok(DECISION_NOOP_UNCHANGED);
    }
    if removing {
        Ok(DECISION_ALLOW_REMOVE)
    } else {
        Ok(DECISION_ALLOW_SET)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_reserved_and_user_keys_deterministically() {
        assert_eq!(classify_key("Material"), KEY_ALLOWED);
        assert_eq!(classify_key(".hidden"), KEY_ALLOWED);
        assert_eq!(classify_key("Part:Code"), KEY_ALLOWED);
        assert_eq!(classify_key("Narwhal3D_User"), KEY_ALLOWED);
        assert_eq!(classify_key(""), KEY_EMPTY);
        assert_eq!(classify_key("   \t\n "), KEY_WHITESPACE_ONLY);
        assert_eq!(classify_key("bad\0key"), KEY_NUL_BYTE);
        assert_eq!(classify_key("Narwhal3D:Recipe"), KEY_RESERVED_RECIPE);
        assert_eq!(classify_key(" narwhal3d:RECIPE "), KEY_RESERVED_RECIPE);
        assert_eq!(classify_key("Narwhal3D:KernelShape"), KEY_RESERVED_MASTER);
        assert_eq!(
            classify_key("Narwhal3D:Representation"),
            KEY_RESERVED_MASTER
        );
        assert_eq!(classify_key("Narwhal3D:DocumentForm"), KEY_RESERVED_MASTER);
        assert_eq!(
            classify_key("Narwhal3D:NativeMasterSHA256"),
            KEY_RESERVED_MASTER
        );
        assert_eq!(classify_key("Narwhal3D:Picture"), KEY_RESERVED_IDENTITY);
        assert_eq!(
            classify_key("Narwhal3D:LibraryPicture"),
            KEY_RESERVED_IDENTITY
        );
        assert_eq!(classify_key("Narwhal3D:Cage"), KEY_RESERVED_IDENTITY);
        assert_eq!(classify_key("Narwhal3D:SnapFeature"), KEY_RESERVED_IDENTITY);
        assert_eq!(classify_key("Narwhal3D:CustomTag"), KEY_RESERVED_IDENTITY);
        assert_eq!(classify_key("NarwhalAI.Batch"), KEY_RESERVED_IDENTITY);
        assert_eq!(classify_key("narwhalai.component"), KEY_RESERVED_IDENTITY);
        assert!(is_reserved_internal_key("Narwhal3D:Recipe"));
        assert!(!is_reserved_internal_key(".hidden"));
        assert!(should_preserve_on_geometry_clone("Material"));
        assert!(!should_preserve_on_geometry_clone("Narwhal3D:Recipe"));
    }

    #[test]
    fn object_policy_enforces_all_guards_before_allowing_write() {
        assert_eq!(
            qualify_write(ATTACH_OBJECT, 0, "Material"),
            Ok(DECISION_REFUSE_MISSING_OBJECT)
        );
        assert_eq!(
            qualify_write(ATTACH_OBJECT, FLAG_OBJECT_FOUND, "Narwhal3D:Recipe"),
            Ok(DECISION_REFUSE_RESERVED_RECIPE_KEY)
        );
        assert_eq!(
            qualify_write(ATTACH_OBJECT, FLAG_OBJECT_FOUND, "Narwhal3D:KernelShape"),
            Ok(DECISION_REFUSE_RESERVED_MASTER_KEY)
        );
        assert_eq!(
            qualify_write(ATTACH_OBJECT, FLAG_OBJECT_FOUND, "NarwhalAI.Batch"),
            Ok(DECISION_REFUSE_RESERVED_IDENTITY_KEY)
        );
        assert_eq!(
            qualify_write(
                ATTACH_OBJECT,
                FLAG_OBJECT_FOUND | FLAG_OBJECT_LOCKED | FLAG_SDK_QUALIFIED,
                "Material"
            ),
            Ok(DECISION_REFUSE_LOCKED_OBJECT)
        );
        assert_eq!(
            qualify_write(
                ATTACH_OBJECT,
                FLAG_OBJECT_FOUND | FLAG_PROXY_ONLY | FLAG_SDK_QUALIFIED,
                "Material"
            ),
            Ok(DECISION_REFUSE_PROXY_ONLY)
        );
        assert_eq!(
            qualify_write(ATTACH_OBJECT, FLAG_OBJECT_FOUND, "Material"),
            Ok(DECISION_REFUSE_SDK_UNQUALIFIED)
        );
        assert_eq!(
            qualify_write(
                ATTACH_OBJECT,
                FLAG_OBJECT_FOUND | FLAG_SDK_QUALIFIED,
                "Material"
            ),
            Ok(DECISION_ALLOW_SET)
        );
        assert_eq!(
            qualify_write(
                ATTACH_OBJECT,
                FLAG_OBJECT_FOUND | FLAG_SDK_QUALIFIED | FLAG_REMOVING | FLAG_HAS_EXISTING,
                "Material"
            ),
            Ok(DECISION_ALLOW_REMOVE)
        );
        assert_eq!(
            qualify_write(
                ATTACH_OBJECT,
                FLAG_OBJECT_FOUND | FLAG_SDK_QUALIFIED | FLAG_REMOVING,
                "Material"
            ),
            Ok(DECISION_NOOP_UNCHANGED)
        );
        assert_eq!(
            qualify_write(
                ATTACH_OBJECT,
                FLAG_OBJECT_FOUND | FLAG_SDK_QUALIFIED | FLAG_HAS_EXISTING | FLAG_SAME_VALUE,
                "Material"
            ),
            Ok(DECISION_NOOP_UNCHANGED)
        );
        assert_eq!(
            qualify_write(99, FLAG_OBJECT_FOUND, "Material"),
            Ok(DECISION_REFUSE_INVALID_ATTACH_TARGET)
        );
        assert_eq!(qualify_write(ATTACH_OBJECT, 1 << 31, "Material"), Err(-1));
    }

    #[test]
    fn attributes_policy_does_not_require_object_sdk_probe() {
        assert_eq!(
            qualify_write(ATTACH_ATTRIBUTES, FLAG_OBJECT_FOUND, "Material"),
            Ok(DECISION_ALLOW_SET)
        );
        assert_eq!(
            qualify_write(
                ATTACH_ATTRIBUTES,
                FLAG_OBJECT_FOUND | FLAG_REMOVING | FLAG_HAS_EXISTING,
                ".hidden"
            ),
            Ok(DECISION_ALLOW_REMOVE)
        );
    }
}
