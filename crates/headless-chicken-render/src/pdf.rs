//! Pages as PDF documents, with text that can be selected and searched.
//!
//! The renderer's drawing commands are recorded once and then written out
//! page by page, with page breaks between lines of text and not through them.
//! Shapes, gradients and text stay sharp at every size. Glyphs become small
//! programs of the document itself (Type 3 fonts), so every font format
//! works and only the glyphs in use are included. What PDF has no words for
//! (blurs and other filters, colour emoji) is drawn as pictures.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::io::Write as _;
use std::time::Instant;

use anyrender::recording::{BoxShadowCommand, GlyphRunCommand, RenderCommand};
use anyrender::{BoxShadowKind, ImageRenderer, MaskMode, Paint, PaintScene, Scene};
use anyrender_vello_cpu::VelloCpuImageRenderer;
use blitz_html::HtmlDocument;
use flate2::Compression;
use flate2::write::ZlibEncoder;
use kurbo::{Affine, BezPath, Cap, Join, PathEl, Point, Rect, Shape, Stroke};
use peniko::color::{HueDirection, Srgb};
use peniko::{
    Color, Extend, Fill, FontData, Gradient, GradientKind, ImageAlphaType, ImageBrush, ImageData,
    ImageFormat, Mix, Style,
};
use serde::{Deserialize, Serialize};
use skrifa::instance::{LocationRef, NormalizedCoord, Size};
use skrifa::outline::{DrawSettings, OutlinePen};
use skrifa::raw::TableProvider;
use skrifa::raw::tables::gsub::{LigatureSubst, SingleSubst, SubstitutionSubtables};
use skrifa::{FontRef, GlyphId, MetadataProvider};
use url::Url;

use crate::{PAINT_BUDGET, RenderError, ResourceFetcher};

/// Most pages a document gets; what is further down is left out.
const MAX_PAGES: usize = 300;
/// Most parts of a page drawn as pictures because of filters.
const MAX_PICTURES: usize = 64;
/// Most links that can be clicked.
const MAX_LINKS: usize = 5_000;
/// Device pixels per CSS pixel in such pictures.
const PICTURE_SCALE: f64 = 2.0;
/// Characters in one font of the document; a font here has 256 at most.
const PER_FONT: usize = 255;
/// Most joined letters and other shapes looked up in a font.
const MAX_VARIANTS: usize = 200_000;
/// Most times a repeating gradient or picture is repeated.
const MAX_REPEATS: f64 = 200.0;

/// The size of the pages of a document.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Paper {
    /// 210 by 297 mm.
    #[default]
    A4,
    /// 297 by 420 mm.
    A3,
    /// 148 by 210 mm.
    A5,
    /// 8.5 by 11 inches.
    Letter,
    /// 8.5 by 14 inches.
    Legal,
}

impl Paper {
    /// Width and height in points, 72 to the inch.
    fn points(self) -> (f64, f64) {
        match self {
            Self::A4 => (595.276, 841.89),
            Self::A3 => (841.89, 1190.551),
            Self::A5 => (419.528, 595.276),
            Self::Letter => (612.0, 792.0),
            Self::Legal => (612.0, 1008.0),
        }
    }
}

/// How a page is put on paper.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PdfOptions {
    /// The paper size.
    pub paper: Paper,
    /// Width and height of other paper in millimetres, instead of `paper`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size: Option<[f64; 2]>,
    /// Paper on its long side.
    pub landscape: bool,
    /// Empty space around the page, in millimetres.
    pub margin: f64,
    /// Width in CSS pixels the page is laid out for, 200 to 4096, then
    /// scaled to fit the paper. By default what fits at full size, about 720
    /// for A4: many sites show their layout for tablets.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    /// Maximum subresources (stylesheets, fonts, images) loaded.
    pub max_resources: usize,
}

impl Default for PdfOptions {
    fn default() -> Self {
        Self {
            paper: Paper::A4,
            size: None,
            landscape: false,
            margin: 10.0,
            width: None,
            max_resources: 128,
        }
    }
}

/// A page of paper in CSS pixels and points.
#[derive(Clone, Copy)]
pub(crate) struct Sheet {
    /// Paper size and margin in points.
    paper: (f64, f64),
    margin: f64,
    /// Points per CSS pixel.
    scale: f64,
    /// Size of what fits in between the margins, in CSS pixels.
    pub(crate) width: u32,
    pub(crate) height: u32,
}

impl PdfOptions {
    pub(crate) fn sheet(&self) -> Sheet {
        let (mut w, mut h) = match self.size {
            Some([w, h]) if w.is_finite() && h.is_finite() => {
                let points = |mm: f64| mm.clamp(20.0, 5_000.0) * 72.0 / 25.4;
                (points(w), points(h))
            }
            _ => self.paper.points(),
        };
        if self.landscape {
            (w, h) = (h, w);
        }
        let margin = if self.margin.is_finite() {
            (self.margin * 72.0 / 25.4).clamp(0.0, w.min(h) * 0.4)
        } else {
            0.0
        };
        let (inner_w, inner_h) = (w - 2.0 * margin, h - 2.0 * margin);
        let width = match self.width {
            Some(width) => width.clamp(200, 4096),
            None => (inner_w / 0.75).round() as u32,
        };
        let scale = inner_w / f64::from(width);
        Sheet {
            paper: (w, h),
            margin,
            scale,
            width,
            height: (inner_h / scale).floor().max(1.0) as u32,
        }
    }
}

/// A finished document.
#[derive(Debug, Clone)]
pub struct Pdf {
    /// The contents of the file.
    pub bytes: Vec<u8>,
    /// Number of pages.
    pub pages: usize,
    /// Subresources loaded.
    pub resources_loaded: usize,
    /// Subresources that failed or were skipped.
    pub resources_failed: usize,
}

/// Something to click, or a heading: where it is and what it is.
struct Place {
    rect: Rect,
    text: String,
    /// Level of a heading.
    level: usize,
}

/// Writes the laid out `doc` as a document. Returns it with its page count.
pub(crate) fn write(
    doc: &mut HtmlDocument,
    sheet: Sheet,
    height: f64,
    base_url: Option<&Url>,
    fetcher: &dyn ResourceFetcher,
) -> Result<(Vec<u8>, usize), RenderError> {
    let started = Instant::now();
    let height = height.min(f64::from(sheet.height) * MAX_PAGES as f64);
    let mut scene = Scene::new();
    let whole = height.ceil() as u32;
    blitz_paint::paint_scene(&mut scene, doc, 1.0, sheet.width, whole.max(1), 0, 0);

    let breaks = page_breaks(&scene.commands, height, f64::from(sheet.height));
    let (links, headings) = places(doc, base_url);
    let mut w = Writer::default();
    let [catalog, tree, resources] = [w.reserve(), w.reserve(), w.reserve()];
    let mut pages = Vec::new();
    for pair in breaks.windows(2) {
        if fetcher.cancelled() {
            return Err(RenderError::Cancelled);
        }
        if started.elapsed() > PAINT_BUDGET {
            return Err(RenderError::TooSlow);
        }
        let area = Rect::new(0.0, pair[0], f64::from(sheet.width), pair[1]);
        // From CSS pixels, y down, to points, y up.
        let to_paper = Affine::new([
            sheet.scale,
            0.0,
            0.0,
            -sheet.scale,
            sheet.margin,
            sheet.paper.1 - sheet.margin + area.y0 * sheet.scale,
        ]);
        let mut page = Content::default();
        page.matrix(to_paper);
        page.path(&area.to_path(0.1));
        page.op("W n");
        w.area = area;
        w.resources = resources;
        w.commands(&mut page, &scene.commands, Affine::IDENTITY, 0);
        let contents = w.stream("", page.out.as_bytes());
        let mut notes = String::new();
        for link in &links {
            let shown = link.rect.intersect(area);
            if shown.width() > 0.5 && shown.height() > 0.5 {
                let r = to_paper.transform_rect_bbox(shown);
                let _ = write!(
                    notes,
                    "<</Type/Annot/Subtype/Link/Border[0 0 0]/Rect[{} {} {} {}]/A<</S/URI/URI({})>>>>",
                    num(r.x0),
                    num(r.y0),
                    num(r.x1),
                    num(r.y1),
                    link.text,
                );
            }
        }
        pages.push(w.object(&format!(
            "<</Type/Page/Parent {tree} 0 R/MediaBox[0 0 {} {}]/Resources {resources} 0 R\
             /Contents {contents} 0 R/Annots[{notes}]>>",
            num(sheet.paper.0),
            num(sheet.paper.1),
        )));
    }
    w.finish_fonts();
    let mut kids = String::new();
    for page in &pages {
        let _ = write!(kids, "{page} 0 R ");
    }
    w.set(
        tree,
        &format!("<</Type/Pages/Count {}/Kids[{kids}]>>", pages.len()),
    );
    w.set(
        resources,
        &format!(
            "<</Font<<{}>>/XObject<<{}>>/Shading<<{}>>/ExtGState<<{}>>>>",
            w.fonts_used, w.pictures_used, w.shadings_used, w.states_used
        ),
    );
    let outline = w.outline(&headings, &breaks, &pages, sheet);
    w.set(
        catalog,
        &format!("<</Type/Catalog/Pages {tree} 0 R{outline}>>"),
    );
    let title = doc.find_title_node().map(|node| node.text_content());
    let info = w.object(&format!(
        "<</Title {}/Producer(Headless Chicken)>>",
        text_string(title.as_deref().unwrap_or("").trim())
    ));
    Ok((w.file(catalog, info), pages.len()))
}

