//! Cursor snap marker outline and label placement snapshot (OURS ABI 1, #822).
//!
//! GPL-3.0-or-later.
//!
//! Computes the pane-local, physical-pixel open square outline (4 edges / 8 ordered
//! line endpoints, zero filled triangles) and label baseline `(x + h + 4, y + h - 2)`
//! matching `narwhal3d/ui.py:draw_snap_marker`.
//!
//! Error/revision/capacity policy is `OURS` (not reference-application behavior):
//! - A pane mismatch (`snap_pane != Some(pane)`) or projection miss (`projected_xy == None`)
//!   yields a valid empty snapshot (0 items, not an error).
//! - An empty UTF-8 label preserves all 8 outline endpoints.
//! - `half_size` is already in physical pixels and is never multiplied by DPI a second time.
//! - Invalid pointers, alignment, sizes, overlap, non-finite inputs, invalid UTF-8/NUL,
//!   out-of-range style, or coordinate overflow fail closed without writing partial output.
//! - Short `out_label` capacity returns `STATUS_ERR_SHORT`, reports the needed byte count
//!   in `*out_label_needed`, and leaves `output` and `out_label` untouched.

use crate::draw_list::{DrawList, DrawListError, MAX_FONT_ID, MAX_FONT_SIZE, MAX_TEXT_BYTES};

/// Maximum UTF-8 label byte length accepted by `snap_marker` and `DrawList::text`.
pub const MAX_LABEL_BYTES: usize = MAX_TEXT_BYTES;

/// Maximum caller-provided output label buffer capacity accepted by the C ABI.
pub const MAX_LABEL_BUFFER_CAPACITY: usize = 65_536;

/// Maximum absolute pixel coordinate accepted for outline corners and label baseline
/// (matches `draw_list.rs` text baseline bound).
pub const MAX_COORD_ABS: f64 = 16_777_216.0;

/// Maximum physical-pixel half-size accepted for a snap marker box.
pub const MAX_HALF_SIZE: f64 = 4096.0;

/// C ABI status: success.
pub const STATUS_OK: u32 = 0;
/// C ABI status: invalid argument, descriptor, pointer, alignment, overlap, UTF-8, or style.
pub const STATUS_ERR_ARG: u32 = 1;
/// C ABI status: `out_label_capacity` is smaller than the required UTF-8 label byte length.
/// Leaves `output` and `out_label` completely untouched and writes needed length to `*out_label_needed`.
pub const STATUS_ERR_SHORT: u32 = 3;
/// C ABI status: computed outline or baseline coordinate overflowed numeric bounds.
pub const STATUS_ERR_OVERFLOW: u32 = 4;

/// Input flag: `snap_pane_x` / `snap_pane_y` represent `Some(PaneId)`.
pub const FLAG_HAS_SNAP_PANE: u32 = 1 << 0;
/// Input flag: `projected_x` / `projected_y` represent `Some([x, y])`.
pub const FLAG_HAS_PROJECTED_XY: u32 = 1 << 1;
const VALID_FLAGS: u32 = FLAG_HAS_SNAP_PANE | FLAG_HAS_PROJECTED_XY;

/// Stable viewport pane identity (`(area.x, area.y)` from host layout).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct PaneId {
    pub x: i64,
    pub y: i64,
}

impl PaneId {
    pub const fn new(x: i64, y: i64) -> Self {
        Self { x, y }
    }
}

/// Visual style parameters echoed into a [`SnapMarkerSnapshot`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SnapMarkerStyle {
    pub outline_color: [f64; 4],
    pub label_color: [f64; 4],
    pub label_font_size: f64,
    pub label_font_id: u32,
}

impl Default for SnapMarkerStyle {
    fn default() -> Self {
        Self {
            outline_color: [0.80, 0.10, 0.40, 1.0],
            label_color: [0.80, 0.10, 0.40, 1.0],
            label_font_size: 12.0,
            label_font_id: 0,
        }
    }
}

