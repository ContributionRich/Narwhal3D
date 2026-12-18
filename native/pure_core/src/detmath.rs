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
//! `tests/detmath_lint.rs` fails if a direct `.sin(` / `.powf(` / ... call
//! appears anywhere in this crate's sources outside this file.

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
    if (-1021..=1022).contains(&k) {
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
    let (m, k) = frexp_sqrt2(ax);
    let lm = ln_dd(Dd::from(m));
    let est = (k as f64 * LN2.hi + lm.hi) * y;
    if est.abs() > 2000.0 {
        return sign * if est > 0.0 { f64::INFINITY } else { 0.0 };
    }
    let ky = two_prod(k as f64, y);
    let whole = ky.hi.round();
    let frac = two_sum(ky.hi - whole, ky.lo);
    let u = LN2.mul(frac).add(lm.mul_f(y));
    sign * exp_scaled(u, whole as i32)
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

// ----- hyperbolic ----------------------------------------------------------

pub(crate) fn sinh(x: f64) -> f64 {
    let ax = x.abs();
    if !x.is_finite() || ax < 1.0e-9 {
        return x;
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
