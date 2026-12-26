//! Pages driven by developer tools, one command at a time.
//!
//! [`JsPage::inspected`] makes a page whose clock follows real time and that
//! only runs while its owner calls [`JsPage::turn`]. Commands and answers are
//! JSON; `inspector.js` carries them out inside the page.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;
use std::time::{Duration, Instant};

use headless_chicken_dom::{Document, NodeId};
use rquickjs::{CatchResultExt, CaughtError, Ctx, Function, Object, Persistent, Result, Value};

use crate::{
    JsConfig, JsPage, ResourceLoader, ScriptKind, State, Viewport, drain, hand_over, run_pending,
    run_script, script_kind, script_url,
};

/// Timers run before the page's owner gets a turn again.
const TIMERS_PER_TURN: usize = 200;

/// How often to look whether the document's next script has arrived.
const SCRIPT_POLL: Duration = Duration::from_millis(4);

/// How often a page gets a fresh allowance of downloads.
const RENEWAL: Duration = Duration::from_secs(1);

/// Hears what happens in a page made by [`JsPage::inspected`].
///
/// Called on the page's thread, often while a script runs, so it must not
/// use the page.
pub trait Inspector {
    /// The result of a command as JSON, or an error object.
    fn reply(&mut self, id: u64, answer: std::result::Result<String, String>);
    /// An event of the protocol and its parameters as JSON.
    fn event(&mut self, method: &str, params: String);
    /// Something the page's owner has to act on, with details as JSON.
    fn note(&mut self, kind: &str, details: String);
    /// Asks the user something (`alert`, `confirm`, `prompt`) and waits for
    /// the answer as JSON. The page stands still meanwhile.
    fn ask(&mut self, kind: &str, details: String) -> Option<String>;
    /// A message of the engine itself, such as a script that did not load.
    fn log(&mut self, level: &str, text: &str);
}

/// What an inspected page keeps besides a [`JsPage`]'s own state.
pub(crate) struct Inspection {
    /// The functions of `inspector.js`.
    hooks: Persistent<Object<'static>>,
    /// Scripts of the document that have not run yet.
    scripts: RefCell<VecDeque<NodeId>>,
    stage: Cell<Stage>,
    /// Milliseconds until the next timer is due; negative without one.
    next_timer: Cell<f64>,
    renewed: Cell<Instant>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Stage {
    New,
    Scripts,
    Loaded,
}

/// The functions `inspector.js` needs besides those of `bindings.rs`.
pub(crate) fn install<'js>(
    ctx: &Ctx<'js>,
    api: &Object<'js>,
    state: &Rc<RefCell<State>>,
) -> Result<()> {
    if state.borrow().inspector.is_none() {
        return Ok(());
    }
    macro_rules! native {
        ($name:literal, $state:ident, $f:expr) => {{
            let $state = Rc::clone(state);
            api.set($name, Function::new(ctx.clone(), $f)?)?;
        }};
    }
    native!("reply", s, move |id: f64, ok: bool, json: String| {
        if let Some(inspector) = &mut s.borrow_mut().inspector {
            inspector.reply(id as u64, if ok { Ok(json) } else { Err(json) });
        }
    });
    native!("event", s, move |method: String, json: String| {
        if let Some(inspector) = &mut s.borrow_mut().inspector {
            inspector.event(&method, json);
        }
    });
    native!("note", s, move |kind: String, json: String| {
        if let Some(inspector) = &mut s.borrow_mut().inspector {
            inspector.note(&kind, json);
        }
    });
    native!("ask", s, move |kind: String,
                            json: String|
          -> Option<String> {
        s.borrow_mut().off_the_clock(|st| {
            let inspector = st.inspector.as_mut()?;
            inspector.ask(&kind, json)
        })
    });
    // Moves the page's clock to now. Returns its time.
    native!("advanceClock", s, move || -> f64 {
        let mut st = s.borrow_mut();
        st.clock_base = st.started.elapsed().as_secs_f64() * 1000.0;
        st.clock_base
    });
    // Queues the scripts of a document that was replaced.
    native!("queueScripts", s, move || {
        let mut st = s.borrow_mut();
        for script in st.doc.elements_by_tag("script") {
            if !st.executed.contains(&script) && script_kind(&st.doc, script) != ScriptKind::Skip {
                st.queue_script(script);
            }
        }
    });
    native!(
        "setViewport",
        s,
        move |width: u32, height: u32, pixel_ratio: f64, mobile: bool| {
            let mut st = s.borrow_mut();
            st.viewport = Viewport {
                width,
                height,
                pixel_ratio: pixel_ratio as f32,
                mobile,
            };
            // Made again for the new size when something asks for it.
            st.layout = None;
        }
    );
    native!("setUserAgent", s, move |name: String| {
        s.borrow_mut().user_agent = name;
    });
    native!("run", s, move |ctx: Ctx<'js>,
                            source: String,
                            name: String|
          -> Result<Value<'js>> {
        let names = s.borrow_mut().names_in(&source);
        if !names.is_empty() {
            crate::call_hook(&ctx, &s, "__headless_chicken_names", (names,));
        }
        let mut options = rquickjs::context::EvalOptions::default();
        options.strict = false;
        options.filename = Some(name);
        ctx.eval_with_options(source, options)
    });
    Ok(())
}

