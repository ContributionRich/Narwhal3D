//! Host/contract test cases retired from `spike/portfolio_review/test_metadata.py`
//! for user-text policy classification and qualification into `pure_core` Rust tests.

use narwhal_pure_core::user_text_policy::{
    classify_key, qualify_write, ATTACH_OBJECT, DECISION_ALLOW_REMOVE, DECISION_ALLOW_SET,
    DECISION_NOOP_UNCHANGED, DECISION_REFUSE_LOCKED_OBJECT, DECISION_REFUSE_MISSING_OBJECT,
    DECISION_REFUSE_PROXY_ONLY, DECISION_REFUSE_RESERVED_IDENTITY_KEY,
    DECISION_REFUSE_RESERVED_MASTER_KEY, DECISION_REFUSE_RESERVED_RECIPE_KEY,
    DECISION_REFUSE_SDK_UNQUALIFIED, FLAG_HAS_EXISTING, FLAG_OBJECT_FOUND, FLAG_OBJECT_LOCKED,
    FLAG_PROXY_ONLY, FLAG_REMOVING, FLAG_SDK_QUALIFIED, KEY_ALLOWED, KEY_EMPTY, KEY_NUL_BYTE,
    KEY_RESERVED_IDENTITY, KEY_RESERVED_MASTER, KEY_RESERVED_RECIPE, KEY_WHITESPACE_ONLY,
    USER_TEXT_POLICY_ABI_VERSION,
};

#[test]
fn classify_user_text_key_allowed_invalid_and_reserved_namespaces() {
    for allowed in ["Material", ".hidden", "Part:Code"] {
        assert_eq!(classify_key(allowed), KEY_ALLOWED, "{allowed}");
    }
    assert_eq!(classify_key(""), KEY_EMPTY);
    assert_eq!(classify_key("  \t "), KEY_WHITESPACE_ONLY);
    assert_eq!(classify_key("bad\0key"), KEY_NUL_BYTE);
    assert_eq!(classify_key("Narwhal3D:Recipe"), KEY_RESERVED_RECIPE);
    assert_eq!(classify_key(" narwhal3d:recipe "), KEY_RESERVED_RECIPE);

    for master_key in [
        "Narwhal3D:KernelShape",
        "Narwhal3D:Representation",
        "Narwhal3D:DocumentForm",
        "Narwhal3D:NativeMasterSHA256",
    ] {
        assert_eq!(
            classify_key(master_key),
            KEY_RESERVED_MASTER,
            "{master_key}"
        );
    }

    for identity_key in [
        "Narwhal3D:Picture",
        "Narwhal3D:LibraryPicture",
        "Narwhal3D:Cage",
        "Narwhal3D:SnapFeature",
        "NarwhalAI.Batch",
        "NarwhalAI.Component",
    ] {
        assert_eq!(
            classify_key(identity_key),
            KEY_RESERVED_IDENTITY,
            "{identity_key}"
        );
    }
}

