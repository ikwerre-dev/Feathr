//! Texture images: storage, conversion of uploaded data, and sampling.

use std::sync::LazyLock;

use crate::consts as gl;
use crate::math::{half_to_f32, srgb_to_linear};

/// Linear light for each value of an eight-bit sRGB channel.
static LINEAR: LazyLock<[f32; 256]> =
    LazyLock::new(|| std::array::from_fn(|i| srgb_to_linear(i as f32 / 255.0)));

/// Pixels of an image, always four channels, first row first.
#[derive(Debug, Clone)]
pub(crate) enum Texels {
    /// Eight bits a channel.
    U8(Vec<u8>),
    /// A float a channel.
    F32(Vec<f32>),
}

impl Texels {
    /// Transparent black pixels.
    pub(crate) fn zeroed(pixels: usize, float: bool) -> Self {
        if float {
            Self::F32(vec![0.0; pixels * 4])
        } else {
            Self::U8(vec![0; pixels * 4])
        }
    }

    /// Bytes of memory in use.
    pub(crate) fn bytes(&self) -> usize {
        match self {
            Self::U8(v) => v.len(),
            Self::F32(v) => v.len() * 4,
        }
    }

    pub(crate) fn is_float(&self) -> bool {
        matches!(self, Self::F32(_))
    }

    /// The pixel at an index, 0 outside the image.
    #[inline(always)]
    pub(crate) fn get(&self, index: usize) -> [f32; 4] {
        match self {
            Self::U8(v) => match v.get(index * 4..).and_then(|s| s.first_chunk::<4>()) {
                Some(p) => p.map(|c| f32::from(c) * (1.0 / 255.0)),
                None => [0.0; 4],
            },
            Self::F32(v) => match v.get(index * 4..).and_then(|s| s.first_chunk::<4>()) {
                Some(p) => *p,
                None => [0.0; 4],
            },
        }
    }

    /// Sets the pixel at an index, ignoring one outside the image.
    pub(crate) fn set(&mut self, index: usize, color: [f32; 4]) {
        match self {
            Self::U8(v) => {
                if let Some(p) = v.get_mut(index * 4..).and_then(|s| s.first_chunk_mut()) {
                    *p = color.map(to_byte);
                }
            }
            Self::F32(v) => {
                if let Some(p) = v.get_mut(index * 4..).and_then(|s| s.first_chunk_mut()) {
                    *p = color;
                }
            }
        }
    }
}

/// A channel in 0..1 as a byte; not-a-number becomes 0.
#[inline(always)]
pub(crate) fn to_byte(v: f32) -> u8 {
    (v * 255.0 + 0.5) as u8
}

/// One level of a texture, or the storage of a renderbuffer.
#[derive(Debug, Clone)]
pub(crate) struct Image {
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) texels: Texels,
    /// Colors are stored on the sRGB curve and become linear when sampled.
    pub(crate) srgb: bool,
}

impl Image {
    pub(crate) fn new(width: u32, height: u32, float: bool) -> Self {
        Self {
            width,
            height,
            texels: Texels::zeroed(width as usize * height as usize, float),
            srgb: false,
        }
    }

    /// The pixel at a position, 0 outside the image.
    #[inline(always)]
    pub(crate) fn texel(&self, x: u32, y: u32) -> [f32; 4] {
        if x >= self.width || y >= self.height {
            return [0.0; 4];
        }
        let c = self
            .texels
            .get(y as usize * self.width as usize + x as usize);
        if self.srgb {
            let linear = |v: f32| LINEAR[usize::from(to_byte(v))];
            [linear(c[0]), linear(c[1]), linear(c[2]), c[3]]
        } else {
            c
        }
    }