/// The address of a script, or of the page for one written in it. Only
/// inspected pages show it.
pub(crate) fn script_name(state: &Rc<RefCell<State>>, script: NodeId) -> Option<String> {
    let st = state.borrow();
    let url = script_url(&st.doc, script);
    if st.inspector.is_none() {
        return url.map(String::from);
    }
    let url = url.as_ref().or_else(|| st.doc.base_url())?;
    Some(url.to_string())
}

/// Records an error nothing caught.
pub(crate) fn uncaught<'js>(ctx: &Ctx<'js>, state: &Rc<RefCell<State>>, err: CaughtError<'js>) {
    let inspected = state.borrow().inspector.is_some();
    let value = match &err {
        CaughtError::Exception(exception) => Some(exception.clone().into_value()),
        CaughtError::Value(value) => Some(value.clone()),
        CaughtError::Error(_) => None,
    };
    if inspected && let Some(value) = value {
        let hook = ctx.globals().get::<_, Function<'js>>("reportError");
        if hook.and_then(|hook| hook.call::<_, ()>((value,))).is_ok() {
            return;
        }
        // Whatever the hook threw must not stay pending.
        let _ = ctx.catch();
    }
    state.borrow_mut().error(err.to_string());
}

impl JsPage {
    /// A page for developer tools. Nothing of it runs before the first
    /// [`turn`](Self::turn). `setup` is JSON for `start` in `inspector.js`.
    pub fn inspected(
        doc: Document,
        loader: Box<dyn ResourceLoader>,
        config: &JsConfig,
        inspector: Box<dyn Inspector>,
        setup: &str,
    ) -> std::result::Result<Self, String> {
        let deadline = Rc::new(crate::budget::Budget::new(config.time_budget));
        let mut state = State::new(doc, loader, config, Rc::clone(&deadline));
        state.inspector = Some(inspector);
        let state = Rc::new(RefCell::new(state));
        let mut page = Self::start(&state, config, deadline)?;
        let hooks = page.context.with(|ctx| {
            ctx.globals()
                .get::<_, Function<'_>>("__headless_chicken_inspect")
                .and_then(|start| start.call::<_, Object<'_>>((setup,)))
                .catch(&ctx)
                .map(|hooks| Persistent::save(&ctx, hooks))
                .map_err(|err| err.to_string())
        })?;
        page.inspection = Some(Inspection {
            hooks,
            scripts: RefCell::new(page.initial_scripts()),
            stage: Cell::new(Stage::New),
            next_timer: Cell::new(0.0),
            renewed: Cell::new(Instant::now()),
        });
        Ok(page)
    }

    /// Carries out a command. The answer arrives at [`Inspector::reply`],
    /// maybe only after later turns.
    pub fn inspect(&mut self, id: u64, method: &str, params: &str) {
        let Some(inspection) = &self.inspection else {
            return;
        };
        self.begin_turn(inspection);
        let failed = self.context.with(|ctx| {
            let result = hook(&ctx, inspection, "dispatch")
                .and_then(|f| f.call::<_, Option<Function<'_>>>((id as f64, method, params)))
                .and_then(|steps| {
                    let Some(steps) = steps else { return Ok(()) };
                    // Promise jobs and due timers run between events.
                    while steps.call::<_, bool>(())? {
                        self.catch_up(&ctx);
                    }
                    Ok(())
                })
                .catch(&ctx)
                .err()
                .map(|err| err.to_string());
            self.catch_up(&ctx);
            failed_or_interrupted(result, self.interrupted.get())
        });
        if let Some(message) = failed
            && let Some(inspector) = &mut self.state.borrow_mut().inspector
        {
            let error = serde_json::json!({ "code": -32000, "message": message });
            // Nobody hears it if the command was answered already.
            inspector.reply(id, Err(error.to_string()));
        }
        self.end_turn(inspection, true);
    }

    /// Lets the page run what is due: its next script, timers, answers from
    /// the network, promise jobs. Never waits for more than what a script
    /// itself waits for, such as the modules it imports.
    pub fn turn(&mut self) {
        let Some(inspection) = &self.inspection else {
            return;
        };
        self.begin_turn(inspection);
        self.make_realms();
        self.context.with(|ctx| match inspection.stage.get() {
            Stage::New => {
                inspection.stage.set(Stage::Scripts);
                self.call(&ctx, inspection, "begin");
                self.catch_up(&ctx);
            }
            Stage::Scripts if !self.next_script_is_here(inspection) => {}
            Stage::Scripts => {
                let next = inspection.scripts.borrow_mut().pop_front();
                match next {
                    Some(script) => run_script(&ctx, &self.state, script),
                    None => {
                        inspection.stage.set(Stage::Loaded);
                        self.call(&ctx, inspection, "loaded");
                    }
                }
                self.catch_up(&ctx);
            }
            Stage::Loaded => {}
        });
        self.context.with(|ctx| {
            for _ in 0..TIMERS_PER_TURN {
                if self.state.borrow().expired() || !self.tick(&ctx) {
                    break;
                }
                self.catch_up(&ctx);
            }
            loop {
                let news = self.state.borrow_mut().fetched.pop_front();
                let Some((id, event)) = news else { break };
                hand_over(&ctx, &self.state, id, event);
                self.catch_up(&ctx);
            }
        });
        self.end_turn(inspection, false);
    }

    /// Waits until the page has something to do, for `most` at the longest.
    pub fn rest(&mut self, most: Duration) {
        let Some(inspection) = &self.inspection else {
            return;
        };
        let late =
            inspection.stage.get() == Stage::Scripts && !self.next_script_is_here(inspection);
        let most = if late { most.min(SCRIPT_POLL) } else { most };
        let mut st = self.state.borrow_mut();
        if (inspection.stage.get() != Stage::Loaded && !late)
            || !st.fetched.is_empty()
            || !st.pending_scripts.is_empty()
            || st.realms_wanted > 0
        {
            return;
        }
        let due = inspection.next_timer.get();
        let wait = if due < 0.0 {
            most
        } else {
            most.min(Duration::from_secs_f64(due.clamp(1.0, 1e9) / 1000.0))
        };
        st.listen(wait);
    }

    /// Requests of scripts that have not been answered.
    pub fn requests_in_flight(&self) -> usize {
        let st = self.state.borrow();
        let open = &st.connections;
        let waiting = st.in_flight.iter().filter(|id| !open.contains(id)).count();
        waiting + st.fetched.len()
    }

    /// Shows in the document what only scripts see, such as typed text.
    /// Call this before taking a picture of it.
    pub fn show_forms(&mut self) {
        self.sync();
    }

    /// False while the script the document needs next is on its way.
    /// Commands and timers go on meanwhile.
    fn next_script_is_here(&self, inspection: &Inspection) -> bool {
        let scripts = inspection.scripts.borrow();
        let st = self.state.borrow();
        let url = scripts.front().and_then(|id| script_url(&st.doc, *id));
        url.is_none_or(|url| st.loader.is_here(&url))
    }

    fn begin_turn(&self, inspection: &Inspection) {
        self.interrupted.set(false);
        self.deadline.renew(self.config.time_budget);
        let mut st = self.state.borrow_mut();
        st.network_left = self.config.network_budget;
        if inspection.renewed.get().elapsed() >= RENEWAL {
            inspection.renewed.set(Instant::now());
            st.loads_left = self.config.max_loads;
            st.images_left = crate::MAX_IMAGES;
            st.loader.renew();
        }
    }

    fn end_turn(&self, inspection: &Inspection, commanded: bool) {
        self.context.with(|ctx| {
            let next = hook(&ctx, inspection, "after")
                .and_then(|f| f.call::<_, f64>((commanded,)))
                .catch(&ctx);
            match next {
                Ok(next) => inspection.next_timer.set(next),
                Err(err) => uncaught(&ctx, &self.state, err),
            }
            drain(&ctx, &self.state);
        });
    }

    fn catch_up(&self, ctx: &Ctx<'_>) {
        drain(ctx, &self.state);
        run_pending(ctx, &self.state);
    }

    /// Runs the next timer if it is due.
    fn tick(&self, ctx: &Ctx<'_>) -> bool {
        let Some(inspection) = &self.inspection else {
            return false;
        };
        match hook(ctx, inspection, "tick")
            .and_then(|f| f.call::<_, bool>(()))
            .catch(ctx)
        {
            Ok(ran) => ran,
            Err(err) => {
                uncaught(ctx, &self.state, err);
                true
            }
        }
    }

    fn call(&self, ctx: &Ctx<'_>, inspection: &Inspection, name: &str) {
        let result = hook(ctx, inspection, name).and_then(|f| f.call::<_, ()>(()));
        if let Err(err) = result.catch(ctx) {
            uncaught(ctx, &self.state, err);
        }
    }
}

fn hook<'js>(ctx: &Ctx<'js>, inspection: &Inspection, name: &str) -> Result<Function<'js>> {
    inspection.hooks.clone().restore(ctx)?.get(name)
}

