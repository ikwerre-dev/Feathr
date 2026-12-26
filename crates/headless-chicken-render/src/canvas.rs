//! Pictures that scripts draw on `<canvas>`, and images they load.
//!
//! Drawing arrives as a list of numbers, each command being its code and a
//! fixed or counted number of arguments, so that thousands of them cross
//! from a script at once. See [`Painter::draw`].

use std::collections::HashMap;
use std::io::Cursor;
use std::sync::Arc;
use std::time::Instant;

use anyrender::ImageRenderer;
use anyrender_vello_cpu::VelloCpuImageRenderer;
use parley::style::{FontFamily, FontStyle, FontWeight, StyleProperty};
use parley::{FontContext, Layout, LayoutContext, PositionedLayoutItem};
use peniko::color::{AlphaColor, Srgb, parse_color};
use peniko::{
    BlendMode, Compose, Extend, Fill, Gradient, ImageAlphaType, ImageQuality, ImageSampler, Mix,
};
use vello_cpu::filter_effects::{EdgeMode, Filter, FilterPrimitive};
use vello_cpu::kurbo::{Affine, BezPath, Cap, Join, Point, Rect, Stroke};
use vello_cpu::{
    Glyph, Image, ImageSource, PaintType, PixelMetadata, Pixmap, RenderContext, Resources,
};

/// The largest side of a picture.
const MAX_SIDE: u32 = 16_384;

/// Memory for the pixels of all pictures of a page.
const MAX_BYTES: usize = 384 << 20;

/// Memory for images that have not been drawn yet.
const MAX_ENCODED: usize = 64 << 20;

/// Commands drawn between two looks at the clock.
const BATCH: usize = 512;

/// The most text in one command.
const MAX_TEXT: usize = 10_000;

enum Content {
    Pixels(Arc<Pixmap>),
    /// Decoded once something needs its pixels.
    Encoded(Vec<u8>),
}

struct Picture {
    width: u32,
    height: u32,
    content: Content,
}

/// The size of text, in pixels from where it starts.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct TextSize {
    /// How far the text reaches.
    pub width: f64,
    /// Height above the baseline of the letters in the text.
    pub letters_above: f64,
    /// The same below the baseline.
    pub letters_below: f64,
    /// Height above the baseline of the font.
    pub ascent: f64,
    /// The same below the baseline.
    pub descent: f64,
}

/// Draws the pictures of one page.
pub struct Painter {
    pictures: HashMap<u32, Picture>,
    last: u32,
    resources: Resources,
    fonts: FontContext,
    /// Whether fonts beyond the basic ones are in `fonts`.
    all_scripts: bool,
    layouts: LayoutContext<[u8; 4]>,
}

impl Default for Painter {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Debug for Painter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Painter")
            .field("pictures", &self.pictures.len())
            .finish_non_exhaustive()
    }
}

/// What decides how commands draw, between the commands that change it.
struct State {
    transform: Affine,
    alpha: f32,
    blend: BlendMode,
    paint: PaintType,
    /// Moves a pattern.
    placed: Affine,
    /// Color, blur, x and y.
    shadow: Option<(AlphaColor<Srgb>, f32, f64, f64)>,
    clips: Vec<(BezPath, Fill)>,
}

/// Reads the numbers of a command.
struct Numbers<'a> {
    all: &'a [f64],
    at: usize,
}

impl Numbers<'_> {
    fn next(&mut self) -> Option<f64> {
        let number = self.all.get(self.at).copied()?;
        self.at += 1;
        // Coordinates far outside break the rasterizer.
        Some(if number.is_finite() {
            number.clamp(-1e7, 1e7)
        } else {
            0.0
        })
    }

    fn count(&mut self) -> Option<usize> {
        Some(self.next()?.max(0.0) as usize)
    }

    fn point(&mut self) -> Option<Point> {
        Some(Point::new(self.next()?, self.next()?))
    }

    fn affine(&mut self) -> Option<Affine> {
        let mut c = [0.0; 6];
        for v in &mut c {
            *v = self.next()?;
        }
        Some(Affine::new(c))
    }

    fn color(&mut self) -> Option<AlphaColor<Srgb>> {
        let mut c = [0.0; 4];
        for v in &mut c {
            *v = (self.next()? / 255.0) as f32;
        }
        Some(AlphaColor::new(c))
    }

    fn rule(&mut self) -> Option<Fill> {
        Some(match self.next()? as u8 {
            1 => Fill::EvenOdd,
            _ => Fill::NonZero,
        })
    }

    /// The number of segments, then for each its kind and points.
    fn path(&mut self) -> Option<BezPath> {
        let segments = self.count()?;
        let mut path = BezPath::new();
        for _ in 0..segments {
            let kind = self.next()? as u8;
            if path.elements().is_empty() && kind != 0 {
                path.move_to(Point::ORIGIN);
            }
            match kind {
                0 => path.move_to(self.point()?),
                1 => path.line_to(self.point()?),
                2 => path.quad_to(self.point()?, self.point()?),
                3 => path.curve_to(self.point()?, self.point()?, self.point()?),
                _ => path.close_path(),
            }
        }
        Some(path)
    }
}

