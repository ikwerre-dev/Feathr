//! Elementary functions written without branches or library calls, so that
//! the compiler can turn a loop over sixteen lanes into vector code.
//!
//! All of them reduce the argument in `f64` and then sum a short series,
//! which is accurate to about one unit in the last place of an `f32`.

use std::f64::consts::{FRAC_PI_2, FRAC_PI_4, LN_2, PI};

/// Rounds to the nearest whole number, for |x| below 2^51.
#[inline(always)]
fn nearest(x: f64) -> f64 {
    const SHIFT: f64 = 6_755_399_441_055_744.0; // 1.5 * 2^52
    (x + SHIFT) - SHIFT
}

/// Largest whole number not above `x`.
#[inline(always)]
pub(crate) fn floor(x: f32) -> f32 {
    if cfg!(any(target_arch = "aarch64", target_feature = "sse4.1")) {
        x.floor()
    } else {
        const SHIFT: f32 = 8_388_608.0; // 2^23: larger floats are whole
        let size = x.abs();
        let whole = ((size + SHIFT) - SHIFT).copysign(x);
        let down = if whole > x { whole - 1.0 } else { whole };
        if size < SHIFT { down } else { x }
    }
}

#[inline(always)]
fn sine_f64(x: f64) -> f64 {
    // x = k * pi + r with |r| <= pi / 2; odd k flips the sign.
    let k = nearest(x * (1.0 / PI));
    let r = x - k * PI;
    let half = k * 0.5;
    let odd = (half - nearest(half)).abs() * 2.0;
    let sign = 1.0 - 2.0 * odd;
    let r2 = r * r;
    let series = 1.0 / 6_227_020_800.0;
    let series = -1.0 / 39_916_800.0 + r2 * series;
    let series = 1.0 / 362_880.0 + r2 * series;
    let series = -1.0 / 5_040.0 + r2 * series;
    let series = 1.0 / 120.0 + r2 * series;
    let series = -1.0 / 6.0 + r2 * series;
    sign * (r + r * r2 * series)
}

/// Sine of an angle in radians.
#[inline(always)]
pub(crate) fn sin(x: f32) -> f32 {
    sine_f64(f64::from(x)) as f32
}

/// Cosine of an angle in radians.
#[inline(always)]
pub(crate) fn cos(x: f32) -> f32 {
    sine_f64(f64::from(x) + FRAC_PI_2) as f32
}

/// Tangent of an angle in radians.
#[inline(always)]
pub(crate) fn tan(x: f32) -> f32 {
    let x = f64::from(x);
    (sine_f64(x) / sine_f64(x + FRAC_PI_2)) as f32
}

#[inline(always)]
fn atan2_f64(y: f64, x: f64) -> f64 {
    let (ay, ax) = (y.abs(), x.abs());
    let steep = ay > ax;
    let (small, big) = if steep { (ax, ay) } else { (ay, ax) };
    let big = if big == 0.0 { 1.0 } else { big };
    let t = small / big;
    // atan(t) = pi/4 + atan((t - 1) / (t + 1)) keeps the series short.
    let far = t > 0.414_213_562_373_095;
    let s = if far { (t - 1.0) / (t + 1.0) } else { t };
    let base = if far { FRAC_PI_4 } else { 0.0 };
    let s2 = s * s;
    let series = 1.0 / 17.0;
    let series = -1.0 / 15.0 + s2 * series;
    let series = 1.0 / 13.0 + s2 * series;
    let series = -1.0 / 11.0 + s2 * series;
    let series = 1.0 / 9.0 + s2 * series;
    let series = -1.0 / 7.0 + s2 * series;
    let series = 1.0 / 5.0 + s2 * series;
    let series = -1.0 / 3.0 + s2 * series;
    let angle = base + s + s * s2 * series;
    let angle = if steep { FRAC_PI_2 - angle } else { angle };
    let angle = if x < 0.0 { PI - angle } else { angle };
    if y < 0.0 { -angle } else { angle }
}

/// Angle of the point (`x`, `y`).
#[inline(always)]
pub(crate) fn atan2(y: f32, x: f32) -> f32 {
    atan2_f64(f64::from(y), f64::from(x)) as f32
}

/// Arc tangent.
#[inline(always)]
pub(crate) fn atan(x: f32) -> f32 {
    atan2_f64(f64::from(x), 1.0) as f32
}

/// Arc sine; not a number outside -1..1.
#[inline(always)]
pub(crate) fn asin(x: f32) -> f32 {
    let x = f64::from(x);
    let c = ((1.0 - x) * (1.0 + x)).sqrt();
    // The sum keeps the NaN of an argument out of range.
    (atan2_f64(x, c) + c * 0.0) as f32
}

/// Arc cosine; not a number outside -1..1.
#[inline(always)]
pub(crate) fn acos(x: f32) -> f32 {
    let x = f64::from(x);
    let c = ((1.0 - x) * (1.0 + x)).sqrt();
    (atan2_f64(c, x) + c * 0.0) as f32
}

#[inline(always)]
fn exp2_f64(x: f64) -> f64 {
    let x = if x > 1000.0 { 1000.0 } else { x };
    let x = if x < -1000.0 { -1000.0 } else { x };
    let k = nearest(x);
    let r = (x - k) * LN_2;
    let series = 1.0 / 40_320.0;
    let series = 1.0 / 5_040.0 + r * series;
    let series = 1.0 / 720.0 + r * series;
    let series = 1.0 / 120.0 + r * series;
    let series = 1.0 / 24.0 + r * series;
    let series = 1.0 / 6.0 + r * series;
    let series = 0.5 + r * series;
    let part = 1.0 + r + r * r * series;
    // Adding 2^52 leaves k + 1023 in the low bits, ready to be an exponent.
    let bits = (k + 1023.0 + 4_503_599_627_370_496.0).to_bits();
    part * f64::from_bits(bits << 52)
}

