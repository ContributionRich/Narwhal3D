//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Pure-Rust clean-room text annotation model, scriptable `-Text` escape parser,
//! packaged-font fallback resolver, multi-line layout / cap-height calculator in
//! model units, active construction-plane placement, exact structured export
//! descriptors (DXF/PDF without premature curve explosion), and deterministic
//! serialization round-trip.

use std::fmt;

use crate::numparse::{feet_inches_mm, parse_signed_bare, suffix_mm, unit_system_mm};

/// Current wire schema version for serialized text annotations.
pub const TEXT_ANNOTATION_SCHEMA_VERSION: u32 = 1;

/// Packaged default font used whenever a requested font is missing or empty.
pub const PACKAGED_DEFAULT_FONT: &str = "Inter";

/// Built-in packaged fonts guaranteed available without host OS font lookup.
pub const PACKAGED_FONTS: &[&str] = &["Inter", "Ubuntu Light", "Narwhal Sans"];

/// Maximum UTF-8 byte length for annotation text payloads.
pub const MAX_TEXT_BYTES: usize = 16_384;

/// Maximum number of lines in one text annotation.
pub const MAX_LINES: usize = 4_096;

/// Maximum UTF-8 byte length for style, font, or unit names.
pub const MAX_NAME_BYTES: usize = 256;

/// Default line-advance factor relative to cap height.
pub const DEFAULT_LINE_SPACING_FACTOR: f64 = 1.25;

/// Deterministic clean-room glyph advance ratio relative to cap height.
pub const DEFAULT_CHAR_WIDTH_RATIO: f64 = 0.6;

const PLANE_AXIS_EPS: f64 = 1.0e-9;
const PLANE_ORTHO_TOL: f64 = 1.0e-6;
const WIRE_HEADER: &str = "NARWHAL_TEXT_ANNOTATION_V1";
const WIRE_FOOTER: &str = "END_TEXT_ANNOTATION_V1";

/// Structured error returned by pure text annotation operations.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TextAnnotationError {
    UnsupportedVersion { got: u32, expected: u32 },
    NonFinite { field: &'static str },
    InvalidHeight { diagnostic: String },
    InvalidMargin { diagnostic: String },
    InvalidLineSpacing { diagnostic: String },
    EmptyText,
    TextTooLong { len: usize, max: usize },
    TooManyLines { count: usize, max: usize },
    InvalidPlane { diagnostic: String },
    InvalidUnit { unit: String },
    InvalidStyleName,
    InvalidFontName,
    InvalidEscape { position: usize, sequence: String },
    UnterminatedQuote,
    TrailingBackslash,
    MalformedWireData { diagnostic: String },
}

impl fmt::Display for TextAnnotationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnsupportedVersion { got, expected } => {
                write!(
                    f,
                    "unsupported text annotation schema version {got} (expected {expected})"
                )
            }
            Self::NonFinite { field } => write!(f, "non-finite numeric value in {field}"),
            Self::InvalidHeight { diagnostic } => write!(f, "{diagnostic}"),
            Self::InvalidMargin { diagnostic } => write!(f, "{diagnostic}"),
            Self::InvalidLineSpacing { diagnostic } => write!(f, "{diagnostic}"),
            Self::EmptyText => write!(f, "text annotation text cannot be empty"),
            Self::TextTooLong { len, max } => {
                write!(f, "text length {len} exceeds maximum {max} bytes")
            }
            Self::TooManyLines { count, max } => {
                write!(f, "line count {count} exceeds maximum {max}")
            }
            Self::InvalidPlane { diagnostic } => write!(f, "{diagnostic}"),
            Self::InvalidUnit { unit } => write!(f, "unsupported model unit '{unit}'"),
            Self::InvalidStyleName => write!(f, "invalid text style name"),
            Self::InvalidFontName => write!(f, "invalid font name"),
            Self::InvalidEscape { position, sequence } => {
                write!(f, "invalid escape '{sequence}' at byte offset {position}")
            }
            Self::UnterminatedQuote => write!(f, "unterminated quoted string in -Text input"),
            Self::TrailingBackslash => write!(f, "trailing backslash in -Text input"),
            Self::MalformedWireData { diagnostic } => {
                write!(f, "malformed serialized text annotation: {diagnostic}")
            }
        }
    }
}

impl std::error::Error for TextAnnotationError {}

/// Orthonormal construction-plane frame in world model units.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CPlaneFrame {
    pub origin: [f64; 3],
    pub x_axis: [f64; 3],
    pub y_axis: [f64; 3],
    pub z_axis: [f64; 3],
}

impl CPlaneFrame {
    /// World XY plane at the origin.
    pub const WORLD_TOP: Self = Self {
        origin: [0.0, 0.0, 0.0],
        x_axis: [1.0, 0.0, 0.0],
        y_axis: [0.0, 1.0, 0.0],
        z_axis: [0.0, 0.0, 1.0],
    };

