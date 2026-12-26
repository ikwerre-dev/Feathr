//! Keeps single pages from using up the machine while they are drawn.
//!
//! The painter goes through every dash of a line and every tile of a spaced
//! background, including the ones outside the picture. A few bytes of CSS
//! can ask for billions of them.

use std::io::Cursor;

use blitz_dom::node::{ImageData, SpecialElementData};
use blitz_dom::{BaseDocument, Node, NodeId};
use style::properties::ComputedValues;
use style::values::computed::{BorderStyle, Length, OutlineStyle};
use style::values::generics::text::GenericTextDecorationInset;
use style::values::specified::background::BackgroundRepeatKeyword;
use usvg::tiny_skia_path::{PathSegment, Point};

use crate::RenderError;

/// Most pixels the images of one page may have together. Decoded, each takes
/// four bytes, however small the file is.
pub(crate) const MAX_IMAGE_PIXELS: u64 = 50_000_000;

/// Most dots and dashes drawn on one page.
const MAX_MARKS: f64 = 300_000.0;

/// Largest WOFF font accepted, unpacked. The decoder limits WOFF2 itself.
const MAX_FONT_BYTES: u64 = 32 * 1024 * 1024;

/// Whether a downloaded file may be decoded; takes the pixels of images from
/// the budget. Refuses compressed SVG: it can unpack to any size, and servers
/// send it with a `Content-Encoding`, which the fetcher already undid.
pub(crate) fn admit(body: &[u8], left: &mut u64) -> bool {
    if body.starts_with(&[0x1f, 0x8b]) || unpacked_woff(body) > MAX_FONT_BYTES {
        return false;
    }
    match left.checked_sub(image_pixels(body)) {
        Some(rest) => {
            *left = rest;
            true
        }
        None => false,
    }
}

/// Pixels of an image inside an SVG that count as much as one dash.
const PIXELS_PER_MARK: f64 = 100.0;

/// Pixels of a raster image; 0 for anything else.
fn image_pixels(body: &[u8]) -> u64 {
    image::ImageReader::new(Cursor::new(body))
        .with_guessed_format()
        .ok()
        .and_then(|reader| reader.into_dimensions().ok())
        .map_or(0, |(width, height)| u64::from(width) * u64::from(height))
}

/// The size a WOFF (version 1) font says it unpacks to; 0 for anything else.
fn unpacked_woff(body: &[u8]) -> u64 {
    const HEADER: usize = 44;
    const ENTRY: usize = 20;
    let Some(directory) = body.get(HEADER..).filter(|_| body.starts_with(b"wOFF")) else {
        return 0;
    };
    let tables = usize::from(u16::from_be_bytes([body[12], body[13]]));
    directory
        .chunks_exact(ENTRY)
        .take(tables)
        .map(|e| u64::from(u32::from_be_bytes([e[12], e[13], e[14], e[15]])))
        .sum()
}

/// Draws lines solid and backgrounds tiled where a laid-out page asks for
/// too many dashes or tiles, and leaves out such SVGs.
pub(crate) fn simplify(doc: &mut BaseDocument) -> Result<(), RenderError> {
    let heavy = heavy_svgs(doc);
    for id in heavy {
        if let Some(el) = doc.get_node_mut(id).and_then(Node::element_data_mut) {
            if matches!(el.special_data, SpecialElementData::Image(_)) {
                el.special_data = SpecialElementData::None;
            }
            for image in el.background_images.iter_mut() {
                *image = None;
            }
            for image in el.mask_images.iter_mut() {
                *image = None;
            }
        }
    }
    let excess = excess_marks(doc);
    if excess.is_empty() {
        return Ok(());
    }
    let mut mutator = doc.mutate();
    for (id, property, value) in excess {
        mutator.set_style_property(id, property, value);
    }
    drop(mutator);
    doc.resolve_at_frame_time();
    // Only a page that insists (`!important`) is still over the limit.
    if excess_marks(doc).is_empty() {
        Ok(())
    } else {
        Err(RenderError::TooSlow)
    }
}

