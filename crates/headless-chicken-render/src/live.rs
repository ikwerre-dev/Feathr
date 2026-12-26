//! Layout that follows a page while its scripts run, so they can ask where
//! things are and how they look.
//!
//! It keeps its own copy of the document, on its own thread: the layout
//! engine needs a large stack, and a page it fails on or takes too long for
//! only loses its answers.

use std::collections::HashMap;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::Duration;

use blitz_dom::{
    Attribute, BaseDocument, BoundingRect, DocumentConfig, LocalName, Node, NodeId as BoxId,
    QualName, ScrollBehavior, UserAgentStylesheet, ns, resolve_2d_transform,
};
use blitz_traits::net::{NetHandler, NetProvider};
use blitz_traits::shell::{ColorScheme, Viewport};
use headless_chicken_dom::{Change, Geometry, NodeId};
use kurbo::{Affine, Rect};
use url::Url;

use crate::{QueueProvider, RenderOptions, embedded, fonts};

/// Most stylesheets loaded for one page.
const MAX_SHEETS: usize = 64;

/// Files that are not stylesheets. The layout does without them.
const SKIPPED: &[&str] = &[
    "woff", "woff2", "ttf", "otf", "eot", "png", "jpg", "jpeg", "gif", "webp", "avif", "svg",
    "ico", "bmp", "mp4", "webm",
];

/// Scripts see where things end up: transitions and animations take no time.
const STILL: &str = "*,*::before,*::after{transition:none!important;animation:none!important}";

type Job = Box<dyn FnOnce(&mut Copy) + Send>;

/// The layout of a page that is still changing.
pub struct LiveLayout {
    jobs: Option<Sender<Job>>,
}

impl LiveLayout {
    /// The layout of an empty document. Bring it up to date with
    /// [`apply`](Self::apply).
    pub fn new(base_url: Option<&Url>, options: &RenderOptions) -> Self {
        let base_url = base_url.map(Url::to_string);
        let options = options.clone();
        let (jobs, todo) = channel::<Job>();
        // The thread ends when there can be no more jobs.
        let started = crate::pool(1).map(|pool| {
            pool.spawn(move || {
                // An uncaught panic would end the program. Whoever asks
                // next finds the thread gone.
                let run = AssertUnwindSafe(|| work(base_url, &options, &todo));
                let _ = catch_unwind(run);
            });
        });
        Self {
            jobs: started.is_ok().then_some(jobs),
        }
    }

    /// Runs `job` on the layout thread. `None` if it fails or takes longer
    /// than `patience`, now or earlier.
    pub(crate) fn ask<T: Send + 'static>(
        &mut self,
        patience: Duration,
        job: impl FnOnce(&mut Copy) -> T + Send + 'static,
    ) -> Option<T> {
        let (answer, answered) = channel();
        let job: Job = Box::new(move |copy| {
            // Fails when nobody waits for the answer any more.
            let _ = answer.send(job(copy));
        });
        let sent = self.jobs.as_ref()?.send(job);
        let result = sent
            .ok()
            .and_then(|()| answered.recv_timeout(patience).ok());
        if result.is_none() {
            self.jobs = None;
        }
        result
    }

    /// Whether it still answers.
    pub fn works(&self) -> bool {
        self.jobs.is_some()
    }

    /// Follows changes of the document. Returns the stylesheets that are
    /// needed now, to be handed over with [`deliver`](Self::deliver).
    pub fn apply(&mut self, changes: Vec<Change>, patience: Duration) -> Vec<Url> {
        self.ask(patience, |copy| {
            copy.apply(changes);
            copy.wanted()
        })
        .unwrap_or_default()
    }

    /// Hands over stylesheets, in the order they were asked for. Returns
    /// those they import.
    pub fn deliver(
        &mut self,
        sheets: Vec<Result<Vec<u8>, String>>,
        patience: Duration,
    ) -> Vec<Url> {
        self.ask(patience, |copy| {
            copy.deliver(sheets);
            copy.wanted()
        })
        .unwrap_or_default()
    }

    /// Where an element is. `None` if it has no box.
    pub fn geometry(&mut self, id: NodeId, patience: Duration) -> Option<Geometry> {
        self.ask(patience, move |copy| copy.geometry(id))?
    }

    /// The value of a CSS property as `getComputedStyle` gives it.
    pub fn style(&mut self, id: NodeId, property: String, patience: Duration) -> Option<String> {
        self.ask(patience, move |copy| copy.style(id, &property))?
    }

    /// The topmost element at a point of the viewport.
    pub fn element_at(&mut self, x: f64, y: f64, patience: Duration) -> Option<NodeId> {
        self.ask(patience, move |copy| copy.element_at(x, y))?
    }

    /// Scrolls an element, or the page if it is the root element.
    pub fn scroll(&mut self, id: NodeId, x: f64, y: f64, patience: Duration) {
        self.ask(patience, move |copy| copy.scroll(id, x, y));
    }

    /// Whether a condition as in `@supports` holds.
    pub fn supports(&mut self, condition: String, patience: Duration) -> bool {
        self.ask(patience, move |copy| {
            copy.doc.css_supports_condition(&condition)
        })
        .unwrap_or(false)
    }
}