/// Links and headings, with their places on the page.
fn places(doc: &HtmlDocument, base_url: Option<&Url>) -> (Vec<Place>, Vec<Place>) {
    let (mut links, mut headings) = (Vec::new(), Vec::new());
    for (id, node) in doc.tree().iter() {
        let Some(el) = node.element_data() else {
            continue;
        };
        let rect = |r: &blitz_dom::BoundingRect| Rect::new(r.x, r.y, r.x + r.width, r.y + r.height);
        match &*el.name.local {
            "a" if links.len() < MAX_LINKS => {
                let href = el.attrs().iter().find(|a| &*a.name.local == "href");
                let Some(href) = href.map(|a| a.value.trim()) else {
                    continue;
                };
                let url = match base_url {
                    Some(base) => base.join(href).ok(),
                    None => Url::parse(href).ok(),
                };
                let Some(url) =
                    url.filter(|u| matches!(u.scheme(), "http" | "https" | "mailto" | "tel"))
                else {
                    continue;
                };
                // Addresses are ASCII; these are all that mean something in
                // a string.
                let text = url.as_str().replace('(', "%28").replace(')', "%29");
                let text = text.replace('\\', "%5C");
                for r in doc.node_client_rects(id) {
                    links.push(Place {
                        rect: rect(&r),
                        text: text.clone(),
                        level: 0,
                    });
                }
            }
            name @ ("h1" | "h2" | "h3" | "h4" | "h5" | "h6") if headings.len() < MAX_LINKS => {
                let text = node.text_content();
                let words: Vec<&str> = text.split_whitespace().take(40).collect();
                if let (Some(r), false) = (doc.get_client_bounding_rect(id), words.is_empty()) {
                    if r.width > 0.0 {
                        headings.push(Place {
                            rect: rect(&r),
                            text: words.join(" "),
                            level: usize::from(name.as_bytes()[1] - b'0'),
                        });
                    }
                }
            }
            _ => {}
        }
    }
    headings.sort_by(|a, b| a.rect.y0.total_cmp(&b.rect.y0));
    (links, headings)
}

/// Where pages start and end, so that lines, pictures and small boxes stay
/// in one piece where possible.
fn page_breaks(commands: &[RenderCommand], height: f64, page: f64) -> Vec<f64> {
    let mut whole: Vec<(f64, f64)> = Vec::new();
    for command in commands {
        let (bounds, most) = match command {
            RenderCommand::GlyphRun(run) => (run_bounds(run), page * 0.5),
            RenderCommand::Fill(fill) => {
                let most = match fill.brush {
                    Paint::Image(_) => page * 0.7,
                    _ => page * 0.15,
                };
                let bounds = fill.shape.control_box();
                (fill.transform.transform_rect_bbox(bounds), most)
            }
            _ => continue,
        };
        if bounds.height() < most && bounds.height() > 0.0 {
            whole.push((bounds.y0, bounds.y1));
        }
    }
    let mut breaks = vec![0.0];
    let mut top = 0.0;
    while top + page < height - 0.5 && breaks.len() < MAX_PAGES {
        let mut end = top + page;
        // Moving up may cut something else, so look again a few times.
        for _ in 0..20 {
            let cut = whole
                .iter()
                .filter(|(y0, y1)| *y0 < end - 0.01 && *y1 > end + 0.5)
                .map(|(y0, _)| *y0)
                .min_by(f64::total_cmp);
            match cut {
                Some(y) => end = y,
                None => break,
            }
        }
        if end < top + page * 0.3 {
            end = top + page;
        }
        breaks.push(end);
        top = end;
    }
    breaks.push(height.min(top + page).max(top + 1.0));
    breaks
}

/// About where a run of glyphs is.
fn run_bounds(run: &GlyphRunCommand) -> Rect {
    let size = f64::from(run.font_size);
    let mut bounds: Option<Rect> = None;
    for glyph in &run.glyphs {
        let (x, y) = (f64::from(glyph.x), f64::from(glyph.y));
        let r = Rect::new(x, y - size, x + size, y + size * 0.3);
        bounds = Some(bounds.map_or(r, |b| b.union(r)));
    }
    run.transform
        .transform_rect_bbox(bounds.unwrap_or(Rect::ZERO))
}

/// Drawing instructions, and the state they leave behind.
#[derive(Default)]
struct Content {
    out: String,
    /// Colour and state set last; `q` keeps and `Q` restores them.
    fill: Option<[u8; 3]>,
    state: Option<usize>,
    saved: Vec<(Option<[u8; 3]>, Option<usize>)>,
}

impl Content {
    fn op(&mut self, op: &str) {
        self.out.push_str(op);
        self.out.push('\n');
    }

    fn save(&mut self) {
        self.saved.push((self.fill, self.state));
        self.op("q");
    }

    fn restore(&mut self) {
        (self.fill, self.state) = self.saved.pop().unwrap_or_default();
        self.op("Q");
    }

    fn numbers(&mut self, numbers: impl IntoIterator<Item = f64>) {
        for n in numbers {
            self.out.push_str(&num(n));
            self.out.push(' ');
        }
    }

    fn matrix(&mut self, m: Affine) {
        if m != Affine::IDENTITY {
            self.numbers(m.as_coeffs());
            self.op("cm");
        }
    }

    fn color(&mut self, color: Color) {
        let c = color.to_rgba8();
        let rgb = [c.r, c.g, c.b];
        if self.fill != Some(rgb) {
            self.fill = Some(rgb);
            let part = rgb.map(|v| f64::from(v) / 255.0);
            self.numbers(part);
            self.op("rg");
            self.numbers(part);
            self.op("RG");
        }
    }

    fn path(&mut self, path: &BezPath) {
        let mut last = Point::ZERO;
        for el in path.elements() {
            match *el {
                PathEl::MoveTo(p) => {
                    self.numbers([p.x, p.y]);
                    self.op("m");
                    last = p;
                }
                PathEl::LineTo(p) => {
                    self.numbers([p.x, p.y]);
                    self.op("l");
                    last = p;
                }
                PathEl::QuadTo(c, p) => {
                    let a = last + (c - last) * (2.0 / 3.0);
                    let b = p + (c - p) * (2.0 / 3.0);
                    self.numbers([a.x, a.y, b.x, b.y, p.x, p.y]);
                    self.op("c");
                    last = p;
                }
                PathEl::CurveTo(a, b, p) => {
                    self.numbers([a.x, a.y, b.x, b.y, p.x, p.y]);
                    self.op("c");
                    last = p;
                }
                PathEl::ClosePath => self.op("h"),
            }
        }
    }

    fn clip(&mut self, path: &BezPath, fill: Fill) {
        if path.elements().is_empty() {
            // Nothing is inside of it.
            self.op("0 0 0 0 re W n");
            return;
        }
        self.path(path);
        self.op(match fill {
            Fill::NonZero => "W n",
            Fill::EvenOdd => "W* n",
        });
    }
}

/// How many decimals matter at 1/100 of a pixel, without trailing zeros.
fn num(n: f64) -> String {
    if !n.is_finite() {
        return "0".to_owned();
    }
    let n = n.clamp(-1e7, 1e7);
    let mut s = if n.abs() < 0.1 {
        format!("{n:.6}")
    } else {
        format!("{n:.3}")
    };
    s.truncate(s.trim_end_matches('0').trim_end_matches('.').len());
    if s == "-0" { "0".to_owned() } else { s }
}

/// A text string that may have any character.
fn text_string(text: &str) -> String {
    let mut out = "<FEFF".to_owned();
    for unit in text.encode_utf16() {
        let _ = write!(out, "{unit:04X}");
    }
    out.push('>');
    out
}

/// A font as the page uses it: file, face, variation and added weight.
#[derive(PartialEq, Eq, Hash, Clone)]
struct FontKey {
    file: u64,
    face: u32,
    coords: Vec<i16>,
    embolden: u32,
}

