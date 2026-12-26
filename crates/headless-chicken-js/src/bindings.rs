//! Native functions exposed to the prelude as the `__headless_chicken` object.
//!
//! Nodes cross the boundary as integer handles (0 means "none"). The prelude
//! wraps handles in DOM objects; this file only does tree reads and writes.

use std::cell::RefCell;
use std::rc::Rc;

use headless_chicken_dom::{NodeId, NodeKind};
use jiff::{Timestamp, tz::TimeZone};
use rquickjs::{Ctx, Exception, Function, Object, Result, TypedArray};
use url::Url;

use crate::{Credentials, PageEvent, PageRequest, State};

type Shared = Rc<RefCell<State>>;

/// Bytes sent as a string with one character for each. Reading a typed
/// array's memory would need `unsafe`.
pub(crate) fn from_latin1(text: &str) -> Vec<u8> {
    if text.is_ascii() {
        return text.as_bytes().to_vec();
    }
    text.chars().map(|c| c as u8).collect()
}

/// Fails a call that would make the document outgrow its limit.
fn check_room(ctx: &Ctx<'_>, state: &State, bytes: usize) -> Result<()> {
    if state.has_room(bytes) {
        Ok(())
    } else {
        Err(Exception::throw_range(ctx, "the document is too large"))
    }
}

