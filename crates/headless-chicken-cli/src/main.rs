//! `headless-chicken`: the command-line interface.

mod mcp;

use std::io::{self, BufRead, Write};
use std::net::{IpAddr, SocketAddr};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use clap::{Args, Parser, Subcommand, ValueEnum};
use headless_chicken::{
    Browser, BrowserConfig, Extract, FetchConfig, Format, PageReport, Paper, PdfOptions,
    PdfRequest, RenderOptions, ScreenshotOptions, Step, StreamOptions, Wait, WaitUntil,
};

// mimalloc: faster multi-threaded allocation and lower fragmentation than
// the system allocator for many short-lived pages.
#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

#[derive(Parser)]
#[command(
    name = "headless-chicken",
    version,
    about = "A feather-light, blazing-fast headless browser."
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Open one page and print a JSON report.
    Open {
        /// URL to open.
        url: String,
        #[command(flatten)]
        extract: ExtractArgs,
        #[command(flatten)]
        net: NetArgs,
        /// Print compact JSON on one line.
        #[arg(long)]
        compact: bool,
    },
    /// Open many pages concurrently; prints one JSON report per line.
    Batch {
        /// File with one URL per line, or `-` for stdin.
        file: String,
        #[command(flatten)]
        extract: ExtractArgs,
        #[command(flatten)]
        net: NetArgs,
        /// Maximum pages in flight at once.
        #[arg(short = 'j', long, default_value_t = 64)]
        concurrency: usize,
    },
    /// Print a page's HTML as it is after its scripts ran.
    Html(ReadArgs),
    /// Print a page as Markdown: headings, lists, links, tables, code.
    Markdown(ReadArgs),
    /// Print a page's visible text.
    Text(ReadArgs),
    /// Print the address of every link, one per line.
    Links(ReadArgs),
    /// Run JavaScript in a page and print its value as JSON (promises are
    /// awaited).
    Eval {
        /// URL to open.
        url: String,
        /// The script, or `@file.js`, or `-` for stdin.
        script: String,
        #[command(flatten)]
        wait: WaitArgs,
        #[command(flatten)]
        net: NetArgs,
    },
    /// Save a page as a PDF document, with text that can be selected.
    Pdf {
        /// URL to save.
        url: String,
        /// Output file.
        #[arg(short, long, default_value = "page.pdf")]
        output: std::path::PathBuf,
        /// Paper size.
        #[arg(long, value_enum, default_value_t = PaperArg::A4)]
        paper: PaperArg,
        /// Turn the paper on its side.
        #[arg(long)]
        landscape: bool,
        /// Empty space around the page, in millimetres.
        #[arg(long, default_value_t = 10.0)]
        margin: f64,
        /// Lay the page out for a window this wide, in CSS pixels, and scale
        /// it to fit [default: what fits the paper at full size].
        #[arg(long)]
        width: Option<u32>,
        /// Don't run page JavaScript.
        #[arg(long)]
        no_js: bool,
        #[command(flatten)]
        wait: WaitArgs,
        #[command(flatten)]
        net: NetArgs,
    },
    /// Render a page to a PNG or JPEG picture (runs its JavaScript first).
    Screenshot {
        /// URL to render.
        url: String,
        /// Output file. One that ends in .jpg or .jpeg becomes a JPEG.
        #[arg(short, long, default_value = "screenshot.png")]
        output: std::path::PathBuf,
        /// JPEG quality, 1 to 100.
        #[arg(long, default_value_t = 80)]
        quality: u8,
        /// Capture the whole page, not just the viewport.
        #[arg(long)]
        full_page: bool,
        #[command(flatten)]
        size: SizeArgs,
        /// Don't run page JavaScript.
        #[arg(long)]
        no_js: bool,
        #[command(flatten)]
        wait: WaitArgs,
        #[command(flatten)]
        net: NetArgs,
    },
    /// Watch a page live: keep it running and save a PNG each time it changes.
    ///
    /// Prints one line of JSON per frame.
    Stream {
        /// URL to watch.
        url: String,
        /// Seconds between frames.
        #[arg(short, long, default_value_t = 1.0)]
        interval: f64,
        /// Seconds to watch for.
        #[arg(short, long, default_value_t = 60.0)]
        duration: f64,
        /// Directory for the frames.
        #[arg(short, long, default_value = "frames")]
        out_dir: std::path::PathBuf,
        #[command(flatten)]
        size: SizeArgs,
        #[command(flatten)]
        net: NetArgs,
    },
    /// Open a page and drive it: click, type, wait, screenshot, extract.
    ///
    /// STEPS is a JSON array of steps, `@file.json`, or `-` for stdin, e.g.
    /// '[{"action":"fill","selector":"#q","text":"shoes"},
    ///   {"action":"press","key":"Enter"},
    ///   {"action":"screenshot","path":"results.png"}]'
    Run {
        /// URL to open first.
        url: String,
        /// The steps (JSON array, `@file` or `-`).
        steps: String,
        /// Directory for screenshots that don't name a `path`.
        #[arg(long, default_value = ".")]
        out_dir: std::path::PathBuf,
        #[command(flatten)]
        wait: WaitArgs,
        #[command(flatten)]
        net: NetArgs,
        /// Print compact JSON on one line.
        #[arg(long)]
        compact: bool,
    },
    /// Serve browser tools to an AI agent over MCP (stdin/stdout).
    ///
    /// Add it to an agent, e.g. `claude mcp add headless-chicken -- headless-chicken mcp`.
    Mcp {
        #[command(flatten)]
        net: NetArgs,
    },
    /// Serve the Chrome DevTools Protocol, for Puppeteer and Playwright.
    ///
    /// Connect with `puppeteer.connect({ browserURL: "http://127.0.0.1:9222" })`
    /// or `chromium.connectOverCDP("http://127.0.0.1:9222")`.
    Cdp {
        /// Port to listen on.
        #[arg(short, long, default_value_t = 9222)]
        port: u16,
        /// Address to listen on. Whoever can reach it controls the browser,
        /// so keep it on localhost or set a token.
        #[arg(long, default_value = "127.0.0.1")]
        host: IpAddr,
        /// Require this token, as `?token=` or `Authorization: Bearer`.
        #[arg(long, env = "HEADLESS_CHICKEN_CDP_TOKEN", hide_env_values = true)]
        token: Option<String>,
        /// Let web pages of this origin connect (repeatable, `*` for any).
        #[arg(long = "allow-origin", value_name = "ORIGIN")]
        allow_origins: Vec<String>,
        /// Let clients on other machines choose files of this one for
        /// uploads.
        #[arg(long)]
        allow_files: bool,
        /// Maximum pages open at once.
        #[arg(long, default_value_t = 64)]
        max_pages: usize,
        /// Seconds that pages stay after the client that opened them left.
        #[arg(long, default_value_t = 60, value_name = "SECONDS")]
        keep: u64,
        #[command(flatten)]
        net: NetArgs,
    },
    /// Serve the JSON HTTP API.
    Serve {
        /// Address to listen on. Keep it on localhost unless you know why.
        #[arg(long, default_value = "127.0.0.1:7070")]
        addr: SocketAddr,
        #[command(flatten)]
        net: NetArgs,
        /// Maximum pages in flight at once.
        #[arg(short = 'j', long, default_value_t = 64)]
        concurrency: usize,
        /// Requests each client address may make per minute (default: no
        /// limit). A batch counts once per URL, a live view as five, a run
        /// once more for every ten steps. For servers open to strangers: also
        /// limits each to 3 sessions and keeps their plans apart.
        #[arg(long, value_name = "N")]
        rate_limit: Option<u32>,
        /// Seconds of live view each client address gets per day (default: no
        /// limit).
        #[arg(long, value_name = "SECONDS")]
        live_per_day: Option<u32>,
        /// Tell clients apart by the last X-Forwarded-For entry. Only when
        /// the server is reachable solely through a proxy that sets it.
        #[arg(long)]
        trust_proxy: bool,
        /// Tell clients apart by this header, for hosts that set one
        /// themselves (e.g. X-Pxxl-Client-IP). Same caveat as --trust-proxy.
        #[arg(long, value_name = "NAME")]
        client_ip_header: Option<String>,
        /// Also serve the website in this directory, with the API under /api.
        #[arg(long, value_name = "DIR")]
        web_dir: Option<std::path::PathBuf>,
        /// Only answer requests that send this as `Authorization: Bearer …`.
        /// The variable HEADLESS_CHICKEN_TOKEN does the same without showing
        /// it in the list of running programs.
        #[arg(long)]
        token: Option<String>,
    },
}

