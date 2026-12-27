// SPDX-License-Identifier: GPL-3.0-or-later
//! Typed file entry shared by CLI, drops and single-instance delivery. Never turn a
//! path into command text (spaces, Unicode and native non-UTF paths are preserved).
use std::path::Path;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Open,
    Import,
}
/// MEASURED existing authority.rs import formats. STL/OBJ explicitly request mesh
/// import; STEP uses exact OCCT, never a tessellated geometry replacement.
pub fn classify(path: &Path) -> Result<Kind, String> {
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    match ext.as_str() {
        "3dm" | "narwhal" => Ok(Kind::Open),
        // MEASURED authority.rs Import formats (exact STEP and IGES, mesh STL/OBJ, vector).
        "step" | "stp" | "igs" | "iges" | "stl" | "obj" | "dxf" | "svg" | "pdf" | "ai" | "cdr" => {
            Ok(Kind::Import)
        }
        _ => Err(format!(
            "Open: unsupported file type: {} -- Open takes .3dm or .narwhal; Import takes \
             STEP, IGES, STL, OBJ, DXF, SVG, PDF, AI or CDR",
            path.display()
        )),
    }
}