/// Explicit failure reasons returned by [`snap_marker`] and [`SnapMarkerSnapshot::emit_to_draw_list`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UiError {
    /// Non-finite or out-of-domain numeric input (`half_size`, coordinates, or RGBA color).
    InvalidNumber,
    /// Malformed UTF-8, interior NUL byte, or label longer than [`MAX_LABEL_BYTES`].
    InvalidLabel,
    /// Invalid font size (`<= 0` or `> MAX_FONT_SIZE`) or font id (`> MAX_FONT_ID`).
    InvalidStyle,
    /// Computed corner or label baseline exceeded [`MAX_COORD_ABS`] or became non-finite.
    Overflow,
    /// Underlying `DrawList` emission error.
    DrawList(DrawListError),
}

/// Immutable, owned pixel-space snap marker snapshot.
#[derive(Clone, Debug, PartialEq)]
pub struct SnapMarkerSnapshot {
    /// Eight ordered 2D line endpoints (4 segments forming an open box) when visible,
    /// or empty when hidden. Never contains filled triangles.
    pub line_endpoints: Vec<[f64; 2]>,
    /// Label baseline `(x + h + 4, y + h - 2)` when visible, or `None` when hidden.
    pub label_baseline: Option<[f64; 2]>,
    /// UTF-8 label bytes preserved byte-for-byte when visible, or empty when hidden/unlabeled.
    pub label_utf8: Vec<u8>,
    /// Visual style parameters for painting.
    pub style: SnapMarkerStyle,
    /// Caller-supplied monotonic snapshot revision (OURS policy).
    pub revision: u64,
}

impl SnapMarkerSnapshot {
    fn empty(style: SnapMarkerStyle, revision: u64) -> Self {
        Self {
            line_endpoints: Vec::new(),
            label_baseline: None,
            label_utf8: Vec::new(),
            style,
            revision,
        }
    }

    /// Returns `true` when the marker is hidden (pane mismatch or projection miss).
    pub fn is_empty(&self) -> bool {
        self.line_endpoints.is_empty()
    }

    /// Number of filled triangles owned by this snapshot (always `0`: open box outline only).
    pub const fn filled_triangle_count(&self) -> usize {
        0
    }

    /// Number of logical paint items: `0` when hidden, `1` when outline-only, `2` when
    /// outline plus non-empty label.
    pub fn item_count(&self) -> usize {
        if self.line_endpoints.is_empty() {
            0
        } else if self.label_utf8.is_empty() {
            1
        } else {
            2
        }
    }

    /// Emit this snapshot into a native [`DrawList`] using `OP_LINES` and (if non-empty) `OP_TEXT`.
    /// Never emits filled triangles or rectangles.
    pub fn emit_to_draw_list(&self, list: &mut DrawList) -> Result<(), UiError> {
        if self.line_endpoints.is_empty() {
            return Ok(());
        }
        let mut xy = Vec::with_capacity(self.line_endpoints.len() * 2);
        for &[px, py] in &self.line_endpoints {
            xy.push(px as f32);
            xy.push(py as f32);
        }
        list.lines(&xy, self.style.outline_color)
            .map_err(UiError::DrawList)?;
        if !self.label_utf8.is_empty() {
            if let Some([bx, by]) = self.label_baseline {
                list.text(
                    bx,
                    by,
                    self.style.label_font_size,
                    self.style.label_font_id,
                    self.style.label_color,
                    &self.label_utf8,
                )
                .map_err(UiError::DrawList)?;
            }
        }
        Ok(())
    }

    /// Encode this snapshot into a self-contained validated native draw-list byte buffer.
    pub fn encode_draw_list(
        &self,
        width: u32,
        height: u32,
        stage: u32,
    ) -> Result<Vec<u8>, UiError> {
        let mut list = DrawList::new(width, height, stage).map_err(UiError::DrawList)?;
        self.emit_to_draw_list(&mut list)?;
        list.finish().map_err(UiError::DrawList)
    }
}

