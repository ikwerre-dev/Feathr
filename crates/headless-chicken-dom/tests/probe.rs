//! Parse timing probe: `cargo test --release -p headless-chicken-dom --test probe -- --ignored --nocapture`
#![allow(clippy::unwrap_used, clippy::print_stderr, missing_docs)]

#[test]
#[ignore = "timing probe, run manually"]
fn probe_parse() {
    let items: String = (0..400).map(|i| format!("<li class=\"item\"><a href=\"/p/{i}\">item {i} feather light</a><span class=\"price\">${i}.99</span></li>")).collect();
    let paras: String = (0..100).map(|i| format!("<p>paragraph {i} feather light fast browser page signature agent render parse tree</p>")).collect();
    let html = format!(
        "<!doctype html><html><head><title>t</title></head><body><main>{paras}<ul>{items}</ul></main></body></html>"
    );
    let iters: usize = std::env::var("PROBE_ITERS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(200);
    let mut v: Vec<u128> = (0..iters)
        .map(|_| {
            let t = std::time::Instant::now();
            let d = headless_chicken_dom::Document::parse(&html, None);
            assert!(d.element_count() > 100);
            t.elapsed().as_micros()
        })
        .collect();
    v.sort_unstable();
    eprintln!(
        "parse {} KB: median {}us",
        html.len() / 1024,
        v[v.len() / 2]
    );
}

#[test]
#[ignore = "timing probe, run manually"]
fn probe_select() {
    let items: String = (0..400).map(|i| format!("<li class=\"item\"><a href=\"/p/{i}\">item {i} feather light</a><span class=\"price\">${i}.99</span></li>")).collect();
    let paras: String = (0..100).map(|i| format!("<p>paragraph {i} feather light fast browser page signature agent render parse tree</p>")).collect();
    let html = format!(
        "<!doctype html><html><head><title>t</title></head><body><main><h1>Title</h1>{paras}<ul>{items}</ul></main></body></html>"
    );
    let doc = headless_chicken_dom::Document::parse(&html, None);
    let iters: usize = std::env::var("PROBE_ITERS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(200);
    let mut v: Vec<u128> = (0..iters)
        .map(|_| {
            let t = std::time::Instant::now();
            let h1 = doc.select("h1").unwrap();
            let items = doc.select("li.item").unwrap();
            assert_eq!(h1.len() + items.len(), 401);
            t.elapsed().as_micros()
        })
        .collect();
    v.sort_unstable();
    eprintln!(
        "select over {} elements: median {}us",
        doc.element_count(),
        v[v.len() / 2]
    );
}
