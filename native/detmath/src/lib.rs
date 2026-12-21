//! Platform-independent transcendental math.
//!
//! `f64::sin`, `cos`, `powf`, `hypot`, `atan2`, ... call the platform C math
//! library, and those libraries round differently in the last bit. Results that
//! are saved, exported or compared bit-exactly against goldens must be identical
//! on every platform, so every transcendental call in this crate goes through
//! [`DetMath`]. The same Rust code runs everywhere, so the bits are the same
//! everywhere.
//!
//! The functions evaluate in double-double (~106-bit) arithmetic built only from
//! correctly rounded IEEE operations (+, -, *, /, sqrt) and round once, so they
//! return the correctly rounded value except for inputs whose true result lies
//! within about 2^-100 of a rounding boundary. That keeps them in agreement with
//! the best platform libraries while making the bits the same everywhere. The
//! pure-Rust `libm` crate (a port of musl, MIT) supplies `fma` and the exact
//! special cases of `pow`/`atan2`, plus trigonometry beyond 2^25 radians.
//!
//! `sqrt`, `abs`, `floor`, arithmetic and friends are exact IEEE operations and
//! stay on the standard methods. `mul_add` is correctly rounded by definition,
//! but without a hardware FMA the standard library falls back to the C library's
//! `fma`, so it is routed here as well.
//!
//! Each crate that depends on this one runs [`lint::assert_crate_clean`] from
//! its `tests/detmath_lint.rs`, which fails on any direct `.sin(` / `.powf(` /
//! ... call in that crate's sources.

pub mod c_abi;
pub mod lint;

/// Deterministic replacements for the platform-dependent `f64` methods.
pub trait DetMath: Sized + Copy {
    fn dsin(self) -> Self;
    fn dcos(self) -> Self;
    fn dsin_cos(self) -> (Self, Self);
    fn dtan(self) -> Self;
    fn dasin(self) -> Self;
    fn dacos(self) -> Self;
    fn datan(self) -> Self;
    fn datan2(self, x: Self) -> Self;
    fn dsinh(self) -> Self;
    fn dcosh(self) -> Self;
    fn dtanh(self) -> Self;
    fn dasinh(self) -> Self;
    fn dexp(self) -> Self;
    fn dexp2(self) -> Self;
    fn dln(self) -> Self;
    fn dln_1p(self) -> Self;
    fn dlog10(self) -> Self;
    fn dpowf(self, n: Self) -> Self;
    fn dpowi(self, n: i32) -> Self;
    fn dhypot(self, other: Self) -> Self;
    fn dmul_add(self, a: Self, b: Self) -> Self;
}

impl DetMath for f64 {
    #[inline]
    fn dsin(self) -> f64 {
        sin(self)
    }
    #[inline]
    fn dcos(self) -> f64 {
        cos(self)
    }
    #[inline]
    fn dsin_cos(self) -> (f64, f64) {
        sin_cos(self)
    }
    #[inline]
    fn dtan(self) -> f64 {
        tan(self)
    }
    #[inline]
    fn dasin(self) -> f64 {
        asin(self)
    }
    #[inline]
    fn dacos(self) -> f64 {
        acos(self)
    }
    #[inline]
    fn datan(self) -> f64 {
        atan(self)
    }
    #[inline]
    fn datan2(self, x: f64) -> f64 {
        atan2(self, x)
    }
    #[inline]
    fn dsinh(self) -> f64 {
        sinh(self)
    }
    #[inline]
    fn dcosh(self) -> f64 {
        cosh(self)
    }
    #[inline]
    fn dtanh(self) -> f64 {
        tanh(self)
    }
    #[inline]
    fn dasinh(self) -> f64 {
        asinh(self)
    }
    #[inline]
    fn dexp(self) -> f64 {
        exp(self)
    }
    #[inline]
    fn dexp2(self) -> f64 {
        exp2(self)
    }
    #[inline]
    fn dln(self) -> f64 {
        ln(self)
    }
    #[inline]
    fn dln_1p(self) -> f64 {
        ln_1p(self)
    }
    #[inline]
    fn dlog10(self) -> f64 {
        log10(self)
    }
    #[inline]
    fn dpowf(self, n: f64) -> f64 {
        pow(self, n)
    }
    /// Binary exponentiation in exactly the order of the runtime `__powidf2`
    /// helper, so constant and variable exponents give the same bits on every
    /// target (the `powi` intrinsic is documented as unspecified precision).
    #[inline]
    fn dpowi(self, n: i32) -> f64 {
        let recip = n < 0;
        let mut base = self;
        let mut e = n;
        let mut r = 1.0;
        loop {
            if e & 1 != 0 {
                r *= base;
            }
            e /= 2;
            if e == 0 {
                break;
            }
            base *= base;
        }
        if recip {
            1.0 / r
        } else {
            r
        }
    }
    #[inline]
    fn dhypot(self, other: f64) -> f64 {
        hypot(self, other)
    }
    #[inline]
    fn dmul_add(self, a: f64, b: f64) -> f64 {
        libm::fma(self, a, b)
    }
}

// ---------------------------------------------------------------------------
// Double-double kernel. Every function evaluates in ~106-bit arithmetic built
// from exact IEEE operations only (+, -, *, /, sqrt), then rounds once. The
// result is the correctly rounded value except when the true value lies within
// about 2^-100 relative of a rounding boundary, and it is bit-identical on every
// target because only correctly rounded primitive operations are used.
// Constants were generated with 80-digit decimal arithmetic.
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug)]
struct Dd {
    hi: f64,
    lo: f64,
}

#[inline]
fn two_sum(a: f64, b: f64) -> Dd {
    let s = a + b;
    let bb = s - a;
    Dd {
        hi: s,
        lo: (a - (s - bb)) + (b - bb),
    }
}

#[inline]
fn fast_two_sum(a: f64, b: f64) -> Dd {
    let s = a + b;
    Dd {
        hi: s,
        lo: b - (s - a),
    }
}

#[inline]
fn split(a: f64) -> (f64, f64) {
    // Veltkamp split into two 26-bit halves (|a| below 2^995).
    let t = 134_217_729.0 * a;
    let hi = t - (t - a);
    (hi, a - hi)
}

/// Exact product by Dekker's algorithm (no fused multiply-add, whose software
/// fallback differs between C libraries).
#[inline]
fn two_prod(a: f64, b: f64) -> Dd {
    const BIG: f64 = 6.0e299;
    if a.abs() > BIG || b.abs() > BIG {
        // The split constant would overflow: take the error term of a scaled
        // copy (exact) and scale it back.
        let p = a * b;
        if !p.is_finite() || a.abs() > BIG && b.abs() > BIG {
            return Dd { hi: p, lo: 0.0 };
        }
        let (a, b) = if a.abs() > BIG {
            (a * 3.725_290_298_461_914e-9, b)
        } else {
            (a, b * 3.725_290_298_461_914e-9)
        };
        return Dd {
            hi: p,
            lo: two_prod_unscaled(a, b).lo * 268_435_456.0,
        };
    }
    two_prod_unscaled(a, b)
}

#[inline]
fn two_prod_unscaled(a: f64, b: f64) -> Dd {
    let p = a * b;
    let (ah, al) = split(a);
    let (bh, bl) = split(b);
    Dd {
        hi: p,
        lo: ((ah * bh - p) + ah * bl + al * bh) + al * bl,
    }
}

impl Dd {
    #[inline]
    const fn from(x: f64) -> Dd {
        Dd { hi: x, lo: 0.0 }
    }
    #[inline]
    fn round(self) -> f64 {
        self.hi + self.lo
    }
    #[inline]
    fn neg(self) -> Dd {
        Dd {
            hi: -self.hi,
            lo: -self.lo,
        }
    }
    #[inline]
    fn add(self, b: Dd) -> Dd {
        let s = two_sum(self.hi, b.hi);
        let t = two_sum(self.lo, b.lo);
        let u = fast_two_sum(s.hi, s.lo + t.hi);
        fast_two_sum(u.hi, u.lo + t.lo)
    }
    #[inline]
    fn sub(self, b: Dd) -> Dd {
        self.add(b.neg())
    }
    #[inline]
    fn add_f(self, b: f64) -> Dd {
        let s = two_sum(self.hi, b);
        fast_two_sum(s.hi, s.lo + self.lo)
    }
    #[inline]
    fn mul(self, b: Dd) -> Dd {
        let p = two_prod(self.hi, b.hi);
        fast_two_sum(p.hi, p.lo + (self.hi * b.lo + self.lo * b.hi))
    }
    #[inline]
    fn mul_f(self, b: f64) -> Dd {
        let p = two_prod(self.hi, b);
        fast_two_sum(p.hi, p.lo + self.lo * b)
    }
    /// Multiply by a power of two (exact while the result stays normal).
    #[inline]
    fn scale(self, s: f64) -> Dd {
        Dd {
            hi: self.hi * s,
            lo: self.lo * s,
        }
    }
    fn div(self, b: Dd) -> Dd {
        let q1 = self.hi / b.hi;
        let r = self.sub(b.mul_f(q1));
        let q2 = r.hi / b.hi;
        let r = r.sub(b.mul_f(q2));
        let q3 = r.hi / b.hi;
        fast_two_sum(q1, q2).add_f(q3)
    }
    fn sqrt(self) -> Dd {
        if self.hi <= 0.0 {
            return Dd::from(self.hi.sqrt());
        }
        let x = self.hi.sqrt();
        let p = two_prod(x, x);
        let corr = (((self.hi - p.hi) - p.lo) + self.lo) / (2.0 * x);
        fast_two_sum(x, corr)
    }
}

/// 2^k for k in the normal exponent range.
#[inline]
fn pow2(k: i32) -> f64 {
    f64::from_bits(((k + 1023) as u64) << 52)
}

/// Multiply a DD value by 2^k for any k a double exponent can hold (exact
/// while the result stays normal).
#[inline]
fn scale_exp(d: Dd, k: i32) -> Dd {
    let h = k / 2;
    d.scale(pow2(h)).scale(pow2(k - h))
}

/// `v * 2^k` with a single rounding, for |v| in [2^-60, 2^60].
fn ldexp(v: f64, k: i32) -> f64 {
    if k > 1150 {
        v * f64::INFINITY
    } else if k > 1023 {
        v * pow2(1023) * pow2(k - 1023)
    } else if k < -1150 {
        v * 0.0
    } else if k < -1022 {
        v * pow2(k + 200) * pow2(-200)
    } else {
        v * pow2(k)
    }
}

/// Horner evaluation of sum c[i] * x^i with DD coefficients.
#[inline]
fn horner(c: &[Dd], x: Dd) -> Dd {
    let mut s = c[c.len() - 1];
    for k in (0..c.len() - 1).rev() {
        s = s.mul(x).add(c[k]);
    }
    s
}

const PI_2_3: [f64; 3] = [
    f64::from_bits(0x3FF921FB54442D18),
    f64::from_bits(0x3C91A62633145C07),
    f64::from_bits(0xB91F1976B7ED8FBC),
];
const PI_2: Dd = Dd {
    hi: f64::from_bits(0x3FF921FB54442D18),
    lo: f64::from_bits(0x3C91A62633145C07),
};
const PI: Dd = Dd {
    hi: f64::from_bits(0x400921FB54442D18),
    lo: f64::from_bits(0x3CA1A62633145C07),
};
const LN2_3: [f64; 3] = [
    f64::from_bits(0x3FE62E42FEFA39EF),
    f64::from_bits(0x3C7ABC9E3B39803F),
    f64::from_bits(0x3907B57A079A1934),
];
const LN2: Dd = Dd {
    hi: f64::from_bits(0x3FE62E42FEFA39EF),
    lo: f64::from_bits(0x3C7ABC9E3B39803F),
};
const INV_LN10: Dd = Dd {
    hi: f64::from_bits(0x3FDBCB7B1526E50E),
    lo: f64::from_bits(0x3C695355BAAAFAD3),
};
const INV_FACT: [Dd; 31] = [
    Dd {
        hi: f64::from_bits(0x3FF0000000000000),
        lo: f64::from_bits(0x0000000000000000),
    },
    Dd {
        hi: f64::from_bits(0x3FF0000000000000),
        lo: f64::from_bits(0x0000000000000000),
    },
    Dd {
        hi: f64::from_bits(0x3FE0000000000000),
        lo: f64::from_bits(0x0000000000000000),
    },
    Dd {
        hi: f64::from_bits(0x3FC5555555555555),
        lo: f64::from_bits(0x3C65555555555555),
    },
    Dd {
        hi: f64::from_bits(0x3FA5555555555555),
        lo: f64::from_bits(0x3C45555555555555),
    },
    Dd {
        hi: f64::from_bits(0x3F81111111111111),
        lo: f64::from_bits(0x3C01111111111111),
    },
    Dd {
        hi: f64::from_bits(0x3F56C16C16C16C17),
        lo: f64::from_bits(0xBBEF49F49F49F49F),
    },
    Dd {
        hi: f64::from_bits(0x3F2A01A01A01A01A),
        lo: f64::from_bits(0x3B6A01A01A01A01A),
    },
    Dd {
        hi: f64::from_bits(0x3EFA01A01A01A01A),
        lo: f64::from_bits(0x3B3A01A01A01A01A),
    },
    Dd {
        hi: f64::from_bits(0x3EC71DE3A556C734),
        lo: f64::from_bits(0xBB6C154F8DDC6C00),
    },
    Dd {
        hi: f64::from_bits(0x3E927E4FB7789F5C),
        lo: f64::from_bits(0x3B3CBBC05B4FA99A),
    },
    Dd {
        hi: f64::from_bits(0x3E5AE64567F544E4),
        lo: f64::from_bits(0xBAFC062E06D1F209),
    },
    Dd {
        hi: f64::from_bits(0x3E21EED8EFF8D898),
        lo: f64::from_bits(0xBAC2AEC959E14C06),
    },
    Dd {
        hi: f64::from_bits(0x3DE6124613A86D09),
        lo: f64::from_bits(0x3A8F28E0CC748EBE),
    },
    Dd {
        hi: f64::from_bits(0x3DA93974A8C07C9D),
        lo: f64::from_bits(0x3A305D6F8A2EFD1F),
    },
    Dd {
        hi: f64::from_bits(0x3D6AE7F3E733B81F),
        lo: f64::from_bits(0x39E1D8656B0EE8CB),
    },
    Dd {
        hi: f64::from_bits(0x3D2AE7F3E733B81F),
        lo: f64::from_bits(0x39A1D8656B0EE8CB),
    },
    Dd {
        hi: f64::from_bits(0x3CE952C77030AD4A),
        lo: f64::from_bits(0x398AC981465DDC6C),
    },
    Dd {
        hi: f64::from_bits(0x3CA6827863B97D97),
        lo: f64::from_bits(0x394EEC01221A8B0B),
    },
    Dd {
        hi: f64::from_bits(0x3C62F49B46814157),
        lo: f64::from_bits(0x38F2650F61DBDCB4),
    },
    Dd {
        hi: f64::from_bits(0x3C1E542BA4020225),
        lo: f64::from_bits(0x387EA72B4AFE3C2F),
    },
    Dd {
        hi: f64::from_bits(0x3BD71B8EF6DCF572),
        lo: f64::from_bits(0xB87D043AE40C4647),
    },
    Dd {
        hi: f64::from_bits(0x3B90CE396DB7F853),
        lo: f64::from_bits(0xB83AEBCDBD20331C),
    },
    Dd {
        hi: f64::from_bits(0x3B4761B41316381A),
        lo: f64::from_bits(0xB7D3423C7D91404F),
    },
    Dd {
        hi: f64::from_bits(0x3AFF2CF01972F578),
        lo: f64::from_bits(0xB789ADA5FCC1AB14),
    },
    Dd {
        hi: f64::from_bits(0x3AB3F3CCDD165FA9),
        lo: f64::from_bits(0xB7458DDADF344487),
    },
    Dd {
        hi: f64::from_bits(0x3A688E85FC6A4E5A),
        lo: f64::from_bits(0xB7071C37EBD16540),
    },
    Dd {
        hi: f64::from_bits(0x3A1D1AB1C2DCCEA3),
        lo: f64::from_bits(0x36A054D0C78AEA14),
    },
    Dd {
        hi: f64::from_bits(0x39D0A18A2635085D),
        lo: f64::from_bits(0x366B9E2E28E1AA54),
    },
    Dd {
        hi: f64::from_bits(0x398259F98B4358AD),
        lo: f64::from_bits(0x362EAF8C39DD9BC5),
    },
    Dd {
        hi: f64::from_bits(0x3933932C5047D60E),
        lo: f64::from_bits(0x35D832B7B530A627),
    },
];
const INV_ODD: [Dd; 26] = [
    Dd {
        hi: f64::from_bits(0x3FF0000000000000),
        lo: f64::from_bits(0x0000000000000000),
    },
    Dd {
        hi: f64::from_bits(0x3FD5555555555555),
        lo: f64::from_bits(0x3C75555555555555),
    },
    Dd {
        hi: f64::from_bits(0x3FC999999999999A),
        lo: f64::from_bits(0xBC6999999999999A),
    },
    Dd {
        hi: f64::from_bits(0x3FC2492492492492),
        lo: f64::from_bits(0x3C62492492492492),
    },
    Dd {
        hi: f64::from_bits(0x3FBC71C71C71C71C),
        lo: f64::from_bits(0x3C5C71C71C71C71C),
    },
    Dd {
        hi: f64::from_bits(0x3FB745D1745D1746),
        lo: f64::from_bits(0xBC4745D1745D1746),
    },
    Dd {
        hi: f64::from_bits(0x3FB3B13B13B13B14),
        lo: f64::from_bits(0xBC53B13B13B13B14),
    },
    Dd {
        hi: f64::from_bits(0x3FB1111111111111),
        lo: f64::from_bits(0x3C31111111111111),
    },
    Dd {
        hi: f64::from_bits(0x3FAE1E1E1E1E1E1E),
        lo: f64::from_bits(0x3C2E1E1E1E1E1E1E),
    },
    Dd {
        hi: f64::from_bits(0x3FAAF286BCA1AF28),
        lo: f64::from_bits(0x3C4AF286BCA1AF28),
    },
    Dd {
        hi: f64::from_bits(0x3FA8618618618618),
        lo: f64::from_bits(0x3C48618618618618),
    },
    Dd {
        hi: f64::from_bits(0x3FA642C8590B2164),
        lo: f64::from_bits(0x3C3642C8590B2164),
    },
    Dd {
        hi: f64::from_bits(0x3FA47AE147AE147B),
        lo: f64::from_bits(0xBC2EB851EB851EB8),
    },
    Dd {
        hi: f64::from_bits(0x3FA2F684BDA12F68),
        lo: f64::from_bits(0x3C42F684BDA12F68),
    },
    Dd {
        hi: f64::from_bits(0x3FA1A7B9611A7B96),
        lo: f64::from_bits(0x3C21A7B9611A7B96),
    },
    Dd {
        hi: f64::from_bits(0x3FA0842108421084),
        lo: f64::from_bits(0x3C30842108421084),
    },
    Dd {
        hi: f64::from_bits(0x3F9F07C1F07C1F08),
        lo: f64::from_bits(0xBC2F07C1F07C1F08),
    },
    Dd {
        hi: f64::from_bits(0x3F9D41D41D41D41D),
        lo: f64::from_bits(0x3C30750750750750),
    },
    Dd {
        hi: f64::from_bits(0x3F9BACF914C1BAD0),
        lo: f64::from_bits(0xBC3BACF914C1BAD0),
    },
    Dd {
        hi: f64::from_bits(0x3F9A41A41A41A41A),
        lo: f64::from_bits(0x3C30690690690690),
    },
    Dd {
        hi: f64::from_bits(0x3F98F9C18F9C18FA),
        lo: f64::from_bits(0xBC2F3831F3831F38),
    },
    Dd {
        hi: f64::from_bits(0x3F97D05F417D05F4),
        lo: f64::from_bits(0x3C17D05F417D05F4),
    },
    Dd {
        hi: f64::from_bits(0x3F96C16C16C16C17),
        lo: f64::from_bits(0xBC2F49F49F49F49F),
    },
    Dd {
        hi: f64::from_bits(0x3F95C9882B931057),
        lo: f64::from_bits(0x3C2310572620AE4C),
    },
    Dd {
        hi: f64::from_bits(0x3F94E5E0A72F0539),
        lo: f64::from_bits(0x3C3E0A72F0539783),
    },
    Dd {
        hi: f64::from_bits(0x3F94141414141414),
        lo: f64::from_bits(0x3C14141414141414),
    },
];