/// The blend modes of `globalCompositeOperation`, by number.
fn blend_mode(number: u8) -> BlendMode {
    let compose = |compose| BlendMode::new(Mix::Normal, compose);
    let mix = |mix| BlendMode::new(mix, Compose::SrcOver);
    match number {
        1 => compose(Compose::SrcIn),
        2 => compose(Compose::SrcOut),
        3 => compose(Compose::SrcAtop),
        4 => compose(Compose::DestOver),
        5 => compose(Compose::DestIn),
        6 => compose(Compose::DestOut),
        7 => compose(Compose::DestAtop),
        8 => compose(Compose::Plus),
        9 => compose(Compose::Copy),
        10 => compose(Compose::Xor),
        11 => mix(Mix::Multiply),
        12 => mix(Mix::Screen),
        13 => mix(Mix::Overlay),
        14 => mix(Mix::Darken),
        15 => mix(Mix::Lighten),
        16 => mix(Mix::ColorDodge),
        17 => mix(Mix::ColorBurn),
        18 => mix(Mix::HardLight),
        19 => mix(Mix::SoftLight),
        20 => mix(Mix::Difference),
        21 => mix(Mix::Exclusion),
        22 => mix(Mix::Hue),
        23 => mix(Mix::Saturation),
        24 => mix(Mix::Color),
        25 => mix(Mix::Luminosity),
        _ => BlendMode::default(),
    }
}

/// A CSS color as red, green, blue and opacity.
pub fn css_color(text: &str) -> Option<[u8; 4]> {
    let color = parse_color(text.trim()).ok()?.to_alpha_color::<Srgb>();
    Some(color.to_rgba8().to_u8_array())
}

/// A CSS `font` shorthand.
struct Font<'a> {
    size: f32,
    weight: f32,
    style: FontStyle,
    family: &'a str,
}

impl<'a> Font<'a> {
    fn parse(css: &'a str) -> Self {
        let mut font = Font {
            size: 10.0,
            weight: 400.0,
            style: FontStyle::Normal,
            family: "sans-serif",
        };
        let mut rest = css.trim();
        while !rest.is_empty() {
            let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
            let (word, after) = rest.split_at(end);
            rest = after.trim_start();
            match word {
                "italic" => font.style = FontStyle::Italic,
                "oblique" => font.style = FontStyle::Oblique(None),
                "bold" | "bolder" => font.weight = 700.0,
                "lighter" => font.weight = 300.0,
                _ => {
                    let size = word.split('/').next().unwrap_or(word);
                    let unit = size
                        .find(|c: char| !c.is_ascii_digit() && c != '.')
                        .unwrap_or(size.len());
                    let (number, unit) = size.split_at(unit);
                    let Ok(number) = number.parse::<f32>() else {
                        continue;
                    };
                    let scale = match unit {
                        "" => {
                            font.weight = number.clamp(1.0, 1000.0);
                            continue;
                        }
                        "pt" => 4.0 / 3.0,
                        "em" | "rem" => 16.0,
                        "%" => 0.16,
                        _ => 1.0,
                    };
                    font.size = (number * scale).clamp(0.0, 4096.0);
                    if !rest.is_empty() {
                        font.family = rest;
                    }
                    break;
                }
            }
        }
        font
    }
}

impl Painter {
    /// A painter without pictures.
    pub fn new() -> Self {
        Self {
            pictures: HashMap::new(),
            last: 0,
            resources: Resources::new(),
            fonts: crate::fonts::context(""),
            all_scripts: false,
            layouts: LayoutContext::new(),
        }
    }

    fn keep(&mut self, picture: Picture) -> u32 {
        self.last += 1;
        self.pictures.insert(self.last, picture);
        self.last
    }

    fn bytes(&self) -> usize {
        let size = |p: &Picture| match &p.content {
            Content::Pixels(p) => p.data().len() * 4,
            Content::Encoded(_) => 0,
        };
        self.pictures.values().map(size).sum()
    }

    /// An empty picture. `None` when it would be too large.
    pub fn make(&mut self, width: u32, height: u32) -> Option<u32> {
        let size = width as usize * height as usize * 4;
        if width.max(height) > MAX_SIDE || self.bytes() + size > MAX_BYTES {
            return None;
        }
        // Sides are at most `MAX_SIDE`.
        let pixels = Pixmap::new(width.max(1) as u16, height.max(1) as u16);
        Some(self.keep(Picture {
            width,
            height,
            content: Content::Pixels(Arc::new(pixels)),
        }))
    }