    /// Validate finiteness, non-degeneracy, orthogonality, and right-handedness,
    /// returning a unit-axis orthonormal copy.
    pub fn validated(&self) -> Result<Self, TextAnnotationError> {
        if !finite3(self.origin)
            || !finite3(self.x_axis)
            || !finite3(self.y_axis)
            || !finite3(self.z_axis)
        {
            return Err(TextAnnotationError::NonFinite { field: "cplane" });
        }
        let x = normalize3(self.x_axis).ok_or_else(|| TextAnnotationError::InvalidPlane {
            diagnostic: "construction plane X axis is degenerate".to_owned(),
        })?;
        let y_in = normalize3(self.y_axis).ok_or_else(|| TextAnnotationError::InvalidPlane {
            diagnostic: "construction plane Y axis is degenerate".to_owned(),
        })?;
        let z_in = normalize3(self.z_axis).ok_or_else(|| TextAnnotationError::InvalidPlane {
            diagnostic: "construction plane Z axis is degenerate".to_owned(),
        })?;
        let xy = dot3(x, y_in).ok_or(TextAnnotationError::NonFinite { field: "cplane" })?;
        if xy.abs() > PLANE_ORTHO_TOL {
            return Err(TextAnnotationError::InvalidPlane {
                diagnostic: "construction plane X and Y axes are not perpendicular".to_owned(),
            });
        }
        let expected_z =
            cross3(x, y_in).ok_or(TextAnnotationError::NonFinite { field: "cplane" })?;
        let expected_z =
            normalize3(expected_z).ok_or_else(|| TextAnnotationError::InvalidPlane {
                diagnostic: "construction plane normal is degenerate".to_owned(),
            })?;
        let z_align =
            dot3(z_in, expected_z).ok_or(TextAnnotationError::NonFinite { field: "cplane" })?;
        if z_align < 1.0 - PLANE_ORTHO_TOL {
            return Err(TextAnnotationError::InvalidPlane {
                diagnostic: "construction plane Z axis does not match right-handed X x Y"
                    .to_owned(),
            });
        }
        // Preserve exact components when already machine-orthonormal (for lossless save/reopen
        // round-trip on diagonal planes), otherwise orthogonalize Y = Z x X cleanly.
        let already_orthonormal = (vec3_len_sq(self.x_axis) - 1.0).abs() <= 1e-14
            && (vec3_len_sq(self.y_axis) - 1.0).abs() <= 1e-14
            && (vec3_len_sq(self.z_axis) - 1.0).abs() <= 1e-14
            && dot3(self.x_axis, self.y_axis).is_some_and(|d| d.abs() <= 1e-14)
            && dot3(self.x_axis, self.z_axis).is_some_and(|d| d.abs() <= 1e-14)
            && dot3(self.y_axis, self.z_axis).is_some_and(|d| d.abs() <= 1e-14);
        if already_orthonormal {
            Ok(*self)
        } else {
            let ortho_y =
                cross3(expected_z, x).ok_or(TextAnnotationError::NonFinite { field: "cplane" })?;
            let ortho_y = normalize3(ortho_y).ok_or_else(|| TextAnnotationError::InvalidPlane {
                diagnostic: "construction plane Y axis is degenerate".to_owned(),
            })?;
            Ok(Self {
                origin: self.origin,
                x_axis: x,
                y_axis: ortho_y,
                z_axis: expected_z,
            })
        }
    }

    /// Offset `anchor` (in world coordinates) by `(u, v)` along the plane's local X and Y axes.
    pub fn offset_point(
        &self,
        anchor: [f64; 3],
        u: f64,
        v: f64,
    ) -> Result<[f64; 3], TextAnnotationError> {
        if !finite3(anchor) || !u.is_finite() || !v.is_finite() {
            return Err(TextAnnotationError::NonFinite { field: "location" });
        }
        let out = [
            anchor[0] + self.x_axis[0] * u + self.y_axis[0] * v,
            anchor[1] + self.x_axis[1] * u + self.y_axis[1] * v,
            anchor[2] + self.x_axis[2] * u + self.y_axis[2] * v,
        ];
        if !finite3(out) {
            return Err(TextAnnotationError::NonFinite { field: "location" });
        }
        Ok(out)
    }
}

/// Mask fill color choice for a text annotation background mask.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MaskColor {
    Background,
    Rgba([u8; 4]),
}

/// Background mask settings for a text annotation.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TextMask {
    pub enabled: bool,
    pub margin: f64,
    pub color: MaskColor,
    pub border: bool,
}

impl Default for TextMask {
    fn default() -> Self {
        Self {
            enabled: false,
            margin: 0.0,
            color: MaskColor::Background,
            border: false,
        }
    }
}

impl TextMask {
    /// Validate that mask margin is finite and non-negative.
    pub fn validate(&self) -> Result<(), TextAnnotationError> {
        if !self.margin.is_finite() {
            return Err(TextAnnotationError::NonFinite {
                field: "mask.margin",
            });
        }
        if self.margin < 0.0 {
            return Err(TextAnnotationError::InvalidMargin {
                diagnostic: "text mask margin must be non-negative".to_owned(),
            });
        }
        Ok(())
    }
}

/// Frame style around a text annotation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum TextFrame {
    #[default]
    None,
    Rectangle,
    Capsule,
}

/// Reusable annotation style definition.
#[derive(Clone, Debug, PartialEq)]
pub struct TextStyle {
    pub name: String,
    pub default_height: f64,
    pub default_font: String,
    pub line_spacing_factor: f64,
}

impl Default for TextStyle {
    fn default() -> Self {
        Self {
            name: "Default".to_owned(),
            default_height: 2.5,
            default_font: PACKAGED_DEFAULT_FONT.to_owned(),
            line_spacing_factor: DEFAULT_LINE_SPACING_FACTOR,
        }
    }
}

impl TextStyle {
    /// Validate style fields (non-empty bounded names, positive finite defaults).
    pub fn validate(&self) -> Result<(), TextAnnotationError> {
        validate_short_name(&self.name, false)
            .map_err(|()| TextAnnotationError::InvalidStyleName)?;
        validate_short_name(&self.default_font, true)
            .map_err(|()| TextAnnotationError::InvalidFontName)?;
        if !self.default_height.is_finite() {
            return Err(TextAnnotationError::NonFinite {
                field: "style.default_height",
            });
        }
        if self.default_height <= 0.0 {
            return Err(TextAnnotationError::InvalidHeight {
                diagnostic: "style default height must be positive".to_owned(),
            });
        }
        if !self.line_spacing_factor.is_finite() {
            return Err(TextAnnotationError::NonFinite {
                field: "style.line_spacing_factor",
            });
        }
        if self.line_spacing_factor <= 0.0 {
            return Err(TextAnnotationError::InvalidLineSpacing {
                diagnostic: "style line spacing factor must be positive".to_owned(),
            });
        }
        Ok(())
    }
}

/// Result of resolving a requested font against packaged and caller-supplied fonts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FontResolution {
    pub requested_font: String,
    pub resolved_font: String,
    pub used_fallback: bool,
    pub diagnostic: Option<String>,
}