// ----- sin / cos -----------------------------------------------------------

/// Below this, Cody-Waite reduction with a three-part pi/2 is accurate to
/// ~2^-137; above it the Payne-Hanek reduction against 2/pi is used.
const TRIG_LIMIT: f64 = 33_554_432.0;

/// Bits of 2/pi after the binary point, most significant first (1344 bits).
const TWO_OVER_PI: [u64; 21] = [
    0xA2F9836E4E441529,
    0xFC2757D1F534DDC0,
    0xDB6295993C439041,
    0xFE5163ABDEBBC561,
    0xB7246E3A424DD2E0,
    0x06492EEA09D1921C,
    0xFE1DEB1CB129A73E,
    0xE88235F52EBB4484,
    0xE99C7026B45F7E41,
    0x3991D639835339F4,
    0x9C845F8BBDF9283B,
    0x1FF897FFDE05980F,
    0xEF2F118B5A0A6D1F,
    0x6D367ECF27CB09B7,
    0x4F463F669E5FEA2D,
    0x7527BAC7EBE5F17B,
    0x3D0739F78A5292EA,
    0x6BFB5FB11F8D5D08,
    0x56033046FC7B6BAB,
    0xF0CFBC209AF4361D,
    0xA9E391615EE61B08,
];

/// Bit i (1-based, after the binary point) of 2/pi; zero outside the table's
/// leading side, which only arguments above 2^1000 could reach beyond.
fn two_over_pi_bit(i: i64) -> u64 {
    if !(1..=64 * 21).contains(&i) {
        return 0;
    }
    let i = (i - 1) as usize;
    (TWO_OVER_PI[i / 64] >> (63 - i % 64)) & 1
}

/// Payne-Hanek: |x| = k pi/2 + r for any finite |x| >= 2^25, exactly in
/// integer arithmetic to ~2^-200, returning (k mod 4, r) with |r| <= pi/4.
fn reduce_large(x: f64) -> (u32, Dd) {
    let bits = x.abs().to_bits();
    let m = (bits & 0x000f_ffff_ffff_ffff) | (1 << 52);
    let e = ((bits >> 52) & 0x7ff) as i64 - 1075; // |x| = m 2^e
                                                  // x 2/pi = m sum_i b_i 2^(e - i); terms with i <= e - 2 are multiples of
                                                  // 4 and drop out. Window w = 256 bits starting at i0 = e - 1, so the
                                                  // product's low 256 bits are (x 2/pi mod 4) scaled by 2^254.
    let i0 = e - 1;
    let mut w = [0u64; 4]; // little-endian limbs
    for j in 0..256i64 {
        let b = two_over_pi_bit(i0 + j);
        let pos = 255 - j as usize;
        w[pos / 64] |= b << (pos % 64);
    }
    let mut p = [0u64; 4];
    let mut carry = 0u128;
    for (k, limb) in w.iter().enumerate() {
        let v = (*limb as u128) * (m as u128) + carry;
        p[k] = v as u64;
        carry = v >> 64;
    }
    let mut q = (p[3] >> 62) as u32;
    p[3] &= (1 << 62) - 1;
    let mut neg = false;
    if p[3] >> 61 == 1 {
        // fraction >= 1/2: use fraction - 1 (two's complement over 254 bits)
        q = q.wrapping_add(1);
        neg = true;
        let mut borrow = 0u64;
        let full = [0u64, 0, 0, 1 << 62];
        for k in 0..4 {
            let (d1, b1) = full[k].overflowing_sub(p[k]);
            let (d2, b2) = d1.overflowing_sub(borrow);
            p[k] = d2;
            borrow = u64::from(b1 || b2);
        }
    }
    // p / 2^254 is |fraction| < 1/2; take its top 106 bits as a DD.
    let top = (0..4).rev().find(|&k| p[k] != 0);
    let frac = match top {
        None => Dd::from(0.0),
        Some(k) => {
            let h = k as i64 * 64 + 63 - p[k].leading_zeros() as i64;
            let field = |lo_bit: i64, n: i64| -> f64 {
                let mut v = 0u64;
                for b in (lo_bit..lo_bit + n).rev() {
                    let bit = if b < 0 {
                        0
                    } else {
                        (p[(b / 64) as usize] >> (b % 64)) & 1
                    };
                    v = (v << 1) | bit;
                }
                v as f64
            };
            let hi = field(h - 52, 53) * pow2((h - 52 - 254) as i32);
            let lo = field(h - 105, 53) * pow2((h - 105 - 254) as i32);
            fast_two_sum(hi, lo)
        }
    };
    let r = frac.mul(PI_2);
    let r = if neg { r.neg() } else { r };
    if x < 0.0 {
        (q.wrapping_neg() & 3, r.neg())
    } else {
        (q & 3, r)
    }
}

fn sin_kernel(r: Dd) -> Dd {
    // r - r^3/3! + ... + r^29/29!
    let r2 = r.mul(r);
    let mut s = INV_FACT[29];
    let mut n = 27;
    loop {
        let c = if (n / 2) % 2 == 1 {
            INV_FACT[n].neg()
        } else {
            INV_FACT[n]
        };
        s = s.mul(r2).add(c);
        if n == 1 {
            break;
        }
        n -= 2;
    }
    s.mul(r)
}

fn cos_kernel(r: Dd) -> Dd {
    let r2 = r.mul(r);
    let mut s = INV_FACT[30].neg();
    let mut n = 28;
    loop {
        let c = if (n / 2) % 2 == 1 {
            INV_FACT[n].neg()
        } else {
            INV_FACT[n]
        };
        s = s.mul(r2).add(c);
        if n == 0 {
            break;
        }
        n -= 2;
    }
    s
}

/// x = k*pi/2 + r with |r| <= ~pi/4; returns (k mod 4, r).
fn reduce_pio2(x: f64) -> (u32, Dd) {
    if x.abs() <= core::f64::consts::FRAC_PI_4 {
        return (0, Dd::from(x));
    }
    if x.abs() >= TRIG_LIMIT {
        return reduce_large(x);
    }
    let k = (x * core::f64::consts::FRAC_2_PI).round();
    let r = Dd::from(x)
        .sub(two_prod(k, PI_2_3[0]))
        .sub(two_prod(k, PI_2_3[1]))
        .add_f(-k * PI_2_3[2]);
    (((k as i64) & 3) as u32, r)
}

fn sin_cos_dd(x: f64) -> (f64, f64) {
    let (q, r) = reduce_fast(x).unwrap_or_else(|| reduce_pio2(x));
    let (s, c) = sin_cos_round_both(r);
    match q {
        0 => (s, c),
        1 => (c, -s),
        2 => (-s, -c),
        _ => (-c, s),
    }
}

/// sin(x) (`cos == false`) or cos(x) alone.
fn sin_or_cos(x: f64, cos: bool) -> f64 {
    let (q, r) = reduce_fast(x).unwrap_or_else(|| reduce_pio2(x));
    let q = if cos { q + 1 } else { q };
    let v = sin_cos_round(r, q & 1 == 1);
    if q & 2 == 0 {
        v
    } else {
        -v
    }
}

pub(crate) fn sin(x: f64) -> f64 {
    if x == 0.0 || !x.is_finite() {
        return if x == 0.0 { x } else { f64::NAN };
    }
    sin_or_cos(x, false)
}

pub(crate) fn cos(x: f64) -> f64 {
    if !x.is_finite() {
        return f64::NAN;
    }
    sin_or_cos(x, true)
}

pub(crate) fn sin_cos(x: f64) -> (f64, f64) {
    if x == 0.0 || !x.is_finite() {
        return if x == 0.0 {
            (x, 1.0)
        } else {
            (f64::NAN, f64::NAN)
        };
    }
    sin_cos_dd(x)
}

pub(crate) fn tan(x: f64) -> f64 {
    if x == 0.0 || !x.is_finite() {
        return if x == 0.0 { x } else { f64::NAN };
    }
    if let Some(v) = tan_try(x) {
        return v;
    }
    let (q, r) = reduce_pio2(x);
    let (s, c) = (sin_kernel(r), cos_kernel(r));
    if q & 1 == 0 {
        s.div(c).round()
    } else {
        c.div(s).neg().round()
    }
}

// ----- fast paths (Ziv) ----------------------------------------------------
//
// Each fast path evaluates in double precision with a few error-free steps,
// carries a bound on its error, and returns only when every value inside that
// bound rounds to the same double; otherwise (about 1 call in 100) the
// double-double route above decides. Both are correctly rounded, so the fast
// path changes speed only, never a result.

