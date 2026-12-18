// SPDX-License-Identifier: GPL-3.0-or-later
//! The opened openNURBS model, read-only by type.
#![allow(unsafe_code)]
//!
//! The opened model is shared between the document and background saves
//! ([`crate::NarwhalSnapshot`]), so it is `Send + Sync`. That is sound only because nothing
//! can mutate it after open, and this is enforced, not just documented: the owning handle
//! never hands out its pointer, every C entry point that takes the model takes this
//! [`ReadOnly`] handle (C++ `const void*`), and a `ReadOnly` yields only a `*const` pointer.
//! A mutating entry point would need a `*mut` model, which cannot be obtained:
//!
//! ```compile_fail
//! fn mutate(m: narwhal_host_document::read_only_model::ReadOnly) -> *mut std::ffi::c_void {
//!     m.as_ptr() // a `*const c_void`: mismatched types
//! }
//! ```
//!
//! ```compile_fail
//! fn mutate(m: narwhal_host_document::read_only_model::ReadOnly) -> *mut std::ffi::c_void {
//!     m.0 as *mut _ // the pointer is private
//! }
//! ```
//!
//! ```
//! fn shared<T: Send + Sync>() {}
//! shared::<narwhal_host_document::read_only_model::ReadOnly>();
//! ```

/// A read-only handle to the opened model (C++ `const void*`).
#[repr(transparent)]
#[derive(Clone, Copy, Debug)]
pub struct ReadOnly(*const std::ffi::c_void);

// SAFETY: the C entry points taking a ReadOnly only read the model (C++ const access), and
// the model outlives every ReadOnly (it is owned by an Arc held by whoever passes it).
unsafe impl Send for ReadOnly {}
unsafe impl Sync for ReadOnly {}

impl ReadOnly {
    pub(crate) fn new(p: *const std::ffi::c_void) -> Self {
        Self(p)
    }
    /// The model as C++ `const void*`.
    pub fn as_ptr(self) -> *const std::ffi::c_void {
        self.0
    }
}