/// Resolve `requested_font` against packaged fonts and `available_fonts` without
/// requiring host OS fonts. Missing or empty fonts fall back to [`PACKAGED_DEFAULT_FONT`]
/// and emit an explicit diagnostic.
pub fn resolve_font(
    requested_font: &str,
    available_fonts: &[&str],
) -> Result<FontResolution, TextAnnotationError> {
    validate_short_name(requested_font, true).map_err(|()| TextAnnotationError::InvalidFontName)?;
    let trimmed = requested_font.trim();
    if trimmed.is_empty() {
        return Ok(FontResolution {
            requested_font: requested_font.to_owned(),
            resolved_font: PACKAGED_DEFAULT_FONT.to_owned(),
            used_fallback: true,
            diagnostic: Some(format!(
                "No font specified; using packaged default font '{PACKAGED_DEFAULT_FONT}'"
            )),
        });
    }
    for &packaged in PACKAGED_FONTS {
        if packaged.eq_ignore_ascii_case(trimmed) {
            return Ok(FontResolution {
                requested_font: trimmed.to_owned(),
                resolved_font: packaged.to_owned(),
                used_fallback: false,
                diagnostic: None,
            });
        }
    }
    for &installed in available_fonts {
        let candidate = installed.trim();
        if !candidate.is_empty() && candidate.eq_ignore_ascii_case(trimmed) {
            return Ok(FontResolution {
                requested_font: trimmed.to_owned(),
                resolved_font: candidate.to_owned(),
                used_fallback: false,
                diagnostic: None,
            });
        }
    }
    Ok(FontResolution {
        requested_font: trimmed.to_owned(),
        resolved_font: PACKAGED_DEFAULT_FONT.to_owned(),
        used_fallback: true,
        diagnostic: Some(format!(
            "Font '{trimmed}' not found; falling back to packaged default font '{PACKAGED_DEFAULT_FONT}'"
        )),
    })
}

/// Parse a height specification (for example `"5 mm"`, `"5mm"`, `"5"`, `"0.5 in"`, `"1'2\""`)
/// into positive model units for `model_unit`.
pub fn parse_height_in_model_units(
    spec: &str,
    model_unit: &str,
) -> Result<f64, TextAnnotationError> {
    let model_mm =
        unit_system_mm(model_unit.trim()).ok_or_else(|| TextAnnotationError::InvalidUnit {
            unit: model_unit.to_owned(),
        })?;
    let trimmed = spec.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_NAME_BYTES {
        return Err(TextAnnotationError::InvalidHeight {
            diagnostic: "height specification cannot be empty".to_owned(),
        });
    }
    let lowered_whole = trimmed.to_ascii_lowercase();
    if matches!(
        lowered_whole.as_str(),
        "nan" | "+nan" | "-nan" | "inf" | "+inf" | "-inf" | "infinity" | "+infinity" | "-infinity"
    ) {
        return Err(TextAnnotationError::NonFinite { field: "height" });
    }

    let value_in_model = if let Some(mm) = feet_inches_mm(trimmed) {
        mm / model_mm
    } else {
        let bytes = trimmed.as_bytes();
        let mut num_end = bytes.len();
        while num_end > 0 {
            let b = match bytes.get(num_end - 1) {
                Some(b) => *b,
                None => break,
            };
            if b.is_ascii_alphabetic() || b == b'"' || b == b'\'' {
                num_end -= 1;
            } else {
                break;
            }
        }
        let raw_num = trimmed
            .get(..num_end)
            .ok_or_else(|| TextAnnotationError::InvalidHeight {
                diagnostic: "invalid height numeric slice".to_owned(),
            })?
            .trim();
        let suffix = trimmed
            .get(num_end..)
            .ok_or_else(|| TextAnnotationError::InvalidHeight {
                diagnostic: "invalid height unit suffix".to_owned(),
            })?
            .trim();
        if raw_num.is_empty() {
            return Err(TextAnnotationError::InvalidHeight {
                diagnostic: format!("invalid height '{trimmed}'"),
            });
        }
        let number = parse_signed_bare(raw_num).ok_or_else(|| {
            let lower = raw_num.to_ascii_lowercase();
            if matches!(
                lower.as_str(),
                "nan"
                    | "+nan"
                    | "-nan"
                    | "inf"
                    | "+inf"
                    | "-inf"
                    | "infinity"
                    | "+infinity"
                    | "-infinity"
            ) {
                TextAnnotationError::NonFinite { field: "height" }
            } else {
                TextAnnotationError::InvalidHeight {
                    diagnostic: format!("invalid height '{trimmed}'"),
                }
            }
        })?;
        if suffix.is_empty() {
            number
        } else {
            let smm = suffix_mm(suffix).ok_or_else(|| TextAnnotationError::InvalidHeight {
                diagnostic: format!("unknown height unit suffix '{suffix}'"),
            })?;
            number * smm / model_mm
        }
    };

    if !value_in_model.is_finite() {
        return Err(TextAnnotationError::NonFinite { field: "height" });
    }
    if value_in_model <= 0.0 {
        return Err(TextAnnotationError::InvalidHeight {
            diagnostic: "text height must be positive".to_owned(),
        });
    }
    Ok(value_in_model)
}

/// Unescape scriptable `-Text` command-line text supporting `\"`, `\n`, `\{`, `\}`,
/// `\r`, `\t`, and `\\`, both unquoted and wrapped in outer double quotes `"..."`.
pub fn parse_scriptable_text(raw: &str) -> Result<String, TextAnnotationError> {
    if let Some(pos) = raw.find('\0') {
        return Err(TextAnnotationError::InvalidEscape {
            position: pos,
            sequence: "\\0".to_owned(),
        });
    }
    let trimmed = raw.trim_matches(|c| c == ' ' || c == '\t');
    let (body, quoted, max_encoded_len) = if let Some(rest) = trimmed.strip_prefix('"') {
        (rest, true, MAX_TEXT_BYTES * 2 + 1)
    } else {
        (raw, false, MAX_TEXT_BYTES * 2)
    };
    if body.len() > max_encoded_len {
        return Err(TextAnnotationError::TextTooLong {
            len: body.len(),
            max: MAX_TEXT_BYTES,
        });
    }
    let base_offset = raw.len().saturating_sub(body.len());

    let mut out = String::with_capacity(body.len());
    let mut chars = body.char_indices().peekable();
    let mut closed_quote = false;
    while let Some((idx, ch)) = chars.next() {
        if quoted && ch == '"' {
            let trailing = body.get(idx + ch.len_utf8()..).unwrap_or("");
            if !trailing.trim().is_empty() {
                return Err(TextAnnotationError::InvalidEscape {
                    position: base_offset + idx,
                    sequence: trailing.to_owned(),
                });
            }
            closed_quote = true;
            break;
        }
        if ch == '\\' {
            let Some((_, next_ch)) = chars.next() else {
                return Err(TextAnnotationError::TrailingBackslash);
            };
            match next_ch {
                '"' => out.push('"'),
                'n' => out.push('\n'),
                'r' => out.push('\r'),
                't' => out.push('\t'),
                '{' => out.push('{'),
                '}' => out.push('}'),
                '\\' => out.push('\\'),
                other => {
                    return Err(TextAnnotationError::InvalidEscape {
                        position: base_offset + idx,
                        sequence: format!("\\{other}"),
                    });
                }
            }
        } else {
            out.push(ch);
        }
    }
    if quoted && !closed_quote {
        return Err(TextAnnotationError::UnterminatedQuote);
    }
    if out.len() > MAX_TEXT_BYTES {
        return Err(TextAnnotationError::TextTooLong {
            len: out.len(),
            max: MAX_TEXT_BYTES,
        });
    }
    if out.trim().is_empty() {
        return Err(TextAnnotationError::EmptyText);
    }
    Ok(out)
}

