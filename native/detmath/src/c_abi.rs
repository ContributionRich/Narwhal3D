//! The platform C maths library, replaced for C and C++ code.
//!
//! OCCT and openNURBS call `sin`, `cos`, `pow`, ... from the platform C library, and
//! those round differently in the last bit (MEASURED: a circle evaluated at 2 pi gives a
//! different near-zero coordinate under the Windows C runtime than under glibc, so the
//! same document saved differently). [`export_c_maths!`] defines those C symbols in the
//! crate that invokes it, backed by this crate, so every caller in that binary -- the
//! statically linked kernels on Windows, and on Linux the shared kernels too, because an
//! executable's definitions come first in the dynamic symbol lookup -- gets the same bits.
//!
//! Functions this crate does not evaluate itself (`acosh`, `atanh`, `cbrt`, `log2`) come
//! from the pure-Rust `libm` crate, which is deterministic too. Exact IEEE operations
//! (`sqrt`, `fmod`, `floor`, `frexp`, `ldexp`) stay on the platform library.
//! Single-precision forms evaluate in double and round once.

#[doc(hidden)]
pub mod imp {
    pub fn sin(x: f64) -> f64 {
        crate::sin(x)
    }
    pub fn cos(x: f64) -> f64 {
        crate::cos(x)
    }
    pub fn tan(x: f64) -> f64 {
        crate::tan(x)
    }
    pub fn asin(x: f64) -> f64 {
        crate::asin(x)
    }
    pub fn acos(x: f64) -> f64 {
        crate::acos(x)
    }
    pub fn atan(x: f64) -> f64 {
        crate::atan(x)
    }
    pub fn sinh(x: f64) -> f64 {
        crate::sinh(x)
    }
    pub fn cosh(x: f64) -> f64 {
        crate::cosh(x)
    }
    pub fn tanh(x: f64) -> f64 {
        crate::tanh(x)
    }
    pub fn asinh(x: f64) -> f64 {
        crate::asinh(x)
    }
    pub fn exp(x: f64) -> f64 {
        crate::exp(x)
    }
    pub fn log(x: f64) -> f64 {
        crate::ln(x)
    }
    pub fn log10(x: f64) -> f64 {
        crate::log10(x)
    }
    pub fn atan2(a: f64, b: f64) -> f64 {
        crate::atan2(a, b)
    }
    pub fn pow(a: f64, b: f64) -> f64 {
        crate::pow(a, b)
    }
    pub fn hypot(a: f64, b: f64) -> f64 {
        crate::hypot(a, b)
    }
    pub fn sin_cos(x: f64) -> (f64, f64) {
        crate::sin_cos(x)
    }
    pub fn acosh(x: f64) -> f64 {
        libm::acosh(x)
    }
    pub fn atanh(x: f64) -> f64 {
        libm::atanh(x)
    }
    pub fn cbrt(x: f64) -> f64 {
        libm::cbrt(x)
    }
    pub fn log2(x: f64) -> f64 {
        libm::log2(x)
    }
}