fn work(base_url: Option<String>, options: &RenderOptions, todo: &Receiver<Job>) {
    let mut copy = Copy::new(base_url, options);
    while let Ok(job) = todo.recv() {
        job(&mut copy);
    }
}

pub(crate) struct Copy {
    doc: BaseDocument,
    provider: Arc<QueueProvider>,
    waiting: Vec<(Url, Box<dyn NetHandler>)>,
    sheets: usize,
    boxes: HashMap<NodeId, BoxId>,
    nodes: HashMap<BoxId, NodeId>,
    stale: bool,
}

fn plain(name: &str) -> QualName {
    QualName::new(None, ns!(), LocalName::from(name))
}

/// Attributes that would only load something.
fn loads(name: &str) -> bool {
    matches!(name, "src" | "srcset" | "poster" | "data" | "background")
}

impl Copy {
    fn new(base_url: Option<String>, options: &RenderOptions) -> Self {
        let provider = Arc::new(QueueProvider::default());
        let (width, height) = options.layout_size();
        let mut doc = BaseDocument::new(DocumentConfig {
            base_url,
            viewport: Some(Viewport::new(width, height, 1.0, ColorScheme::Light)),
            net_provider: Some(Arc::clone(&provider) as Arc<dyn NetProvider>),
            font_ctx: Some(fonts::context("")),
            ..Default::default()
        });
        doc.add_user_agent_stylesheet(UserAgentStylesheet::parse(&format!(
            "{}{}{STILL}",
            crate::TOP_LAYER,
            crate::CONTROLS
        )));
        let root = doc.root_node().id;
        Self {
            doc,
            provider,
            waiting: Vec::new(),
            sheets: 0,
            boxes: HashMap::new(),
            nodes: HashMap::from([(root, NodeId::DOCUMENT)]),
            stale: true,
        }
    }

    fn find(&self, id: NodeId) -> Option<BoxId> {
        if id == NodeId::DOCUMENT {
            return Some(self.doc.root_node().id);
        }
        self.boxes.get(&id).copied()
    }

    fn apply(&mut self, changes: Vec<Change>) {
        self.stale |= !changes.is_empty();
        let mut boxes = std::mem::take(&mut self.boxes);
        let root = self.doc.root_node().id;
        let mut edit = self.doc.mutate();
        for change in changes {
            match change {
                Change::Remove(id) => {
                    if let Some(id) = boxes.remove(&id) {
                        let nodes = &mut self.nodes;
                        edit.remove_and_drop_node_with(id, &mut |gone| {
                            nodes.remove(&gone);
                        });
                    }
                }
                Change::Element {
                    id,
                    name,
                    attributes,
                } => {
                    let space = if name == "svg" { ns!(svg) } else { ns!(html) };
                    let attributes = attributes
                        .into_iter()
                        .filter(|(name, _)| !loads(name))
                        .map(|(name, value)| Attribute {
                            name: plain(match name.as_str() {
                                "viewbox" => "viewBox",
                                name => name,
                            }),
                            value,
                        })
                        .collect();
                    let name = QualName::new(None, space, LocalName::from(name));
                    let made = edit.create_element(name, attributes);
                    boxes.insert(id, made);
                    self.nodes.insert(made, id);
                }
                Change::Text { id, text } => match boxes.get(&id) {
                    Some(&known) => edit.set_node_text(known, &text),
                    None => {
                        let made = edit.create_text_node(&text);
                        boxes.insert(id, made);
                        self.nodes.insert(made, id);
                    }
                },
                Change::Attributes { id, attributes } => {
                    let Some(&id) = boxes.get(&id) else { continue };
                    let element = edit.doc.get_node(id).and_then(Node::element_data);
                    let old: HashMap<String, String> = element
                        .into_iter()
                        .flat_map(|el| el.attrs().iter())
                        .map(|a| (a.name.local.to_string(), a.value.clone()))
                        .collect();
                    for (name, value) in &attributes {
                        if !loads(name) && old.get(name) != Some(value) {
                            edit.set_attribute(id, plain(name), value);
                        }
                    }
                    for name in old.keys() {
                        if !attributes
                            .iter()
                            .any(|(kept, _)| kept.eq_ignore_ascii_case(name))
                        {
                            edit.clear_attribute(id, plain(name));
                        }
                    }
                }
                Change::Children { id, children } => {
                    let parent = match boxes.get(&id) {
                        Some(&parent) => parent,
                        None if id == NodeId::DOCUMENT => root,
                        None => continue,
                    };
                    let children = children.iter().filter_map(|c| boxes.get(c).copied());
                    arrange(&mut edit, parent, &children.collect::<Vec<_>>());
                }
            }
        }
        drop(edit);
        // Removed subtrees leave entries behind.
        if boxes.len() > 2 * self.nodes.len() {
            boxes.retain(|id, known| self.nodes.get(known) == Some(id));
        }
        self.boxes = boxes;
    }