    /// Takes an image file. Returns the picture and its size, or `None` when
    /// it is not an image.
    pub fn decode(&mut self, file: Vec<u8>) -> Option<(u32, u32, u32)> {
        let encoded = |p: &Picture| match &p.content {
            Content::Encoded(file) => file.len(),
            Content::Pixels(_) => 0,
        };
        let held: usize = self.pictures.values().map(encoded).sum();
        if held + file.len() > MAX_ENCODED {
            return None;
        }
        let (width, height) = image_size(&file)?;
        let id = self.keep(Picture {
            width,
            height,
            content: Content::Encoded(file),
        });
        Some((id, width, height))
    }

    /// Lets go of a picture.
    pub fn discard(&mut self, id: u32) {
        self.pictures.remove(&id);
    }

    fn pixels(&mut self, id: u32) -> Option<Arc<Pixmap>> {
        let room = MAX_BYTES.saturating_sub(self.bytes());
        let picture = self.pictures.get_mut(&id)?;
        if let Content::Encoded(file) = &picture.content {
            let size = picture.width as usize * picture.height as usize * 4;
            if picture.width.max(picture.height) > MAX_SIDE || size > room {
                return None;
            }
            let pixels = decode(file, picture.width, picture.height)?;
            picture.content = Content::Pixels(Arc::new(pixels));
        }
        match &picture.content {
            Content::Pixels(pixels) => Some(Arc::clone(pixels)),
            Content::Encoded(_) => None,
        }
    }

    /// Runs drawing commands, until `deadline`. `texts` are what commands
    /// with text refer to by position. Returns whether all were drawn.
    ///
    /// | Code | Arguments |
    /// |---|---|
    /// | 0 transform | six numbers |
    /// | 1 opacity | one number |
    /// | 2 blend mode | its number |
    /// | 3 shadow | color, blur, x, y |
    /// | 4 clip | number of paths; rule and path of each |
    /// | 5 paint | kind, and what it needs |
    /// | 6 fill | rule, path in pixels of the picture |
    /// | 7 stroke | width, cap, join, miter limit, dash offset, number of dashes, dashes, path |
    /// | 8 text | font, text, x, y, alignment, baseline, greatest width or -1, line width or 0 |
    /// | 9 picture | picture, source rectangle, target rectangle, smooth |
    /// | 10 clear | path in pixels of the picture |
    pub fn draw(&mut self, id: u32, commands: &[f64], texts: &[String], deadline: Instant) -> bool {
        let mut state = State {
            transform: Affine::IDENTITY,
            alpha: 1.0,
            blend: BlendMode::default(),
            paint: PaintType::Solid(AlphaColor::BLACK),
            placed: Affine::IDENTITY,
            shadow: None,
            clips: Vec::new(),
        };
        let mut numbers = Numbers {
            all: commands,
            at: 0,
        };
        while numbers.at < commands.len() {
            let Some(before) = self.pixels(id) else {
                return false;
            };
            if Instant::now() > deadline {
                return false;
            }
            let (width, height) = (before.width(), before.height());
            let settings = vello_cpu::RenderSettings {
                // Needed for blurs, and quicker for small pictures.
                num_threads: 0,
                ..Default::default()
            };
            let mut ctx = RenderContext::new_with(width, height, settings);
            ctx.set_paint(image(&before, false, 1.0));
            ctx.fill_rect(&Rect::new(0.0, 0.0, width.into(), height.into()));
            drop(before);
            for (path, rule) in &state.clips {
                ctx.set_fill_rule(*rule);
                ctx.push_clip_path(path);
            }
            let mut done = 0;
            let mut valid = true;
            while done < BATCH && numbers.at < commands.len() {
                valid = self
                    .command(&mut ctx, &mut state, &mut numbers, texts)
                    .is_some();
                if !valid {
                    break;
                }
                done += 1;
            }
            for _ in &state.clips {
                ctx.pop_clip();
            }
            ctx.flush();
            let mut after = Pixmap::new(width, height);
            ctx.render(&mut after, &mut self.resources);
            after.recompute_may_have_transparency();
            if let Some(picture) = self.pictures.get_mut(&id) {
                picture.content = Content::Pixels(Arc::new(after));
            }
            if !valid {
                return false;
            }
        }
        true
    }