struct FontUse {
    data: FontData,
    /// Name of the first of the document's fonts for it; more follow.
    fonts: Vec<usize>,
    /// Code of each glyph: its place in `glyphs`.
    codes: HashMap<u32, usize>,
    glyphs: Vec<(u32, f64)>,
    /// What text each glyph stands for.
    chars: HashMap<u32, String>,
    units: f64,
    colored: bool,
}

enum Layer {
    /// Only clips: ended with `Q`.
    Clip,
    /// Drawn on its own, then onto what is below.
    Group {
        below: Content,
        clip: BezPath,
        fill: Fill,
        alpha: f32,
        blend: Mix,
    },
    /// Decides how much is kept of what is in `below` since `from`.
    Mask {
        below: Content,
        from: usize,
        clip: BezPath,
        fill: Fill,
        mode: MaskMode,
    },
}

/// A font file, a face in it, a glyph and its size.
type GlyphKey = (u64, u32, u32, u32);

#[derive(Default)]
struct Writer {
    objects: Vec<Vec<u8>>,
    resources: usize,
    /// What is on the current page, in CSS pixels.
    area: Rect,
    fonts: HashMap<FontKey, FontUse>,
    font_order: Vec<FontKey>,
    font_count: usize,
    pictures: HashMap<u64, Option<usize>>,
    emoji: HashMap<GlyphKey, Option<(usize, Rect)>>,
    states: HashMap<String, usize>,
    rasters: usize,
    fonts_used: String,
    pictures_used: String,
    shadings_used: String,
    states_used: String,
}

impl Writer {
    fn reserve(&mut self) -> usize {
        self.objects.push(Vec::new());
        self.objects.len()
    }

    fn set(&mut self, id: usize, body: &str) {
        self.objects[id - 1] = body.as_bytes().to_vec();
    }

    fn object(&mut self, body: &str) -> usize {
        self.objects.push(body.as_bytes().to_vec());
        self.objects.len()
    }

    fn stream(&mut self, extra: &str, data: &[u8]) -> usize {
        let mut packed = ZlibEncoder::new(Vec::new(), Compression::new(5));
        let packed = packed
            .write_all(data)
            .and_then(|()| packed.finish())
            .unwrap_or_default();
        self.raw_stream(&format!("{extra}/Filter/FlateDecode"), &packed)
    }

    fn raw_stream(&mut self, extra: &str, data: &[u8]) -> usize {
        let mut body = format!("<<{extra}/Length {}>>stream\n", data.len()).into_bytes();
        body.extend_from_slice(data);
        body.extend_from_slice(b"\nendstream");
        self.objects.push(body);
        self.objects.len()
    }

    fn file(self, catalog: usize, info: usize) -> Vec<u8> {
        let size: usize = self.objects.iter().map(|o| o.len() + 40).sum();
        let mut out = Vec::with_capacity(size + 200);
        out.extend_from_slice(b"%PDF-1.7\n%\xE2\xE3\xCF\xD3\n");
        let mut places = Vec::with_capacity(self.objects.len());
        for (i, object) in self.objects.iter().enumerate() {
            places.push(out.len());
            out.extend_from_slice(format!("{} 0 obj\n", i + 1).as_bytes());
            out.extend_from_slice(object);
            out.extend_from_slice(b"\nendobj\n");
        }
        let table = out.len();
        let count = places.len() + 1;
        let mut end = format!("xref\n0 {count}\n0000000000 65535 f \n");
        for place in places {
            let _ = writeln!(end, "{place:010} 00000 n ");
        }
        let _ = write!(
            end,
            "trailer\n<</Size {count}/Root {catalog} 0 R/Info {info} 0 R>>\nstartxref\n{table}\n%%EOF\n"
        );
        out.extend_from_slice(end.as_bytes());
        out
    }

    /// The headings as the document's table of contents.
    fn outline(
        &mut self,
        headings: &[Place],
        breaks: &[f64],
        pages: &[usize],
        sheet: Sheet,
    ) -> String {
        if headings.is_empty() || pages.is_empty() {
            return String::new();
        }
        let root = self.reserve();
        let ids: Vec<usize> = headings.iter().map(|_| self.reserve()).collect();
        // The parent of each: the last heading above of a higher level.
        let mut open: Vec<usize> = Vec::new();
        let mut parents = Vec::new();
        let mut children: HashMap<Option<usize>, Vec<usize>> = HashMap::new();
        for (i, heading) in headings.iter().enumerate() {
            while open
                .last()
                .is_some_and(|&o| headings[o].level >= heading.level)
            {
                open.pop();
            }
            parents.push(open.last().copied());
            children.entry(open.last().copied()).or_default().push(i);
            open.push(i);
        }
        let ends = |of: Option<usize>| match children.get(&of).map(Vec::as_slice) {
            Some([first, rest @ ..]) => format!(
                "/First {} 0 R/Last {} 0 R",
                ids[*first],
                ids[*rest.last().unwrap_or(first)]
            ),
            _ => String::new(),
        };
        let mut place_among = vec![0; headings.len()];
        for list in children.values() {
            for (at, i) in list.iter().enumerate() {
                place_among[*i] = at;
            }
        }
        for (i, heading) in headings.iter().enumerate() {
            let page = breaks[1..].partition_point(|end| *end <= heading.rect.y0);
            let page = page.min(pages.len() - 1);
            let y = sheet.paper.1 - sheet.margin - (heading.rect.y0 - breaks[page]) * sheet.scale;
            let siblings = &children[&parents[i]];
            let at = place_among[i];
            let mut body = format!(
                "<</Title {}/Parent {} 0 R/Dest[{} 0 R/XYZ 0 {} null]{}",
                text_string(&heading.text),
                parents[i].map_or(root, |p| ids[p]),
                pages[page],
                num(y.min(sheet.paper.1)),
                ends(Some(i)),
            );
            if at > 0 {
                let _ = write!(body, "/Prev {} 0 R", ids[siblings[at - 1]]);
            }
            if let Some(next) = siblings.get(at + 1) {
                let _ = write!(body, "/Next {} 0 R", ids[*next]);
            }
            if let Some(below) = children.get(&Some(i)) {
                let _ = write!(body, "/Count -{}", below.len());
            }
            body.push_str(">>");
            self.set(ids[i], &body);
        }
        let top = children.get(&None).map_or(0, Vec::len);
        let body = format!("<</Type/Outlines/Count {top}{}>>", ends(None));
        self.set(root, &body);
        format!("/Outlines {root} 0 R")
    }

    /// Sets opacity, blending or a mask for what comes next.
    fn state(&mut self, c: &mut Content, body: &str) {
        let next = self.states.len();
        let id = *self.states.entry(body.to_owned()).or_insert(next);
        if id == next {
            let _ = write!(self.states_used, "/G{id}<<{body}>>");
        }
        if c.state != Some(id) {
            c.state = Some(id);
            c.op(&format!("/G{id} gs"));
        }
    }

    fn alpha(&mut self, c: &mut Content, alpha: f32) {
        let a = num(f64::from((alpha.clamp(0.0, 1.0) * 255.0).round()) / 255.0);
        if a == "1" && c.state.is_none() {
            return;
        }
        self.state(c, &format!("/ca {a}/CA {a}"));
    }

    /// A drawing of its own, for groups and masks.
    fn form(&mut self, content: &str, gray: bool) -> usize {
        let extra = format!(
            "/Type/XObject/Subtype/Form/BBox[-9999999 -9999999 9999999 9999999]\
             /Group<</S/Transparency/I true/CS/{}>>/Resources {} 0 R",
            if gray { "DeviceGray" } else { "DeviceRGB" },
            self.resources
        );
        let id = self.stream(&extra, content.as_bytes());
        let _ = write!(self.pictures_used, "/X{id} {id} 0 R");
        id
    }

    fn off_page(&self, bounds: Rect) -> bool {
        // What only touches the edge would leave a hair line.
        (bounds.y1 <= self.area.y0 && bounds.y0 < self.area.y0)
            || (bounds.y0 >= self.area.y1 && bounds.y1 > self.area.y1)
            || bounds.x1 < self.area.x0
            || bounds.x0 > self.area.x1
    }