/// (hi, lo) bit patterns, from 60-digit decimal evaluation.
const SIN_T: [[u64; 2]; 53] = [
    [0x0000000000000000, 0x0000000000000000],
    [0x3F8FFFAAAAEEEED5, 0xBC02AB639A9F0776],
    [0x3F9FFEAAAEEEE86F, 0xBC3CD406FB224AE2],
    [0x3FA7FDC01032FBA9, 0xBC4599BDF46E997A],
    [0x3FAFFAAAEEED4EDB, 0xBC42D16D32684B69],
    [0x3FB3FACB12D1755B, 0xBC5921915299468B],
    [0x3FB7F701032550E4, 0x3C3AFC2D1800501A],
    [0x3FBBF1B78568391D, 0x3C5E91841DEA4CC8],
    [0x3FBFEAAEEE86EE36, 0xBC4AFCB2BCC6F03B],
    [0x3FC1F0D3D7AFCEAF, 0xBC66EF95099769A5],
    [0x3FC3EB312C5D66CB, 0x3C647D666B66CB91],
    [0x3FC5E44FCFA126F3, 0xBC66F443063F89B6],
    [0x3FC7DC102FBAF2B5, 0x3C45AB50E23C97C3],
    [0x3FC9D252D0CEC312, 0x3C59C43D80B1137D],
    [0x3FCBC6F84EDC6199, 0x3C69C1A56A7B0CAB],
    [0x3FCDB9E15FB5A5D0, 0xBC632E20D6CC6FC2],
    [0x3FCFAAEED4F31577, 0xBC615D88508E32B8],
    [0x3FD0CD00CEF36436, 0xBC79FB0A0C93E2B4],
    [0x3FD1C37D64C6B876, 0x3C746076FE0DCFF4],
    [0x3FD2B8DDC43EB49F, 0x3C61553899F2D807],
    [0x3FD3AD129769D3D8, 0x3C003D550487839A],
    [0x3FD4A00C9B0F3D20, 0x3C7823BA6BB08EAD],
    [0x3FD591BC9FA2F597, 0x3C67C74BAC3FE0CB],
    [0x3FD682138A38D7F7, 0xBC7D889202444AAD],
    [0x3FD7710255764214, 0xBC66EAD7314BB6CE],
    [0x3FD85E7A12826949, 0x3C78A40E9B5FACE0],
    [0x3FD94A6BE9F546C5, 0xBC769CE13E683F58],
    [0x3FDA34C91CC50CCA, 0xBC5A310E3B50CECD],
    [0x3FDB1D8305321617, 0xBC7AE242CB99F519],
    [0x3FDC048B17B140A3, 0x3C619FE6757E9FA7],
    [0x3FDCE9D2E3D4A51F, 0xBC62FC8A12DAE298],
    [0x3FDDCD4C15329C9A, 0x3C70D4C6E171FD9A],
    [0x3FDEAEE8744B05F0, 0xBC5789B43C9B027D],
    [0x3FDF8E99E76ABC97, 0x3C59D950AF2D00A3],
    [0x3FE0362939C69955, 0xBC82D8CD78397B01],
    [0x3FE0A4021E9E1001, 0xBC86F643A13914F6],
    [0x3FE110D0C4B69C3B, 0x3C8D918998809981],
    [0x3FE17C8E5F2EEDB0, 0x3C635E57102E2488],
    [0x3FE1E7343236574C, 0x3C722A3FA4F41D5A],
    [0x3FE250BB93788BBB, 0x3C7EA3D02457BCCE],
    [0x3FE2B91DEA88421E, 0xBC8FA371DB216AB0],
    [0x3FE32054B148BC4F, 0x3C8F6B42095A135B],
    [0x3FE386597456282B, 0xBC710FADA93B07A8],
    [0x3FE3EB25D36CD53A, 0xBC5BE570E1570FC0],
    [0x3FE44EB381CF386B, 0xBC83ED6C1E6A5505],
    [0x3FE4B0FC46AAB761, 0x3C20DA05738CC59C],
    [0x3FE511F9FD7B351C, 0xBC85C0E861C48831],
    [0x3FE571A6966D59B3, 0x3C5C843B4D0FB197],
    [0x3FE5CFFC16BF8F0D, 0x3C896CB370EB578A],
    [0x3FE62CF49921AC79, 0xBC8EDD9855B6241A],
    [0x3FE6888A4E134B2F, 0xBC86B7D37644D5E6],
    [0x3FE6E2B77C40BDE1, 0xBC70E729857FAD53],
    [0x3FE73B7680DEA578, 0xBC72248306DC12A2],
];
/// (hi, lo) bit patterns, from 60-digit decimal evaluation.
const COS_T: [[u64; 2]; 53] = [
    [0x3FF0000000000000, 0x0000000000000000],
    [0x3FEFFF000155549F, 0x3C828A28A03A5EF3],
    [0x3FEFFC00155527D3, 0xBC83B54492D89B5B],
    [0x3FEFF7006BFDF99F, 0xBC78B3B560648D5F],
    [0x3FEFF0015549F4D3, 0x3C8328387B99426F],
    [0x3FEFE7034129EF6F, 0xBC6CBF4337C96F97],
    [0x3FEFDC06BF7E6B9B, 0x3C831902B535F8DB],
    [0x3FEFCF0C800E99B1, 0x3C6EA3D786D186AC],
    [0x3FEFC015527D5BD3, 0x3C8B68F35094EFB8],
    [0x3FEFAF22263C4BD3, 0xBC552ACE133A2769],
    [0x3FEF9C340A7CC428, 0x3C8C5B6B063B7462],
    [0x3FEF874C2E1EECF6, 0xBC8C6514E1332B16],
    [0x3FEF706BDF9ECE1C, 0xBC8698C80C36DCB4],
    [0x3FEF57948CFF6797, 0x3C6E3A0D3E03B1D4],
    [0x3FEF3CC7C3B3D16E, 0xBC621A3AD28A3494],
    [0x3FEF20073086649F, 0x3C7B940416C1984B],
    [0x3FEF01549F7DEEA1, 0x3C8D3C1E99E5CAFD],
    [0x3FEEE0B1FBC0F11C, 0xBC4BFD2380BBC3B1],
    [0x3FEEBE214F76EFA8, 0xBC802F9F12BA543E],
    [0x3FEE99A4C3A7CD83, 0xBC82264B1BC53CE8],
    [0x3FEE733EA0193D40, 0xBC86428B3546CE13],
    [0x3FEE4AF14B2A449C, 0xBC868CA02E8A6833],
    [0x3FEE20BF49ACD6C1, 0xBC5660AEC7EF636B],
    [0x3FEDF4AB3EBD875E, 0xBC8E2D8A7E6736C4],
    [0x3FEDC6B7EB995912, 0x3C54B364776DCD35],
    [0x3FED96E82F71A9DC, 0x3C8FF61BD5D2039D],
    [0x3FED653F073E4040, 0xBC876236434BEC37],
    [0x3FED31BF8D8D7C06, 0x3C7E60DD3089CBDD],
    [0x3FECFC6CFA52AD9F, 0x3C88B5B5508F2A0D],
    [0x3FECC54AA2B2972E, 0x3C64EE162BA83A98],
    [0x3FEC8C5BF8CE1A84, 0x3C7AB3D1A1590123],
    [0x3FEC51A48B8B175E, 0xBC61BBB43B9AA880],
    [0x3FEC1528065B7D50, 0xBC8892111312E828],
    [0x3FEBD6EA310294F5, 0x3C731BBCC88C109D],
    [0x3FEB96EEEF58840E, 0x3C545A3CC78FADE0],
    [0x3FEB553A410C104E, 0x3C58FF7947027A15],
    [0x3FEB11D04162A4C6, 0x3C71DD561EFBC0C2],
    [0x3FEACCB526F69DE5, 0x3C88FB6A8DD6B6CC],
    [0x3FEA85ED4373E02D, 0x3C69BE06385EC792],
    [0x3FEA3D7D0352BDCF, 0xBC868DBAECA19669],
    [0x3FE9F368ED912F85, 0xBC81D200C5791606],
    [0x3FE9A7B5A36A6514, 0x3C8722CFCC9FA7A9],
    [0x3FE95A67E00CB1FD, 0xBC80BEFDA21F862D],
    [0x3FE90B84784DDAF7, 0xBC70FEB10AB93B87],
    [0x3FE8BB105A5DC900, 0x3C8863E03E9474C1],
    [0x3FE869108D77A6C6, 0x3C7338FFE2BFE9DD],
    [0x3FE8158A31916D5D, 0xBC6DE8B90B8228DE],
    [0x3FE7C0827F09E54F, 0xBC6C73D6D72AEE68],
    [0x3FE769FEC655211F, 0xBC6827D5CF8C68C5],
    [0x3FE712046FA77678, 0x3C8425B0A5029C81],
    [0x3FE6B898FA9EFB5D, 0x3C715AC786CCF4B2],
    [0x3FE65DC1FDEB8CBA, 0xBC597C1B47337C77],
    [0x3FE6018526F563DF, 0x3C846CA5E0E432D0],
];
/// (hi, lo) bit patterns, from 60-digit decimal evaluation.
const ATAN_T: [[u64; 2]; 65] = [
    [0x0000000000000000, 0x0000000000000000],
    [0x3F8FFF555BBB729B, 0xBC2220C39D4DFF50],
    [0x3F9FFD55BBA97625, 0xBC35EC431444912C],
    [0x3FA7FB818430DA2A, 0xBC086EF8F794F105],
    [0x3FAFF55BB72CFDEA, 0xBC3C934D86D23F1D],
    [0x3FB3F59F0E7C559D, 0x3C5AC4CE285DF847],
    [0x3FB7EE182602F10F, 0xBC5CFB654C0C3D98],
    [0x3FBBE39EBE6F07C3, 0x3C5F7B8F29A05987],
    [0x3FBFD5BA9AAC2F6E, 0xBC4CD37686760C17],
    [0x3FC1E1FAFB043727, 0xBC4B485914DACF8C],
    [0x3FC3D6EEE8C6626C, 0x3C661A3B0CE9281B],
    [0x3FC5C9811E3EC26A, 0xBC5054AB2C010F3D],
    [0x3FC7B97B4BCE5B02, 0x3C5347B0B4F881CA],
    [0x3FC9A6A8E96C8626, 0x3C4CF601E7B4348E],
    [0x3FCB90D7529260A2, 0x3C217B10D2E0E5AB],
    [0x3FCD77D5DF205736, 0x3C6C648D1534597E],
    [0x3FCF5B75F92C80DD, 0x3C68AB6E3CF7AFBD],
    [0x3FD09DC597D86362, 0x3C762E47390CB865],
    [0x3FD18BF5A30BF178, 0x3C630CA4748B1BF9],
    [0x3FD278372057EF46, 0xBC7077CDD36DFC81],
    [0x3FD362773707EBCC, 0xBC6963A544B672D8],
    [0x3FD44AA436C2AF0A, 0xBC75D5E43C55B3BA],
    [0x3FD530AD9951CD4A, 0xBC62566480884082],
    [0x3FD614840309CFE2, 0xBC7A725715711F00],
    [0x3FD6F61941E4DEF1, 0xBC7C63AAE6F6E918],
    [0x3FD7D5604B63B3F7, 0x3C769C885C2B249A],
    [0x3FD8B24D394A1B25, 0x3C7B6D0BA3748FA8],
    [0x3FD98CD5454D6B18, 0x3C79E6C988FD0A77],
    [0x3FDA64EEC3CC23FD, 0xBC724DEC1B50B7FF],
    [0x3FDB3A911DA65C6C, 0x3C7AE187B1CA5040],
    [0x3FDC0DB4C94EC9F0, 0xBC7CC1CE70934C34],
    [0x3FDCDE53432C1351, 0xBC7A2CFA4418F1AD],
    [0x3FDDAC670561BB4F, 0x3C7A2B7F222F65E2],
    [0x3FDE77EB7F175A34, 0x3C70E53DC1BF3435],
    [0x3FDF40DD0B541418, 0xBC6A3992DC382A23],
    [0x3FE0039C73C1A40C, 0xBC8B32C949C9D593],
    [0x3FE0657E94DB30D0, 0xBC7D5B495F6349E6],
    [0x3FE0C6145B5B43DA, 0x3C5974FA13B5404F],
    [0x3FE1255D9BFBD2A9, 0xBC52BDAEE1C0EE35],
    [0x3FE1835A88BE7C13, 0x3C8C621CEC00C301],
    [0x3FE1E00BABDEFEB4, 0xBC5928DF287A668F],
    [0x3FE23B71E2CC9E6A, 0x3C6C421C9F38224E],
    [0x3FE2958E59308E31, 0xBC709E73B0C6C087],
    [0x3FE2EE628406CBCA, 0x3C8C5D5E9FF0CF8D],
    [0x3FE345F01CCE37BB, 0x3C81021137C71102],
    [0x3FE39C391CD4171A, 0xBC82304331D8BF46],
    [0x3FE3F13FB89E96F4, 0x3C7ECF8B492644F0],
    [0x3FE445065B795B56, 0xBC7F76D0163F79C8],
    [0x3FE4978FA3269EE1, 0x3C72419A87F2A458],
    [0x3FE4E8DE5BB6EC04, 0x3C84A33DBEB3796C],
    [0x3FE538F57B89061F, 0xBC81BB74ABDA520C],
    [0x3FE587D81F732FBB, 0xBC75E5C9D8C5A950],
    [0x3FE5D58987169B18, 0x3C60028E4BC5E7CA],
    [0x3FE6220D115D7B8E, 0xBC62B785350EE8C1],
    [0x3FE66D663923E087, 0xBC76EA6FEBE8BBBA],
    [0x3FE6B798920B3D99, 0xBC8A80386188C50E],
    [0x3FE700A7C5784634, 0xBC78C34D25AADEF6],
    [0x3FE748978FBA8E0F, 0x3C47B2A6165884A1],
    [0x3FE78F6BBD5D315E, 0x3C8406A089803740],
    [0x3FE7D528289FA093, 0x3C8560821E2F3AA9],
    [0x3FE819D0B7158A4D, 0xBC7BF76229D3B917],
    [0x3FE85D69576CC2C5, 0x3C66B66E7FC8B8C3],
    [0x3FE89FF5FF57F1F8, 0xBC855B9A5E177A1B],
    [0x3FE8E17AA99CC05E, 0xBC7EC182AB042F61],
    [0x3FE921FB54442D18, 0x3C81A62633145C07],
];

#[inline]
fn table(t: &[[u64; 2]], j: usize) -> (f64, f64) {
    (f64::from_bits(t[j][0]), f64::from_bits(t[j][1]))
}

/// Ziv's rounding test for a value in `hi + lo +- err`.
#[inline]
fn ziv(hi: f64, lo: f64, err: f64) -> Option<f64> {
    let s = fast_two_sum(hi, lo);
    let up = s.hi + (s.lo + err);
    let down = s.hi + (s.lo - err);
    (up == down).then_some(up)
}

/// Relative error bound of the fast paths (2^-62): the analysis gives below
/// 2^-64, so this leaves a factor of four.
const FAST_ERR: f64 = 2.168_404_344_971_009e-19;

/// sin(r) (`want_cos == false`) or cos(r) for the reduced |r| <= ~pi/4, as
/// (hi, lo) with relative error below FAST_ERR. sin(a + s) = Sa cos s + Ca sin s
/// and cos(a + s) = Ca cos s - Sa sin s on the table point a = j/64 nearest |r|,
/// s = d + rl with |d| <= 1/128.
#[inline(always)]
fn sin_cos_fast(r: Dd, want_cos: bool) -> (f64, f64) {
    let neg = r.hi < 0.0;
    let (rh, rl) = if neg { (-r.hi, -r.lo) } else { (r.hi, r.lo) };
    let j = (rh * 64.0 + 0.5) as usize;
    let d = rh - j as f64 * 0.015_625; // exact (Sterbenz)
    let z = d * d;
    // sin(d) - d and cos(d) - 1; the omitted terms are far below the bound.
    let sr = d * z * (-1.0 / 6.0 + z * (1.0 / 120.0 + z * (-1.0 / 5040.0 + z * (1.0 / 362_880.0))));
    let cr = z * (-0.5 + z * (1.0 / 24.0 + z * (-1.0 / 720.0 + z * (1.0 / 40_320.0))));
    let (sa, sa_lo) = table(&SIN_T, j);
    let (ca, ca_lo) = table(&COS_T, j);
    if want_cos {
        // |Ca| >= 0.7 > |Sa d|, so the fast sum is exact.
        let p = two_prod_unscaled(sa, d);
        let h = fast_two_sum(ca, -p.hi);
        let lo = h.lo - p.lo + ca_lo - sa_lo * d - sa * (rl + sr) + ca * cr - ca * d * rl;
        (h.hi, lo)
    } else {
        // |Sa| >= sin(1/64) > |Ca d| for j >= 1, and Sa = 0 for j = 0.
        let p = two_prod_unscaled(ca, d);
        let h = fast_two_sum(sa, p.hi);
        let lo = h.lo + p.lo + sa_lo + ca_lo * d + ca * (rl + sr) + sa * cr - sa * d * rl;
        if neg {
            (-h.hi, -lo)
        } else {
            (h.hi, lo)
        }
    }
}

/// Cody-Waite reduction in doubles for |x| < 2^20 pi/2: k pi/2 and k P2 are exact
/// with the 33-bit splits, the third part rounds below 2^-101. None when r is so
/// small (x next to a multiple of pi/2) that this error is not negligible.
#[inline]
fn reduce_fast(x: f64) -> Option<(u32, Dd)> {
    const P1: f64 = f64::from_bits(0x3FF9_21FB_5440_0000);
    const P2: f64 = f64::from_bits(0x3DD0_B461_1A60_0000);
    const P3: f64 = f64::from_bits(0x3BA3_198A_2E03_7073);
    if x.abs() <= core::f64::consts::FRAC_PI_4 {
        return Some((0, Dd::from(x)));
    }
    if x.abs() >= 1_647_099.0 {
        return None;
    }
    // Round to nearest integer without a library call (|x 2/pi| < 2^21).
    const SHIFT: f64 = 6_755_399_441_055_744.0; // 1.5 * 2^52
    let k = (x * core::f64::consts::FRAC_2_PI + SHIFT) - SHIFT;
    let r1 = x - k * P1;
    let r = two_sum(r1, -(k * P2));
    let r = fast_two_sum(r.hi, r.lo - k * P3);
    if r.hi.abs() < 9.313_225_746_154_785e-10 {
        return None;
    }
    Some((((k as i64) & 3) as u32, r))
}

/// The correctly rounded sin(r) or cos(r).
#[inline(always)]
fn sin_cos_round(r: Dd, want_cos: bool) -> f64 {
    let (h, lo) = sin_cos_fast(r, want_cos);
    match ziv(h, lo, h.abs() * FAST_ERR) {
        Some(v) => v,
        None => {
            if want_cos {
                cos_kernel(r).round()
            } else {
                sin_kernel(r).round()
            }
        }
    }
}

/// The correctly rounded (sin(r), cos(r)).
fn sin_cos_round_both(r: Dd) -> (f64, f64) {
    let (hs, ls) = sin_cos_fast(r, false);
    let (hc, lc) = sin_cos_fast(r, true);
    let s = ziv(hs, ls, hs.abs() * FAST_ERR).unwrap_or_else(|| sin_kernel(r).round());
    let c = ziv(hc, lc, hc.abs() * FAST_ERR).unwrap_or_else(|| cos_kernel(r).round());
    (s, c)
}

