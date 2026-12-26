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
    let base = Url::parse("https://headless-chicken.test/page").unwrap();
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
fn the_console_has_every_method_of_browsers() {
    let (_, report) = run(r##"<script>
        const names = "assert clear count countReset debug dir dirxml error group groupCollapsed groupEnd info log profile profileEnd table time timeEnd timeLog timeStamp trace warn";
        console.log(names.split(" ").filter((name) => typeof console[name] !== "function").join() || "all");
        console.assert(true, "quiet");
        console.assert(1 > 2, "loud", 3);
        console.assert();
        console.group("part"); console.groupEnd(); console.clear();
        console.count(); console.count(); console.count("a"); console.countReset(); console.count();
        console.timeEnd("never started");
        console.time("t"); console.timeLog("t", "so far"); console.timeEnd("t"); console.timeEnd("t");
    </script>"##);
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    let console: Vec<_> = report
        .console
        .iter()
        .map(|l| (l.level.as_str(), l.text.as_str()))
        .collect();
    assert_eq!(
        console[..8],
        [
            ("log", "all"),
            ("error", "Assertion failed: loud 3"),
            ("error", "Assertion failed"),
            ("log", "part"),
            ("log", "default: 1"),
            ("log", "default: 2"),
            ("log", "a: 1"),
            ("log", "default: 1"),
        ]
    );
    assert!(console[8].1.starts_with("t: ") && console[8].1.ends_with(" ms so far"));
    assert!(console[9].1.starts_with("t: "));
    assert_eq!(console.len(), 10);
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

fn logged(script: &str) -> Vec<String> {
    let (_, report) = run(&format!("<body><script>{script}</script></body>"));
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    report.console.into_iter().map(|l| l.text).collect()
}

#[test]
fn intl_formats_dates_in_time_zones() {
    let lines = logged(
        r#"
        const d = new Date(Date.UTC(2026, 8, 4, 15, 5, 9));
        const show = (l, o) => console.log(new Intl.DateTimeFormat(l, { timeZone: "UTC", ...o }).format(d));
        show("en-US", {});
        show("en-GB", {});
        show("en-US", { dateStyle: "full" });
        show("en-GB", { dateStyle: "full" });
        show("en-GB", { hour: "2-digit", minute: "2-digit", second: "2-digit" });
        show("en-US", { month: "short", day: "numeric", timeZone: "America/New_York", hour: "numeric", timeZoneName: "short" });
        console.log(d.toLocaleString("en-US", { timeZone: "Africa/Lagos" }));
        console.log(d.toLocaleDateString("en-US", { timeZone: "Asia/Tokyo" }));
        console.log(new Date(NaN).toLocaleString());
        try { new Intl.DateTimeFormat("en", { timeZone: "../etc/passwd" }); } catch (e) { console.log(e.name); }
        "#,
    );
    assert_eq!(
        lines,
        [
            "9/4/2026",
            "04/09/2026",
            "Friday, September 4, 2026",
            "Friday, 4 September 2026",
            "15:05:09",
            "Sep 4, 11 AM EDT",
            "9/4/2026, 4:05:09 PM",
            "9/5/2026",
            "Invalid Date",
            "RangeError",
        ]
    );
}

#[test]
fn intl_formats_numbers_and_words() {
    let lines = logged(
        r#"
        const show = (n, o) => console.log(new Intl.NumberFormat("en-US", o).format(n));
        show(1234567.891);
        show(1.005, { minimumFractionDigits: 2, maximumFractionDigits: 2 });
        show(-1234.5, { style: "currency", currency: "USD" });
        show(0.07, { style: "percent" });
        show(999999, { notation: "compact" });
        console.log((1234.5).toLocaleString(), 12345678901234567890n.toLocaleString());
        console.log([1, 2, 3, 11, 22].map((n) => new Intl.PluralRules("en", { type: "ordinal" }).select(n)).join());
        const ago = new Intl.RelativeTimeFormat("en", { numeric: "auto" });
        console.log(ago.format(-1, "day"), "|", ago.format(3, "hours"));
        console.log(new Intl.ListFormat("en").format(["a", "b", "c"]));
        console.log(["z10", "b", "z2", "B", "a"].sort(new Intl.Collator("en", { numeric: true }).compare).join());
        "#,
    );
    assert_eq!(
        lines,
        [
            "1,234,567.891",
            "1.01",
            "-$1,234.50",
            "7%",
            "1M",
            "1,234.5 12,345,678,901,234,567,890",
            "one,two,few,other,two",
            "yesterday | in 3 hours",
            "a, b, and c",
            "a,b,B,z2,z10",
        ]
    );
}

#[test]
fn window_and_dom_rect_are_classes() {
    let lines = logged(
        r#"
        console.log(window instanceof Window, document.body instanceof Window);
        const r = new DOMRect(10, 20, 30, 40);
        console.log(r.right, r.bottom, JSON.stringify(DOMRect.fromRect({ width: 5 })));
        "#,
    );
    assert_eq!(
        lines,
        [
            "true false",
            r#"40 60 {"x":0,"y":0,"width":5,"height":0,"top":0,"right":5,"bottom":0,"left":0}"#,
        ]
    );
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
        ("https://headless-chicken.test/app.js".to_owned(), "document.body.dataset.app = 'yes';\
            const s = document.createElement('script'); s.src = '/late.js'; document.head.appendChild(s);".to_owned()),
        ("https://headless-chicken.test/late.js".to_owned(), "document.body.dataset.late = 'yes';".to_owned()),
        ("https://headless-chicken.test/data.json".to_owned(), r##"{"items":["x","y"]}"##.to_owned()),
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
fn scripts_see_the_viewport() {
    let config = JsConfig {
        viewport: Viewport {
            width: 390,
            height: 844,
            pixel_ratio: 2.0,
            mobile: true,
        },
        ..JsConfig::default()
    };
    let (_, report) = run_with(
        r#"<script>
        console.log(innerWidth, innerHeight, devicePixelRatio, screen.width, navigator.maxTouchPoints);
        const yes = ["(max-width: 600px)", "(min-width:20em) and (max-width: 40em)", "(orientation: portrait)",
            "(pointer: coarse)", "(hover: none)", "print, screen and (width < 400px)", "(300px <= width <= 390px)",
            "not print", "only screen", "(any-pointer)", ""];
        const no = ["(min-width: 768px)", "(orientation: landscape)", "(hover)", "(hover: hover)", "print",
            "(prefers-color-scheme: dark)", "(width >= 400px)", "not screen", "(made-up: thing)", "(made-up)"];
        console.log(yes.filter((q) => !matchMedia(q).matches).join() || "yes");
        console.log(no.filter((q) => matchMedia(q).matches).join() || "no");
        </script>"#,
        Box::new(NoNetwork),
        &config,
    );
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    let lines: Vec<_> = report.console.iter().map(|l| l.text.as_str()).collect();
    assert_eq!(lines, ["390 844 2 390 5", "yes", "no"]);
}

#[test]
fn tee_branches_can_be_cancelled_or_read_together() {
    let (_, report) = run(r##"<script>
        const source = (log) => {
            let n = 0;
            return new ReadableStream({
                pull(c) { ++n > 3 ? c.close() : c.enqueue(n); },
                cancel(why) { log.push("stopped " + why.join("+")); },
            });
        };
        const all = async (s) => { const got = []; for await (const v of s) got.push(v); return got.join(""); };
        (async () => {
            const log = [];
            const [a, b] = source(log).tee();
            console.log(await Promise.all([all(a), all(b)]));

            // Next.js reads one branch and drops the other.
            const [c, d] = source(log).tee();
            const reader = c.getReader();
            console.log((await reader.read()).value);
            reader.cancel("enough");
            console.log(await all(d), log.length);

            const [e, f] = source(log).tee();
            await Promise.all([e.cancel("e"), f.cancel("f")]);
            console.log(log.join());

            const [g, h] = new ReadableStream({ pull() { throw new Error("broken"); } }).tee();
            for (const s of [g, h]) await all(s).catch((err) => console.log(err.message));

            let later;
            const slow = new ReadableStream({ start(c) { later = c; } });
            const first = slow.getReader();
            const waiting = first.read().catch((err) => console.log(err.name));
            first.releaseLock();
            await waiting;
            later.enqueue("kept");
            console.log((await slow.getReader().read()).value);
        })();
        </script>"##);
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    let lines: Vec<_> = report.console.iter().map(|l| l.text.as_str()).collect();
    assert_eq!(
        lines,
        [
            r#"["123","123"]"#,
            "1",
            "123 0",
            "stopped e+f",
            "broken",
            "broken",
            "TypeError",
            "kept",
        ]
    );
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
        "https://headless-chicken.test/js/app.js".to_owned(),
        r#"import { label } from "./lib.js";
           document.body.dataset.order += ",module:" + label;"#
            .to_owned(),
    );
    files.insert(
        "https://headless-chicken.test/js/lib.js".to_owned(),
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
        "https://headless-chicken.test/late.js".to_owned(),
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
    let base = Url::parse("https://headless-chicken.test/page").unwrap();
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
    let base = Url::parse("https://headless-chicken.test/shop/page").unwrap();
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
    assert_eq!(nav.url.as_str(), "https://headless-chicken.test/cart?x=1");
    assert_eq!(nav.form, None);
    page.act("click", Some("#js"), "").unwrap();
    assert_eq!(
        page.take_navigation().unwrap().url.as_str(),
        "https://headless-chicken.test/login"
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
        "https://headless-chicken.test/search?q=red+shoes&sort=low&stock=on"
    );

    page.act("type", Some("[name=user]"), "ada").unwrap();
    page.act("type", Some("[name=pass]"), "p&ss").unwrap();
    page.act("press", Some("[name=pass]"), "Enter").unwrap();
    let nav = page.take_navigation().unwrap();
    assert_eq!(nav.url.as_str(), "https://headless-chicken.test/login");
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
fn events_have_a_capture_phase() {
    let (_, report) = run(r##"<div id=a><p id=b></p></div><script>
        const log = [];
        const add = (el, name) => {
            el.addEventListener("x", () => log.push(name + " bubble"));
            el.addEventListener("x", () => log.push(name + " capture"), true);
        };
        const [a, b] = [document.getElementById("a"), document.getElementById("b")];
        add(document, "doc"); add(a, "a"); add(b, "b");
        const gone = () => log.push("removed");
        a.addEventListener("x", gone, true);
        a.removeEventListener("x", gone);
        a.removeEventListener("x", gone, { capture: true });
        const stop = new AbortController();
        a.addEventListener("x", gone, { signal: stop.signal });
        stop.abort();
        b.dispatchEvent(new Event("x", { bubbles: true }));
        console.log(log.join(", "));
        log.length = 0;
        b.dispatchEvent(new Event("x"));
        a.addEventListener("x", (e) => e.stopPropagation(), true);
        b.dispatchEvent(new Event("x", { bubbles: true }));
        console.log(log.join(", "));
    </script>"##);
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    assert_eq!(
        report.console[0].text,
        "doc capture, a capture, b capture, b bubble, a bubble, doc bubble"
    );
    assert_eq!(
        report.console[1].text,
        "doc capture, a capture, b capture, b bubble, doc capture, a capture"
    );
}

#[test]
fn frameworks_can_detect_events_and_control_types() {
    let (_, report) = run(
        r##"<input><button onclick="1"></button><select></select><textarea></textarea><script>
        const input = document.querySelector("input");
        const button = document.querySelector("button");
        const before = typeof button.onclick;
        button.onclick = null;
        console.log("oninput" in document, "onfocus" in input, input.oninput, before, button.onclick);
        console.log(...["input", "button", "select", "textarea"].map((s) => document.querySelector(s).type));
    </script>"##,
    );
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    assert_eq!(report.console[0].text, "true true null function null");
    assert_eq!(report.console[1].text, "text submit select-one textarea");
}

/// What React does: it shadows `value` and `checked` on each control and
/// ignores events after which they did not change.
#[test]
fn changes_are_visible_to_instance_trackers() {
    let mut page = live(
        r##"<input id=t><input id=c type=checkbox><p id=out></p><script>
        const seen = [];
        for (const [id, prop, event] of [["t", "value", "input"], ["c", "checked", "click"]]) {
            const el = document.getElementById(id);
            const native = Object.getOwnPropertyDescriptor(el.constructor.prototype, prop);
            let last = el[prop];
            Object.defineProperty(el, prop, {
                configurable: true,
                get() { return native.get.call(this); },
                set(v) { last = v; native.set.call(this, v); },
            });
            document.addEventListener(event, (e) => {
                if (e.target !== el || el[prop] === last) return;
                last = el[prop];
                seen.push(last);
                document.getElementById("out").textContent = seen.join();
            }, true);
        }
        </script>"##,
    );
    page.act("type", Some("#t"), "ab").unwrap();
    page.act("click", Some("#c"), "").unwrap();
    page.act("uncheck", Some("#c"), "").unwrap();
    assert_eq!(text_of(&page, "#out"), "a,ab,true,false");
}

#[test]
fn focus_moves_with_clicks_and_typing() {
    let mut page = live(
        r##"<input id=a><input id=b><p id=text>text</p><p id=out></p><script>
        const log = [];
        for (const type of ["focusin", "focusout"]) {
            document.addEventListener(type, (e) => {
                log.push(`${type} ${e.target.id} ${e.relatedTarget?.id ?? "-"}`);
                document.getElementById("out").textContent = log.join(", ");
            });
        }
        </script>"##,
    );
    page.act("type", Some("#a"), "x").unwrap();
    page.act("click", Some("#b"), "").unwrap();
    page.act("click", Some("#text"), "").unwrap();
    assert_eq!(
        text_of(&page, "#out"),
        "focusin a -, focusout a b, focusin b a, focusout b -"
    );
}

#[test]
fn events_bubble_to_window_listeners() {
    let mut page = live(
        r##"<button id=b>B</button><p id=out></p><script>
        const log = [];
        const add = (name) => () => {
            log.push(name);
            document.getElementById("out").textContent = log.join();
        };
        window.addEventListener("click", add("capture"), true);
        window.addEventListener("click", add("bubble"));
        document.getElementById("b").addEventListener("click", add("target"));
        </script>"##,
    );
    page.act("click", Some("#b"), "").unwrap();
    assert_eq!(text_of(&page, "#out"), "capture,target,bubble");
}

/// Angular redraws on a short timer; without it, a field emptied right
/// after typing is never seen to change.
#[test]
fn short_timers_run_between_key_presses_and_long_ones_do_not() {
    let mut page = live(
        r##"<input id=t><p id=out></p><script>
        const seen = [];
        document.getElementById("t").addEventListener("input", (e) => {
            setTimeout(() => {
                seen.push(e.target.value);
                document.getElementById("out").textContent = seen.join();
            }, 5);
            clearTimeout(window.late);
            window.late = setTimeout(() => {
                seen.push("done");
                document.getElementById("out").textContent = seen.join();
            }, 300);
        });
        </script>"##,
    );
    page.act("type", Some("#t"), "abc").unwrap();
    assert_eq!(text_of(&page, "#out"), "a,ab,abc,done");
}

/// Frameworks apply state changes in promise jobs, so a handler must see
/// what the previous event changed.
#[test]
fn promise_jobs_run_between_the_events_of_an_action() {
    let mut page = live(
        r##"<form><input id=name><button id=go disabled>Go</button></form><p id=out></p>
        <button id=menu>Menu</button><script>
        const $ = (id) => document.getElementById(id);
        $("name").addEventListener("input", () => {
            Promise.resolve().then(() => { $("go").disabled = $("name").value.length < 3; });
        });
        document.querySelector("form").addEventListener("submit", (e) => {
            e.preventDefault();
            $("out").textContent = "sent " + $("name").value;
        });
        $("menu").addEventListener("pointerdown", (e) => {
            Promise.resolve().then(() => { $("menu").dataset.state = "open"; });
        });
        $("menu").addEventListener("click", () => { $("menu").textContent = $("menu").dataset.state ?? "closed"; });
        </script>"##,
    );
    page.act("type", Some("#name"), "ab\n").unwrap();
    assert_eq!(text_of(&page, "#out"), "", "still disabled");
    page.act("type", Some("#name"), "c\n").unwrap();
    assert_eq!(text_of(&page, "#out"), "sent abc");
    page.act("click", Some("#menu"), "").unwrap();
    assert_eq!(text_of(&page, "#menu"), "open");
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
    assert_eq!(
        report.console[0].text,
        "headless-chicken.test /a/b ?x=1&y=2 #h true"
    );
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
        let state = Rc::new(RefCell::new(State::new(
            Document::parse("<body></body>", None),
            Box::new(NoNetwork),
            &JsConfig::default(),
            Rc::new(Budget::new(Duration::from_secs(3))),
        )));
        let rt = Runtime::new().unwrap();
        let ctx = Context::full(&rt).unwrap();
        ctx.with(|ctx| {
            let t = Instant::now();
            bindings::install(&ctx, Rc::clone(&state), Rc::new(|| false)).unwrap();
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
            typeof __headless_chicken_withInternals,
        ].join("|");
    </script>"##,
    );
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    assert_eq!(
        doc.select_first("#out").unwrap().unwrap().text,
        "q=a b&c=on|6|héllo|true|undefined"
    );
}

/// Runs a script that ends with `out(value)` and returns the value as text.
fn output(body: &str, script: &str) -> String {
    let (doc, report) = run(&format!(
        "<body>{body}<p id=out></p><script>const out = (v) => \
         (document.getElementById('out').textContent = String(v));{script}</script></body>"
    ));
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    doc.select_first("#out").unwrap().unwrap().text
}

#[test]
fn unhandled_rejections_are_reported_and_handled_ones_are_not() {
    let (_, report) = run(r##"<script>
        Promise.reject(new TypeError("lost"));
        const late = Promise.reject(new Error("caught late"));
        Promise.resolve().then(() => late.catch(() => {}));
    </script>"##);
    assert_eq!(report.errors.len(), 1, "{:?}", report.errors);
    assert!(report.errors[0].contains("TypeError: lost"));

    let (_, report) = run(r##"<script>
        addEventListener("unhandledrejection", (e) => { console.log(e.reason); e.preventDefault(); });
        Promise.reject("mine");
    </script>"##);
    assert!(report.errors.is_empty());
    assert_eq!(report.console[0].text, "mine");
}

#[test]
fn current_script_is_set_while_its_promise_jobs_run() {
    assert_eq!(
        output(
            "",
            "Promise.resolve().then(() => out(document.currentScript?.tagName));"
        ),
        "SCRIPT"
    );
}

#[test]
fn streams_carry_text_split_inside_characters() {
    let text = output(
        "",
        r##"
        const bytes = new TextEncoder().encode("héllo 🐔");
        const source = new ReadableStream({
            start(c) { for (const b of bytes) c.enqueue(new Uint8Array([b])); c.close(); },
        });
        (async () => {
            let text = "";
            for await (const part of source.pipeThrough(new TextDecoderStream())) text += part;
            const body = await new Response("ok").body.getReader().read();
            out(text + "|" + new TextDecoder().decode(body.value));
        })();"##,
    );
    assert_eq!(text, "héllo 🐔|ok");
}

#[test]
fn observed_elements_count_as_visible_once() {
    let text = output(
        "<i id=a></i>",
        r##"
        const a = document.getElementById("a");
        let seen = 0;
        const io = new IntersectionObserver((entries) => {
            for (const e of entries) if (e.isIntersecting && e.target === a) seen++;
            io.observe(a);
        });
        io.observe(a);
        setTimeout(() => out(seen), 100);"##,
    );
    assert_eq!(text, "1");
}

#[test]
fn animations_leave_their_last_keyframe() {
    let text = output(
        "<i id=a style='opacity: 0'></i><i id=b></i>",
        r##"
        const [a, b] = ["a", "b"].map((id) => document.getElementById(id));
        b.animate([{ opacity: 0 }, { opacity: 0.5 }], 100);
        const run = a.animate({ opacity: [0, 1] }, { duration: 300, delay: 50, fill: "forwards" });
        run.onfinish = () => out([a.style.opacity, b.style.opacity, run.playState].join("|"));"##,
    );
    assert_eq!(text, "1||finished");
}

#[test]
fn attributes_are_live_and_order_can_be_compared() {
    let text = output(
        "<div id=d class=x title=y><b></b></div><i id=i></i>",
        r##"
        const d = document.getElementById("d"), i = document.getElementById("i");
        const order = [d.compareDocumentPosition(i), i.compareDocumentPosition(d), d.compareDocumentPosition(d.firstChild)];
        const list = d.attributes;
        while (list.length) d.removeAttributeNode(list[0]);
        const input = document.createElement("input");
        input.defaultValue = "v";
        input.defaultChecked = true;
        out([order, d.outerHTML, input.value, input.checked].join("|"));"##,
    );
    assert_eq!(text, "4,2,20|<div><b></b></div>|v|true");
}

#[test]
fn svg_elements_know_their_namespace() {
    let text = output(
        "<svg><path></path></svg>",
        r##"
        const made = document.createElementNS("http://www.w3.org/2000/svg", "g");
        out([document.querySelector("path"), made, document.body].map((e) => e.namespaceURI.split("/").pop()).join());"##,
    );
    assert_eq!(text, "svg,svg,xhtml");
}

/// Answers `start`ed requests in reverse order, `delay` apart.
struct SlowLoader {
    waiting: Vec<(u32, PageRequest)>,
    delay: Duration,
}

impl ResourceLoader for SlowLoader {
    fn load(&mut self, _: &Url) -> Result<(u16, String), String> {
        std::thread::sleep(self.delay);
        Ok((200, "window.loaded = true".into()))
    }
    fn start(&mut self, id: u32, request: &PageRequest) -> bool {
        self.waiting.push((id, request.clone()));
        true
    }
    fn next(&mut self, _: Duration) -> Option<(u32, PageEvent)> {
        std::thread::sleep(self.delay);
        let (id, request) = self.waiting.pop()?;
        let headers: Vec<_> = request.headers.iter().map(|(k, _)| k.as_str()).collect();
        let response = PageResponse {
            status: 200,
            body: format!("{}{}", request.url.path(), headers.join(",")).into_bytes(),
            headers: vec![("content-type".into(), "text/x-test".into())],
            url: None,
        };
        Some((id, PageEvent::Answer(Ok(response))))
    }
}

#[test]
fn requests_overlap_and_network_waits_are_not_script_time() {
    let loader = SlowLoader {
        waiting: Vec::new(),
        delay: Duration::from_millis(60),
    };
    let config = JsConfig {
        time_budget: Duration::from_millis(150),
        ..JsConfig::default()
    };
    let (_, report) = run_with(
        r##"<script src=/a.js></script><script src=/b.js></script><script>
        const headers = { rsc: "1", cookie: "no", "User-Agent": "no" };
        for (const url of ["/1", "https://elsewhere.test/2"]) {
            fetch(url, { headers }).then(async (r) => console.log(await r.text(), r.headers.get("Content-Type")));
        }
        setTimeout(() => console.log("timeout"), 5);
    </script>"##,
        Box::new(loader),
        &config,
    );
    let lines: Vec<_> = report.console.iter().map(|l| l.text.as_str()).collect();
    assert_eq!(lines, ["/2rsc text/x-test", "/1rsc text/x-test", "timeout"]);
    assert!(!report.timed_out);
    assert_eq!(report.network_loads, 4);
}

#[test]
fn documents_and_messages_cannot_grow_without_limit() {
    let (doc, report) = run(r#"<p id=out></p><script>
        const chunk = "x".repeat(4e6), kept = [];
        try {
            for (;;) {
                const p = document.createElement("p");
                p.textContent = chunk;
                document.body.append(p);
            }
        } catch (e) { console.log(e.name); }
        try { for (;;) document.body.append(document.body.cloneNode(true)); }
        catch (e) { console.log(e.name); }
        throw new Error("y".repeat(5000));
    </script>"#);
    let lines: Vec<_> = report.console.iter().map(|l| l.text.as_str()).collect();
    assert_eq!(lines, ["RangeError", "RangeError"]);
    assert!(doc.memory_used() <= headless_chicken_dom::MAX_DOM_BYTES);
    assert!(report.errors[0].len() < 2100, "{}", report.errors[0].len());
}

struct TimeoutThenOkLoader {
    queued: Vec<(u32, String)>,
    timed_out_once: bool,
}

impl ResourceLoader for TimeoutThenOkLoader {
    fn load(&mut self, _: &Url) -> Result<(u16, String), String> {
        Err("unused".into())
    }
    fn start(&mut self, id: u32, req: &PageRequest) -> bool {
        self.queued.push((id, req.url.path().to_owned()));
        true
    }
    fn next(&mut self, _: Duration) -> Option<(u32, PageEvent)> {
        if !self.timed_out_once {
            self.timed_out_once = true;
            return None;
        }
        let (id, path) = self.queued.remove(0);
        Some((
            id,
            PageEvent::Answer(Ok(PageResponse {
                status: 200,
                body: path.into_bytes(),
                ..PageResponse::default()
            })),
        ))
    }
    fn cancel_pending(&mut self) {
        self.queued.clear();
    }
}

#[test]
fn timed_out_fetches_are_cancelled_before_next_step() {
    let base = Url::parse("https://headless-chicken.test/").unwrap();
    let html =
        r#"<script>fetch("/stale").then(r => r.text()).then(t => { window.stale = t; });</script>"#;
    let loader = TimeoutThenOkLoader {
        queued: Vec::new(),
        timed_out_once: false,
    };
    let mut page = JsPage::load(
        Document::parse(html, Some(&base)),
        Box::new(loader),
        &JsConfig::default(),
        &Wait::default(),
    )
    .unwrap();
    let value = page.eval(r#"fetch("/fresh").then(r => r.text())"#).unwrap();
    assert_eq!(value, serde_json::json!("/fresh"));
    assert_eq!(
        page.eval("window.stale ?? null").unwrap(),
        serde_json::Value::Null
    );
}

#[test]
fn removing_a_once_listener_during_dispatch_preserves_other_listeners() {
    let (_, report) = run(r##"<div id=d></div><script>
        const d = document.getElementById("d");
        const log = [];
        const l2 = () => log.push("l2");
        const l3 = () => log.push("l3");
        d.addEventListener("x", () => { log.push("l1"); d.removeEventListener("x", l2); });
        d.addEventListener("x", l2, { once: true });
        d.addEventListener("x", l3);
        d.dispatchEvent(new Event("x"));
        log.push("---");
        d.dispatchEvent(new Event("x"));
        console.log(log.join(","));
    </script>"##);
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    assert_eq!(report.console[0].text, "l1,l3,---,l1,l3");
}

#[test]
fn slow_builtins_respect_the_budget() {
    let big = r#"const a = "x".repeat(8e6), b = "x".repeat(8e6);"#;
    let huge = "const n = (1n << 200000n) - 1n;";
    let array = "const t = new Float64Array(4e6).map((_, i) => (i * 7919) % 1000003);";
    let straight = "a === b;".repeat(20_000);
    let scripts = [
        format!("{big} for (;;) a === b;"),
        format!("{big} for (;;) a < b;"),
        format!("{big} for (;;) a.indexOf('y');"),
        format!("{big} for (;;) a.toUpperCase();"),
        format!("{big} {straight}"),
        format!("{big} for (;;) (a + b)[3];"),
        // One call that would take hours.
        format!("{big} const y = 'x'.repeat(4e6) + 'y'; a.indexOf(y);"),
        format!("{big} const y = 'x'.repeat(4e6) + 'y'; a.replaceAll(y, 'z');"),
        format!("{big} const y = 'x'.repeat(4e6) + 'y'; a.split(y);"),
        format!("{big} const y = 'x'.repeat(4e6) + 'y'; a.lastIndexOf(y);"),
        format!("{big} Array.from({{ length: 1e5 }}, (_, i) => i % 2 ? a : b).sort();"),
        format!("{big} Array(1e5).fill(a).indexOf(b + 'y'); for (;;) [a].includes(b);"),
        format!("{huge} for (;;) n * n;"),
        format!("{huge} for (;;) n / 12345678901234567890123n;"),
        format!("{huge} for (;;) String(n);"),
        format!("{huge} const s = '9'.repeat(5e4); for (;;) BigInt(s);"),
        format!("{array} for (;;) t.slice().sort();"),
    ];
    let config = JsConfig {
        time_budget: Duration::from_millis(300),
        ..JsConfig::default()
    };
    for script in scripts {
        let started = std::time::Instant::now();
        let html = format!("<script>{{ {script} }}</script>");
        let (_, report) = run_with(&html, Box::new(NoNetwork), &config);
        let (took, name) = (started.elapsed(), &script[..script.len().min(130)]);
        assert!(report.timed_out, "{name}: {:?}", report.errors);
        assert!(took < Duration::from_secs(5), "{name}: {took:?}");
    }
}

/// Accepts requests and never answers.
struct SilentLoader;

impl ResourceLoader for SilentLoader {
    fn load(&mut self, _: &Url) -> Result<(u16, String), String> {
        Err("unused".into())
    }
    fn start(&mut self, _: u32, _: &PageRequest) -> bool {
        true
    }
    fn next(&mut self, timeout: Duration) -> Option<(u32, PageEvent)> {
        std::thread::sleep(timeout);
        None
    }
}

#[test]
fn pages_hear_about_requests_that_were_given_up() {
    let config = JsConfig {
        network_budget: Duration::from_millis(600),
        request_patience: Duration::from_millis(50),
        ..JsConfig::default()
    };
    let html = r#"<p id=a>loading</p><p id=b>loading</p><script>
        fetch("/a").catch((e) => { a_.textContent = e.name; });
        const a_ = document.getElementById("a"), x = new XMLHttpRequest();
        x.onerror = () => { document.getElementById("b").textContent = "error"; };
        x.open("GET", "/b");
        x.send();
    </script>"#;
    let started = std::time::Instant::now();
    let (doc, report) = run_with(html, Box::new(SilentLoader), &config);
    assert!(started.elapsed() < Duration::from_millis(500));
    assert_eq!(doc.select("#a").unwrap()[0].text, "TypeError");
    assert_eq!(doc.select("#b").unwrap()[0].text, "error");
    assert!(report.errors[0].contains("2 of the page's requests"));

    // Someone waiting for an element gets the whole budget.
    let started = std::time::Instant::now();
    let wait = Wait {
        wait_for: Some("#never".into()),
        ..Wait::default()
    };
    let base = Url::parse("https://headless-chicken.test/").unwrap();
    let doc = Document::parse(html, Some(&base));
    run_page(doc, Box::new(SilentLoader), &config, &wait);
    assert!(started.elapsed() >= Duration::from_millis(590));
}

#[test]
fn data_urls_need_no_network() {
    let (doc, report) = run(
        r#"<script src="data:text/javascript,document.title='one'"></script>
        <script src="data:text/javascript;base64,ZG9jdW1lbnQudGl0bGUrPScgdHdvJw=="></script><script>
        fetch('data:application/json,{"n":3}').then(async (r) => {
            const { n } = await r.json();
            document.title += ` ${n} ${r.headers.get("content-type")}`;
        });
    </script>"#,
    );
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    assert_eq!(doc.title().as_deref(), Some("one two 3 application/json"));
    assert_eq!(report.network_loads, 0);
}

/// Runs a page and returns what it logged, failing on errors.
fn lines_of(html: &str) -> Vec<String> {
    let (_, report) = run(html);
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    report.console.into_iter().map(|line| line.text).collect()
}

#[test]
fn parsing_html_elsewhere_leaves_the_page_alone() {
    let (doc, report) = run(r##"<body><p id=mine>hi</p><script>
        // What jQuery does to see whether it can parse HTML on its own.
        const other = document.implementation.createHTMLDocument("<b>");
        other.body.innerHTML = "<form></form><form></form>";
        console.log(other.body.childNodes.length, other.title, other !== document, other.nodeType);
        const parsed = new DOMParser().parseFromString("<head><title>T</title></head><body><i>x</i></body>", "text/html");
        console.log(parsed.title, parsed.querySelector("i").textContent, parsed.body.contains(document.body));
        const xml = new DOMParser().parseFromString("<svg><g></g></svg>", "image/svg+xml");
        console.log(xml.documentElement.tagName, document.querySelectorAll("form,i,svg").length);
    </script>"##);
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    let lines: Vec<_> = report.console.iter().map(|l| l.text.as_str()).collect();
    assert_eq!(lines, ["2 <b> true 9", "T x false", "SVG 0"]);
    assert!(doc.text().contains("hi"));
}

#[test]
fn trees_are_walked_like_in_browsers() {
    let lines = lines_of(
        r##"<body><div id=r>a<!--c--><p>b<i>d</i></p><s><b>e</b></s></div><script>
        const root = document.getElementById("r");
        const walk = (w, step = "nextNode") => { const out = []; while (w[step]()) out.push(w.currentNode.nodeName + (w.currentNode.data ?? "")); return out.join(" "); };
        console.log(walk(document.createTreeWalker(root)));
        console.log(walk(document.createTreeWalker(root, NodeFilter.SHOW_ELEMENT | NodeFilter.SHOW_COMMENT)));
        const noP = (n) => (n.nodeName === "P" ? NodeFilter.FILTER_REJECT : n.nodeName === "S" ? NodeFilter.FILTER_SKIP : NodeFilter.FILTER_ACCEPT);
        const w = document.createTreeWalker(root, NodeFilter.SHOW_ELEMENT, { acceptNode: noP });
        console.log(walk(w), "|", w.firstChild(), w.parentNode() === root);
        const back = document.createTreeWalker(root, 1);
        back.currentNode = root.querySelector("b");
        console.log(walk(back, "previousNode"));
        const all = document.createTreeWalker(root, 1);
        console.log(all.firstChild().nodeName, all.nextSibling().nodeName, all.nextSibling(), all.previousSibling().nodeName, all.lastChild().nodeName);
        const it = document.createNodeIterator(root, 1);
        console.log(it.nextNode() === root, it.nextNode().nodeName, it.previousNode().nodeName, it.previousNode() === root);
    </script>"##,
    );
    assert_eq!(
        lines,
        [
            "#texta #commentc P #textb I #textd S B #texte",
            "#commentc P I S B",
            "B | null true",
            "S I P DIV",
            "P S null P I",
            "true P P true",
        ]
    );
}

#[test]
fn browser_classes_that_pages_test_for_exist() {
    let lines = lines_of(
        r##"<body><script>
        console.log(document.querySelectorAll("p") instanceof NodeList, [] instanceof NodeList, document.body.className instanceof SVGAnimatedString);
        console.log(new ErrorEvent("error", { message: "m" }).message, new MessageEvent("message", { data: 1 }).data, new PopStateEvent("x") instanceof Event);
        console.log(document.doctype instanceof DocumentType, document.doctype.name, typeof Path2D, "serviceWorker" in navigator);
        console.log(performance.timing.loadEventEnd - performance.timing.navigationStart, navigator.appVersion.split(" ").length > 1);
        const ctx = document.createElement("canvas").getContext("2d");
        ctx.fillStyle = "red"; ctx.fillRect(0, 0, 9, 9); ctx.createLinearGradient(0, 0, 1, 1).addColorStop(0, "red");
        console.log(ctx.measureText("abcd").width, ctx.getImageData(0, 0, 2, 2).data.length, ctx.canvas.localName);
        class Mine extends ErrorEvent {}
        console.log(new Mine("x").lineno);
        const e = document.createEvent("CustomEvent"); e.initCustomEvent("go", true, false, 5);
        console.log(e.type, e.detail);
        Object.defineProperty(DOMException.prototype, "code", { get: () => 1, configurable: true });
        console.log(new DOMException("m", "AbortError").code);
        console.log(window.name.split("#").length, typeof History.prototype.go, history instanceof History, navigator instanceof Navigator);
        const h = document.createElement("h2"); document.body.append(h, document.createElement("ul"));
        console.log(h instanceof HTMLHeadingElement, h instanceof HTMLUListElement, document.body.children.item(1) === h);
        const range = document.createRange(); range.selectNodeContents(document.body);
        console.log(range.getBoundingClientRect().width, range.endOffset, range.createContextualFragment("<i></i>").firstChild.localName);
    </script>"##,
    );
    assert_eq!(
        lines,
        [
            "true false false",
            "m 1 true",
            "true html function false",
            "0 true",
            "20 16 canvas",
            "0",
            "go 5",
            "20",
            "1 function true true",
            "true false true",
            "0 3 i",
        ]
    );
}

#[test]
fn rules_added_by_scripts_reach_the_style_element() {
    let (doc, report) = run(
        r##"<head><style id=s>a{color:red} @media x{b{c:d}}</style></head><body><script>
        const { sheet } = document.getElementById("s");
        console.log(sheet.cssRules.length, sheet.cssRules[0].selectorText, document.styleSheets[0] === sheet);
        sheet.insertRule("i{e:f}", 2);
        sheet.insertRule("u{g:h}");
        sheet.deleteRule(1);
        try { sheet.insertRule("x{}", 9); } catch (e) { console.log(e.name); }
        const own = new CSSStyleSheet(); own.replaceSync("q{r:s} t{u:v}");
        document.adoptedStyleSheets = [own];
        console.log(own.cssRules.length);
    </script>"##,
    );
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    let lines: Vec<_> = report.console.iter().map(|l| l.text.as_str()).collect();
    assert_eq!(lines, ["2 a true", "IndexSizeError", "2"]);
    let style = doc.elements_by_tag("style")[0];
    assert_eq!(
        doc.text_content(style),
        "u{g:h}\n@media x{b{c:d}}\ni{e:f}\n"
    );
}

#[test]
fn import_maps_name_modules() {
    let files = [
        (
            "https://cdn.test/react.js",
            "export default 'react ' + import.meta.url",
        ),
        (
            "https://headless-chicken.test/lib/a/b.js",
            "export default 'b'",
        ),
    ];
    let files = files.map(|(url, source)| (url.to_owned(), source.to_owned()));
    let (_, report) = run_with(
        r#"<script type=importmap>{"imports":{"react":"https://cdn.test/react.js","lib/":"/lib/","bad":null}}</script>
        <script type=module>
            import r from "react"; import b from "lib/a/b.js";
            console.log(r, b);
            import("bad").catch(() => console.log("no"));
        </script>"#,
        Box::new(MapLoader(files.into())),
        &JsConfig::default(),
    );
    let lines: Vec<_> = report.console.iter().map(|l| l.text.as_str()).collect();
    assert_eq!(
        lines,
        ["react https://cdn.test/react.js b", "no"],
        "{:?}",
        report.errors
    );
}

#[test]
fn imports_are_found_ahead_of_time() {
    let base = Url::parse("https://a.test/js/app.js").unwrap();
    let source = r#"import{a}from"./a.js";import"/b.js";import x from '../c.js'
        export * from "./a.js"; import r from "react"; import("./later.js"); let from = "x"; import é from "é"#;
    let found = modules::imported(source, &base, 10);
    let found: Vec<_> = found.iter().map(Url::path).collect();
    assert_eq!(found, ["/js/a.js", "/c.js", "/b.js"]);
    assert_eq!(modules::imported(source, &base, 1).len(), 1);
}

#[test]
fn custom_elements_live_with_the_page() {
    let lines = lines_of(
        r##"<body><my-tag id=a size=1><b>x</b></my-tag><script>
        const log = [];
        class MyTag extends HTMLElement {
            static observedAttributes = ["size"];
            constructor() { super(); this.made = true; log.push("new"); }
            connectedCallback() { log.push("in" + this.isConnected); }
            disconnectedCallback() { log.push("out"); }
            attributeChangedCallback(name, old, now) { log.push(`${name}:${old}>${now}`); }
        }
        const before = document.getElementById("a");
        const flush = () => console.log(log.splice(0).join(" "));
        customElements.whenDefined("my-tag").then((C) => console.log("defined", C === MyTag));
        customElements.define("my-tag", MyTag);
        flush();
        console.log(before instanceof MyTag, before.made, before.querySelector("b").textContent);
        before.setAttribute("size", "2"); before.setAttribute("other", "2"); before.removeAttribute("size");
        flush();
        const second = new MyTag(); second.id = "n"; const third = document.createElement("my-tag");
        const holder = document.createElement("div"); holder.append(second, third);
        flush();
        document.body.append(holder);
        flush();
        holder.innerHTML = "<p><my-tag size=3></my-tag></p>";
        flush();
        holder.remove();
        flush();
        console.log(second.localName, second.outerHTML);
        for (const bad of [() => customElements.define("plain", class {}), () => customElements.define("my-tag", class {}), () => new HTMLElement()])
            try { bad(); } catch (e) { console.log(e.name); }
        class Broken extends HTMLElement { connectedCallback() { throw new Error("oops"); } }
        customElements.define("broken-tag", Broken);
        document.body.append(document.createElement("broken-tag"));
        console.log("still here");
    </script>"##,
    );
    assert_eq!(
        lines[..14],
        [
            "new size:null>1 intrue",
            "true true x",
            "size:1>2 size:2>null",
            "new new",
            "intrue intrue",
            "out out new size:null>3 intrue",
            "out",
            "my-tag <my-tag id=\"n\"></my-tag>",
            "SyntaxError",
            "NotSupportedError",
            "TypeError",
            &lines[11],
            "still here",
            "defined true",
        ]
    );
    assert!(lines[11].contains("oops"), "{}", lines[11]);
}

#[test]
fn selectors_see_state_and_fonts_are_ready() {
    let lines = lines_of(
        r#"<input type=checkbox id=a><input type=checkbox id=b checked><script>
        const ids = (css) => [...document.querySelectorAll(css)].map((el) => el.id).join();
        console.log(ids(":checked"));
        a.checked = true; b.checked = false;
        console.log(ids("input:checked"), a.matches(":checked"), ids(":target") === "");
        document.fonts.ready.then((f) => console.log(f === document.fonts, f.check("1em x")));
    </script>"#
            .replace("a.checked", "document.getElementById('a').checked")
            .replace("b.checked", "document.getElementById('b').checked")
            .replace("a.matches", "document.getElementById('a').matches")
            .as_str(),
    );
    assert_eq!(lines, ["b", "a true true", "true true"]);
}

#[test]
fn mutation_observers_hear_about_changes() {
    let text = output(
        "<ul id=list><li>1</li></ul>",
        r##"
        const list = document.getElementById("list"), told = [];
        const observer = new MutationObserver((records) => {
            for (const r of records) told.push([r.type, r.target.nodeName, r.attributeName, r.oldValue, r.addedNodes.length, r.removedNodes.length].join());
            out(told.join("|"));
        });
        observer.observe(list, { childList: true, subtree: true, attributeFilter: ["class"], attributeOldValue: true, characterDataOldValue: true });
        const li = document.createElement("li");
        li.append("2");
        list.append(li);
        li.className = "a";
        li.className = "b";
        li.id = "ignored";
        li.firstChild.data = "3";
        li.remove();
        li.className = "too late";
        const elsewhere = document.createElement("p");
        elsewhere.innerHTML = "<b>x</b>";"##,
    );
    assert_eq!(
        text,
        "childList,UL,,,1,0|attributes,LI,class,,0,0|attributes,LI,class,a,0,0|\
         characterData,#text,,2,0,0|childList,UL,,,0,1"
    );
}

fn logs(report: &JsReport) -> Vec<&str> {
    report.console.iter().map(|m| m.text.as_str()).collect()
}

#[test]
fn shadow_trees_are_apart_from_the_page() {
    let (doc, report) = run(r##"<body><x-card id=card><i slot=t>T</i>body</x-card>
        <div id=declared><template shadowrootmode=open><u>d</u></template></div><script>
      const log = (...a) => console.log(a.join());
      const seen = [];
      customElements.define("x-in", class extends HTMLElement {
        connectedCallback() { seen.push("in"); }
        disconnectedCallback() { seen.push("out"); }
      });
      const card = document.querySelector("#card");
      const root = card.attachShadow({ mode: "open" });
      root.innerHTML = "<h2><slot name=t></slot></h2><p><slot>none</slot></p><button id=b><x-in></x-in></button>";
      log(root === card.shadowRoot, root instanceof ShadowRoot, root.host === card, card.children.length);
      log(document.querySelector("h2"), root.querySelector("h2").localName, root.getElementById("b").isConnected);
      const [title, rest] = root.querySelectorAll("slot");
      log(title.assignedNodes()[0].localName, rest.assignedNodes()[0].data, card.querySelector("i").assignedSlot === title);
      const b = root.getElementById("b");
      log(b.getRootNode() === root, b.getRootNode({ composed: true }) === document);
      card.addEventListener("click", (e) => log("card", e.target.id, e.eventPhase, e.composedPath().length > 5));
      document.addEventListener("click", (e) => log("page", e.target.id));
      root.addEventListener("click", (e) => log("root", e.target.id));
      b.click();
      b.addEventListener("own", () => log("own"));
      card.addEventListener("own", () => log("never"));
      b.dispatchEvent(new Event("own", { bubbles: true }));
      try { card.attachShadow({ mode: "open" }); } catch (e) { log(e.name); }
      const d = document.querySelector("#declared");
      log(d.children.length, d.shadowRoot.firstChild.textContent);
      const closed = document.createElement("div");
      closed.attachShadow({ mode: "closed" });
      log(closed.shadowRoot);
      const sheet = new CSSStyleSheet();
      sheet.replaceSync("p{color:red}");
      root.adoptedStyleSheets = [sheet];
      title.addEventListener("slotchange", () => log("changed", title.assignedNodes().length));
      card.querySelector("i").remove();
      card.remove();
      document.body.append(card);
      log(seen);
    </script>"##);
    assert_eq!(
        logs(&report),
        [
            "true,true,true,1",
            ",h2,true",
            "i,body,true",
            "true,true",
            "root,b",
            "card,card,2,true",
            "page,card",
            "own",
            "NotSupportedError",
            "0,d",
            "",
            "in,out,in",
            "changed,0",
        ],
        "{:?}",
        report.errors
    );
    let flat = doc.flattened().to_html();
    assert!(
        flat.contains("<p><slot>body</slot></p>") && flat.contains("{p{color:red}}"),
        "{flat}"
    );
}

#[test]
fn dialogs_popovers_and_details_open_and_close() {
    let (_, report) = run(
        r##"<body><dialog id=d><form method=dialog><button value=yes>ok</button></form></dialog>
        <div popover id=p>pop</div><button id=pb popovertarget=p></button>
        <details id=t><summary id=s>S</summary>x</details><script>
      const log = (...a) => console.log(a.join());
      const at = (id) => document.getElementById(id);
      const d = at("d");
      d.addEventListener("close", () => log("close", d.returnValue, d.open));
      d.showModal();
      log(d.open, document.activeElement.value);
      try { d.show(); } catch (e) { log(e.name); }
      d.querySelector("button").click();
      at("p").addEventListener("toggle", (e) => log("pop", e.newState));
      at("pb").click();
      at("t").addEventListener("toggle", (e) => log("details", e.newState, at("t").open));
      at("s").click();
      const x = document.createElement("template");
      x.innerHTML = "<td>1</td>";
      log(x.content === x.content, x.content.firstChild.nodeName, x.childNodes.length, x.innerHTML);
      const copy = document.importNode(x.content, true);
      document.body.append(copy);
      log(document.body.lastChild.nodeName);
    </script>"##,
    );
    assert_eq!(
        logs(&report),
        [
            "true,yes",
            "InvalidStateError",
            "true,TD,0,<td>1</td>",
            "TD",
            "close,yes,false",
            "pop,open",
            "details,open,true",
            "pop,closed"
        ],
        "{:?}",
        report.errors
    );
}

#[test]
fn frames_have_documents() {
    let (_, report) = run(r##"<body><script>
      const f = document.createElement("iframe");
      console.log(f.contentDocument);
      f.srcdoc = "<title>T</title><p>in</p>";
      f.onload = () => {
        const doc = f.contentDocument;
        console.log(doc.title, doc.body.textContent, f.contentWindow.document === doc, doc.defaultView === f.contentWindow);
        console.log(f.contentWindow.parent === window, f.contentWindow.Array === Array, f.contentWindow.nothing);
      };
      document.body.append(f);
      const blank = document.createElement("iframe");
      document.body.append(blank);
      blank.contentDocument.write("<b>written</b>");
      console.log(blank.contentDocument.querySelector("b").textContent);
      const none = document.createElement("div");
      none.innerHTML = "a";
      none.append("b", "");
      none.normalize();
      console.log(none.childNodes.length, none.textContent);
    </script>"##);
    assert_eq!(
        logs(&report),
        [
            "null",
            "written",
            "1 ab",
            "T in true true",
            "true true undefined"
        ],
        "{:?}",
        report.errors
    );
}

#[test]
fn values_and_files_are_copied_and_read() {
    let lines = logged(
        r#"
        const log = (...a) => console.log(a.join());
        const from = { a: new Date(0), m: new Map([[1, { x: [1, 2] }]]), b: new Uint8Array([1, 2]), e: new TypeError("no"), u: undefined };
        from.self = from;
        const to = structuredClone(from);
        log(to !== from, to.self === to, to.a.getTime(), to.m.get(1).x, to.b, to.e instanceof TypeError, "u" in to);
        try { structuredClone({ f() {} }); } catch (e) { log(e.name); }
        let deep = {};
        for (let i = 0; i < 20000; i++) deep = { deep };
        log(typeof structuredClone(deep));
        performance.mark("a");
        const m = performance.measure("m", "a");
        log(m.entryType, m.duration >= 0, performance.getEntriesByType("mark").length);
        const blob = new Blob(["hé"], { type: "text/plain" });
        const url = URL.createObjectURL(blob);
        log(url.startsWith("blob:"));
        const read = (how) => new Promise((done) => {
          const r = new FileReader();
          r.onload = () => done(r.result);
          r[how](blob);
        });
        const channel = new BroadcastChannel("c");
        channel.onmessage = (e) => log("heard", e.data.n);
        new BroadcastChannel("c").postMessage({ n: 1 });
        addEventListener("message", (e) => log("self", e.data, e.source === window));
        postMessage("hi", "*");
        (async () => {
          log(await (await fetch(url)).text());
          log(await read("readAsText"), await read("readAsDataURL"), (await read("readAsArrayBuffer")).byteLength);
        })();
        "#,
    );
    assert_eq!(
        lines,
        [
            "true,true,0,1,2,1,2,true,true",
            "DataCloneError",
            "object",
            "measure,true,1",
            "true",
            "heard,1",
            "self,hi,true",
            "hé",
            "hé,data:text/plain;base64,aMOp,3",
        ]
    );
}

#[test]
fn keys_encrypt_sign_and_derive() {
    let lines = logged(
        r#"
        const log = (...a) => console.log(a.join());
        const hex = (b) => [...new Uint8Array(b)].map((x) => x.toString(16).padStart(2, "0")).join("");
        const text = new TextEncoder().encode("abc");
        const s = crypto.subtle;
        const both = { name: "ECDSA", namedCurve: "P-256" };
        (async () => {
          log(hex(await s.digest("SHA-256", text)).slice(0, 16), hex(await s.digest("SHA-1", text)).slice(0, 8));
          const mac = await s.importKey("raw", new TextEncoder().encode("Jefe"), { name: "HMAC", hash: "SHA-256" }, false, ["sign", "verify"]);
          const tag = await s.sign("HMAC", mac, new TextEncoder().encode("what do ya want for nothing?"));
          log(hex(tag).slice(0, 16), await s.verify("HMAC", mac, tag, text));
          for (const name of ["AES-GCM", "AES-CBC", "AES-CTR"]) {
            const key = await s.generateKey({ name, length: 256 }, true, ["encrypt", "decrypt"]);
            const iv = crypto.getRandomValues(new Uint8Array(name === "AES-GCM" ? 12 : 16));
            const how = { name, iv, counter: iv, length: 64 };
            const sealed = await s.encrypt(how, key, text);
            log(name, sealed.byteLength, new TextDecoder().decode(await s.decrypt(how, key, sealed)));
          }
          const pass = await s.importKey("raw", new TextEncoder().encode("password"), "PBKDF2", false, ["deriveBits", "deriveKey"]);
          const salt = new TextEncoder().encode("salt");
          log(hex(await s.deriveBits({ name: "PBKDF2", hash: "SHA-256", salt, iterations: 2 }, pass, 256)).slice(0, 16));
          for (const how of [both, { name: "Ed25519" }, { name: "RSASSA-PKCS1-v1_5", hash: "SHA-256", modulusLength: 2048 }]) {
            const { publicKey, privateKey } = await s.generateKey(how, true, ["sign", "verify"]);
            const sign = { ...how, hash: "SHA-256" };
            const again = await s.importKey("jwk", await s.exportKey("jwk", privateKey), how, true, ["sign"]);
            const signature = await s.sign(sign, again, text);
            const open = await s.importKey("spki", await s.exportKey("spki", publicKey), how, true, ["verify"]);
            log(how.name, signature.byteLength, await s.verify(sign, open, signature, text), await s.verify(sign, open, signature, salt));
          }
          for (const how of [{ name: "ECDH", namedCurve: "P-384" }, { name: "X25519" }]) {
            const [a, b] = [await s.generateKey(how, true, ["deriveBits"]), await s.generateKey(how, true, ["deriveBits"])];
            const one = await s.deriveBits({ ...how, public: b.publicKey }, a.privateKey, 256);
            const two = await s.deriveBits({ ...how, public: a.publicKey }, b.privateKey, 256);
            log(how.name, hex(one) === hex(two), one.byteLength);
          }
          const rsa = await s.generateKey({ name: "RSA-OAEP", hash: "SHA-256", modulusLength: 2048, publicExponent: new Uint8Array([1, 0, 1]) }, true, ["encrypt", "decrypt"]);
          const sealed = await s.encrypt("RSA-OAEP", rsa.publicKey, text);
          log(new TextDecoder().decode(await s.decrypt("RSA-OAEP", rsa.privateKey, sealed)));
          await s.decrypt("RSA-OAEP", rsa.privateKey, text).catch((e) => log(e.name));
        })().catch((e) => log(e.name, e.message, e.stack));
        "#,
    );
    assert_eq!(
        lines,
        [
            "ba7816bf8f01cfea,a9993e36",
            "5bdcc146bf60754e,false",
            "AES-GCM,19,abc",
            "AES-CBC,16,abc",
            "AES-CTR,3,abc",
            "ae4d0c95af6b46d3",
            "ECDSA,64,true,false",
            "Ed25519,64,true,false",
            "RSASSA-PKCS1-v1_5,256,true,false",
            "ECDH,true,32",
            "X25519,true,32",
            "abc",
            "OperationError",
        ]
    );
}

#[test]
fn databases_keep_records_in_order() {
    let lines = logged(
        r#"
        const log = (...a) => console.log(a.join());
        const wait = (r) => new Promise((ok, no) => { r.onsuccess = () => ok(r.result); r.onerror = (e) => { e.preventDefault(); no(r.error); }; });
        const ended = (t) => new Promise((ok) => { t.oncomplete = () => ok("complete"); t.onabort = () => ok("abort"); });
        (async () => {
          const open = indexedDB.open("db", 2);
          open.onupgradeneeded = (e) => {
            log("upgrade", e.oldVersion, e.newVersion);
            const s = open.result.createObjectStore("people", { keyPath: "id", autoIncrement: true });
            s.createIndex("name", "name", { unique: true });
            s.createIndex("tags", "tags", { multiEntry: true });
          };
          const db = await wait(open);
          log(db.version, db.objectStoreNames.contains("people"));
          let t = db.transaction("people", "readwrite");
          let s = t.objectStore("people");
          log(await wait(s.add({ name: "b", tags: ["x", "y"] })), await wait(s.add({ name: "a", tags: ["x"] })), await wait(s.put({ id: 10, name: "c" })));
          log(await wait(s.add({ name: "d" })));
          await wait(s.add({ name: "a" })).catch((e) => log(e.name));
          log(await ended(t));
          s = db.transaction("people").objectStore("people");
          log((await wait(s.index("name").getAll())).map((p) => p.id), await wait(s.index("tags").count("x")), await wait(s.getAllKeys(IDBKeyRange.bound(2, 10))));
          const seen = [];
          await new Promise((ok) => {
            s.openCursor(null, "prev").onsuccess = ({ target: { result: c } }) => (c ? (seen.push(c.value.name), c.continue()) : ok());
          });
          log(seen);
          t = db.transaction("people", "readwrite");
          t.objectStore("people").clear();
          t.objectStore("people").delete(1).onsuccess = () => t.abort();
          log(await ended(t), await wait(db.transaction("people").objectStore("people").count()));
          try { db.transaction("people").objectStore("people").put({}); } catch (e) { log(e.name); }
          log((await indexedDB.databases())[0].name, indexedDB.cmp([1], [1, 2]), indexedDB.cmp("a", 1));
          db.close();
          await wait(indexedDB.deleteDatabase("db"));
          log((await indexedDB.databases()).length);
        })().catch((e) => log(e.name, e.message, e.stack));
        "#,
    );
    assert_eq!(
        lines,
        [
            "upgrade,0,2",
            "2,true",
            "1,2,10",
            "11",
            "ConstraintError",
            "complete",
            "2,1,10,11,2,2,10",
            "d,c,a,b",
            "abort,4",
            "ReadOnlyError",
            "db,-1,1",
            "0",
        ]
    );
}

#[test]
fn elements_are_variables_under_their_ids() {
    let (doc, report) = run(
        r#"<p id=out></p><p id=taken>x</p><p id=kebab-case></p><script>
        var taken = 5;
        out.textContent = [typeof missing, taken, window.out === out].join();
    </script><script>let out2 = out.textContent; out.textContent = out2 + "!"</script>"#,
    );
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    assert_eq!(doc.select("#out").unwrap()[0].text, "undefined,5,true!");
}

#[test]
fn canvases_work_without_a_painter() {
    let (doc, report) = run(
        r#"<canvas id=c width=20 height=10></canvas><p id=out></p><script>
        const ctx = c.getContext("2d");
        ctx.fillRect(0, 0, 5, 5);
        ctx.fillText("x", 1, 1);
        out.textContent = [ctx === c.getContext("2d"), c.getContext("webgl"), ctx.getImageData(0, 0, 2, 2).data.length, c.width, ctx instanceof CanvasRenderingContext2D, c.toDataURL()].join();
    </script>"#,
    );
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    assert_eq!(
        doc.select("#out").unwrap()[0].text,
        "true,,16,20,true,data:,"
    );
}

#[test]
fn workers_have_a_global_object_of_their_own() {
    let mut files = HashMap::new();
    for (name, source) in [
        (
            "work/main.js",
            r#"
            importScripts("helper.js");
            var count = 1;
            self.onmessage = async ({ data, ports }) => {
                const { list, when, bytes } = data;
                const plain = Object.getPrototypeOf(data) === Object.prototype && list instanceof Array && when instanceof Date && bytes instanceof Uint8Array;
                const reply = await (await fetch("data.txt")).text();
                setTimeout(() => postMessage([typeof document, typeof window, self instanceof WorkerGlobalScope, plain, helped(20), self.count, reply, location.pathname, name].join()), 5);
                ports[0]?.postMessage("through the port");
            };
            "#,
        ),
        (
            "work/helper.js",
            "const factor = 2; function helped(n) { return n * factor }",
        ),
        ("work/data.txt", "answer"),
        (
            "work/module.js",
            "import { two } from './two.js'; postMessage({ two, url: import.meta.url })",
        ),
        ("work/two.js", "export const two = 2"),
    ] {
        files.insert(
            format!("https://headless-chicken.test/{name}"),
            source.to_owned(),
        );
    }
    let (_, report) = run_with(
        r##"<script>
        const worker = new Worker("/work/main.js", { name: "helper" });
        const { port1, port2 } = new MessageChannel();
        port1.onmessage = (e) => console.log(e.data);
        worker.onmessage = (e) => { console.log(e.data, typeof count, e.data.length > 5); worker.terminate(); };
        worker.postMessage({ list: [1], when: new Date(0), bytes: new Uint8Array(3) }, [port2]);
        const module = new Worker("/work/module.js", { type: "module" });
        module.addEventListener("message", (e) => console.log(JSON.stringify(e.data)));
        const code = "onmessage = (e) => { if (e.data > 1) throw new TypeError('too much'); postMessage(e.data + 1); }";
        const inline = new Worker(URL.createObjectURL(new Blob([code])));
        inline.onmessage = (e) => { console.log("inline", e.data); inline.postMessage(e.data); };
        inline.onerror = (e) => { console.log(e.message); e.preventDefault(); };
        inline.postMessage(1);
        const missing = new Worker("/work/nothing.js");
        missing.onerror = (e) => { console.log("missing"); e.preventDefault(); };
        try { new Worker("https://elsewhere.test/x.js") } catch (e) { console.log(e.name) }
        const shared = new SharedWorker("data:text/javascript,onconnect=(e)=>e.ports[0].postMessage('shared')");
        shared.port.onmessage = (e) => console.log(e.data);
        </script>"##,
        Box::new(MapLoader(files)),
        &JsConfig::default(),
    );
    assert!(report.errors.is_empty(), "{report:?}");
    let mut lines: Vec<_> = report
        .console
        .iter()
        .filter(|line| !line.text.contains("fetch failed"))
        .map(|line| line.text.as_str())
        .collect();
    lines.sort_unstable();
    assert_eq!(
        lines,
        [
            "SecurityError",
            "Uncaught TypeError: too much",
            "inline 2",
            "missing",
            "shared",
            "through the port",
            "undefined,undefined,true,true,40,1,answer,/work/main.js,helper undefined true",
            r#"{"two":2,"url":"https://headless-chicken.test/work/module.js"}"#,
        ]
    );
}

/// The expected sum is what V8 gives for the same script.
#[test]
fn webassembly_calculates_like_other_engines() {
    let source = concat!(
        "<script>",
        include_str!("../tests/data/wasm.js"),
        "</script><script>
        const lines = [];
        wasmOps((line) => lines.push(line));
        let sum = 0; for (const line of lines) for (let i = 0; i <= line.length; i++) sum = (Math.imul(sum, 31) + (line.charCodeAt(i) || 10)) | 0;
        console.log(lines.length, sum);
        </script>"
    );
    let (_, report) = run(source);
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    assert_eq!(report.console[0].text, "847 804761319");
}

#[test]
fn webassembly_has_the_javascript_interface() {
    // (import "env" "log" (func (param i32))) (memory (export "m") 1 2)
    // (data (i32.const 8) "hi") (table (export "t") 2 funcref) (elem (i32.const 0) 1)
    // (global (export "g") (mut i64) (i64.const 7)) (custom "note" "x")
    // (func (export "f") (param i32) local.get 0 call 0)
    // (func (export "go") (param i32) (i32.const 5) local.get 0 call_indirect)
    let (_, report) = run(r#"<script>
        const text = (s) => [s.length, ...[...s].map((c) => c.charCodeAt())];
        const section = (id, ...bytes) => [id, bytes.length, ...bytes];
        const bytes = new Uint8Array([0, 97, 115, 109, 1, 0, 0, 0,
            ...section(1, 1, 0x60, 1, 0x7f, 0),
            ...section(2, 1, ...text("env"), ...text("log"), 0, 0),
            ...section(3, 2, 0, 0),
            ...section(4, 1, 0x70, 0, 2),
            ...section(5, 1, 1, 1, 2),
            ...section(6, 1, 0x7e, 1, 0x42, 7, 0x0b),
            ...section(7, 5, ...text("m"), 2, 0, ...text("t"), 1, 0, ...text("g"), 3, 0, ...text("f"), 0, 1, ...text("go"), 0, 2),
            ...section(9, 1, 0, 0x41, 0, 0x0b, 1, 1),
            ...section(10, 2, 6, 0, 0x20, 0, 0x10, 0, 0x0b, 9, 0, 0x41, 5, 0x20, 0, 0x11, 0, 0, 0x0b),
            ...section(11, 1, 0, 0x41, 8, 0x0b, ...text("hi")),
            ...section(0, ...text("note"), 120)]);
        (async () => {
            const seen = [];
            const env = { log: (n) => seen.push(n) };
            const { module, instance } = await WebAssembly.instantiate(bytes, { env });
            const { m, t, g, f, go } = instance.exports;
            f(3.7); go(0); t.get(0)(9); t.set(1, f); go(1);
            console.log(seen.join(), t.get(0) === f, t.length, g.value);
            g.value = 2n ** 63n;
            const before = m.buffer;
            console.log(g.value, String.fromCharCode(...new Uint8Array(m.buffer, 8, 2)), m.grow(1), before.byteLength, m.buffer.byteLength);
            const failed = (run) => { try { run(); return "nothing" } catch (e) { return e.name } };
            console.log(failed(() => m.grow(1)), failed(() => go(7)), failed(() => new WebAssembly.Instance(module, { env: {} })), failed(() => new WebAssembly.Module(new Uint8Array(9))), failed(() => t.set(0, () => 1)));
            console.log(JSON.stringify(WebAssembly.Module.imports(module)), WebAssembly.Module.exports(module).length, new Uint8Array(WebAssembly.Module.customSections(module, "note")[0])[0]);
            const answer = (type) => new Response(bytes, { headers: { "content-type": type } });
            const streamed = await WebAssembly.instantiateStreaming(answer("application/wasm"), { env });
            console.log(typeof streamed.instance.exports.f, await WebAssembly.compileStreaming(answer("text/html")).catch((e) => e.name));
        })();
        </script>"#);
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    let lines: Vec<_> = report.console.iter().map(|l| l.text.as_str()).collect();
    assert_eq!(
        lines,
        [
            "3,5,9,5 true 2 7",
            "-9223372036854775808 hi 1 0 131072",
            "RangeError RuntimeError LinkError CompileError TypeError",
            r#"[{"module":"env","name":"log","kind":"function"}] 5 120"#,
            "function TypeError",
        ]
    );
}

/// The parser decides with a quick look what a bracket starts; these are the
/// cases where a look is not enough.
#[test]
fn brackets_are_understood() {
    let (_, report) = run(r##"<script>
        const out = [];
        const ok = (...v) => out.push(v.join());
        let a, b, c, o = {};
        ok(((a, b) => a + b)(1, 2), ((a = (1, 2), { b, c: [d = "})"] } = { b: 3, c: [] }) => a + b + d)());
        ok(((/* ) */ a) => a)(4), ((a, // )
            b) => b)(1, 5), ((a) /* ) */ => a)(6), ((a, b)));
        ok((a), (a, b, 9), (a = 1, a == 1), (a) / 2);
        [a, b] = [1, 2]; ok(a, b);
        ({ a, b: [b], ...c } = { a: "x}=", b: ["`"], d: 4 }); ok(a, b, c.d);
        ({ a: o["]"], b: o[`}`] } /* } */ = { a: 1, b: 2 }); ok(o["]"], o["}"]);
        ({ a = /[}\]]=/.source } = {}); ok(a);
        [o.x = 4 / 2, ...o.y] = [, 3, 4]; ok(o.x, o.y);
        ok({ a: "}" }.a, [1, 2, [3, { z: "\"]" }]][2][1].z, [1] == 1, { } === {}, [[1, 2], [3]] .length);
        for (const { x, y: [z] = [5] } of [{ x: 1 }]) ok(x, z);
        for ([a, b] of [[1, 2]]) ok(a, b);
        function defaults(a, b = () => a, { c } = { c: 3 }) { var a = 5; return [a, b(), c] }
        ok(defaults(1));
        const f = async (x, y) => { await 0; return x + y }, g = async(1, 2);
        function async(x, y) { return x * y }
        ok(g, (function (a, b) { return a - b })(3, 1), ((π, $_) => π + $_)(1, 2), ((\u0061) => a)(8));
        var h = (x) => ({ x }), i = (x) => { x }; ok(h(1).x, i(1));
        f(1, 2).then((v) => { ok(v); console.log(out.join(";")); });
        </script>"##);
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    assert_eq!(
        report.console[0].text,
        r#"3,5});4,5,6,;,9,true,0.5;1,2;x}=,`,4;1,2;[}\]]=;2,3,4;},"],true,false,2;1,5;1,2;5,1,3;2,2,3,8;1,;3"#
    );
}

/// Names are looked up in a table once a function has many variables. That
/// must find the same ones.
#[test]
fn scopes_are_the_same_with_many_names() {
    let script = include_str!("../tests/data/scopes.js");
    let (_, report) = run(&format!("<script>{script}</script>"));
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    let line = format!("{:?}", report.console);
    assert!(line.contains("[true,10,12,"), "{line}");
    let expected = r#""inner",1,"arg","arg!1","block","deep","block""#;
    assert!(line.replace('\\', "").contains(expected), "{line}");
}

/// Runs a page three times: compiled by the page, compiled for the cache, and
/// from the cache. All have to give the same.
fn same_from_cache(script: &str) -> (String, JsReport) {
    let cache = ScriptCache::new(1 << 20);
    let config = JsConfig {
        scripts: Some(cache.clone()),
        ..JsConfig::default()
    };
    let html = format!(
        "<p id=x></p><script>{script}\n//{}</script>",
        "x".repeat(5000)
    );
    let mut runs = (0..3).map(|_| {
        let (doc, report) = run_with(&html, Box::new(NoNetwork), &config);
        let text = doc.select_first("#x").unwrap().unwrap().text;
        let seen = format!("{:?} {:?}", report.console, report.errors);
        ((text, seen), report)
    });
    let (first, report) = runs.next().unwrap();
    for (again, _) in runs {
        assert_eq!(first, again);
    }
    assert_eq!(cache.len(), 1);
    (first.0, report)
}

#[test]
fn cached_scripts_do_what_their_source_does() {
    let (text, report) = same_from_cache(
        r##"
        "not strict"; undeclared = 1; var a = 1; let b = 2; const c = 3n;
        function hoisted(x = 5, ...rest) { return x + rest.length; }
        class P { #v = 7; static s = "st"; get v() { return this.#v; } #m() { return 8; } m() { return this.#m(); } static { this.t = "bl"; } }
        class Q extends P { constructor() { super(); } m() { return super.m() + 1; } }
        const tag = (s, ...v) => s.raw.join("|") + v.join("");
        function* gen() { yield* [1, 2]; }
        const sym = { [Symbol.iterator]: gen, "é😀": "ü\u{1F414}", "\0": "\0" };
        const out = [
            typeof window.a, typeof window.b, window.hoisted === hoisted, hoisted(undefined, 1, 2),
            new Q().v, new Q().m(), P.s, P.t, String(c * 10n ** 20n), tag`x\n${1}y`,
            "a1b22".replace(/(?<n>\d+)/gu, "[$<n>]"), [...sym].join(), sym["é😀"], sym["\0"].length,
            hoisted.toString(), new Q().m.toString(), 0.1 + 0.2, -0 === 0, 1e300, (() => { try { null.x } catch (e) { return e.message } })(),
            eval("a + 1"), new Function("return this === window")(), (function () { return this === window })(),
            document.currentScript.tagName, label(),
        ];
        function label() { l: for (;;) { for (;;) break l; } switch (3) { case 3: return "sw"; } }
        document.getElementById("x").textContent = out.join(" ; ");
        (async () => { for await (const n of sym) console.log("async", n, new Error("here").stack); })();
        Promise.reject(new TypeError("nobody listens"));
        setTimeout(function later() { missing(); });
        "##,
    );
    assert!(
        text.contains("undefined ; true ; 7 ; 7 ; 9 ; st ; bl"),
        "{text}"
    );
    assert_eq!(report.console.len(), 2);
    assert_eq!(report.errors.len(), 2, "{:?}", report.errors);
}

#[test]
fn cached_scripts_fail_like_their_source() {
    let (_, report) = same_from_cache("function f() { throw new RangeError('no') }\n\n  f();");
    assert!(report.errors[0].contains("no"), "{:?}", report.errors);
    let (_, report) = same_from_cache("throw 'odd'");
    assert_eq!(report.errors.len(), 1);
    let (_, report) = same_from_cache("let document2 = 1; var location2; let location = 1;");
    assert!(report.errors.len() <= 1, "{:?}", report.errors);
}

#[test]
fn scripts_that_do_not_compile_are_not_cached() {
    let scripts = ScriptCache::new(1 << 20);
    let config = JsConfig {
        scripts: Some(scripts.clone()),
        ..JsConfig::default()
    };
    let html = format!("<script>let = = 1; //{}</script>", "x".repeat(5000));
    for _ in 0..4 {
        let (_, report) = run_with(&html, Box::new(NoNetwork), &config);
        assert_eq!(report.errors.len(), 1, "{:?}", report.errors);
    }
    assert!(scripts.is_empty());
}

#[test]
fn a_page_never_gets_the_script_of_another() {
    let scripts = ScriptCache::new(1 << 20);
    let config = JsConfig {
        scripts: Some(scripts.clone()),
        ..JsConfig::default()
    };
    // The same address and length, and the same start and end.
    let page = |site: char| {
        let pad = "x".repeat(5000);
        let source = format!("/*{pad}*/ document.title += '{site}'; /*{pad}*/");
        let html = "<title></title><script src='https://cdn.test/lib.js'></script>";
        let files = HashMap::from([("https://cdn.test/lib.js".to_owned(), source)]);
        let (doc, report) = run_with(html, Box::new(MapLoader(files)), &config);
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        doc.title().unwrap()
    };
    for _ in 0..4 {
        assert_eq!(page('a'), "a");
        assert_eq!(page('b'), "b");
    }
    assert_eq!(scripts.len(), 2);
}

#[test]
fn a_page_cannot_change_a_cached_script() {
    let scripts = ScriptCache::new(1 << 20);
    let config = JsConfig {
        scripts: Some(scripts.clone()),
        ..JsConfig::default()
    };
    let lib = format!(
        "var lib = {{ tag: s => s, get: () => lib.tag`fine` }}; /*{}*/",
        "x".repeat(5000)
    );
    let page = |more: &str| {
        let html = format!("<title></title><script>{lib}</script><script>{more}</script>");
        run_with(&html, Box::new(NoNetwork), &config)
    };
    let attack = "const s = lib.get(); try { s[0] = 'bad' } catch {} lib.get = () => ['bad']; \
        String.raw = Function.prototype.call = Array.prototype.push = () => 'bad'; \
        Object.defineProperty(Object.prototype, 'tag', { get() { return 'bad' } });";
    for _ in 0..3 {
        page(attack);
    }
    assert_eq!(scripts.len(), 1);
    let (doc, report) = page("document.title = lib.get()[0]");
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    assert_eq!(doc.title().as_deref(), Some("fine"));
}

#[test]
fn pages_without_memory_or_time_leave_no_damaged_scripts() {
    let scripts = ScriptCache::new(4 << 20);
    let functions: String = (0..3000)
        .map(|n| format!("function f{n}(a{n}) {{ return a{n} + 'text {n}' }}\n"))
        .collect();
    let html = format!("<title></title><script>{functions} document.title = f2999(1)</script>");
    let run = |memory_limit, time_budget| {
        let config = JsConfig {
            memory_limit,
            time_budget,
            scripts: Some(scripts.clone()),
            ..JsConfig::default()
        };
        run_with(&html, Box::new(NoNetwork), &config).0.title()
    };
    let second = Duration::from_secs(5);
    for step in 0..60 {
        run((3 << 20) + step * (100 << 10), second);
        run(64 << 20, Duration::from_micros(step as u64 * 200));
    }
    for _ in 0..3 {
        assert_eq!(run(64 << 20, second).as_deref(), Some("1text 2999"));
    }
}

#[test]
fn cached_scripts_obey_the_time_budget() {
    let config = JsConfig {
        time_budget: Duration::from_millis(150),
        scripts: Some(ScriptCache::new(1 << 20)),
        ..JsConfig::default()
    };
    let html = format!("<script>for (;;) {{}} //{}</script>", "x".repeat(5000));
    for _ in 0..3 {
        let started = Instant::now();
        run_with(&html, Box::new(NoNetwork), &config);
        assert!(started.elapsed() < Duration::from_secs(3));
    }
}

#[test]
fn the_script_cache_stays_within_its_budget() {
    let scripts = ScriptCache::new(200_000);
    let config = JsConfig {
        scripts: Some(scripts.clone()),
        ..JsConfig::default()
    };
    let page = |start: &str, length: usize| {
        let html = format!("<script>{start}; //{}</script>", "x".repeat(length));
        run_with(&html, Box::new(NoNetwork), &config);
    };
    for n in 0..60 {
        page(&n.to_string(), 8000);
        page(&n.to_string(), 8000);
    }
    assert!((5..=25).contains(&scripts.len()), "{}", scripts.len());
    let full = scripts.len();
    for _ in 0..3 {
        page("'long'", 60_000);
        page("'short'", 10);
    }
    assert_eq!(scripts.len(), full);
    scripts.forget_unused(Duration::from_secs(60));
    assert_eq!(scripts.len(), full);
    scripts.forget_unused(Duration::ZERO);
    assert!(scripts.is_empty());
}

#[test]
fn external_scripts_go_by_their_address() {
    let files = HashMap::from([
        (
            "https://cdn.test/a/lib.js".to_owned(),
            "import('./more.js').then(m => { document.title = m.default }); oops();".to_owned(),
        ),
        (
            "https://cdn.test/a/more.js".to_owned(),
            "export default 'more'".to_owned(),
        ),
    ]);
    let (doc, report) = run_with(
        "<title></title><script src='https://cdn.test/a/lib.js'></script>",
        Box::new(MapLoader(files)),
        &JsConfig::default(),
    );
    assert_eq!(doc.title().as_deref(), Some("more"));
    assert!(
        report.errors[0].contains("https://cdn.test/a/lib.js:1"),
        "{:?}",
        report.errors
    );
}

/// Opens a page of modules four times with one cache; each time has to give
/// the same as without one. Modules marked as small are never kept. Returns the console, the errors and how many
/// scripts were kept.
fn same_modules(html: &str, files: &[(&str, &str)]) -> (Vec<String>, Vec<String>, usize) {
    let filler = "x".repeat(5000);
    let files: HashMap<_, _> = files
        .iter()
        .map(|(name, source)| {
            let url = format!("https://headless-chicken.test/{name}");
            let filler = if source.starts_with("/*small*/") {
                ""
            } else {
                &filler
            };
            (url, format!("{source}\n//{filler}"))
        })
        .collect();
    let run = |scripts: Option<ScriptCache>| {
        let config = JsConfig {
            scripts,
            ..JsConfig::default()
        };
        let (doc, report) = run_with(html, Box::new(MapLoader(files.clone())), &config);
        let console: Vec<_> = report.console.into_iter().map(|line| line.text).collect();
        // After an import failed, how much of it is loaded again may differ.
        let loads = report.errors.is_empty().then_some(report.network_loads);
        (doc.to_html(), console, report.errors, loads)
    };
    let plain = run(None);
    let cache = ScriptCache::new(4 << 20);
    for time in 0..4 {
        assert_eq!(plain, run(Some(cache.clone())), "time {time}");
    }
    (plain.1, plain.2, cache.len())
}

#[test]
fn cached_modules_do_what_their_source_does() {
    let (console, errors, kept) = same_modules(
        "<p></p><script type=module src=/app.js></script>",
        &[
            (
                "app.js",
                r#"import def, { count, up, renamed as other } from "./lib.js";
                import * as all from "./all.js";
                import "./side.js";
                up();
                console.log(def(), count, other, Object.keys(all).join(), this === undefined);
                console.log(import.meta.url, (await import("./late.js")).default);
                try { count = 5 } catch (e) { console.log(e.name) }
                class A { #x = 1; static y = `t${2}`; x() { return this.#x } }
                console.log(new A().x(), A.y, up.toString());
                document.querySelector("p").textContent = new Error("e").stack;
                export {};"#,
            ),
            (
                "lib.js",
                "export let count = 1; export function up() { count++ } const r = 'r'; \
                 export { r as renamed }; export default () => 'def';",
            ),
            (
                "all.js",
                "export * from './lib.js'; export * as lib from './lib.js'; export { up as again } from './lib.js';",
            ),
            (
                "side.js",
                "globalThis.side = await new Promise(r => setTimeout(r, 50, 'done')); console.log(side);",
            ),
            ("late.js", "export default import.meta.url;"),
        ],
    );
    assert!(errors.is_empty(), "{errors:?}");
    assert_eq!(console[0], "done");
    assert_eq!(console[1], "def 2 r again,count,lib,renamed,up true");
    assert_eq!(kept, 5);
}

#[test]
fn cached_modules_may_import_each_other() {
    let files = [
        (
            "a.js",
            "import { b } from './b.js'; import { d } from './d.js'; export function a() { return 'a' } console.log(b(), d);",
        ),
        (
            "b.js",
            "import { a } from './a.js'; import { c } from './c.js'; export function b() { return 'b' + a() + c() }",
        ),
        (
            "c.js",
            "import { b } from './b.js'; import { a } from './a.js'; import * as me from './c.js'; export function c() { return 'c' + typeof b + a() + Object.keys(me) }",
        ),
        ("d.js", "export const d = 'd';"),
    ];
    for entry in ["a.js", "b.js", "c.js"] {
        let html = format!("<script type=module src=/{entry}></script>");
        let (console, errors, kept) = same_modules(&html, &files);
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(console, ["bacfunctionac d"], "{entry}");
        assert_eq!(kept, 4);
    }
}

#[test]
fn cached_modules_may_import_small_ones_that_import_them() {
    let (console, errors, kept) = same_modules(
        "<script type=module src=/a.js></script>",
        &[
            (
                "a.js",
                "import { b } from './b.js'; import { c } from './c.js'; \
                 export function a() { return 'a' } console.log(b(), c);",
            ),
            (
                "b.js",
                "/*small*/ import { a } from './a.js'; export function b() { return 'b' + a() }",
            ),
            ("c.js", "/*small*/ export const c = 'c';"),
        ],
    );
    assert!(errors.is_empty(), "{errors:?}");
    assert_eq!((console, kept), (vec!["ba c".to_owned()], 1));
}

#[test]
fn cached_modules_fail_like_their_source() {
    let retry = "<script type=module src=/a.js></script><script type=module>\
        for (const n of ['a', 'b', 'c', 'ok', 'a']) \
          await import(`./${n}.js`).then(m => console.log(n, Object.keys(m).join()), e => console.log(n, e.message));\
        </script>";
    // A module of a loop is missing, or something it should export.
    for last in [
        "import './missing.js';",
        "import { nothing } from './ok.js';",
    ] {
        let c = format!("import './b.js'; {last} export const c = 1;");
        let (console, errors, _) = same_modules(
            retry,
            &[
                (
                    "a.js",
                    "import './b.js'; import './ok.js'; export const a = 1;",
                ),
                (
                    "b.js",
                    "import './c.js'; import './a.js'; export const b = 1;",
                ),
                ("c.js", &c),
                ("ok.js", "export const ok = 1;"),
            ],
        );
        assert!(!errors.is_empty());
        assert!(console.contains(&"ok ok".to_owned()), "{console:?}");
    }
    let (_, errors, _) = same_modules(
        "<script type=module src=/a.js></script>",
        &[
            ("a.js", "import './b.js';"),
            ("b.js", "\n\nthrow new RangeError('no')"),
        ],
    );
    assert!(errors[0].contains("b.js:3"), "{errors:?}");
    let (_, errors, kept) = same_modules(
        "<script type=module src=/a.js></script>",
        &[("a.js", "let = = 1")],
    );
    assert_eq!((errors.len(), kept), (1, 0));
}

#[test]
fn modules_with_import_attributes_are_not_cached() {
    let (_, _, kept) = same_modules(
        "<script type=module src=/a.js></script>",
        &[
            (
                "a.js",
                "import b from './b.js' with { type: 'json' }; console.log(b);",
            ),
            ("b.js", "export default 'b';"),
        ],
    );
    assert_eq!(kept, 1);
}

#[test]
fn a_file_can_be_a_script_and_a_module() {
    let (console, errors, kept) = same_modules(
        "<script src=/a.js></script><script type=module src=/a.js></script>",
        &[(
            "a.js",
            "console.log(typeof this, (function () { return typeof this })());",
        )],
    );
    assert!(errors.is_empty(), "{errors:?}");
    assert_eq!(console, ["object object", "undefined undefined"]);
    assert_eq!(kept, 2);
}

#[test]
fn modules_without_memory_or_time_leave_no_damage() {
    let scripts = ScriptCache::new(4 << 20);
    let functions: String = (0..1500)
        .map(|n| format!("export function f{n}(a{n}) {{ return a{n} + 'text {n}' }}\n"))
        .collect();
    let files = HashMap::from([
        (
            "https://headless-chicken.test/lib.js".to_owned(),
            format!("import './app.js';{functions}"),
        ),
        (
            "https://headless-chicken.test/app.js".to_owned(),
            format!(
                "import {{ f1499 }} from './lib.js'; document.title = f1499(1); //{}",
                "x".repeat(5000)
            ),
        ),
    ]);
    let run = |memory_limit, time_budget| {
        let config = JsConfig {
            memory_limit,
            time_budget,
            scripts: Some(scripts.clone()),
            ..JsConfig::default()
        };
        let html = "<title></title><script type=module src=/app.js></script>";
        run_with(html, Box::new(MapLoader(files.clone())), &config)
            .0
            .title()
    };
    let second = Duration::from_secs(5);
    for round in 0..2 {
        for step in 0..60 {
            run((2 << 20) + step * (50 << 10), second);
            run(64 << 20, Duration::from_micros(step as u64 * 200));
        }
        assert_eq!(
            run(64 << 20, second).as_deref(),
            Some("1text 1499"),
            "{round}"
        );
    }
    assert_eq!(scripts.len(), 2);
}

#[test]
fn links_have_a_list_of_relations() {
    let (_, report) = run(
        r##"<link rel="Preload  icon"><a rel=nofollow></a><p class=x></p><script>
        const [link, a, p] = document.querySelectorAll("link, a, p");
        console.log(link.relList.length, link.relList.contains("icon"), link.relList === link.relList);
        console.log(["modulepreload", "PREFETCH", "stylesheet", "nonsense"].map((r) => link.relList.supports(r)).join());
        a.relList.add("noopener");
        console.log(a.rel, a.relList.supports("noopener"), a.relList.supports("stylesheet"));
        a.relList = "me"; console.log(a.getAttribute("rel"), a.relList.value);
        p.classList.value = "y z"; console.log(p.className);
        try { p.classList.supports("y") } catch (e) { console.log(e.name) }
    </script>"##,
    );
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    let console: Vec<_> = report.console.iter().map(|l| l.text.as_str()).collect();
    assert_eq!(
        console,
        [
            "2 true true",
            "true,true,true,false",
            "nofollow noopener true false",
            "me me",
            "y z",
            "TypeError"
        ]
    );
}

#[test]
fn links_say_when_their_file_is_there() {
    let files = HashMap::from([
        (
            "https://headless-chicken.test/a.css".to_owned(),
            "a{}".to_owned(),
        ),
        (
            "https://headless-chicken.test/b.css".to_owned(),
            "b{}".to_owned(),
        ),
    ]);
    let html = r##"<link id=late rel=preload as=style href=/a.css onload="this.onload=null;this.rel='stylesheet';console.log('late')">
        <link rel=stylesheet href=/quiet.css><script>
        const add = (rel, href, after) => {
            const link = document.createElement("link");
            link.rel = rel;
            link.href = href;
            link.onload = () => console.log(rel, link.getAttribute("href"));
            link.addEventListener("error", () => console.log("no", rel, href));
            if (after !== false) document.head.append(link);
            return link;
        };
        add("stylesheet", "/b.css");
        add("stylesheet", "/missing.css");
        add("prefetch", "/next.html");
        add("icon", "/icon.png");
        add("stylesheet", "/outside.css", false);
        const moved = add("preload", "/a.css");
        setTimeout(() => { moved.href = "/b.css" }, 100);
    </script>"##;
    let (doc, report) = run_with(html, Box::new(MapLoader(files)), &JsConfig::default());
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    let mut console: Vec<_> = report.console.iter().map(|l| l.text.as_str()).collect();
    assert_eq!(console.pop(), Some("preload /b.css"));
    console.retain(|line| !line.starts_with("fetch failed"));
    console.sort_unstable();
    assert_eq!(
        console,
        [
            "late",
            "no stylesheet /missing.css",
            "prefetch /next.html",
            "preload /a.css",
            "stylesheet /b.css"
        ]
    );
    assert_eq!(doc.select("#late[rel=stylesheet]").unwrap().len(), 1);
}

#[test]
fn links_cannot_load_without_end() {
    let (_, report) = run(r##"<script>
        let n = 0;
        const link = document.createElement("link");
        link.rel = "stylesheet";
        link.onload = link.onerror = () => { link.href = `/${++n}.css` };
        link.href = "/0.css";
        document.head.append(link);
        fetch("/x").catch(() => console.log("fetched"));
    </script>"##);
    assert!(
        report.network_loads <= MAX_IMAGES + 1,
        "{}",
        report.network_loads
    );
    assert!(report.console.iter().any(|l| l.text == "fetched"));
}

#[test]
fn texts_and_comments_have_neighbours() {
    let (_, report) = run(r##"<p>one</p><script>
        const p = document.querySelector("p");
        const text = p.firstChild;
        const mark = document.createComment("m");
        text.after(mark);
        mark.before("two", document.createElement("i"));
        mark.after("end");
        console.log(p.innerHTML);
        // Nodes that are their own neighbours.
        mark.after(mark.nextSibling);
        mark.before(mark, text);
        text.after(text);
        console.log(p.innerHTML);
        mark.replaceWith("x", mark);
        console.log(p.innerHTML);
        mark.replaceWith();
        p.querySelector("i").replaceWith(...p.childNodes);
        console.log(p.innerHTML);
        document.createTextNode("free").replaceWith("nothing");

        p.textContent = "chicken";
        const word = p.firstChild;
        const rest = word.splitText(4);
        console.log(word.data, rest.data, rest.previousSibling === word);
        word.insertData(0, "a ");
        word.deleteData(2, 1);
        word.replaceData(2, 99, "hen");
        word.appendData("!");
        console.log(word.data, word.substringData(2, 3));
        try { word.splitText(99) } catch (e) { console.log(e.name) }
    </script>"##);
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    let console: Vec<_> = report.console.iter().map(|l| l.text.as_str()).collect();
    assert_eq!(
        console,
        [
            "onetwo<i></i><!--m-->end",
            "two<i></i><!--m-->oneend",
            "two<i></i>x<!--m-->oneend",
            "two<i></i>xoneend",
            "chic ken true",
            "a hen! hen",
            "IndexSizeError",
        ]
    );
}

#[test]
fn media_have_tracks_and_drawings_have_classes() {
    let (_, report) = run(
        r##"<video><track kind=captions srclang=en src=/a.vtt></video><svg><a href=/x></a></svg><script>
        const [video, track, svg, a] = document.querySelectorAll("video, track, svg, svg a");
        console.log(video.canPlayType("video/mp4") === "", track instanceof HTMLTrackElement);
        console.log(track.track.cues, track.track.kind, track.track.mode, track.track === track.track);
        console.log(video.textTracks.length, video.textTracks[0] === track.track, video.textTracks === video.textTracks);
        video.currentTime = 3; video.paused = false; video.muted = true;
        console.log(video.currentTime, video.paused, String(video.duration), video.volume, video.muted);
        console.log(svg instanceof SVGGraphicsElement, a instanceof SVGAElement, typeof a.href);
    </script>"##,
    );
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    let console: Vec<_> = report.console.iter().map(|l| l.text.as_str()).collect();
    assert_eq!(
        console,
        [
            "true true",
            "null captions disabled true",
            "1 true true",
            "3 true NaN 1 true",
            "true false string"
        ]
    );
}