    fn command(
        &mut self,
        ctx: &mut RenderContext,
        state: &mut State,
        numbers: &mut Numbers<'_>,
        texts: &[String],
    ) -> Option<()> {
        match numbers.next()? as u8 {
            0 => state.transform = numbers.affine()?,
            1 => state.alpha = numbers.next()?.clamp(0.0, 1.0) as f32,
            2 => state.blend = blend_mode(numbers.next()? as u8),
            3 => {
                let color = numbers.color()?;
                let (blur, at) = (numbers.next()?, numbers.point()?);
                let seen = color.components[3] > 0.0 && (blur > 0.0 || at != Point::ORIGIN);
                state.shadow = seen.then_some((color, blur.min(500.0) as f32, at.x, at.y));
            }
            4 => {
                for _ in &state.clips {
                    ctx.pop_clip();
                }
                state.clips.clear();
                ctx.reset_transform();
                for _ in 0..numbers.count()?.min(256) {
                    let rule = numbers.rule()?;
                    let path = numbers.path()?;
                    ctx.set_fill_rule(rule);
                    ctx.push_clip_path(&path);
                    state.clips.push((path, rule));
                }
            }
            5 => {
                state.placed = Affine::IDENTITY;
                state.paint = self.paint(numbers, &mut state.placed)?;
            }
            6 => {
                let rule = numbers.rule()?;
                let path = numbers.path()?;
                blended(ctx, state, |ctx, moved| {
                    ctx.set_transform(moved);
                    ctx.set_paint_transform(state.transform * state.placed);
                    ctx.set_fill_rule(rule);
                    ctx.fill_path(&path);
                });
            }
            7 => {
                let width = numbers.next()?.max(0.0);
                let cap = match numbers.next()? as u8 {
                    1 => Cap::Round,
                    2 => Cap::Square,
                    _ => Cap::Butt,
                };
                let join = match numbers.next()? as u8 {
                    1 => Join::Round,
                    2 => Join::Bevel,
                    _ => Join::Miter,
                };
                let miter = numbers.next()?;
                let offset = numbers.next()?;
                let mut dashes = Vec::new();
                for _ in 0..numbers.count()? {
                    dashes.push(numbers.next()?.max(0.0));
                }
                let path = numbers.path()?;
                let mut stroke = Stroke::new(width)
                    .with_caps(cap)
                    .with_join(join)
                    .with_miter_limit(miter);
                let period: f64 = dashes.iter().sum();
                let extent = path.control_box();
                // More dashes than anyone could tell apart are a solid line.
                let marks = (extent.width() + extent.height()) * path.elements().len() as f64;
                if period > 0.0 && marks / period < 100_000.0 {
                    stroke = stroke.with_dashes(offset, dashes);
                }
                blended(ctx, state, |ctx, moved| {
                    ctx.set_transform(moved * state.transform);
                    ctx.set_paint_transform(state.placed);
                    ctx.set_stroke(stroke.clone());
                    ctx.stroke_path(&path);
                });
            }
            8 => self.text(ctx, state, numbers, texts)?,
            9 => {
                let id = numbers.next()? as u32;
                let source =
                    Rect::from_origin_size(numbers.point()?, (numbers.next()?, numbers.next()?));
                let target =
                    Rect::from_origin_size(numbers.point()?, (numbers.next()?, numbers.next()?));
                let smooth = numbers.next()? != 0.0;
                let empty = source.width() == 0.0 || source.height() == 0.0;
                if let Some(pixels) = self.pixels(id).filter(|_| !empty) {
                    let (x, y) = (
                        target.width() / source.width(),
                        target.height() / source.height(),
                    );
                    let place = Affine::translate(target.origin().to_vec2())
                        * Affine::scale_non_uniform(x, y)
                        * Affine::translate(-source.origin().to_vec2());
                    let paint = image(&pixels, smooth, state.alpha);
                    layered(ctx, state.blend, |ctx| {
                        ctx.set_transform(state.transform);
                        ctx.set_paint_transform(place);
                        ctx.set_paint(paint.clone());
                        ctx.fill_rect(&target.abs());
                    });
                }
            }
            10 => {
                let path = numbers.path()?;
                layered(ctx, blend_mode(6), |ctx| {
                    ctx.reset_transform();
                    ctx.reset_paint_transform();
                    ctx.set_fill_rule(Fill::NonZero);
                    ctx.set_paint(AlphaColor::<Srgb>::BLACK);
                    ctx.fill_path(&path);
                });
            }
            _ => return None,
        }
        Some(())
    }

