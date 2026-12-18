// SPDX-License-Identifier: GPL-3.0-or-later
//! Safe wrappers over cpp/hostdoc.cpp. Without the openNURBS glue every call reports
//! "openNURBS glue not built" -- never a silent fallback.
#![allow(unsafe_code)]

#[cfg_attr(has_opennurbs, allow(dead_code))]
pub(crate) const NOT_BUILT: &str =
    "openNURBS glue not built (set NARWHAL_OPENNURBS_TREE and NARWHAL_OPENNURBS_BUILD)";

#[cfg(has_opennurbs)]
mod sys {
    use std::ffi::{c_char, c_int, c_void};
    extern "C" {
        pub fn nhd_free(p: *mut c_void);
        pub fn nhd_new_model() -> *mut c_void;
        pub fn nhd_open(path: *const c_char, error: *mut *mut c_char) -> *mut c_void;
        pub fn nhd_close(model: *mut c_void);
        pub fn nhd_export(model: *mut c_void, size: *mut usize, error: *mut *mut c_char)
            -> *mut u8;
        pub fn nhd_object_archive(
            model: *mut c_void,
            id: *const u8,
            attributes: c_int,
            size: *mut usize,
            error: *mut *mut c_char,
        ) -> *mut u8;
        pub fn nhd_default_attributes(size: *mut usize, error: *mut *mut c_char) -> *mut u8;
        pub fn nhd_geometry_info(
            bytes: *const u8,
            n: usize,
            size: *mut usize,
            error: *mut *mut c_char,
        ) -> *mut u8;
        pub fn nhd_geometry_set_user_string(
            bytes: *const u8,
            n: usize,
            key: *const c_char,
            value: *const c_char,
            size: *mut usize,
            error: *mut *mut c_char,
        ) -> *mut u8;
        pub fn nhd_brep_flip(
            bytes: *const u8,
            n: usize,
            size: *mut usize,
            error: *mut *mut c_char,
        ) -> *mut u8;
        pub fn nhd_brep_nhf(
            bytes: *const u8,
            n: usize,
            size: *mut usize,
            error: *mut *mut c_char,
        ) -> *mut u8;
        pub fn nhd_brep_signed_volume(
            bytes: *const u8,
            n: usize,
            size: *mut usize,
            error: *mut *mut c_char,
        ) -> *mut u8;
        pub fn nhd_geometry_transform(
            bytes: *const u8,
            n: usize,
            m16: *const f64,
            size: *mut usize,
            error: *mut *mut c_char,
        ) -> *mut u8;
        pub fn nhd_nurbs_curve(
            dim: c_int,
            rational: c_int,
            order: c_int,
            count: c_int,
            cv: *const f64,
            knots: *const f64,
            size: *mut usize,
            error: *mut *mut c_char,
        ) -> *mut u8;
        pub fn nhd_nurbs_surface(
            rational: c_int,
            order_u: c_int,
            order_v: c_int,
            count_u: c_int,
            count_v: c_int,
            cv: *const f64,
            knots_u: *const f64,
            knots_v: *const f64,
            size: *mut usize,
            error: *mut *mut c_char,
        ) -> *mut u8;
        pub fn nhd_save(
            model: *mut c_void,
            plan: *const u8,
            n: usize,
            path: *const c_char,
            error: *mut *mut c_char,
        ) -> c_int;
        pub fn nhd_records(
            path: *const c_char,
            size: *mut usize,
            error: *mut *mut c_char,
        ) -> *mut u8;
        pub fn nhd_testing_cylinder(
            radius: f64,
            height: f64,
            t0: f64,
            t1: f64,
            transposed: c_int,
            size: *mut usize,
            error: *mut *mut c_char,
        ) -> *mut u8;
        pub fn nhd_write_fixture(path: *const c_char, error: *mut *mut c_char) -> c_int;
        pub fn nhd_unit_scale(from: u32, to: u32) -> f64;
        pub fn nhd_write_structures_fixture(path: *const c_char, error: *mut *mut c_char) -> c_int;
        pub fn nhd_display(
            bytes: *const u8,
            n: usize,
            size: *mut usize,
            error: *mut *mut c_char,
        ) -> *mut u8;
        pub fn nhd_build_point(
            xyz: *const f64,
            size: *mut usize,
            error: *mut *mut c_char,
        ) -> *mut u8;
        pub fn nhd_build_box(
            corners: *const f64,
            size: *mut usize,
            error: *mut *mut c_char,
        ) -> *mut u8;
        pub fn nhd_build_surface_brep(
            bytes: *const u8,
            n: usize,
            size: *mut usize,
            error: *mut *mut c_char,
        ) -> *mut u8;
        pub fn nhd_build_planar_face(
            bytes: *const u8,
            n: usize,
            size: *mut usize,
            error: *mut *mut c_char,
        ) -> *mut u8;
        pub fn nhd_brep_from_description(
            text: *const c_char,
            n: usize,
            size: *mut usize,
            error: *mut *mut c_char,
        ) -> *mut u8;
        pub fn nhd_build_instance(
            id16: *const u8,
            m16: *const f64,
            size: *mut usize,
            error: *mut *mut c_char,
        ) -> *mut u8;
        pub fn nhd_build_mesh_proxy(
            verts: *const f64,
            nv: u32,
            tris: *const u32,
            nt: u32,
            size: *mut usize,
            error: *mut *mut c_char,
        ) -> *mut u8;
        pub fn nhd_build_extrusion(
            bytes: *const u8,
            n: usize,
            height: f64,
            size: *mut usize,
            error: *mut *mut c_char,
        ) -> *mut u8;
    }
}