#[inline(always)]
fn log2_f64(x: f64) -> f64 {
    let bits = x.to_bits();
    // Split so that the mantissa lies in sqrt(1/2)..sqrt(2).
    const HALF_ROOT: u64 = 0x3FE6_A09E_667F_3BCD;
    let shifted = bits.wrapping_sub(HALF_ROOT);
    let mantissa = f64::from_bits((shifted & 0x000F_FFFF_FFFF_FFFF).wrapping_add(HALF_ROOT));
    // The exponent as a number, from the bits, without an integer conversion.
    let raised = (shifted >> 52).wrapping_add(1023) & 0x7FF;
    let exponent = f64::from_bits(raised | 0x4330_0000_0000_0000) - 4_503_599_627_370_496.0;
    let exponent = exponent - 1023.0;
    let s = (mantissa - 1.0) / (mantissa + 1.0);
    let s2 = s * s;
    let series = 1.0 / 11.0;
    let series = 1.0 / 9.0 + s2 * series;
    let series = 1.0 / 7.0 + s2 * series;
    let series = 1.0 / 5.0 + s2 * series;
    let series = 1.0 / 3.0 + s2 * series;
    let ln = 2.0 * (s + s * s2 * series);
    let value = exponent + ln * (1.0 / LN_2);
    let value = if x == f64::INFINITY { x } else { value };
    let value = if x == 0.0 { f64::NEG_INFINITY } else { value };
    // NaN and negative numbers have no logarithm.
    if x >= 0.0 { value } else { f64::NAN }
}

/// Two to the power of `x`.
#[inline(always)]
pub(crate) fn exp2(x: f32) -> f32 {
    exp2_f64(f64::from(x)) as f32
}

/// The natural exponential.
#[inline(always)]
pub(crate) fn exp(x: f32) -> f32 {
    exp2_f64(f64::from(x) * (1.0 / LN_2)) as f32
}

/// Logarithm to base two.
#[inline(always)]
pub(crate) fn log2(x: f32) -> f32 {
    log2_f64(f64::from(x)) as f32
}

/// The natural logarithm.
#[inline(always)]
pub(crate) fn ln(x: f32) -> f32 {
    (log2_f64(f64::from(x)) * LN_2) as f32
}

/// `x` to the power of `y`; not a number for a negative `x`, as on a GPU.
#[inline(always)]
pub(crate) fn pow(x: f32, y: f32) -> f32 {
    let power = exp2_f64(f64::from(y) * log2_f64(f64::from(x))) as f32;
    // 0 * infinity is not a number, but anything to the power 0 is 1.
    if y == 0.0 { 1.0 } else { power }
}

/// `x - y * floor(x / y)`.
#[inline(always)]
pub(crate) fn modulo(x: f32, y: f32) -> f32 {
    x - y * floor(x / y)
}

/// Half-precision bits to a float.
pub(crate) fn half_to_f32(bits: u16) -> f32 {
    let sign = if bits & 0x8000 != 0 { -1.0 } else { 1.0 };
    let exponent = i32::from((bits >> 10) & 31);
    let mantissa = f32::from(bits & 1023);
    let size = match exponent {
        0 => mantissa * 2f32.powi(-24),
        31 if mantissa == 0.0 => f32::INFINITY,
        31 => f32::NAN,
        _ => (1.0 + mantissa / 1024.0) * 2f32.powi(exponent - 15),
    };
    sign * size
}

/// A color channel from the sRGB curve to linear light.
pub(crate) fn srgb_to_linear(v: f32) -> f32 {
    if v <= 0.040_45 {
        v / 12.92
    } else {
        ((v + 0.055) / 1.055).powf(2.4)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(got: f32, want: f32, what: &str, x: f32) {
        let scale = want.abs().max(1.0);
        assert!(
            (got - want).abs() <= 3e-7 * scale,
            "{what}({x}) = {got}, not {want}"
        );
    }

    #[test]
    fn functions_match_the_standard_library() {
        for i in -4000..=4000 {
            let x = i as f32 * 0.0123;
            close(sin(x), x.sin(), "sin", x);
            close(cos(x), x.cos(), "cos", x);
            close(atan(x), x.atan(), "atan", x);
            close(atan2(x, -0.7), x.atan2(-0.7), "atan2", x);
            assert_eq!(floor(x), x.floor());
            let unit = i as f32 / 4000.0;
            close(asin(unit), unit.asin(), "asin", unit);
            close(acos(unit), unit.acos(), "acos", unit);
            let size = (i + 4001) as f32 * 0.01;
            close(ln(size), size.ln(), "ln", size);
            close(log2(size), size.log2(), "log2", size);
            close(pow(size, 0.45), size.powf(0.45), "pow", size);
            close(exp(x * 0.2), (x * 0.2).exp(), "exp", x * 0.2);
        }
    }

    #[test]
    fn edge_values_behave() {
        assert_eq!(pow(0.0, 2.0), 0.0);
        assert_eq!(pow(3.0, 0.0), 1.0);
        assert_eq!(exp2(3.0), 8.0);
        assert_eq!(exp(1000.0), f32::INFINITY);
        assert_eq!(exp(-1000.0), 0.0);
        assert!(ln(-1.0).is_nan());
        assert_eq!(ln(0.0), f32::NEG_INFINITY);
        assert!(asin(1.5).is_nan());
        assert_eq!(atan2(0.0, 0.0), 0.0);
        assert_eq!(half_to_f32(0x3C00), 1.0);
        assert_eq!(half_to_f32(0xC000), -2.0);
        assert!((sin(100_000.0) - 100_000f32.sin()).abs() < 1e-5);
    }
}
