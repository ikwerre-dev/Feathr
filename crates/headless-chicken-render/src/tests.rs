#![allow(clippy::unwrap_used)]

use super::*;

const PAGE: &str = r#"<!doctype html><html><head><style>
  body { margin: 0; font-family: sans-serif; background: #fff; }
  .hero { background: rgb(255, 0, 0); height: 100px; }
  .card { background: rgb(0, 0, 255); height: 200px; margin-top: 900px; }
</style></head><body><div class="hero">Hello</div><div class="card"></div></body></html>"#;

fn decode(png_bytes: &[u8]) -> (u32, u32, Vec<u8>) {
    let decoder = png::Decoder::new(std::io::Cursor::new(png_bytes));
    let mut reader = decoder.read_info().unwrap();
    let mut buf = vec![0; reader.output_buffer_size().unwrap()];
    let info = reader.next_frame(&mut buf).unwrap();
    (info.width, info.height, buf[..info.buffer_size()].to_vec())
}

fn pixel(rgb: &[u8], width: u32, x: u32, y: u32) -> [u8; 3] {
    let i = ((y * width + x) * 3) as usize;
    [rgb[i], rgb[i + 1], rgb[i + 2]]
}

#[test]
fn viewport_screenshot_paints_css() {
    let shot = screenshot(
        PAGE,
        None,
        &Offline,
        &RenderOptions {
            width: 400,
            height: 300,
            ..Default::default()
        },
    )
    .unwrap();
    let (w, h, rgb) = decode(&shot.png);
    assert_eq!((w, h), (400, 300));
    assert_eq!(pixel(&rgb, w, 200, 50), [255, 0, 0], "hero is red");
    assert_eq!(
        pixel(&rgb, w, 200, 250),
        [255, 255, 255],
        "background is white"
    );
}

#[test]
fn full_page_screenshot_captures_below_the_fold() {
    let options = RenderOptions {
        width: 400,
        height: 300,
        full_page: true,
        ..Default::default()
    };
    let shot = screenshot(PAGE, None, &Offline, &options).unwrap();
    let (w, h, rgb) = decode(&shot.png);
    assert!(h >= 1200, "height was {h}");
    assert_eq!(
        pixel(&rgb, w, 200, 1100),
        [0, 0, 255],
        "card below the fold is blue"
    );
}

#[test]
fn scale_multiplies_device_pixels() {
    let options = RenderOptions {
        width: 200,
        height: 100,
        scale: 2.0,
        ..Default::default()
    };
    let shot = screenshot(PAGE, None, &Offline, &options).unwrap();
    assert_eq!((shot.width, shot.height), (400, 200));
}

struct OneSheet;
impl ResourceFetcher for OneSheet {
    fn fetch(&self, urls: &[Url]) -> Vec<Result<Vec<u8>, String>> {
        urls.iter()
            .map(|u| {
                if u.path() == "/style.css" {
                    Ok(b".hero { background: rgb(0, 128, 0) !important; }".to_vec())
                } else {
                    Err("not found".into())
                }
            })
            .collect()
    }
}

#[test]
fn external_stylesheets_are_loaded_through_the_fetcher() {
    let html = PAGE.replace(
        "</head>",
        r#"<link rel="stylesheet" href="/style.css"></head>"#,
    );
    let base = Url::parse("https://headless-chicken.test/").unwrap();
    let shot = screenshot(
        &html,
        Some(&base),
        &OneSheet,
        &RenderOptions {
            width: 400,
            height: 300,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(shot.resources_loaded, 1);
    let (w, _, rgb) = decode(&shot.png);
    assert_eq!(pixel(&rgb, w, 200, 50), [0, 128, 0]);
}

#[test]
fn rejects_absurd_sizes() {
    let err = screenshot(
        PAGE,
        None,
        &Offline,
        &RenderOptions {
            width: 0,
            ..Default::default()
        },
    )
    .unwrap_err();
    assert!(matches!(err, RenderError::InvalidSize { .. }));
}

#[test]
#[ignore = "timing probe, run manually"]
#[allow(clippy::print_stderr)]
fn probe_render_stages() {
    use std::time::Instant;
    let rows: String = (0..400)
        .map(|i| {
            format!(
                "<tr><td>{i}</td><td>row text {i} lorem ipsum</td><td>{}</td></tr>",
                i * 7
            )
        })
        .collect();
    let paras: String = (0..60).map(|i| format!("<p>paragraph {i} feather light fast browser page signature agent render parse tree node</p>")).collect();
    let html = format!(
        "<!doctype html><html><head><style>body{{font-family:sans-serif;max-width:60em;margin:auto}}.x{{color:green}}</style></head><body><h1>Probe</h1>{paras}<table>{rows}</table></body></html>"
    );
    for _ in 0..3 {
        let t = Instant::now();
        let _ctx = fonts::context(&html);
        let fonts_t = t.elapsed();
        let t = Instant::now();
        let mut doc = HtmlDocument::from_html(
            &html,
            DocumentConfig {
                viewport: Some(Viewport::new(1280, 800, 1.0, ColorScheme::Light)),
                font_ctx: Some(fonts::context(&html)),
                ..Default::default()
            },
        );
        let parse_t = t.elapsed();
        let t = Instant::now();
        doc.resolve_at_time_origin();
        let resolve_t = t.elapsed();
        let h = doc
            .root_element()
            .scroll_height()
            .max(doc.root_element().final_layout().size.height);
        let t = Instant::now();
        let shot = screenshot(
            &html,
            None,
            &Offline,
            &RenderOptions {
                full_page: true,
                ..Default::default()
            },
        )
        .unwrap();
        eprintln!(
            "fonts {fonts_t:?} from_html {parse_t:?} resolve {resolve_t:?} height {h} | full screenshot {:?} (layout {} paint {} encode {})",
            t.elapsed(),
            shot.layout_ms,
            shot.paint_ms,
            shot.encode_ms
        );
    }
}

#[test]
fn z_indexed_content_stays_inside_its_clip() {
    let html = r#"<style>
      body { margin: 0 } div { height: 20px }
      .clip { overflow: hidden; width: 50px; display: flex }
      .wide { flex: none; width: 200px; background: rgb(255, 0, 0); z-index: 1 }
    </style>
    <div class="clip"><div class="wide"></div></div>
    <div class="clip"><div class="wide" style="position: absolute"></div></div>"#;
    let options = RenderOptions {
        width: 100,
        height: 40,
        ..Default::default()
    };
    let shot = screenshot(html, None, &Offline, &options).unwrap();
    let (w, _, rgb) = decode(&shot.png);
    assert_eq!(pixel(&rgb, w, 25, 10), [255, 0, 0]);
    assert_eq!(pixel(&rgb, w, 75, 10), [255, 255, 255], "clipped");
    assert_eq!(pixel(&rgb, w, 75, 30), [255, 0, 0], "not its container");
}

#[test]
fn svg_icons_inherit_modern_colors() {
    let html = r#"<style>body { margin: 0; color: oklch(62.796% .25768 29.234) }</style>
      <svg width="20" height="20" viewBox="0 0 20 20"><path fill="currentColor" d="M0 0h20v20H0z"/></svg>"#;
    let options = RenderOptions {
        width: 40,
        height: 40,
        ..Default::default()
    };
    let shot = screenshot(html, None, &Offline, &options).unwrap();
    let (w, _, rgb) = decode(&shot.png);
    assert_eq!(pixel(&rgb, w, 10, 10), [255, 0, 0]);
}

#[test]
fn zoom_enlarges_the_page_but_not_the_picture() {
    let html =
        "<body style='margin:0'><div style='width:100px;height:300px;background:#f00'></div>";
    let shoot = |options: &RenderOptions| screenshot(html, None, &Offline, options).unwrap();
    let base = RenderOptions {
        width: 400,
        height: 200,
        full_page: true,
        ..RenderOptions::default()
    };
    let normal = shoot(&base);
    let zoomed = shoot(&RenderOptions {
        zoom: 2.0,
        ..base.clone()
    });
    assert_eq!((normal.width, normal.height), (400, 300));
    assert_eq!((zoomed.width, zoomed.height), (400, 600));
    let sharp = shoot(&RenderOptions { scale: 2.0, ..base });
    assert_eq!((sharp.width, sharp.height), (800, 600));
}

#[test]
fn mobile_changes_only_the_sizes_left_out() {
    let read = |json: &str| serde_json::from_str::<RenderOptions>(json).unwrap();
    assert_eq!(read("{}"), RenderOptions::default());
    assert_eq!(read(r#"{"mobile": true}"#), RenderOptions::phone());
    let wide = read(r#"{"mobile": true, "width": 430, "zoom": 1.25}"#);
    assert_eq!((wide.width, wide.height, wide.scale), (430, 844, 2.0));
    assert_eq!(wide.layout_size(), (344, 675));
    let odd = read(r#"{"zoom": 0}"#);
    assert_eq!(odd.layout_size(), (5120, 3200));
}
