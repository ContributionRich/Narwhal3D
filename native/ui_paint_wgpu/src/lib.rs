//! wgpu painter for ui_core draw lists (Draw-list ABI 4 plus the proposed v5 ops).
//!
//! GPL-3.0-or-later.
//!
//! * [`ops`]: the painter IR. [`ops::decode_v4`] turns validated ABI 4 bytes into ops;
//!   v5 producers build [`ops::PaintList`] directly (rounded rects, shaped text runs,
//!   icons from an atlas, DPI `scale`).
//! * [`painter::Painter`]: paints a list into any texture view of its format inside the
//!   caller's command encoder -- the entry point a windowed host uses every frame.
//! * [`offscreen::OffscreenGpu`]: device without a window, render-to-texture + read-back
//!   for tests, screenshots and automation.
//! * [`fonts::FontSet`]: packaged fonts only (no system font scan); text is shaped by
//!   cosmic-text and rasterised by swash through glyphon's atlas.
//!
//! See `README.md` for the op table, tolerances and what is not implemented yet.

pub mod fonts;
pub mod golden;
pub mod image;
pub mod offscreen;
pub mod ops;
pub mod outlines;
pub mod painter;

pub use fonts::FontSet;
pub use image::RgbaImage;
pub use offscreen::OffscreenGpu;
pub use ops::{decode_v4, PaintList, PaintOp};
pub use painter::{PaintError, PaintStats, Painter};
