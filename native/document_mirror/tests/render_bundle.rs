// SPDX-License-Identifier: GPL-3.0-or-later
//! #672 historical render tables: exact content-tree and RDK XML bundle tests.
//!
//! Expected values come from fixture literals and an independent raw-byte decoder
//! using literal offsets from `include/narwhal_render_bundle.h`.

use narwhal_document_mirror::render_bundle::*;
use sha2::{Digest, Sha256};
use std::{
    ffi::c_void,
    ptr::{null, null_mut},
    sync::Mutex,
};

static SERIAL: Mutex<()> = Mutex::new(());
fn serial() -> std::sync::MutexGuard<'static, ()> {
    let guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    assert_eq!(
        narwhal_render_bundle_open_v1(),
        NRB_OK,
        "prior test must leave render bundle service open and drained"
    );
    guard
}

struct ScopedTokens(Vec<u64>);

impl ScopedTokens {
    fn new() -> Self {
        Self(Vec::new())
    }
    fn push(&mut self, tok: u64) {
        self.0.push(tok);
    }
    fn pop_release(&mut self) -> i32 {
        match self.0.pop() {
            Some(tok) => narwhal_render_bundle_release_v1(tok),
            None => NRB_ABSENT,
        }
    }
}

impl Drop for ScopedTokens {
    fn drop(&mut self) {
        for tok in self.0.drain(..) {
            let _ = narwhal_render_bundle_release_v1(tok);
        }
    }
}

struct ScopedSdkReset;

impl Drop for ScopedSdkReset {
    fn drop(&mut self) {
        let clear = SdkOpsV1 {
            abi_version: 1,
            record_size: std::mem::size_of::<SdkOpsV1>() as u32,
            extract: None,
            replace: None,
            sdk_ctx: null_mut(),
        };
        unsafe {
            let _ = narwhal_render_bundle_register_sdk_v1(&clear);
        }
        let _ = narwhal_render_bundle_close_v1();
        let _ = narwhal_render_bundle_open_v1();
    }
}

const PARENT_P: [u8; 16] = [
    0x70, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01,
];
const CHILD_C: [u8; 16] = [
    0x70, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x02,
];
const GRANDCHILD_G: [u8; 16] = [
    0x70, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x03,
];
const ENV_E: [u8; 16] = [
    0x70, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x04,
];

const PARENT_XML: &str = concat!(
    r#"<material instance-name="StaleParent" instance-id="70000000-0000-0000-0000-000000000098">"#,
    r#"<texture instance-name="StaleChild" instance-id="70000000-0000-0000-0000-000000000099" child-slot-name="text">"#,
    r#"<parameters><parameter name="text-double-amount" type="double">0.25</parameter></parameters>"#,
    r#"<texture instance-name="StaleGrandchild" child-slot-name="bump"/>"#,
    r#"</texture></material>"#,
);
const ENV_XML: &str =
    r#"<environment plug-in-id="16592D58-4A2F-401D-BF5E-3B87741C1B1B" instance-name="Sky"/>"#;
const RDK_DOC_XML: &str = r#"<rdk-doc><ground-plane><enabled type="bool">true</enabled><altitude type="double">11</altitude></ground-plane></rdk-doc>"#;
const SENTINEL_TOKEN: u64 = 0xDEAD_BEEF_CAFE_BABEu64;

fn u32_at(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap())
}
fn i32_at(bytes: &[u8], at: usize) -> i32 {
    i32::from_le_bytes(bytes[at..at + 4].try_into().unwrap())
}
fn u64_at(bytes: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap())
}

struct DecodedChild {
    id: [u8; 16],
    parent_node_index: u32,
    depth: u32,
    name_is_set: bool,
    name: String,
}

struct DecodedContent {
    kind: u32,
    component_index: i32,
    name_is_set: bool,
    id: [u8; 16],
    name: String,
    xml: String,
    children: Vec<DecodedChild>,
}

struct DecodedStream {
    header_flags: u32,
    token: u64,
    contents: Vec<DecodedContent>,
    rdk_xml: String,
    archive: Option<(Vec<u8>, [u8; 32])>,
}

/// Independent decoder using literal byte offsets from narwhal_render_bundle.h.
fn decode_raw_wire(bytes: &[u8]) -> DecodedStream {
    assert!(bytes.len() >= 48);
    assert_eq!(u32_at(bytes, 0), 1, "header abi_version");
    assert_eq!(u32_at(bytes, 4), 48, "header record_size");
    assert_eq!(u32_at(bytes, 8), 1, "header kind");
    let header_flags = u32_at(bytes, 12);
    let token = u64_at(bytes, 16);
    let content_count = u64_at(bytes, 24);
    let total_children = u64_at(bytes, 32);
    let rdk_xml_len = u64_at(bytes, 40);

    let mut at = 48usize;
    let mut contents = Vec::new();
    let mut seen_children = 0u64;
    for _ in 0..content_count {
        assert_eq!(u32_at(bytes, at), 1, "content abi_version");
        let rec_size = u32_at(bytes, at + 4) as usize;
        assert_eq!(u32_at(bytes, at + 8), 2, "content kind tag");
        let kind = u32_at(bytes, at + 12);
        let component_index = i32_at(bytes, at + 16);
        let flags = u32_at(bytes, at + 20);
        let id: [u8; 16] = bytes[at + 24..at + 40].try_into().unwrap();
        let child_count = u32_at(bytes, at + 40);
        let name_len = u32_at(bytes, at + 44) as usize;
        let xml_len = u64_at(bytes, at + 48) as usize;
        assert_eq!(rec_size, 56 + name_len + xml_len);
        let name = std::str::from_utf8(&bytes[at + 56..at + 56 + name_len])
            .unwrap()
            .to_owned();
        let xml = std::str::from_utf8(&bytes[at + 56 + name_len..at + rec_size])
            .unwrap()
            .to_owned();
        at += rec_size;

        let mut children = Vec::new();
        for _ in 0..child_count {
            assert_eq!(u32_at(bytes, at), 1, "child abi_version");
            let c_size = u32_at(bytes, at + 4) as usize;
            assert_eq!(u32_at(bytes, at + 8), 3, "child kind tag");
            let c_flags = u32_at(bytes, at + 12);
            let cid: [u8; 16] = bytes[at + 16..at + 32].try_into().unwrap();
            let parent_node_index = u32_at(bytes, at + 32);
            let depth = u32_at(bytes, at + 36);
            let cname_len = u64_at(bytes, at + 40) as usize;
            assert_eq!(c_size, 48 + cname_len);
            let cname = std::str::from_utf8(&bytes[at + 48..at + c_size])
                .unwrap()
                .to_owned();
            at += c_size;
            children.push(DecodedChild {
                id: cid,
                parent_node_index,
                depth,
                name_is_set: (c_flags & 1) != 0,
                name: cname,
            });
            seen_children += 1;
        }

        contents.push(DecodedContent {
            kind,
            component_index,
            name_is_set: (flags & 1) != 0,
            id,
            name,
            xml,
            children,
        });
    }
    assert_eq!(seen_children, total_children);

    assert_eq!(u32_at(bytes, at), 1, "rdk abi_version");
    let r_size = u32_at(bytes, at + 4) as usize;
    assert_eq!(u32_at(bytes, at + 8), 4, "rdk kind tag");
    assert_eq!(u32_at(bytes, at + 12), 0, "rdk reserved");
    let r_len = u64_at(bytes, at + 16);
    assert_eq!(r_len, rdk_xml_len);
    assert_eq!(r_size, 24 + r_len as usize);
    let rdk_xml = std::str::from_utf8(&bytes[at + 24..at + r_size])
        .unwrap()
        .to_owned();
    at += r_size;

    let archive = if (header_flags & 1) != 0 {
        assert_eq!(u32_at(bytes, at), 1, "archive abi_version");
        let a_size = u32_at(bytes, at + 4) as usize;
        assert_eq!(u32_at(bytes, at + 8), 5, "archive kind tag");
        assert_eq!(u32_at(bytes, at + 12), 0, "archive reserved");
        let a_len = u64_at(bytes, at + 16) as usize;
        assert_eq!(a_size, 56 + a_len);
        let sha: [u8; 32] = bytes[at + 24..at + 56].try_into().unwrap();
        let data = bytes[at + 56..at + a_size].to_vec();
        at += a_size;
        Some((data, sha))
    } else {
        None
    };
    assert_eq!(at, bytes.len());
    DecodedStream {
        header_flags,
        token,
        contents,
        rdk_xml,
        archive,
    }
}