    fn commands(&mut self, c: &mut Content, commands: &[RenderCommand], by: Affine, depth: usize) {
        let mut layers: Vec<Layer> = Vec::new();
        let mut i = 0;
        while let Some(command) = commands.get(i) {
            i += 1;
            match command {
                RenderCommand::PushLayer(layer) => {
                    let clip = by * layer.transform * &layer.clip;
                    let end = matching_pop(commands, i);
                    let filtered = layer.filter.is_some() || layer.backdrop_filter.is_some();
                    if layer.alpha <= 0.0 || (!filtered && self.off_page(clip.control_box())) {
                        i = end;
                        continue;
                    }
                    if layer.filter.is_some() && self.rasters < MAX_PICTURES {
                        self.rasters += 1;
                        self.filtered(c, &commands[i - 1..end], by);
                        i = end;
                        continue;
                    }
                    if layer.alpha >= 1.0 && layer.blend.mix == Mix::Normal {
                        c.save();
                        c.clip(&clip, layer.fill);
                        layers.push(Layer::Clip);
                    } else {
                        layers.push(Layer::Group {
                            below: std::mem::take(c),
                            clip,
                            fill: layer.fill,
                            alpha: layer.alpha,
                            blend: layer.blend.mix,
                        });
                    }
                }
                RenderCommand::PushClipLayer(layer) => {
                    let clip = by * layer.transform * &layer.clip;
                    if self.off_page(clip.control_box()) {
                        i = matching_pop(commands, i);
                        continue;
                    }
                    c.save();
                    c.clip(&clip, layer.fill);
                    layers.push(Layer::Clip);
                }
                RenderCommand::PushMaskLayer(layer) => {
                    // What is masked: all in the group around it.
                    let from = match layers.last() {
                        Some(Layer::Clip) => clip_start(&c.out),
                        _ => 0,
                    };
                    layers.push(Layer::Mask {
                        below: std::mem::take(c),
                        from,
                        clip: by * layer.transform * &layer.clip,
                        fill: layer.fill,
                        mode: layer.mode,
                    });
                }
                RenderCommand::PopLayer => {
                    if let Some(layer) = layers.pop() {
                        self.end_layer(c, layer);
                    }
                }
                RenderCommand::Fill(fill) => {
                    let path = by * fill.transform * &fill.shape;
                    let bounds = path.control_box();
                    if self.off_page(bounds) {
                        continue;
                    }
                    let brush = by * fill.transform * fill.brush_transform.unwrap_or_default();
                    self.fill(c, &path, fill.fill, &fill.brush, brush, 1.0, depth);
                }
                RenderCommand::Stroke(stroke) => {
                    let to = by * stroke.transform;
                    let width = stroke.style.width;
                    let bounds = stroke.shape.control_box().inflate(width, width);
                    if self.off_page(to.transform_rect_bbox(bounds)) {
                        continue;
                    }
                    match &stroke.brush {
                        Paint::Solid(color) => {
                            self.stroke(c, &stroke.shape, &stroke.style, to, *color, 1.0);
                        }
                        brush => {
                            let path = kurbo::stroke(
                                stroke.shape.elements().iter().copied(),
                                &stroke.style,
                                &kurbo::StrokeOpts::default(),
                                0.1,
                            );
                            let brush_to = to * stroke.brush_transform.unwrap_or_default();
                            let path = to * path;
                            self.fill(c, &path, Fill::NonZero, brush, brush_to, 1.0, depth);
                        }
                    }
                }
                RenderCommand::GlyphRun(run) => {
                    let bounds = by.transform_rect_bbox(run_bounds(run));
                    if !self.off_page(bounds) {
                        self.glyphs(c, run, by, depth);
                    }
                }
                RenderCommand::BoxShadow(shadow) => self.shadow(c, shadow, by),
            }
        }
        while let Some(layer) = layers.pop() {
            self.end_layer(c, layer);
        }
    }

    fn end_layer(&mut self, c: &mut Content, layer: Layer) {
        match layer {
            Layer::Clip => c.restore(),
            Layer::Group {
                below,
                clip,
                fill,
                alpha,
                blend,
            } => {
                let content = std::mem::replace(c, below);
                if content.out.is_empty() {
                    return;
                }
                let form = self.form(&content.out, false);
                c.save();
                c.clip(&clip, fill);
                let a = num(f64::from(alpha.clamp(0.0, 1.0)));
                let state = format!("/ca {a}/CA {a}/BM/{}", blend_name(blend));
                self.state(c, &state);
                c.op(&format!("/X{form} Do"));
                c.restore();
            }
            Layer::Mask {
                below,
                from,
                clip,
                fill,
                mode,
            } => {
                let content = std::mem::replace(c, below);
                let masked = c.out.split_off(from);
                (c.fill, c.state) = (None, None);
                let mut mask = Content::default();
                mask.clip(&clip, fill);
                mask.out.push_str(&content.out);
                let masked = self.form(&masked, false);
                let mask = self.form(&mask.out, false);
                let kind = match mode {
                    MaskMode::Alpha => "Alpha",
                    MaskMode::Luminance => "Luminosity",
                };
                c.save();
                self.state(c, &format!("/SMask<</S/{kind}/G {mask} 0 R>>"));
                c.op(&format!("/X{masked} Do"));
                c.restore();
            }
        }
    }

    fn stroke(
        &mut self,
        c: &mut Content,
        path: &BezPath,
        style: &Stroke,
        to: Affine,
        color: Color,
        alpha: f32,
    ) {
        let alpha = color.components[3] * alpha;
        if alpha <= 0.0 || style.width <= 0.0 {
            return;
        }
        c.save();
        self.alpha(c, alpha);
        c.color(color);
        c.matrix(to);
        c.numbers([style.width]);
        c.op("w");
        c.op(match style.join {
            Join::Miter => "0 j",
            Join::Round => "1 j",
            Join::Bevel => "2 j",
        });
        c.op(match style.start_cap {
            Cap::Butt => "0 J",
            Cap::Round => "1 J",
            Cap::Square => "2 J",
        });
        c.numbers([style.miter_limit.max(1.0)]);
        c.op("M");
        if style.dash_pattern.iter().sum::<f64>() > 0.0 {
            c.out.push('[');
            c.numbers(style.dash_pattern.iter().map(|d| d.max(0.0)));
            c.out.push_str("] ");
            c.numbers([style.dash_offset.max(0.0)]);
            c.op("d");
        }
        c.path(path);
        c.op("S");
        c.restore();
    }

    #[allow(clippy::too_many_arguments)]
    fn fill(
        &mut self,
        c: &mut Content,
        path: &BezPath,
        rule: Fill,
        brush: &Paint,
        to: Affine,
        alpha: f32,
        depth: usize,
    ) {
        if path.elements().is_empty() {
            return;
        }
        match brush {
            Paint::Solid(color) => {
                let alpha = color.components[3] * alpha;
                if alpha <= 0.0 {
                    return;
                }
                self.alpha(c, alpha);
                c.color(*color);
                c.path(path);
                c.op(match rule {
                    Fill::NonZero => "f",
                    Fill::EvenOdd => "f*",
                });
            }
            Paint::Gradient(gradient) => {
                c.save();
                c.clip(path, rule);
                self.gradient(c, gradient, to, path.control_box(), alpha);
                c.restore();
            }
            Paint::Image(image) => {
                c.save();
                c.clip(path, rule);
                self.image(c, image, to, path.control_box(), alpha);
                c.restore();
            }
            Paint::Pattern(pattern) if depth < 3 => {
                let mut tiles = Scene::new();
                anyrender::fill_pattern_tiles(
                    &mut tiles,
                    pattern,
                    rule,
                    Affine::IDENTITY,
                    Some(to),
                    path,
                    Some(self.area),
                );
                self.commands(c, &tiles.commands, Affine::IDENTITY, depth + 1);
            }
            Paint::Pattern(_) | Paint::Resource(_) | Paint::Custom(_) => {}
        }
    }