    /// 0: a color. 1, 2, 3: a linear, radial or conic gradient and its
    /// stops. 4: a picture, whether it repeats across and down, a transform.
    fn paint(&mut self, numbers: &mut Numbers<'_>, placed: &mut Affine) -> Option<PaintType> {
        let kind = numbers.next()? as u8;
        let gradient = match kind {
            0 => return Some(PaintType::Solid(numbers.color()?)),
            1 => Gradient::new_linear(numbers.point()?, numbers.point()?),
            2 => {
                let (from, inner) = (numbers.point()?, numbers.next()?.max(0.0) as f32);
                let (to, outer) = (numbers.point()?, numbers.next()?.max(0.0) as f32);
                Gradient::new_two_point_radial(from, inner, to, outer)
            }
            3 => {
                let center = numbers.point()?;
                let start = numbers.next()? as f32;
                Gradient::new_sweep(center, start, start + std::f32::consts::TAU)
            }
            _ => {
                let id = numbers.next()? as u32;
                let (across, down) = (numbers.next()? != 0.0, numbers.next()? != 0.0);
                *placed = numbers.affine()?;
                let clear = PaintType::Solid(AlphaColor::TRANSPARENT);
                let Some(pixels) = self.pixels(id) else {
                    return Some(clear);
                };
                let PaintType::Image(mut image) = image(&pixels, true, 1.0) else {
                    return Some(clear);
                };
                let extend = |on| if on { Extend::Repeat } else { Extend::Pad };
                image.sampler.x_extend = extend(across);
                image.sampler.y_extend = extend(down);
                return Some(PaintType::Image(image));
            }
        };
        let mut stops = Vec::new();
        for _ in 0..numbers.count()? {
            stops.push((numbers.next()?.clamp(0.0, 1.0) as f32, numbers.color()?));
        }
        Some(match stops[..] {
            [] => PaintType::Solid(AlphaColor::TRANSPARENT),
            [(_, color)] => PaintType::Solid(color),
            _ => PaintType::Gradient(gradient.with_stops(&stops[..])),
        })
    }

    fn lay_out(&mut self, font: &Font<'_>, text: &str) -> Layout<[u8; 4]> {
        if !self.all_scripts && text.chars().any(|c| c as u32 >= 0x0590) {
            self.all_scripts = true;
        }
        if self.all_scripts || font.family.contains("system") {
            // Fonts for more scripts are only read for text that needs them.
            self.fonts = crate::fonts::context(&format!("{} {text}", font.family));
        }
        let mut builder = self
            .layouts
            .ranged_builder(&mut self.fonts, text, 1.0, false);
        builder.push_default(StyleProperty::FontSize(font.size));
        builder.push_default(StyleProperty::FontWeight(FontWeight::new(font.weight)));
        builder.push_default(StyleProperty::FontStyle(font.style));
        builder.push_default(StyleProperty::FontFamily(FontFamily::Source(
            font.family.into(),
        )));
        let mut layout = builder.build(text);
        layout.break_all_lines(None);
        layout
    }

    fn text(
        &mut self,
        ctx: &mut RenderContext,
        state: &State,
        numbers: &mut Numbers<'_>,
        texts: &[String],
    ) -> Option<()> {
        let (font, text) = (numbers.count()?, numbers.count()?);
        let at = numbers.point()?;
        let align = numbers.next()?;
        let baseline = numbers.next()? as u8;
        let most = numbers.next()?;
        let line = numbers.next()?;
        let (font, text) = (Font::parse(texts.get(font)?), texts.get(text)?);
        if text.len() > MAX_TEXT || font.size <= 0.0 {
            return Some(());
        }
        let layout = self.lay_out(&font, text);
        let size = measure(&layout);
        if size.width <= 0.0 {
            return Some(());
        }
        let squeeze = if most >= 0.0 && size.width > most {
            most / size.width
        } else {
            1.0
        };
        let down = match baseline {
            1 => size.ascent,
            2 => size.ascent * 0.8,
            3 => (size.ascent - size.descent) / 2.0,
            4 | 5 => -size.descent,
            _ => 0.0,
        };
        // `align` is how much of the text is before the point.
        let place = Affine::translate((at.x - size.width * squeeze * align, at.y + down))
            * Affine::scale_non_uniform(squeeze, 1.0);
        let resources = &mut self.resources;
        blended(ctx, state, |ctx, moved| {
            ctx.set_transform(moved * state.transform * place);
            ctx.set_paint_transform(place.inverse() * state.placed);
            ctx.set_fill_rule(Fill::NonZero);
            ctx.set_stroke(Stroke::new(line).with_join(Join::Miter));
            for item in layout.lines().flat_map(|line| line.items()) {
                let PositionedLayoutItem::GlyphRun(glyphs) = item else {
                    continue;
                };
                let run = glyphs.run();
                let coords: Vec<_> = run
                    .normalized_coords()
                    .iter()
                    .map(|c| c.to_bits())
                    .collect();
                let baseline = glyphs.baseline();
                let placed = glyphs.positioned_glyphs().map(|g| Glyph {
                    id: g.id,
                    x: g.x,
                    y: g.y - baseline,
                });
                let builder = ctx
                    .glyph_run(resources, run.font())
                    .font_size(run.font_size())
                    .normalized_coords(&coords)
                    .hint(false);
                // A font that cannot be drawn leaves a gap.
                let _ = if line > 0.0 {
                    builder.stroke_glyphs(placed)
                } else {
                    builder.fill_glyphs(placed)
                };
            }
        });
        Some(())
    }

