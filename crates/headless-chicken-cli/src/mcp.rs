//! `headless-chicken mcp`: a Model Context Protocol server on stdin/stdout.
//!
//! An AI agent (Claude, Cursor, …) gets browser tools — open, click, type,
//! snapshot, screenshot, … — backed by one live Headless Chicken session. Messages
//! are newline-delimited JSON-RPC 2.0; stdout carries nothing else.

use std::io::{self, BufRead, Write};

use anyhow::Result;
use base64::Engine;
use headless_chicken::{Browser, Session, Step, StepResult};
use serde_json::{Value, json};

const PROTOCOL_VERSION: &str = "2025-06-18";

/// Each tool maps to a session step: the tool's arguments plus its action.
struct Tool {
    name: &'static str,
    action: &'static str,
    description: &'static str,
    schema: fn() -> Value,
}

fn selector() -> Value {
    json!({
        "type": "string",
        "description": "CSS selector, or text=… to find a link, button or field by its visible text or label"
    })
}

fn wait_props() -> Value {
    json!({
        "wait_for": { "type": "string", "description": "Keep the page running until this CSS selector exists (stops as soon as it does)" },
        "wait_until": { "type": "string", "enum": ["load", "idle"], "description": "load: stop after the load event; idle (default): also run timers until the page settles" },
        "wait_ms": { "type": "integer", "description": "Virtual time the page's timers may cover, in ms (default 10000)" }
    })
}

fn object(properties: Value, required: &[&str]) -> Value {
    json!({ "type": "object", "properties": properties, "required": required })
}

const TOOLS: &[Tool] = &[
    Tool {
        name: "browser_open",
        action: "goto",
        description: "Open a URL and run its JavaScript. Returns the title and the page's interactive elements with selectors.",
        schema: || {
            let mut props = wait_props();
            props["url"] = json!({ "type": "string", "description": "Absolute URL" });
            object(props, &["url"])
        },
    },
    Tool {
        name: "browser_click",
        action: "click",
        description: "Click an element: runs its handlers, follows links, submits forms, toggles checkboxes.",
        schema: || object(json!({ "selector": selector() }), &["selector"]),
    },
    Tool {
        name: "browser_type",
        action: "fill",
        description: "Replace a field's value by typing into it, key by key (frameworks see real input events). End the text with \\n to press Enter.",
        schema: || {
            object(
                json!({ "selector": selector(), "text": { "type": "string" } }),
                &["selector", "text"],
            )
        },
    },
    Tool {
        name: "browser_select",
        action: "select",
        description: "Choose an option in a <select> by value or visible text.",
        schema: || {
            object(
                json!({ "selector": selector(), "value": { "type": "string" } }),
                &["selector", "value"],
            )
        },
    },
    Tool {
        name: "browser_check",
        action: "check",
        description: "Make sure a checkbox or radio button is checked.",
        schema: || object(json!({ "selector": selector() }), &["selector"]),
    },
    Tool {
        name: "browser_press",
        action: "press",
        description: "Press a key (Enter, Escape, ArrowDown, Tab, …) on an element or the focused one.",
        schema: || {
            object(
                json!({ "key": { "type": "string" }, "selector": selector() }),
                &["key"],
            )
        },
    },
    Tool {
        name: "browser_hover",
        action: "hover",
        description: "Move the pointer over an element (opens hover menus).",
        schema: || object(json!({ "selector": selector() }), &["selector"]),
    },
    Tool {
        name: "browser_wait",
        action: "wait",
        description: "Keep the page running until a selector appears or for some virtual time.",
        schema: || object(wait_props(), &[]),
    },
    Tool {
        name: "browser_snapshot",
        action: "snapshot",
        description: "List the page's links, buttons and fields, each with a selector to use in other tools.",
        schema: || object(json!({}), &[]),
    },
    Tool {
        name: "browser_extract",
        action: "extract",
        description: "Read data from the page: Markdown (best for reading an article), visible text, elements matching CSS selectors, all links, tables, metadata and/or HTML.",
        schema: || {
            object(
                json!({
                    "selectors": { "type": "array", "items": { "type": "string" } },
                    "links": { "type": "boolean" },
                    "text": { "type": "boolean" },
                    "markdown": { "type": "boolean" },
                    "tables": { "type": "boolean" },
                    "metadata": { "type": "boolean" },
                    "html": { "type": "boolean" }
                }),
                &[],
            )
        },
    },
    Tool {
        name: "browser_screenshot",
        action: "screenshot",
        description: "Render the page to an image.",
        schema: || {
            object(
                json!({
                    "width": { "type": "integer", "description": "Viewport width in CSS px (default 1280)" },
                    "height": { "type": "integer", "description": "Viewport height in CSS px (default 800)" },
                    "scale": { "type": "number", "description": "Device pixels per CSS px, 0.25 to 4 (default 1); 2 is sharper" },
                    "zoom": { "type": "number", "description": "Page zoom, 0.25 to 4 (default 1)" },
                    "mobile": { "type": "boolean", "description": "Phone size, 390x844 at scale 2 unless given" },
                    "full_page": { "type": "boolean", "description": "Capture the whole page" },
                    "format": { "enum": ["png", "jpeg"], "description": "Kind of image (default png); jpeg is smaller" },
                    "quality": { "type": "integer", "description": "JPEG quality, 1 to 100 (default 80)" }
                }),
                &[],
            )
        },
    },
    Tool {
        name: "browser_eval",
        action: "eval",
        description: "Run JavaScript in the page and return its value as JSON (promises are awaited).",
        schema: || object(json!({ "script": { "type": "string" } }), &["script"]),
    },
    Tool {
        name: "browser_back",
        action: "back",
        description: "Go back to the previous page.",
        schema: || object(json!({}), &[]),
    },
];