/// Build a literal input manifest buffer independently (without calling `encode_manifest`).
fn build_literal_manifest(userdata_on_child: bool) -> Vec<u8> {
    let mut out = Vec::new();
    let p_name = b"Parent";
    let p_xml = PARENT_XML.as_bytes();
    let c_name = b"Child";
    let g_name = b"Grandchild";
    let e_name = b"Sky";
    let e_xml = ENV_XML.as_bytes();
    let rdk = RDK_DOC_XML.as_bytes();

    // Header (48)
    out.extend_from_slice(&1u32.to_le_bytes());
    out.extend_from_slice(&48u32.to_le_bytes());
    out.extend_from_slice(&1u32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&0u64.to_le_bytes());
    out.extend_from_slice(&2u64.to_le_bytes()); // 2 top-level contents
    out.extend_from_slice(&2u64.to_le_bytes()); // 2 child/descendant nodes
    out.extend_from_slice(&(rdk.len() as u64).to_le_bytes());

    // Content 0: Material Parent P
    let c0_size = (56 + p_name.len() + p_xml.len()) as u32;
    out.extend_from_slice(&1u32.to_le_bytes());
    out.extend_from_slice(&c0_size.to_le_bytes());
    out.extend_from_slice(&2u32.to_le_bytes());
    out.extend_from_slice(&1u32.to_le_bytes()); // material
    out.extend_from_slice(&0i32.to_le_bytes()); // index 0
    out.extend_from_slice(&1u32.to_le_bytes()); // name_is_set
    out.extend_from_slice(&PARENT_P);
    out.extend_from_slice(&2u32.to_le_bytes()); // 2 descendants (C, G)
    out.extend_from_slice(&(p_name.len() as u32).to_le_bytes());
    out.extend_from_slice(&(p_xml.len() as u64).to_le_bytes());
    out.extend_from_slice(p_name);
    out.extend_from_slice(p_xml);

    // Child 0: Child C (direct child of P)
    let ch0_size = (48 + c_name.len()) as u32;
    let ch0_flags = if userdata_on_child { 1u32 | 2u32 } else { 1u32 };
    out.extend_from_slice(&1u32.to_le_bytes());
    out.extend_from_slice(&ch0_size.to_le_bytes());
    out.extend_from_slice(&3u32.to_le_bytes());
    out.extend_from_slice(&ch0_flags.to_le_bytes());
    out.extend_from_slice(&CHILD_C);
    out.extend_from_slice(&u32::MAX.to_le_bytes());
    out.extend_from_slice(&1u32.to_le_bytes());
    out.extend_from_slice(&(c_name.len() as u64).to_le_bytes());
    out.extend_from_slice(c_name);

    // Child 1: Grandchild G (child of Child C at index 0, depth 2)
    let ch1_size = (48 + g_name.len()) as u32;
    out.extend_from_slice(&1u32.to_le_bytes());
    out.extend_from_slice(&ch1_size.to_le_bytes());
    out.extend_from_slice(&3u32.to_le_bytes());
    out.extend_from_slice(&1u32.to_le_bytes());
    out.extend_from_slice(&GRANDCHILD_G);
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&2u32.to_le_bytes());
    out.extend_from_slice(&(g_name.len() as u64).to_le_bytes());
    out.extend_from_slice(g_name);

    // Content 1: Environment Sky (index 2, demonstrating gap preservation)
    let c1_size = (56 + e_name.len() + e_xml.len()) as u32;
    out.extend_from_slice(&1u32.to_le_bytes());
    out.extend_from_slice(&c1_size.to_le_bytes());
    out.extend_from_slice(&2u32.to_le_bytes());
    out.extend_from_slice(&2u32.to_le_bytes()); // environment
    out.extend_from_slice(&2i32.to_le_bytes()); // index 2
    out.extend_from_slice(&1u32.to_le_bytes());
    out.extend_from_slice(&ENV_E);
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&(e_name.len() as u32).to_le_bytes());
    out.extend_from_slice(&(e_xml.len() as u64).to_le_bytes());
    out.extend_from_slice(e_name);
    out.extend_from_slice(e_xml);

    // RDK XML record
    let r_size = (24 + rdk.len()) as u32;
    out.extend_from_slice(&1u32.to_le_bytes());
    out.extend_from_slice(&r_size.to_le_bytes());
    out.extend_from_slice(&4u32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&(rdk.len() as u64).to_le_bytes());
    out.extend_from_slice(rdk);
    out
}

fn read_checked(token: u64) -> Vec<u8> {
    let needed = unsafe { narwhal_render_bundle_read_v1(token, null_mut(), 0) };
    assert!(needed > 48, "needed={needed}");
    let mut short = vec![0xA5u8; (needed as usize) - 1];
    let got_short =
        unsafe { narwhal_render_bundle_read_v1(token, short.as_mut_ptr(), short.len()) };
    assert_eq!(got_short, needed);
    assert!(
        short.iter().all(|&b| b == 0xA5),
        "insufficient capacity must leave output untouched"
    );

    let mut buf = vec![0x5Au8; needed as usize];
    let got = unsafe { narwhal_render_bundle_read_v1(token, buf.as_mut_ptr(), buf.len()) };
    assert_eq!(got, needed);
    buf
}