    /// How large a text would be.
    pub fn measure(&mut self, font: &str, text: &str) -> TextSize {
        let font = Font::parse(font);
        if text.len() > MAX_TEXT {
            return TextSize {
                width: text.chars().count() as f64 * f64::from(font.size) / 2.0,
                ..TextSize::default()
            };
        }
        let layout = self.lay_out(&font, if text.is_empty() { " " } else { text });
        let mut size = measure(&layout);
        if text.is_empty() {
            size.width = 0.0;
        }
        size
    }

    /// The pixels of a part of a picture, four bytes each: red, green, blue
    /// and opacity. Outside of it they are clear.
    pub fn read(&mut self, id: u32, x: i32, y: i32, width: u32, height: u32) -> Option<Vec<u8>> {
        let size = width as usize * height as usize * 4;
        if size > MAX_BYTES / 4 {
            return None;
        }
        let pixels = self.pixels(id)?;
        let mut out = vec![0; size];
        let (w, h) = (i64::from(pixels.width()), i64::from(pixels.height()));
        let source = pixels.data_as_u8_slice();
        let (x, y) = (i64::from(x), i64::from(y));
        let (from, to) = (x.max(0), (x + i64::from(width)).min(w));
        if from >= to {
            return Some(out);
        }
        for row in y.max(0)..(y + i64::from(height)).min(h) {
            let len = (to - from) as usize * 4;
            let start = (row * w + from) as usize * 4;
            let target = ((row - y) * i64::from(width) + from - x) as usize * 4;
            out[target..target + len].copy_from_slice(&source[start..start + len]);
        }
        let (w, h) = (u16::try_from(width).ok()?, u16::try_from(height).ok()?);
        let part = Pixmap::from_parts(out, w, h, about(ImageAlphaType::AlphaPremultiplied));
        Some(part.take_rgba8(ImageAlphaType::Alpha))
    }

    /// Replaces the pixels of a part of a picture.
    pub fn write(&mut self, id: u32, x: i32, y: i32, width: u32, data: Vec<u8>) {
        let Some(pixels) = self.pixels(id) else {
            return;
        };
        let rows = data.len() / 4 / width.max(1) as usize;
        let (Ok(across), Ok(down)) = (u16::try_from(width), u16::try_from(rows)) else {
            return;
        };
        if data.len() != usize::from(across) * usize::from(down) * 4 {
            return;
        }
        let data = Pixmap::from_parts(data, across, down, about(ImageAlphaType::Alpha))
            .take_rgba8(ImageAlphaType::AlphaPremultiplied);
        let mut pixels = Arc::unwrap_or_clone(pixels);
        let (w, h) = (i64::from(pixels.width()), i64::from(pixels.height()));
        let target = pixels.data_as_u8_slice_mut();
        let (from, to) = (
            i64::from(x).max(0),
            (i64::from(x) + i64::from(width)).min(w),
        );
        if from < to && width > 0 {
            for (row, line) in data.chunks_exact(width as usize * 4).enumerate() {
                let row = i64::from(y) + row as i64;
                if !(0..h).contains(&row) {
                    continue;
                }
                let start = (from - i64::from(x)) as usize * 4;
                let len = (to - from) as usize * 4;
                let at = (row * w + from) as usize * 4;
                target[at..at + len].copy_from_slice(&line[start..start + len]);
            }
        }
        pixels.recompute_may_have_transparency();
        if let Some(picture) = self.pictures.get_mut(&id) {
            picture.content = Content::Pixels(Arc::new(pixels));
        }
    }

    /// A picture as an image file of the given type, or as PNG when that is
    /// not possible. Returns the type it has and the file.
    pub fn encode(&mut self, id: u32, kind: &str, quality: f64) -> Option<(&'static str, Vec<u8>)> {
        let (width, height) = {
            let picture = self.pictures.get(&id)?;
            (picture.width, picture.height)
        };
        if width == 0 || height == 0 {
            return None;
        }
        let pixels = self.read(id, 0, 0, width, height)?;
        if kind == "image/jpeg" {
            let quality = if (0.0..=1.0).contains(&quality) {
                quality
            } else {
                0.92
            };
            // Clear parts turn black, as in browsers.
            let rgb: Vec<u8> = pixels
                .chunks_exact(4)
                .flat_map(|p| [0, 1, 2].map(|i| (u16::from(p[i]) * u16::from(p[3]) / 255) as u8))
                .collect();
            let mut out = Vec::new();
            let quality = (quality * 100.0).round().max(1.0) as u8;
            image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, quality)
                .encode(&rgb, width, height, image::ExtendedColorType::Rgb8)
                .ok()?;
            return Some(("image/jpeg", out));
        }
        let mut out = Vec::new();
        if kind == "image/webp" {
            image::codecs::webp::WebPEncoder::new_lossless(&mut out)
                .encode(&pixels, width, height, image::ExtendedColorType::Rgba8)
                .ok()?;
            return Some(("image/webp", out));
        }
        let mut encoder = png::Encoder::new(&mut out, width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_compression(png::Compression::Fast);
        let mut writer = encoder.write_header().ok()?;
        writer.write_image_data(&pixels).ok()?;
        writer.finish().ok()?;
        Some(("image/png", out))
    }
}