/// atan(y/x) for 0 <= y <= x (DD), as (hi, lo) with relative error below
/// FAST_ERR: atan(t) = atan(c) + atan((t - c)/(1 + t c)), c = j/64 nearest t.
#[inline]
fn atan_fast(y: Dd, x: Dd) -> (f64, f64) {
    // t = y/x to ~2^-104.
    let q1 = y.hi / x.hi;
    let rem = y.sub(x.mul_f(q1));
    let t = fast_two_sum(q1, rem.hi / x.hi);
    let j = (t.hi * 64.0 + 0.5) as usize;
    let c = j as f64 * 0.015_625;
    // u = (t - c) / (1 + t c), corrected once.
    let num = Dd {
        hi: t.hi - c,
        lo: t.lo,
    }; // t.hi - c exact (Sterbenz)
    let tc = two_prod_unscaled(t.hi, c);
    let den = two_sum(1.0, tc.hi).add_f(tc.lo + t.lo * c);
    let u0 = num.hi / den.hi;
    let res = two_prod_unscaled(u0, den.hi);
    let u1 = ((num.hi - res.hi) - res.lo + num.lo - u0 * den.lo) / den.hi;
    let z = u0 * u0;
    let ar = u0 * z * (-1.0 / 3.0 + z * (1.0 / 5.0 + z * (-1.0 / 7.0 + z * (1.0 / 9.0))));
    let (a, a_lo) = table(&ATAN_T, j);
    let h = two_sum(a, u0);
    (h.hi, h.lo + a_lo + u1 + ar)
}

/// atan2 for y, x >= 0 (DD), not both zero: Some(correctly rounded) or None.
#[inline]
fn atan2_pos_fast(y: Dd, x: Dd, plus_pi: bool) -> Option<f64> {
    let (h, lo) = if y.hi <= x.hi {
        atan_fast(y, x)
    } else {
        let (h, lo) = atan_fast(x, y);
        let s = two_sum(PI_2.hi, -h);
        (s.hi, s.lo + PI_2.lo - lo)
    };
    let err = h.abs() * FAST_ERR;
    let (h, lo) = if plus_pi {
        let s = two_sum(PI.hi, -h);
        (s.hi, s.lo + PI.lo - lo)
    } else {
        (h, lo)
    };
    ziv(h, lo, err)
}

// ----- atan family ---------------------------------------------------------

/// atan of 0 <= t <= 1 (DD).
fn atan_unit(t: Dd) -> Dd {
    // Three half-angle steps: t -> t / (1 + sqrt(1 + t^2)) bring t below 0.1.
    let mut t = t;
    for _ in 0..3 {
        let w = Dd::from(1.0).add(t.mul(t)).sqrt().add_f(1.0);
        t = t.div(w);
    }
    let t2 = t.mul(t);
    let mut s = INV_ODD[17];
    for k in (0..17).rev() {
        let c = if k % 2 == 1 {
            INV_ODD[k].neg()
        } else {
            INV_ODD[k]
        };
        s = s.mul(t2).add(c);
    }
    // atan(t) = t (1 - t^2/3 + t^4/5 - ...); undo the three halvings.
    s.mul(t).scale(8.0)
}

/// atan2 for y, x >= 0 given as DD, not both zero.
fn atan2_pos(y: Dd, x: Dd) -> Dd {
    if y.hi <= x.hi {
        atan_unit(y.div(x))
    } else {
        PI_2.sub(atan_unit(x.div(y)))
    }
}

/// atan2 of DD y, x >= 0 (not both zero), or pi minus it: correctly rounded.
fn atan2_round(y: Dd, x: Dd, pi_minus: bool) -> f64 {
    atan2_pos_fast(y, x, pi_minus).unwrap_or_else(|| {
        let a = atan2_pos(y, x);
        if pi_minus {
            PI.sub(a).round()
        } else {
            a.round()
        }
    })
}

pub(crate) fn atan(x: f64) -> f64 {
    if x.is_nan() {
        return x;
    }
    if x.is_infinite() {
        return PI_2.hi.copysign(x);
    }
    if x.abs() < 1.0e-9 {
        return x;
    }
    if x.abs() > 1.0e20 {
        // atan(x) = pi/2 - 1/x - ...; 1/x is far below half an ulp of pi/2.
        return PI_2.hi.copysign(x);
    }
    let a = atan2_round(Dd::from(x.abs()), Dd::from(1.0), false);
    a.copysign(x)
}

pub(crate) fn atan2(y: f64, x: f64) -> f64 {
    if y == 0.0 || x == 0.0 || !y.is_finite() || !x.is_finite() {
        return libm::atan2(y, x);
    }
    let (ay, ax) = (y.abs(), x.abs());
    let big = 1_152_921_504_606_846_976.0; // 2^60
    let r = if ay > ax * big {
        // pi/2 -+ (x/y): the correction is below half an ulp of pi/2.
        PI_2.hi
    } else if ax > ay * big {
        // atan(t) = t (1 - t^2/3 ...) rounds to t; pi - t rounds to pi.
        if x > 0.0 {
            ay / ax
        } else {
            PI.hi
        }
    } else {
        // Scale the larger to [1, 2): exact, the smaller stays normal.
        let e = ((ay.max(ax).to_bits() >> 52) & 0x7ff) as i32 - 1023;
        let (sy, sx) = (scale_exp(Dd::from(ay), -e), scale_exp(Dd::from(ax), -e));
        atan2_round(sy, sx, x < 0.0)
    };
    r.copysign(y)
}

/// sqrt((1 - x)(1 + x)) for |x| < 1, in DD.
fn cos_of_asin(x: f64) -> Dd {
    two_sum(1.0, -x).mul(two_sum(1.0, x)).sqrt()
}

pub(crate) fn asin(x: f64) -> f64 {
    let ax = x.abs();
    if ax.is_nan() || ax > 1.0 {
        return f64::NAN;
    }
    if ax < 1.0e-9 {
        return x;
    }
    if ax == 1.0 {
        return PI_2.hi.copysign(x);
    }
    atan2_round(Dd::from(ax), cos_of_asin(ax), false).copysign(x)
}

pub(crate) fn acos(x: f64) -> f64 {
    let ax = x.abs();
    if ax.is_nan() || ax > 1.0 {
        return f64::NAN;
    }
    if x == 1.0 {
        return 0.0;
    }
    if x == -1.0 {
        return PI.hi;
    }
    if x == 0.0 {
        return PI_2.hi;
    }
    atan2_round(cos_of_asin(ax), Dd::from(ax), x < 0.0)
}

// ----- exp / log -----------------------------------------------------------

/// exp(a) - 1 for |a| <= ~0.36 (DD).
fn expm1_small(a: Dd) -> Dd {
    // Taylor series on a/64, then six doublings p -> p(2 + p).
    let t = a.scale(1.0 / 64.0);
    let mut s = INV_FACT[13];
    for n in (1..13).rev() {
        s = s.mul(t).add(INV_FACT[n]);
    }
    let mut p = s.mul(t);
    for _ in 0..6 {
        p = p.mul(p.add_f(2.0));
    }
    p
}

/// exp(a) = m * 2^k with m in [~0.7, ~1.42].
fn exp_dd(a: Dd) -> (Dd, i32) {
    let k = (a.hi * core::f64::consts::LOG2_E).round();
    let r = a
        .sub(two_prod(k, LN2_3[0]))
        .sub(two_prod(k, LN2_3[1]))
        .add_f(-k * LN2_3[2]);
    (expm1_small(r).add_f(1.0), k as i32)
}

fn exp_finish(a: Dd) -> f64 {
    if a.hi > 709.8 {
        return f64::INFINITY;
    }
    if a.hi < -745.2 {
        return 0.0;
    }
    if a.hi.abs() < 0.35 {
        return exp_scaled(a, 0);
    }
    let (m, k) = exp_dd(a);
    // Below 2^-960 the scaled tail would turn subnormal and lose the bits
    // that decide the rounding; m.round() then an exact ldexp is safe there.
    if (-960..=1022).contains(&k) {
        m.scale(pow2(k)).round()
    } else {
        ldexp(m.round(), k)
    }
}

/// exp(a) as a plain DD value; |a| < 709.
fn exp_value(a: Dd) -> Dd {
    let (m, k) = exp_dd(a);
    m.scale(pow2(k))
}

/// exp(a) - 1 for any |a| < 709 (DD).
fn expm1_dd(a: Dd) -> Dd {
    if a.hi.abs() < 0.35 {
        expm1_small(a)
    } else {
        exp_value(a).add_f(-1.0)
    }
}

pub(crate) fn exp(x: f64) -> f64 {
    if x.is_nan() {
        return x;
    }
    if let Some(v) = exp_try(x) {
        return v;
    }
    exp_finish(Dd::from(x))
}

pub(crate) fn exp2(x: f64) -> f64 {
    if x.is_nan() {
        return x;
    }
    if x >= 1024.0 {
        return f64::INFINITY;
    }
    if x < -1080.0 {
        return 0.0;
    }
    if x == x.round() {
        return ldexp(1.0, x as i32);
    }
    exp_finish(LN2.mul_f(x))
}

/// ln(a) for a DD value with a.hi > 0 finite.
fn ln_dd(a: Dd) -> Dd {
    let mut a = a;
    let mut e = 0i32;
    if a.hi < 2.2250738585072014e-308 {
        a = a.scale(pow2(54));
        e -= 54;
    }
    let bits = a.hi.to_bits();
    let mut ex = ((bits >> 52) & 0x7ff) as i32 - 1023;
    let mut m = scale_exp(a, -ex);
    if m.hi > core::f64::consts::SQRT_2 {
        m = m.scale(0.5);
        ex += 1;
    }
    e += ex;
    // ln m = 2 atanh(u), u = (m - 1)/(m + 1), |u| <= 0.1716.
    let u = m.add_f(-1.0).div(m.add_f(1.0));
    let u2 = u.mul(u);
    let s = horner(&INV_ODD[..23], u2);
    let lnm = s.mul(u).scale(2.0);
    if e == 0 {
        lnm
    } else {
        let ef = e as f64;
        two_prod(ef, LN2_3[0])
            .add(two_prod(ef, LN2_3[1]))
            .add_f(ef * LN2_3[2])
            .add(lnm)
    }
}

pub(crate) fn ln(x: f64) -> f64 {
    if x.is_nan() || x == f64::INFINITY {
        return x;
    }
    if x < 0.0 {
        return f64::NAN;
    }
    if x == 0.0 {
        return f64::NEG_INFINITY;
    }
    if x == 1.0 {
        return 0.0;
    }
    if let Some(v) = ln_try(x) {
        return v;
    }
    ln_dd(Dd::from(x)).round()
}

pub(crate) fn ln_1p(x: f64) -> f64 {
    if x.is_nan() || x == f64::INFINITY {
        return x;
    }
    if x < -1.0 {
        return f64::NAN;
    }
    if x == -1.0 {
        return f64::NEG_INFINITY;
    }
    if x.abs() < 1.0e-17 {
        return x;
    }
    ln_dd(two_sum(1.0, x)).round()
}

pub(crate) fn log10(x: f64) -> f64 {
    if x.is_nan() || x == f64::INFINITY {
        return x;
    }
    if x < 0.0 {
        return f64::NAN;
    }
    if x == 0.0 {
        return f64::NEG_INFINITY;
    }
    if x == 1.0 {
        return 0.0;
    }
    ln_dd(Dd::from(x)).mul(INV_LN10).round()
}

pub(crate) fn pow(x: f64, y: f64) -> f64 {
    if !x.is_finite() || !y.is_finite() || x == 0.0 || y == 0.0 || x == 1.0 {
        return libm::pow(x, y);
    }
    let mut sign = 1.0;
    if x < 0.0 {
        if y != y.round() {
            return f64::NAN;
        }
        if y.abs() < 9_007_199_254_740_992.0 && (y * 0.5) != (y * 0.5).round() {
            sign = -1.0;
        }
    }
    if y == 2.0 {
        // The correctly rounded square is the IEEE product.
        return x * x;
    }
    let ax = x.abs();
    if y == 0.5 {
        return ax.sqrt();
    }
    if y == y.round() && (1.0..=64.0).contains(&y) {
        if let Some(r) = pow_int_fast(ax, y as u32).or_else(|| pow_int_exact(ax, y as u32)) {
            return sign * r;
        }
    }
    // x = 2^k m with m in [sqrt(1/2), sqrt(2)), so x^y = 2^(k y) m^y. The
    // integer part of k y becomes an exact power of two; keeping it out of the
    // logarithm preserves the absolute precision that decides results which
    // sit within ~2^-106 of a rounding midpoint (x next to a power of two).
    if let Some(r) = pow_try(ax, y) {
        return sign * r;
    }
    sign * pow_slow(ax, y)
}

/// ax^y for finite ax > 0 and finite y through the double-double route.
fn pow_slow(ax: f64, y: f64) -> f64 {
    let (m, k) = frexp_sqrt2(ax);
    let lm = ln_dd(Dd::from(m));
    let est = (k as f64 * LN2.hi + lm.hi) * y;
    if est.abs() > 2000.0 {
        return if est > 0.0 { f64::INFINITY } else { 0.0 };
    }
    let ky = two_prod(k as f64, y);
    let whole = ky.hi.round();
    let frac = two_sum(ky.hi - whole, ky.lo);
    let u = LN2.mul(frac).add(lm.mul_f(y));
    exp_scaled(u, whole as i32)
}

/// m in [sqrt(1/2), sqrt(2)) and k with x = m 2^k, for finite x > 0.
fn frexp_sqrt2(x: f64) -> (f64, i32) {
    let (x, off) = if x < 2.2250738585072014e-308 {
        (x * pow2(54), -54)
    } else {
        (x, 0)
    };
    let ex = ((x.to_bits() >> 52) & 0x7ff) as i32 - 1023;
    let m = f64::from_bits((x.to_bits() & 0x000f_ffff_ffff_ffff) | (1023u64 << 52));
    if m > core::f64::consts::SQRT_2 {
        (m * 0.5, ex + 1 + off)
    } else {
        (m, ex + off)
    }
}

/// Correctly rounded a + b + c for |a| >= |b| >= |c| (b, c a normalised DD
/// tail): breaks exact ties in a + b using the sign of c.
fn round_sum3(a: f64, b: f64, c: f64) -> f64 {
    let s = two_sum(a, b);
    let t = two_sum(s.lo, c);
    let u = fast_two_sum(s.hi, t.hi);
    if u.lo == 0.0 || t.lo == 0.0 || (u.lo > 0.0) != (t.lo > 0.0) {
        return u.hi;
    }
    // Same sign: the true value lies beyond u.hi + u.lo. Only matters if
    // u.lo is exactly half the gap to the neighbour on that side.
    let next = if (u.lo > 0.0) == (u.hi > 0.0) {
        f64::from_bits(u.hi.to_bits() + 1)
    } else {
        f64::from_bits(u.hi.to_bits() - 1)
    };
    if (next - u.hi) * 0.5 == u.lo {
        next
    } else {
        u.hi
    }
}

/// exp(u) * 2^k, rounded once.
fn exp_scaled(u: Dd, k: i32) -> f64 {
    if u.hi.abs() < 0.35 {
        let p = expm1_small(u);
        let v = round_sum3(1.0, p.hi, p.lo);
        return ldexp(v, k);
    }
    let (m, k2) = exp_dd(u);
    ldexp(m.round(), k + k2)
}

/// x^n for 1 <= n <= 64 by double-double binary powering (relative error below
/// n 2^-100), returned only when Ziv's test proves the rounding; exact midpoints
/// and the normal-range edges fall through to `pow_int_exact`.
fn pow_int_fast(x: f64, n: u32) -> Option<f64> {
    if !(1.0e-150..=1.0e150).contains(&x) {
        return None;
    }
    let mut base = Dd::from(x);
    let mut acc = Dd::from(1.0);
    let mut e = n;
    loop {
        if e & 1 == 1 {
            acc = acc.mul(base);
        }
        e >>= 1;
        if e == 0 {
            break;
        }
        base = base.mul(base);
    }
    if !acc.hi.is_finite() || acc.hi.abs() < 2.2250738585072014e-308 {
        return None;
    }
    ziv(
        acc.hi,
        acc.lo,
        acc.hi.abs() * f64::from(n) * 7.888_609_052_210_118e-31,
    )
}