#[cfg(has_opennurbs)]
mod imp {
    use super::sys;
    use crate::Error;
    use std::ffi::{c_char, c_void, CStr, CString};
    use std::path::Path;

    fn cpath(path: &Path) -> Result<CString, Error> {
        CString::new(
            path.to_str()
                .ok_or_else(|| Error::new("path is not UTF-8"))?,
        )
        .map_err(|_| Error::new("path holds a NUL byte"))
    }
    fn cstr(s: &str) -> Result<CString, Error> {
        CString::new(s).map_err(|_| Error::new("text holds a NUL byte"))
    }
    unsafe fn take_error(error: *mut c_char) -> Error {
        if error.is_null() {
            return Error::new("native failure without a message");
        }
        let text = CStr::from_ptr(error).to_string_lossy().into_owned();
        sys::nhd_free(error.cast());
        Error::new(text)
    }
    unsafe fn take(buffer: *mut u8, size: usize, error: *mut c_char) -> Result<Vec<u8>, Error> {
        if buffer.is_null() {
            return Err(take_error(error));
        }
        let out = std::slice::from_raw_parts(buffer, size).to_vec();
        sys::nhd_free(buffer.cast());
        Ok(out)
    }
    macro_rules! call {
        ($f:ident($($a:expr),*)) => {{
            let mut size = 0usize;
            let mut error: *mut c_char = std::ptr::null_mut();
            unsafe { take(sys::$f($($a,)* &mut size, &mut error), size, error) }
        }};
    }