    fn gradient(
        &mut self,
        c: &mut Content,
        gradient: &Gradient,
        to: Affine,
        bounds: Rect,
        alpha: f32,
    ) {
        if to.determinant().abs() < 1e-12 || gradient.stops.is_empty() {
            return;
        }
        let seen = to.inverse().transform_rect_bbox(bounds);
        let stops = ramp(gradient);
        let clear = stops.iter().any(|(_, color)| color.components[3] < 0.999);
        let (kind, coords, stops) = match gradient.kind {
            GradientKind::Linear(line) => {
                let along = line.end - line.start;
                let length = along.hypot2();
                if length < 1e-9 {
                    return;
                }
                let corners = [
                    (seen.x0, seen.y0),
                    (seen.x1, seen.y0),
                    (seen.x0, seen.y1),
                    (seen.x1, seen.y1),
                ];
                let at = corners.map(|p| (Point::from(p) - line.start).dot(along) / length);
                let from = at.iter().copied().fold(f64::MAX, f64::min);
                let until = at.iter().copied().fold(f64::MIN, f64::max);
                let (from, until, stops) = repeated(stops, gradient.extend, from, until);
                let (a, b) = (line.start + along * from, line.start + along * until);
                (2, vec![a.x, a.y, b.x, b.y], stops)
            }
            GradientKind::Radial(r) => {
                let (r0, r1) = (f64::from(r.start_radius), f64::from(r.end_radius));
                let far = [
                    (seen.x0, seen.y0),
                    (seen.x1, seen.y0),
                    (seen.x0, seen.y1),
                    (seen.x1, seen.y1),
                ]
                .map(|p| (Point::from(p) - r.end_center).hypot())
                .into_iter()
                .fold(0.0, f64::max);
                let until = (far - r0) / (r1 - r0).max(1e-3);
                let (_, until, stops) = repeated(stops, gradient.extend, 0.0, until);
                let end = r.start_center + (r.end_center - r.start_center) * until;
                let coords = vec![
                    r.start_center.x,
                    r.start_center.y,
                    r0,
                    end.x,
                    end.y,
                    (r0 + (r1 - r0) * until).max(0.0),
                ];
                (3, coords, stops)
            }
            GradientKind::Sweep(sweep) => {
                // Slices, as there is no such thing in PDF.
                let radius =
                    (seen.width() + seen.height()) + (seen.center() - sweep.center).hypot() * 2.0;
                let (a0, a1) = (f64::from(sweep.start_angle), f64::from(sweep.end_angle));
                let steps = 180;
                for i in 0..steps {
                    let angle = f64::from(i) / f64::from(steps) * std::f64::consts::TAU;
                    let next = f64::from(i + 1) / f64::from(steps) * std::f64::consts::TAU;
                    let middle = (angle + next) / 2.0;
                    let mut t = (middle - a0) / (a1 - a0).max(1e-6);
                    if gradient.extend != Extend::Pad {
                        t = t.rem_euclid(1.0);
                    }
                    let color = color_at(&stops, t as f32);
                    // A little wider, so nothing shows in between.
                    let next = if clear { next } else { next + 0.01 };
                    let mut slice = BezPath::new();
                    slice.move_to(sweep.center);
                    for a in [angle, next] {
                        slice.line_to(sweep.center + kurbo::Vec2::from_angle(a) * radius);
                    }
                    slice.close_path();
                    let shown = color.components[3] * alpha;
                    if shown > 0.0 {
                        self.alpha(c, shown);
                        c.color(color);
                        c.path(&(to * slice));
                        c.op("f");
                    }
                }
                return;
            }
        };
        let list = coords.iter().map(|v| num(*v) + " ").collect::<String>();
        let shading = |w: &mut Self, gray: bool| {
            let id = w.object(&format!(
                "<</ShadingType {kind}/ColorSpace/{}/Coords[{list}]/Extend[true true]/Function {}>>",
                if gray { "DeviceGray" } else { "DeviceRGB" },
                function(&stops, gray)
            ));
            let _ = write!(w.shadings_used, "/S{id} {id} 0 R");
            id
        };
        let colors = shading(self, false);
        c.matrix(to);
        if clear {
            let alphas = shading(self, true);
            let form = self.form(&format!("/S{alphas} sh"), true);
            let a = num(f64::from(alpha));
            let mask = format!("/ca {a}/SMask<</S/Luminosity/G {form} 0 R>>");
            self.state(c, &mask);
        } else {
            self.alpha(c, alpha);
        }
        c.op(&format!("/S{colors} sh"));
    }

    fn image(&mut self, c: &mut Content, brush: &ImageBrush, to: Affine, bounds: Rect, alpha: f32) {
        let Some(id) = self.picture(&brush.image) else {
            return;
        };
        if to.determinant().abs() < 1e-12 {
            return;
        }
        let alpha = alpha * brush.sampler.alpha;
        self.alpha(c, alpha);
        let (w, h) = (f64::from(brush.image.width), f64::from(brush.image.height));
        let seen = to.inverse().transform_rect_bbox(bounds);
        let range = |extend: Extend, from: f64, until: f64, size: f64| {
            if extend == Extend::Pad {
                return (0.0, 1.0);
            }
            let first = (from / size).floor().max(-MAX_REPEATS);
            (first, (until / size).ceil().min(first + MAX_REPEATS))
        };
        let (x0, x1) = range(brush.sampler.x_extend, seen.x0, seen.x1, w);
        let (y0, y1) = range(brush.sampler.y_extend, seen.y0, seen.y1, h);
        for row in y0 as i64..y1 as i64 {
            for column in x0 as i64..x1 as i64 {
                let at = Affine::translate((column as f64 * w, row as f64 * h));
                let tile = to * at;
                if self.off_page(tile.transform_rect_bbox(Rect::new(0.0, 0.0, w, h))) {
                    continue;
                }
                c.save();
                c.matrix(tile * Affine::new([w, 0.0, 0.0, -h, 0.0, h]));
                c.op(&format!("/X{id} Do"));
                c.restore();
            }
        }
    }

    /// Puts the picture in the document, once however often it is shown.
    fn picture(&mut self, image: &ImageData) -> Option<usize> {
        let key = image.data.id();
        if let Some(id) = self.pictures.get(&key) {
            return *id;
        }
        let id = self.add_picture(image);
        self.pictures.insert(key, id);
        id
    }

    fn add_picture(&mut self, image: &ImageData) -> Option<usize> {
        let (w, h) = (image.width as usize, image.height as usize);
        let data = image.data.data();
        if w == 0 || h == 0 || data.len() < w.checked_mul(h)?.checked_mul(4)? {
            return None;
        }
        let mut colors = Vec::with_capacity(w * h * 3);
        let mut alphas = Vec::with_capacity(w * h);
        let premultiplied = image.alpha_type == ImageAlphaType::AlphaPremultiplied;
        for px in data[..w * h * 4].chunks_exact(4) {
            let a = px[3];
            let plain = |v: u8| match (premultiplied, a) {
                (false, _) | (_, 255) => v,
                (true, 0) => 0,
                (true, a) => (u16::from(v) * 255 / u16::from(a)).min(255) as u8,
            };
            let (r, b) = match image.format {
                ImageFormat::Bgra8 => (px[2], px[0]),
                _ => (px[0], px[2]),
            };
            colors.extend([plain(r), plain(px[1]), plain(b)]);
            alphas.push(a);
        }
        let shape = format!("/Type/XObject/Subtype/Image/Width {w}/Height {h}/BitsPerComponent 8");
        let mask = if alphas.iter().any(|a| *a != 255) {
            let id = self.stream(&format!("{shape}/ColorSpace/DeviceGray"), &alphas);
            format!("/SMask {id} 0 R")
        } else {
            String::new()
        };
        let extra = format!("{shape}/ColorSpace/DeviceRGB{mask}");
        // Photographs are several times smaller as JPEG.
        let id = match photograph(&colors, image.width, image.height) {
            Some(jpeg) => self.raw_stream(&format!("{extra}/Filter/DCTDecode"), &jpeg),
            None => self.stream(&extra, &colors),
        };
        let _ = write!(self.pictures_used, "/X{id} {id} 0 R");
        Some(id)
    }

    /// Draws a part of the page as a picture, for what only the renderer can
    /// do.
    fn filtered(&mut self, c: &mut Content, commands: &[RenderCommand], by: Affine) {
        let scene = Scene {
            tolerance: 0.1,
            commands: commands.to_vec(),
        };
        if let Some((id, place)) = self.raster(&scene, by, self.area) {
            self.place(c, id, place);
        }
    }

    fn place(&mut self, c: &mut Content, id: usize, place: Rect) {
        c.save();
        self.alpha(c, 1.0);
        let (w, h) = (place.width(), place.height());
        c.matrix(Affine::new([w, 0.0, 0.0, -h, place.x0, place.y1]));
        c.op(&format!("/X{id} Do"));
        c.restore();
    }