/// Style changes that bring the page's dots, dashes and tiles within bounds.
fn excess_marks(doc: &BaseDocument) -> Vec<(NodeId, &'static str, &'static str)> {
    let mut left = MAX_MARKS;
    // Written so that infinite and undefined counts are too many.
    let mut afford = |marks: f64| {
        let ok = marks <= left;
        if ok {
            left -= marks;
        }
        ok
    };
    let mut excess = Vec::new();
    let mut widest_char = None;
    for (id, node) in doc.tree().iter() {
        let Some(style) = node.primary_styles() else {
            continue;
        };
        if !afford(border_marks(node, &style)) {
            excess.push((id, "border-style", "solid"));
        }
        if !afford(outline_marks(node, &style)) {
            excess.push((id, "outline-style", "solid"));
        }
        let spaced = style.get_background().background_repeat.0.iter().any(|r| {
            r.0 == BackgroundRepeatKeyword::Space || r.1 == BackgroundRepeatKeyword::Space
        });
        if spaced {
            excess.push((id, "background-repeat", "repeat"));
        }
        if has_broken_underline(&style) {
            let widest = *widest_char.get_or_insert_with(|| widest_char_of(doc));
            if !matches!(
                style.get_text().text_decoration_inset,
                GenericTextDecorationInset::Auto
            ) {
                // A negative one makes the line longer than the text.
                excess.push((id, "text-decoration-inset", "auto"));
            }
            // Lines are at least a pixel thick, and so are the gaps.
            if !afford(chars_below(doc, id) as f64 * widest / 2.0) {
                excess.push((id, "text-decoration-style", "solid"));
            }
        }
    }
    excess
}

fn broken(style: BorderStyle) -> bool {
    matches!(style, BorderStyle::Dotted | BorderStyle::Dashed)
}

/// Dots or dashes along `length`: each and the gap after it are at least as
/// long as the line is thick.
fn marks(length: f32, thickness: f32) -> f64 {
    f64::from(length) / (2.0 * f64::from(thickness))
}

fn border_marks(node: &Node, style: &ComputedValues) -> f64 {
    let border = style.get_border();
    let layout = node.final_layout();
    let (size, width) = (layout.size, layout.border);
    [
        (border.border_top_style, width.top, size.width),
        (border.border_bottom_style, width.bottom, size.width),
        (border.border_left_style, width.left, size.height),
        (border.border_right_style, width.right, size.height),
    ]
    .into_iter()
    .filter(|(style, thickness, _)| broken(*style) && *thickness > 0.0)
    .map(|(_, thickness, length)| marks(length, thickness))
    .sum()
}

fn outline_marks(node: &Node, style: &ComputedValues) -> f64 {
    let outline = style.get_outline();
    let thickness = outline.outline_width.0.to_f32_px();
    match outline.outline_style {
        OutlineStyle::BorderStyle(style) if broken(style) && thickness > 0.0 => {
            let size = node.final_layout().size;
            let away = outline.outline_offset.to_f32_px().max(0.0) + thickness;
            marks(2.0 * (size.width + size.height) + 8.0 * away, thickness)
        }
        _ => 0.0,
    }
}

fn has_broken_underline(style: &ComputedValues) -> bool {
    use style::computed_values::text_decoration_style::T as Line;
    let text = style.get_text();
    !text.text_decoration_line.is_empty()
        && matches!(
            text.text_decoration_style,
            Line::Dotted | Line::Dashed | Line::Wavy
        )
}