/// Split validated multi-line text into normalized lines (`\r\n` / `\r` normalized to `\n`).
pub fn split_lines(raw_text: &str) -> Result<Vec<String>, TextAnnotationError> {
    if raw_text.len() > MAX_TEXT_BYTES {
        return Err(TextAnnotationError::TextTooLong {
            len: raw_text.len(),
            max: MAX_TEXT_BYTES,
        });
    }
    if let Some(pos) = raw_text.find('\0') {
        return Err(TextAnnotationError::InvalidEscape {
            position: pos,
            sequence: "\\0".to_owned(),
        });
    }
    if raw_text.trim().is_empty() {
        return Err(TextAnnotationError::EmptyText);
    }
    let normalized = raw_text.replace("\r\n", "\n").replace('\r', "\n");
    let lines: Vec<String> = normalized.split('\n').map(str::to_owned).collect();
    if lines.len() > MAX_LINES {
        return Err(TextAnnotationError::TooManyLines {
            count: lines.len(),
            max: MAX_LINES,
        });
    }
    Ok(lines)
}

/// Two-dimensional axis-aligned bounds in the text annotation's local plane coordinates.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Bounds2D {
    pub min_x: f64,
    pub min_y: f64,
    pub max_x: f64,
    pub max_y: f64,
}

impl Bounds2D {
    pub fn expand(self, margin: f64) -> Self {
        Self {
            min_x: self.min_x - margin,
            min_y: self.min_y - margin,
            max_x: self.max_x + margin,
            max_y: self.max_y + margin,
        }
    }
}

/// Deterministic layout metrics computed in model units.
#[derive(Clone, Debug, PartialEq)]
pub struct TextLayout {
    pub lines: Vec<String>,
    pub cap_height: f64,
    pub line_advance: f64,
    pub line_widths: Vec<f64>,
    pub text_width: f64,
    pub text_height: f64,
    pub text_bounds_local: Bounds2D,
    pub mask_bounds_local: Option<Bounds2D>,
    pub frame_bounds_local: Option<Bounds2D>,
    pub world_corners: [[f64; 3]; 4],
}

/// Complete specification needed to construct a [`TextAnnotation`].
#[derive(Clone, Debug, PartialEq)]
pub struct TextAnnotationSpec {
    pub raw_text: String,
    pub style: TextStyle,
    pub height_override: Option<f64>,
    pub requested_font: String,
    pub mask: TextMask,
    pub frame: TextFrame,
    pub cplane: CPlaneFrame,
    pub location: [f64; 3],
    pub model_unit: String,
}

/// Exact-geometry export guarantee: text remains a structured text entity unless explicitly exploded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExportRepresentationKind {
    StructuredTextEntity,
}

/// Structured DXF MTEXT entity descriptor (no exploded curves).
#[derive(Clone, Debug, PartialEq)]
pub struct DxfTextEntityRecord {
    pub entity_type: &'static str,
    pub insertion_point: [f64; 3],
    pub x_direction: [f64; 3],
    pub normal: [f64; 3],
    pub cap_height: f64,
    pub text: String,
    pub style_name: String,
    pub font_name: String,
    pub has_mask: bool,
    pub mask_margin: f64,
    pub frame: TextFrame,
    pub exploded_curves: usize,
}

/// Structured PDF text entity descriptor (no exploded curves).
#[derive(Clone, Debug, PartialEq)]
pub struct PdfTextEntityRecord {
    pub operator_kind: &'static str,
    pub origin: [f64; 3],
    pub x_direction: [f64; 3],
    pub y_direction: [f64; 3],
    pub normal: [f64; 3],
    pub cap_height: f64,
    pub lines: Vec<String>,
    pub font_name: String,
    pub has_mask: bool,
    pub frame: TextFrame,
    pub exploded_curves: usize,
}

/// Validated, immutable text annotation value with deterministic layout and serialization.
#[derive(Clone, Debug, PartialEq)]
pub struct TextAnnotation {
    pub schema_version: u32,
    pub raw_text: String,
    pub lines: Vec<String>,
    pub style: TextStyle,
    pub height_override: Option<f64>,
    pub cap_height: f64,
    pub font_resolution: FontResolution,
    pub mask: TextMask,
    pub frame: TextFrame,
    pub cplane: CPlaneFrame,
    pub location: [f64; 3],
    pub model_unit: String,
    pub layout: TextLayout,
    pub representation: ExportRepresentationKind,
}

