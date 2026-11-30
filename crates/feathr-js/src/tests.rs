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
    run_page(Document::parse(html, Some(&base)), loader, config)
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
fn modules_and_data_scripts_are_skipped() {
    let html =
        r##"<script type="module">x()</script><script type="application/ld+json">{}</script>"##;
    assert!(!has_scripts(&Document::parse(html, None)));
    let (_, report) = run(html);
    assert_eq!(report.scripts_run, 0);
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
            prelude_cache::evaluate(&ctx).unwrap();
            prelude.push(t.elapsed().as_micros());
        });
    }
    install.sort_unstable();
    prelude.sort_unstable();
    eprintln!("install {}us prelude {}us", install[25], prelude[25]);
}
