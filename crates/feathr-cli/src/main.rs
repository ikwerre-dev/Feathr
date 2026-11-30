//! `feathr`: the command-line interface.

use std::io::{self, BufRead, Write};
use std::net::SocketAddr;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use clap::{Args, Parser, Subcommand};
use feathr::{
    Browser, BrowserConfig, Extract, FetchConfig, RenderOptions, ScreenshotOptions, Wait,
};

// mimalloc: faster multi-threaded allocation and lower fragmentation than
// the system allocator for many short-lived pages.
#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

#[derive(Parser)]
#[command(
    name = "feathr",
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
    /// Render a page to PNG (runs its JavaScript first).
    Screenshot {
        /// URL to render.
        url: String,
        /// Output file.
        #[arg(short, long, default_value = "screenshot.png")]
        output: std::path::PathBuf,
        /// Capture the whole page, not just the viewport.
        #[arg(long)]
        full_page: bool,
        /// Viewport width in CSS pixels.
        #[arg(long, default_value_t = 1280)]
        width: u32,
        /// Viewport height in CSS pixels.
        #[arg(long, default_value_t = 800)]
        height: u32,
        /// Device pixel ratio, e.g. 2 for retina.
        #[arg(long, default_value_t = 1.0)]
        scale: f32,
        /// Don't run page JavaScript.
        #[arg(long)]
        no_js: bool,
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
    /// Don't run page JavaScript.
    #[arg(long)]
    no_js: bool,
}

#[derive(Args)]
struct NetArgs {
    /// Per-request timeout in seconds.
    #[arg(long, default_value_t = 30)]
    timeout: u64,
    /// User-Agent header.
    #[arg(long)]
    user_agent: Option<String>,
    /// Disable the HTTP, page and screenshot caches.
    #[arg(long)]
    no_cache: bool,
}

impl From<ExtractArgs> for Extract {
    fn from(a: ExtractArgs) -> Self {
        Self {
            selectors: a.selectors,
            links: a.links,
            text: a.text,
            js: a.no_js.then_some(false),
            wait: Wait::default(),
        }
    }
}

/// `long_lived` is true for `serve`: only a process that sees the same pages
/// again benefits from the page and screenshot caches. One-shot commands keep
/// just the HTTP cache, which still dedupes shared scripts and stylesheets.
fn browser(net: &NetArgs, concurrency: usize, long_lived: bool) -> Result<Browser> {
    let mut fetch = FetchConfig {
        timeout: Duration::from_secs(net.timeout),
        ..Default::default()
    };
    if let Some(ua) = &net.user_agent {
        fetch.user_agent = ua.clone();
    }
    let mut config = BrowserConfig {
        max_concurrency: concurrency,
        ..Default::default()
    };
    if net.no_cache {
        fetch.cache_bytes = 0;
    }
    if net.no_cache || !long_lived {
        config.page_cache_bytes = 0;
        config.screenshot_cache_bytes = 0;
    }
    config.fetch = fetch;
    Ok(Browser::new(config)?)
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    // Logging is only set up when it can produce output: `serve` logs at
    // info by default, other commands only when FEATHR_LOG is set. Building
    // the filter costs startup time a one-shot command shouldn't pay.
    let log_filter = std::env::var("FEATHR_LOG")
        .ok()
        .or_else(|| matches!(cli.command, Command::Serve { .. }).then(|| "info".to_owned()));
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
        Command::Screenshot {
            url,
            output,
            full_page,
            width,
            height,
            scale,
            no_js,
            net,
        } => {
            let rt = tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()?;
            let browser = browser(&net, 1, false)?;
            let options = ScreenshotOptions {
                render: RenderOptions {
                    width,
                    height,
                    full_page,
                    scale,
                    ..Default::default()
                },
                js: no_js.then_some(false),
                wait: Wait::default(),
            };
            let shot = rt.block_on(browser.screenshot(&url, &options))?;
            std::fs::write(&output, &shot.png)
                .with_context(|| format!("writing {}", output.display()))?;
            let mut out = io::stdout().lock();
            serde_json::to_writer(
                &mut out,
                &serde_json::json!({ "output": output, "screenshot": shot }),
            )?;
            writeln!(out)?;
        }
        Command::Serve {
            addr,
            net,
            concurrency,
        } => {
            let rt = tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()?;
            rt.block_on(feathr_server::serve(
                addr,
                browser(&net, concurrency, true)?,
            ))
            .with_context(|| format!("serving on {addr}"))?;
        }
    }
    Ok(())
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