    /// The next smaller mipmap level: each pixel the mean of up to four.
    pub(crate) fn halved(&self) -> Self {
        let mut small = Self::new(
            (self.width / 2).max(1),
            (self.height / 2).max(1),
            self.texels.is_float(),
        );
        small.srgb = self.srgb;
        for y in 0..small.height {
            for x in 0..small.width {
                let (x0, y0) = (x * 2, y * 2);
                let x1 = (x0 + 1).min(self.width.saturating_sub(1));
                let y1 = (y0 + 1).min(self.height.saturating_sub(1));
                let mut sum = [0.0; 4];
                for (px, py) in [(x0, y0), (x1, y0), (x0, y1), (x1, y1)] {
                    let at = py as usize * self.width as usize + px as usize;
                    for (s, c) in sum.iter_mut().zip(self.texels.get(at)) {
                        *s += c * 0.25;
                    }
                }
                let at = y as usize * small.width as usize + x as usize;
                small.texels.set(at, sum);
            }
        }
        small
    }
}

/// How coordinates outside 0..1 are treated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Wrap {
    Repeat,
    Clamp,
    Mirror,
}

impl Wrap {
    /// Brings a whole-texel position into 0..size.
    #[inline(always)]
    fn apply(self, at: i32, size: i32) -> u32 {
        let inside = match self {
            Self::Clamp => at.clamp(0, size - 1),
            Self::Repeat => {
                if at >= 0 && at < size {
                    at
                } else {
                    at.rem_euclid(size)
                }
            }
            Self::Mirror => {
                let m = at.rem_euclid(size.saturating_mul(2));
                if m < size { m } else { size * 2 - 1 - m }
            }
        };
        inside as u32
    }
}

/// Which mipmap levels a minifying filter reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Mip {
    None,
    Nearest,
    Linear,
}

/// A complete texture with its filter settings, ready to be sampled.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Sampler<'a> {
    /// The levels of each face; a flat texture only has the first.
    pub(crate) faces: [&'a [Image]; 6],
    pub(crate) cube: bool,
    pub(crate) min_linear: bool,
    pub(crate) mag_linear: bool,
    pub(crate) mip: Mip,
    pub(crate) wrap: [Wrap; 2],
}