#[test]
fn literal_content_tree_rdk_xml_and_replace_roundtrip() {
    let _guard = serial();
    assert_eq!(narwhal_render_bundle_abi(), 1);

    let raw_manifest = build_literal_manifest(false);
    let req = ExtractRequestV1 {
        abi_version: 1,
        record_size: std::mem::size_of::<ExtractRequestV1>() as u32,
        flags: NRB_EXTRACT_DIRECT_MANIFEST,
        reserved: 0,
        input_bytes: raw_manifest.as_ptr(),
        input_len: raw_manifest.len() as u64,
        sdk_extract: None,
        sdk_ctx: null_mut(),
    };
    let mut token = SENTINEL_TOKEN;
    assert_eq!(
        unsafe { narwhal_render_bundle_extract_v1(&req, &mut token) },
        NRB_OK
    );
    assert_ne!(token, 0);
    assert_ne!(token, SENTINEL_TOKEN);

    let bytes = read_checked(token);
    let decoded = decode_raw_wire(&bytes);
    assert_eq!(decoded.header_flags, 0);
    assert_eq!(decoded.token, token);
    assert_eq!(decoded.contents.len(), 2);
    assert_eq!(decoded.contents[0].kind, 1);
    assert_eq!(decoded.contents[0].component_index, 0);
    assert!(decoded.contents[0].name_is_set);
    assert_eq!(decoded.contents[0].id, PARENT_P);
    assert_eq!(decoded.contents[0].name, "Parent");
    assert_eq!(decoded.contents[0].xml, PARENT_XML);
    assert!(decoded.contents[0]
        .xml
        .contains(r#"child-slot-name="text""#));
    assert!(decoded.contents[0].xml.contains(">0.25</parameter>"));
    assert_eq!(decoded.contents[0].children.len(), 2);
    assert_eq!(decoded.contents[0].children[0].id, CHILD_C);
    assert_eq!(decoded.contents[0].children[0].name, "Child");
    assert!(decoded.contents[0].children[0].name_is_set);
    assert_eq!(decoded.contents[0].children[0].parent_node_index, u32::MAX);
    assert_eq!(decoded.contents[0].children[0].depth, 1);
    assert_eq!(decoded.contents[0].children[1].id, GRANDCHILD_G);
    assert_eq!(decoded.contents[0].children[1].name, "Grandchild");
    assert_eq!(decoded.contents[0].children[1].parent_node_index, 0);
    assert_eq!(decoded.contents[0].children[1].depth, 2);
    assert_eq!(decoded.contents[1].kind, 2);
    assert_eq!(decoded.contents[1].component_index, 2);
    assert_eq!(decoded.contents[1].id, ENV_E);
    assert_eq!(decoded.contents[1].name, "Sky");
    assert_eq!(decoded.contents[1].xml, ENV_XML);
    assert_eq!(decoded.rdk_xml, RDK_DOC_XML);
    assert!(decoded
        .rdk_xml
        .contains("<altitude type=\"double\">11</altitude>"));
    assert!(decoded.archive.is_none());

    // Replace route: callback receives canonical bundle bytes and target archive, emits produced archive.
    struct ReplaceCbCtx {
        captured_bundle: Vec<u8>,
        captured_target: Vec<u8>,
        captured_archive: Vec<u8>,
    }
    unsafe extern "C" fn test_replace_cb(
        ctx: *mut c_void,
        bundle_ptr: *const u8,
        bundle_len: usize,
        target_ptr: *const u8,
        target_len: usize,
        emit: EmitFn,
        emit_ctx: *mut c_void,
    ) -> i32 {
        let state = &mut *(ctx as *mut ReplaceCbCtx);
        state
            .captured_bundle
            .extend_from_slice(std::slice::from_raw_parts(bundle_ptr, bundle_len));
        state
            .captured_target
            .extend_from_slice(std::slice::from_raw_parts(target_ptr, target_len));
        let produced = b"PRODUCED-3DM-ARCHIVE-WITH-RENDER-BUNDLE";
        state.captured_archive.extend_from_slice(produced);
        match emit {
            Some(f) => f(emit_ctx, produced.as_ptr(), produced.len()),
            None => NRB_INVALID,
        }
    }

    let target = b"TARGET-3DM-SOURCE-RECORDS".to_vec();
    let mut cb_ctx = ReplaceCbCtx {
        captured_bundle: Vec::new(),
        captured_target: Vec::new(),
        captured_archive: Vec::new(),
    };
    let rep_req = ReplaceRequestV1 {
        abi_version: 1,
        record_size: std::mem::size_of::<ReplaceRequestV1>() as u32,
        flags: 0,
        reserved: 0,
        bundle_token: token,
        target_archive: target.as_ptr(),
        target_archive_len: target.len() as u64,
        sdk_replace: Some(test_replace_cb),
        sdk_ctx: (&mut cb_ctx as *mut ReplaceCbCtx).cast::<c_void>(),
    };
    let mut rep_token = SENTINEL_TOKEN;
    assert_eq!(
        unsafe { narwhal_render_bundle_replace_v1(&rep_req, &mut rep_token) },
        NRB_OK
    );
    assert_eq!(cb_ctx.captured_target, b"TARGET-3DM-SOURCE-RECORDS");
    let cb_parsed = decode_raw_wire(&cb_ctx.captured_bundle);
    assert_eq!(cb_parsed.header_flags, 0);
    assert_eq!(cb_parsed.contents[0].id, PARENT_P);
    assert_eq!(cb_parsed.contents[0].children[0].id, CHILD_C);
    assert_eq!(cb_parsed.rdk_xml, RDK_DOC_XML);
    assert_ne!(rep_token, 0);
    assert_ne!(rep_token, token);

    let rep_bytes = read_checked(rep_token);
    let rep_decoded = decode_raw_wire(&rep_bytes);
    assert_eq!(rep_decoded.header_flags, NRB_HEADER_HAS_ARCHIVE);
    assert_eq!(rep_decoded.token, rep_token);
    assert_eq!(rep_decoded.contents[0].id, PARENT_P);
    assert_eq!(rep_decoded.contents[0].children[0].id, CHILD_C);
    assert_eq!(rep_decoded.rdk_xml, RDK_DOC_XML);
    let (arch_bytes, arch_sha) = rep_decoded.archive.expect("produced archive record");
    assert_eq!(arch_bytes, cb_ctx.captured_archive);
    let expected_sha: [u8; 32] = Sha256::digest(&arch_bytes).into();
    assert_eq!(arch_sha, expected_sha);

    assert_eq!(narwhal_render_bundle_release_v1(token), NRB_OK);
    assert_eq!(narwhal_render_bundle_release_v1(rep_token), NRB_OK);
}

#[test]
fn descendant_userdata_refuses_without_creating_token() {
    let _guard = serial();
    let bad_manifest = build_literal_manifest(true);
    let req = ExtractRequestV1 {
        abi_version: 1,
        record_size: std::mem::size_of::<ExtractRequestV1>() as u32,
        flags: NRB_EXTRACT_DIRECT_MANIFEST,
        reserved: 0,
        input_bytes: bad_manifest.as_ptr(),
        input_len: bad_manifest.len() as u64,
        sdk_extract: None,
        sdk_ctx: null_mut(),
    };
    let mut token = SENTINEL_TOKEN;
    assert_eq!(
        unsafe { narwhal_render_bundle_extract_v1(&req, &mut token) },
        NRB_USERDATA
    );
    assert_eq!(token, SENTINEL_TOKEN);

    // Also via archive SDK callback returning NRB_USERDATA.
    unsafe extern "C" fn userdata_cb(
        _ctx: *mut c_void,
        _arch: *const u8,
        _len: usize,
        _emit: EmitFn,
        _emit_ctx: *mut c_void,
    ) -> i32 {
        NRB_USERDATA
    }
    let archive = b"3dm-with-child-userdata";
    let arch_req = ExtractRequestV1 {
        abi_version: 1,
        record_size: std::mem::size_of::<ExtractRequestV1>() as u32,
        flags: NRB_EXTRACT_ARCHIVE,
        reserved: 0,
        input_bytes: archive.as_ptr(),
        input_len: archive.len() as u64,
        sdk_extract: Some(userdata_cb),
        sdk_ctx: null_mut(),
    };
    assert_eq!(
        unsafe { narwhal_render_bundle_extract_v1(&arch_req, &mut token) },
        NRB_USERDATA
    );
    assert_eq!(token, SENTINEL_TOKEN);
}

#[test]
fn malformed_abi_version_capacity_aliasing_and_tree_are_refused() {
    let _guard = serial();
    let raw_manifest = build_literal_manifest(false);
    let mut token = SENTINEL_TOKEN;

    // Null pointers.
    assert_eq!(
        unsafe { narwhal_render_bundle_extract_v1(null(), &mut token) },
        NRB_INVALID
    );
    assert_eq!(token, SENTINEL_TOKEN);
    let valid_req = ExtractRequestV1 {
        abi_version: 1,
        record_size: std::mem::size_of::<ExtractRequestV1>() as u32,
        flags: NRB_EXTRACT_DIRECT_MANIFEST,
        reserved: 0,
        input_bytes: raw_manifest.as_ptr(),
        input_len: raw_manifest.len() as u64,
        sdk_extract: None,
        sdk_ctx: null_mut(),
    };
    assert_eq!(
        unsafe { narwhal_render_bundle_extract_v1(&valid_req, null_mut()) },
        NRB_INVALID
    );

    // Bad ABI version, bad record_size, nonzero reserved, bad flags, count overflow, aliasing.
    let mut bad = ExtractRequestV1 {
        abi_version: 2,
        ..valid_req
    };
    assert_eq!(
        unsafe { narwhal_render_bundle_extract_v1(&bad, &mut token) },
        NRB_INVALID
    );
    bad.abi_version = 1;
    bad.record_size -= 1;
    assert_eq!(
        unsafe { narwhal_render_bundle_extract_v1(&bad, &mut token) },
        NRB_INVALID
    );
    bad.record_size = std::mem::size_of::<ExtractRequestV1>() as u32;
    bad.reserved = 1;
    assert_eq!(
        unsafe { narwhal_render_bundle_extract_v1(&bad, &mut token) },
        NRB_INVALID
    );
    bad.reserved = 0;
    bad.flags = 99;
    assert_eq!(
        unsafe { narwhal_render_bundle_extract_v1(&bad, &mut token) },
        NRB_INVALID
    );
    bad.flags = NRB_EXTRACT_DIRECT_MANIFEST;
    bad.input_len = u64::MAX;
    assert_eq!(
        unsafe { narwhal_render_bundle_extract_v1(&bad, &mut token) },
        NRB_LIMIT
    );
    assert_eq!(token, SENTINEL_TOKEN);

    // Aliasing: buffer holds the complete aligned manifest; prove separate token succeeds first,
    // then require NRB_INVALID when token overlaps input_bytes.
    #[repr(C, align(8))]
    struct AlignedBuf([u8; 4096]);
    let mut aliased = AlignedBuf([0u8; 4096]);
    assert!(raw_manifest.len() <= aliased.0.len());
    aliased.0[..raw_manifest.len()].copy_from_slice(&raw_manifest);
    let aliased_req = ExtractRequestV1 {
        abi_version: 1,
        record_size: std::mem::size_of::<ExtractRequestV1>() as u32,
        flags: NRB_EXTRACT_DIRECT_MANIFEST,
        reserved: 0,
        input_bytes: aliased.0.as_ptr(),
        input_len: raw_manifest.len() as u64,
        sdk_extract: None,
        sdk_ctx: null_mut(),
    };
    let mut separate_tok = 0u64;
    assert_eq!(
        unsafe { narwhal_render_bundle_extract_v1(&aliased_req, &mut separate_tok) },
        NRB_OK
    );
    assert_eq!(narwhal_render_bundle_release_v1(separate_tok), NRB_OK);

    let alias_tok = aliased.0.as_mut_ptr().cast::<u64>();
    assert_eq!(
        unsafe { narwhal_render_bundle_extract_v1(&aliased_req, alias_tok) },
        NRB_INVALID
    );

    // No registered backend when flags == NRB_EXTRACT_ARCHIVE and sdk_extract == None.
    let no_backend = ExtractRequestV1 {
        abi_version: 1,
        record_size: std::mem::size_of::<ExtractRequestV1>() as u32,
        flags: NRB_EXTRACT_ARCHIVE,
        reserved: 0,
        input_bytes: b"archive".as_ptr(),
        input_len: 7,
        sdk_extract: None,
        sdk_ctx: null_mut(),
    };
    assert_eq!(
        unsafe { narwhal_render_bundle_extract_v1(&no_backend, &mut token) },
        NRB_NO_BACKEND
    );

    // Truncated manifest, trailing byte, invalid UTF-8, nil UUID, bad parent index, bad depth.
    let mut truncated = raw_manifest[..raw_manifest.len() - 1].to_vec();
    let mut bad_m = valid_req;
    bad_m.input_bytes = truncated.as_ptr();
    bad_m.input_len = truncated.len() as u64;
    assert_eq!(
        unsafe { narwhal_render_bundle_extract_v1(&bad_m, &mut token) },
        NRB_INVALID
    );

    truncated = raw_manifest.clone();
    truncated.push(0);
    bad_m.input_bytes = truncated.as_ptr();
    bad_m.input_len = truncated.len() as u64;
    assert_eq!(
        unsafe { narwhal_render_bundle_extract_v1(&bad_m, &mut token) },
        NRB_INVALID
    );

    // Corrupt Parent P's UTF-8 name byte.
    let mut bad_utf8 = raw_manifest.clone();
    bad_utf8[48 + 56] = 0xFF;
    bad_m.input_bytes = bad_utf8.as_ptr();
    bad_m.input_len = bad_utf8.len() as u64;
    assert_eq!(
        unsafe { narwhal_render_bundle_extract_v1(&bad_m, &mut token) },
        NRB_INVALID
    );

    // Nil UUID on Parent P.
    let mut nil_id = raw_manifest.clone();
    nil_id[48 + 24..48 + 40].fill(0);
    bad_m.input_bytes = nil_id.as_ptr();
    bad_m.input_len = nil_id.len() as u64;
    assert_eq!(
        unsafe { narwhal_render_bundle_extract_v1(&bad_m, &mut token) },
        NRB_INVALID
    );

    // Invalid parent_node_index and invalid depth exercised directly through the raw decoder.
    let child0_at = 48 + 56 + b"Parent".len() + PARENT_XML.len();
    let mut bad_raw_parent = raw_manifest.clone();
    bad_raw_parent[child0_at + 32..child0_at + 36].copy_from_slice(&0u32.to_le_bytes());
    bad_m.input_bytes = bad_raw_parent.as_ptr();
    bad_m.input_len = bad_raw_parent.len() as u64;
    assert_eq!(
        unsafe { narwhal_render_bundle_extract_v1(&bad_m, &mut token) },
        NRB_INVALID
    );

    let mut bad_raw_depth = raw_manifest.clone();
    bad_raw_depth[child0_at + 36..child0_at + 40].copy_from_slice(&2u32.to_le_bytes());
    bad_m.input_bytes = bad_raw_depth.as_ptr();
    bad_m.input_len = bad_raw_depth.len() as u64;
    assert_eq!(
        unsafe { narwhal_render_bundle_extract_v1(&bad_m, &mut token) },
        NRB_INVALID
    );

    let child1_at = child0_at + 48 + b"Child".len();
    let mut bad_raw_grandchild_depth = raw_manifest.clone();
    bad_raw_grandchild_depth[child1_at + 36..child1_at + 40].copy_from_slice(&3u32.to_le_bytes());
    bad_m.input_bytes = bad_raw_grandchild_depth.as_ptr();
    bad_m.input_len = bad_raw_grandchild_depth.len() as u64;
    assert_eq!(
        unsafe { narwhal_render_bundle_extract_v1(&bad_m, &mut token) },
        NRB_INVALID
    );

    // Null output with nonzero capacity.
    assert_eq!(
        unsafe { narwhal_render_bundle_read_v1(1, null_mut(), 1) },
        -(NRB_INVALID as i64)
    );
    assert_eq!(token, SENTINEL_TOKEN);
}

#[test]
fn stale_release_cancel_and_lockfree_close_and_drain() {
    let _guard = serial();

    // Unknown / 0 token -> NRB_ABSENT.
    assert_eq!(
        unsafe { narwhal_render_bundle_read_v1(0, null_mut(), 0) },
        -(NRB_ABSENT as i64)
    );
    assert_eq!(narwhal_render_bundle_release_v1(0), NRB_ABSENT);

    // Extract one live bundle first.
    let raw_manifest = build_literal_manifest(false);
    let req = ExtractRequestV1 {
        abi_version: 1,
        record_size: std::mem::size_of::<ExtractRequestV1>() as u32,
        flags: NRB_EXTRACT_DIRECT_MANIFEST,
        reserved: 0,
        input_bytes: raw_manifest.as_ptr(),
        input_len: raw_manifest.len() as u64,
        sdk_extract: None,
        sdk_ctx: null_mut(),
    };
    let mut held_token = 0u64;
    assert_eq!(
        unsafe { narwhal_render_bundle_extract_v1(&req, &mut held_token) },
        NRB_OK
    );

    // Callback reentrancy test: proves Rust lock is NOT held during SDK callbacks, and
    // cancellation mid-callback prevents bundle publication.
    struct CbState {
        held_token: u64,
        cancel_self: bool,
        close_while_busy: bool,
        observed_needed: i64,
        observed_cancel_rc: i32,
        observed_close_rc: i32,
    }
    unsafe extern "C" fn reentrant_cb(
        ctx: *mut c_void,
        _arch: *const u8,
        _len: usize,
        emit: EmitFn,
        emit_ctx: *mut c_void,
    ) -> i32 {
        let state = &mut *(ctx as *mut CbState);
        // Re-enter read_v1 while callback runs (would deadlock if Rust lock were held).
        state.observed_needed = narwhal_render_bundle_read_v1(state.held_token, null_mut(), 0);
        if state.cancel_self {
            state.observed_cancel_rc = narwhal_render_bundle_cancel_v1();
        }
        if state.close_while_busy {
            state.observed_close_rc = narwhal_render_bundle_close_v1();
        }
        let m = build_literal_manifest(false);
        match emit {
            Some(f) => f(emit_ctx, m.as_ptr(), m.len()),
            None => NRB_INVALID,
        }
    }

    let mut cb_state = CbState {
        held_token,
        cancel_self: true,
        close_while_busy: false,
        observed_needed: 0,
        observed_cancel_rc: -1,
        observed_close_rc: -1,
    };
    let mut cancelled_token = SENTINEL_TOKEN;
    let cancel_req = ExtractRequestV1 {
        abi_version: 1,
        record_size: std::mem::size_of::<ExtractRequestV1>() as u32,
        flags: NRB_EXTRACT_ARCHIVE,
        reserved: 0,
        input_bytes: b"archive".as_ptr(),
        input_len: 7,
        sdk_extract: Some(reentrant_cb),
        sdk_ctx: (&mut cb_state as *mut CbState).cast::<c_void>(),
    };
    assert_eq!(
        unsafe { narwhal_render_bundle_extract_v1(&cancel_req, &mut cancelled_token) },
        NRB_CANCELLED
    );
    assert!(cb_state.observed_needed > 48);
    assert_eq!(cb_state.observed_cancel_rc, NRB_OK);
    assert_eq!(cancelled_token, SENTINEL_TOKEN);

    // Cancellation precedence: if callback cancels its op and then returns an error, NRB_CANCELLED wins.
    unsafe extern "C" fn cancel_then_err_cb(
        _ctx: *mut c_void,
        _arch: *const u8,
        _len: usize,
        _emit: EmitFn,
        _emit_ctx: *mut c_void,
    ) -> i32 {
        let _ = narwhal_render_bundle_cancel_v1();
        NRB_CORRUPT
    }
    let cancel_err_req = ExtractRequestV1 {
        sdk_extract: Some(cancel_then_err_cb),
        sdk_ctx: null_mut(),
        ..cancel_req
    };
    let mut cancel_err_tok = SENTINEL_TOKEN;
    assert_eq!(
        unsafe { narwhal_render_bundle_extract_v1(&cancel_err_req, &mut cancel_err_tok) },
        NRB_CANCELLED
    );
    assert_eq!(cancel_err_tok, SENTINEL_TOKEN);

    // Close-and-drain while held_token is still leased -> NRB_BUSY.
    assert_eq!(narwhal_render_bundle_close_v1(), NRB_BUSY);
    assert_eq!(narwhal_render_bundle_open_v1(), NRB_BUSY);

    // Closing rejects new acquisitions immediately.
    let mut rejected = SENTINEL_TOKEN;
    assert_eq!(
        unsafe { narwhal_render_bundle_extract_v1(&req, &mut rejected) },
        NRB_CLOSED
    );
    assert_eq!(rejected, SENTINEL_TOKEN);

    // Existing lease remains readable until released.
    let bytes = read_checked(held_token);
    assert_eq!(decode_raw_wire(&bytes).contents[0].id, PARENT_P);
    assert_eq!(narwhal_render_bundle_release_v1(held_token), NRB_OK);

    // Stale token after release -> NRB_STALE.
    assert_eq!(
        unsafe { narwhal_render_bundle_read_v1(held_token, null_mut(), 0) },
        -(NRB_STALE as i64)
    );
    assert_eq!(narwhal_render_bundle_release_v1(held_token), NRB_STALE);

    // All leases drained -> close returns NRB_OK; reopen succeeds; old token stays NRB_STALE.
    assert_eq!(narwhal_render_bundle_close_v1(), NRB_OK);
    assert_eq!(
        unsafe { narwhal_render_bundle_extract_v1(&req, &mut rejected) },
        NRB_CLOSED
    );
    assert_eq!(narwhal_render_bundle_open_v1(), NRB_OK);
    assert_eq!(narwhal_render_bundle_release_v1(held_token), NRB_STALE);
}

#[test]
fn safe_rust_wrapper_and_manifest_roundtrip_with_drop_cleanup() {
    let _guard = serial();
    let manifest = RenderBundleManifest {
        token: 0,
        contents: vec![RenderContentEntry {
            kind: ContentKind::Material,
            component_index: 0,
            id: PARENT_P,
            name_is_set: true,
            name: "Parent".to_string(),
            xml: PARENT_XML.to_string(),
            has_userdata: false,
            children: vec![
                RenderChildNode {
                    id: CHILD_C,
                    parent_node_index: u32::MAX,
                    depth: 1,
                    name_is_set: true,
                    name: "Child".to_string(),
                    has_userdata: false,
                },
                RenderChildNode {
                    id: GRANDCHILD_G,
                    parent_node_index: 0,
                    depth: 2,
                    name_is_set: true,
                    name: "Grandchild".to_string(),
                    has_userdata: false,
                },
            ],
        }],
        rdk_document_xml: RDK_DOC_XML.to_string(),
        produced_archive: None,
        produced_archive_sha256: None,
    };

    {
        let handle = RenderBundleHandle::from_manifest(&manifest).expect("extract handle");
        let decoded = handle.decode().expect("decode handle");
        assert_eq!(decoded.token, handle.token());
        assert_eq!(decoded.contents, manifest.contents);
        assert_eq!(decoded.rdk_document_xml, RDK_DOC_XML);
        // While handle is alive, close_v1 must report BUSY.
        assert_eq!(narwhal_render_bundle_close_v1(), NRB_BUSY);
    }
    // Dropping handle released the lease, so close_v1 drains cleanly now.
    assert_eq!(narwhal_render_bundle_close_v1(), NRB_OK);
    assert_eq!(narwhal_render_bundle_open_v1(), NRB_OK);
}

#[test]
fn register_sdk_and_replace_controls_and_tree_edge_cases() {
    let _guard = serial();

    // Invalid SDK ops registration refused.
    assert_eq!(
        unsafe { narwhal_render_bundle_register_sdk_v1(null()) },
        NRB_INVALID
    );
    let bad_ops = SdkOpsV1 {
        abi_version: 2,
        record_size: std::mem::size_of::<SdkOpsV1>() as u32,
        extract: None,
        replace: None,
        sdk_ctx: null_mut(),
    };
    assert_eq!(
        unsafe { narwhal_render_bundle_register_sdk_v1(&bad_ops) },
        NRB_INVALID
    );

    unsafe extern "C" fn reg_extract(
        _ctx: *mut c_void,
        _arch: *const u8,
        _len: usize,
        emit: EmitFn,
        emit_ctx: *mut c_void,
    ) -> i32 {
        let m = build_literal_manifest(false);
        match emit {
            Some(f) => f(emit_ctx, m.as_ptr(), m.len()),
            None => NRB_INVALID,
        }
    }
    unsafe extern "C" fn reg_replace(
        ctx: *mut c_void,
        bundle: *const u8,
        blen: usize,
        target: *const u8,
        tlen: usize,
        emit: EmitFn,
        emit_ctx: *mut c_void,
    ) -> i32 {
        if !ctx.is_null() {
            let saw_flags = ctx as *mut u32;
            let bytes = std::slice::from_raw_parts(bundle, blen);
            if bytes.len() >= 16 {
                *saw_flags = u32_at(bytes, 12);
            }
        }
        let mut out = std::slice::from_raw_parts(target, tlen).to_vec();
        out.extend_from_slice(b"+RENDER");
        match emit {
            Some(f) => f(emit_ctx, out.as_ptr(), out.len()),
            None => NRB_INVALID,
        }
    }

    let mut observed_bundle_flags = u32::MAX;
    let ops = SdkOpsV1 {
        abi_version: 1,
        record_size: std::mem::size_of::<SdkOpsV1>() as u32,
        extract: Some(reg_extract),
        replace: Some(reg_replace),
        sdk_ctx: (&mut observed_bundle_flags as *mut u32).cast::<c_void>(),
    };
    assert_eq!(
        unsafe { narwhal_render_bundle_register_sdk_v1(&ops) },
        NRB_OK
    );

    let ext_req = ExtractRequestV1 {
        abi_version: 1,
        record_size: std::mem::size_of::<ExtractRequestV1>() as u32,
        flags: NRB_EXTRACT_ARCHIVE,
        reserved: 0,
        input_bytes: b"SRC-3DM".as_ptr(),
        input_len: 7,
        sdk_extract: None,
        sdk_ctx: null_mut(),
    };
    let mut bundle_tok = SENTINEL_TOKEN;
    assert_eq!(
        unsafe { narwhal_render_bundle_extract_v1(&ext_req, &mut bundle_tok) },
        NRB_OK
    );

    // Replace validation controls: bad abi, bad size, nonzero flags/reserved, absent/stale token, aliasing.
    let mut rep_tok = SENTINEL_TOKEN;
    let target = b"TGT-3DM".to_vec();
    let valid_rep = ReplaceRequestV1 {
        abi_version: 1,
        record_size: std::mem::size_of::<ReplaceRequestV1>() as u32,
        flags: 0,
        reserved: 0,
        bundle_token: bundle_tok,
        target_archive: target.as_ptr(),
        target_archive_len: target.len() as u64,
        sdk_replace: None,
        sdk_ctx: null_mut(),
    };
    assert_eq!(
        unsafe { narwhal_render_bundle_replace_v1(null(), &mut rep_tok) },
        NRB_INVALID
    );
    assert_eq!(
        unsafe { narwhal_render_bundle_replace_v1(&valid_rep, null_mut()) },
        NRB_INVALID
    );
    let bad_rep = ReplaceRequestV1 {
        abi_version: 2,
        ..valid_rep
    };
    assert_eq!(
        unsafe { narwhal_render_bundle_replace_v1(&bad_rep, &mut rep_tok) },
        NRB_INVALID
    );
    let bad_tok_rep = ReplaceRequestV1 {
        bundle_token: 0,
        ..valid_rep
    };
    assert_eq!(
        unsafe { narwhal_render_bundle_replace_v1(&bad_tok_rep, &mut rep_tok) },
        NRB_ABSENT
    );
    assert_eq!(rep_tok, SENTINEL_TOKEN);

    assert_eq!(
        unsafe { narwhal_render_bundle_replace_v1(&valid_rep, &mut rep_tok) },
        NRB_OK
    );
    let rep_bytes = read_checked(rep_tok);
    let decoded = decode_raw_wire(&rep_bytes);
    assert_eq!(observed_bundle_flags, 0);
    assert_eq!(decoded.archive.unwrap().0, b"TGT-3DM+RENDER");

    // Chaining a prior replace result token into a second replace_v1 passes clean manifest (flags == 0).
    observed_bundle_flags = u32::MAX;
    let chained_req = ReplaceRequestV1 {
        bundle_token: rep_tok,
        ..valid_rep
    };
    let mut chained_tok = SENTINEL_TOKEN;
    assert_eq!(
        unsafe { narwhal_render_bundle_replace_v1(&chained_req, &mut chained_tok) },
        NRB_OK
    );
    assert_eq!(observed_bundle_flags, 0);
    assert_eq!(narwhal_render_bundle_release_v1(chained_tok), NRB_OK);

    // In-flight close_v1 and register_sdk_v1 inside callback report NRB_BUSY regardless of order.
    struct MidCbState {
        close_first: bool,
        close_rc: i32,
        reg_rc: i32,
    }
    unsafe extern "C" fn close_mid_cb(
        ctx: *mut c_void,
        _arch: *const u8,
        _len: usize,
        emit: EmitFn,
        emit_ctx: *mut c_void,
    ) -> i32 {
        let st = &mut *(ctx as *mut MidCbState);
        let clear = SdkOpsV1 {
            abi_version: 1,
            record_size: std::mem::size_of::<SdkOpsV1>() as u32,
            extract: None,
            replace: None,
            sdk_ctx: null_mut(),
        };
        if st.close_first {
            st.close_rc = narwhal_render_bundle_close_v1();
            st.reg_rc = narwhal_render_bundle_register_sdk_v1(&clear);
        } else {
            st.reg_rc = narwhal_render_bundle_register_sdk_v1(&clear);
            st.close_rc = narwhal_render_bundle_close_v1();
        }
        let m = build_literal_manifest(false);
        match emit {
            Some(f) => f(emit_ctx, m.as_ptr(), m.len()),
            None => NRB_INVALID,
        }
    }
    // Case 1: register_sdk_v1 before close_v1 inside callback -> both NRB_BUSY.
    let mut mid_state = MidCbState {
        close_first: false,
        close_rc: -1,
        reg_rc: -1,
    };
    let close_cb_req = ExtractRequestV1 {
        sdk_extract: Some(close_mid_cb),
        sdk_ctx: (&mut mid_state as *mut MidCbState).cast::<c_void>(),
        ..ext_req
    };
    let mut cancelled = SENTINEL_TOKEN;
    assert_eq!(
        unsafe { narwhal_render_bundle_extract_v1(&close_cb_req, &mut cancelled) },
        NRB_CANCELLED
    );
    assert_eq!(mid_state.reg_rc, NRB_BUSY);
    assert_eq!(mid_state.close_rc, NRB_BUSY);
    assert_eq!(cancelled, SENTINEL_TOKEN);
    assert_eq!(narwhal_render_bundle_close_v1(), NRB_BUSY);

    assert_eq!(narwhal_render_bundle_release_v1(bundle_tok), NRB_OK);
    assert_eq!(narwhal_render_bundle_release_v1(rep_tok), NRB_OK);
    assert_eq!(narwhal_render_bundle_close_v1(), NRB_OK);
    // Once drained and closed with no active work, register_sdk_v1 returns NRB_CLOSED.
    let clear_ops_closed = SdkOpsV1 {
        abi_version: 1,
        record_size: std::mem::size_of::<SdkOpsV1>() as u32,
        extract: None,
        replace: None,
        sdk_ctx: null_mut(),
    };
    assert_eq!(
        unsafe { narwhal_render_bundle_register_sdk_v1(&clear_ops_closed) },
        NRB_CLOSED
    );
    assert_eq!(narwhal_render_bundle_open_v1(), NRB_OK);

    // Case 2: close_v1 before register_sdk_v1 inside callback -> both NRB_BUSY (even in Closing).
    let mut close_first_state = MidCbState {
        close_first: true,
        close_rc: -1,
        reg_rc: -1,
    };
    let close_first_req = ExtractRequestV1 {
        sdk_extract: Some(close_mid_cb),
        sdk_ctx: (&mut close_first_state as *mut MidCbState).cast::<c_void>(),
        ..ext_req
    };
    let mut cancelled_2 = SENTINEL_TOKEN;
    assert_eq!(
        unsafe { narwhal_render_bundle_extract_v1(&close_first_req, &mut cancelled_2) },
        NRB_CANCELLED
    );
    assert_eq!(close_first_state.close_rc, NRB_BUSY);
    assert_eq!(close_first_state.reg_rc, NRB_BUSY);
    assert_eq!(cancelled_2, SENTINEL_TOKEN);
    assert_eq!(narwhal_render_bundle_close_v1(), NRB_OK);
    assert_eq!(narwhal_render_bundle_open_v1(), NRB_OK);

    // Tree structural refusals: duplicate tree UUID, bad depth, non-preorder parent jump.
    let bad_dup_tree = RenderBundleManifest {
        token: 0,
        contents: vec![RenderContentEntry {
            kind: ContentKind::Material,
            component_index: 0,
            id: PARENT_P,
            name_is_set: false,
            name: String::new(),
            xml: PARENT_XML.to_string(),
            has_userdata: false,
            children: vec![RenderChildNode {
                id: PARENT_P,
                parent_node_index: u32::MAX,
                depth: 1,
                name_is_set: false,
                name: String::new(),
                has_userdata: false,
            }],
        }],
        rdk_document_xml: RDK_DOC_XML.to_string(),
        produced_archive: None,
        produced_archive_sha256: None,
    };
    assert_eq!(
        RenderBundleHandle::from_manifest(&bad_dup_tree).err(),
        Some(NRB_INVALID)
    );

    let bad_depth = RenderBundleManifest {
        contents: vec![RenderContentEntry {
            children: vec![RenderChildNode {
                id: CHILD_C,
                parent_node_index: u32::MAX,
                depth: 2,
                name_is_set: false,
                name: String::new(),
                has_userdata: false,
            }],
            ..bad_dup_tree.contents[0].clone()
        }],
        ..bad_dup_tree.clone()
    };
    assert_eq!(
        RenderBundleHandle::from_manifest(&bad_depth).err(),
        Some(NRB_INVALID)
    );

    // Embedded NULs and mismatched archive SHA-256 are refused.
    let nul_name = RenderBundleManifest {
        contents: vec![RenderContentEntry {
            name_is_set: true,
            name: "Bad\0Name".to_string(),
            children: Vec::new(),
            ..bad_dup_tree.contents[0].clone()
        }],
        ..bad_dup_tree.clone()
    };
    assert_eq!(encode_manifest(&nul_name).err(), Some(NRB_INVALID));

    let bad_sha = RenderBundleManifest {
        contents: Vec::new(),
        produced_archive: Some(b"3dm-bytes".to_vec()),
        produced_archive_sha256: Some([0xFFu8; 32]),
        ..bad_dup_tree.clone()
    };
    assert_eq!(encode_manifest(&bad_sha).err(), Some(NRB_CORRUPT));

    // Depth 64 leaf succeeds; depth 65 returns NRB_LIMIT.
    let chain = |depth_count: u32| -> Vec<RenderChildNode> {
        (0..depth_count)
            .map(|i| {
                let mut id = [0u8; 16];
                id[0] = 0x80;
                id[12..16].copy_from_slice(&(i + 1).to_be_bytes());
                RenderChildNode {
                    id,
                    parent_node_index: if i == 0 { u32::MAX } else { i - 1 },
                    depth: i + 1,
                    name_is_set: false,
                    name: String::new(),
                    has_userdata: false,
                }
            })
            .collect()
    };
    let depth64 = RenderBundleManifest {
        contents: vec![RenderContentEntry {
            children: chain(64),
            ..bad_dup_tree.contents[0].clone()
        }],
        ..bad_dup_tree.clone()
    };
    assert!(RenderBundleHandle::from_manifest(&depth64).is_ok());
    let depth65 = RenderBundleManifest {
        contents: vec![RenderContentEntry {
            children: chain(65),
            ..bad_dup_tree.contents[0].clone()
        }],
        ..bad_dup_tree.clone()
    };
    assert_eq!(
        RenderBundleHandle::from_manifest(&depth65).err(),
        Some(NRB_LIMIT)
    );

    // XML nesting depth 64 succeeds while XML nesting depth 65 (even with shallow child list) fails.
    let nested_xml = |depth_count: usize| -> String {
        let mut s = String::from("<material>");
        for _ in 0..depth_count {
            s.push_str("<texture>");
        }
        for _ in 0..depth_count {
            s.push_str("</texture>");
        }
        s.push_str("</material>");
        s
    };
    let xml64 = RenderBundleManifest {
        contents: vec![RenderContentEntry {
            xml: nested_xml(64),
            children: chain(64),
            ..bad_dup_tree.contents[0].clone()
        }],
        ..bad_dup_tree.clone()
    };
    assert!(RenderBundleHandle::from_manifest(&xml64).is_ok());

    let xml65_shallow = RenderBundleManifest {
        contents: vec![RenderContentEntry {
            xml: nested_xml(65),
            children: Vec::new(),
            ..bad_dup_tree.contents[0].clone()
        }],
        ..bad_dup_tree
    };
    assert_eq!(
        RenderBundleHandle::from_manifest(&xml65_shallow).err(),
        Some(NRB_LIMIT)
    );

    // Service-wide live byte budget (512 MiB): filling 8x 60 MiB succeeds; 9th hits NRB_LIMIT
    // until one bundle is released; releasing a bundle retained inside an active replace callback
    // keeps its byte charge held until the callback finishes.
    let _sdk_cleanup = ScopedSdkReset;
    let make_padded_manifest = |mb: usize| -> Vec<u8> {
        let pad_xml = format!(
            "<material><!--{}--></material>",
            "x".repeat(mb * 1024 * 1024)
        );
        let manifest = RenderBundleManifest {
            token: 0,
            contents: vec![RenderContentEntry {
                kind: ContentKind::Material,
                component_index: 0,
                id: PARENT_P,
                name_is_set: false,
                name: String::new(),
                xml: pad_xml,
                has_userdata: false,
                children: Vec::new(),
            }],
            rdk_document_xml: String::new(),
            produced_archive: None,
            produced_archive_sha256: None,
        };
        encode_manifest(&manifest).expect("encode padded manifest")
    };
    let big_raw = make_padded_manifest(60);
    let big_req = ExtractRequestV1 {
        abi_version: 1,
        record_size: std::mem::size_of::<ExtractRequestV1>() as u32,
        flags: NRB_EXTRACT_DIRECT_MANIFEST,
        reserved: 0,
        input_bytes: big_raw.as_ptr(),
        input_len: big_raw.len() as u64,
        sdk_extract: None,
        sdk_ctx: null_mut(),
    };
    let mut big_tokens = ScopedTokens::new();
    for _ in 0..8 {
        let mut tok = 0u64;
        assert_eq!(
            unsafe { narwhal_render_bundle_extract_v1(&big_req, &mut tok) },
            NRB_OK
        );
        big_tokens.push(tok);
    }
    let mut overflow_tok = SENTINEL_TOKEN;
    assert_eq!(
        unsafe { narwhal_render_bundle_extract_v1(&big_req, &mut overflow_tok) },
        NRB_LIMIT
    );
    assert_eq!(overflow_tok, SENTINEL_TOKEN);
    assert_eq!(big_tokens.pop_release(), NRB_OK);
    let mut reclaimed_tok = 0u64;
    assert_eq!(
        unsafe { narwhal_render_bundle_extract_v1(&big_req, &mut reclaimed_tok) },
        NRB_OK
    );
    big_tokens.push(reclaimed_tok);

    // Hold 7x 60 MiB (420 MiB) + 1x 40 MiB (460 MiB). Enter replace_v1 on the 40 MiB bundle
    // (total charged 500 MiB). Releasing the 40 MiB token mid-callback retires the token to
    // NRB_STALE while keeping its 40 MiB allocation charged until the callback returns, so
    // extracting a 50 MiB bundle mid-callback fails with NRB_LIMIT; after the callback aborts
    // and drops its retained Arc, extracting the 50 MiB bundle (420 + 50 <= 512) succeeds.
    assert_eq!(big_tokens.pop_release(), NRB_OK); // 420 MiB live
    drop(big_raw);
    let raw_40 = make_padded_manifest(40);
    let req_40 = ExtractRequestV1 {
        input_bytes: raw_40.as_ptr(),
        input_len: raw_40.len() as u64,
        ..big_req
    };
    let mut tok_40 = 0u64;
    assert_eq!(
        unsafe { narwhal_render_bundle_extract_v1(&req_40, &mut tok_40) },
        NRB_OK
    );
    drop(raw_40);
    let raw_50 = make_padded_manifest(50);
    struct RetainChargeCtx {
        tok_40: u64,
        raw_50_ptr: *const u8,
        raw_50_len: u64,
        release_rc: i32,
        mid_extract_rc: i32,
    }
    unsafe extern "C" fn retain_charge_replace_cb(
        ctx: *mut c_void,
        _bundle: *const u8,
        _blen: usize,
        _target: *const u8,
        _tlen: usize,
        _emit: EmitFn,
        _emit_ctx: *mut c_void,
    ) -> i32 {
        let st = &mut *(ctx as *mut RetainChargeCtx);
        st.release_rc = narwhal_render_bundle_release_v1(st.tok_40);
        let mid_req = ExtractRequestV1 {
            abi_version: 1,
            record_size: std::mem::size_of::<ExtractRequestV1>() as u32,
            flags: NRB_EXTRACT_DIRECT_MANIFEST,
            reserved: 0,
            input_bytes: st.raw_50_ptr,
            input_len: st.raw_50_len,
            sdk_extract: None,
            sdk_ctx: null_mut(),
        };
        let mut tok = 0u64;
        st.mid_extract_rc = narwhal_render_bundle_extract_v1(&mid_req, &mut tok);
        if st.mid_extract_rc == NRB_OK {
            let _ = narwhal_render_bundle_release_v1(tok);
        }
        NRB_CORRUPT
    }
    let mut retain_ctx = RetainChargeCtx {
        tok_40,
        raw_50_ptr: raw_50.as_ptr(),
        raw_50_len: raw_50.len() as u64,
        release_rc: -1,
        mid_extract_rc: -1,
    };
    let retain_rep_req = ReplaceRequestV1 {
        abi_version: 1,
        record_size: std::mem::size_of::<ReplaceRequestV1>() as u32,
        flags: 0,
        reserved: 0,
        bundle_token: tok_40,
        target_archive: b"tgt".as_ptr(),
        target_archive_len: 3,
        sdk_replace: Some(retain_charge_replace_cb),
        sdk_ctx: (&mut retain_ctx as *mut RetainChargeCtx).cast::<c_void>(),
    };
    let mut rep_err_tok = SENTINEL_TOKEN;
    assert_eq!(
        unsafe { narwhal_render_bundle_replace_v1(&retain_rep_req, &mut rep_err_tok) },
        NRB_CORRUPT
    );
    assert_eq!(rep_err_tok, SENTINEL_TOKEN);
    assert_eq!(retain_ctx.release_rc, NRB_OK);
    assert_eq!(retain_ctx.mid_extract_rc, NRB_LIMIT);
    assert_eq!(narwhal_render_bundle_release_v1(tok_40), NRB_STALE);

    // Once the aborted replace dropped both its retained Arc and clean copy, 50 MiB fits cleanly.
    let after_req = ExtractRequestV1 {
        input_bytes: raw_50.as_ptr(),
        input_len: raw_50.len() as u64,
        ..big_req
    };
    let mut tok_50 = 0u64;
    assert_eq!(
        unsafe { narwhal_render_bundle_extract_v1(&after_req, &mut tok_50) },
        NRB_OK
    );
    big_tokens.push(tok_50);
    drop(big_tokens);

    // Clear registered SDK cleanly.
    let clear_ops = SdkOpsV1 {
        abi_version: 1,
        record_size: std::mem::size_of::<SdkOpsV1>() as u32,
        extract: None,
        replace: None,
        sdk_ctx: null_mut(),
    };
    assert_eq!(
        unsafe { narwhal_render_bundle_register_sdk_v1(&clear_ops) },
        NRB_OK
    );
}