fn finite_rgba(color: &[f64; 4]) -> bool {
    color
        .iter()
        .all(|v| v.is_finite() && v.abs() <= f32::MAX as f64)
}

fn validate_style(style: &SnapMarkerStyle) -> Result<(), UiError> {
    if !finite_rgba(&style.outline_color) || !finite_rgba(&style.label_color) {
        return Err(UiError::InvalidNumber);
    }
    if !style.label_font_size.is_finite()
        || style.label_font_size <= 0.0
        || (style.label_font_size as f32) > MAX_FONT_SIZE
        || style.label_font_id > MAX_FONT_ID
    {
        return Err(UiError::InvalidStyle);
    }
    Ok(())
}

fn validate_label(label_utf8: &[u8]) -> Result<(), UiError> {
    if label_utf8.len() > MAX_LABEL_BYTES
        || label_utf8.contains(&0)
        || std::str::from_utf8(label_utf8).is_err()
    {
        return Err(UiError::InvalidLabel);
    }
    Ok(())
}

/// Build an immutable pixel-space snap marker snapshot.
///
/// - `pane` is the viewport pane currently being painted.
/// - `snap_pane` is `Some(id)` when the active snap belongs to a specific pane, or `None`
///   when no pane restriction is active (matching `narwhal3d/ui.py:16428`).
/// - `projected_xy` is the host-projected 2D region coordinate in physical pixels, or `None`
///   on a projection miss.
/// - `half_size` is the marker half-width in physical pixels (not multiplied by DPI again).
/// - `label_utf8` is preserved byte-for-byte; an empty label still keeps the 8 outline endpoints.
pub fn snap_marker(
    pane: PaneId,
    snap_pane: Option<PaneId>,
    projected_xy: Option<[f64; 2]>,
    half_size: f64,
    label_utf8: &[u8],
    style: SnapMarkerStyle,
    revision: u64,
) -> Result<SnapMarkerSnapshot, UiError> {
    validate_style(&style)?;
    validate_label(label_utf8)?;
    if !half_size.is_finite() || half_size <= 0.0 || half_size > MAX_HALF_SIZE {
        return Err(UiError::InvalidNumber);
    }
    if let Some([x, y]) = projected_xy {
        if !x.is_finite() || !y.is_finite() {
            return Err(UiError::InvalidNumber);
        }
    }

    // Pane isolation and projection miss yield a valid empty snapshot, not an error.
    if snap_pane.is_some_and(|sp| sp != pane) {
        return Ok(SnapMarkerSnapshot::empty(style, revision));
    }
    let Some([x, y]) = projected_xy else {
        return Ok(SnapMarkerSnapshot::empty(style, revision));
    };

    let h = half_size;
    let c0 = [x - h, y - h];
    let c1 = [x + h, y - h];
    let c2 = [x + h, y + h];
    let c3 = [x - h, y + h];
    let bx = x + h + 4.0;
    let by = y + h - 2.0;

    for v in [
        c0[0], c0[1], c1[0], c1[1], c2[0], c2[1], c3[0], c3[1], bx, by,
    ] {
        if !v.is_finite() || v.abs() > MAX_COORD_ABS {
            return Err(UiError::Overflow);
        }
    }

    let mut line_endpoints = Vec::with_capacity(8);
    // Open box edges 0..2: bottom, right, top.
    for &(start, end) in &[(c0, c1), (c1, c2), (c2, c3)] {
        line_endpoints.push(start);
        line_endpoints.push(end);
    }
    // Edge 3 (final closing edge): left (top -> bottom).
    line_endpoints.extend_from_slice(&[c3, c0]);

    Ok(SnapMarkerSnapshot {
        line_endpoints,
        label_baseline: Some([bx, by]),
        label_utf8: label_utf8.to_vec(),
        style,
        revision,
    })
}