/// About the most room one character takes anywhere on the page.
fn widest_char_of(doc: &BaseDocument) -> f64 {
    let mut widest = 0.0f64;
    for (_, node) in doc.tree().iter() {
        let Some(style) = node.primary_styles() else {
            continue;
        };
        let font = style.get_font().font_size.computed_size();
        let text = style.get_inherited_text();
        let spacing = |length: &style::values::computed::LengthPercentage| {
            f64::from(length.resolve(Length::new(font.px())).px().abs())
        };
        let char =
            f64::from(font.px()) + spacing(&text.letter_spacing.0) + spacing(&text.word_spacing);
        widest = widest.max(char);
    }
    widest
}

fn chars_below(doc: &BaseDocument, id: NodeId) -> usize {
    let mut chars = 0;
    let mut rest = vec![id];
    while let Some(node) = rest.pop().and_then(|id| doc.get_node(id)) {
        if let Some(text) = node.text_data() {
            chars += text.content.len();
        }
        rest.extend(node.children.iter().copied());
    }
    chars
}

/// Elements showing an SVG with too many dashes or pixels.
fn heavy_svgs(doc: &BaseDocument) -> Vec<NodeId> {
    let mut left = MAX_MARKS;
    let mut heavy = Vec::new();
    for (id, node) in doc.tree().iter() {
        let Some(el) = node.element_data() else {
            continue;
        };
        let backgrounds = el.background_images.iter().chain(el.mask_images.iter());
        let backgrounds = backgrounds
            .flatten()
            .filter_map(|image| match &image.image {
                ImageData::Svg(svg) => Some(&*svg.tree),
                _ => None,
            });
        let marks: f64 = el
            .svg_data()
            .into_iter()
            .chain(backgrounds)
            .map(dashes)
            .sum();
        if marks <= left {
            left -= marks;
        } else {
            heavy.push(id);
        }
    }
    heavy
}

/// Whether drawing an SVG by itself is too much work.
pub(crate) fn too_heavy(tree: &usvg::Tree) -> bool {
    let work = dashes(tree);
    work.is_nan() || work > MAX_MARKS
}

/// The work of drawing an SVG, in dashes.
fn dashes(tree: &usvg::Tree) -> f64 {
    fn visit(group: &usvg::Group, depth: usize) -> f64 {
        // Drawing recurses as well.
        if depth > 256 {
            return f64::INFINITY;
        }
        let mut total = 0.0;
        for node in group.children() {
            if let usvg::Node::Path(path) = node
                && let Some(dashes) = path.stroke().and_then(usvg::Stroke::dasharray)
            {
                let period: f32 = dashes.iter().sum();
                total += length(path.data()) / f64::from(period) * dashes.len() as f64;
            }
            if let usvg::Node::Image(image) = node {
                use usvg::ImageKind::{GIF, JPEG, PNG, SVG, WEBP};
                total += match image.kind() {
                    JPEG(data) | PNG(data) | GIF(data) | WEBP(data) => {
                        image_pixels(data) as f64 / PIXELS_PER_MARK
                    }
                    SVG(_) => 0.0,
                };
            }
            if let usvg::Node::Group(group) = node {
                total += visit(group, depth + 1);
            }
            node.subroots(|root| total += visit(root, depth + 1));
        }
        total
    }
    visit(tree.root(), 0)
}

/// Upper bound of a path's length: that of its control points.
fn length(path: &usvg::tiny_skia_path::Path) -> f64 {
    let (mut total, mut at, mut start) = (0.0, Point::zero(), Point::zero());
    let mut go = |to: Point, at: &mut Point| {
        total += f64::from(to.x - at.x).hypot(f64::from(to.y - at.y));
        *at = to;
    };
    for segment in path.segments() {
        match segment {
            PathSegment::MoveTo(p) => (at, start) = (p, p),
            PathSegment::LineTo(p) => go(p, &mut at),
            PathSegment::QuadTo(a, p) => [a, p].into_iter().for_each(|p| go(p, &mut at)),
            PathSegment::CubicTo(a, b, p) => [a, b, p].into_iter().for_each(|p| go(p, &mut at)),
            PathSegment::Close => go(start, &mut at),
        }
    }
    total
}
