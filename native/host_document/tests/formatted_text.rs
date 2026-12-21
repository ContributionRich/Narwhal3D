// SPDX-License-Identifier: GPL-3.0-or-later
//! Text openNURBS formats itself survives open -> save on every target. On the MinGW
//! Windows build its wide-string Format once returned empty strings, so a saved
//! dimension style lost its "1 = 10" scale and the 0.1 scale value became NaN (measured
//! under Wine; see native/narwhal_host_bundle/WINDOWS.md). Run this under Wine too.
mod common;
use common::{require_opennurbs, Scratch};
use narwhal_host_document::testing::records;
use narwhal_host_document::Document;

/// openNURBS ON_ModelComponent::Type::DimStyle.
const DIM_STYLE: u32 = 8;

fn utf16(text: &str) -> Vec<u8> {
    text.encode_utf16().flat_map(u16::to_le_bytes).collect()
}

fn dim_style_text(path: &std::path::Path) -> Vec<u8> {
    let r = records(path).unwrap();
    let mut styles = r.tables.iter().filter(|((k, _), _)| *k == DIM_STYLE);
    let (_, bytes) = styles.next().expect("a dimension style record");
    bytes.clone()
}

#[test]
fn dimension_style_scale_text_survives_save() {
    if !require_opennurbs() {
        return;
    }
    let s = Scratch::new("formatted_text");
    let source = s.file("fixture.3dm");
    narwhal_host_document::testing::write_fixture(&source).unwrap();
    let scale = utf16("1 = 10");
    let contains = |hay: &[u8]| hay.windows(scale.len()).any(|w| w == scale.as_slice());
    assert!(
        contains(&dim_style_text(&source)),
        "the fixture's own scale text"
    );
    let mut doc = Document::open_3dm(&source).unwrap();
    let saved = s.file("saved.3dm");
    doc.save_3dm(&saved).unwrap();
    assert!(
        contains(&dim_style_text(&saved)),
        "the saved dimension style kept its \"1 = 10\" scale text"
    );
}