#[test]
fn qualify_object_user_text_all_decision_branches() {
    assert_eq!(
        qualify_write(ATTACH_OBJECT, 0, "Material"),
        Ok(DECISION_REFUSE_MISSING_OBJECT)
    );
    let found_sdk = FLAG_OBJECT_FOUND | FLAG_SDK_QUALIFIED;
    assert_eq!(
        qualify_write(ATTACH_OBJECT, found_sdk, "Narwhal3D:Recipe"),
        Ok(DECISION_REFUSE_RESERVED_RECIPE_KEY)
    );
    assert_eq!(
        qualify_write(ATTACH_OBJECT, found_sdk, "Narwhal3D:KernelShape"),
        Ok(DECISION_REFUSE_RESERVED_MASTER_KEY)
    );
    assert_eq!(
        qualify_write(ATTACH_OBJECT, found_sdk, "NarwhalAI.Batch"),
        Ok(DECISION_REFUSE_RESERVED_IDENTITY_KEY)
    );
    assert_eq!(
        qualify_write(ATTACH_OBJECT, found_sdk | FLAG_OBJECT_LOCKED, "Material"),
        Ok(DECISION_REFUSE_LOCKED_OBJECT)
    );
    assert_eq!(
        qualify_write(ATTACH_OBJECT, found_sdk | FLAG_PROXY_ONLY, "Material"),
        Ok(DECISION_REFUSE_PROXY_ONLY)
    );
    assert_eq!(
        qualify_write(ATTACH_OBJECT, FLAG_OBJECT_FOUND, "Material"),
        Ok(DECISION_REFUSE_SDK_UNQUALIFIED)
    );
    assert_eq!(
        qualify_write(ATTACH_OBJECT, found_sdk, "Material"),
        Ok(DECISION_ALLOW_SET)
    );
    assert_eq!(
        qualify_write(
            ATTACH_OBJECT,
            found_sdk | FLAG_REMOVING | FLAG_HAS_EXISTING,
            "Material"
        ),
        Ok(DECISION_ALLOW_REMOVE)
    );
    assert_eq!(
        qualify_write(ATTACH_OBJECT, found_sdk | FLAG_REMOVING, "Material"),
        Ok(DECISION_NOOP_UNCHANGED)
    );
}

#[cfg(feature = "c-abi")]
#[test]
fn user_text_policy_c_abi_version_classification_and_qualification() {
    extern "C" {
        fn narwhal_pure_core_user_text_policy_abi() -> u32;
        fn narwhal_pure_core_classify_user_text_key(key: *const u8, length: usize) -> i32;
        fn narwhal_pure_core_qualify_object_user_text(
            attach_to: u32,
            flags: u32,
            key: *const u8,
            length: usize,
        ) -> i32;
    }

    assert_eq!(
        unsafe { narwhal_pure_core_user_text_policy_abi() },
        USER_TEXT_POLICY_ABI_VERSION
    );

    let key = b"Material";
    let recipe = b"Narwhal3D:Recipe";
    let found_sdk = FLAG_OBJECT_FOUND | FLAG_SDK_QUALIFIED;
    unsafe {
        assert_eq!(
            narwhal_pure_core_classify_user_text_key(key.as_ptr(), key.len()),
            KEY_ALLOWED
        );
        assert_eq!(
            narwhal_pure_core_classify_user_text_key(recipe.as_ptr(), recipe.len()),
            KEY_RESERVED_RECIPE
        );
        assert_eq!(
            narwhal_pure_core_qualify_object_user_text(
                ATTACH_OBJECT,
                found_sdk,
                key.as_ptr(),
                key.len()
            ),
            DECISION_ALLOW_SET
        );
        assert_eq!(
            narwhal_pure_core_qualify_object_user_text(
                ATTACH_OBJECT,
                found_sdk | FLAG_REMOVING | FLAG_HAS_EXISTING,
                key.as_ptr(),
                key.len()
            ),
            DECISION_ALLOW_REMOVE
        );
        assert_eq!(
            narwhal_pure_core_qualify_object_user_text(
                ATTACH_OBJECT,
                found_sdk | FLAG_REMOVING,
                key.as_ptr(),
                key.len()
            ),
            DECISION_NOOP_UNCHANGED
        );
        // ABI refusals: invalid UTF-8, null pointer with nonzero len, unknown flags, > 1 MiB key
        assert_eq!(
            narwhal_pure_core_classify_user_text_key([0xff].as_ptr(), 1),
            -1
        );
        assert_eq!(
            narwhal_pure_core_classify_user_text_key(std::ptr::null(), 1),
            -1
        );
        assert_eq!(
            narwhal_pure_core_qualify_object_user_text(
                ATTACH_OBJECT,
                1 << 30,
                key.as_ptr(),
                key.len()
            ),
            -1
        );
        let oversized = vec![b'a'; 1024 * 1024 + 1];
        assert_eq!(
            narwhal_pure_core_classify_user_text_key(oversized.as_ptr(), oversized.len()),
            -1
        );
    }
}