    /// A picture of what `scene` draws in `area`, and where it goes.
    fn raster(&mut self, scene: &Scene, by: Affine, area: Rect) -> Option<(usize, Rect)> {
        let (w, h) = (
            (area.width() * PICTURE_SCALE).ceil() as u32,
            (area.height() * PICTURE_SCALE).ceil() as u32,
        );
        if w == 0 || h == 0 || w > 16_384 || h > 16_384 {
            return None;
        }
        let to = Affine::scale(PICTURE_SCALE) * Affine::translate(-area.origin().to_vec2()) * by;
        let mut pixels = Vec::new();
        VelloCpuImageRenderer::new(w, h).render_to_vec(
            |painter| painter.append_scene(scene.clone(), to),
            &mut pixels,
        );
        // Only the part with something in it.
        let row = w as usize * 4;
        let (mut x0, mut x1, mut y0, mut y1) = (w, 0, h, 0);
        for (y, line) in (0..h).zip(pixels.chunks_exact(row)) {
            for (x, px) in (0..w).zip(line.chunks_exact(4)) {
                if px[3] != 0 {
                    (x0, x1) = (x0.min(x), x1.max(x + 1));
                    (y0, y1) = (y0.min(y), y1.max(y + 1));
                }
            }
        }
        if x0 >= x1 || y0 >= y1 {
            return None;
        }
        let mut data = Vec::with_capacity(((x1 - x0) * (y1 - y0) * 4) as usize);
        for line in pixels.chunks_exact(row).take(y1 as usize).skip(y0 as usize) {
            data.extend_from_slice(&line[x0 as usize * 4..x1 as usize * 4]);
        }
        let id = self.add_picture(&ImageData {
            data: data.into(),
            format: ImageFormat::Rgba8,
            alpha_type: ImageAlphaType::AlphaPremultiplied,
            width: x1 - x0,
            height: y1 - y0,
        })?;
        let css = |v: u32| f64::from(v) / PICTURE_SCALE;
        let place = Rect::new(css(x0), css(y0), css(x1), css(y1)) + area.origin().to_vec2();
        Some((id, place))
    }

    /// Rings of the shadow's shape, each a little less see-through than the
    /// one around it, add up to a blur.
    fn shadow(&mut self, c: &mut Content, shadow: &BoxShadowCommand, by: Affine) {
        let to = by * shadow.transform;
        let reach = shadow.std_dev * 2.0;
        let bounds = shadow.box_shape.bounding_box();
        let around = bounds.inflate(shadow.spread.abs() + reach, shadow.spread.abs() + reach);
        let seen = around.union(around + shadow.offset);
        if self.off_page(to.transform_rect_bbox(seen)) {
            return;
        }
        let shape = shadow.box_shape.scale_overlapping_radii();
        let own = shape.to_path(0.1);
        let everything = seen.inflate(1.0, 1.0).to_path(0.1);
        let without = |hole: &BezPath| {
            let mut path = everything.clone();
            path.extend(hole.elements().iter().copied());
            path
        };
        let inset = shadow.kind == BoxShadowKind::Inset;
        c.save();
        match shadow.kind {
            BoxShadowKind::Inset => c.clip(&(to * &own), Fill::NonZero),
            BoxShadowKind::Outset => c.clip(&(to * without(&own)), Fill::EvenOdd),
            BoxShadowKind::OutsetUnclipped => {}
        }
        let steps = if shadow.std_dev < 0.3 {
            1
        } else {
            (reach * 1.5).clamp(6.0, 24.0) as u32
        };
        let full = shadow.color.components[3];
        let mut before = 0.0f32;
        for i in 0..steps {
            // From the outermost ring to the innermost.
            let part = (f64::from(i) + 0.5) / f64::from(steps);
            let distance = if steps == 1 {
                0.0
            } else {
                reach * (1.0 - 2.0 * part)
            };
            let reached = if steps == 1 { 1.0 } else { smooth(part) };
            let target = full * reached as f32;
            let alpha = 1.0 - (1.0 - target) / (1.0 - before).max(1e-4);
            before = target;
            if alpha <= 0.001 {
                continue;
            }
            let grow = if inset {
                -shadow.spread - distance
            } else {
                shadow.spread + distance
            };
            let ring = shape.spread(grow).scale_overlapping_radii().to_path(0.1);
            let ring = Affine::translate(shadow.offset) * ring;
            self.alpha(c, alpha);
            c.color(shadow.color);
            if inset {
                c.path(&(to * without(&ring)));
                c.op("f*");
            } else {
                c.path(&(to * ring));
                c.op("f");
            }
        }
        c.restore();
    }

    fn glyphs(&mut self, c: &mut Content, run: &GlyphRunCommand, by: Affine, depth: usize) {
        let to = by * run.transform;
        let key = FontKey {
            file: run.font_data.data.id(),
            face: run.font_data.index,
            coords: run.normalized_coords.clone(),
            embolden: (run.embolden.x as f32 / run.font_size.max(0.01)).to_bits(),
        };
        if !self.fonts.contains_key(&key) {
            let Some(font) = FontUse::new(&run.font_data) else {
                return;
            };
            self.font_order.push(key.clone());
            self.fonts.insert(key.clone(), font);
        }
        let plain = match (&run.style, &run.brush) {
            (Style::Fill(_), Paint::Solid(color)) => Some(*color),
            _ => None,
        };
        let Some(color) = plain else {
            // Outlines in a colour of their own, or filled with a gradient.
            let path = outlines(run, to);
            match (&run.style, &run.brush) {
                (Style::Stroke(style), Paint::Solid(color)) => {
                    let path = outlines(run, Affine::IDENTITY);
                    self.stroke(c, &path, style, to, *color, run.brush_alpha);
                }
                (_, brush) => {
                    self.fill(c, &path, Fill::NonZero, brush, to, run.brush_alpha, depth);
                }
            }
            return;
        };
        if self.fonts.get(&key).is_some_and(|font| font.colored) {
            self.colored_glyphs(c, run, &key, to);
            return;
        }
        let alpha = color.components[3] * run.brush_alpha;
        // Text that cannot be seen can still be read by programs in a
        // browser, but here it would only be in the way.
        if alpha <= 0.0 {
            return;
        }
        self.alpha(c, alpha);
        c.color(color);
        c.op("BT");
        self.show(c, run, &key, to);
        c.op("ET");
    }

    /// The glyphs one after another, with as few position changes as
    /// possible.
    fn show(&mut self, c: &mut Content, run: &GlyphRunCommand, key: &FontKey, to: Affine) {
        let Some(font) = self.fonts.get_mut(key) else {
            return;
        };
        let size = f64::from(run.font_size);
        let turn = run.glyph_transform.unwrap_or_default();
        let mut current = usize::MAX;
        // Where the next glyph of the open line would go by itself.
        let mut pen: Option<(f64, f32)> = None;
        for glyph in &run.glyphs {
            let (code, advance) = font.code(glyph.id, key);
            let part = code / PER_FONT;
            if part >= font.fonts.len() {
                font.fonts.push(self.font_count);
                self.font_count += 1;
            }
            let x = f64::from(glyph.x);
            if part != current {
                if pen.take().is_some() {
                    c.op("]TJ");
                }
                current = part;
                c.op(&format!("/F{} 1 Tf", font.fonts[part]));
            }
            let along = match pen {
                Some((at, y)) if y.to_bits() == glyph.y.to_bits() => Some(at),
                _ => None,
            };
            match along {
                Some(at) => {
                    let gap = (at - x) / size * 1000.0;
                    if gap.abs() > 0.5 {
                        c.numbers([gap.round()]);
                    }
                }
                None => {
                    if pen.is_some() {
                        c.op("]TJ");
                    }
                    let at = Affine::translate((x, f64::from(glyph.y)));
                    let m = to * at * turn * Affine::new([size, 0.0, 0.0, -size, 0.0, 0.0]);
                    c.numbers(m.as_coeffs());
                    c.out.push_str("Tm[");
                }
            }
            let _ = write!(c.out, "<{:02X}>", code % PER_FONT + 1);
            pen = Some((x + advance * size, glyph.y));
        }
        if pen.is_some() {
            c.op("]TJ");
        }
    }

    /// Emoji and the like: pictures that are read as their characters.
    fn colored_glyphs(
        &mut self,
        c: &mut Content,
        run: &GlyphRunCommand,
        key: &FontKey,
        to: Affine,
    ) {
        for glyph in &run.glyphs {
            let size = f64::from(run.font_size);
            let id = (key.file, key.face, glyph.id, run.font_size.to_bits());
            let drawn = match self.emoji.get(&id) {
                Some(drawn) => *drawn,
                None => {
                    let mut one = run.clone();
                    one.transform = Affine::IDENTITY;
                    one.glyphs = vec![anyrender::Glyph {
                        id: glyph.id,
                        x: 0.0,
                        y: 0.0,
                    }];
                    let mut scene = Scene::new();
                    scene.commands.push(RenderCommand::GlyphRun(one));
                    let area = Rect::new(-size, -size * 2.0, size * 2.0, size);
                    let drawn = self.raster(&scene, Affine::IDENTITY, area);
                    self.emoji.insert(id, drawn);
                    drawn
                }
            };
            let Some((picture, place)) = drawn else {
                continue;
            };
            let char = self
                .fonts
                .get(key)
                .and_then(|font| font.chars.get(&glyph.id));
            if let Some(char) = char {
                let text = text_string(char);
                c.op(&format!("/Span<</ActualText{text}>>BDC"));
            }
            let marked = char.is_some();
            c.save();
            c.matrix(to * Affine::translate((f64::from(glyph.x), f64::from(glyph.y))));
            self.place(c, picture, place);
            c.restore();
            if marked {
                c.op("EMC");
            }
        }
    }

