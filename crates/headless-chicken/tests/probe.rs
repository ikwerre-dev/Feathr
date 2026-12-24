//! Timing probe for the per-page hot path. Run manually:
//! `cargo test --release -p headless-chicken --test probe -- --ignored --nocapture`
#![allow(clippy::unwrap_used, clippy::print_stderr, missing_docs)]

use std::time::Instant;

use headless_chicken::{Document, Signature};

fn page(id: usize) -> String {
    let words = [
        "feather",
        "light",
        "fast",
        "browser",
        "page",
        "signature",
        "agent",
        "render",
        "parse",
        "tree",
    ];
    let s = |seed: usize, n: usize| {
        (0..n)
            .map(|i| words[(seed * 31 + i * 7) % words.len()])
            .collect::<Vec<_>>()
            .join(" ")
    };
    let nav: String = (0..30)
        .map(|i| format!("<a href=\"/page/{}\">Link {i}</a>", (id + i) % 1000))
        .collect();
    let paras: String = (0..60)
        .map(|i| format!("<p>{}.</p>\n", s(id + i, 40)))
        .collect();
    let rows: String = (0..80)
        .map(|i| {
            format!(
                "<tr><td>{i}</td><td>{}</td><td>{}</td></tr>",
                s(id * i, 4),
                (id * 13 + i) % 997
            )
        })
        .collect();
    let items: String = (0..80).map(|i| format!("<li class=\"item\"><a href=\"/p/{id}-{i}\">{}</a><span class=\"price\">${}.99</span></li>", s(i, 3), (i * 7) % 300)).collect();
    format!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><title>Fixture {id}</title><style>body{{font-family:sans-serif}}</style></head><body><header><nav role=\"navigation\">{nav}</nav></header><main id=\"content\"><h1>Fixture page {id}</h1><article>{paras}</article><table><tbody>{rows}</tbody></table><ul id=\"items\">{items}</ul></main><footer>f</footer></body></html>"
    )
}

fn median(mut v: Vec<u128>) -> u128 {
    v.sort_unstable();
    v[v.len() / 2]
}

#[test]
#[ignore = "timing probe, run manually"]
fn probe_page_hot_path() {
    let html = page(1);
    let (mut parse, mut sign, mut select, mut count, mut title, mut json) =
        (vec![], vec![], vec![], vec![], vec![], vec![]);
    for _ in 0..200 {
        let t = Instant::now();
        let doc = Document::parse(&html, None);
        parse.push(t.elapsed().as_micros());
        let t = Instant::now();
        let sig = Signature::of(&doc);
        sign.push(t.elapsed().as_micros());
        let t = Instant::now();
        let h1 = doc.select("h1").unwrap();
        let items = doc.select("li.item").unwrap();
        select.push(t.elapsed().as_micros());
        let t = Instant::now();
        let n = doc.element_count();
        count.push(t.elapsed().as_micros());
        let t = Instant::now();
        let tt = doc.title();
        title.push(t.elapsed().as_micros());
        let t = Instant::now();
        let out = serde_json::to_string(&(&sig, &h1, &items, n, tt)).unwrap();
        json.push(t.elapsed().as_micros());
        assert!(out.len() > 10);
    }
    eprintln!(
        "html {} KB | parse {}us sign {}us select {}us count {}us title {}us json {}us",
        html.len() / 1024,
        median(parse),
        median(sign),
        median(select),
        median(count),
        median(title),
        median(json)
    );
}