/// x^n for a positive integer n, computed exactly in integer arithmetic and
/// rounded once (ties to even). Exact powers can land exactly on a rounding
/// midpoint, which no fixed-precision evaluation resolves. `None` when the
/// result leaves the normal range.
fn pow_int_exact(x: f64, n: u32) -> Option<f64> {
    let bits = x.to_bits();
    let be = ((bits >> 52) & 0x7ff) as i64;
    if be == 0 {
        return None;
    }
    let mut m = (bits & 0x000f_ffff_ffff_ffff) | (1 << 52);
    let mut e = be - 1075;
    let tz = m.trailing_zeros();
    m >>= tz;
    e += tz as i64;
    // Little-endian base 2^32 big integer.
    let mut acc: Vec<u32> = vec![1];
    for _ in 0..n {
        let mut carry = 0u128;
        for limb in acc.iter_mut() {
            let v = (*limb as u128) * (m as u128) + carry;
            *limb = v as u32;
            carry = v >> 32;
        }
        while carry != 0 {
            acc.push(carry as u32);
            carry >>= 32;
        }
    }
    let top = *acc.last()? as u64;
    let len = (acc.len() as i64 - 1) * 32 + (64 - top.leading_zeros() as i64);
    let bit = |i: i64| -> u64 { ((acc[(i / 32) as usize] >> (i % 32)) & 1) as u64 };
    let (mut mant, shift) = if len <= 53 {
        let mut v = 0u64;
        for i in (0..len).rev() {
            v = (v << 1) | bit(i);
        }
        (v, 0i64)
    } else {
        let shift = len - 53;
        let mut v = 0u64;
        for i in (shift..len).rev() {
            v = (v << 1) | bit(i);
        }
        let half = bit(shift - 1) == 1;
        let sticky = (0..shift - 1).any(|i| bit(i) == 1);
        if half && (sticky || v & 1 == 1) {
            v += 1;
        }
        (v, shift)
    };
    let mut exp2 = shift + e * n as i64;
    if mant == 1 << 53 {
        mant >>= 1;
        exp2 += 1;
    }
    // mant < 2^53 is exact as f64; the result exponent must stay normal.
    let top_exp = exp2 + 64 - mant.leading_zeros() as i64 - 1;
    if !(-1022..=1023).contains(&top_exp) {
        return None;
    }
    let f = mant as f64;
    Some(scale_exp(Dd::from(f), exp2 as i32).hi)
}

/// 2^(j/256), (hi, lo) bit patterns from 70-digit decimal evaluation.
static EXP2_T: [[u64; 2]; 256] = [
    [0x3FF0000000000000, 0x0000000000000000],
    [0x3FF00B1AFA5ABCBF, 0xBC84F6B2A7609F71],
    [0x3FF0163DA9FB3335, 0x3C9B61299AB8CDB7],
    [0x3FF02168143B0281, 0xBC82BF310FC54EB6],
    [0x3FF02C9A3E778061, 0xBC719083535B085D],
    [0x3FF037D42E11BBCC, 0x3C656811EEADE11A],
    [0x3FF04315E86E7F85, 0xBC90A31C1977C96E],
    [0x3FF04E5F72F654B1, 0x3C84C3793AA0D08D],
    [0x3FF059B0D3158574, 0x3C8D73E2A475B465],
    [0x3FF0650A0E3C1F89, 0xBC95CB7B5799C397],
    [0x3FF0706B29DDF6DE, 0xBC8C91DFE2B13C27],
    [0x3FF07BD42B72A836, 0x3C83233454458700],
    [0x3FF0874518759BC8, 0x3C6186BE4BB284FF],
    [0x3FF092BDF66607E0, 0xBC968063800A3FD1],
    [0x3FF09E3ECAC6F383, 0x3C91487818316136],
    [0x3FF0A9C79B1F3919, 0x3C85D16C873D1D38],
    [0x3FF0B5586CF9890F, 0x3C98A62E4ADC610B],
    [0x3FF0C0F145E46C85, 0x3C94F98906D21CEF],
    [0x3FF0CC922B7247F7, 0x3C901EDC16E24F71],
    [0x3FF0D83B23395DEC, 0xBC9BC14DE43F316A],
    [0x3FF0E3EC32D3D1A2, 0x3C403A1727C57B53],
    [0x3FF0EFA55FDFA9C5, 0xBC949DB9BC54021B],
    [0x3FF0FB66AFFED31B, 0xBC6B9BEDC44EBD7B],
    [0x3FF1073028D7233E, 0x3C8D46EB1692FDD5],
    [0x3FF11301D0125B51, 0xBC96C51039449B3A],
    [0x3FF11EDBAB5E2AB6, 0xBC9CA454F703FB72],
    [0x3FF12ABDC06C31CC, 0xBC51B514B36CA5C7],
    [0x3FF136A814F204AB, 0xBC67108FBA48DCF0],
    [0x3FF1429AAEA92DE0, 0xBC932FBF9AF1369E],
    [0x3FF14E95934F312E, 0xBC8B91E839BF44AB],
    [0x3FF15A98C8A58E51, 0x3C82406AB9EEAB0A],
    [0x3FF166A45471C3C2, 0x3C58F23B82EA1A32],
    [0x3FF172B83C7D517B, 0xBC819041B9D78A76],
    [0x3FF17ED48695BBC0, 0x3C709E3FE2AC5A64],
    [0x3FF18AF9388C8DEA, 0xBC911023D1970F6C],
    [0x3FF1972658375D2F, 0x3C94AADD85F17E08],
    [0x3FF1A35BEB6FCB75, 0x3C8E5B4C7B4968E4],
    [0x3FF1AF99F8138A1C, 0x3C97BF85A4B69280],
    [0x3FF1BBE084045CD4, 0xBC995386352EF607],
    [0x3FF1C82F95281C6B, 0x3C9009778010F8C9],
    [0x3FF1D4873168B9AA, 0x3C9E016E00A2643C],
    [0x3FF1E0E75EB44027, 0xBC96FDD8088CB6DE],
    [0x3FF1ED5022FCD91D, 0xBC91DF98027BB78C],
    [0x3FF1F9C18438CE4D, 0xBC9BF524A097AF5C],
    [0x3FF2063B88628CD6, 0x3C8DC775814A8495],
    [0x3FF212BE3578A819, 0x3C93592D2CFCAAC9],
    [0x3FF21F49917DDC96, 0x3C82A97E9494A5EE],
    [0x3FF22BDDA27912D1, 0x3C8D34FB5577D69F],
    [0x3FF2387A6E756238, 0x3C99B07EB6C70573],
    [0x3FF2451FFB82140A, 0x3C8ACFCC911CA996],
    [0x3FF251CE4FB2A63F, 0x3C8AC155BEF4F4A4],
    [0x3FF25E85711ECE75, 0x3C93E1A24AC31B2C],
    [0x3FF26B4565E27CDD, 0x3C82BD339940E9D9],
    [0x3FF2780E341DDF29, 0x3C9E067C05F9E76C],
    [0x3FF284DFE1F56381, 0xBC9A4C3A8C3F0D7E],
    [0x3FF291BA7591BB70, 0xBC82CC7228401CBD],
    [0x3FF29E9DF51FDEE1, 0x3C8612E8AFAD1255],
    [0x3FF2AB8A66D10F13, 0xBC995743191690A7],
    [0x3FF2B87FD0DAD990, 0xBC410ADCD6381AA4],
    [0x3FF2C57E39771B2F, 0xBC950145A6EB5124],
    [0x3FF2D285A6E4030B, 0x3C90024754DB41D5],
    [0x3FF2DF961F641589, 0x3C9D16CFFBBCE198],
    [0x3FF2ECAFA93E2F56, 0x3C71CA0F45D52383],
    [0x3FF2F9D24ABD886B, 0xBC653C55532BDA93],
    [0x3FF306FE0A31B715, 0x3C86F46AD23182E4],
    [0x3FF31432EDEEB2FD, 0x3C8959A3F3F3FCD1],
    [0x3FF32170FC4CD831, 0x3C8A9CE78E18047C],
    [0x3FF32EB83BA8EA32, 0xBC9C45E83CB4F318],
    [0x3FF33C08B26416FF, 0x3C932721843659A6],
    [0x3FF3496266E3FA2D, 0xBC835A75930881A4],
    [0x3FF356C55F929FF1, 0xBC8B5CEE5C4E4628],
    [0x3FF36431A2DE883B, 0xBC8C3144A06CB85E],
    [0x3FF371A7373AA9CB, 0xBC963AEABF42EAE2],
    [0x3FF37F26231E754A, 0xBC99F5CA9ECEB23C],
    [0x3FF38CAE6D05D866, 0xBC9E958D3C9904BD],
    [0x3FF39A401B7140EF, 0xBC99A9A5FC8E2934],
    [0x3FF3A7DB34E59FF7, 0xBC75E436D661F5E3],
    [0x3FF3B57FBFEC6CF4, 0x3C954C66E26FFF18],
    [0x3FF3C32DC313A8E5, 0xBC9EFFF8375D29C3],
    [0x3FF3D0E544EDE173, 0x3C7FE8D08C284C71],
    [0x3FF3DEA64C123422, 0x3C8ADA0911F09EBC],
    [0x3FF3EC70DF1C5175, 0xBC8AF6637B8C9BCA],
    [0x3FF3FA4504AC801C, 0xBC97D023F956F9F3],
    [0x3FF40822C367A024, 0x3C8BDDF8B6F4D048],
    [0x3FF4160A21F72E2A, 0xBC5EF3691C309278],
    [0x3FF423FB2709468A, 0xBC98462DC0B314DD],
    [0x3FF431F5D950A897, 0xBC81C7DDE35F7999],
    [0x3FF43FFA3F84B9D4, 0x3C8880BE9704C003],
    [0x3FF44E086061892D, 0x3C489B7A04EF80D0],
    [0x3FF45C2042A7D232, 0xBC68641982FB1F8E],
    [0x3FF46A41ED1D0057, 0x3C9C944BD1648A76],
    [0x3FF4786D668B3237, 0xBC9C20F0ED445733],
    [0x3FF486A2B5C13CD0, 0x3C73C1A3B69062F0],
    [0x3FF494E1E192AED2, 0xBC83B2895E499EA0],
    [0x3FF4A32AF0D7D3DE, 0x3C99CB62F3D1BE56],
    [0x3FF4B17DEA6DB7D7, 0xBC8125B87F2897F0],
    [0x3FF4BFDAD5362A27, 0x3C7D4397AFEC42E2],
    [0x3FF4CE41B817C114, 0x3C905E29690ABD5D],
    [0x3FF4DCB299FDDD0D, 0x3C98ECDBBC6A7833],
    [0x3FF4EB2D81D8ABFF, 0xBC95257D2E5D7A52],
    [0x3FF4F9B2769D2CA7, 0xBC94B309D25957E3],
    [0x3FF508417F4531EE, 0x3C7A249B49B7465F],
    [0x3FF516DAA2CF6642, 0xBC8F768569BD93EF],
    [0x3FF5257DE83F4EEF, 0xBC7C998D43EFEF71],
    [0x3FF5342B569D4F82, 0xBC807ABE1DB13CAD],
    [0x3FF542E2F4F6AD27, 0x3C87926D192D5F7E],
    [0x3FF551A4CA5D920F, 0xBC8D689CEFEDE59B],
    [0x3FF56070DDE910D2, 0xBC90FB6E168EEBF0],
    [0x3FF56F4736B527DA, 0x3C99BB2C011D93AD],
    [0x3FF57E27DBE2C4CF, 0xBC90B98C8A57B9C4],
    [0x3FF58D12D497C7FD, 0x3C8295E15B9A1DE8],
    [0x3FF59C0827FF07CC, 0xBC97E2CEE467E60F],
    [0x3FF5AB07DD485429, 0x3C96324C054647AD],
    [0x3FF5BA11FBA87A03, 0xBC9B77A14C233E1A],
    [0x3FF5C9268A5946B7, 0x3C3C4B1B816986A2],
    [0x3FF5D84590998B93, 0xBC9CD6A7A8B45643],
    [0x3FF5E76F15AD2148, 0x3C9BA6F93080E65E],
    [0x3FF5F6A320DCEB71, 0xBC89EADDE3CDCF92],
    [0x3FF605E1B976DC09, 0xBC93E2429B56DE47],
    [0x3FF6152AE6CDF6F4, 0x3C9E4B3E4AB84C27],
    [0x3FF6247EB03A5585, 0xBC9383C17E40B497],
    [0x3FF633DD1D1929FD, 0x3C984710BEB964E5],
    [0x3FF6434634CCC320, 0xBC8C483C759D8933],
    [0x3FF652B9FEBC8FB7, 0xBC9AE3D5C9A73E09],
    [0x3FF6623882552225, 0xBC9BB60987591C34],
    [0x3FF671C1C70833F6, 0xBC8E8732586C6134],
    [0x3FF68155D44CA973, 0x3C6038AE44F73E65],
    [0x3FF690F4B19E9538, 0x3C8804BD9AEB445D],
    [0x3FF6A09E667F3BCD, 0xBC9BDD3413B26456],
    [0x3FF6B052FA75173E, 0x3C7A38F52C9A9D0E],
    [0x3FF6C012750BDABF, 0xBC72895667FF0B0D],
    [0x3FF6CFDCDDD47645, 0x3C9C7AA9B6F17309],
    [0x3FF6DFB23C651A2F, 0xBC6BBE3A683C88AB],
    [0x3FF6EF9298593AE5, 0xBC90B9749E1AC8B2],
    [0x3FF6FF7DF9519484, 0xBC883C0F25860EF6],
    [0x3FF70F7466F42E87, 0x3C59D644D45AA65F],
    [0x3FF71F75E8EC5F74, 0xBC816E4786887A99],
    [0x3FF72F8286EAD08A, 0xBC920AA02CD62C72],
    [0x3FF73F9A48A58174, 0xBC90A8D96C65D53C],
    [0x3FF74FBD35D7CBFD, 0x3C9047FD618A6E1C],
    [0x3FF75FEB564267C9, 0xBC90245957316DD3],
    [0x3FF77024B1AB6E09, 0x3C9B7877169147F8],
    [0x3FF780694FDE5D3F, 0x3C9866B80A02162D],
    [0x3FF790B938AC1CF6, 0x3C9349A862AADD3E],
    [0x3FF7A11473EB0187, 0xBC841577EE04992F],
    [0x3FF7B17B0976CFDB, 0xBC9BEBB58468DC88],
    [0x3FF7C1ED0130C132, 0x3C9F124CD1164DD6],
    [0x3FF7D26A62FF86F0, 0x3C91BDDBFB72B8B4],
    [0x3FF7E2F336CF4E62, 0x3C705D02BA15797E],
    [0x3FF7F3878491C491, 0xBC807F11CF9311AE],
    [0x3FF80427543E1A12, 0xBC927C86626D972B],
    [0x3FF814D2ADD106D9, 0x3C9464370D151D4D],
    [0x3FF82589994CCE13, 0xBC9D4C1DD41532D8],
    [0x3FF8364C1EB941F7, 0x3C999B9A31DF2BD5],
    [0x3FF8471A4623C7AD, 0xBC88D684A341CDFB],
    [0x3FF857F4179F5B21, 0xBC5BA748F8B216D0],
    [0x3FF868D99B4492ED, 0xBC9FC6F89BD4F6BA],
    [0x3FF879CAD931A436, 0x3C85D2D7D2DB47BD],
    [0x3FF88AC7D98A6699, 0x3C9994C2F37CB53A],
    [0x3FF89BD0A478580F, 0x3C9D53954475202B],
    [0x3FF8ACE5422AA0DB, 0x3C96E9F156864B27],
    [0x3FF8BE05BAD61778, 0x3C9ECB5EFC43446E],
    [0x3FF8CF3216B5448C, 0xBC70D55E32E9E3AA],
    [0x3FF8E06A5E0866D9, 0xBC97114A6FC9B2E6],
    [0x3FF8F1AE99157736, 0x3C85CC13A2E3976C],
    [0x3FF902FED0282C8A, 0x3C9592CA85FE3FD2],
    [0x3FF9145B0B91FFC6, 0xBC9DD6792E582524],
    [0x3FF925C353AA2FE2, 0xBC83455FA639DB7F],
    [0x3FF93737B0CDC5E5, 0xBC675FC781B57EBC],
    [0x3FF948B82B5F98E5, 0xBC8DC3D6797D2D99],
    [0x3FF95A44CBC8520F, 0xBC764B7C96A5F039],
    [0x3FF96BDD9A7670B3, 0xBC5BA5967F19C896],
    [0x3FF97D829FDE4E50, 0xBC9D185B7C1B85D1],
    [0x3FF98F33E47A22A2, 0x3C7CABDAA24C78ED],
    [0x3FF9A0F170CA07BA, 0xBC9173BD91CEE632],
    [0x3FF9B2BB4D53FE0D, 0xBC9DD84E4DF6D518],
    [0x3FF9C49182A3F090, 0x3C7C7C46B071F2BE],
    [0x3FF9D674194BB8D5, 0xBC9516BEA3DD8233],
    [0x3FF9E86319E32323, 0x3C7824CA78E64C6E],
    [0x3FF9FA5E8D07F29E, 0xBC84A9CEAAF1FACE],
    [0x3FFA0C667B5DE565, 0xBC9359495D1CD533],
    [0x3FFA1E7AED8EB8BB, 0x3C9C6618EE8BE70E],
    [0x3FFA309BEC4A2D33, 0x3C96305C7DDC36AB],
    [0x3FFA42C980460AD8, 0xBC9AA780589FB120],
    [0x3FFA5503B23E255D, 0xBC9D2F6EDB8D41E1],
    [0x3FFA674A8AF46052, 0x3C650F5630670366],
    [0x3FFA799E1330B358, 0x3C9BCB7ECAC563C7],
    [0x3FFA8BFE53C12E59, 0xBC94F867B2BA15A9],
    [0x3FFA9E6B5579FDBF, 0x3C90FAC90EF7FD31],
    [0x3FFAB0E521356EBA, 0x3C889C31DAE94545],
    [0x3FFAC36BBFD3F37A, 0xBC8F9234CAE76CD0],
    [0x3FFAD5FF3A3C2774, 0x3C97EF3BB6B1B8E5],
    [0x3FFAE89F995AD3AD, 0x3C97A1CD345DCC81],
    [0x3FFAFB4CE622F2FF, 0xBC94B2FC0F315ECD],
    [0x3FFB0E07298DB666, 0xBC9BDEF54C80E425],
    [0x3FFB20CE6C9A8952, 0x3C94DD024A0756CC],
    [0x3FFB33A2B84F15FB, 0xBC62805E3084D708],
    [0x3FFB468415B749B1, 0xBC7F763DE9DF7C90],
    [0x3FFB59728DE5593A, 0xBC9C71DFBBBA6DE3],
    [0x3FFB6C6E29F1C52A, 0x3C92A8F352883F6E],
    [0x3FFB7F76F2FB5E47, 0xBC75584F7E54AC3B],
    [0x3FFB928CF22749E4, 0xBC9B721654CB65C6],
    [0x3FFBA5B030A1064A, 0xBC9EFCD30E54292E],
    [0x3FFBB8E0B79A6F1F, 0xBC3F52D1C9696205],
    [0x3FFBCC1E904BC1D2, 0x3C823DD07A2D9E84],
    [0x3FFBDF69C3F3A207, 0xBC3C262360EA5B52],
    [0x3FFBF2C25BD71E09, 0xBC9EFDCA3F6B9C73],
    [0x3FFC06286141B33D, 0xBC8D8A5AA1FBCA34],
    [0x3FFC199BDD85529C, 0x3C811065895048DD],
    [0x3FFC2D1CD9FA652C, 0xBC96E51617C8A5D7],
    [0x3FFC40AB5FFFD07A, 0x3C9B4537E083C60A],
    [0x3FFC544778FAFB22, 0x3C912F072493B5AF],
    [0x3FFC67F12E57D14B, 0x3C92884DFF483CAD],
    [0x3FFC7BA88988C933, 0xBC8E76BBBE255559],
    [0x3FFC8F6D9406E7B5, 0x3C71ACBC48805C44],
    [0x3FFCA3405751C4DB, 0xBC87F2BED10D08F5],
    [0x3FFCB720DCEF9069, 0x3C7503CBD1E949DB],
    [0x3FFCCB0F2E6D1675, 0xBC7D220F86009093],
    [0x3FFCDF0B555DC3FA, 0xBC8DD83B53829D72],
    [0x3FFCF3155B5BAB74, 0xBC9A08E9B86DFF57],
    [0x3FFD072D4A07897C, 0xBC9CBC3743797A9C],
    [0x3FFD1B532B08C968, 0x3C955636219A36EE],
    [0x3FFD2F87080D89F2, 0xBC9D487B719D8578],
    [0x3FFD43C8EACAA1D6, 0x3C93DB53BF5A1614],
    [0x3FFD5818DCFBA487, 0x3C82ED02D75B3707],
    [0x3FFD6C76E862E6D3, 0x3C5FE87A4A8165A0],
    [0x3FFD80E316C98398, 0xBC911EC18BEDDFE8],
    [0x3FFD955D71FF6075, 0x3C9A052DBB9AF6BE],
    [0x3FFDA9E603DB3285, 0x3C9C2300696DB532],
    [0x3FFDBE7CD63A8315, 0xBC9B76F1926B8BE4],
    [0x3FFDD321F301B460, 0x3C92DA5778F018C3],
    [0x3FFDE7D5641C0658, 0xBC9CA5528E79BA8F],
    [0x3FFDFC97337B9B5F, 0xBC91A5CD4F184B5C],
    [0x3FFE11676B197D17, 0xBC72B529BD5C7F44],
    [0x3FFE264614F5A129, 0xBC97B627817A1496],
    [0x3FFE3B333B16EE12, 0xBC99F4A431FDC68B],
    [0x3FFE502EE78B3FF6, 0x3C839E8980A9CC8F],
    [0x3FFE653924676D76, 0xBC863FF87522B735],
    [0x3FFE7A51FBC74C83, 0x3C92D522CA0C8DE2],
    [0x3FFE8F7977CDB740, 0xBC91089480B054B1],
    [0x3FFEA4AFA2A490DA, 0xBC9E9C23179C2893],
    [0x3FFEB9F4867CCA6E, 0x3C94832F2293E4F2],
    [0x3FFECF482D8E67F1, 0xBC9C93F3B411AD8C],
    [0x3FFEE4AAA2188510, 0x3C91C68DA487568D],
    [0x3FFEFA1BEE615A27, 0x3C9DC7F486A4B6B0],
    [0x3FFF0F9C1CB6412A, 0xBC93220065181D45],
    [0x3FFF252B376BBA97, 0x3C93A1A5BF0D8E43],
    [0x3FFF3AC948DD7274, 0xBC795A5A3ED837DE],
    [0x3FFF50765B6E4540, 0x3C99D3E12DD8A18B],
    [0x3FFF6632798844F8, 0x3C9FA37B3539343E],
    [0x3FFF7BFDAD9CBE14, 0xBC9DBB12D006350A],
    [0x3FFF91D802243C89, 0xBC612EA8A779F689],
    [0x3FFFA7C1819E90D8, 0x3C874853F3A5931E],
    [0x3FFFBDBA3692D514, 0xBC79677315098EB6],
    [0x3FFFD3C22B8F71F1, 0x3C62EB74966579E7],
    [0x3FFFE9D96B2A23D9, 0x3C74A6037442FDE3],
];