    /// Writes the glyphs in use as fonts of the document.
    fn finish_fonts(&mut self) {
        for key in std::mem::take(&mut self.font_order) {
            let Some(used) = self.fonts.remove(&key) else {
                continue;
            };
            let Ok(font) = FontRef::from_index(used.data.data.data(), used.data.index) else {
                continue;
            };
            let coords = coords(&key.coords);
            let weight = f64::from(f32::from_bits(key.embolden)) * used.units;
            for (part, name) in used.glyphs.chunks(PER_FONT).zip(&used.fonts) {
                let (mut programs, mut names, mut widths, mut texts) =
                    (String::new(), String::new(), String::new(), String::new());
                let mut mapped = 0;
                for (i, (glyph, advance)) in part.iter().enumerate() {
                    let width = num(advance * used.units);
                    let mut c = Content::default();
                    let outline = outline(&font, *glyph, &coords);
                    let b = outline.control_box().inflate(weight, weight);
                    c.op(&format!(
                        "{width} 0 {} {} {} {} d1",
                        b.x0.floor(),
                        b.y0.floor(),
                        b.x1.ceil(),
                        b.y1.ceil()
                    ));
                    if !outline.elements().is_empty() {
                        c.path(&outline);
                        if weight > 0.0 {
                            c.numbers([weight * 2.0]);
                            c.op("w 1 j B");
                        } else {
                            c.op("f");
                        }
                    }
                    let program = self.stream("", c.out.as_bytes());
                    let _ = write!(programs, "/g{i} {program} 0 R");
                    let _ = write!(names, "/g{i}");
                    let _ = write!(widths, "{width} ");
                    if let Some(char) = used.chars.get(glyph) {
                        let text = text_string(char);
                        let _ = writeln!(texts, "<{:02X}> <{}", i + 1, &text["<FEFF".len()..]);
                        mapped += 1;
                    }
                }
                // At most 100 entries go in one list.
                let lines: Vec<&str> = texts.lines().collect();
                debug_assert_eq!(lines.len(), mapped);
                let mut map = "/CIDInit/ProcSet findresource begin 12 dict begin begincmap\n\
                    /CMapName/T def/CMapType 2 def\n1 begincodespacerange <00> <FF> endcodespacerange\n"
                    .to_owned();
                for list in lines.chunks(100) {
                    let _ = writeln!(
                        map,
                        "{} beginbfchar\n{}\nendbfchar",
                        list.len(),
                        list.join("\n")
                    );
                }
                map.push_str("endcmap CMapName currentdict/CMap defineresource pop end end");
                let map = self.stream("", map.as_bytes());
                let unit = num(1.0 / used.units);
                let id = self.object(&format!(
                    "<</Type/Font/Subtype/Type3/FontBBox[0 0 0 0]/FontMatrix[{unit} 0 0 {unit} 0 0]\
                     /FirstChar 1/LastChar {}/Widths[{widths}]/CharProcs<<{programs}>>\
                     /Encoding<</Type/Encoding/Differences[1{names}]>>/ToUnicode {map} 0 R\
                     /Resources<<>>>>",
                    part.len(),
                ));
                let _ = write!(self.fonts_used, "/F{name} {id} 0 R");
            }
        }
    }
}

impl FontUse {
    fn new(data: &FontData) -> Option<Self> {
        let font = FontRef::from_index(data.data.data(), data.index).ok()?;
        let units = f64::from(
            font.metrics(Size::unscaled(), LocationRef::default())
                .units_per_em,
        );
        let mut chars = HashMap::new();
        for (code, glyph) in font.charmap().mappings() {
            if let Some(char) = char::from_u32(code) {
                // The plain character, not a look-alike further on.
                chars
                    .entry(glyph.to_u32())
                    .or_insert_with(|| char.to_string());
            }
        }
        name_variants(&font, &mut chars);
        let table = |tag: &[u8; 4]| font.table_data(skrifa::Tag::new(tag)).is_some();
        Some(Self {
            data: data.clone(),
            fonts: Vec::new(),
            codes: HashMap::new(),
            glyphs: Vec::new(),
            chars,
            units: if units > 0.0 { units } else { 1000.0 },
            colored: [b"sbix", b"CBDT", b"COLR", b"SVG "].into_iter().any(table),
        })
    }

    /// The code of a glyph and how far it moves the pen, per unit of size.
    fn code(&mut self, glyph: u32, key: &FontKey) -> (usize, f64) {
        if let Some(code) = self.codes.get(&glyph) {
            return (*code, self.glyphs[*code].1);
        }
        let advance = FontRef::from_index(self.data.data.data(), self.data.index)
            .ok()
            .and_then(|font| {
                let coords = coords(&key.coords);
                font.glyph_metrics(Size::unscaled(), LocationRef::new(&coords))
                    .advance_width(GlyphId::new(glyph))
            })
            .map_or(0.0, |advance| f64::from(advance) / self.units);
        self.glyphs.push((glyph, advance));
        self.codes.insert(glyph, self.glyphs.len() - 1);
        (self.glyphs.len() - 1, advance)
    }
}

/// Adds glyphs that no character has of its own: letters joined into one
/// ("fi"), and other shapes of a letter.
fn name_variants(font: &FontRef<'_>, chars: &mut HashMap<u32, String>) {
    let Ok(lookups) = font.gsub().and_then(|gsub| gsub.lookup_list()) else {
        return;
    };
    let mut left = MAX_VARIANTS;
    for lookup in lookups.lookups().iter().filter_map(Result::ok) {
        match lookup.subtables() {
            Ok(SubstitutionSubtables::Ligature(tables)) => {
                for table in tables.iter().filter_map(Result::ok) {
                    // The other format is for fonts with more glyphs than any
                    // website has a use for.
                    let LigatureSubst::Format1(table) = table else {
                        continue;
                    };
                    let Ok(firsts) = table.coverage() else {
                        continue;
                    };
                    for (first, set) in firsts.iter().zip(table.ligature_sets().iter()) {
                        let Ok(set) = set else { continue };
                        for joined in set.ligatures().iter().filter_map(Result::ok) {
                            let Some(rest) = usize::checked_sub(left, 1) else {
                                return;
                            };
                            left = rest;
                            let parts = std::iter::once(first).chain(
                                joined
                                    .component_glyph_ids()
                                    .iter()
                                    .map(|id| id.get().into()),
                            );
                            let text: Option<String> = parts
                                .take(16)
                                .map(|id| chars.get(&id.to_u32()).map(String::as_str))
                                .collect();
                            if let Some(text) = text {
                                chars
                                    .entry(joined.ligature_glyph().to_u32())
                                    .or_insert(text);
                            }
                        }
                    }
                }
            }
            Ok(SubstitutionSubtables::Single(tables)) => {
                for table in tables.iter().filter_map(Result::ok) {
                    let pairs: Vec<(u32, u32)> = match table {
                        SingleSubst::Format1(table) => {
                            let by = table.delta_glyph_id();
                            table.coverage().map_or_else(
                                |_| Vec::new(),
                                |all| {
                                    all.iter()
                                        .take(left)
                                        .map(|id| {
                                            let to = id.to_u32().wrapping_add_signed(by.into());
                                            (id.to_u32(), to & 0xFFFF)
                                        })
                                        .collect()
                                },
                            )
                        }
                        SingleSubst::Format2(table) => {
                            let to = table.substitute_glyph_ids().iter();
                            table.coverage().map_or_else(
                                |_| Vec::new(),
                                |all| {
                                    all.iter()
                                        .zip(to)
                                        .take(left)
                                        .map(|(id, to)| (id.to_u32(), to.get().to_u32()))
                                        .collect()
                                },
                            )
                        }
                        _ => continue,
                    };
                    left -= pairs.len();
                    for (from, to) in pairs {
                        if let Some(text) = chars.get(&from).cloned() {
                            chars.entry(to).or_insert(text);
                        }
                    }
                }
            }
            _ => {}
        }
    }
}

fn coords(bits: &[i16]) -> Vec<NormalizedCoord> {
    bits.iter()
        .map(|b| NormalizedCoord::from_bits(*b))
        .collect()
}

struct Pen(BezPath);

impl OutlinePen for Pen {
    fn move_to(&mut self, x: f32, y: f32) {
        self.0.move_to((x, y));
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.0.line_to((x, y));
    }
    fn quad_to(&mut self, cx: f32, cy: f32, x: f32, y: f32) {
        self.0.quad_to((cx, cy), (x, y));
    }
    fn curve_to(&mut self, ax: f32, ay: f32, bx: f32, by: f32, x: f32, y: f32) {
        self.0.curve_to((ax, ay), (bx, by), (x, y));
    }
    fn close(&mut self) {
        self.0.close_path();
    }
}