    /// The stylesheets asked for since the last call.
    fn wanted(&mut self) -> Vec<Url> {
        let mut urls = Vec::new();
        loop {
            self.doc.handle_messages();
            let asked = self.provider.take();
            if asked.is_empty() {
                return urls;
            }
            for (request, handler) in asked {
                let url = request.url;
                let kind = url.path().rsplit('.').next().unwrap_or("");
                if url.scheme() == "data" {
                    match embedded(&url) {
                        Ok(body) if url.path().starts_with("text/css") => {
                            handler.bytes(url.to_string(), body.into());
                        }
                        _ => handler.error(url.to_string(), "not needed".into()),
                    }
                } else if SKIPPED.contains(&kind.to_ascii_lowercase().as_str())
                    || self.sheets >= MAX_SHEETS
                {
                    handler.error(url.to_string(), "not needed".into());
                } else {
                    self.sheets += 1;
                    urls.push(url.clone());
                    self.waiting.push((url, handler));
                }
            }
        }
    }

    fn deliver(&mut self, sheets: Vec<Result<Vec<u8>, String>>) {
        for ((url, handler), sheet) in self.waiting.drain(..).zip(sheets) {
            match sheet {
                Ok(css) => handler.bytes(url.to_string(), css.into()),
                Err(err) => handler.error(url.to_string(), err),
            }
        }
        self.stale = true;
    }

    fn settle(&mut self) {
        if std::mem::take(&mut self.stale) {
            self.doc.resolve_at_time_origin();
            // Backgrounds are asked for once the styles are known.
            for (request, handler) in self.provider.take() {
                handler.error(request.url.to_string(), "not needed".into());
            }
        }
    }

    fn geometry(&mut self, id: NodeId) -> Option<Geometry> {
        self.settle();
        let id = self.find(id)?;
        let node = self.doc.get_node(id)?;
        let hidden = node.display_style()?.is_none();
        if hidden {
            return None;
        }
        let flat = |r: &BoundingRect| [r.x, r.y, r.width, r.height];
        let moved = self.transform(node);
        let place = |r: BoundingRect| match moved {
            None => flat(&r),
            Some(by) => {
                let r = Rect::new(r.x, r.y, r.x + r.width, r.y + r.height);
                let r = by.transform_rect_bbox(r);
                [r.x0, r.y0, r.width(), r.height()]
            }
        };
        let is_root = node.parent == Some(self.doc.root_node().id);
        let layout = node.final_layout();
        let content = [node.scroll_width().into(), node.scroll_height().into()];
        let (view_width, view_height) = self.doc.viewport().window_size;
        let (client, scroll) = if is_root {
            let size = [f64::from(view_width), f64::from(view_height)];
            let at = self.doc.viewport_scroll();
            let height = f64::from(layout.size.height).max(content[1]);
            let width = f64::from(layout.size.width).max(content[0]);
            (
                [0.0, 0.0, size[0], size[1]],
                [at.x, at.y, width.max(size[0]), height.max(size[1])],
            )
        } else {
            let at = node.scroll_offset();
            (
                [
                    layout.border.left.into(),
                    layout.border.top.into(),
                    node.client_width().into(),
                    node.client_height().into(),
                ],
                [at.x, at.y, content[0], content[1]],
            )
        };
        let parent = node.offset_parent();
        Some(Geometry {
            bounds: self
                .doc
                .get_client_bounding_rect(id)
                .map(place)
                .unwrap_or_default(),
            lines: self
                .doc
                .node_client_rects(id)
                .into_iter()
                .map(place)
                .collect(),
            offset: self
                .doc
                .offset_rect(id)
                .map(|r| flat(&r))
                .unwrap_or_default(),
            offset_parent: parent.and_then(|p| self.nodes.get(&p.id).copied()),
            client,
            scroll,
        })
    }