/// Draws in a layer of its own if it has to be blended.
fn layered(ctx: &mut RenderContext, blend: BlendMode, draw: impl FnOnce(&mut RenderContext)) {
    if blend == BlendMode::default() {
        return draw(ctx);
    }
    ctx.push_blend_layer(blend);
    draw(ctx);
    ctx.pop_layer();
}

/// Draws a shape with the current paint, after its shadow. `draw` gets the
/// distance to move the shape by.
fn blended(
    ctx: &mut RenderContext,
    state: &State,
    mut draw: impl FnMut(&mut RenderContext, Affine),
) {
    if let Some((color, blur, x, y)) = state.shadow {
        let opacity = match &state.paint {
            PaintType::Solid(paint) => paint.components[3],
            _ => 1.0,
        };
        layered(ctx, state.blend, |ctx| {
            ctx.reset_transform();
            if blur > 0.0 {
                let blur = FilterPrimitive::gaussian_blur(blur / 2.0, EdgeMode::default());
                ctx.push_filter_layer(Filter::from_primitive(blur));
            }
            ctx.set_paint(color.multiply_alpha(state.alpha * opacity));
            draw(ctx, Affine::translate((x, y)));
            if blur > 0.0 {
                ctx.reset_transform();
                ctx.pop_layer();
            }
        });
    }
    let paint = match &state.paint {
        PaintType::Solid(color) => PaintType::Solid(color.multiply_alpha(state.alpha)),
        PaintType::Gradient(gradient) => {
            PaintType::Gradient(gradient.clone().multiply_alpha(state.alpha))
        }
        PaintType::Image(image) => {
            let mut image = image.clone();
            image.sampler.alpha = state.alpha;
            PaintType::Image(image)
        }
    };
    layered(ctx, state.blend, |ctx| {
        ctx.set_paint(paint);
        draw(ctx, Affine::IDENTITY);
    });
}

fn image(pixels: &Arc<Pixmap>, smooth: bool, alpha: f32) -> PaintType {
    PaintType::Image(Image {
        image: ImageSource::Pixmap(Arc::clone(pixels)),
        sampler: ImageSampler {
            x_extend: Extend::Pad,
            y_extend: Extend::Pad,
            quality: if smooth {
                ImageQuality::Medium
            } else {
                ImageQuality::Low
            },
            alpha,
        },
    })
}

fn measure(layout: &Layout<[u8; 4]>) -> TextSize {
    let mut size = TextSize {
        width: f64::from(layout.full_width()),
        ..TextSize::default()
    };
    for run in layout.lines().flat_map(|line| line.runs()) {
        let font = run.font_metrics();
        let em = f64::from(run.font_size());
        size.ascent = size.ascent.max(f64::from(font.ascent));
        size.descent = size.descent.max(f64::from(font.descent));
        size.letters_above = size
            .letters_above
            .max(font.cap_height.map_or(em * 0.72, f64::from));
        size.letters_below = size.letters_below.max(em * 0.02);
    }
    size
}

fn about(kind: ImageAlphaType) -> PixelMetadata {
    PixelMetadata::new(kind, true)
}

/// Runs `work` with a stack that deeply nested SVGs need.
fn with_room<T: Send>(work: impl FnOnce() -> Option<T> + Send) -> Option<T> {
    std::thread::scope(|scope| {
        let thread = std::thread::Builder::new().stack_size(64 << 20);
        thread.spawn_scoped(scope, work).ok()?.join().ok()?
    })
}

fn svg(file: &[u8]) -> Option<usvg::Tree> {
    let start = &file[..file.len().min(4096)];
    let text = String::from_utf8_lossy(start);
    if !text.contains("<svg") {
        return None;
    }
    let mut resolvers = usvg::Resolvers::default();
    // Never from the disk, which is what it does by itself.
    resolvers.image_href.resolve_string = Box::new(|_, _, _| None);
    usvg::Tree::from_data(file, &usvg::Options::default(), &resolvers).ok()
}

/// The size of an image file.
pub fn image_size(file: &[u8]) -> Option<(u32, u32)> {
    let reader = image::ImageReader::new(Cursor::new(file)).with_guessed_format();
    if let Some(size) = reader.ok().and_then(|r| r.into_dimensions().ok()) {
        return Some(size);
    }
    let size = with_room(|| Some(svg(file)?.size()))?;
    Some((
        size.width().round().max(1.0) as u32,
        size.height().round().max(1.0) as u32,
    ))
}