#[derive(Args)]
struct ExtractArgs {
    /// CSS selector to extract (repeatable).
    #[arg(short, long = "select")]
    selectors: Vec<String>,
    /// Include all links.
    #[arg(long)]
    links: bool,
    /// Include the visible text.
    #[arg(long)]
    text: bool,
    /// Include the HTML as it is after the page's scripts ran.
    #[arg(long)]
    html: bool,
    /// Include the page as Markdown.
    #[arg(long)]
    markdown: bool,
    /// Include every table as rows of text.
    #[arg(long)]
    tables: bool,
    /// Include what the page says about itself: description, social media
    /// cards, icons, structured data.
    #[arg(long)]
    metadata: bool,
    /// Don't run page JavaScript.
    #[arg(long)]
    no_js: bool,
    #[command(flatten)]
    wait: WaitArgs,
}

/// For commands that print one thing about a page.
#[derive(Args)]
struct ReadArgs {
    /// URL to open.
    url: String,
    /// Write to this file instead of printing.
    #[arg(short, long)]
    output: Option<std::path::PathBuf>,
    /// Don't run page JavaScript.
    #[arg(long)]
    no_js: bool,
    #[command(flatten)]
    wait: WaitArgs,
    #[command(flatten)]
    net: NetArgs,
}

#[derive(Clone, Copy, ValueEnum)]
enum PaperArg {
    A3,
    A4,
    A5,
    Letter,
    Legal,
}