    /// How the transforms of `node` and what it is in move a box from where
    /// the layout puts it.
    fn transform(&self, node: &Node) -> Option<Affine> {
        let mut total = None;
        let mut current = Some(node);
        while let Some(node) = current {
            if let Some(styles) = node.primary_styles() {
                let look = styles.get_box();
                let still = look.transform.0.is_empty()
                    && look.translate == style::values::computed::Translate::None
                    && look.rotate == style::values::computed::Rotate::None
                    && look.scale == style::values::computed::Scale::None;
                if !still
                    && let Some(r) = self.doc.get_client_bounding_rect(node.id)
                    && let Some(own) = resolve_2d_transform(look, reference(&r))
                {
                    let at = kurbo::Vec2::new(r.x, r.y);
                    let own = Affine::translate(at) * own * Affine::translate(-at);
                    total = Some(own * total.unwrap_or(Affine::IDENTITY));
                }
            }
            current = node.parent.and_then(|p| self.doc.get_node(p));
        }
        total
    }

    fn style(&mut self, id: NodeId, property: &str) -> Option<String> {
        self.settle();
        let id = self.find(id)?;
        Some(self.doc.resolved_style_value(id, property))
    }

    fn element_at(&mut self, x: f64, y: f64) -> Option<NodeId> {
        self.settle();
        let (width, height) = self.doc.viewport().window_size;
        if x < 0.0 || y < 0.0 || x > width.into() || y > height.into() {
            return None;
        }
        // Points are found where things were laid out. Only what is fixed
        // to the window stays there when the page scrolls.
        let at = self.doc.viewport_scroll();
        let scrolled = at.x != 0.0 || at.y != 0.0;
        let fixed = scrolled
            .then(|| self.doc.hit(x as f32, y as f32))
            .flatten()
            .filter(|hit| self.is_fixed(hit.node_id));
        let hit = fixed.or_else(|| self.doc.hit((x + at.x) as f32, (y + at.y) as f32));
        let Some(hit) = hit else {
            let root = self.doc.try_root_element()?.id;
            return self.nodes.get(&root).copied();
        };
        let mut id = hit.node_id;
        loop {
            let node = self.doc.get_node(id)?;
            if node.is_element()
                && let Some(found) = self.nodes.get(&id)
            {
                return Some(*found);
            }
            id = node.parent?;
        }
    }

    fn is_fixed(&self, mut id: BoxId) -> bool {
        while let Some(node) = self.doc.get_node(id) {
            let position = node.primary_styles().map(|s| s.get_box().position);
            if position == Some(style::values::computed::PositionProperty::Fixed) {
                return true;
            }
            let Some(parent) = node.parent else { break };
            id = parent;
        }
        false
    }

    fn scroll(&mut self, id: NodeId, x: f64, y: f64) {
        self.settle();
        if let Some(id) = self.find(id) {
            self.doc.scroll_to(id, x, y, ScrollBehavior::Instant);
        }
    }
}

fn reference(r: &BoundingRect) -> euclid::default::Rect<style::values::computed::CSSPixelLength> {
    use style::values::computed::CSSPixelLength as Px;
    euclid::default::Rect::new(
        euclid::default::Point2D::new(Px::new(0.0), Px::new(0.0)),
        euclid::default::Size2D::new(Px::new(r.width as f32), Px::new(r.height as f32)),
    )
}

/// Makes `wanted` the children of `parent`, moving only those that are not
/// in place.
fn arrange(edit: &mut blitz_dom::DocumentMutator<'_>, parent: BoxId, wanted: &[BoxId]) {
    let current = edit.child_ids(parent);
    if current.is_empty() {
        edit.append_children(parent, wanted);
        return;
    }
    // Those already there kept their order, or were removed and made anew.
    // So new ones go in runs before the next one that is there.
    let mut run = Vec::new();
    let mut there = current.iter().copied().peekable();
    for &child in wanted {
        if there.peek() == Some(&child) {
            there.next();
            if !run.is_empty() {
                edit.insert_nodes_before(child, &run);
                run.clear();
            }
        } else {
            run.push(child);
        }
    }
    if !run.is_empty() {
        edit.append_children(parent, &run);
    }
}