/// For i = 90..=182: inv = 128/i rounded to a double, and -ln(inv) as (hi, lo)
/// bit patterns from 70-digit decimal evaluation of that exact double.
static LN_T: [[u64; 3]; 93] = [
    [0x3FF6C16C16C16C17, 0xBFD68AC83E9C6A15, 0x3C6ACD8A9145FF44],
    [0x3FF6816816816817, 0xBFD5D5BDDF595F31, 0xBC4D5F75B9A23AE4],
    [0x3FF642C8590B2164, 0xBFD522AE0738A3D7, 0xBC73840B263ACB43],
    [0x3FF6058160581606, 0xBFD4718DC271C41C, 0xBC7D8FB4C14C56EE],
    [0x3FF5C9882B931057, 0xBFD3C25277333183, 0xBC7152D81AF5713A],
    [0x3FF58ED2308158ED, 0xBFD314F1E1D35CE3, 0xBC722966F61A3C23],
    [0x3FF5555555555555, 0xBFD269621134DB91, 0xBC7E0EFADD9DB02A],
    [0x3FF51D07EAE2F815, 0xBFD1BF99635A6B95, 0x3C7E9575C2124912],
    [0x3FF4E5E0A72F0539, 0xBFD1178E8227E47A, 0xBC7B8CE2D07F1CB7],
    [0x3FF4AFD6A052BF5B, 0xBFD07138604D5864, 0x3C324E912B16EC8B],
    [0x3FF47AE147AE147B, 0xBFCF991C6CB3B37A, 0xBC5ECCA0CDF30143],
    [0x3FF446F86562D9FB, 0xBFCE530EFFE71013, 0x3C6F7627EF82F3F0],
    [0x3FF4141414141414, 0xBFCD1037F2655E7B, 0x3C53F3ADB7B71CBC],
    [0x3FF3E22CBCE4A902, 0xBFCBD087383BD8AA, 0x3C41165504AD749E],
    [0x3FF3B13B13B13B14, 0xBFCA93ED3C8AD9E5, 0xBC6BCAFA9DE97202],
    [0x3FF3813813813814, 0xBFC95A5ADCF70182, 0xBC68A16283FDBD1C],
    [0x3FF3521CFB2B78C1, 0xBFC823C16551A3C0, 0xBC66DCD318F4187E],
    [0x3FF323E34A2B10BF, 0xBFC6F0128B756AB9, 0x3C437967087859B9],
    [0x3FF2F684BDA12F68, 0xBFC5BF406B543DB0, 0x3C21F5B44C0DF7F7],
    [0x3FF2C9FB4D812CA0, 0xBFC4913D8333B563, 0x3C50D5604930F137],
    [0x3FF29E4129E4129E, 0xBFC365FCB0159014, 0xBC6BEA08D2DCA256],
    [0x3FF27350B8812735, 0xBFC23D712A49C201, 0xBC651C7E9EFAE297],
    [0x3FF2492492492492, 0xBFC1178E8227E47A, 0x3C50E63A5F01C693],
    [0x3FF21FB78121FB78, 0xBFBFE89139DBD565, 0x3C5AC9F4215F9394],
    [0x3FF1F7047DC11F70, 0xBFBDA7276384469E, 0xBC5401FA71733017],
    [0x3FF1CF06ADA2811D, 0xBFBB6AC88DAD5B1D, 0x3C5002BF768E52D0],
    [0x3FF1A7B9611A7B96, 0xBFB9335E5D594988, 0x3C5478A85704CCB7],
    [0x3FF1811811811812, 0xBFB700D30AEAC0E8, 0xBC4A36A677B4C8B2],
    [0x3FF15B1E5F75270D, 0xBFB4D3115D207EAC, 0xBC3DA7D0B1E10B2F],
    [0x3FF135C81135C811, 0xBFB2AA04A44717A1, 0xBC5AEA2C72D05C08],
    [0x3FF1111111111111, 0xBFB08598B59E3A06, 0x3C5DD7009902BF32],
    [0x3FF0ECF56BE69C90, 0xBFACCB73CDDDB2D0, 0x3C4E48FB0500EFD5],
    [0x3FF0C9714FBCDA3B, 0xBFA894AA149FB34B, 0x3C42BA0B44CFAEE5],
    [0x3FF0A6810A6810A7, 0xBFA466AED42DE3F9, 0x3C39BADEFE942718],
    [0x3FF0842108421084, 0xBFA0415D89E74440, 0xBC4C05CF1D753621],
    [0x3FF0624DD2F1A9FC, 0xBF98492528C8CAC5, 0x3C3D192D0619FA68],
    [0x3FF0410410410410, 0xBF90205658935837, 0xBC327C8E8416E717],
    [0x3FF0204081020408, 0xBF8010157588DE69, 0xBC146662D417CECE],
    [0x3FF0000000000000, 0x0000000000000000, 0x0000000000000000],
    [0x3FEFC07F01FC07F0, 0x3F7FE02A6B106799, 0xBBCE44B7E3711E7F],
    [0x3FEF81F81F81F820, 0x3F8FC0A8B0FC03C4, 0xBC183092C5964281],
    [0x3FEF44659E4A4271, 0x3F97B91B07D5B126, 0xBC16D80AB38E9430],
    [0x3FEF07C1F07C1F08, 0x3F9F829B0E7832F8, 0x3C333E3F04F1EF25],
    [0x3FEECC07B301ECC0, 0x3FA39E87B9FEBD68, 0xBC45BFA937F551B7],
    [0x3FEE9131ABF0B767, 0x3FA77458F632DCFF, 0x3C08D3CA87B92968],
    [0x3FEE573AC901E574, 0x3FAB42DD711971B9, 0x3C40A34531F67DB5],
    [0x3FEE1E1E1E1E1E1E, 0x3FAF0A30C01162A8, 0x3C485F325C5BBACD],
    [0x3FEDE5D6E3F8868A, 0x3FB16536EEA37AE3, 0x3C52189705CF74CA],
    [0x3FEDAE6076B981DB, 0x3FB341D7961BD1D0, 0xBC53599F227BECBB],
    [0x3FED77B654B82C34, 0x3FB51B073F06183C, 0xBC55B61C65E5741A],
    [0x3FED41D41D41D41D, 0x3FB6F0D28AE56B4E, 0xBC420DB323097324],
    [0x3FED0CB58F6EC074, 0x3FB8C345D6319B23, 0xBC5294D2F5668495],
    [0x3FECD85689039B0B, 0x3FBA926D3A4AD562, 0xBC4D7A16EAB1E2AD],
    [0x3FECA4B3055EE191, 0x3FBC5E548F5BC743, 0x3C42EB0BF7C0B0D9],
    [0x3FEC71C71C71C71C, 0x3FBE27076E2AF2EA, 0xBC361578001E015A],
    [0x3FEC3F8F01C3F8F0, 0x3FBFEC9131DBEABC, 0xBC55746B9981B36C],
    [0x3FEC0E070381C0E0, 0x3FC0D77E7CD08E5B, 0x3C69A5DC5E9030AD],
    [0x3FEBDD2B899406F7, 0x3FC1B72AD52F67A2, 0xBC6FBE7EE5C69946],
    [0x3FEBACF914C1BAD0, 0x3FC29552F81FF521, 0x3C6301771C407DC0],
    [0x3FEB7D6C3DDA338B, 0x3FC371FC201E8F75, 0x3C1E6CB62AF18A02],
    [0x3FEB4E81B4E81B4F, 0x3FC44D2B6CCB7D1C, 0x3C47D3D950F87E23],
    [0x3FEB2036406C80D9, 0x3FC526E5E3A1B438, 0xBC6546FF8A470D3A],
    [0x3FEAF286BCA1AF28, 0x3FC5FF3070A793D6, 0xBC5BC60EFAFC6F6C],
    [0x3FEAC5701AC5701B, 0x3FC6D60FE719D21B, 0x3C6D551D97132E87],
    [0x3FEA98EF606A63BE, 0x3FC7AB890210D907, 0xBC61072534A57E7D],
    [0x3FEA6D01A6D01A6D, 0x3FC87FA06520C911, 0xBC69F7FDBFA08D9A],
    [0x3FEA41A41A41A41A, 0x3FC9525A9CF456B6, 0xBC626FB3E2B1D1DA],
    [0x3FEA16D3F97A4B02, 0x3FCA23BC1FE2B561, 0x3C624DC46C1EA664],
    [0x3FE9EC8E951033D9, 0x3FCAF3C94E80BFF3, 0x3C6A3398064DF33E],
    [0x3FE9C2D14EE4A102, 0x3FCBC286742D8CD4, 0x3C5CFCE744870F57],
    [0x3FE999999999999A, 0x3FCC8FF7C79A9A20, 0xBC64F689F8434011],
    [0x3FE970E4F80CB872, 0x3FCD5C216B4FBB94, 0xBC5A37794D03657D],
    [0x3FE948B0FCD6E9E0, 0x3FCE27076E2AF2E8, 0xBC461578001E015E],
    [0x3FE920FB49D0E229, 0x3FCEF0ADCBDC5935, 0x3C6E8637950DC20D],
    [0x3FE8F9C18F9C18FA, 0x3FCFB9186D5E3E29, 0x3C6355519B0DE535],
    [0x3FE8D3018D3018D3, 0x3FD0402594B4D041, 0xBC608EC217A5022D],
    [0x3FE8ACB90F6BF3AA, 0x3FD0A324E27390E2, 0x3C7BDCFDE8061C03],
    [0x3FE886E5F0ABB04A, 0x3FD1058BF9AE4AD4, 0x3C03F415699663EC],
    [0x3FE8618618618618, 0x3FD1675CABABA60F, 0x3C2CE63EAB883727],
    [0x3FE83C977AB2BEDD, 0x3FD1C898C16999FB, 0x3C79F1A39D500E3C],
    [0x3FE8181818181818, 0x3FD22941FBCF7966, 0xBC5DBD7AC258A2BD],
    [0x3FE7F405FD017F40, 0x3FD2895A13DE86A4, 0x3C77AD24C13F040F],
    [0x3FE7D05F417D05F4, 0x3FD2E8E2BAE11D31, 0xBC61E99B72BD7BF2],
    [0x3FE7AD2208E0ECC3, 0x3FD347DD9A987D56, 0xBC716EA62C048CFB],
    [0x3FE78A4C8178A4C8, 0x3FD3A64C556945EA, 0x3C3CBCD735D03424],
    [0x3FE767DCE434A9B1, 0x3FD404308686A7E4, 0xBC6F79F6C1059CDB],
    [0x3FE745D1745D1746, 0x3FD4618BC21C5EC2, 0xBC27A42642661C62],
    [0x3FE724287F46DEBC, 0x3FD4BE5F957778A1, 0xBC54B366B609027A],
    [0x3FE702E05C0B8170, 0x3FD51AAD872DF82E, 0xBC7D8DB0A7CC1543],
    [0x3FE6E1F76B4337C7, 0x3FD5767717455A6C, 0xBC6FB2A49AF933E8],
    [0x3FE6C16C16C16C17, 0x3FD5D1BDBF5809CA, 0xBC77DC9C7C23801F],
    [0x3FE6A13CD1537290, 0x3FD62C82F2B9C796, 0xBC5090A0DD59FE35],
    [0x3FE6816816816817, 0x3FD686C81E9B14AD, 0x3C7710AF840538E3],
];