impl Sampler<'_> {
    /// Width and height of a level of the first face.
    pub(crate) fn size(&self, level: usize) -> (u32, u32) {
        self.faces[0]
            .get(level)
            .map_or((0, 0), |i| (i.width, i.height))
    }

    /// Whether the level of detail changes what a sample returns.
    pub(crate) fn needs_lod(&self) -> bool {
        self.mip != Mip::None || self.min_linear != self.mag_linear
    }

    fn level(&self, face: usize, level: usize, u: f32, v: f32, linear: bool) -> [f32; 4] {
        let levels = self.faces.get(face).copied().unwrap_or_default();
        let Some(image) = levels.get(level.min(levels.len().saturating_sub(1))) else {
            return [0.0, 0.0, 0.0, 1.0];
        };
        let (w, h) = (image.width as i32, image.height as i32);
        if w == 0 || h == 0 {
            return [0.0, 0.0, 0.0, 1.0];
        }
        let [ws, wt] = self.wrap;
        let (x, y) = (u * w as f32, v * h as f32);
        if !linear {
            let x = ws.apply(crate::math::floor(x) as i32, w);
            let y = wt.apply(crate::math::floor(y) as i32, h);
            return image.texel(x, y);
        }
        let (x, y) = (x - 0.5, y - 0.5);
        let (fx, fy) = (crate::math::floor(x), crate::math::floor(y));
        let (tx, ty) = (x - fx, y - fy);
        let (ix, iy) = (fx as i32, fy as i32);
        let x0 = ws.apply(ix, w);
        let x1 = ws.apply(ix.saturating_add(1), w);
        let y0 = wt.apply(iy, h);
        let y1 = wt.apply(iy.saturating_add(1), h);
        let a = image.texel(x0, y0);
        let b = image.texel(x1, y0);
        let c = image.texel(x0, y1);
        let d = image.texel(x1, y1);
        let mut out = [0.0; 4];
        for i in 0..4 {
            let low = a[i] + (b[i] - a[i]) * tx;
            let high = c[i] + (d[i] - c[i]) * tx;
            out[i] = low + (high - low) * ty;
        }
        out
    }

    /// The filtered color at a position on a face.
    pub(crate) fn sample(&self, face: usize, u: f32, v: f32, lod: f32) -> [f32; 4] {
        if lod <= 0.0 || lod.is_nan() {
            return self.level(face, 0, u, v, self.mag_linear);
        }
        match self.mip {
            Mip::None => self.level(face, 0, u, v, self.min_linear),
            Mip::Nearest => self.level(face, (lod + 0.5) as usize, u, v, self.min_linear),
            Mip::Linear => {
                let low = lod as usize;
                let t = lod - low as f32;
                let a = self.level(face, low, u, v, self.min_linear);
                let b = self.level(face, low.saturating_add(1), u, v, self.min_linear);
                std::array::from_fn(|i| a[i] + (b[i] - a[i]) * t)
            }
        }
    }

    /// The filtered color in a direction from the middle of the cube.
    pub(crate) fn sample_cube(&self, x: f32, y: f32, z: f32, lod: f32) -> [f32; 4] {
        let (ax, ay, az) = (x.abs(), y.abs(), z.abs());
        let (face, s, t, m) = if ax >= ay && ax >= az {
            if x >= 0.0 {
                (0, -z, -y, ax)
            } else {
                (1, z, -y, ax)
            }
        } else if ay >= az {
            if y >= 0.0 {
                (2, x, z, ay)
            } else {
                (3, x, -z, ay)
            }
        } else if z >= 0.0 {
            (4, x, -y, az)
        } else {
            (5, -x, -y, az)
        };
        let clamped = Self {
            wrap: [Wrap::Clamp; 2],
            ..*self
        };
        let (u, v) = ((s / m + 1.0) * 0.5, (t / m + 1.0) * 0.5);
        clamped.sample(face, u, v, lod)
    }
}

/// How uploaded or read pixels are laid out.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Layout {
    format: u32,
    kind: u32,
    /// Bytes from one pixel to the next.
    pub(crate) pixel: usize,
}

impl Layout {
    /// The layout for a format and type, or `None` if they don't go together.
    pub(crate) fn new(format: u32, kind: u32) -> Option<Self> {
        let channels = match format {
            gl::RGBA => 4,
            gl::RGB => 3,
            gl::LUMINANCE_ALPHA | gl::RG => 2,
            gl::LUMINANCE | gl::ALPHA | gl::RED => 1,
            _ => return None,
        };
        let pixel = match kind {
            gl::UNSIGNED_BYTE => channels,
            gl::FLOAT => channels * 4,
            gl::HALF_FLOAT | gl::HALF_FLOAT_OES => channels * 2,
            gl::UNSIGNED_SHORT_5_6_5 if channels == 3 => 2,
            gl::UNSIGNED_SHORT_4_4_4_4 | gl::UNSIGNED_SHORT_5_5_5_1 if channels == 4 => 2,
            _ => return None,
        };
        Some(Self {
            format,
            kind,
            pixel,
        })
    }

    /// Whether the channels hold floats.
    pub(crate) fn is_float(self) -> bool {
        matches!(self.kind, gl::FLOAT | gl::HALF_FLOAT | gl::HALF_FLOAT_OES)
    }

    /// Bytes from one row to the next with rows aligned to `align` bytes.
    pub(crate) fn stride(self, width: usize, align: usize) -> usize {
        (width * self.pixel).div_ceil(align.max(1)) * align.max(1)
    }

    /// Bytes an image of this size needs (the last row is not padded).
    pub(crate) fn needed(self, width: usize, height: usize, align: usize) -> usize {
        match height.checked_sub(1) {
            Some(rows) if width > 0 => self
                .stride(width, align)
                .saturating_mul(rows)
                .saturating_add(width * self.pixel),
            _ => 0,
        }
    }