fn decode(file: &[u8], width: u32, height: u32) -> Option<Pixmap> {
    let (w, h) = (u16::try_from(width).ok()?, u16::try_from(height).ok()?);
    let reader = image::ImageReader::new(Cursor::new(file)).with_guessed_format();
    let (rgba, kind) = match reader.ok().and_then(|r| r.decode().ok()) {
        Some(image) => (image.into_rgba8().into_raw(), ImageAlphaType::Alpha),
        None => with_room(|| {
            let tree = svg(file)?;
            if crate::limits::too_heavy(&tree) {
                return None;
            }
            let scale = Affine::scale_non_uniform(
                f64::from(width) / f64::from(tree.size().width()),
                f64::from(height) / f64::from(tree.size().height()),
            );
            let mut out = Vec::new();
            VelloCpuImageRenderer::new(width, height).render_to_vec(
                |scene| anyrender_svg::render_svg_tree(scene, &tree, scale),
                &mut out,
            );
            Some((out, ImageAlphaType::Alpha))
        })?,
    };
    if rgba.len() != usize::from(w) * usize::from(h) * 4 {
        return None;
    }
    Some(Pixmap::from_parts(rgba, w, h, about(kind)))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use std::time::Duration;

    use super::*;

    fn soon() -> Instant {
        Instant::now() + Duration::from_secs(5)
    }

    #[test]
    fn colors_and_fonts_are_read_as_in_css() {
        assert_eq!(css_color("hsl(120 100% 50% / 50%)"), Some([0, 255, 0, 128]));
        assert_eq!(css_color("rebeccapurple"), Some([102, 51, 153, 255]));
        assert_eq!(css_color("url(x)"), None);
        let font = Font::parse("italic small-caps 600 1.5em/2 \"A B\", serif");
        assert_eq!((font.size, font.weight), (24.0, 600.0));
        assert_eq!(
            (font.style, font.family),
            (FontStyle::Italic, "\"A B\", serif")
        );
    }

    #[test]
    fn pictures_have_limits() {
        let mut painter = Painter::new();
        assert_eq!(painter.make(MAX_SIDE + 1, 1), None);
        let kept: Vec<_> = (0..200).map_while(|_| painter.make(4096, 512)).collect();
        assert_eq!(kept.len(), MAX_BYTES / (4096 * 512 * 4));
        painter.discard(kept[0]);
        assert!(painter.make(4096, 512).is_some());
        assert_eq!(painter.decode(b"<html><svg></svg>".to_vec()), None);
    }

    #[test]
    fn svg_files_cannot_read_the_disk() {
        let mut painter = Painter::new();
        let file = std::env::temp_dir().join("headless-chicken-canvas-test.png");
        let red = painter.make(4, 4).unwrap();
        painter.draw(
            red,
            &[
                5., 0., 255., 0., 0., 255., 6., 0., 4., 0., 0., 0., 1., 4., 0., 1., 4., 4., 1., 0.,
                4.,
            ],
            &[],
            soon(),
        );
        std::fs::write(&file, painter.encode(red, "image/png", 0.0).unwrap().1).unwrap();
        let svg = format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="4" height="4"><image href="{}" width="4" height="4"/></svg>"#,
            file.display()
        );
        let (id, ..) = painter.decode(svg.into_bytes()).unwrap();
        let pixels = painter.read(id, 0, 0, 4, 4).unwrap();
        std::fs::remove_file(&file).unwrap();
        assert!(pixels.iter().all(|&byte| byte == 0));
    }

    /// Whatever a script sends, drawing ends and nothing panics.
    #[test]
    fn odd_commands_do_no_harm() {
        let mut painter = Painter::new();
        let mut seed = 1u64;
        let mut random = move |below: u64| {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
            (seed >> 33) % below
        };
        let texts = ["12px serif".to_owned(), "text \u{5d0}\u{1f600}".to_owned()];
        for _ in 0..300 {
            let id = painter
                .make(1 + random(80) as u32, 1 + random(80) as u32)
                .unwrap();
            let commands: Vec<f64> = (0..random(200))
                .map(|_| match random(12) {
                    0 => f64::NAN,
                    1 => 1e300,
                    2 => -1e6,
                    3 => random(1000) as f64 / 7.0,
                    _ => random(12) as f64,
                })
                .collect();
            painter.draw(id, &commands, &texts, soon());
            painter.discard(id);
        }
        let id = painter.make(10, 10).unwrap();
        assert!(!painter.draw(id, &[1.0; 10], &[], Instant::now() - Duration::from_secs(1)));
    }
}
