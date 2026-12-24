//! JavaScript timing probe:
//! `PROBE_ITERS=2000 cargo test --release -p headless-chicken-js --test probe -- --ignored --nocapture`
//!
//! `probe_setup` runs a page whose only script is empty, so it measures the
//! fixed cost every JavaScript page pays: runtime, context, prelude and
//! teardown. `probe_render` builds a list the way the benchmark pages do.
#![allow(clippy::unwrap_used, clippy::print_stderr, missing_docs)]

use headless_chicken_dom::Document;
use headless_chicken_js::{JsConfig, NoNetwork, Wait, run_page};

fn time(name: &str, html: &str) {
    let iters: usize = std::env::var("PROBE_ITERS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(200);
    let config = JsConfig::default();
    let mut v: Vec<u128> = (0..iters)
        .map(|_| {
            let doc = Document::parse(html, None);
            let t = std::time::Instant::now();
            let (_, report) = run_page(doc, Box::new(NoNetwork), &config, &Wait::default());
            assert!(report.errors.is_empty(), "{:?}", report.errors);
            t.elapsed().as_micros()
        })
        .collect();
    v.sort_unstable();
    eprintln!("{name}: median {}us", v[v.len() / 2]);
}

#[test]
#[ignore = "timing probe, run manually"]
fn probe_setup() {
    time("empty script", "<body><script></script></body>");
}

#[test]
#[ignore = "timing probe, run manually"]
fn probe_render() {
    time(
        "render 80 items",
        r#"<body><ul id="items"></ul><script>
        const list = document.getElementById("items");
        for (let i = 0; i < 80; i++) {
            const li = document.createElement("li");
            li.className = "item";
            const a = document.createElement("a");
            a.href = "/p/" + i;
            a.textContent = "item " + i;
            li.appendChild(a);
            list.appendChild(li);
        }
        </script></body>"#,
    );
}
