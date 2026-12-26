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

#[test]
fn hostile_pages_are_drawn_without_using_up_the_machine() {
    let options = RenderOptions {
        width: 300,
        height: 200,
        ..Default::default()
    };
    let deep = format!("{}deep", "<span>".repeat(512));
    let svg = format!("<svg>{}</svg>", "<g>".repeat(400));
    for body in [
        "<div style='width:1e7px;height:1e7px;border:1px dashed red'>x</div>",
        "<div style='width:1e7px;height:1e7px;outline:1px dotted red'>x</div>",
        "<p style='letter-spacing:1e8px;text-decoration:underline dotted'>abc</p>",
        "<svg><path d='M0 0H1e7' stroke=red stroke-dasharray=.001 /></svg>",
        &deep,
        &svg,
    ] {
        let shot = screenshot(body, None, &Offline, &options);
        assert!(shot.is_ok(), "{body:.80}: {shot:?}");
    }
    // Overriding the simplification only gets the page refused.
    let insists = "<p style='letter-spacing:1e8px;text-decoration:underline dotted !important'>ab";
    let refused = screenshot(insists, None, &Offline, &options);
    assert!(matches!(refused, Err(RenderError::TooSlow)));
}

#[test]
fn ordinary_dashes_are_drawn() {
    let options = RenderOptions {
        width: 100,
        height: 20,
        ..Default::default()
    };
    let page = "<body style='margin:0'><div style='border-top:10px dashed #f00'></div>";
    let shot = screenshot(page, None, &Offline, &options).unwrap();
    let (w, _, rgb) = decode(&shot.png);
    let row: Vec<_> = (0..w).map(|x| pixel(&rgb, w, x, 5)).collect();
    assert!(row.contains(&[255, 0, 0]) && row.contains(&[255, 255, 255]));
}

#[test]
fn files_that_unpack_to_too_much_are_refused() {
    let image = |side: u32| {
        let mut file = Vec::new();
        let encoder = png::Encoder::new(&mut file, side, side);
        let mut writer = encoder.write_header().unwrap();
        writer.write_chunk(png::chunk::IDAT, b"...").unwrap();
        drop(writer);
        file
    };
    let mut left = limits::MAX_IMAGE_PIXELS;
    assert!(!limits::admit(&image(40_000), &mut left));

    let small = image(100);
    assert!(limits::admit(&small, &mut left));
    assert_eq!(left, limits::MAX_IMAGE_PIXELS - 10_000);
    left = 9_999;
    assert!(!limits::admit(&small, &mut left), "the budget is shared");

    let mut font = vec![0u8; 64];
    font[..4].copy_from_slice(b"wOFF");
    font[13] = 1;
    font[56..60].copy_from_slice(&900_000_000u32.to_be_bytes());
    assert!(!limits::admit(&font, &mut left));
    font[56..60].copy_from_slice(&9_000u32.to_be_bytes());
    assert!(limits::admit(&font, &mut left));
    assert!(!limits::admit(b"\x1f\x8b...", &mut left), "compressed SVG");
    assert!(limits::admit(b"body{color:red}", &mut left));
}

const BLUE_PNG: &str =
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGNgYPgPAAEDAQAIicLsAAAAAElFTkSuQmCC";

#[test]
fn files_embedded_in_the_page_are_drawn() {
    let svg = |color: &str| {
        format!(
            "data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' width='50' height='50'%3E\
             %3Crect width='50' height='50' fill='{color}'/%3E%3C/svg%3E"
        )
    };
    // A 1x1 blue PNG, a red SVG, and a style sheet with a green background.
    let page = format!(
        r#"<link rel=stylesheet href="data:text/css,body%7Bmargin:0%7D%23c%7Bbackground:url(%22{}%22)%7D">
        <style>img,div {{ display: block; width: 50px; height: 50px }}</style>
        <img src="data:image/png;base64,{BLUE_PNG}"><img src="{}"><div id=c></div>"#,
        svg("lime").replace('%', "%25").replace('#', "%23"),
        svg("red"),
    );
    let options = RenderOptions {
        width: 100,
        height: 200,
        max_resources: 0,
        ..Default::default()
    };
    let shot = screenshot(&page, None, &Offline, &options).unwrap();
    let (w, _, rgb) = decode(&shot.png);
    assert_eq!(pixel(&rgb, w, 25, 25), [0, 0, 255], "PNG");
    assert_eq!(pixel(&rgb, w, 25, 75), [255, 0, 0], "SVG");
    assert_eq!(pixel(&rgb, w, 25, 125), [0, 255, 0], "background");
    assert_eq!((shot.resources_loaded, shot.resources_failed), (0, 0));
}