impl TextAnnotation {
    /// Construct and validate a [`TextAnnotation`] from `spec` and caller-known `available_fonts`.
    pub fn build(
        spec: TextAnnotationSpec,
        available_fonts: &[&str],
    ) -> Result<Self, TextAnnotationError> {
        if unit_system_mm(spec.model_unit.trim()).is_none() {
            return Err(TextAnnotationError::InvalidUnit {
                unit: spec.model_unit,
            });
        }
        let cplane = spec.cplane.validated()?;
        if !finite3(spec.location) {
            return Err(TextAnnotationError::NonFinite { field: "location" });
        }
        spec.style.validate()?;
        spec.mask.validate()?;
        if let Some(override_h) = spec.height_override {
            if !override_h.is_finite() {
                return Err(TextAnnotationError::NonFinite {
                    field: "height_override",
                });
            }
            if override_h <= 0.0 {
                return Err(TextAnnotationError::InvalidHeight {
                    diagnostic: "height override must be positive".to_owned(),
                });
            }
        }

        let lines = split_lines(&spec.raw_text)?;
        let raw_text = lines.join("\n");
        let cap_height = spec.height_override.unwrap_or(spec.style.default_height);
        if !cap_height.is_finite() || cap_height <= 0.0 {
            return Err(TextAnnotationError::InvalidHeight {
                diagnostic: "effective cap height must be finite and positive".to_owned(),
            });
        }
        let font_resolution = resolve_font(&spec.requested_font, available_fonts)?;

        let line_advance = cap_height * spec.style.line_spacing_factor;
        let line_widths: Vec<f64> = lines
            .iter()
            .map(|line| estimate_line_width(line, cap_height))
            .collect();
        let text_width = line_widths
            .iter()
            .copied()
            .fold(0.0_f64, |acc, w| acc.max(w));
        let extra_lines = lines.len().saturating_sub(1) as f64;
        let text_height = cap_height + extra_lines * line_advance;
        if !line_advance.is_finite() || !text_width.is_finite() || !text_height.is_finite() {
            return Err(TextAnnotationError::NonFinite { field: "layout" });
        }

        // Top-left local anchor at (0, 0), text extends +X and -Y in active CPlane.
        let text_bounds_local = Bounds2D {
            min_x: 0.0,
            min_y: -text_height,
            max_x: text_width,
            max_y: 0.0,
        };
        let mask_bounds_local = if spec.mask.enabled {
            Some(text_bounds_local.expand(spec.mask.margin))
        } else {
            None
        };
        let frame_bounds_local = match spec.frame {
            TextFrame::None => None,
            TextFrame::Rectangle | TextFrame::Capsule => {
                let frame_margin = if spec.mask.enabled {
                    spec.mask.margin
                } else {
                    cap_height * 0.25
                };
                Some(text_bounds_local.expand(frame_margin))
            }
        };
        let outer = frame_bounds_local
            .or(mask_bounds_local)
            .unwrap_or(text_bounds_local);
        let world_corners = [
            cplane.offset_point(spec.location, outer.min_x, outer.min_y)?,
            cplane.offset_point(spec.location, outer.max_x, outer.min_y)?,
            cplane.offset_point(spec.location, outer.max_x, outer.max_y)?,
            cplane.offset_point(spec.location, outer.min_x, outer.max_y)?,
        ];

        let layout = TextLayout {
            lines: lines.clone(),
            cap_height,
            line_advance,
            line_widths,
            text_width,
            text_height,
            text_bounds_local,
            mask_bounds_local,
            frame_bounds_local,
            world_corners,
        };

        Ok(Self {
            schema_version: TEXT_ANNOTATION_SCHEMA_VERSION,
            raw_text,
            lines,
            style: spec.style,
            height_override: spec.height_override,
            cap_height,
            font_resolution,
            mask: spec.mask,
            frame: spec.frame,
            cplane,
            location: spec.location,
            model_unit: spec.model_unit.trim().to_owned(),
            layout,
            representation: ExportRepresentationKind::StructuredTextEntity,
        })
    }

    /// Always returns `true` for annotations that remain structured text entities.
    pub fn is_structured_text_entity(&self) -> bool {
        self.representation == ExportRepresentationKind::StructuredTextEntity
    }

    /// Export view for DXF: structured `MTEXT` entity with zero exploded curves.
    pub fn to_dxf_entity(&self) -> DxfTextEntityRecord {
        let escaped_lines: Vec<String> = self
            .lines
            .iter()
            .map(|line| escape_mtext_line(line))
            .collect();
        DxfTextEntityRecord {
            entity_type: "MTEXT",
            insertion_point: self.location,
            x_direction: self.cplane.x_axis,
            normal: self.cplane.z_axis,
            cap_height: self.cap_height,
            text: escaped_lines.join("\\P"),
            style_name: self.style.name.clone(),
            font_name: self.font_resolution.resolved_font.clone(),
            has_mask: self.mask.enabled,
            mask_margin: self.mask.margin,
            frame: self.frame,
            exploded_curves: 0,
        }
    }

    /// Export view for PDF: structured `BT ... ET` text run with zero exploded curves.
    pub fn to_pdf_entity(&self) -> PdfTextEntityRecord {
        PdfTextEntityRecord {
            operator_kind: "BT_TEXT_ET",
            origin: self.location,
            x_direction: self.cplane.x_axis,
            y_direction: self.cplane.y_axis,
            normal: self.cplane.z_axis,
            cap_height: self.cap_height,
            lines: self.lines.clone(),
            font_name: self.font_resolution.resolved_font.clone(),
            has_mask: self.mask.enabled,
            frame: self.frame,
            exploded_curves: 0,
        }
    }

    /// Serialize deterministically to a versioned wire payload for save/reopen round-trip.
    pub fn to_wire_string(&self) -> Result<String, TextAnnotationError> {
        let mut out = String::new();
        out.push_str(WIRE_HEADER);
        out.push('\n');
        push_kv(&mut out, "version", &self.schema_version.to_string());
        push_kv(&mut out, "model_unit", &escape_wire(&self.model_unit));
        push_kv(&mut out, "raw_text", &escape_wire(&self.raw_text));
        push_kv(&mut out, "style_name", &escape_wire(&self.style.name));
        push_kv(
            &mut out,
            "style_default_height",
            &format!("{:?}", self.style.default_height),
        );
        push_kv(
            &mut out,
            "style_default_font",
            &escape_wire(&self.style.default_font),
        );
        push_kv(
            &mut out,
            "style_line_spacing_factor",
            &format!("{:?}", self.style.line_spacing_factor),
        );
        match self.height_override {
            Some(h) => push_kv(&mut out, "height_override", &format!("{h:?}")),
            None => push_kv(&mut out, "height_override", "none"),
        }
        push_kv(
            &mut out,
            "requested_font",
            &escape_wire(&self.font_resolution.requested_font),
        );
        push_kv(
            &mut out,
            "resolved_font",
            &escape_wire(&self.font_resolution.resolved_font),
        );
        push_kv(
            &mut out,
            "font_used_fallback",
            if self.font_resolution.used_fallback {
                "true"
            } else {
                "false"
            },
        );
        match &self.font_resolution.diagnostic {
            Some(d) => push_kv(&mut out, "font_diagnostic", &escape_wire(d)),
            None => push_kv(&mut out, "font_diagnostic", "none"),
        }
        push_kv(
            &mut out,
            "mask_enabled",
            if self.mask.enabled { "true" } else { "false" },
        );
        push_kv(&mut out, "mask_margin", &format!("{:?}", self.mask.margin));
        match self.mask.color {
            MaskColor::Background => push_kv(&mut out, "mask_color", "background"),
            MaskColor::Rgba([r, g, b, a]) => {
                push_kv(&mut out, "mask_color", &format!("rgba:{r},{g},{b},{a}"))
            }
        }
        push_kv(
            &mut out,
            "mask_border",
            if self.mask.border { "true" } else { "false" },
        );
        let frame_str = match self.frame {
            TextFrame::None => "none",
            TextFrame::Rectangle => "rectangle",
            TextFrame::Capsule => "capsule",
        };
        push_kv(&mut out, "frame", frame_str);
        push_kv(&mut out, "cplane_origin", &fmt_vec3(self.cplane.origin));
        push_kv(&mut out, "cplane_x", &fmt_vec3(self.cplane.x_axis));
        push_kv(&mut out, "cplane_y", &fmt_vec3(self.cplane.y_axis));
        push_kv(&mut out, "cplane_z", &fmt_vec3(self.cplane.z_axis));
        push_kv(&mut out, "location", &fmt_vec3(self.location));
        out.push_str(WIRE_FOOTER);
        out.push('\n');
        Ok(out)
    }