pub(crate) fn install<'js>(
    ctx: &Ctx<'js>,
    state: Shared,
    stop: Rc<dyn Fn() -> bool>,
) -> Result<()> {
    let api = Object::new(ctx.clone())?;

    macro_rules! native {
        ($name:literal, $state:ident, $f:expr) => {{
            let $state = Rc::clone(&state);
            api.set($name, Function::new(ctx.clone(), $f)?)?;
        }};
    }

    native!("document", s, move || -> u32 {
        let mut st = s.borrow_mut();
        let id = st.doc.document_id();
        st.handle(id)
    });
    native!("kind", s, move |h: u32| -> u32 {
        let st = s.borrow();
        st.node(h)
            .and_then(|id| st.doc.node_kind(id))
            .map_or(0, |k| k as u32)
    });
    native!("tag", s, move |h: u32| -> Option<String> {
        let st = s.borrow();
        st.node(h)
            .and_then(|id| st.doc.tag_name(id))
            .map(str::to_owned)
    });
    native!("parent", s, move |h: u32| -> u32 {
        let mut st = s.borrow_mut();
        let Some(id) = st.node(h) else { return 0 };
        match st.doc.parent(id) {
            // The contents of a template are a tree of their own.
            Some(p) if !is_fragment(&st, id) => st.handle(p),
            _ => 0,
        }
    });
    native!("children", s, move |h: u32| -> Vec<u32> {
        let mut st = s.borrow_mut();
        let Some(id) = st.node(h) else {
            return Vec::new();
        };
        let mut kids = st.doc.children(id);
        kids.retain(|&k| !is_fragment(&st, k));
        kids.into_iter().map(|k| st.handle(k)).collect()
    });
    // 0: first child, 1: last child, 2: next sibling, 3: previous sibling.
    native!("near", s, move |h: u32, which: u32| -> u32 {
        let mut st = s.borrow_mut();
        let Some(id) = st.node(h) else {
            return 0;
        };
        let found = match which {
            0 => st.doc.first_child(id),
            1 => st.doc.last_child(id),
            2 => st.doc.next_sibling(id),
            _ => st.doc.previous_sibling(id),
        };
        found.map_or(0, |id| st.handle(id))
    });
    native!("text", s, move |h: u32| -> String {
        let st = s.borrow();
        st.node(h)
            .map(|id| st.doc.text_content(id))
            .unwrap_or_default()
    });
    native!("setText", s, move |ctx: Ctx<'js>,
                                h: u32,
                                text: String|
          -> Result<()> {
        let mut st = s.borrow_mut();
        check_room(&ctx, &st, text.len())?;
        if let Some(id) = st.node(h) {
            st.doc.set_text_content(id, &text);
        }
        Ok(())
    });
    native!("attr", s, move |h: u32, name: String| -> Option<String> {
        let st = s.borrow();
        st.node(h)
            .and_then(|id| st.doc.attribute(id, &name.to_ascii_lowercase()))
            .map(str::to_owned)
    });
    native!("attrNames", s, move |h: u32| -> Vec<String> {
        let st = s.borrow();
        st.node(h)
            .map(|id| st.doc.attribute_names(id))
            .unwrap_or_default()
    });
    native!("setAttr", s, move |ctx: Ctx<'js>,
                                h: u32,
                                name: String,
                                value: String|
          -> Result<()> {
        let mut st = s.borrow_mut();
        check_room(&ctx, &st, name.len() + value.len())?;
        if let Some(id) = st.node(h) {
            st.doc.set_attribute(id, &name, &value);
        }
        Ok(())
    });
    native!("removeAttr", s, move |h: u32, name: String| {
        let mut st = s.borrow_mut();
        if let Some(id) = st.node(h) {
            st.doc.remove_attribute(id, &name);
        }
    });
    native!("create", s, move |ctx: Ctx<'js>,
                               tag: String|
          -> Result<u32> {
        let mut st = s.borrow_mut();
        check_room(&ctx, &st, tag.len())?;
        let id = st.doc.create_element(&tag);
        Ok(st.handle(id))
    });
    native!("createText", s, move |ctx: Ctx<'js>,
                                   text: String|
          -> Result<u32> {
        let mut st = s.borrow_mut();
        check_room(&ctx, &st, text.len())?;
        let id = st.doc.create_text(&text);
        Ok(st.handle(id))
    });
    native!("createComment", s, move |ctx: Ctx<'js>,
                                      text: String|
          -> Result<u32> {
        let mut st = s.borrow_mut();
        check_room(&ctx, &st, text.len())?;
        let id = st.doc.create_comment(&text);
        Ok(st.handle(id))
    });
    native!("insert", s, move |parent: u32,
                               child: u32,
                               reference: u32|
          -> bool {
        let mut st = s.borrow_mut();
        let (Some(p), Some(c)) = (st.node(parent), st.node(child)) else {
            return false;
        };
        let r = st.node(reference);
        let ok = st.doc.insert_before(p, c, r);
        // Scripts inserted into the live document run after the current one.
        if ok && st.doc.tag_name(c) == Some("script") && st.doc.is_connected(c) {
            st.queue_script(c);
        }
        ok
    });
    native!("detach", s, move |h: u32| {
        let mut st = s.borrow_mut();
        if let Some(id) = st.node(h) {
            st.doc.detach(id);
        }
    });
    native!("clone", s, move |ctx: Ctx<'js>,
                              h: u32,
                              deep: bool|
          -> Result<u32> {
        let mut st = s.borrow_mut();
        // The copy is at most as large as the document is now.
        let most = if deep { st.doc.memory_used() } else { 0 };
        check_room(&ctx, &st, most)?;
        Ok(
            match st.node(h).and_then(|id| st.doc.clone_node(id, deep)) {
                Some(copy) => st.handle(copy),
                None => 0,
            },
        )
    });
    native!("parseDocument", s, move |ctx: Ctx<'js>,
                                      html: String|
          -> Result<u32> {
        let mut st = s.borrow_mut();
        check_room(&ctx, &st, html.len())?;
        let id = st.doc.parse_beside(&html);
        Ok(st.handle(id))
    });
    native!("crypto", _s, move |ctx: Ctx<'js>,
                                op: String,
                                name: String,
                                args: Vec<String>,
                                number: f64|
          -> Result<
        Option<Vec<TypedArray<'js, u8>>>,
    > {
        let args: Vec<_> = args.iter().map(|a| from_latin1(a)).collect();
        crate::crypto::run(&op, &name, &args, number)
            .map(|out| {
                out.into_iter()
                    .map(|bytes| TypedArray::<u8>::new(ctx.clone(), bytes))
                    .collect()
            })
            .transpose()
    });
    native!("connected", s, move |h: u32| -> bool {
        let st = s.borrow();
        st.node(h).is_some_and(|id| st.doc.is_connected(id))
    });
    native!("customIn", s, move |h: u32| -> Vec<u32> {
        let mut st = s.borrow_mut();
        let Some(id) = st.node(h) else {
            return Vec::new();
        };
        let found = st.doc.custom_elements(id);
        found.into_iter().map(|id| st.handle(id)).collect()
    });
    native!("templateContent", s, move |h: u32| -> u32 {
        let mut st = s.borrow_mut();
        let Some(id) = st.node(h) else { return 0 };
        let contents = st.doc.template_contents(id);
        st.handle(contents)
    });
    native!("attachShadow", s, move |host: u32, root: u32| -> bool {
        let mut st = s.borrow_mut();
        match (st.node(host), st.node(root)) {
            (Some(host), Some(root)) => st.doc.attach_shadow(host, root),
            _ => false,
        }
    });
    native!("shadowRoot", s, move |h: u32| -> u32 {
        let mut st = s.borrow_mut();
        match st.node(h).and_then(|id| st.doc.shadow_root(id)) {
            Some(root) => st.handle(root),
            None => 0,
        }
    });
    native!("shadowHost", s, move |h: u32| -> u32 {
        let mut st = s.borrow_mut();
        match st.node(h).and_then(|id| st.doc.shadow_host(id)) {
            Some(host) => st.handle(host),
            None => 0,
        }
    });
    native!("assigned", s, move |h: u32| -> Vec<u32> {
        let mut st = s.borrow_mut();
        let nodes = st.node(h).map(|id| st.doc.assigned_nodes(id));
        let nodes = nodes.unwrap_or_default();
        nodes.into_iter().map(|id| st.handle(id)).collect()
    });
    native!("adoptStyles", s, move |ctx: Ctx<'js>,
                                    h: u32,
                                    css: String|
          -> Result<()> {
        let mut st = s.borrow_mut();
        check_room(&ctx, &st, css.len())?;
        if let Some(id) = st.node(h) {
            st.doc.adopt_styles(id, &css);
        }
        Ok(())
    });
    native!("innerHTML", s, move |h: u32| -> String {
        let st = s.borrow();
        st.node(h)
            .map(|id| st.doc.inner_html(id))
            .unwrap_or_default()
    });
    native!("outerHTML", s, move |h: u32| -> String {
        let st = s.borrow();
        st.node(h)
            .map(|id| st.doc.outer_html(id))
            .unwrap_or_default()
    });
    native!("setInnerHTML", s, move |ctx: Ctx<'js>,
                                     h: u32,
                                     html: String|
          -> Result<()> {
        let mut st = s.borrow_mut();
        check_room(&ctx, &st, html.len())?;
        if let Some(id) = st.node(h) {
            st.doc.set_inner_html(id, &html);
        }
        Ok(())
    });
    native!("query", s, move |ctx: Ctx<'js>,
                              root: u32,
                              css: String,
                              first: bool|
          -> Result<Vec<u32>> {
        let mut st = s.borrow_mut();
        let Some(root) = st.node(root) else {
            return Ok(Vec::new());
        };
        match st.doc.query(root, &css, first) {
            Ok(ids) => Ok(ids.into_iter().map(|id| st.handle(id)).collect()),
            Err(err) => Err(Exception::throw_syntax(&ctx, &err.to_string())),
        }
    });
    native!("matches", s, move |ctx: Ctx<'js>,
                                h: u32,
                                css: String|
          -> Result<bool> {
        let st = s.borrow();
        let Some(id) = st.node(h) else {
            return Ok(false);
        };
        st.doc
            .matches(id, &css)
            .map_err(|err| Exception::throw_syntax(&ctx, &err.to_string()))
    });
    native!("byId", s, move |wanted: String| -> u32 {
        let mut st = s.borrow_mut();
        match st.doc.element_by_id(&wanted) {
            Some(id) => st.handle(id),
            None => 0,
        }
    });
    native!("special", s, move |tag: String| -> u32 {
        let mut st = s.borrow_mut();
        match st.doc.special_element(&tag) {
            Some(id) => st.handle(id),
            None => 0,
        }
    });
    native!("console", s, move |level: String, text: String| {
        s.borrow_mut().console(&level, &text);
    });
    // [width, height, pixel ratio, 1 for a phone].
    native!("viewport", s, move || -> Vec<f64> {
        let view = s.borrow().viewport;
        vec![
            view.width.into(),
            view.height.into(),
            view.pixel_ratio.into(),
            view.mobile.into(),
        ]
    });
    native!("baseUrl", s, move || -> String {
        s.borrow()
            .doc
            .base_url()
            .map_or_else(|| "about:blank".to_owned(), Url::to_string)
    });
    native!("userAgent", s, move || -> String {
        s.borrow().user_agent.clone()
    });
    // [name, seconds east of UTC, abbreviation] of a time zone at a moment;
    // no name means the zone of this machine.
    native!("zone", _s, move |name: Option<String>,
                              ms: f64|
          -> Option<Vec<String>> {
        let zone = match name.as_deref() {
            Some(name) if name.eq_ignore_ascii_case("utc") => TimeZone::UTC,
            Some(name) => TimeZone::get(name).ok()?,
            None => TimeZone::system(),
        };
        let at = Timestamp::from_millisecond(ms as i64).unwrap_or_default();
        let info = zone.to_offset_info(at);
        Some(vec![
            zone.iana_name().unwrap_or("UTC").to_owned(),
            info.offset().seconds().to_string(),
            info.abbreviation().to_owned(),
        ])
    });
    native!("elapsed", s, move || -> f64 {
        let st = s.borrow();
        st.started.elapsed().as_secs_f64() * 1000.0 - st.clock_base
    });
    native!("resolve", s, move |input: String,
                                base: Option<String>|
          -> Option<String> {
        let base = match base {
            Some(b) => Url::parse(&b).ok(),
            None => s.borrow().doc.base_url().cloned(),
        };
        match base {
            Some(b) => b.join(&input).ok().map(String::from),
            None => Url::parse(&input).ok().map(String::from),
        }
    });
    native!("urlParts", s, move |href: String| -> Option<Vec<String>> {
        let _ = &s;
        let u = Url::parse(&href).ok()?;
        let host = match (u.host_str(), u.port()) {
            (Some(h), Some(p)) => format!("{h}:{p}"),
            (Some(h), None) => h.to_owned(),
            _ => String::new(),
        };
        Some(vec![
            u.as_str().to_owned(),
            format!("{}:", u.scheme()),
            host,
            u.host_str().unwrap_or("").to_owned(),
            u.port().map(|p| p.to_string()).unwrap_or_default(),
            u.path().to_owned(),
            u.query().map(|q| format!("?{q}")).unwrap_or_default(),
            u.fragment().map(|f| format!("#{f}")).unwrap_or_default(),
            u.origin().ascii_serialization(),
            u.username().to_owned(),
            u.password().unwrap_or("").to_owned(),
        ])
    });
    // Starts a request and returns its id. The result arrives later through
    // `__headless_chicken_fetched`.
    native!("fetch", s, move |url: String,
                              method: String,
                              headers: Vec<String>,
                              body: Option<String>,
                              binary: bool,
                              credentials: u32|
          -> u32 {
        let mut st = s.borrow_mut();
        let resolved = st.resolve(&url);
        let mut headers = headers.into_iter();
        let mut pairs = Vec::new();
        while let (Some(name), Some(value)) = (headers.next(), headers.next()) {
            pairs.push((name, value));
        }
        let body = body.map(|body| {
            if binary {
                from_latin1(&body)
            } else {
                body.into_bytes()
            }
        });
        let credentials = match credentials {
            0 => Credentials::Omit,
            2 => Credentials::Include,
            _ => Credentials::SameOrigin,
        };
        st.start_fetch(resolved, &url, |url| PageRequest {
            url,
            method,
            headers: pairs,
            body,
            credentials,
            purpose: crate::Purpose::Fetch,
        })
    });
    let contexts = crate::gl::install(ctx, &api, stop)?;
    // The picture of a WebGL context: its number and size.
    native!("glPaint", s, move |id: u32| -> Option<Vec<u32>> {
        let (width, height, pixels) = contexts.picture(id)?;
        s.borrow_mut().paint(|painter, _| {
            let made = painter.make(width, height)?;
            painter.write(made, 0, 0, width, pixels);
            Some(vec![made, width, height])
        })
    });
    native!("loadImage", s, move |url: String| -> u32 {
        s.borrow_mut().start_image(&url)
    });
    native!("loadLink", s, move |url: String, style: bool| -> u32 {
        s.borrow_mut().start_link(&url, style)
    });
    native!("color", s, move |css: String| -> Option<Vec<u8>> {
        let mut st = s.borrow_mut();
        let color = st.paint(|painter, _| painter.color(&css));
        // Where nothing is drawn, every color will do.
        let color = color.or_else(|| (!st.paints()).then_some([0, 0, 0, 255]));
        color.map(Vec::from)
    });
    native!("makePicture", s, move |width: u32, height: u32| -> u32 {
        s.borrow_mut()
            .paint(|painter, _| painter.make(width, height))
            .unwrap_or(0)
    });
    native!("decodeImage", s, move |file: String| -> Option<Vec<u32>> {
        let (id, width, height) = s
            .borrow_mut()
            .paint(|painter, _| painter.decode(from_latin1(&file)))?;
        Some(vec![id, width, height])
    });
    native!("discard", s, move |id: u32| {
        // Runs whenever QuickJS lets go of something.
        if let Ok(mut st) = s.try_borrow_mut() {
            st.paint(|painter, _| painter.discard(id));
        }
    });
    native!("draw", s, move |id: u32,
                             commands: Vec<f64>,
                             texts: Vec<String>| {
        s.borrow_mut()
            .paint(|painter, deadline| painter.draw(id, &commands, &texts, deadline));
    });
    native!("measure", s, move |font: String,
                                text: String|
          -> Vec<f64> {
        let size = s
            .borrow_mut()
            .paint(|painter, _| painter.measure(&font, &text));
        size.to_vec()
    });
    native!("write", s, move |id: u32,
                              x: i32,
                              y: i32,
                              width: u32,
                              data: String| {
        s.borrow_mut()
            .paint(|painter, _| painter.write(id, x, y, width, from_latin1(&data)));
    });
    {
        let s = Rc::clone(&state);
        let read = move |ctx: Ctx<'js>, id: u32, x: i32, y: i32, width: u32, height: u32| {
            let pixels = s
                .borrow_mut()
                .paint(|painter, _| painter.read(id, x, y, width, height));
            pixels
                .map(|pixels| TypedArray::<u8>::new(ctx, pixels))
                .transpose()
        };
        api.set("read", Function::new(ctx.clone(), read)?)?;
        let s = Rc::clone(&state);
        let encode = move |ctx: Ctx<'js>, id: u32, kind: String, quality: f64| {
            let file = s
                .borrow_mut()
                .paint(|painter, _| painter.encode(id, &kind, quality));
            file.map(|(kind, file)| {
                let made = rquickjs::Array::new(ctx.clone())?;
                made.set(0, kind)?;
                made.set(1, TypedArray::<u8>::new(ctx, file)?)?;
                Ok::<_, rquickjs::Error>(made)
            })
            .transpose()
        };
        api.set("encodeImage", Function::new(ctx.clone(), encode)?)?;
    }
    // Shows a picture on a canvas in screenshots.
    native!("showPicture", s, move |h: u32, id: u32| {
        let mut st = s.borrow_mut();
        let Some(node) = st.node(h) else { return };
        if let Some((_, file)) = st.paint(|painter, _| painter.encode(id, "image/png", 0.0)) {
            st.doc.draw_as(node, &file);
        }
    });
    // Asks for another global object, for a worker. It arrives through
    // `__headless_chicken_realm`.
    native!("makeRealm", s, move || s.borrow_mut().realms_wanted += 1);
    // A script a worker waits for.
    native!("importScript", s, move |url: String| -> Option<String> {
        let mut st = s.borrow_mut();
        crate::load_script(&mut st, None, &url).map(|(_, source)| source)
    });
    api.set(
        "runScript",
        Function::new(
            ctx.clone(),
            |ctx: Ctx<'js>, source: String, name: String| -> Result<()> {
                let mut options = rquickjs::context::EvalOptions::default();
                options.strict = false;
                options.filename = Some(name);
                ctx.eval_with_options(source, options)
            },
        )?,
    )?;
    // The source is only given for modules that are not at their address.
    native!("runModule", s, move |ctx: Ctx<'js>,
                                  url: String,
                                  source: Option<String>|
          -> Result<rquickjs::Promise<'js>> {
        let source = match source {
            Some(source) => Some(source),
            None => crate::load_script(&mut s.borrow_mut(), None, &url).map(|(_, source)| source),
        };
        let source = source
            .ok_or_else(|| Exception::throw_type(&ctx, &format!("{url} could not be loaded")))?;
        let module = crate::modules::declare(&ctx, &s, &url, source)?;
        module.meta()?.set("url", url)?;
        Ok(module.eval()?.1)
    });
    native!("paints", s, move || s.borrow_mut().paints());
    native!("wasmValid", s, move |bytes: String| -> bool {
        let _ = &s;
        crate::wasm::Module::check(&from_latin1(&bytes)).is_ok()
    });
    // The number of a module and what is in it, or 0 and what is wrong.
    native!("wasmRead", s, move |ctx: Ctx<'js>, bytes: String| {
        let mut st = s.borrow_mut();
        let used: usize = st.wasm.values().map(crate::wasm::Module::size).sum();
        let read = if used + bytes.len() > crate::MAX_WASM {
            Err("the page has too many modules".to_owned())
        } else {
            crate::wasm::Module::read(from_latin1(&bytes))
        };
        let (id, text) = match read {
            Ok((module, about)) => {
                let id = st.wasm.keys().max().map_or(1, |last| last + 1);
                st.wasm.insert(id, module);
                (id, about.to_string())
            }
            Err(problem) => (0, problem),
        };
        let made = rquickjs::Array::new(ctx)?;
        made.set(0, id)?;
        made.set(1, text)?;
        Ok::<_, rquickjs::Error>(made)
    });
    native!("wasmDiscard", s, move |id: u32| {
        if let Ok(mut st) = s.try_borrow_mut() {
            st.wasm.remove(&id);
        }
    });
    native!("wasmCode", s, move |ctx: Ctx<'js>,
                                 id: u32,
                                 index: usize|
          -> Result<String> {
        let st = s.borrow();
        let code = match st.wasm.get(&id) {
            Some(module) => module.code(index),
            None => Err("the module is gone".to_owned()),
        };
        code.map_err(|problem| Exception::throw_range(&ctx, &problem))
    });
    native!(
        "wasmData",
        s,
        move |ctx: Ctx<'js>, id: u32, index: usize| {
            let st = s.borrow();
            let data = st.wasm.get(&id).map(|module| module.data(index).to_vec());
            TypedArray::<u8>::new(ctx, data.unwrap_or_default())
        }
    );
    native!(
        "wasmCustom",
        s,
        move |ctx: Ctx<'js>, id: u32, name: String| {
            let st = s.borrow();
            let parts = st.wasm.get(&id).map(|module| module.custom(&name));
            parts
                .unwrap_or_default()
                .into_iter()
                .map(|part| TypedArray::<u8>::new(ctx.clone(), part.to_vec()))
                .collect::<Result<Vec<_>>>()
        }
    );
    // Opens a WebSocket or an event stream; what happens to it arrives
    // through `__headless_chicken_heard`.
    native!("connect", s, move |url: String,
                                protocols: Vec<String>|
          -> u32 {
        let mut st = s.borrow_mut();
        let resolved = st.resolve(&url);
        st.connect(resolved, protocols)
    });
    // 1: text, 2: bytes, 3: close with a code.
    native!("say", s, move |id: u32,
                            kind: u32,
                            data: String,
                            code: u16| {
        let said = match kind {
            1 => PageEvent::Text(data),
            2 => PageEvent::Bytes(from_latin1(&data)),
            _ => PageEvent::Closed { code, reason: data },
        };
        s.borrow_mut().say(id, said);
    });
    // Bounds (4 numbers), offsets (4), borders and inner size (4), scroll
    // position and content size (4), the offset parent, then the bounds of
    // each line. Nothing for elements without a box.
    native!("geometry", s, move |h: u32| -> Option<Vec<f64>> {
        let mut st = s.borrow_mut();
        let id = st.node(h)?;
        let g = st.layout(|layout, patience| layout.geometry(id, patience))??;
        let parent = g.offset_parent.map_or(0, |id| st.handle(id));
        let mut all = Vec::with_capacity(17 + 4 * g.lines.len());
        for part in [g.bounds, g.offset, g.client, g.scroll] {
            all.extend(part);
        }
        all.push(parent.into());
        all.extend(g.lines.iter().flatten());
        Some(all)
    });
    native!("computed", s, move |h: u32,
                                 name: String|
          -> Option<String> {
        let mut st = s.borrow_mut();
        let id = st.node(h)?;
        st.layout(|layout, patience| layout.style(id, name, patience))?
    });
    native!("elementAt", s, move |x: f64, y: f64| -> u32 {
        let mut st = s.borrow_mut();
        let found = st.layout(|layout, patience| layout.element_at(x, y, patience));
        found.flatten().map_or(0, |id| st.handle(id))
    });
    native!("scrollTo", s, move |h: u32, x: f64, y: f64| {
        let mut st = s.borrow_mut();
        if let Some(id) = st.node(h) {
            st.layout(|layout, patience| layout.scroll(id, x, y, patience));
        }
    });
    native!("supports", s, move |condition: String| -> bool {
        let mut st = s.borrow_mut();
        st.supports(condition)
    });
    native!("cookies", s, move || -> Option<String> {
        s.borrow_mut().loader.cookies()
    });
    native!("setCookie", s, move |cookie: String| -> bool {
        s.borrow_mut().loader.set_cookie(&cookie)
    });
    native!("error", s, move |message: String| {
        s.borrow_mut().error(message);
    });
    api.set(
        "encode",
        Function::new(ctx.clone(), |ctx: Ctx<'js>, text: String| {
            TypedArray::<u8>::new(ctx, text.into_bytes())
        })?,
    )?;
    api.set(
        "decode",
        Function::new(ctx.clone(), |bytes: String| -> String {
            let bytes = from_latin1(&bytes);
            let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes);
            String::from_utf8_lossy(bytes).into_owned()
        })?,
    )?;

    // Evaluates a lazily loaded part of the prelude (see `prelude_cache`).
    api.set(
        "load",
        Function::new(ctx.clone(), |ctx: Ctx<'js>, name: String| -> Result<()> {
            let chunk = crate::prelude_cache::Chunk::named(&name)
                .ok_or_else(|| Exception::throw_type(&ctx, "unknown chunk"))?;
            crate::prelude_cache::evaluate(&ctx, chunk)
                .map_err(|message| Exception::throw_internal(&ctx, &message))
        })?,
    )?;

    crate::inspect::install(ctx, &api, &state)?;
    ctx.globals().set("__headless_chicken", api)?;
    Ok(())
}

fn is_fragment(st: &State, id: NodeId) -> bool {
    st.doc.node_kind(id) == Some(NodeKind::Fragment)
}