#[test]
fn background_images_are_downloaded_and_drawn() {
    struct Files;
    impl ResourceFetcher for Files {
        fn fetch(&self, urls: &[Url]) -> Vec<Result<Vec<u8>, String>> {
            let file = |url: &Url| match url.path() {
                "/a.css" => b"body{margin:0} #c{height:50px;background:url(b.png)}".to_vec(),
                _ => embedded(&Url::parse(&format!("data:;base64,{BLUE_PNG}")).unwrap()).unwrap(),
            };
            urls.iter().map(|url| Ok(file(url))).collect()
        }
    }
    let base = Url::parse("https://headless-chicken.test/").unwrap();
    let page = "<link rel=stylesheet href=a.css><div id=c></div>";
    let options = RenderOptions {
        width: 100,
        height: 100,
        ..Default::default()
    };
    let shot = screenshot(page, Some(&base), &Files, &options).unwrap();
    let (w, _, rgb) = decode(&shot.png);
    assert_eq!(pixel(&rgb, w, 50, 25), [0, 0, 255]);
    assert_eq!(pixel(&rgb, w, 50, 75), [255, 255, 255]);
    assert_eq!((shot.resources_loaded, shot.resources_failed), (2, 0));
}

#[test]
fn fixed_boxes_are_drawn_once_where_they_belong() {
    let html = r#"<style>body { margin: 0; height: 3000px }
        div { position: fixed; left: 0; width: 100px; height: 40px }
        #top { top: 0; background: #f00 } #low { bottom: 0; background: #00f }
        p { position: absolute; top: 600px; left: 200px; width: 50px; height: 20px; background: #0f0; margin: 0 }
        </style><div id=top></div><div id=low></div><p></p>"#;
    let shot = screenshot(html, None, &Offline, &RenderOptions::default()).unwrap();
    let (w, _, rgb) = decode(&shot.png);
    let white = [255; 3];
    assert_eq!(pixel(&rgb, w, 50, 20), [255, 0, 0]);
    assert_eq!(pixel(&rgb, w, 50, STRIP_HEIGHT_DEVICE + 20), white);
    assert_eq!(pixel(&rgb, w, 50, 780), [0, 0, 255]);
    assert_eq!(pixel(&rgb, w, 50, 750), white);
    assert_eq!(pixel(&rgb, w, 220, 610), [0, 255, 0]);
    assert_eq!(pixel(&rgb, w, 220, 590), white);
}

#[test]
fn content_that_fades_in_is_drawn() {
    let html = "<style>body { margin: 0 } @keyframes in { from { opacity: 0 } }
        div { height: 50px; background: #f00; animation: in .4s 1s both }</style><div></div>";
    let shot = screenshot(html, None, &Offline, &RenderOptions::default()).unwrap();
    let (w, _, rgb) = decode(&shot.png);
    assert_eq!(pixel(&rgb, w, 50, 20), [255, 0, 0]);
}

fn as_pdf(html: &str, options: &PdfOptions) -> Pdf {
    let base = Url::parse("https://headless-chicken.test/a").unwrap();
    pdf(html, Some(&base), &Offline, options).unwrap()
}

/// The parts of a document, with what is packed in them unpacked.
fn unpacked(document: &[u8]) -> String {
    use std::io::Read;
    let find = |from: usize, what: &[u8]| {
        document[from..]
            .windows(what.len())
            .position(|w| w == what)
            .map(|at| from + at)
    };
    let (mut out, mut at) = (String::new(), 0);
    while let Some(start) = find(at, b"stream\n") {
        out.push_str(&String::from_utf8_lossy(&document[at..start]));
        out.push('\n');
        let end = find(start, b"\nendstream").unwrap();
        let mut plain = Vec::new();
        let mut packed = flate2::read::ZlibDecoder::new(&document[start + 7..end]);
        if packed.read_to_end(&mut plain).is_ok() {
            out.push_str(&String::from_utf8_lossy(&plain));
        }
        at = end + 10;
    }
    out + &String::from_utf8_lossy(&document[at..])
}

#[test]
fn pdf_has_text_links_and_headings() {
    let html = "<title>Eggs (all)</title><h1>Brown</h1><p>text</p><h2>Big</h2>
        <a href='/b(1)'>link</a><a href='javascript:x'>no</a>";
    let made = as_pdf(html, &PdfOptions::default());
    assert_eq!(made.pages, 1);
    assert!(made.bytes.starts_with(b"%PDF-1.7\n") && made.bytes.ends_with(b"%%EOF\n"));
    let parts = unpacked(&made.bytes);
    // The title and headings as UTF-16.
    let wide = |text: &str| text.bytes().map(|b| format!("{b:04X}")).collect::<String>();
    assert!(parts.contains(&format!("/Title <FEFF{}>/Producer", wide("Eggs (all)"))));
    assert!(parts.contains(&format!("/Title <FEFF{}>/Parent", wide("Brown"))));
    assert!(parts.contains(&format!("/Title <FEFF{}>/Parent", wide("Big"))));
    assert!(parts.contains("/URI(https://headless-chicken.test/b%281%29)"));
    assert_eq!(parts.matches("/Subtype/Link").count(), 1);
    assert!(parts.contains("/MediaBox[0 0 595.276 841.89]"));
}

#[test]
fn pdf_breaks_pages_between_boxes() {
    let row = "<div style='height:100px;background:red'></div>";
    let html = format!("<body style='margin:0'>{}", row.repeat(25));
    let options = PdfOptions {
        margin: 0.0,
        ..PdfOptions::default()
    };
    // A page has room for 1122 pixels: 11 boxes and a part of the next.
    let made = as_pdf(&html, &options);
    assert_eq!(made.pages, 3);
    let parts = unpacked(&made.bytes);
    assert!(parts.contains("0 1100 m\n794 1100 l\n794 2200 l\n0 2200 l\n"));
    // Each box is on one page only: 11, 11 and 3.
    assert_eq!(parts.matches("\nf\n").count(), 25);
    let wide = PdfOptions {
        landscape: true,
        width: Some(1588),
        ..options
    };
    assert_eq!(as_pdf(&html, &wide).pages, 3);
}

#[test]
fn pdf_draws_everything_pages_have() {
    let html = "<body style='margin:0'><style>div{height:40px;width:90px}</style>
        <div style='background:linear-gradient(90deg,red,rgba(0,0,255,0))'></div>
        <div style='background:repeating-linear-gradient(90deg,red 0 5px,blue 5px 10px)'></div>
        <div style='background:radial-gradient(red,blue)'></div>
        <div style='background:conic-gradient(red,blue)'></div>
        <div style='box-shadow:0 0 10px red'></div>
        <div style='box-shadow:inset 0 0 10px red;border-radius:9px'></div>
        <div style='opacity:.5;background:red'>a<b>b</b></div>
        <div style='filter:blur(3px);background:red'></div>
        <div style='mix-blend-mode:multiply;border:3px dashed blue'></div>
        <svg width=20 height=20><circle r=9 cx=9 cy=9 stroke=red stroke-width=2 /></svg>";
    let made = as_pdf(html, &PdfOptions::default());
    let parts = unpacked(&made.bytes);
    for part in [
        "/ShadingType 2",
        "/ShadingType 3",
        "/S/Luminosity/G",
        "/ca 0.5",
        "/BM/Multiply",
        "/Subtype/Image",
    ] {
        assert!(parts.contains(part), "{part}");
    }
    // Every state that is kept is restored.
    let count = |op: &str| parts.lines().filter(|line| *line == op).count();
    assert_eq!(count("q"), count("Q"));
}

#[test]
fn pdf_length_is_limited() {
    let html = "<div style='height:9000000px'></div>";
    assert_eq!(as_pdf(html, &PdfOptions::default()).pages, 300);
    let slip = PdfOptions {
        size: Some([25.4, 50.8]),
        ..PdfOptions::default()
    };
    let slip = unpacked(&as_pdf("x", &slip).bytes);
    assert!(slip.contains("/MediaBox[0 0 72 144]"), "{slip}");
    let odd = PdfOptions {
        size: Some([0.0, 1e300]),
        margin: f64::MAX,
        width: Some(0),
        ..PdfOptions::default()
    };
    assert_eq!(as_pdf("x", &odd).pages, 1);
}

#[test]
fn jpegs_are_smaller_pictures() {
    let options: RenderOptions =
        serde_json::from_str(r#"{"width":64,"height":64,"format":"jpeg","quality":60}"#).unwrap();
    let html = "<body style='margin:0;background:#c80000'>";
    let shot = screenshot(html, None, &Offline, &options).unwrap();
    let picture = image::load_from_memory_with_format(&shot.png, image::ImageFormat::Jpeg)
        .unwrap()
        .to_rgb8();
    assert_eq!(picture.dimensions(), (64, 64));
    let [r, g, b] = picture.get_pixel(30, 30).0;
    assert!(r.abs_diff(200) < 4 && g < 4 && b < 4, "{r} {g} {b}");
    let huge = RenderOptions {
        width: 9_000,
        height: 9_000,
        ..options
    };
    assert!(matches!(
        screenshot(html, None, &Offline, &huge),
        Err(RenderError::InvalidSize { .. })
    ));
}

#[test]
fn a_closed_select_shows_its_choice() {
    let width = |options: &str| {
        let html =
            format!("<style>body{{margin:0;background:#fff}}</style><select>{options}</select>");
        let shot = screenshot(&html, None, &Offline, &RenderOptions::default()).unwrap();
        let mut painter = Painter::new();
        let (id, _, _) = painter.decode(shot.png).unwrap();
        let pixels = painter.read(id, 0, 3, 400, 12).unwrap();
        pixels.chunks_exact(4).filter(|p| p[0] < 100).count()
    };
    let empty = width("");
    assert!(width("<option>Red</option><option>Blue</option>") > empty + 20);
    assert!(
        width("<option>i</option><option selected>MMMMMM</option>") > width("<option>i</option>")
    );
}

#[test]
fn long_and_deep_pages_are_laid_out_on_several_threads() {
    // More than `LONG_PAGE`, with text as deep as documents can be.
    let deep = format!("{}deep{}", "<span>".repeat(500), "</span>".repeat(500));
    let row = format!("<p>{deep}</p>");
    let html = format!(
        "<body style='margin:0'>{}",
        row.repeat(LONG_PAGE / row.len() + 1)
    );
    let shot = screenshot(&html, None, &Offline, &RenderOptions::default()).unwrap();
    let (w, _, rgb) = decode(&shot.png);
    assert!((0..60).any(|x| (0..60).any(|y| pixel(&rgb, w, x, y)[0] < 100)));

    let mut live = LiveLayout::new(None, &RenderOptions::default());
    assert!(
        live.ask(Duration::from_secs(5), |_| panic!("on purpose"))
            .is_none_or(|()| false)
    );
    assert!(live.ask(Duration::from_secs(5), |_| ()).is_none());
}

#[test]
fn table_cells_that_share_a_style_keep_their_places() {
    let html = r#"<!doctype html><style>body{margin:0} table{border-spacing:0} td{padding:0;width:50px} tr{height:50px}
.r{background:rgb(255,0,0)} .g{background:rgb(0,255,0)} .b{background:rgb(0,0,255)}</style>
<table><tr><td class=r><td class=g rowspan=2><td class=r><tr><td class=b><td class=b><tr><td class=g colspan=2><td class=r></table>"#;
    let options = RenderOptions {
        width: 200,
        height: 200,
        ..Default::default()
    };
    let (w, _, rgb) = decode(&screenshot(html, None, &Offline, &options).unwrap().png);
    let (r, g, b) = ([255, 0, 0], [0, 255, 0], [0, 0, 255]);
    let rows = [[r, g, r], [b, g, b], [g, g, r]];
    for (y, row) in (25..).step_by(50).zip(rows) {
        let seen = [25, 75, 125].map(|x| pixel(&rgb, w, x, y));
        assert_eq!(seen, row, "row at {y}");
    }
}