    /// Deserialize from a wire string produced by [`Self::to_wire_string`], validating all
    /// invariants and preserving exact font fallback metadata.
    pub fn from_wire_string(wire: &str) -> Result<Self, TextAnnotationError> {
        let mut lines = wire.lines();
        let first = lines
            .next()
            .ok_or_else(|| TextAnnotationError::MalformedWireData {
                diagnostic: "empty wire payload".to_owned(),
            })?;
        if first != WIRE_HEADER {
            return Err(TextAnnotationError::MalformedWireData {
                diagnostic: "missing text annotation header".to_owned(),
            });
        }

        let mut version: Option<u32> = None;
        let mut model_unit: Option<String> = None;
        let mut raw_text: Option<String> = None;
        let mut style_name: Option<String> = None;
        let mut style_default_height: Option<f64> = None;
        let mut style_default_font: Option<String> = None;
        let mut style_line_spacing_factor: Option<f64> = None;
        let mut height_override: Option<Option<f64>> = None;
        let mut requested_font: Option<String> = None;
        let mut resolved_font: Option<String> = None;
        let mut font_used_fallback: Option<bool> = None;
        let mut font_diagnostic: Option<Option<String>> = None;
        let mut mask_enabled: Option<bool> = None;
        let mut mask_margin: Option<f64> = None;
        let mut mask_color: Option<MaskColor> = None;
        let mut mask_border: Option<bool> = None;
        let mut frame: Option<TextFrame> = None;
        let mut cplane_origin: Option<[f64; 3]> = None;
        let mut cplane_x: Option<[f64; 3]> = None;
        let mut cplane_y: Option<[f64; 3]> = None;
        let mut cplane_z: Option<[f64; 3]> = None;
        let mut location: Option<[f64; 3]> = None;
        let mut saw_footer = false;

        for line in lines.by_ref() {
            if line == WIRE_FOOTER {
                saw_footer = true;
                break;
            }
            let (key, val) =
                line.split_once('=')
                    .ok_or_else(|| TextAnnotationError::MalformedWireData {
                        diagnostic: "expected key=value line".to_owned(),
                    })?;
            match key {
                "version" => {
                    let v =
                        val.parse::<u32>()
                            .map_err(|_| TextAnnotationError::MalformedWireData {
                                diagnostic: "invalid version integer".to_owned(),
                            })?;
                    if v != TEXT_ANNOTATION_SCHEMA_VERSION {
                        return Err(TextAnnotationError::UnsupportedVersion {
                            got: v,
                            expected: TEXT_ANNOTATION_SCHEMA_VERSION,
                        });
                    }
                    version = Some(v);
                }
                "model_unit" => model_unit = Some(unescape_wire(val)?),
                "raw_text" => raw_text = Some(unescape_wire(val)?),
                "style_name" => style_name = Some(unescape_wire(val)?),
                "style_default_height" => {
                    style_default_height = Some(parse_finite_f64(val, "style.default_height")?);
                }
                "style_default_font" => style_default_font = Some(unescape_wire(val)?),
                "style_line_spacing_factor" => {
                    style_line_spacing_factor =
                        Some(parse_finite_f64(val, "style.line_spacing_factor")?);
                }
                "height_override" => {
                    height_override = Some(if val == "none" {
                        None
                    } else {
                        Some(parse_finite_f64(val, "height_override")?)
                    });
                }
                "requested_font" => requested_font = Some(unescape_wire(val)?),
                "resolved_font" => resolved_font = Some(unescape_wire(val)?),
                "font_used_fallback" => font_used_fallback = Some(parse_bool(val)?),
                "font_diagnostic" => {
                    font_diagnostic = Some(if val == "none" {
                        None
                    } else {
                        Some(unescape_wire(val)?)
                    });
                }
                "mask_enabled" => mask_enabled = Some(parse_bool(val)?),
                "mask_margin" => mask_margin = Some(parse_finite_f64(val, "mask.margin")?),
                "mask_color" => mask_color = Some(parse_mask_color(val)?),
                "mask_border" => mask_border = Some(parse_bool(val)?),
                "frame" => {
                    frame = Some(match val {
                        "none" => TextFrame::None,
                        "rectangle" => TextFrame::Rectangle,
                        "capsule" => TextFrame::Capsule,
                        _ => {
                            return Err(TextAnnotationError::MalformedWireData {
                                diagnostic: format!("unknown frame '{val}'"),
                            });
                        }
                    });
                }
                "cplane_origin" => cplane_origin = Some(parse_vec3(val, "cplane")?),
                "cplane_x" => cplane_x = Some(parse_vec3(val, "cplane")?),
                "cplane_y" => cplane_y = Some(parse_vec3(val, "cplane")?),
                "cplane_z" => cplane_z = Some(parse_vec3(val, "cplane")?),
                "location" => location = Some(parse_vec3(val, "location")?),
                _ => {
                    return Err(TextAnnotationError::MalformedWireData {
                        diagnostic: format!("unknown field '{key}'"),
                    });
                }
            }
        }

        if !saw_footer {
            return Err(TextAnnotationError::MalformedWireData {
                diagnostic: "missing text annotation footer".to_owned(),
            });
        }
        if lines.next().is_some() {
            return Err(TextAnnotationError::MalformedWireData {
                diagnostic: "unexpected trailing data after text annotation footer".to_owned(),
            });
        }

        let _ = version.ok_or_else(|| TextAnnotationError::MalformedWireData {
            diagnostic: "missing version field".to_owned(),
        })?;
        let req_font = requested_font.ok_or_else(|| TextAnnotationError::MalformedWireData {
            diagnostic: "missing requested_font".to_owned(),
        })?;
        let res_font = resolved_font.ok_or_else(|| TextAnnotationError::MalformedWireData {
            diagnostic: "missing resolved_font".to_owned(),
        })?;
        let used_fallback =
            font_used_fallback.ok_or_else(|| TextAnnotationError::MalformedWireData {
                diagnostic: "missing font_used_fallback".to_owned(),
            })?;
        let diag = font_diagnostic.ok_or_else(|| TextAnnotationError::MalformedWireData {
            diagnostic: "missing font_diagnostic".to_owned(),
        })?;

        let spec = TextAnnotationSpec {
            raw_text: raw_text.ok_or_else(|| TextAnnotationError::MalformedWireData {
                diagnostic: "missing raw_text".to_owned(),
            })?,
            style: TextStyle {
                name: style_name.ok_or_else(|| TextAnnotationError::MalformedWireData {
                    diagnostic: "missing style_name".to_owned(),
                })?,
                default_height: style_default_height.ok_or_else(|| {
                    TextAnnotationError::MalformedWireData {
                        diagnostic: "missing style_default_height".to_owned(),
                    }
                })?,
                default_font: style_default_font.ok_or_else(|| {
                    TextAnnotationError::MalformedWireData {
                        diagnostic: "missing style_default_font".to_owned(),
                    }
                })?,
                line_spacing_factor: style_line_spacing_factor.ok_or_else(|| {
                    TextAnnotationError::MalformedWireData {
                        diagnostic: "missing style_line_spacing_factor".to_owned(),
                    }
                })?,
            },
            height_override: height_override.ok_or_else(|| {
                TextAnnotationError::MalformedWireData {
                    diagnostic: "missing height_override".to_owned(),
                }
            })?,
            requested_font: req_font.clone(),
            mask: TextMask {
                enabled: mask_enabled.ok_or_else(|| TextAnnotationError::MalformedWireData {
                    diagnostic: "missing mask_enabled".to_owned(),
                })?,
                margin: mask_margin.ok_or_else(|| TextAnnotationError::MalformedWireData {
                    diagnostic: "missing mask_margin".to_owned(),
                })?,
                color: mask_color.ok_or_else(|| TextAnnotationError::MalformedWireData {
                    diagnostic: "missing mask_color".to_owned(),
                })?,
                border: mask_border.ok_or_else(|| TextAnnotationError::MalformedWireData {
                    diagnostic: "missing mask_border".to_owned(),
                })?,
            },
            frame: frame.ok_or_else(|| TextAnnotationError::MalformedWireData {
                diagnostic: "missing frame".to_owned(),
            })?,
            cplane: CPlaneFrame {
                origin: cplane_origin.ok_or_else(|| TextAnnotationError::MalformedWireData {
                    diagnostic: "missing cplane_origin".to_owned(),
                })?,
                x_axis: cplane_x.ok_or_else(|| TextAnnotationError::MalformedWireData {
                    diagnostic: "missing cplane_x".to_owned(),
                })?,
                y_axis: cplane_y.ok_or_else(|| TextAnnotationError::MalformedWireData {
                    diagnostic: "missing cplane_y".to_owned(),
                })?,
                z_axis: cplane_z.ok_or_else(|| TextAnnotationError::MalformedWireData {
                    diagnostic: "missing cplane_z".to_owned(),
                })?,
            },
            location: location.ok_or_else(|| TextAnnotationError::MalformedWireData {
                diagnostic: "missing location".to_owned(),
            })?,
            model_unit: model_unit.ok_or_else(|| TextAnnotationError::MalformedWireData {
                diagnostic: "missing model_unit".to_owned(),
            })?,
        };

        validate_short_name(&res_font, false).map_err(|()| TextAnnotationError::InvalidFontName)?;
        validate_saved_font_metadata(&req_font, &res_font, used_fallback, diag.as_deref())?;
        let mut built = Self::build(spec, &[res_font.as_str()])?;
        built.font_resolution = FontResolution {
            requested_font: req_font,
            resolved_font: res_font,
            used_fallback,
            diagnostic: diag,
        };
        Ok(built)
    }
}

