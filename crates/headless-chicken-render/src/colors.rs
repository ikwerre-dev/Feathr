//! Rewrites `oklch()`, `oklab()`, `lch()` and `lab()` colors as `rgba()`.
//!
//! The style engine understands them, but the SVG renderer does not: an icon
//! drawn with `currentColor` disappears when the text color is one of these,
//! which is the case on every site built with Tailwind 4.

use std::borrow::Cow;

const FUNCTIONS: [&str; 4] = ["oklch(", "oklab(", "lch(", "lab("];

/// Rewrites every literal color in a stylesheet. Colors that depend on
/// variables or calculations are left alone.
pub(crate) fn plain_colors(css: &str) -> Cow<'_, str> {
    if !css.contains("lch(") && !css.contains("lab(") {
        return Cow::Borrowed(css);
    }
    let mut out = String::with_capacity(css.len());
    let mut rest = css;
    while let Some(open) = rest.find('(') {
        let head = &rest[..=open];
        let found = FUNCTIONS.iter().find(|f| {
            head.strip_suffix(**f).is_some_and(|before| {
                !before.ends_with(|c: char| c.is_ascii_alphanumeric() || c == '-' || c == '_')
            })
        });
        let color = found.and_then(|name| {
            let args = &rest[open + 1..];
            let end = args.find(')')?;
            Some((name, to_rgba(name, &args[..end])?, open + end + 2))
        });
        match color {
            Some((name, rgba, end)) => {
                out.push_str(&head[..head.len() - name.len()]);
                out.push_str(&rgba);
                rest = &rest[end..];
            }
            None => {
                out.push_str(head);
                rest = &rest[open + 1..];
            }
        }
    }
    out.push_str(rest);
    Cow::Owned(out)
}

/// Applies [`plain_colors`] to the `<style>` blocks of a page.
pub(crate) fn plain_style_blocks(html: &str) -> Cow<'_, str> {
    if !html.contains("lch(") && !html.contains("lab(") {
        return Cow::Borrowed(html);
    }
    let mut out = String::with_capacity(html.len());
    let mut rest = html;
    while let Some(start) = rest.find("<style") {
        let end = rest[start..]
            .find("</style")
            .map_or(rest.len(), |i| start + i);
        out.push_str(&rest[..start]);
        out.push_str(&plain_colors(&rest[start..end]));
        rest = &rest[end..];
    }
    out.push_str(rest);
    Cow::Owned(out)
}

fn to_rgba(function: &str, args: &str) -> Option<String> {
    let (channels, alpha) = match args.split_once('/') {
        Some((channels, alpha)) => (channels, number(alpha.trim(), 1.0)?),
        None => (args, 1.0),
    };
    let mut parts = channels.split_ascii_whitespace();
    let (a, b, c) = (parts.next()?, parts.next()?, parts.next()?);
    if parts.next().is_some() {
        return None;
    }
    let ok = function.starts_with("ok");
    let lightness = number(a, if ok { 1.0 } else { 100.0 })?;
    let (x, y) = if function.contains("lch") {
        let chroma = number(b, if ok { 0.4 } else { 150.0 })?;
        let hue = number(c.strip_suffix("deg").unwrap_or(c), 360.0)?.to_radians();
        (chroma * hue.cos(), chroma * hue.sin())
    } else {
        let full = if ok { 0.4 } else { 125.0 };
        (number(b, full)?, number(c, full)?)
    };
    let linear = if ok {
        oklab_to_linear(lightness, x, y)
    } else {
        lab_to_linear(lightness, x, y)
    };
    let [r, g, b] = linear.map(|v| (encode(v).clamp(0.0, 1.0) * 255.0).round() as u8);
    Some(format!("rgba({r},{g},{b},{})", alpha.clamp(0.0, 1.0)))
}

/// A number, a percentage of `full`, or `none`.
fn number(text: &str, full: f64) -> Option<f64> {
    if text == "none" {
        return Some(0.0);
    }
    let value = match text.strip_suffix('%') {
        Some(percent) => percent.parse::<f64>().ok()? / 100.0 * full,
        None => text.parse::<f64>().ok()?,
    };
    value.is_finite().then_some(value)
}

// Matrices from CSS Color 4, section 18.
fn oklab_to_linear(l: f64, a: f64, b: f64) -> [f64; 3] {
    let l1 = (l + 0.396_337_777_4 * a + 0.215_803_757_3 * b).powi(3);
    let m1 = (l - 0.105_561_345_8 * a - 0.063_854_172_8 * b).powi(3);
    let s1 = (l - 0.089_484_177_5 * a - 1.291_485_548 * b).powi(3);
    [
        4.076_741_662_1 * l1 - 3.307_711_591_3 * m1 + 0.230_969_929_2 * s1,
        -1.268_438_004_6 * l1 + 2.609_757_401_1 * m1 - 0.341_319_396_5 * s1,
        -0.004_196_086_3 * l1 - 0.703_418_614_7 * m1 + 1.707_614_701 * s1,
    ]
}

fn lab_to_linear(l: f64, a: f64, b: f64) -> [f64; 3] {
    let fy = (l + 16.0) / 116.0;
    let curve = |f: f64| {
        if f.powi(3) > 216.0 / 24389.0 {
            f.powi(3)
        } else {
            (116.0 * f - 16.0) / (24389.0 / 27.0)
        }
    };
    // D50 white point, then straight to linear sRGB (Bradford adapted).
    let x = curve(fy + a / 500.0) * 0.964_295_7;
    let y = curve(fy);
    let z = curve(fy - b / 200.0) * 0.825_104_6;
    [
        3.134_136 * x - 1.617_386 * y - 0.490_662 * z,
        -0.978_795 * x + 1.916_254 * y + 0.033_442 * z,
        0.071_955 * x - 0.228_977 * y + 1.405_386 * z,
    ]
}

fn encode(v: f64) -> f64 {
    if v <= 0.003_130_8 {
        12.92 * v
    } else {
        1.055 * v.powf(1.0 / 2.4) - 0.055
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn literal_colors_become_rgba() {
        for (css, want) in [
            ("a{color:oklch(1 0 0)}", "a{color:rgba(255,255,255,1)}"),
            ("a{color:lab(0% 0 0/50%)}", "a{color:rgba(0,0,0,0.5)}"),
            (
                "a{color:oklch(62.796% .25768 29.234deg)}",
                "a{color:rgba(255,0,0,1)}",
            ),
            (
                "a{color:lab(54.29 80.805 69.891)}",
                "a{color:rgba(255,0,0,1)}",
            ),
        ] {
            assert_eq!(plain_colors(css), want);
        }
    }

    #[test]
    fn everything_else_is_untouched() {
        for css in [
            "a{color:oklch(var(--l) 0 0)}",
            "a{color:lab(from red l a b)}",
            "a{background:url(lab.png)} .my-lab(x",
            "a{color:color-mix(in oklab, red 50%, blue)}",
        ] {
            assert_eq!(plain_colors(css), css);
        }
        let html = "<p>oklch(1 0 0)</p><style>p{color:oklch(1 0 0)}</style><p>lab(0 0 0)</p>";
        assert_eq!(
            plain_style_blocks(html),
            "<p>oklch(1 0 0)</p><style>p{color:rgba(255,255,255,1)}</style><p>lab(0 0 0)</p>"
        );
    }
}