/// The size of the picture and of the page in it.
#[derive(clap::Args)]
struct SizeArgs {
    /// Take the picture as a phone: 390 by 844 at scale 2 unless given,
    /// a touch screen and a mobile user agent.
    #[arg(long)]
    mobile: bool,
    /// Viewport width in CSS pixels [default: 1280].
    #[arg(long)]
    width: Option<u32>,
    /// Viewport height in CSS pixels [default: 800].
    #[arg(long)]
    height: Option<u32>,
    /// Device pixels per CSS pixel, 0.25 to 4; 2 gives a sharper picture with
    /// twice the width and height [default: 1].
    #[arg(long)]
    scale: Option<f32>,
    /// Page zoom, 0.25 to 4; 1.5 makes everything on the page 150% as big in
    /// a picture of the same size.
    #[arg(long, default_value_t = 1.0)]
    zoom: f32,
}

impl From<SizeArgs> for RenderOptions {
    fn from(args: SizeArgs) -> Self {
        let base = if args.mobile {
            Self::phone()
        } else {
            Self::default()
        };
        Self {
            width: args.width.unwrap_or(base.width),
            height: args.height.unwrap_or(base.height),
            scale: args.scale.unwrap_or(base.scale),
            zoom: args.zoom,
            ..base
        }
    }
}

#[derive(Args)]
struct WaitArgs {
    /// Keep the page running until this CSS selector matches (stops as
    /// soon as it does).
    #[arg(long, value_name = "SELECTOR")]
    wait_for: Option<String>,
    /// `load` stops right after the load event (fastest); `idle` also runs
    /// timers until the page settles.
    #[arg(long, value_enum, default_value_t = WaitUntilArg::Idle)]
    wait_until: WaitUntilArg,
    /// Virtual time timers may cover, in milliseconds (default 10000).
    #[arg(long, value_name = "MS")]
    wait_ms: Option<u64>,
}