fn validate_short_name(name: &str, allow_empty: bool) -> Result<(), ()> {
    if name.len() > MAX_NAME_BYTES
        || name.contains('\0')
        || name.contains('\n')
        || name.contains('\r')
    {
        return Err(());
    }
    if !allow_empty && name.trim().is_empty() {
        return Err(());
    }
    Ok(())
}

fn estimate_line_width(line: &str, cap_height: f64) -> f64 {
    let mut width = 0.0_f64;
    for ch in line.chars() {
        let factor = match ch {
            ' ' | '\t' => 0.35,
            'i' | 'l' | 'I' | '.' | ',' | ':' | ';' | '!' | '|' => 0.32,
            'm' | 'w' | 'M' | 'W' => 0.85,
            _ => DEFAULT_CHAR_WIDTH_RATIO,
        };
        width += cap_height * factor;
    }
    width
}

fn finite3(v: [f64; 3]) -> bool {
    v[0].is_finite() && v[1].is_finite() && v[2].is_finite()
}

fn vec3_len_sq(v: [f64; 3]) -> f64 {
    v[0] * v[0] + v[1] * v[1] + v[2] * v[2]
}

fn escape_mtext_line(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    for ch in line.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '{' => out.push_str("\\{"),
            '}' => out.push_str("\\}"),
            _ => out.push(ch),
        }
    }
    out
}

fn validate_saved_font_metadata(
    requested_font: &str,
    resolved_font: &str,
    used_fallback: bool,
    diagnostic: Option<&str>,
) -> Result<(), TextAnnotationError> {
    if resolved_font.trim() != resolved_font {
        return Err(TextAnnotationError::MalformedWireData {
            diagnostic: "resolved_font has leading or trailing whitespace".to_owned(),
        });
    }
    if used_fallback {
        if resolved_font != PACKAGED_DEFAULT_FONT {
            return Err(TextAnnotationError::MalformedWireData {
                diagnostic: "fallback font resolution must use packaged default font".to_owned(),
            });
        }
        if diagnostic.is_none_or(|d| d.trim().is_empty()) {
            return Err(TextAnnotationError::MalformedWireData {
                diagnostic: "fallback font resolution requires a diagnostic".to_owned(),
            });
        }
    } else {
        let req_trimmed = requested_font.trim();
        if req_trimmed.is_empty() || !req_trimmed.eq_ignore_ascii_case(resolved_font) {
            return Err(TextAnnotationError::MalformedWireData {
                diagnostic: "non-fallback font metadata disagrees with requested font".to_owned(),
            });
        }
        if diagnostic.is_some() {
            return Err(TextAnnotationError::MalformedWireData {
                diagnostic: "non-fallback font resolution must not carry a fallback diagnostic"
                    .to_owned(),
            });
        }
    }
    Ok(())
}