/// The outline of a glyph in the font's units, y up.
fn outline(font: &FontRef<'_>, glyph: u32, coords: &[NormalizedCoord]) -> BezPath {
    let mut pen = Pen(BezPath::new());
    if let Some(glyph) = font.outline_glyphs().get(GlyphId::new(glyph)) {
        let settings = DrawSettings::unhinted(Size::unscaled(), LocationRef::new(coords));
        if glyph.draw(settings, &mut pen).is_err() {
            return BezPath::new();
        }
    }
    pen.0
}

/// The outlines of a whole run.
fn outlines(run: &GlyphRunCommand, to: Affine) -> BezPath {
    let mut path = BezPath::new();
    let Ok(font) = FontRef::from_index(run.font_data.data.data(), run.font_data.index) else {
        return path;
    };
    let units = f64::from(
        font.metrics(Size::unscaled(), LocationRef::default())
            .units_per_em,
    );
    let size = f64::from(run.font_size) / units.max(1.0);
    let coords = coords(&run.normalized_coords);
    for glyph in &run.glyphs {
        let place = to
            * Affine::translate((f64::from(glyph.x), f64::from(glyph.y)))
            * run.glyph_transform.unwrap_or_default()
            * Affine::new([size, 0.0, 0.0, -size, 0.0, 0.0]);
        let own = place * outline(&font, glyph.id, &coords);
        path.extend(own.elements().iter().copied());
    }
    path
}

/// The place after the end of the layer that starts before `from`.
fn matching_pop(commands: &[RenderCommand], from: usize) -> usize {
    let mut depth = 1;
    for (i, command) in commands.iter().enumerate().skip(from) {
        match command {
            RenderCommand::PushLayer(_)
            | RenderCommand::PushClipLayer(_)
            | RenderCommand::PushMaskLayer(_) => depth += 1,
            RenderCommand::PopLayer => {
                depth -= 1;
                if depth == 0 {
                    return i + 1;
                }
            }
            _ => {}
        }
    }
    commands.len()
}

/// Where what is inside of the innermost open `q` and its clip starts.
fn clip_start(out: &str) -> usize {
    let mut open = 0;
    let mut end = out.len();
    let mut clip_ends = out.len();
    for line in out.lines().rev() {
        let start = end.saturating_sub(line.len() + 1);
        match line {
            "Q" => open += 1,
            "q" if open == 0 => return clip_ends,
            "q" => open -= 1,
            _ if open == 0 && line.ends_with(" n") => clip_ends = end,
            _ => {}
        }
        end = start;
    }
    0
}

fn blend_name(mix: Mix) -> &'static str {
    match mix {
        Mix::Multiply => "Multiply",
        Mix::Screen => "Screen",
        Mix::Overlay => "Overlay",
        Mix::Darken => "Darken",
        Mix::Lighten => "Lighten",
        Mix::ColorDodge => "ColorDodge",
        Mix::ColorBurn => "ColorBurn",
        Mix::HardLight => "HardLight",
        Mix::SoftLight => "SoftLight",
        Mix::Difference => "Difference",
        Mix::Exclusion => "Exclusion",
        Mix::Hue => "Hue",
        Mix::Saturation => "Saturation",
        Mix::Color => "Color",
        Mix::Luminosity => "Luminosity",
        _ => "Normal",
    }
}

/// An S from 0 to 1, close to the middle part of a gaussian blur.
fn smooth(t: f64) -> f64 {
    t * t * (3.0 - 2.0 * t)
}

/// JPEG data for pictures that look like photographs.
fn photograph(rgb: &[u8], width: u32, height: u32) -> Option<Vec<u8>> {
    if rgb.len() < 64 * 64 * 3 || width > 65_000 || height > 65_000 {
        return None;
    }
    // Drawings have few changes from pixel to pixel; a sample tells.
    let step = (rgb.len() / 3 / 4096).max(1) * 3;
    let (mut seen, mut changed) = (0, 0);
    for at in (0..rgb.len() - 6).step_by(step) {
        seen += 1;
        changed += usize::from(rgb[at..at + 3] != rgb[at + 3..at + 6]);
    }
    if changed * 2 < seen {
        return None;
    }
    let mut out = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 88)
        .encode(rgb, width, height, image::ExtendedColorType::Rgb8)
        .ok()?;
    Some(out)
}

/// The gradient's colours in sRGB, with more in between where PDF would mix
/// them differently.
fn ramp(gradient: &Gradient) -> Vec<(f32, Color)> {
    let mut out: Vec<(f32, Color)> = Vec::new();
    let stops: Vec<_> = gradient.stops.iter().collect();
    for (i, stop) in stops.iter().enumerate() {
        let color = stop.color.to_alpha_color::<Srgb>();
        if let Some(before) = i.checked_sub(1).map(|i| stops[i]) {
            let opaque = before.color.components[3] >= 1.0 && stop.color.components[3] >= 1.0;
            let simple = gradient.interpolation_cs == peniko::color::ColorSpaceTag::Srgb && opaque;
            if !simple && stop.offset > before.offset {
                let mix = before.color.interpolate(
                    stop.color,
                    gradient.interpolation_cs,
                    gradient.hue_direction,
                );
                for step in 1..12u8 {
                    let t = f32::from(step) / 12.0;
                    let at = before.offset + (stop.offset - before.offset) * t;
                    out.push((at, mix.eval(t).to_alpha_color::<Srgb>()));
                }
            }
        }
        out.push((stop.offset, color));
    }
    out
}

fn color_at(stops: &[(f32, Color)], t: f32) -> Color {
    let next = stops.partition_point(|(at, _)| *at <= t);
    match (next.checked_sub(1).map(|i| stops[i]), stops.get(next)) {
        (Some((a, from)), Some((b, to))) if *b > a => {
            from.lerp(*to, (t - a) / (b - a), HueDirection::Shorter)
        }
        (Some((_, color)), _) => color,
        (None, Some((_, color))) => *color,
        (None, None) => Color::TRANSPARENT,
    }
}

/// Writes out a repeating gradient for the stretch from `from` to `until`.
fn repeated(
    stops: Vec<(f32, Color)>,
    extend: Extend,
    from: f64,
    until: f64,
) -> (f64, f64, Vec<(f32, Color)>) {
    let (first, last) = (from.floor(), until.ceil());
    if extend == Extend::Pad || !(1.0..=MAX_REPEATS).contains(&(last - first)) {
        return (0.0, 1.0, stops);
    }
    let count = last - first;
    let mut out = Vec::new();
    for i in 0..count as i64 {
        let turned = extend == Extend::Reflect && (first as i64 + i).rem_euclid(2) == 1;
        let mut copy = stops.clone();
        if turned {
            copy.reverse();
            copy.iter_mut().for_each(|(at, _)| *at = 1.0 - *at);
        }
        out.extend(
            copy.into_iter()
                .map(|(at, color)| (((i as f64 + f64::from(at)) / count) as f32, color)),
        );
    }
    (first, last, out)
}

/// The colours, or how opaque they are, as a function from 0 to 1.
fn function(stops: &[(f32, Color)], gray: bool) -> String {
    let value = |color: &Color| {
        let part = |v: f32| num(f64::from(v.clamp(0.0, 1.0)));
        let [r, g, b, a] = color.components;
        if gray {
            part(a)
        } else {
            format!("{} {} {}", part(r), part(g), part(b))
        }
    };
    let mut parts: Vec<(f64, f64, String)> = Vec::new();
    let mut last: Option<(f64, String)> = None;
    for (at, color) in stops {
        let at = f64::from(at.clamp(0.0, 1.0));
        let next = value(color);
        let (from, before) = last.take().unwrap_or((0.0, next.clone()));
        // Every part needs some length.
        if at > from + 1e-6 {
            let body = format!("<</FunctionType 2/Domain[0 1]/C0[{before}]/C1[{next}]/N 1>>");
            parts.push((from, at, body));
        }
        last = Some((at.max(from), next));
    }
    let (end, color) = last.unwrap_or_default();
    if end < 1.0 - 1e-6 {
        let body = format!("<</FunctionType 2/Domain[0 1]/C0[{color}]/C1[{color}]/N 1>>");
        parts.push((end, 1.0, body));
    }
    let bodies: String = parts.iter().map(|p| p.2.as_str()).collect();
    let bounds: String = parts
        .iter()
        .skip(1)
        .map(|p| format!("{:.7} ", p.0))
        .collect();
    format!(
        "<</FunctionType 3/Domain[0 1]/Functions[{bodies}]/Bounds[{bounds}]/Encode[{}]>>",
        "0 1 ".repeat(parts.len())
    )
}