/// Define the C maths symbols in the invoking crate. Invoke it once, in the crate that
/// becomes the binary (an executable or a `cdylib`), never in a library that is linked
/// into another binary that invokes it as well.
#[macro_export]
macro_rules! export_c_maths {
    () => {
        #[doc(hidden)]
        pub mod __narwhal_c_maths {
            use $crate::c_abi::imp;
            #[no_mangle]
            pub extern "C" fn sin(x: f64) -> f64 {
                imp::sin(x)
            }
            #[no_mangle]
            pub extern "C" fn sinf(x: f32) -> f32 {
                imp::sin(x as f64) as f32
            }
            #[no_mangle]
            pub extern "C" fn cos(x: f64) -> f64 {
                imp::cos(x)
            }
            #[no_mangle]
            pub extern "C" fn cosf(x: f32) -> f32 {
                imp::cos(x as f64) as f32
            }
            #[no_mangle]
            pub extern "C" fn tan(x: f64) -> f64 {
                imp::tan(x)
            }
            #[no_mangle]
            pub extern "C" fn tanf(x: f32) -> f32 {
                imp::tan(x as f64) as f32
            }
            #[no_mangle]
            pub extern "C" fn asin(x: f64) -> f64 {
                imp::asin(x)
            }
            #[no_mangle]
            pub extern "C" fn asinf(x: f32) -> f32 {
                imp::asin(x as f64) as f32
            }
            #[no_mangle]
            pub extern "C" fn acos(x: f64) -> f64 {
                imp::acos(x)
            }
            #[no_mangle]
            pub extern "C" fn acosf(x: f32) -> f32 {
                imp::acos(x as f64) as f32
            }
            #[no_mangle]
            pub extern "C" fn atan(x: f64) -> f64 {
                imp::atan(x)
            }
            #[no_mangle]
            pub extern "C" fn atanf(x: f32) -> f32 {
                imp::atan(x as f64) as f32
            }
            #[no_mangle]
            pub extern "C" fn sinh(x: f64) -> f64 {
                imp::sinh(x)
            }
            #[no_mangle]
            pub extern "C" fn sinhf(x: f32) -> f32 {
                imp::sinh(x as f64) as f32
            }
            #[no_mangle]
            pub extern "C" fn cosh(x: f64) -> f64 {
                imp::cosh(x)
            }
            #[no_mangle]
            pub extern "C" fn coshf(x: f32) -> f32 {
                imp::cosh(x as f64) as f32
            }
            #[no_mangle]
            pub extern "C" fn tanh(x: f64) -> f64 {
                imp::tanh(x)
            }
            #[no_mangle]
            pub extern "C" fn tanhf(x: f32) -> f32 {
                imp::tanh(x as f64) as f32
            }
            #[no_mangle]
            pub extern "C" fn asinh(x: f64) -> f64 {
                imp::asinh(x)
            }
            #[no_mangle]
            pub extern "C" fn asinhf(x: f32) -> f32 {
                imp::asinh(x as f64) as f32
            }
            #[no_mangle]
            pub extern "C" fn acosh(x: f64) -> f64 {
                imp::acosh(x)
            }
            #[no_mangle]
            pub extern "C" fn acoshf(x: f32) -> f32 {
                imp::acosh(x as f64) as f32
            }
            #[no_mangle]
            pub extern "C" fn atanh(x: f64) -> f64 {
                imp::atanh(x)
            }
            #[no_mangle]
            pub extern "C" fn atanhf(x: f32) -> f32 {
                imp::atanh(x as f64) as f32
            }
            #[no_mangle]
            pub extern "C" fn exp(x: f64) -> f64 {
                imp::exp(x)
            }
            #[no_mangle]
            pub extern "C" fn expf(x: f32) -> f32 {
                imp::exp(x as f64) as f32
            }
            #[no_mangle]
            pub extern "C" fn log(x: f64) -> f64 {
                imp::log(x)
            }
            #[no_mangle]
            pub extern "C" fn logf(x: f32) -> f32 {
                imp::log(x as f64) as f32
            }
            #[no_mangle]
            pub extern "C" fn log10(x: f64) -> f64 {
                imp::log10(x)
            }
            #[no_mangle]
            pub extern "C" fn log10f(x: f32) -> f32 {
                imp::log10(x as f64) as f32
            }
            #[no_mangle]
            pub extern "C" fn log2(x: f64) -> f64 {
                imp::log2(x)
            }
            #[no_mangle]
            pub extern "C" fn log2f(x: f32) -> f32 {
                imp::log2(x as f64) as f32
            }
            #[no_mangle]
            pub extern "C" fn cbrt(x: f64) -> f64 {
                imp::cbrt(x)
            }
            #[no_mangle]
            pub extern "C" fn cbrtf(x: f32) -> f32 {
                imp::cbrt(x as f64) as f32
            }
            #[no_mangle]
            pub extern "C" fn atan2(y: f64, x: f64) -> f64 {
                imp::atan2(y, x)
            }
            #[no_mangle]
            pub extern "C" fn atan2f(y: f32, x: f32) -> f32 {
                imp::atan2(y as f64, x as f64) as f32
            }
            #[no_mangle]
            pub extern "C" fn pow(x: f64, y: f64) -> f64 {
                imp::pow(x, y)
            }
            #[no_mangle]
            pub extern "C" fn powf(x: f32, y: f32) -> f32 {
                imp::pow(x as f64, y as f64) as f32
            }
            #[no_mangle]
            pub extern "C" fn hypot(x: f64, y: f64) -> f64 {
                imp::hypot(x, y)
            }
            /// # Safety
            /// `s` and `c` are valid for writes (the C contract).
            #[no_mangle]
            pub unsafe extern "C" fn sincos(x: f64, s: *mut f64, c: *mut f64) {
                let (a, b) = imp::sin_cos(x);
                *s = a;
                *c = b;
            }
            /// # Safety
            /// `s` and `c` are valid for writes (the C contract).
            #[no_mangle]
            pub unsafe extern "C" fn sincosf(x: f32, s: *mut f32, c: *mut f32) {
                let (a, b) = imp::sin_cos(x as f64);
                *s = a as f32;
                *c = b as f32;
            }
        }
    };
}

#[cfg(test)]
mod tests {
    // The exported symbols themselves are tested by the binaries that export them
    // (geometry_core's tests); here, that the C forms agree with the Rust ones.
    crate::export_c_maths!();

    #[test]
    fn c_forms_agree_with_the_rust_forms() {
        use crate::DetMath;
        for &x in &[
            0.1,
            1.0,
            std::f64::consts::PI,
            2.0 * std::f64::consts::PI,
            1e6,
        ] {
            assert_eq!(__narwhal_c_maths::sin(x).to_bits(), x.dsin().to_bits());
            assert_eq!(__narwhal_c_maths::cos(x).to_bits(), x.dcos().to_bits());
            let (mut s, mut c) = (0.0, 0.0);
            unsafe { __narwhal_c_maths::sincos(x, &mut s, &mut c) };
            assert_eq!(
                (s.to_bits(), c.to_bits()),
                (x.dsin().to_bits(), x.dcos().to_bits())
            );
            assert_eq!(
                __narwhal_c_maths::pow(x, 0.3).to_bits(),
                x.dpowf(0.3).to_bits()
            );
            assert_eq!(__narwhal_c_maths::log(x).to_bits(), x.dln().to_bits());
        }
    }
}