fn dot3(a: [f64; 3], b: [f64; 3]) -> Option<f64> {
    if !finite3(a) || !finite3(b) {
        return None;
    }
    let out = a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
    out.is_finite().then_some(out)
}

fn cross3(a: [f64; 3], b: [f64; 3]) -> Option<[f64; 3]> {
    if !finite3(a) || !finite3(b) {
        return None;
    }
    let out = [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ];
    finite3(out).then_some(out)
}

fn normalize3(v: [f64; 3]) -> Option<[f64; 3]> {
    if !finite3(v) {
        return None;
    }
    let len = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    if !len.is_finite() || len < PLANE_AXIS_EPS {
        return None;
    }
    let out = [v[0] / len, v[1] / len, v[2] / len];
    finite3(out).then_some(out)
}

fn push_kv(out: &mut String, key: &str, value: &str) {
    out.push_str(key);
    out.push('=');
    out.push_str(value);
    out.push('\n');
}

fn escape_wire(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '=' => out.push_str("\\="),
            _ => out.push(ch),
        }
    }
    out
}

fn unescape_wire(s: &str) -> Result<String, TextAnnotationError> {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            let next = chars
                .next()
                .ok_or_else(|| TextAnnotationError::MalformedWireData {
                    diagnostic: "trailing backslash in wire field".to_owned(),
                })?;
            match next {
                '\\' => out.push('\\'),
                'n' => out.push('\n'),
                'r' => out.push('\r'),
                '=' => out.push('='),
                other => {
                    return Err(TextAnnotationError::MalformedWireData {
                        diagnostic: format!("unknown wire escape '\\{other}'"),
                    });
                }
            }
        } else {
            out.push(ch);
        }
    }
    Ok(out)
}

fn fmt_vec3(v: [f64; 3]) -> String {
    format!("{:?},{:?},{:?}", v[0], v[1], v[2])
}

fn parse_finite_f64(s: &str, field: &'static str) -> Result<f64, TextAnnotationError> {
    let v = s
        .parse::<f64>()
        .map_err(|_| TextAnnotationError::MalformedWireData {
            diagnostic: format!("invalid float in {field}"),
        })?;
    if !v.is_finite() {
        return Err(TextAnnotationError::NonFinite { field });
    }
    Ok(v)
}

fn parse_vec3(s: &str, field: &'static str) -> Result<[f64; 3], TextAnnotationError> {
    let mut parts = s.split(',');
    let x = parts
        .next()
        .ok_or_else(|| TextAnnotationError::MalformedWireData {
            diagnostic: format!("missing x in {field}"),
        })?;
    let y = parts
        .next()
        .ok_or_else(|| TextAnnotationError::MalformedWireData {
            diagnostic: format!("missing y in {field}"),
        })?;
    let z = parts
        .next()
        .ok_or_else(|| TextAnnotationError::MalformedWireData {
            diagnostic: format!("missing z in {field}"),
        })?;
    if parts.next().is_some() {
        return Err(TextAnnotationError::MalformedWireData {
            diagnostic: format!("extra components in {field}"),
        });
    }
    Ok([
        parse_finite_f64(x, field)?,
        parse_finite_f64(y, field)?,
        parse_finite_f64(z, field)?,
    ])
}

fn parse_bool(s: &str) -> Result<bool, TextAnnotationError> {
    match s {
        "true" => Ok(true),
        "false" => Ok(false),
        _ => Err(TextAnnotationError::MalformedWireData {
            diagnostic: format!("invalid boolean '{s}'"),
        }),
    }
}

fn parse_mask_color(s: &str) -> Result<MaskColor, TextAnnotationError> {
    if s == "background" {
        return Ok(MaskColor::Background);
    }
    let rest = s
        .strip_prefix("rgba:")
        .ok_or_else(|| TextAnnotationError::MalformedWireData {
            diagnostic: format!("invalid mask_color '{s}'"),
        })?;
    let mut parts = rest.split(',');
    let mut rgba = [0u8; 4];
    for slot in &mut rgba {
        let token = parts
            .next()
            .ok_or_else(|| TextAnnotationError::MalformedWireData {
                diagnostic: "incomplete rgba mask_color".to_owned(),
            })?;
        *slot = token
            .parse::<u8>()
            .map_err(|_| TextAnnotationError::MalformedWireData {
                diagnostic: "invalid rgba component".to_owned(),
            })?;
    }
    if parts.next().is_some() {
        return Err(TextAnnotationError::MalformedWireData {
            diagnostic: "extra rgba component in mask_color".to_owned(),
        });
    }
    Ok(MaskColor::Rgba(rgba))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wire_escape_and_cplane_offset_roundtrip() {
        let escaped = escape_wire("a\\b=c\nd\re");
        assert_eq!(escaped, "a\\\\b\\=c\\nd\\re");
        assert_eq!(unescape_wire(&escaped).unwrap(), "a\\b=c\nd\re");

        let plane = CPlaneFrame::WORLD_TOP.validated().unwrap();
        let pt = plane.offset_point([1.0, 2.0, 3.0], 4.0, -2.0).unwrap();
        assert_eq!(pt, [5.0, 0.0, 3.0]);
    }

    #[test]
    fn rejects_empty_and_overlong_lines() {
        assert!(matches!(
            split_lines(""),
            Err(TextAnnotationError::EmptyText)
        ));
        assert!(matches!(
            split_lines("a\0b"),
            Err(TextAnnotationError::InvalidEscape { .. })
        ));
        let long = "x".repeat(MAX_TEXT_BYTES + 1);
        assert!(matches!(
            split_lines(&long),
            Err(TextAnnotationError::TextTooLong { .. })
        ));
    }

    #[test]
    fn validate_short_name_and_wide_glyph_factors() {
        assert!(validate_short_name("", false).is_err());
        assert!(validate_short_name("   \t ", false).is_err());
        assert!(validate_short_name("", true).is_ok());
        assert!(validate_short_name("Default", false).is_ok());

        for glyph in ["m", "w", "M", "W"] {
            let width = estimate_line_width(glyph, 10.0);
            assert!(
                (width - 8.5).abs() < 1e-12,
                "expected width 8.5 for '{glyph}', got {width}"
            );
        }
        assert!((estimate_line_width("mwMW", 2.0) - 6.8).abs() < 1e-12);
    }
}