// ----- fast paths for exp, ln, tan, pow and the hyperbolics (Ziv) ---------
//
// Same contract as above: a double-precision evaluation with error-free steps
// and a stated bound; when the bound straddles a rounding boundary the
// double-double route decides. The relative error of every (hi, lo) below was
// audited against the double-double route in `fast_paths_audit`.

/// ln(2)/256 split for Cody-Waite reduction: E0 has 34 significant bits, so
/// k * E0 is exact for |k| < 2^19; the rest of ln(2)/256 below E1 is ~5e-30.
const EXP_E0: f64 = f64::from_bits(0x3F66_2E42_FEF8_0000);
const EXP_E1: f64 = f64::from_bits(0x3D31_CF79_ABC9_E3B4);
const EXP_INV: f64 = f64::from_bits(0x4077_1547_652B_82FE); // 256/ln(2)

/// exp(xh + xl) for |xh| <= 708.3 as (hi, lo, n): the value is (hi + lo) 2^n,
/// hi in [~0.99, ~2.01), relative error of (hi, lo) below 2^-66.
#[inline(always)]
fn exp_fast(xh: f64, xl: f64) -> (f64, f64, i32) {
    const SHIFT: f64 = 6_755_399_441_055_744.0; // 1.5 * 2^52
    let kf = (xh * EXP_INV + SHIFT) - SHIFT;
    let k = kf as i64;
    // xh - kf E0 is exact (Sterbenz); |r| <= ln(2)/512 + tiny.
    let r = two_sum(xh - kf * EXP_E0, xl - kf * EXP_E1);
    let (rh, rl) = (r.hi, r.lo);
    // exp(rh) - 1 - rh; the omitted r^6/720 is below 2^-66.
    let p = rh * rh * (0.5 + rh * (1.0 / 6.0 + rh * (1.0 / 24.0 + rh * (1.0 / 120.0))));
    let (th, tl) = table(&EXP2_T, (k & 255) as usize);
    // T (1 + q), q = rh + rl + p (+ rh rl, far below the bound).
    let m = two_prod_unscaled(th, rh);
    let h = fast_two_sum(th, m.hi);
    let lo = h.lo + m.lo + tl + th * (rl + p) + tl * (rh + p);
    (h.hi, lo, (k >> 8) as i32)
}

/// ln(2) split so that e * LN2_A is exact for |e| < 2^11; the rest below
/// LN2_B is ~2e-31.
const LN2_A: f64 = f64::from_bits(0x3FE6_2E42_FEFA_3800);
const LN2_B: f64 = f64::from_bits(0x3D2E_F357_93C7_6730);

/// ln(x) for a positive normal x as (hi, lo), relative error below 2^-67:
/// x = 2^e m, m inv_i = 1 + r with inv_i ~ 128/i, ln x = e ln2 - ln(inv_i) + ln1p(r).
#[inline(always)]
fn ln_fast(x: f64) -> (f64, f64) {
    // Branch-free split x = 2^e m with m in [sqrt(1/2), sqrt(2)).
    let bits = x.to_bits();
    let k = (bits.wrapping_sub(0x3FE6_A09E_667F_3BCD) as i64) >> 52;
    let m = f64::from_bits(bits.wrapping_sub((k as u64) << 52));
    let e = k;
    let i = (m * 128.0 + 0.5) as usize;
    let [inv, lh, ll] = LN_T[i - 90].map(f64::from_bits);
    // m inv = 1 + rh + rl exactly (Dekker; P.hi - 1 is exact by Sterbenz).
    let pr = two_prod_unscaled(m, inv);
    let (rh, rl) = (pr.hi - 1.0, pr.lo);
    // ln1p(r) = r - r^2/2 + r^3 (1/3 - r/4 + ...), |r| < 2^-7.4; terms past
    // r^10 are below 2^-80. rl (up to 2^-54) enters through the derivative
    // 1 - r + r^2; its square is far below the bound.
    let sq = two_prod_unscaled(rh, rh);
    let t = rh
        * sq.hi
        * (1.0 / 3.0
            + rh * (-0.25
                + rh * (0.2
                    + rh * (-1.0 / 6.0
                        + rh * (1.0 / 7.0 + rh * (-0.125 + rh * (1.0 / 9.0 + rh * -0.1)))))));
    let ef = e as f64;
    let s = two_sum(ef * LN2_A, lh);
    let s2 = two_sum(s.hi, rh);
    let s3 = two_sum(s2.hi, -0.5 * sq.hi);
    let lo = s.lo + s2.lo + s3.lo + ll + ef * LN2_B + rl - 0.5 * sq.lo + rl * (sq.hi - rh) + t;
    let f = fast_two_sum(s3.hi, lo);
    (f.hi, f.lo)
}

/// Relative bound used for ln_fast results (the audit measures below 2^-70).
const LN_ERR: f64 = 6.776_263_578_034_403e-21; // 2^-67
/// Absolute bound for ln_fast results: the rounding of the r^3 polynomial
/// (|r^3/3| < 2^-23) dominates; the audit measures 2^-75.
const LN_ABS: f64 = 1.058_791_184_067_875_4e-22; // 2^-73

/// The correctly rounded exp(x) when the fast path decides, else None.
// `!(a <= b)` is deliberate: it also rejects NaN.
#[allow(clippy::neg_cmp_op_on_partial_ord)]
#[inline(always)]
fn exp_try(x: f64) -> Option<f64> {
    if !(x.abs() <= 708.0) {
        return None;
    }
    let (h, l, n) = exp_fast(x, 0.0);
    ziv(h, l, h * FAST_ERR).map(|v| v * pow2(n))
}

#[inline(always)]
fn ln_try(x: f64) -> Option<f64> {
    if !(f64::MIN_POSITIVE..=f64::MAX).contains(&x) {
        return None;
    }
    let (h, l) = ln_fast(x);
    ziv(h, l, h.abs() * LN_ERR)
}

#[inline(always)]
fn tan_try(x: f64) -> Option<f64> {
    let (q, r) = reduce_fast(x)?;
    // sin_cos_fast's (hi, lo) are not normalised.
    let s = sin_cos_fast(r, false);
    let c = sin_cos_fast(r, true);
    let Dd { hi: sh, lo: sl } = fast_two_sum(s.0, s.1);
    let Dd { hi: ch, lo: cl } = fast_two_sum(c.0, c.1);
    let (nh, nl, dh, dl) = if q & 1 == 0 {
        (sh, sl, ch, cl)
    } else {
        (-ch, -cl, sh, sl)
    };
    if nh == 0.0 {
        return None;
    }
    let qh = nh / dh;
    let p = two_prod(qh, dh);
    let ql = (((nh - p.hi) - p.lo) + nl - qh * dl) / dh;
    ziv(qh, ql, qh.abs() * (3.0 * FAST_ERR))
}

/// (exp(a), exp(-a)) as DD values for 0 <= a <= 708 through the fast kernel
/// (two independent evaluations rather than a double-double division).
#[inline(always)]
fn exp_pair(a: f64) -> (Dd, Dd) {
    let (h, l, n) = exp_fast(a, 0.0);
    let (h2, l2, n2) = exp_fast(-a, 0.0);
    (
        fast_two_sum(h, l).scale(pow2(n)),
        fast_two_sum(h2, l2).scale(pow2(n2)),
    )
}

// `!(a <= b)` is deliberate: it also rejects NaN.
#[allow(clippy::neg_cmp_op_on_partial_ord)]
#[inline(always)]
fn cosh_try(ax: f64) -> Option<f64> {
    if !(ax <= 708.0) {
        return None;
    }
    let (e, f) = exp_pair(ax);
    let v = e.add(f).scale(0.5);
    ziv(v.hi, v.lo, v.hi * (2.0 * FAST_ERR))
}

#[inline(always)]
fn sinh_try(ax: f64) -> Option<f64> {
    // Below 0.35 the subtraction cancels; the double-double route decides.
    if !(0.35..=708.0).contains(&ax) {
        return None;
    }
    let (e, f) = exp_pair(ax);
    let v = e.sub(f).scale(0.5);
    ziv(v.hi, v.lo, v.hi * (6.0 * FAST_ERR))
}

#[inline(always)]
fn tanh_try(ax: f64) -> Option<f64> {
    if !(0.35..=22.0).contains(&ax) {
        return None;
    }
    let (e, f) = exp_pair(ax);
    let (num, den) = (e.sub(f), e.add(f));
    let qh = num.hi / den.hi;
    let p = two_prod_unscaled(qh, den.hi);
    let ql = (((num.hi - p.hi) - p.lo) + num.lo - qh * den.lo) / den.hi;
    ziv(qh, ql, qh * (10.0 * FAST_ERR))
}

/// x^y for x > 0 normal and finite y through ln_fast and exp_fast, when the
/// product y ln x stays within the normal exp range.
// `!(a <= b)` is deliberate: it also rejects NaN.
#[allow(clippy::neg_cmp_op_on_partial_ord)]
#[inline(always)]
fn pow_try(x: f64, y: f64) -> Option<f64> {
    if !((f64::MIN_POSITIVE..=f64::MAX).contains(&x) && y.abs() <= 1.0e300) {
        return None;
    }
    let (lh, ll) = ln_fast(x);
    let t = two_prod(y, lh);
    let th = t.hi;
    if !(th.abs() <= 708.0) {
        return None;
    }
    let tl = t.lo + y * ll;
    let (h, l, n) = exp_fast(th, tl);
    // Relative error: the argument error |y| err(ln x) plus its roundings
    // (below |t| 2^-100), and exp's own.
    let eln = (lh.abs() * LN_ERR).min(LN_ABS);
    let err = h * (y.abs() * eln + th.abs() * 1.0e-30 + FAST_ERR);
    ziv(h, l, err).map(|v| v * pow2(n))
}

// ----- hyperbolic ----------------------------------------------------------

pub(crate) fn sinh(x: f64) -> f64 {
    let ax = x.abs();
    if !x.is_finite() || ax < 1.0e-9 {
        return x;
    }
    if let Some(v) = sinh_try(ax) {
        return v.copysign(x);
    }
    let r = if ax > 709.0 {
        exp_finish(Dd::from(ax).sub(LN2))
    } else {
        let p = expm1_dd(Dd::from(ax));
        p.add(p.div(p.add_f(1.0))).scale(0.5).round()
    };
    r.copysign(x)
}

pub(crate) fn cosh(x: f64) -> f64 {
    let ax = x.abs();
    if !x.is_finite() {
        return ax;
    }
    if ax < 1.0e-9 {
        return 1.0;
    }
    if let Some(v) = cosh_try(ax) {
        return v;
    }
    if ax > 709.0 {
        return exp_finish(Dd::from(ax).sub(LN2));
    }
    let e = exp_value(Dd::from(ax));
    e.add(Dd::from(1.0).div(e)).scale(0.5).round()
}

pub(crate) fn tanh(x: f64) -> f64 {
    let ax = x.abs();
    if x.is_nan() || ax < 1.0e-9 {
        return x;
    }
    if ax > 22.0 {
        return 1.0f64.copysign(x);
    }
    if let Some(v) = tanh_try(ax) {
        return v.copysign(x);
    }
    let p = expm1_dd(Dd::from(2.0 * ax));
    p.div(p.add_f(2.0)).round().copysign(x)
}

pub(crate) fn asinh(x: f64) -> f64 {
    let ax = x.abs();
    if !x.is_finite() || ax < 1.0e-9 {
        return x;
    }
    let r = if ax > 268_435_456.0 {
        ln_dd(Dd::from(ax)).add(LN2)
    } else {
        let s = two_prod(ax, ax).add_f(1.0).sqrt();
        ln_dd(s.add_f(ax))
    };
    r.round().copysign(x)
}

// ----- hypot ---------------------------------------------------------------

pub(crate) fn hypot(x: f64, y: f64) -> f64 {
    if x.is_infinite() || y.is_infinite() {
        return f64::INFINITY;
    }
    if x.is_nan() || y.is_nan() {
        return x + y;
    }
    let (mut a, mut b) = (x.abs(), y.abs());
    if a < b {
        core::mem::swap(&mut a, &mut b);
    }
    if b == 0.0 || b * 18_014_398_509_481_984.0 < a {
        return a;
    }
    // Scale so a is in [1, 2): exact, and b stays normal (ratio < 2^54).
    let mut off = 0;
    if a < 2.2250738585072014e-308 {
        a *= pow2(54);
        b *= pow2(54);
        off = -54;
    }
    let e = (((a.to_bits() >> 52) & 0x7ff) as i32 - 1023).clamp(-1022, 1022);
    let s = pow2(-e);
    let (a, b) = (a * s, b * s);
    let r = two_prod(a, a).add(two_prod(b, b)).sqrt().round();
    ldexp(r, e + off)
}

#[cfg(test)]
mod tests {
    use super::DetMath;

    fn eval(f: &str, a: f64, b: f64) -> f64 {
        match f {
            "sin" => a.dsin(),
            "cos" => a.dcos(),
            "tan" => a.dtan(),
            "asin" => a.dasin(),
            "acos" => a.dacos(),
            "atan" => a.datan(),
            "atan2" => a.datan2(b),
            "sinh" => a.dsinh(),
            "cosh" => a.dcosh(),
            "tanh" => a.dtanh(),
            "asinh" => a.dasinh(),
            "exp" => a.dexp(),
            "exp2" => a.dexp2(),
            "ln" => a.dln(),
            "ln_1p" => a.dln_1p(),
            "log10" => a.dlog10(),
            "pow" => a.dpowf(b),
            "hypot" => a.dhypot(b),
            _ => unreachable!(),
        }
    }

