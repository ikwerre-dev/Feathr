//! Signature timing probe:
//! `PROBE_ITERS=20000 cargo test --release -p headless-chicken-signature --test probe -- --ignored --nocapture`
#![allow(clippy::unwrap_used, clippy::print_stderr, missing_docs)]

use headless_chicken_dom::Document;
use headless_chicken_signature::Signature;

#[test]
#[ignore = "timing probe, run manually"]
fn probe_signature() {
    let words = [
        "feather",
        "light",
        "fast",
        "browser",
        "page",
        "signature",
        "agent",
    ];
    let text = |seed: usize, n: usize| {
        (0..n)
            .map(|i| words[(seed * 31 + i * 7) % words.len()])
            .collect::<Vec<_>>()
            .join(" ")
    };
    let paras: String = (0..60)
        .map(|i| format!("<p>{}.</p>\n", text(i, 40)))
        .collect();
    let rows: String = (0..80)
        .map(|i| {
            format!(
                "<tr><td>{i}</td><td>{}</td><td>{}</td></tr>",
                text(i, 4),
                i * 13 % 997
            )
        })
        .collect();
    let items: String = (0..80)
        .map(|i| format!("<li class=\"item\"><a href=\"/p/{i}\">{}</a><span class=\"price\">${i}.99</span></li>", text(i, 3)))
        .collect();
    let html = format!(
        "<!doctype html><html><head><title>t</title></head><body><nav role=\"navigation\">x</nav><main><article>{paras}</article><table><tbody>{rows}</tbody></table><ul>{items}</ul></main></body></html>"
    );
    let doc = Document::parse(&html, None);
    let iters: usize = std::env::var("PROBE_ITERS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(500);
    let mut times: Vec<u128> = (0..iters)
        .map(|_| {
            let t = std::time::Instant::now();
            let sig = Signature::of(&doc);
            assert_eq!(sig.simhash.len(), 16);
            t.elapsed().as_nanos()
        })
        .collect();
    times.sort_unstable();
    eprintln!(
        "signature of {} elements: median {} us",
        doc.element_count(),
        times[times.len() / 2] / 1000
    );
}