    pub struct Model(*mut c_void);
    // SAFETY: the handle is owned by one Document; openNURBS model access is not shared.
    unsafe impl Send for Model {}
    impl Drop for Model {
        fn drop(&mut self) {
            unsafe { sys::nhd_close(self.0) }
        }
    }
    impl Model {
        pub fn new() -> Result<Self, Error> {
            Ok(Self(unsafe { sys::nhd_new_model() }))
        }
        pub fn open(path: &Path) -> Result<Self, Error> {
            let p = cpath(path)?;
            let mut error: *mut c_char = std::ptr::null_mut();
            let m = unsafe { sys::nhd_open(p.as_ptr(), &mut error) };
            if m.is_null() {
                return Err(unsafe { take_error(error) });
            }
            Ok(Self(m))
        }
        pub fn export(&self) -> Result<Vec<u8>, Error> {
            call!(nhd_export(self.0))
        }
        pub fn object_archive(&self, id: &[u8; 16], attributes: bool) -> Result<Vec<u8>, Error> {
            call!(nhd_object_archive(self.0, id.as_ptr(), attributes as i32))
        }
        pub fn save(&self, plan: &[u8], path: &Path) -> Result<(), Error> {
            let p = cpath(path)?;
            let mut error: *mut c_char = std::ptr::null_mut();
            match unsafe {
                sys::nhd_save(self.0, plan.as_ptr(), plan.len(), p.as_ptr(), &mut error)
            } {
                0 => Ok(()),
                _ => Err(unsafe { take_error(error) }),
            }
        }
    }
    pub fn default_attributes() -> Result<Vec<u8>, Error> {
        call!(nhd_default_attributes())
    }
    pub fn geometry_info(bytes: &[u8]) -> Result<Vec<u8>, Error> {
        call!(nhd_geometry_info(bytes.as_ptr(), bytes.len()))
    }
    pub fn set_user_string(bytes: &[u8], key: &str, value: Option<&str>) -> Result<Vec<u8>, Error> {
        let k = cstr(key)?;
        let v = value.map(cstr).transpose()?;
        let vp = v.as_ref().map_or(std::ptr::null(), |v| v.as_ptr());
        call!(nhd_geometry_set_user_string(
            bytes.as_ptr(),
            bytes.len(),
            k.as_ptr(),
            vp
        ))
    }
    pub fn flip(bytes: &[u8]) -> Result<Vec<u8>, Error> {
        call!(nhd_brep_flip(bytes.as_ptr(), bytes.len()))
    }
    pub fn nhf(bytes: &[u8]) -> Result<Vec<u8>, Error> {
        call!(nhd_brep_nhf(bytes.as_ptr(), bytes.len()))
    }
    pub fn signed_volume(bytes: &[u8]) -> Result<Vec<u8>, Error> {
        call!(nhd_brep_signed_volume(bytes.as_ptr(), bytes.len()))
    }
    pub fn transform(bytes: &[u8], m: &[f64; 16]) -> Result<Vec<u8>, Error> {
        call!(nhd_geometry_transform(
            bytes.as_ptr(),
            bytes.len(),
            m.as_ptr()
        ))
    }
    pub fn nurbs_curve(
        dim: i32,
        rational: bool,
        order: i32,
        count: i32,
        cv: &[f64],
        knots: &[f64],
    ) -> Result<Vec<u8>, Error> {
        call!(nhd_nurbs_curve(
            dim,
            rational as i32,
            order,
            count,
            cv.as_ptr(),
            knots.as_ptr()
        ))
    }
    #[allow(clippy::too_many_arguments)]
    pub fn nurbs_surface(
        rational: bool,
        order: [i32; 2],
        count: [i32; 2],
        cv: &[f64],
        ku: &[f64],
        kv: &[f64],
    ) -> Result<Vec<u8>, Error> {
        call!(nhd_nurbs_surface(
            rational as i32,
            order[0],
            order[1],
            count[0],
            count[1],
            cv.as_ptr(),
            ku.as_ptr(),
            kv.as_ptr()
        ))
    }
    pub fn display(bytes: &[u8]) -> Result<Vec<u8>, Error> {
        call!(nhd_display(bytes.as_ptr(), bytes.len()))
    }
    pub fn build_point(p: &[f64; 3]) -> Result<Vec<u8>, Error> {
        call!(nhd_build_point(p.as_ptr()))
    }
    pub fn build_box(c: &[f64; 24]) -> Result<Vec<u8>, Error> {
        call!(nhd_build_box(c.as_ptr()))
    }
    pub fn build_surface_brep(bytes: &[u8]) -> Result<Vec<u8>, Error> {
        call!(nhd_build_surface_brep(bytes.as_ptr(), bytes.len()))
    }
    pub fn build_planar_face(bytes: &[u8]) -> Result<Vec<u8>, Error> {
        call!(nhd_build_planar_face(bytes.as_ptr(), bytes.len()))
    }
    pub fn brep_from_description(text: &str) -> Result<Vec<u8>, Error> {
        call!(nhd_brep_from_description(text.as_ptr().cast(), text.len()))
    }
    pub fn unit_scale(from: u32, to: u32) -> f64 {
        unsafe { sys::nhd_unit_scale(from, to) }
    }
    pub fn build_instance(id: &[u8; 16], m: &[f64; 16]) -> Result<Vec<u8>, Error> {
        call!(nhd_build_instance(id.as_ptr(), m.as_ptr()))
    }
    pub fn build_mesh_proxy(verts: &[f64], tris: &[u32]) -> Result<Vec<u8>, Error> {
        call!(nhd_build_mesh_proxy(
            verts.as_ptr(),
            (verts.len() / 3) as u32,
            tris.as_ptr(),
            (tris.len() / 3) as u32
        ))
    }
    pub fn build_extrusion(bytes: &[u8], height: f64) -> Result<Vec<u8>, Error> {
        call!(nhd_build_extrusion(bytes.as_ptr(), bytes.len(), height))
    }
    pub fn records(path: &Path) -> Result<Vec<u8>, Error> {
        let p = cpath(path)?;
        call!(nhd_records(p.as_ptr()))
    }
    pub fn testing_cylinder(
        radius: f64,
        height: f64,
        t: [f64; 2],
        transposed: bool,
    ) -> Result<Vec<u8>, Error> {
        call!(nhd_testing_cylinder(
            radius,
            height,
            t[0],
            t[1],
            transposed as std::os::raw::c_int
        ))
    }
    pub fn write_fixture(path: &Path) -> Result<(), Error> {
        let p = cpath(path)?;
        let mut error: *mut c_char = std::ptr::null_mut();
        match unsafe { sys::nhd_write_fixture(p.as_ptr(), &mut error) } {
            0 => Ok(()),
            _ => Err(unsafe { take_error(error) }),
        }
    }
    pub fn write_structures_fixture(path: &Path) -> Result<(), Error> {
        let p = cpath(path)?;
        let mut error: *mut c_char = std::ptr::null_mut();
        match unsafe { sys::nhd_write_structures_fixture(p.as_ptr(), &mut error) } {
            0 => Ok(()),
            _ => Err(unsafe { take_error(error) }),
        }
    }
}