fn failed_or_interrupted(failed: Option<String>, interrupted: bool) -> Option<String> {
    let too_long = || "Script execution was terminated: it took too long.".to_owned();
    match failed {
        Some(_) if interrupted => Some(too_long()),
        None if interrupted => Some(too_long()),
        other => other,
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use serde_json::{Value as Json, json};

    use super::*;
    use crate::NoNetwork;

    #[derive(Clone, Default)]
    struct Heard(Rc<RefCell<Vec<(String, Json)>>>);

    impl Heard {
        fn push(&self, kind: &str, json: &str) {
            let json = serde_json::from_str(json).unwrap();
            self.0.borrow_mut().push((kind.to_owned(), json));
        }

        fn take(&self, kind: &str) -> Vec<Json> {
            let mut all = self.0.borrow_mut();
            let (taken, rest) = all.drain(..).partition(|(k, _)| k == kind);
            *all = rest;
            taken.into_iter().map(|(_, json)| json).collect()
        }
    }

    impl Inspector for Heard {
        fn reply(&mut self, id: u64, answer: std::result::Result<String, String>) {
            let (Ok(json) | Err(json)) = answer;
            self.push(&format!("reply {id}"), &json);
        }
        fn event(&mut self, method: &str, params: String) {
            self.push(method, &params);
        }
        fn note(&mut self, kind: &str, details: String) {
            self.push(kind, &details);
        }
        fn ask(&mut self, kind: &str, details: String) -> Option<String> {
            self.push(kind, &details);
            Some(json!({ "accept": true, "text": "typed" }).to_string())
        }
        fn log(&mut self, level: &str, text: &str) {
            self.push("log", &json!({ "level": level, "text": text }).to_string());
        }
    }

    fn page(html: &str) -> (JsPage, Heard) {
        let heard = Heard::default();
        let config = JsConfig::default();
        let setup = json!({
            "frameId": "F".repeat(32), "loaderId": "L", "firstContext": 100,
            "worlds": ["tools"], "bindings": [{ "name": "tell", "world": null }],
            "scripts": [{ "source": "window.early = 1", "worldName": null }],
        });
        let mut page = JsPage::inspected(
            Document::parse(html, None),
            Box::new(NoNetwork),
            &config,
            Box::new(heard.clone()),
            &setup.to_string(),
        )
        .unwrap();
        for _ in 0..4 {
            page.turn();
        }
        (page, heard)
    }

    fn evaluate(page: &mut JsPage, heard: &Heard, params: Json) -> Json {
        page.inspect(7, "Runtime.evaluate", &params.to_string());
        heard.take("reply 7").pop().unwrap_or_default()
    }

    #[test]
    fn values_errors_and_promises_are_answered() {
        let (mut page, heard) = page("<title>T</title>");
        assert_eq!(heard.take("Runtime.executionContextCreated").len(), 2);
        let ask = |page: &mut JsPage, source: &str| {
            let params =
                json!({ "expression": source, "returnByValue": true, "awaitPromise": true });
            evaluate(page, &heard, params)
        };
        let done = ask(&mut page, "Promise.resolve({ a: [early, document.title] })");
        assert_eq!(done["result"]["value"], json!({ "a": [1, "T"] }));
        let failed = ask(&mut page, "null.x");
        let text = failed["exceptionDetails"]["exception"]["description"]
            .as_str()
            .unwrap();
        assert!(text.starts_with("TypeError: "), "{text}");
        assert_eq!(ask(&mut page, "-0")["result"]["unserializableValue"], "-0");
        assert_eq!(ask(&mut page, "prompt('?')")["result"]["value"], "typed");
        ask(&mut page, "tell('hi')");
        let called = &heard.take("Runtime.bindingCalled")[0];
        assert_eq!(called["payload"], "hi");
    }

    #[test]
    fn the_clock_is_real_and_a_page_without_timers_rests() {
        let (mut page, heard) = page("<script>setTimeout(() => console.log('late'), 40)</script>");
        let started = Instant::now();
        while heard.take("Runtime.consoleAPICalled").is_empty() {
            page.rest(Duration::from_millis(5));
            std::thread::sleep(Duration::from_millis(2));
            page.turn();
            assert!(started.elapsed() < Duration::from_secs(5));
        }
        assert!(started.elapsed() >= Duration::from_millis(30));
    }

    #[test]
    fn a_script_without_end_is_stopped_and_answered() {
        let heard = Heard::default();
        let config = JsConfig {
            time_budget: Duration::from_millis(100),
            ..JsConfig::default()
        };
        let setup = json!({ "frameId": "F", "loaderId": "L", "firstContext": 0, "worlds": [], "bindings": [], "scripts": [] });
        let mut page = JsPage::inspected(
            Document::parse("", None),
            Box::new(NoNetwork),
            &config,
            Box::new(heard.clone()),
            &setup.to_string(),
        )
        .unwrap();
        let answer = evaluate(&mut page, &heard, json!({ "expression": "for (;;);" }));
        assert_eq!(answer["code"], -32000, "{answer}");
        let answer = evaluate(&mut page, &heard, json!({ "expression": "1 + 1" }));
        assert_eq!(answer["result"]["value"], 2);
    }

    #[test]
    fn keys_type_into_fields_and_replace_what_is_selected() {
        let (mut page, heard) = page("<input id=q value=old>");
        let run = |page: &mut JsPage, source: &str| {
            evaluate(page, &heard, json!({ "expression": source }))["result"]["value"].clone()
        };
        run(
            &mut page,
            "q.focus(); q.select(); q.oninput = (e) => { window.trusted = e.isTrusted }",
        );
        for (key, text) in [("a", "a"), ("b", "b"), ("Backspace", ""), ("c", "c")] {
            let params = json!({ "type": "keyDown", "key": key, "text": text });
            page.inspect(8, "Input.dispatchKeyEvent", &params.to_string());
            assert_eq!(heard.take("reply 8"), [json!({})]);
        }
        assert_eq!(run(&mut page, "q.value + trusted"), "actrue");
    }

    #[test]
    fn a_document_can_be_replaced_and_loads_again() {
        let (mut page, heard) = page("<p>old</p>");
        heard.take("lifecycle");
        let html = "<p id=p>new</p><script>p.textContent += '!'</script>";
        let params = json!({ "html": html });
        page.inspect(9, "Page.setDocumentContent", &params.to_string());
        page.turn();
        page.turn();
        let names: Vec<_> = heard
            .take("lifecycle")
            .iter()
            .map(|e| e["name"].as_str().unwrap().to_owned())
            .collect();
        assert_eq!(names, ["init", "DOMContentLoaded", "load"]);
        let text = evaluate(
            &mut page,
            &heard,
            json!({ "expression": "document.body.innerText" }),
        );
        assert_eq!(text["result"]["value"], "new!");
    }

    #[test]
    fn xpath_finds_nodes_and_values() {
        let (mut page, heard) = page(
            "<ul><li class=a>one</li><li>two <b>2</b></li><li class=a>3</li></ul><p id=p>x</p>",
        );
        for (path, wanted) in [
            ("//li[@class='a'][2]", "3"),
            ("(//li)[last() - 1]/b", "2"),
            ("//li[contains(., 'tw')]/following-sibling::li", "3"),
            ("//b/ancestor::ul/li[position() < 2]", "one"),
            ("id('p') | //b", "2"),
            ("//li[not(@class)]/preceding::*[1]", "one"),
            ("//p[normalize-space(text()) = 'x' and @id]/..//p", "x"),
            ("//*[starts-with(name(), 'l') and * ]", "two 2"),
        ] {
            let source = format!(
                "document.evaluate({path:?}, document, null, 9).singleNodeValue?.textContent"
            );
            let found = evaluate(&mut page, &heard, json!({ "expression": source }));
            assert_eq!(found["result"]["value"], wanted, "{path} {found}");
        }
        for (expression, wanted) in [
            ("count(//li) * 2 - 1 = 5", json!(true)),
            ("7 mod 4 + 6 div 4", json!(4.5)),
            ("substring('12345', 2, 3)", json!("234")),
        ] {
            let source = format!(
                "(r => [r.numberValue, r.stringValue, r.booleanValue][r.resultType - 1])\
                 (document.evaluate({expression:?}, document))"
            );
            let found = evaluate(&mut page, &heard, json!({ "expression": source }));
            assert_eq!(found["result"]["value"], wanted, "{expression}");
        }
        for bad in ["//li[", "nope()", "a b", "", "@@a"] {
            let source = format!("document.evaluate({bad:?}, document)");
            let failed = evaluate(&mut page, &heard, json!({ "expression": source }));
            assert!(failed["exceptionDetails"].is_object(), "{bad}");
        }
    }
}