// ---------------------------------------------------------------------------
// Additive C ABI 1 (#822)
// ---------------------------------------------------------------------------

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct NarwhalSnapMarkerInput {
    pub pane_x: i64,
    pub pane_y: i64,
    pub snap_pane_x: i64,
    pub snap_pane_y: i64,
    pub projected_x: f64,
    pub projected_y: f64,
    pub half_size: f64,
    pub outline_color: [f64; 4],
    pub label_color: [f64; 4],
    pub label_font_size: f64,
    pub revision: u64,
    pub label_font_id: u32,
    pub flags: u32,
    pub reserved: [u32; 2],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct NarwhalSnapMarkerOutput {
    pub revision: u64,
    pub visible: u32,
    pub endpoint_count: u32,
    pub has_label: u32,
    pub label_font_id: u32,
    pub endpoints: [f64; 16],
    pub label_baseline: [f64; 2],
    pub outline_color: [f64; 4],
    pub label_color: [f64; 4],
    pub label_font_size: f64,
    pub label_len: u64,
}

const _: () = assert!(std::mem::size_of::<NarwhalSnapMarkerInput>() == 152);
const _: () = assert!(std::mem::size_of::<NarwhalSnapMarkerOutput>() == 248);

#[inline]
fn is_aligned<T>(ptr: *const T) -> bool {
    (ptr as usize).is_multiple_of(std::mem::align_of::<T>())
}

#[inline]
fn struct_range<T>(ptr: *const T) -> Option<(usize, usize)> {
    if ptr.is_null() || !is_aligned(ptr) {
        return None;
    }
    let start = ptr as usize;
    let end = start.checked_add(std::mem::size_of::<T>())?;
    Some((start, end))
}

#[inline]
fn slice_range(ptr: *const u8, len: usize, max_len: usize) -> Option<(usize, usize)> {
    if len > max_len {
        return None;
    }
    if len == 0 {
        return Some((0, 0));
    }
    if ptr.is_null() {
        return None;
    }
    let start = ptr as usize;
    let end = start.checked_add(len)?;
    Some((start, end))
}

#[inline]
fn ranges_overlap(a: (usize, usize), b: (usize, usize)) -> bool {
    a.0 < a.1 && b.0 < b.1 && a.0 < b.1 && b.0 < a.1
}

#[no_mangle]
pub extern "C" fn narwhal_ui_snap_marker_abi() -> u32 {
    1
}

/// Build a pixel-space cursor snap marker snapshot across the C ABI.
///
/// All pointer, alignment, size, capacity, and pairwise overlap checks run strictly
/// before any memory read or write. Never forms `&mut` over uninitialized caller memory.
///
/// - On `STATUS_ERR_ARG` or `STATUS_ERR_OVERFLOW`: zero bytes written to any output.
/// - On `STATUS_ERR_SHORT`: writes only `*out_label_needed` with the required UTF-8 byte
///   length; `output` and `out_label` are left completely untouched.
/// - On `STATUS_OK`: writes `*output`, copies the UTF-8 label into `out_label` (if non-empty),
///   and writes `*out_label_needed`.
///
/// # Safety
/// - `input` must be non-null, aligned, and readable for one initialized `NarwhalSnapMarkerInput`.
/// - For nonzero `label_len`, `label_utf8` must be non-null and readable for `label_len` bytes.
/// - `output` must be non-null, aligned, and writable for one `NarwhalSnapMarkerOutput`.
/// - For nonzero `out_label_capacity`, `out_label` must be non-null and writable for
///   `out_label_capacity` bytes.
/// - `out_label_needed` must be non-null, aligned, and writable for one `usize`.
/// - Writable outputs must not overlap each other or any input buffer.
#[no_mangle]
pub unsafe extern "C" fn narwhal_ui_snap_marker_build(
    input: *const NarwhalSnapMarkerInput,
    input_bytes: usize,
    label_utf8: *const u8,
    label_len: usize,
    output: *mut NarwhalSnapMarkerOutput,
    output_bytes: usize,
    out_label: *mut u8,
    out_label_capacity: usize,
    out_label_needed: *mut usize,
) -> u32 {
    if input_bytes != std::mem::size_of::<NarwhalSnapMarkerInput>()
        || output_bytes != std::mem::size_of::<NarwhalSnapMarkerOutput>()
    {
        return STATUS_ERR_ARG;
    }
    let (
        Some(in_range),
        Some(label_in_range),
        Some(out_range),
        Some(label_out_range),
        Some(needed_range),
    ) = (
        struct_range(input),
        slice_range(label_utf8, label_len, MAX_LABEL_BYTES),
        struct_range(output),
        slice_range(out_label, out_label_capacity, MAX_LABEL_BUFFER_CAPACITY),
        struct_range(out_label_needed),
    )
    else {
        return STATUS_ERR_ARG;
    };

    // Writable outputs must not overlap each other or any input buffer.
    let outputs = [out_range, label_out_range, needed_range];
    let inputs = [in_range, label_in_range];
    for (i, &a) in outputs.iter().enumerate() {
        for &b in &outputs[i + 1..] {
            if ranges_overlap(a, b) {
                return STATUS_ERR_ARG;
            }
        }
        for &inp in &inputs {
            if ranges_overlap(a, inp) {
                return STATUS_ERR_ARG;
            }
        }
    }

    let req = std::ptr::read(input);
    if (req.flags & !VALID_FLAGS) != 0 || req.reserved != [0, 0] {
        return STATUS_ERR_ARG;
    }

    let label_slice = if label_len == 0 {
        &[]
    } else {
        std::slice::from_raw_parts(label_utf8, label_len)
    };

    let pane = PaneId::new(req.pane_x, req.pane_y);
    let snap_pane = if (req.flags & FLAG_HAS_SNAP_PANE) != 0 {
        Some(PaneId::new(req.snap_pane_x, req.snap_pane_y))
    } else {
        None
    };
    let projected_xy = if (req.flags & FLAG_HAS_PROJECTED_XY) != 0 {
        Some([req.projected_x, req.projected_y])
    } else {
        None
    };
    let style = SnapMarkerStyle {
        outline_color: req.outline_color,
        label_color: req.label_color,
        label_font_size: req.label_font_size,
        label_font_id: req.label_font_id,
    };

    let snapshot = match snap_marker(
        pane,
        snap_pane,
        projected_xy,
        req.half_size,
        label_slice,
        style,
        req.revision,
    ) {
        Ok(snap) => snap,
        Err(UiError::Overflow) => return STATUS_ERR_OVERFLOW,
        Err(_) => return STATUS_ERR_ARG,
    };

    let needed = snapshot.label_utf8.len();
    if needed > out_label_capacity {
        std::ptr::write(out_label_needed, needed);
        return STATUS_ERR_SHORT;
    }

    let mut out = NarwhalSnapMarkerOutput {
        revision: snapshot.revision,
        visible: u32::from(!snapshot.is_empty()),
        endpoint_count: snapshot.line_endpoints.len() as u32,
        has_label: u32::from(!snapshot.label_utf8.is_empty()),
        label_font_id: snapshot.style.label_font_id,
        endpoints: [0.0; 16],
        label_baseline: snapshot.label_baseline.unwrap_or([0.0, 0.0]),
        outline_color: snapshot.style.outline_color,
        label_color: snapshot.style.label_color,
        label_font_size: snapshot.style.label_font_size,
        label_len: needed as u64,
    };
    for (idx, &[px, py]) in snapshot.line_endpoints.iter().take(8).enumerate() {
        out.endpoints[idx * 2] = px;
        out.endpoints[idx * 2 + 1] = py;
    }

    if needed > 0 {
        std::ptr::copy_nonoverlapping(snapshot.label_utf8.as_ptr(), out_label, needed);
    }
    std::ptr::write(output, out);
    std::ptr::write(out_label_needed, needed);
    STATUS_OK
}