/// Serves MCP until stdin closes.
pub fn serve(browser: &Browser, rt: &tokio::runtime::Runtime) -> Result<()> {
    let mut session: Option<Session> = None;
    let stdin = io::stdin();
    let mut out = io::stdout().lock();
    for line in stdin.lock().lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let reply = match serde_json::from_str::<Value>(&line) {
            Ok(message) => handle(&message, browser, rt, &mut session),
            Err(err) => Some(error(&Value::Null, -32700, &format!("parse error: {err}"))),
        };
        if let Some(reply) = reply {
            serde_json::to_writer(&mut out, &reply)?;
            writeln!(out)?;
            out.flush()?;
        }
    }
    Ok(())
}

fn handle(
    message: &Value,
    browser: &Browser,
    rt: &tokio::runtime::Runtime,
    session: &mut Option<Session>,
) -> Option<Value> {
    let id = message.get("id")?.clone();
    let method = message["method"].as_str().unwrap_or("");
    let params = &message["params"];
    let result = match method {
        "initialize" => json!({
            "protocolVersion": params["protocolVersion"].as_str().unwrap_or(PROTOCOL_VERSION),
            "capabilities": { "tools": {} },
            "serverInfo": { "name": "headless-chicken", "version": env!("CARGO_PKG_VERSION") },
            "instructions": "A fast headless browser. Start with browser_open, use the selectors it lists (or text=Label) with browser_click and browser_type, and browser_screenshot to see the page."
        }),
        "ping" => json!({}),
        "tools/list" => json!({
            "tools": TOOLS.iter().map(|t| json!({
                "name": t.name,
                "description": t.description,
                "inputSchema": (t.schema)(),
            })).collect::<Vec<_>>()
        }),
        "tools/call" => call_tool(params, browser, rt, session),
        _ => return Some(error(&id, -32601, &format!("method `{method}` not found"))),
    };
    Some(json!({ "jsonrpc": "2.0", "id": id, "result": result }))
}

fn error(id: &Value, code: i64, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

fn tool_error(message: &str) -> Value {
    json!({ "content": [{ "type": "text", "text": message }], "isError": true })
}

fn call_tool(
    params: &Value,
    browser: &Browser,
    rt: &tokio::runtime::Runtime,
    session: &mut Option<Session>,
) -> Value {
    let name = params["name"].as_str().unwrap_or("");
    let Some(tool) = TOOLS.iter().find(|t| t.name == name) else {
        return tool_error(&format!("unknown tool `{name}`"));
    };
    let mut args = match &params["arguments"] {
        Value::Object(map) => Value::Object(map.clone()),
        _ => json!({}),
    };
    args["action"] = json!(tool.action);
    let step: Step = match serde_json::from_value(args) {
        Ok(step) => step,
        Err(err) => return tool_error(&format!("invalid arguments: {err}")),
    };
    let session = match session {
        Some(s) => s.clone(),
        None => match rt.block_on(async { browser.session() }) {
            Ok(s) => session.insert(s).clone(),
            Err(err) => return tool_error(&err.to_string()),
        },
    };
    let mut result = rt.block_on(session.step(step));
    // After landing on a page, show the agent what it can do there.
    if result.ok && result.navigated && result.elements.is_none() {
        let snapshot = rt.block_on(session.step(Step::Snapshot));
        result.elements = snapshot.elements;
    }
    render(result)
}

fn render(mut result: StepResult) -> Value {
    let mut content = Vec::new();
    if let Some(png) = result.png.take() {
        content.push(json!({
            "type": "image",
            "mimeType": if png.starts_with(&[0xFF, 0xD8]) { "image/jpeg" } else { "image/png" },
            "data": base64::engine::general_purpose::STANDARD.encode(png),
        }));
    }
    let elements = result.elements.take();
    let is_error = !result.ok;
    let summary = serde_json::to_string_pretty(&result).unwrap_or_default();
    let mut text = summary;
    if let Some(elements) = elements {
        text.push_str("\n\nInteractive elements (role \"text\" → selector):\n");
        for e in elements {
            let mut line = format!("- {} {:?} → {}", e.role, e.text, e.selector);
            if let Some(href) = e.href {
                line.push_str(&format!("  ({href})"));
            }
            text.push_str(&line);
            text.push('\n');
        }
    }
    content.push(json!({ "type": "text", "text": text }));
    json!({ "content": content, "isError": is_error })
}