    fn channels(self, p: &[u8]) -> [f32; 4] {
        let short = |i: usize| match p.get(i * 2..).and_then(|s| s.first_chunk()) {
            Some(b) => u16::from_le_bytes(*b),
            None => 0,
        };
        let channel = |i: usize| match self.kind {
            gl::UNSIGNED_BYTE => p.get(i).map_or(0.0, |b| f32::from(*b) * (1.0 / 255.0)),
            gl::FLOAT => match p.get(i * 4..).and_then(|s| s.first_chunk()) {
                Some(b) => f32::from_le_bytes(*b),
                None => 0.0,
            },
            _ => half_to_f32(short(i)),
        };
        let part = |shift: u32, bits: u32| {
            let max = (1u32 << bits) - 1;
            ((u32::from(short(0)) >> shift) & max) as f32 / max as f32
        };
        match self.kind {
            gl::UNSIGNED_SHORT_5_6_5 => return [part(11, 5), part(5, 6), part(0, 5), 1.0],
            gl::UNSIGNED_SHORT_4_4_4_4 => {
                return [part(12, 4), part(8, 4), part(4, 4), part(0, 4)];
            }
            gl::UNSIGNED_SHORT_5_5_5_1 => {
                return [part(11, 5), part(6, 5), part(1, 5), part(0, 1)];
            }
            _ => {}
        }
        let first = channel(0);
        match self.format {
            gl::RGBA => [first, channel(1), channel(2), channel(3)],
            gl::RGB => [first, channel(1), channel(2), 1.0],
            gl::RG => [first, channel(1), 0.0, 1.0],
            gl::RED => [first, 0.0, 0.0, 1.0],
            gl::LUMINANCE => [first, first, first, 1.0],
            gl::LUMINANCE_ALPHA => [first, first, first, channel(1)],
            _ => [0.0, 0.0, 0.0, first],
        }
    }

    /// Copies a block of pixels into an image. The caller has checked that
    /// the block lies inside; anything outside is ignored.
    pub(crate) fn store(self, data: &[u8], align: usize, image: &mut Image, area: [u32; 4]) {
        let [x, y, width, height] = area.map(|v| v as usize);
        let stride = self.stride(width, align);
        let full = image.width as usize;
        for row in 0..height {
            let Some(line) = data.get(row * stride..) else {
                return;
            };
            let to = (y + row) * full + x;
            if let (gl::RGBA, gl::UNSIGNED_BYTE, Texels::U8(v)) =
                (self.format, self.kind, &mut image.texels)
            {
                if let (Some(to), Some(from)) =
                    (v.get_mut(to * 4..(to + width) * 4), line.get(..width * 4))
                {
                    to.copy_from_slice(from);
                }
                continue;
            }
            for (i, pixel) in line.chunks_exact(self.pixel).take(width).enumerate() {
                image.texels.set(to + i, self.channels(pixel));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wraps_positions() {
        assert_eq!(Wrap::Repeat.apply(-1, 4), 3);
        assert_eq!(Wrap::Repeat.apply(5, 4), 1);
        assert_eq!(Wrap::Clamp.apply(9, 4), 3);
        assert_eq!(Wrap::Mirror.apply(4, 4), 3);
        assert_eq!(Wrap::Mirror.apply(-1, 4), 0);
        assert_eq!(Wrap::Mirror.apply(i32::MIN, 1), 0);
    }

    #[test]
    fn halves_images() {
        let mut image = Image::new(2, 2, false);
        image.texels.set(0, [1.0; 4]);
        let small = image.halved();
        assert_eq!((small.width, small.height), (1, 1));
        assert!((small.texel(0, 0)[0] - 0.25).abs() < 0.01);
    }
}