#[derive(Clone, Copy, ValueEnum)]
enum WaitUntilArg {
    Load,
    Idle,
}

impl From<WaitArgs> for Wait {
    fn from(a: WaitArgs) -> Self {
        Self {
            wait_until: match a.wait_until {
                WaitUntilArg::Load => WaitUntil::Load,
                WaitUntilArg::Idle => WaitUntil::Idle,
            },
            wait_for: a.wait_for,
            wait_ms: a.wait_ms,
        }
    }
}

#[derive(Args)]
struct NetArgs {
    /// Per-request timeout in seconds.
    #[arg(long, default_value_t = 30)]
    timeout: u64,
    /// User-Agent header.
    #[arg(long)]
    user_agent: Option<String>,
    /// Disable the HTTP, script, page and screenshot caches.
    #[arg(long)]
    no_cache: bool,
    /// Refuse addresses that are not on the public internet (localhost, the
    /// local network, cloud metadata). Use it when others choose the URLs.
    #[arg(long)]
    block_private: bool,
    /// Skip files from well-known ad and tracking hosts, so pages that use
    /// them load faster.
    #[arg(long)]
    block_trackers: bool,
    /// Send requests through this proxy: http://, https:// or socks5://,
    /// with name:password@ if it asks for one.
    #[arg(long, value_name = "URL")]
    proxy: Option<String>,
    /// Hosts to reach without the proxy, separated by commas; their
    /// subdomains too.
    #[arg(long, value_name = "HOSTS", default_value = "")]
    no_proxy: String,
}

impl From<ExtractArgs> for Extract {
    fn from(a: ExtractArgs) -> Self {
        Self {
            selectors: a.selectors,
            links: a.links,
            text: a.text,
            html: a.html,
            markdown: a.markdown,
            tables: a.tables,
            metadata: a.metadata,
            js: a.no_js.then_some(false),
            block_trackers: None,
            wait: a.wait.into(),
        }
    }
}

/// `long_lived` is true for `serve`: only a process that sees the same pages
/// again benefits from the page and screenshot caches. One-shot commands keep
/// just the HTTP cache and the compiled scripts, which pages of a batch share.
fn browser(net: &NetArgs, concurrency: usize, long_lived: bool) -> Result<Browser> {
    let mut fetch = FetchConfig {
        timeout: Duration::from_secs(net.timeout),
        block_private: net.block_private,
        proxy: net.proxy.clone(),
        no_proxy: net.no_proxy.clone(),
        ..Default::default()
    };
    if let Some(ua) = &net.user_agent {
        fetch.user_agent = ua.clone();
    }
    let mut config = BrowserConfig {
        max_concurrency: concurrency,
        block_trackers: net.block_trackers,
        ..Default::default()
    };
    if net.no_cache {
        fetch.cache_bytes = 0;
        config.script_cache_bytes = 0;
    }
    if net.no_cache || !long_lived {
        config.page_cache_bytes = 0;
        config.screenshot_cache_bytes = 0;
    }
    config.fetch = fetch;
    Ok(Browser::new(config)?)
}

