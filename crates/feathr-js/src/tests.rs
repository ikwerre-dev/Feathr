#![allow(clippy::unwrap_used)]

use std::collections::HashMap;
use std::time::Duration;

use super::*;

fn run(html: &str) -> (Document, JsReport) {
    run_with(html, Box::new(NoNetwork), &JsConfig::default())
}

fn run_with(
    html: &str,
    loader: Box<dyn ResourceLoader>,
    config: &JsConfig,
) -> (Document, JsReport) {
    let base = Url::parse("https://feathr.test/page").unwrap();
    run_page(
        Document::parse(html, Some(&base)),
        loader,
        config,
        &Wait::default(),
    )
}

struct MapLoader(HashMap<String, String>);

impl ResourceLoader for MapLoader {
    fn load(&mut self, url: &Url) -> Result<(u16, String), String> {
        self.0
            .get(url.as_str())
            .map(|b| (200, b.clone()))
            .ok_or_else(|| "not found".into())
    }
}

#[test]
fn scripts_render_into_the_dom() {
    let (doc, report) = run(r##"<body><ul id=list></ul><script>
        const list = document.getElementById("list");
        for (const name of ["a", "b", "c"]) {
            const li = document.createElement("li");
            li.className = "item";
            li.textContent = name.toUpperCase();
            list.appendChild(li);
        }
        document.title = "Rendered";
    </script></body>"##);
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    assert_eq!(report.scripts_run, 1);
    let items: Vec<_> = doc
        .select("li.item")
        .unwrap()
        .into_iter()
        .map(|e| e.text)
        .collect();
    assert_eq!(items, ["A", "B", "C"]);
    assert_eq!(doc.title().as_deref(), Some("Rendered"));
}

#[test]
fn inner_html_query_and_attributes() {
    let (doc, report) = run(r##"<div id=app></div><script>
        const app = document.querySelector("#app");
        app.innerHTML = '<p class="x">one</p><p class="x y">two</p>';
        app.querySelectorAll(".x").forEach((p, i) => p.dataset.index = i);
        app.lastElementChild.classList.add("z");
        app.firstElementChild.style.color = "red";
        console.log(app.children.length, app.lastElementChild.className, app.firstElementChild.getAttribute("style"));
    </script>"##);
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    assert_eq!(report.console[0].text, "2 x y z color: red");
    assert_eq!(doc.select("p[data-index='1'].z").unwrap().len(), 1);
}

#[test]
fn timers_use_virtual_time() {
    let started = std::time::Instant::now();
    let (doc, report) = run(r##"<p id=out>waiting</p><script>
        setTimeout(() => { document.getElementById("out").textContent = "done"; }, 5000);
        let n = 0; const id = setInterval(() => { if (++n === 3) clearInterval(id); }, 1000);
    </script>"##);
    assert!(
        started.elapsed() < Duration::from_secs(1),
        "virtual clock should not sleep"
    );
    assert_eq!(doc.select_first("#out").unwrap().unwrap().text, "done");
    assert_eq!(report.timers_run, 4);
}

#[test]
fn promises_and_lifecycle_events() {
    let (doc, report) = run(r##"<body><script>
        const log = [];
        document.addEventListener("DOMContentLoaded", () => log.push("dcl"));
        window.addEventListener("load", () => {
            log.push("load");
            Promise.resolve().then(() => { log.push("micro"); document.body.dataset.log = log.join(","); });
        });
        Promise.resolve().then(() => log.push("script-micro"));
    </script></body>"##);
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    assert_eq!(
        doc.select_first("body").unwrap().unwrap().attrs["data-log"],
        "script-micro,dcl,load,micro"
    );
}

#[test]
fn event_bubbling_and_click() {
    let (_, report) = run(r##"<div id=outer><button id=b>Go</button></div><script>
        document.getElementById("outer").addEventListener("click", (e) => console.log("outer", e.target.id));
        document.getElementById("b").onclick = () => console.log("button");
        document.getElementById("b").click();
    </script>"##);
    let lines: Vec<_> = report.console.iter().map(|l| l.text.as_str()).collect();
    assert_eq!(lines, ["button", "outer b"]);
}

#[test]
fn errors_are_recorded_and_later_scripts_still_run() {
    let (doc, report) = run(r##"<script>throw new Error("boom")</script>
        <script>document.body.setAttribute("data-ok", "1")</script>"##);
    assert_eq!(report.scripts_run, 2);
    assert!(report.errors[0].contains("boom"), "{:?}", report.errors);
    assert_eq!(doc.select("body[data-ok]").unwrap().len(), 1);
}

#[test]
fn infinite_loops_are_stopped() {
    let config = JsConfig {
        time_budget: Duration::from_millis(200),
        ..Default::default()
    };
    let started = std::time::Instant::now();
    let (_, report) = run_with(
        "<script>while (true) {}</script>",
        Box::new(NoNetwork),
        &config,
    );
    assert!(report.timed_out);
    assert!(started.elapsed() < Duration::from_secs(2));
}

#[test]
fn memory_limit_is_enforced() {
    let config = JsConfig {
        memory_limit: 8 * 1024 * 1024,
        ..Default::default()
    };
    let (_, report) = run_with(
        "<script>const a = []; while (true) a.push(new Array(10000).fill(1));</script>",
        Box::new(NoNetwork),
        &config,
    );
    assert!(!report.errors.is_empty());
}

#[test]
fn external_and_inserted_scripts_load_through_the_loader() {
    let loader = MapLoader(HashMap::from([
        ("https://feathr.test/app.js".to_owned(), "document.body.dataset.app = 'yes';\
            const s = document.createElement('script'); s.src = '/late.js'; document.head.appendChild(s);".to_owned()),
        ("https://feathr.test/late.js".to_owned(), "document.body.dataset.late = 'yes';".to_owned()),
        ("https://feathr.test/data.json".to_owned(), r##"{"items":["x","y"]}"##.to_owned()),
    ]));
    let (doc, report) = run_with(
        r##"<head></head><body><script src="/app.js"></script><script>
            fetch("data.json").then(r => r.json()).then(d => {
                for (const i of d.items) document.body.insertAdjacentHTML("beforeend", `<i class=f>${i}</i>`);
            });
        </script></body>"##,
        Box::new(loader),
        &JsConfig::default(),
    );
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    assert_eq!(report.scripts_run, 3);
    assert_eq!(
        doc.select("body[data-app=yes][data-late=yes]")
            .unwrap()
            .len(),
        1
    );
    assert_eq!(doc.select("i.f").unwrap().len(), 2);
}

#[test]
fn data_and_nomodule_scripts_are_skipped() {
    let html = r##"<script type="application/ld+json">{}</script><script nomodule>x()</script>"##;
    assert!(!has_scripts(&Document::parse(html, None)));
    let (_, report) = run(html);
    assert_eq!(report.scripts_run, 0);
}

#[test]
fn modules_run_after_classic_scripts_and_import_relative_urls() {
    let mut files = HashMap::new();
    files.insert(
        "https://feathr.test/js/app.js".to_owned(),
        r#"import { label } from "./lib.js";
           document.body.dataset.order += ",module:" + label;"#
            .to_owned(),
    );
    files.insert(
        "https://feathr.test/js/lib.js".to_owned(),
        r#"export const label = "lib";"#.to_owned(),
    );
    let (doc, report) = run_with(
        r##"<body data-order="start">
        <script type="module" src="/js/app.js"></script>
        <script type="module">document.body.dataset.order += ",inline";</script>
        <script>document.body.dataset.order += ",classic";
          document.addEventListener("DOMContentLoaded", () => document.body.dataset.order += ",ready");</script>
        </body>"##,
        Box::new(MapLoader(files)),
        &JsConfig::default(),
    );
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    assert_eq!(report.scripts_run, 3);
    assert_eq!(report.network_loads, 2);
    assert_eq!(
        doc.select_first("body").unwrap().unwrap().attrs["data-order"],
        "start,classic,module:lib,inline,ready"
    );
}

#[test]
fn dynamic_import_works_from_classic_scripts() {
    let mut files = HashMap::new();
    files.insert(
        "https://feathr.test/late.js".to_owned(),
        "export default 42;".to_owned(),
    );
    let (doc, report) = run_with(
        r##"<p id=out></p><script>
        import("./late.js").then((m) => (document.getElementById("out").textContent = m.default));
        </script>"##,
        Box::new(MapLoader(files)),
        &JsConfig::default(),
    );
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    assert_eq!(doc.select_first("#out").unwrap().unwrap().text, "42");
}

#[test]
fn bare_specifiers_and_failed_modules_are_reported() {
    let (_, report) = run(r##"<script type="module">import "react";</script>"##);
    assert_eq!(report.errors.len(), 1, "{:?}", report.errors);
    assert!(
        report.errors[0].contains("import map"),
        "{:?}",
        report.errors
    );
}

const DELAYED: &str = r##"<body><script>
    setTimeout(() => document.body.innerHTML += "<p class=early>1</p>", 100);
    setTimeout(() => document.body.innerHTML += "<p class=late>2</p>", 20000);
    setTimeout(() => document.body.innerHTML += "<p class=last>3</p>", 30000);
</script></body>"##;

fn run_waiting(html: &str, wait: &Wait) -> (Document, JsReport) {
    let base = Url::parse("https://feathr.test/page").unwrap();
    run_page(
        Document::parse(html, Some(&base)),
        Box::new(NoNetwork),
        &JsConfig::default(),
        wait,
    )
}

#[test]
fn wait_until_load_skips_timers() {
    let wait = Wait {
        wait_until: WaitUntil::Load,
        ..Default::default()
    };
    let (doc, report) = run_waiting(DELAYED, &wait);
    assert_eq!(report.timers_run, 0);
    assert_eq!(doc.select("p").unwrap().len(), 0);
}

#[test]
fn wait_for_stops_as_soon_as_the_selector_appears() {
    let wait = Wait {
        wait_for: Some("p.late".into()),
        wait_ms: Some(60_000),
        ..Default::default()
    };
    let (doc, report) = run_waiting(DELAYED, &wait);
    assert_eq!(report.wait_for_found, Some(true));
    assert_eq!(report.timers_run, 2, "the 30 s timer never ran");
    assert_eq!(doc.select("p.last").unwrap().len(), 0);
}

#[test]
fn wait_for_reports_a_selector_that_never_appears() {
    let wait = Wait {
        wait_for: Some("p.never".into()),
        ..Default::default()
    };
    let (_, report) = run_waiting(DELAYED, &wait);
    assert_eq!(report.wait_for_found, Some(false));
}

#[test]
fn wait_ms_extends_the_virtual_horizon() {
    let (doc, _) = run_waiting(DELAYED, &Wait::default());
    assert_eq!(doc.select("p").unwrap().len(), 1, "default horizon is 10 s");
    let wait = Wait {
        wait_ms: Some(40_000),
        ..Default::default()
    };
    let (doc, _) = run_waiting(DELAYED, &wait);
    assert_eq!(doc.select("p").unwrap().len(), 3);
}

fn live(html: &str) -> JsPage {
    let base = Url::parse("https://feathr.test/shop/page").unwrap();
    JsPage::load(
        Document::parse(html, Some(&base)),
        Box::new(NoNetwork),
        &JsConfig::default(),
        &Wait::default(),
    )
    .unwrap()
}

fn text_of(page: &JsPage, css: &str) -> String {
    page.document()
        .select_first(css)
        .unwrap()
        .map(|e| e.text)
        .unwrap_or_default()
}

#[test]
fn clicks_run_handlers_and_settle_timers() {
    let mut page = live(
        r##"<button id=more>More</button><ul></ul><script>
        document.getElementById("more").addEventListener("click", () => {
            setTimeout(() => document.querySelector("ul").innerHTML += "<li>new</li>", 500);
        });
        </script>"##,
    );
    page.act("click", Some("#more"), "").unwrap();
    page.act("click", Some("text=more"), "").unwrap();
    // An exact button beats an earlier exact link.
    let page2 = live(r##"<a href="/login">Log in</a><form><button id=b>Log in</button></form>"##);
    let found = page2.find("text=log in").unwrap();
    assert_eq!(page2.document().tag_name(found), Some("button"));
    assert_eq!(page.document().select("li").unwrap().len(), 2);
    assert!(page.take_navigation().is_none());
    let err = page.act("click", Some("#missing"), "").unwrap_err();
    assert_eq!(err.code(), "element_not_found");
}

#[test]
fn links_and_location_changes_become_navigations() {
    let mut page = live(
        r##"<a href="../cart?x=1">Cart</a><a href="#top">Top</a>
        <a id=js href="#" onclick="event.preventDefault(); location.href = '/login'">Log in</a>"##,
    );
    page.act("click", Some("text=Top"), "").unwrap();
    assert!(
        page.take_navigation().is_none(),
        "hash links stay on the page"
    );
    page.act("click", Some("text=Cart"), "").unwrap();
    let nav = page.take_navigation().unwrap();
    assert_eq!(nav.url.as_str(), "https://feathr.test/cart?x=1");
    assert_eq!(nav.form, None);
    page.act("click", Some("#js"), "").unwrap();
    assert_eq!(
        page.take_navigation().unwrap().url.as_str(),
        "https://feathr.test/login"
    );
}

#[test]
fn history_push_state_is_not_a_navigation() {
    let mut page = live(r##"<script>history.pushState({}, "", "/shop/item/3")</script>"##);
    assert!(page.take_navigation().is_none());
    assert_eq!(
        page.eval("location.pathname").unwrap(),
        serde_json::json!("/shop/item/3")
    );
}

#[test]
fn typing_fires_input_events_frameworks_can_see() {
    let mut page = live(
        r##"<input id=q name=q><p id=echo></p><script>
        const q = document.getElementById("q");
        // React tracks the value on the instance; typing must bypass it.
        let tracked = "";
        const proto = Object.getPrototypeOf(q);
        const desc = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value");
        Object.defineProperty(q, "value", {
            get() { return desc.get.call(this); },
            set(v) { tracked = String(v); desc.set.call(this, v); },
        });
        q.addEventListener("input", () => {
            if (q.value !== tracked) document.getElementById("echo").textContent = q.value;
        });
        </script>"##,
    );
    page.act("type", Some("#q"), "shoes").unwrap();
    assert_eq!(text_of(&page, "#echo"), "shoes");
    page.act("fill", Some("#q"), "hats").unwrap();
    assert_eq!(text_of(&page, "#echo"), "hats");
    assert_eq!(
        page.document().select_first("#q").unwrap().unwrap().attrs["value"],
        "hats",
        "the attribute follows so screenshots show the text"
    );
}

#[test]
fn the_dom_shows_values_scripts_set() {
    let mut page = live(
        r##"<input id=a value=old><textarea id=t>x</textarea><input id=c type=checkbox checked>
        <script>document.getElementById("a").value = "loaded";</script>"##,
    );
    let attr = |page: &JsPage, css: &str, name: &str| {
        page.document()
            .select_first(css)
            .unwrap()
            .unwrap()
            .attrs
            .get(name)
            .cloned()
    };
    assert_eq!(attr(&page, "#a", "value").as_deref(), Some("loaded"));
    page.eval(
        "document.getElementById('a').value = ''; document.getElementById('t').value = 'note';
         document.getElementById('c').checked = false;",
    )
    .unwrap();
    assert_eq!(
        attr(&page, "#a", "value"),
        None,
        "empty shows the placeholder"
    );
    assert_eq!(text_of(&page, "#t"), "note");
    assert_eq!(attr(&page, "#c", "checked"), None);
}

#[test]
fn forms_submit_as_get_or_post() {
    let mut page = live(
        r##"<form action="/search"><input name=q><select name=sort><option>new</option><option value=low>Cheapest</option></select>
        <label><input type=checkbox name=stock> In stock</label><button>Go</button></form>
        <form id=login method=post action="/login"><input name=user><input type=password name=pass></form>"##,
    );
    page.act("type", Some("[name=q]"), "red shoes").unwrap();
    page.act("select", Some("[name=sort]"), "Cheapest").unwrap();
    page.act("click", Some("text=In stock"), "").unwrap();
    page.act("click", Some("text=Go"), "").unwrap();
    let nav = page.take_navigation().unwrap();
    assert_eq!(
        nav.url.as_str(),
        "https://feathr.test/search?q=red+shoes&sort=low&stock=on"
    );

    page.act("type", Some("[name=user]"), "ada").unwrap();
    page.act("type", Some("[name=pass]"), "p&ss").unwrap();
    page.act("press", Some("[name=pass]"), "Enter").unwrap();
    let nav = page.take_navigation().unwrap();
    assert_eq!(nav.url.as_str(), "https://feathr.test/login");
    assert_eq!(nav.form.as_deref(), Some("user=ada&pass=p%26ss"));
}

#[test]
fn prevented_submissions_stay_on_the_page() {
    let mut page = live(
        r##"<form><input name=q><button>Go</button></form><p id=out></p><script>
        document.querySelector("form").addEventListener("submit", (e) => {
            e.preventDefault();
            document.getElementById("out").textContent = "handled";
        });
        </script>"##,
    );
    page.act("click", Some("button"), "").unwrap();
    assert!(page.take_navigation().is_none());
    assert_eq!(text_of(&page, "#out"), "handled");
}

#[test]
fn eval_returns_json_and_awaits_promises() {
    let mut page = live("<h1>Hi</h1>");
    assert_eq!(
        page.eval("({ title: document.querySelector('h1').textContent, n: 1 + 1 })")
            .unwrap(),
        serde_json::json!({ "title": "Hi", "n": 2 })
    );
    assert_eq!(
        page.eval("new Promise((r) => setTimeout(() => r([1, 2]), 1000))")
            .unwrap(),
        serde_json::json!([1, 2])
    );
    assert_eq!(page.eval("undefined").unwrap(), serde_json::Value::Null);
    assert_eq!(
        page.eval("throw new Error('nope')").unwrap_err().code(),
        "script_error"
    );
}

#[test]
fn location_and_url() {
    let (_, report) = run(r##"<script>
        const u = new URL("/a/b?x=1#h", location.href);
        u.searchParams.set("y", "2");
        console.log(location.hostname, u.pathname, u.search, u.hash, document.querySelector("script") !== null);
    </script>"##);
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    assert_eq!(report.console[0].text, "feathr.test /a/b ?x=1&y=2 #h true");
}

#[test]
fn invalid_selector_throws_syntax_error() {
    let (_, report) = run(r##"<script>
        try { document.querySelector("[["); } catch (e) { console.log(e instanceof SyntaxError); }
    </script>"##);
    assert_eq!(report.console[0].text, "true");
}

#[test]
fn prelude_bytecode_is_reused_across_pages() {
    // The second run loads cached bytecode; both must behave identically.
    for _ in 0..2 {
        let (doc, report) = run(
            "<p id=x></p><script>document.getElementById('x').textContent = typeof document.querySelector</script>",
        );
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        assert_eq!(doc.select_first("#x").unwrap().unwrap().text, "function");
    }
}

#[test]
fn classic_scripts_run_in_sloppy_mode() {
    let (doc, report) = run(r##"<p>a</p><script>
        undeclared = 1;                       // implicit global: an error in strict mode
        document.querySelector("p").lang = "en";
        document.body.dataset.ok = String(undeclared);
    </script>"##);
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    assert_eq!(doc.select("p[lang=en]").unwrap().len(), 1);
    assert_eq!(doc.select("body[data-ok='1']").unwrap().len(), 1);
}

#[test]
#[ignore = "timing probe, run manually"]
#[allow(clippy::print_stderr)]
fn probe_js_setup() {
    use std::time::Instant;
    let html = "<p>x</p><script>1</script>";
    let _ = run(html); // warm the bytecode cache
    let mut times = Vec::new();
    for _ in 0..50 {
        let t = Instant::now();
        let _ = run(html);
        times.push(t.elapsed().as_micros());
    }
    times.sort_unstable();
    let t = Instant::now();
    for _ in 0..50 {
        let rt = Runtime::new().unwrap();
        let _ctx = Context::full(&rt).unwrap();
    }
    eprintln!(
        "run_page median {}us | runtime+context {}us each",
        times[25],
        t.elapsed().as_micros() / 50
    );
}

#[test]
#[ignore = "timing probe, run manually"]
#[allow(clippy::print_stderr)]
fn probe_prelude_eval() {
    use std::time::Instant;
    let _ = run("<script>1</script>");
    let mut install = Vec::new();
    let mut prelude = Vec::new();
    for _ in 0..50 {
        let state = Rc::new(RefCell::new(State {
            doc: Document::parse("<p>x</p>", None),
            handles: Vec::new(),
            ids: HashMap::new(),
            report: JsReport::default(),
            loader: Box::new(NoNetwork),
            loads_left: 0,
            pending_scripts: Vec::new(),
            executed: std::collections::HashSet::new(),
            started: std::time::Instant::now(),
            user_agent: String::new(),
        }));
        let rt = Runtime::new().unwrap();
        let ctx = Context::full(&rt).unwrap();
        ctx.with(|ctx| {
            let t = Instant::now();
            bindings::install(&ctx, Rc::clone(&state)).unwrap();
            install.push(t.elapsed().as_micros());
            let t = Instant::now();
            prelude_cache::evaluate(&ctx, prelude_cache::Chunk::Prelude).unwrap();
            prelude.push(t.elapsed().as_micros());
        });
    }
    install.sort_unstable();
    prelude.sort_unstable();
    eprintln!("install {}us prelude {}us", install[25], prelude[25]);
}

#[test]
fn lazily_loaded_web_apis_work() {
    let (doc, report) = run(
        r##"<form id=f><input name=q value="a b"><input type=checkbox name=c checked></form>
        <p id=out></p><script>
        const data = new FormData(document.getElementById("f"));
        const bytes = new TextEncoder().encode("héllo");
        const c = new AbortController();
        let aborted = false;
        c.signal.addEventListener("abort", () => (aborted = true));
        c.abort();
        document.getElementById("out").textContent = [
            [...data].map((p) => p.join("=")).join("&"),
            bytes.length,
            new TextDecoder().decode(bytes),
            aborted,
            typeof __feathr_withInternals,
        ].join("|");
    </script>"##,
    );
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    assert_eq!(
        doc.select_first("#out").unwrap().unwrap().text,
        "q=a b&c=on|6|héllo|true|undefined"
    );
}