#[cfg(not(has_opennurbs))]
mod imp {
    use super::NOT_BUILT;
    use crate::Error;
    use std::path::Path;
    pub struct Model;
    fn no<T>() -> Result<T, Error> {
        Err(Error::new(NOT_BUILT))
    }
    impl Model {
        pub fn new() -> Result<Self, Error> {
            no()
        }
        pub fn open(_: &Path) -> Result<Self, Error> {
            no()
        }
        pub fn export(&self) -> Result<Vec<u8>, Error> {
            no()
        }
        pub fn object_archive(&self, _: &[u8; 16], _: bool) -> Result<Vec<u8>, Error> {
            no()
        }
        pub fn save(&self, _: &[u8], _: &Path) -> Result<(), Error> {
            no()
        }
    }
    pub fn default_attributes() -> Result<Vec<u8>, Error> {
        no()
    }
    pub fn geometry_info(_: &[u8]) -> Result<Vec<u8>, Error> {
        no()
    }
    pub fn set_user_string(_: &[u8], _: &str, _: Option<&str>) -> Result<Vec<u8>, Error> {
        no()
    }
    pub fn transform(_: &[u8], _: &[f64; 16]) -> Result<Vec<u8>, Error> {
        no()
    }
    pub fn flip(_: &[u8]) -> Result<Vec<u8>, Error> {
        no()
    }
    pub fn nhf(_: &[u8]) -> Result<Vec<u8>, Error> {
        no()
    }
    pub fn signed_volume(_: &[u8]) -> Result<Vec<u8>, Error> {
        no()
    }
    pub fn nurbs_curve(
        _: i32,
        _: bool,
        _: i32,
        _: i32,
        _: &[f64],
        _: &[f64],
    ) -> Result<Vec<u8>, Error> {
        no()
    }
    pub fn nurbs_surface(
        _: bool,
        _: [i32; 2],
        _: [i32; 2],
        _: &[f64],
        _: &[f64],
        _: &[f64],
    ) -> Result<Vec<u8>, Error> {
        no()
    }
    pub fn records(_: &Path) -> Result<Vec<u8>, Error> {
        no()
    }
    pub fn display(_: &[u8]) -> Result<Vec<u8>, Error> {
        no()
    }
    pub fn build_point(_: &[f64; 3]) -> Result<Vec<u8>, Error> {
        no()
    }
    pub fn build_box(_: &[f64; 24]) -> Result<Vec<u8>, Error> {
        no()
    }
    pub fn build_surface_brep(_: &[u8]) -> Result<Vec<u8>, Error> {
        no()
    }
    pub fn build_planar_face(_: &[u8]) -> Result<Vec<u8>, Error> {
        no()
    }
    pub fn build_extrusion(_: &[u8], _: f64) -> Result<Vec<u8>, Error> {
        no()
    }
    pub fn build_mesh_proxy(_: &[f64], _: &[u32]) -> Result<Vec<u8>, Error> {
        no()
    }
    pub fn build_instance(_: &[u8; 16], _: &[f64; 16]) -> Result<Vec<u8>, Error> {
        no()
    }
    pub fn unit_scale(_: u32, _: u32) -> f64 {
        0.0
    }
    pub fn brep_from_description(_: &str) -> Result<Vec<u8>, Error> {
        no()
    }
    pub fn write_fixture(_: &Path) -> Result<(), Error> {
        no()
    }
    pub fn write_structures_fixture(_: &Path) -> Result<(), Error> {
        no()
    }
    pub fn testing_cylinder(_: f64, _: f64, _: [f64; 2], _: bool) -> Result<Vec<u8>, Error> {
        no()
    }
}

pub(crate) use imp::*;

/// True when the openNURBS glue is linked.
pub const fn available() -> bool {
    cfg!(has_opennurbs)
}