    /// Inputs on which the platform C library of the reference Linux host
    /// returns a value one ulp away from the correctly rounded result. The
    /// expected words were checked against a 70-digit decimal evaluation
    /// (700 digits for the huge trigonometric arguments).
    #[allow(clippy::unreadable_literal)]
    const CORRECTLY_ROUNDED: &[(&str, u64, u64, u64)] = &[
        (
            "sin",
            0xBFEEBE6A10879C04,
            0x0000000000000000,
            0xBFEA3A4F88D24DA9,
        ),
        (
            "cos",
            0xC05F1AC39040E35C,
            0x0000000000000000,
            0x3FD473D8CEE07D5B,
        ),
        (
            "cos",
            0x406AE94A893AD270,
            0x0000000000000000,
            0xBFB753FC82A21A97,
        ),
        (
            "cos",
            0xBFF68DA588EF2FC6,
            0x0000000000000000,
            0x3FC48BD3ED1A7F2B,
        ),
        (
            "tan",
            0x3FFB1A1118CC1CBC,
            0x0000000000000000,
            0xC0202B4A093D12B1,
        ),
        (
            "tan",
            0xBFE96EE1512BD48C,
            0x0000000000000000,
            0xBFF04DA11EEE1B1F,
        ),
        (
            "tan",
            0xBFB73428C7B8EC00,
            0x0000000000000000,
            0xBFB7447AEAE4C839,
        ),
        (
            "asin",
            0x3FE084087BB483C4,
            0x0000000000000000,
            0x3FE15A9DEE8B0041,
        ),
        (
            "asin",
            0x3FDAB7F306401E80,
            0x0000000000000000,
            0x3FDB900E196D704C,
        ),
        (
            "asin",
            0x3F96A5134CBBF980,
            0x0000000000000000,
            0x3F96A58C48E0DEB0,
        ),
        (
            "acos",
            0xBFE29A8E53626786,
            0x0000000000000000,
            0x40018795D31A4B87,
        ),
        (
            "atan2",
            0xC032081E450E03B8,
            0x404B9211A4C32115,
            0xBFD43A24BF38559A,
        ),
        (
            "atan2",
            0xC026BBCA3A6D3289,
            0x4057C71E8B429EE5,
            0xBFBE734207E71A33,
        ),
        (
            "atan2",
            0x403680ACD24AE1C6,
            0x4056397374E3F2DE,
            0x3FCFBBE8D9BBC364,
        ),
        (
            "asinh",
            0xC0474979004E4158,
            0x0000000000000000,
            0xC0122320D793F17C,
        ),
        (
            "asinh",
            0x40558F587C4E3167,
            0x0000000000000000,
            0x401499EB77B02610,
        ),
        (
            "asinh",
            0x40450ACEB2B89810,
            0x0000000000000000,
            0x4011BB5B7EC608AB,
        ),
        (
            "exp",
            0xC032761FF6F4E285,
            0x0000000000000000,
            0x3E449E10988CA934,
        ),
        (
            "exp",
            0x40325D7B4CA28605,
            0x0000000000000000,
            0x41968DE50A4172E8,
        ),
        (
            "exp2",
            0x404A6164EDF3DE01,
            0x0000000000000000,
            0x433B1CD4A8C0577C,
        ),
        (
            "exp2",
            0xC0394902B1050E48,
            0x0000000000000000,
            0x3E5A42988275BFF9,
        ),
        (
            "exp2",
            0x404184A065E818D5,
            0x0000000000000000,
            0x422067EAA594FF5B,
        ),
        (
            "ln",
            0x40301D205090AFBD,
            0x0000000000000000,
            0x40063CC5F5E98BF2,
        ),
        (
            "ln",
            0x40201D456C97B8E7,
            0x0000000000000000,
            0x4000B147A28F78EF,
        ),
        (
            "ln_1p",
            0xBFE26322CB186CED,
            0x0000000000000000,
            0xBFEB59F0AE8A6FE1,
        ),
        (
            "ln_1p",
            0x4005D38CF648C16A,
            0x0000000000000000,
            0x3FF50E23004D22BF,
        ),
        (
            "ln_1p",
            0x3FF9D068A02FDDA6,
            0x0000000000000000,
            0x3FEEBD9A27EF9F11,
        ),
        (
            "log10",
            0x3FF518779E2D9971,
            0x0000000000000000,
            0x3FBEBCFFA279CF6C,
        ),
        (
            "log10",
            0x3FEC3E6AF4F562B8,
            0x0000000000000000,
            0xBFABC39519B31122,
        ),
        (
            "log10",
            0x3FE0606CA2D9B239,
            0x0000000000000000,
            0xBFD29E82AA77C743,
        ),
        (
            "pow",
            0x3FE91F6198C74F16,
            0xC01E36F7197314F8,
            0x4018E12D4772C65B,
        ),
        (
            "hypot",
            0x40453FFC62B31D0E,
            0x403CABCF4DD4FE65,
            0x4049A22331D1F231,
        ),
        (
            "hypot",
            0xC03A8E2269408B14,
            0xC0383205A031940E,
            0x4041F6624A8C26F5,
        ),
        (
            "hypot",
            0x4049A93D8E511026,
            0xC0568B8A497DBAD2,
            0x4059F0BD05F35349,
        ),
        (
            "pow",
            0x3FBFFFFFFFFFFFFF,
            0xC008000000000000,
            0x4080000000000002,
        ),
        (
            "pow",
            0x3FBFFFFFFFFFFFFD,
            0xC008000000000000,
            0x4080000000000005,
        ),
        // Result near 2^-1019: scaling the double-double tail made it
        // subnormal and rounded it (70-digit check: ...449 is nearer).
        (
            "exp",
            0xC08613615592F908,
            0x0000000000000000,
            0x003CCB681E429421,
        ),
        (
            "exp",
            0x3CA0000000000000,
            0x0000000000000000,
            0x3FF0000000000001,
        ),
        (
            "tan",
            0x4987B76F0B8E8E1D,
            0x0000000000000000,
            0xBFDCCA6F169DE0D5,
        ),
        (
            "tan",
            0x44870AA9A096E8C7,
            0x0000000000000000,
            0xBFCC389AC16C154B,
        ),
        (
            "tan",
            0xC23E130DB302763E,
            0x0000000000000000,
            0xBFBA06CB68D4FF91,
        ),
    ];

    #[test]
    fn correctly_rounded_where_the_platform_library_is_not() {
        for &(f, a, b, want) in CORRECTLY_ROUNDED {
            let got = eval(f, f64::from_bits(a), f64::from_bits(b));
            assert_eq!(got.to_bits(), want, "{f}({a:#x}, {b:#x})");
        }
    }

    #[test]
    fn special_values() {
        let nan = f64::NAN;
        let inf = f64::INFINITY;
        assert_eq!((-0.0f64).dsin().to_bits(), (-0.0f64).to_bits());
        assert_eq!((-0.0f64).dtan().to_bits(), (-0.0f64).to_bits());
        assert_eq!(0.0f64.dcos(), 1.0);
        assert_eq!((-0.0f64).dsin_cos().1, 1.0);
        assert!(inf.dsin().is_nan() && nan.dcos().is_nan());
        assert_eq!(0.0f64.dexp(), 1.0);
        assert_eq!(1000.0f64.dexp(), inf);
        assert_eq!((-1000.0f64).dexp(), 0.0);
        assert_eq!(1.0f64.dln(), 0.0);
        assert_eq!(0.0f64.dln(), -inf);
        assert!((-1.0f64).dln().is_nan());
        assert_eq!(1000.0f64.dlog10(), 3.0);
        assert_eq!((-1.0f64).dln_1p(), -inf);
        assert_eq!(10.0f64.dexp2(), 1024.0);
        assert_eq!((-1074.0f64).dexp2(), f64::from_bits(1));
        assert_eq!(2.0f64.dpowf(0.5), 2.0f64.sqrt());
        assert_eq!((-2.0f64).dpowf(3.0), -8.0);
        assert_eq!((-2.0f64).dpowf(-2.0), 0.25);
        assert!((-8.0f64).dpowf(1.0 / 3.0).is_nan());
        assert_eq!(0.0f64.dpowf(-1.0), inf);
        assert_eq!(nan.dpowf(0.0), 1.0);
        assert_eq!(10.0f64.dpowf(400.0), inf);
        assert_eq!(10.0f64.dpowf(-400.0), 0.0);
        // The square is the IEEE product (glibc's pow is one ulp off here).
        assert_eq!(157.140_814_629_691_25f64.dpowf(2.0), 24_693.235_622_482_99);
        // Exact powers that land exactly on a rounding midpoint: 262141^3 is odd and
        // 54 bits long, so ties-to-even must round it down.
        assert_eq!(262_141.0f64.dpowf(3.0), 18_013_780_041_269_220.0);
        assert_eq!(262_143.0f64.dpowf(3.0), 262_143.0 * 262_143.0 * 262_143.0);
        assert_eq!(0.0f64.datan2(-1.0), core::f64::consts::PI);
        assert_eq!((-0.0f64).datan2(-1.0), -core::f64::consts::PI);
        assert_eq!(1.0e300f64.datan2(1.0e-300), core::f64::consts::FRAC_PI_2);
        assert_eq!(f64::MAX.datan(), core::f64::consts::FRAC_PI_2);
        assert_eq!(1.0f64.dasin(), core::f64::consts::FRAC_PI_2);
        assert_eq!((-1.0f64).dacos(), core::f64::consts::PI);
        assert!(1.5f64.dasin().is_nan());
        assert_eq!(inf.dhypot(nan), inf);
        assert_eq!(3.0f64.dhypot(4.0), 5.0);
        assert_eq!(f64::MAX.dhypot(1.0), f64::MAX);
        assert_eq!(1.0e-310f64.dhypot(1.0e-310), 1.0e-310f64 * 2.0f64.sqrt());
        assert_eq!(30.0f64.dtanh(), 1.0);
        assert_eq!(710.0f64.dsinh(), 710.0f64.dcosh());
        assert_eq!(800.0f64.dcosh(), inf);
        assert_eq!(f64::MAX.dasinh(), f64::from_bits(0x408633CE8FB9F87E));
    }

    /// Deterministic xorshift64* stream for the audits.
    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 >> 12;
            self.0 ^= self.0 << 25;
            self.0 ^= self.0 >> 27;
            self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
        }
        /// Uniform in [lo, hi).
        fn range(&mut self, lo: f64, hi: f64) -> f64 {
            lo + (hi - lo) * ((self.next() >> 11) as f64 * (1.0 / 9_007_199_254_740_992.0))
        }
        /// Log-uniform positive value in [2^lo, 2^hi).
        fn log(&mut self, lo: f64, hi: f64) -> f64 {
            let e = self.range(lo, hi);
            let i = e.floor();
            super::ldexp(1.0 + (e - i), i as i32).max(f64::MIN_POSITIVE)
        }
    }

    fn rel(a: super::Dd, b: super::Dd) -> f64 {
        (a.sub(b).hi / b.hi).abs()
    }

    fn tan_slow(x: f64) -> f64 {
        let (q, r) = super::reduce_pio2(x);
        let (s, c) = (super::sin_kernel(r), super::cos_kernel(r));
        if q & 1 == 0 {
            s.div(c).round()
        } else {
            c.div(s).neg().round()
        }
    }

    /// Every fast path must return exactly the double-double result (both are
    /// correctly rounded), and the fast kernels' measured error must sit well
    /// inside the bound their Ziv tests assume.
    #[test]
    fn fast_paths_audit() {
        use super::{exp_fast, ln_fast, Dd};
        let mut g = Rng(0x9E37_79B9_7F4A_7C15);
        let (mut e_exp, mut e_ln, mut e_ln_abs) = (0.0f64, 0.0f64, 0.0f64);
        let mut hits = [0usize; 7];
        let mut tanh_n = 0usize;
        for _ in 0..200_000 {
            // exp
            let x = g.range(-708.0, 708.0);
            let (h, l, n) = exp_fast(x, 0.0);
            let (m, k) = super::exp_dd(Dd::from(x));
            let fast = super::scale_exp(super::fast_two_sum(h, l), n - k);
            e_exp = e_exp.max(rel(fast, m));
            hits[0] += super::exp_try(x).is_some() as usize;
            assert_eq!(
                x.dexp().to_bits(),
                super::exp_finish(Dd::from(x)).to_bits(),
                "exp({x:e})"
            );
            // ln
            let x = g.log(-1020.0, 1020.0);
            let (h, l) = ln_fast(x);
            let want = super::ln_dd(Dd::from(x));
            if want.hi != 0.0 {
                e_ln = e_ln.max(rel(super::fast_two_sum(h, l), want));
            }
            e_ln_abs = e_ln_abs.max(super::fast_two_sum(h, l).sub(want).hi.abs());
            hits[1] += super::ln_try(x).is_some() as usize;
            assert_eq!(x.dln().to_bits(), want.round().to_bits(), "ln({x:e})");
            let x = g.range(0.5, 2.0);
            assert_eq!(
                x.dln().to_bits(),
                super::ln_dd(Dd::from(x)).round().to_bits(),
                "ln({x:e})"
            );
            // tan
            let x = g.range(-1.0e4, 1.0e4);
            hits[2] += super::tan_try(x).is_some() as usize;
            assert_eq!(x.dtan().to_bits(), tan_slow(x).to_bits(), "tan({x:e})");
            // pow
            let (x, y) = (g.log(-60.0, 60.0), g.range(-15.0, 15.0));
            hits[3] += super::pow_try(x, y).is_some() as usize;
            assert_eq!(
                x.dpowf(y).to_bits(),
                super::pow_slow(x, y).to_bits(),
                "pow({x:e}, {y:e})"
            );
            // hyperbolics
            let x = g.range(0.0, 30.0);
            let e = super::exp_value(Dd::from(x));
            let cosh = e.add(Dd::from(1.0).div(e)).scale(0.5).round();
            hits[4] += super::cosh_try(x).is_some() as usize;
            assert_eq!(x.dcosh().to_bits(), cosh.to_bits(), "cosh({x:e})");
            let p = super::expm1_dd(Dd::from(x));
            let sinh = p.add(p.div(p.add_f(1.0))).scale(0.5).round();
            hits[5] += super::sinh_try(x).is_some() as usize;
            assert_eq!(x.dsinh().to_bits(), sinh.to_bits(), "sinh({x:e})");
            if x <= 22.0 {
                let p = super::expm1_dd(Dd::from(2.0 * x));
                let tanh = p.div(p.add_f(2.0)).round();
                tanh_n += 1;
                hits[6] += super::tanh_try(x).is_some() as usize;
                assert_eq!(x.dtanh().to_bits(), tanh.to_bits(), "tanh({x:e})");
            }
        }
        // MEASURED: exp below 2^-66 against the bound 2^-62; ln below 2^-70
        // relative against 2^-67 and about 2^-75 absolute against 2^-73.
        assert!(e_exp < super::FAST_ERR / 16.0, "exp kernel error {e_exp:e}");
        assert!(e_ln < super::LN_ERR / 8.0, "ln kernel error {e_ln:e}");
        assert!(
            e_ln_abs < super::LN_ABS / 4.0,
            "ln kernel abs error {e_ln_abs:e}"
        );
        // The fast paths must actually decide almost every call.
        for (i, &h) in hits.iter().enumerate() {
            let n = if i == 6 { tanh_n } else { 200_000 };
            assert!(h * 100 > n * 95, "fast path {i} decided only {h} of {n}");
        }
    }

    /// Speed against the platform library (run with --ignored --nocapture).
    #[test]
    #[ignore]
    fn fast_paths_speed() {
        use std::hint::black_box;
        use std::time::Instant;
        type F = (&'static str, fn(f64) -> f64, fn(f64) -> f64, f64, f64);
        let cases: [F; 7] = [
            ("exp", |x| x.dexp(), f64::exp, -700.0, 700.0),
            ("ln", |x| x.dln(), f64::ln, 1.0e-300, 1.0e300),
            ("tan", |x| x.dtan(), f64::tan, -100.0, 100.0),
            (
                "pow",
                |x| x.dpowf(1.37),
                |x| x.powf(1.37),
                1.0e-100,
                1.0e100,
            ),
            ("sinh", |x| x.dsinh(), f64::sinh, -30.0, 30.0),
            ("cosh", |x| x.dcosh(), f64::cosh, -30.0, 30.0),
            ("tanh", |x| x.dtanh(), f64::tanh, -20.0, 20.0),
        ];
        let mut g = Rng(7);
        for (name, ours, plat, lo, hi) in cases {
            let xs: Vec<f64> = (0..1_000_000)
                .map(|_| {
                    if name == "ln" || name == "pow" {
                        g.log(-330.0, 330.0)
                    } else {
                        g.range(lo, hi)
                    }
                })
                .collect();
            let time = |f: fn(f64) -> f64| {
                let t = Instant::now();
                let mut s = 0.0;
                for &x in &xs {
                    s += f(black_box(x));
                }
                black_box(s);
                t.elapsed().as_secs_f64()
            };
            let (a, b) = (time(ours), time(plat));
            println!(
                "{name}: detmath {:.1} ns, platform {:.1} ns, ratio {:.2}",
                a * 1e3,
                b * 1e3,
                a / b
            );
        }
    }

    #[test]
    fn powi_matches_repeated_squaring() {
        let x = 1.1f64;
        assert_eq!(x.dpowi(2), x * x);
        assert_eq!(x.dpowi(3), x * (x * x));
        assert_eq!(x.dpowi(0), 1.0);
        assert_eq!(x.dpowi(-2), 1.0 / (x * x));
    }

    #[test]
    fn mul_add_is_fused() {
        // 0.1 * 10 - 1 is exactly 2^-54 when fused, 0 when rounded twice.
        assert_eq!(0.1f64.dmul_add(10.0, -1.0), 2f64.dpowi(-54));
    }
}