/// Opens a page and prints what `take` makes of its report.
fn read(
    args: ReadArgs,
    wanted: Extract,
    take: impl FnOnce(PageReport) -> Option<String>,
) -> Result<()> {
    let extract = Extract {
        js: args.no_js.then_some(false),
        wait: args.wait.into(),
        ..wanted
    };
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let report = rt.block_on(browser(&args.net, 1, false)?.report(&args.url, &extract))?;
    rt.shutdown_background();
    let mut text = take(report).unwrap_or_default();
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    match args.output {
        Some(path) => {
            std::fs::write(&path, text).with_context(|| format!("writing {}", path.display()))?
        }
        None => io::stdout().lock().write_all(text.as_bytes())?,
    }
    Ok(())
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    // Logging is only set up when it can produce output: servers log at
    // info by default, other commands only when HEADLESS_CHICKEN_LOG is set. Building
    // the filter costs startup time a one-shot command shouldn't pay.
    let log_filter = std::env::var("HEADLESS_CHICKEN_LOG").ok().or_else(|| {
        let serves = matches!(cli.command, Command::Serve { .. } | Command::Cdp { .. });
        serves.then(|| "info".to_owned())
    });
    if let Some(filter) = log_filter {
        tracing_subscriber::fmt()
            .with_env_filter(tracing_subscriber::EnvFilter::new(filter))
            .with_writer(io::stderr)
            .init();
    }

    match cli.command {
        Command::Open {
            url,
            extract,
            net,
            compact,
        } => {
            // A single page needs no thread pool: the current-thread runtime
            // starts faster and uses less memory.
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()?;
            let browser = browser(&net, 1, false)?;
            let report = rt.block_on(browser.report(&url, &extract.into()))?;
            // The page's interpreter may still be taken apart; the end of
            // the program does that faster.
            rt.shutdown_background();
            let mut out = io::stdout().lock();
            if compact {
                serde_json::to_writer(&mut out, &report)?;
            } else {
                serde_json::to_writer_pretty(&mut out, &report)?;
            }
            writeln!(out)?;
        }
        Command::Batch {
            file,
            extract,
            net,
            concurrency,
        } => {
            let urls = read_urls(&file)?;
            if urls.is_empty() {
                bail!("no URLs in {file}");
            }
            let rt = tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()?;
            let results = rt.block_on(
                browser(&net, concurrency, false)?.report_many(urls.clone(), extract.into()),
            );
            rt.shutdown_background();
            let mut out = io::BufWriter::new(io::stdout().lock());
            let mut failed = 0usize;
            for (url, result) in urls.iter().zip(results) {
                match result {
                    Ok(report) => serde_json::to_writer(&mut out, &report)?,
                    Err(err) => {
                        failed += 1;
                        let line = serde_json::json!({
                            "url": url,
                            "error": { "code": err.code(), "message": err.to_string() },
                        });
                        serde_json::to_writer(&mut out, &line)?;
                    }
                }
                writeln!(out)?;
            }
            out.flush()?;
            if failed > 0 {
                std::process::exit(2);
            }
        }
        Command::Html(args) => {
            let html = Extract {
                html: true,
                ..Default::default()
            };
            read(args, html, |report| report.html)?;
        }
        Command::Markdown(args) => {
            let markdown = Extract {
                markdown: true,
                ..Default::default()
            };
            read(args, markdown, |report| report.markdown)?;
        }
        Command::Text(args) => {
            let text = Extract {
                text: true,
                ..Default::default()
            };
            read(args, text, |report| report.text)?;
        }
        Command::Links(args) => {
            let links = Extract {
                links: true,
                ..Default::default()
            };
            read(args, links, |report| {
                let links = report.links.unwrap_or_default();
                Some(links.into_iter().map(|link| link.href + "\n").collect())
            })?;
        }
        Command::Eval {
            url,
            script,
            wait,
            net,
        } => {
            let script = match script.strip_prefix('@') {
                Some(path) => {
                    std::fs::read_to_string(path).with_context(|| format!("reading {path}"))?
                }
                None if script == "-" => io::read_to_string(io::stdin())?,
                None => script,
            };
            let rt = tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()?;
            let browser = browser(&net, 1, false)?;
            let steps = vec![Step::Eval { script }];
            let report = rt.block_on(browser.run(&url, &wait.into(), steps))?;
            for step in &report.steps {
                if let Some(error) = &step.error {
                    bail!("{}", error.message);
                }
            }
            let value = report.steps.into_iter().next_back().and_then(|s| s.value);
            let mut out = io::stdout().lock();
            serde_json::to_writer_pretty(&mut out, &value)?;
            writeln!(out)?;
        }
        Command::Pdf {
            url,
            output,
            paper,
            landscape,
            margin,
            width,
            no_js,
            wait,
            net,
        } => {
            let rt = tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()?;
            let request = PdfRequest {
                render: PdfOptions {
                    paper: match paper {
                        PaperArg::A3 => Paper::A3,
                        PaperArg::A4 => Paper::A4,
                        PaperArg::A5 => Paper::A5,
                        PaperArg::Letter => Paper::Letter,
                        PaperArg::Legal => Paper::Legal,
                    },
                    landscape,
                    margin,
                    width,
                    ..Default::default()
                },
                js: no_js.then_some(false),
                block_trackers: None,
                wait: wait.into(),
            };
            let made = rt.block_on(browser(&net, 1, false)?.pdf(&url, &request))?;
            rt.shutdown_background();
            std::fs::write(&output, &made.pdf)
                .with_context(|| format!("writing {}", output.display()))?;
            let mut out = io::stdout().lock();
            serde_json::to_writer(
                &mut out,
                &serde_json::json!({ "output": output, "pdf": made }),
            )?;
            writeln!(out)?;
        }
        Command::Screenshot {
            url,
            output,
            quality,
            full_page,
            size,
            no_js,
            wait,
            net,
        } => {
            let rt = tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()?;
            let browser = browser(&net, 1, false)?;
            let options = ScreenshotOptions {
                render: RenderOptions {
                    full_page,
                    format: match output.extension() {
                        Some(e) if e.eq_ignore_ascii_case("jpg") => Format::Jpeg,
                        Some(e) if e.eq_ignore_ascii_case("jpeg") => Format::Jpeg,
                        _ => Format::Png,
                    },
                    quality,
                    ..size.into()
                },
                js: no_js.then_some(false),
                block_trackers: None,
                wait: wait.into(),
            };
            let shot = rt.block_on(browser.screenshot(&url, &options))?;
            rt.shutdown_background();
            std::fs::write(&output, &shot.png)
                .with_context(|| format!("writing {}", output.display()))?;
            let mut out = io::stdout().lock();
            serde_json::to_writer(
                &mut out,
                &serde_json::json!({ "output": output, "screenshot": shot }),
            )?;
            writeln!(out)?;
        }
        Command::Stream {
            url,
            interval,
            duration,
            out_dir,
            size,
            net,
        } => {
            let rt = tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()?;
            let browser = browser(&net, 1, false)?;
            let options = StreamOptions {
                interval_ms: (interval * 1000.0) as u64,
                duration_ms: (duration * 1000.0) as u64,
                render: size.into(),
                block_trackers: None,
            };
            rt.block_on(async {
                let mut stream = browser.stream(&url, &options).await?;
                std::fs::create_dir_all(&out_dir)
                    .with_context(|| format!("creating {}", out_dir.display()))?;
                while let Some(frame) = stream.next().await {
                    let frame = frame?;
                    let mut json = serde_json::to_value(&frame)?;
                    if frame.changed {
                        let path = out_dir.join(format!("frame-{:04}.png", frame.number));
                        std::fs::write(&path, &frame.png)
                            .with_context(|| format!("writing {}", path.display()))?;
                        json["path"] = serde_json::json!(path);
                    }
                    writeln!(io::stdout(), "{json}")?;
                }
                anyhow::Ok(())
            })?;
        }
        Command::Run {
            url,
            steps,
            out_dir,
            wait,
            net,
            compact,
        } => {
            let steps = read_steps(&steps)?;
            let rt = tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()?;
            let browser = browser(&net, 1, false)?;
            let mut report = rt.block_on(browser.run(&url, &wait.into(), steps.clone()))?;
            // Write screenshots and say where each one went.
            let mut saved = Vec::new();
            for (index, result) in report.steps.iter_mut().enumerate() {
                let Some(png) = result.png.take() else {
                    continue;
                };
                let kind = if png.starts_with(&[0xFF, 0xD8]) {
                    "jpg"
                } else {
                    "png"
                };
                // Result 0 is the opening `goto`; step `index` is steps[index - 1].
                let named = index
                    .checked_sub(1)
                    .and_then(|i| steps.get(i))
                    .and_then(|s| match s {
                        Step::Screenshot { path, .. } => path.clone(),
                        _ => None,
                    });
                let path = named.map_or_else(
                    || out_dir.join(format!("step-{index}.{kind}")),
                    std::path::PathBuf::from,
                );
                std::fs::write(&path, png)
                    .with_context(|| format!("writing {}", path.display()))?;
                saved.push((index, path));
            }
            let mut json = serde_json::to_value(&report)?;
            for (index, path) in saved {
                if let Some(shot) = json["steps"][index].get_mut("screenshot") {
                    shot["path"] = serde_json::json!(path);
                }
            }
            let mut out = io::stdout().lock();
            if compact {
                serde_json::to_writer(&mut out, &json)?;
            } else {
                serde_json::to_writer_pretty(&mut out, &json)?;
            }
            writeln!(out)?;
            if !report.ok {
                std::process::exit(2);
            }
        }
        Command::Mcp { net } => {
            let rt = tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()?;
            let browser = browser(&net, 4, true)?;
            mcp::serve(&browser, &rt)?;
        }
        Command::Cdp {
            port,
            host,
            token,
            allow_origins,
            allow_files,
            max_pages,
            keep,
            net,
        } => {
            anyhow::ensure!(token.as_deref() != Some(""), "--token must not be empty");
            let rt = tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()?;
            let addr = SocketAddr::new(host, port);
            let options = headless_chicken_cdp::CdpOptions {
                token,
                allow_origins,
                allow_files,
                max_pages,
                keep: Duration::from_secs(keep),
                ..Default::default()
            };
            let browser = browser(&net, max_pages, true)?;
            rt.block_on(headless_chicken_cdp::serve(addr, browser, options))
                .with_context(|| format!("serving on {addr}"))?;
        }
        Command::Serve {
            addr,
            net,
            concurrency,
            rate_limit,
            live_per_day,
            trust_proxy,
            client_ip_header,
            web_dir,
            token,
        } => {
            let token = token
                .or_else(|| std::env::var("HEADLESS_CHICKEN_TOKEN").ok())
                .filter(|token| !token.is_empty());
            let client_ip_header = client_ip_header
                .map(|name| name.parse().context("--client-ip-header"))
                .transpose()?;
            let rt = tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()?;
            rt.block_on(headless_chicken_server::serve(
                addr,
                browser(&net, concurrency, true)?,
                headless_chicken_server::ServerOptions {
                    rate_limit,
                    live_per_day,
                    trust_proxy,
                    client_ip_header,
                    web_dir,
                    token,
                },
            ))
            .with_context(|| format!("serving on {addr}"))?;
        }
    }
    Ok(())
}

/// Steps from a JSON array, `@file` or `-` (stdin).
fn read_steps(arg: &str) -> Result<Vec<Step>> {
    let text = if arg == "-" {
        io::read_to_string(io::stdin().lock())?
    } else if let Some(file) = arg.strip_prefix('@') {
        std::fs::read_to_string(file).with_context(|| format!("reading {file}"))?
    } else {
        arg.to_owned()
    };
    serde_json::from_str(&text).context("STEPS must be a JSON array of steps")
}

fn read_urls(file: &str) -> Result<Vec<String>> {
    let reader: Box<dyn BufRead> = if file == "-" {
        Box::new(io::stdin().lock())
    } else {
        Box::new(io::BufReader::new(
            std::fs::File::open(file).with_context(|| format!("opening {file}"))?,
        ))
    };
    let mut urls = Vec::new();
    for line in reader.lines() {
        let line = line?;
        let line = line.trim();
        if !line.is_empty() && !line.starts_with('#') {
            urls.push(line.to_owned());
        }
    }
    Ok(urls)
}
