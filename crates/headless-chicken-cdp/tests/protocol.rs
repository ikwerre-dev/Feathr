//! Talks to the server as a client does: over HTTP and WebSockets.

#![allow(clippy::unwrap_used)]

use std::collections::VecDeque;
use std::net::SocketAddr;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use headless_chicken::{Browser, BrowserConfig};
use headless_chicken_cdp::{CdpOptions, router};
use headless_chicken_testkit::FixtureServer;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::{Error, Message};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async};

const SOON: Duration = Duration::from_secs(20);

async fn start(options: CdpOptions) -> SocketAddr {
    let browser = Browser::new(BrowserConfig::default()).unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = router(browser, options);
    tokio::spawn(async move { axum::serve(listener, app).await });
    addr
}

/// The status and body of a plain request.
async fn http(addr: SocketAddr, line: &str, headers: &str) -> (u16, String) {
    let mut stream = TcpStream::connect(addr).await.unwrap();
    let request = format!("{line} HTTP/1.1\r\n{headers}Connection: close\r\n\r\n");
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut answer = String::new();
    stream.read_to_string(&mut answer).await.unwrap();
    let status = answer.split(' ').nth(1).unwrap().parse().unwrap();
    let body = answer.split_once("\r\n\r\n").unwrap().1.to_owned();
    (status, body)
}

struct Client {
    socket: WebSocketStream<MaybeTlsStream<TcpStream>>,
    events: VecDeque<Value>,
    last: i64,
}

impl Client {
    async fn connect(url: &str) -> Self {
        let (socket, _) = connect_async(url).await.unwrap();
        Self {
            socket,
            events: VecDeque::new(),
            last: 0,
        }
    }

    async fn next(&mut self) -> Value {
        loop {
            let message = tokio::time::timeout(SOON, self.socket.next()).await;
            match message.unwrap().unwrap().unwrap() {
                Message::Text(text) => return serde_json::from_str(&text).unwrap(),
                Message::Close(_) => panic!("closed"),
                _ => {}
            }
        }
    }

    /// Sends a command and returns the whole answer.
    async fn raw(&mut self, session: &str, method: &str, params: Value) -> Value {
        self.last += 1;
        let mut command = json!({ "id": self.last, "method": method, "params": params });
        if !session.is_empty() {
            command["sessionId"] = session.into();
        }
        self.socket
            .send(Message::text(command.to_string()))
            .await
            .unwrap();
        loop {
            let message = self.next().await;
            if message["id"] == self.last {
                return message;
            }
            self.events.push_back(message);
        }
    }

    async fn call(&mut self, session: &str, method: &str, params: Value) -> Value {
        let mut answer = self.raw(session, method, params).await;
        assert!(answer["error"].is_null(), "{method}: {answer}");
        answer["result"].take()
    }

    async fn event(&mut self, method: &str) -> Value {
        let at = self.events.iter().position(|e| e["method"] == method);
        if let Some(mut event) = at.and_then(|at| self.events.remove(at)) {
            return event["params"].take();
        }
        loop {
            let mut message = self.next().await;
            if message["method"] == method {
                return message["params"].take();
            }
            self.events.push_back(message);
        }
    }

    /// A new page and a session on it.
    async fn page(&mut self) -> (String, String) {
        let params = json!({ "url": "about:blank" });
        let target = self.call("", "Target.createTarget", params).await;
        let target = target["targetId"].as_str().unwrap().to_owned();
        let params = json!({ "targetId": target, "flatten": true });
        let session = self.call("", "Target.attachToTarget", params).await;
        (target, session["sessionId"].as_str().unwrap().to_owned())
    }

    async fn evaluate(&mut self, session: &str, expression: &str) -> Value {
        let params =
            json!({ "expression": expression, "returnByValue": true, "awaitPromise": true });
        let mut answer = self.call(session, "Runtime.evaluate", params).await;
        assert!(answer["exceptionDetails"].is_null(), "{answer}");
        answer["result"]["value"].take()
    }
}

fn browser_url(addr: SocketAddr) -> String {
    format!("ws://{addr}/devtools/browser")
}

#[tokio::test(flavor = "multi_thread")]
async fn discovery_lists_opens_and_closes_pages() {
    let addr = start(CdpOptions::default()).await;
    let host = format!("Host: {addr}\r\n");
    let (status, body) = http(addr, "GET /json/version/", &host).await;
    assert_eq!(status, 200);
    let version: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(version["Protocol-Version"], "1.3");
    let mut client = Client::connect(version["webSocketDebuggerUrl"].as_str().unwrap()).await;
    client.call("", "Browser.getVersion", json!({})).await;

    assert_eq!(http(addr, "GET /json/new", &host).await.0, 405);
    let (status, body) = http(addr, "PUT /json/new?about:blank", &host).await;
    assert_eq!(status, 200, "{body}");
    let made: Value = serde_json::from_str(&body).unwrap();
    let mut page = Client::connect(made["webSocketDebuggerUrl"].as_str().unwrap()).await;
    assert_eq!(page.evaluate("", "6 * 7").await, 42);
    let id = made["id"].as_str().unwrap();
    let list = http(addr, "GET /json/list", &host).await.1;
    assert!(list.contains(id));
    assert_eq!(
        http(addr, &format!("GET /json/close/{id}"), &host).await.0,
        200
    );
    page.event("Inspector.detached").await;
    assert_eq!(
        http(addr, &format!("GET /json/close/{id}"), &host).await.0,
        404
    );
    assert!(!http(addr, "GET /json/list", &host).await.1.contains(id));
}

#[tokio::test(flavor = "multi_thread")]
async fn web_pages_and_foreign_names_are_refused() {
    let addr = start(CdpOptions {
        allow_origins: vec!["https://tool.example".to_owned()],
        ..CdpOptions::default()
    })
    .await;
    let get = "GET /json/version";
    for headers in [
        "Host: evil.example\r\n".to_owned(),
        format!("Host: evil.example:{}\r\n", addr.port()),
        String::new(),
        format!("Host: {addr}\r\nOrigin: https://evil.example\r\n"),
        format!("Host: {addr}\r\nOrigin: null\r\n"),
        format!("Host: {addr}\r\nSec-Fetch-Site: cross-site\r\n"),
    ] {
        let (status, body) = http(addr, get, &headers).await;
        assert!(status == 403 || status == 400, "{headers} {status}");
        assert!(!body.contains("webSocketDebuggerUrl"));
        assert_ne!(
            http(addr, "PUT /json/new", &headers).await.0,
            200,
            "{headers}"
        );
    }
    let connect = async |name: &'static str, value: &str| {
        let mut request = browser_url(addr).into_client_request().unwrap();
        request.headers_mut().insert(name, value.parse().unwrap());
        match connect_async(request).await {
            Ok(_) => 101,
            Err(Error::Http(answer)) => answer.status().as_u16(),
            Err(err) => panic!("{err}"),
        }
    };
    assert_eq!(connect("origin", "https://evil.example").await, 403);
    assert_eq!(connect("origin", &format!("http://{addr}")).await, 403);
    assert_eq!(connect("host", "evil.example").await, 403);
    assert_eq!(connect("origin", "https://tool.example").await, 101);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_token_is_asked_of_everyone() {
    let addr = start(CdpOptions {
        token: Some("s3cret".to_owned()),
        ..CdpOptions::default()
    })
    .await;
    let host = format!("Host: {addr}\r\n");
    assert_eq!(http(addr, "GET /json/version", &host).await.0, 401);
    assert_eq!(
        http(addr, "GET /json/version?token=other", &host).await.0,
        401
    );
    assert_eq!(http(addr, "PUT /json/new?about:blank", &host).await.0, 401);
    assert!(connect_async(browser_url(addr)).await.is_err());
    let bearer = format!("{host}Authorization: Bearer s3cret\r\n");
    let (status, body) = http(addr, "GET /json/version", &bearer).await;
    assert_eq!(status, 200);
    let version: Value = serde_json::from_str(&body).unwrap();
    let mut client = Client::connect(version["webSocketDebuggerUrl"].as_str().unwrap()).await;
    client.call("", "Browser.getVersion", json!({})).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn limits_hold() {
    let addr = start(CdpOptions {
        max_connections: 1,
        max_pages: 2,
        max_contexts: 2,
        max_message_bytes: 10_000,
        ..CdpOptions::default()
    })
    .await;
    let mut client = Client::connect(&browser_url(addr)).await;
    // The first page is there already.
    client.page().await;
    let blank = json!({ "url": "about:blank" });
    let refused = client.raw("", "Target.createTarget", blank).await;
    assert_eq!(refused["error"]["message"], "Too many pages");
    client
        .call("", "Target.createBrowserContext", json!({}))
        .await;
    let refused = client
        .raw("", "Target.createBrowserContext", json!({}))
        .await;
    assert_eq!(refused["error"]["message"], "Too many contexts");
    match connect_async(browser_url(addr)).await {
        Err(Error::Http(answer)) => assert_eq!(answer.status(), 503),
        other => panic!("{:?}", other.map(|_| ())),
    }
    // A message that is too large ends the connection and frees its place.
    let large = Message::text(" ".repeat(20_000));
    let _ = client.socket.send(large).await;
    let ended = tokio::time::timeout(SOON, async {
        while let Some(Ok(message)) = client.socket.next().await {
            if message.is_close() {
                break;
            }
        }
    });
    ended.await.unwrap();
    let mut tries = 0;
    while connect_async(browser_url(addr)).await.is_err() {
        tries += 1;
        assert!(tries < 100);
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn mistakes_are_answered_like_chrome_does() {
    let addr = start(CdpOptions::default()).await;
    let mut client = Client::connect(&browser_url(addr)).await;
    client
        .socket
        .send(Message::text("{nonsense"))
        .await
        .unwrap();
    assert_eq!(client.next().await["error"]["code"], -32700);
    let (_, session) = client.page().await;
    for on in ["", session.as_str()] {
        let unknown = client.raw(on, "No.such", json!({})).await;
        assert_eq!(unknown["error"]["code"], -32601);
        assert_eq!(unknown["error"]["message"], "'No.such' wasn't found");
    }
    let lost = client.raw("NOPE", "Page.enable", json!({})).await;
    assert_eq!(lost["error"]["code"], -32001);
    // Sessions belong to the connection that made them.
    let mut other = Client::connect(&browser_url(addr)).await;
    let stolen = other.raw(&session, "Page.enable", json!({})).await;
    assert_eq!(stolen["error"]["code"], -32001);
    let bad = client
        .raw(&session, "Page.navigate", json!({ "url": 5 }))
        .await;
    assert_eq!(bad["error"]["code"], -32602);
    let zone = json!({ "timezoneId": "Europe/Oslo" });
    let zone = client
        .raw(&session, "Emulation.setTimezoneOverride", zone)
        .await;
    let why = zone["error"]["message"].as_str().unwrap();
    assert!(why.contains("not supported"), "{why}");
}

#[tokio::test(flavor = "multi_thread")]
async fn pages_are_printed() {
    let addr = start(CdpOptions::default()).await;
    let mut client = Client::connect(&browser_url(addr)).await;
    let (_, session) = client.page().await;
    let whole = client.raw(&session, "Page.printToPDF", json!({})).await;
    let data = whole["result"]["data"].as_str().unwrap();
    assert!(data.starts_with("JVBERi0"));
    let how = json!({ "transferMode": "ReturnAsStream" });
    let made = client.raw(&session, "Page.printToPDF", how).await;
    let handle = made["result"]["stream"].as_str().unwrap();
    let part = json!({ "handle": handle, "size": 3 });
    let part = client.raw(&session, "IO.read", part).await;
    assert_eq!(part["result"]["data"], "JVBE");
    assert_eq!(part["result"]["eof"], false);
    let rest = json!({ "handle": handle });
    client.raw(&session, "IO.read", rest.clone()).await;
    let end = client.raw(&session, "IO.read", rest.clone()).await;
    assert_eq!(end["result"]["eof"], true);
    client.raw(&session, "IO.close", rest.clone()).await;
    let gone = client.raw(&session, "IO.read", rest).await;
    assert_eq!(gone["error"]["code"], -32000);
    let huge = json!({ "scale": 900 });
    let huge = client.raw(&session, "Page.printToPDF", huge).await;
    assert_eq!(huge["error"]["code"], -32602);
}

#[tokio::test(flavor = "multi_thread")]
async fn navigation_tells_its_story_in_order() {
    let site = FixtureServer::start().await;
    let addr = start(CdpOptions::default()).await;
    let mut client = Client::connect(&browser_url(addr)).await;
    let (target, session) = client.page().await;
    for method in ["Page.enable", "Network.enable", "Runtime.enable"] {
        client.call(&session, method, json!({})).await;
    }
    let on = json!({ "enabled": true });
    client
        .call(&session, "Page.setLifecycleEventsEnabled", on)
        .await;
    client.events.clear();
    let params = json!({ "url": site.url("/redirect") });
    let answer = client.call(&session, "Page.navigate", params).await;
    assert_eq!(answer["frameId"], target.as_str());
    let loader = answer["loaderId"].clone();
    loop {
        let event = client.next().await;
        let done = event["params"]["name"] == "networkIdle";
        client.events.push_back(event);
        if done {
            break;
        }
    }
    let names: Vec<String> = client
        .events
        .iter()
        .map(|e| {
            let name = e["params"]["name"].as_str().unwrap_or_default();
            format!("{} {name}", e["method"].as_str().unwrap())
                .trim_end()
                .to_owned()
        })
        .collect();
    let mut rest = names.iter();
    for wanted in [
        "Network.requestWillBeSent",
        "Network.requestWillBeSent",
        "Network.responseReceived",
        "Page.frameStartedLoading",
        "Runtime.executionContextsCleared",
        "Page.lifecycleEvent init",
        "Page.frameNavigated",
        "Runtime.executionContextCreated",
        "Page.lifecycleEvent DOMContentLoaded",
        "Page.lifecycleEvent load",
        "Page.lifecycleEvent networkAlmostIdle",
    ] {
        assert!(rest.any(|name| name == wanted), "{wanted} in {names:#?}");
    }
    let second = &client
        .events
        .iter()
        .filter(|e| e["method"] == "Network.requestWillBeSent")
        .nth(1)
        .unwrap()["params"];
    assert_eq!(second["requestId"], loader);
    assert_eq!(second["redirectResponse"]["status"], 307);
    let body = client
        .call(
            &session,
            "Network.getResponseBody",
            json!({ "requestId": loader }),
        )
        .await;
    assert!(body["body"].as_str().unwrap().contains("<html"));
}

#[tokio::test(flavor = "multi_thread")]
async fn contexts_keep_cookies_apart_and_go_with_their_client() {
    let site = FixtureServer::start().await;
    let addr = start(CdpOptions {
        keep: Duration::from_millis(50),
        ..CdpOptions::default()
    })
    .await;
    let mut client = Client::connect(&browser_url(addr)).await;
    let detach = json!({ "disposeOnDetach": true });
    let context = client.call("", "Target.createBrowserContext", detach).await;
    let id = &context["browserContextId"];
    let cookies = json!([{ "name": "who", "value": "me", "url": site.url("/") }]);
    let params = json!({ "browserContextId": id, "cookies": cookies });
    client.call("", "Storage.setCookies", params).await;
    let mut seen = Vec::new();
    for params in [
        json!({ "url": site.url("/echo"), "browserContextId": id }),
        json!({ "url": site.url("/echo") }),
    ] {
        let page = client.call("", "Target.createTarget", params).await;
        let params = json!({ "targetId": page["targetId"], "flatten": true });
        let session = client.call("", "Target.attachToTarget", params).await;
        let session = session["sessionId"].as_str().unwrap().to_owned();
        let source = "new Promise(done => { const look = () => location.href !== 'about:blank' && document.readyState === 'complete' ? done(document.body.textContent) : setTimeout(look, 10); look() })";
        // Going to the page ends what runs in the one before it.
        let text = loop {
            let params =
                json!({ "expression": source, "returnByValue": true, "awaitPromise": true });
            let answer = client.raw(&session, "Runtime.evaluate", params).await;
            if let Some(text) = answer["result"]["result"]["value"].as_str() {
                break text.to_owned();
            }
        };
        seen.push(text.contains("who=me"));
    }
    assert_eq!(seen, [true, false]);
    drop(client);
    let host = format!("Host: {addr}\r\n");
    let mut tries = 0;
    while http(addr, "GET /json/list", &host).await.1 != "[]" {
        tries += 1;
        assert!(tries < 200, "pages stay after their client left");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn requests_can_be_answered_by_the_client() {
    let site = FixtureServer::start().await;
    let addr = start(CdpOptions::default()).await;
    let mut client = Client::connect(&browser_url(addr)).await;
    let (_, session) = client.page().await;
    client.call(&session, "Page.enable", json!({})).await;
    client
        .call(
            &session,
            "Page.navigate",
            json!({ "url": site.url("/article") }),
        )
        .await;
    client.event("Page.loadEventFired").await;
    client
        .call(
            &session,
            "Fetch.enable",
            json!({ "patterns": [{ "urlPattern": "*/api/*" }] }),
        )
        .await;
    let source = "fetch('/api/items.json').then(r => r.text()).then(t => window.got = t); 1";
    client.evaluate(&session, source).await;
    let paused = client.event("Fetch.requestPaused").await;
    let id = &paused["requestId"];
    // Another client has no say.
    let mut other = Client::connect(&browser_url(addr)).await;
    let targets = other.call("", "Target.getTargets", json!({})).await;
    let page = targets["targetInfos"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["url"] != "about:blank")
        .unwrap();
    let params = json!({ "targetId": page["targetId"], "flatten": true });
    let theirs = other.call("", "Target.attachToTarget", params).await;
    let theirs = theirs["sessionId"].as_str().unwrap().to_owned();
    let refused = other
        .raw(&theirs, "Fetch.continueRequest", json!({ "requestId": id }))
        .await;
    assert!(refused["error"].is_object());
    let params = json!({ "requestId": id, "responseCode": 200, "body": "bWluZQ==" });
    client.call(&session, "Fetch.fulfillRequest", params).await;
    let source = "new Promise(done => { const look = () => window.got ? done(got) : setTimeout(look, 5); look() })";
    assert_eq!(client.evaluate(&session, source).await, "mine");
}

#[tokio::test(flavor = "multi_thread")]
async fn files_of_the_machine_are_off_limits_unless_allowed() {
    let file = concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml");
    for allow_files in [false, true] {
        let addr = start(CdpOptions {
            allow_files,
            ..CdpOptions::default()
        })
        .await;
        let mut client = Client::connect(&browser_url(addr)).await;
        let (_, session) = client.page().await;
        client
            .evaluate(&session, "document.body.innerHTML = '<input type=file>'; 1")
            .await;
        let params = json!({ "expression": "document.querySelector('input')" });
        let input = client.call(&session, "Runtime.evaluate", params).await;
        let set = |files: Value| json!({ "objectId": input["result"]["objectId"], "files": files });
        let answer = client
            .raw(&session, "DOM.setFileInputFiles", set(json!([file])))
            .await;
        assert_eq!(answer["error"].is_null(), allow_files, "{answer}");
        let count = client
            .evaluate(&session, "document.querySelector('input').files.length")
            .await;
        assert_eq!(count, u32::from(allow_files));
        let answer = client
            .raw(&session, "DOM.setFileInputFiles", set(json!(["/dev/zero"])))
            .await;
        assert!(answer["error"].is_object());
        let answer = client
            .raw(
                &session,
                "Page.navigate",
                json!({ "url": format!("file://{file}") }),
            )
            .await;
        assert_eq!(answer["result"]["errorText"], "net::ERR_UNKNOWN_URL_SCHEME");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn clicks_land_on_what_is_in_view() {
    let addr = start(CdpOptions::default()).await;
    let mut client = Client::connect(&browser_url(addr)).await;
    let (_, session) = client.page().await;
    let build = "document.body.innerHTML = `<div style=\"height:3000px\"></div>
        <button id=low style=\"display:block\">low</button><select><option>a</select>
        <button id=fixed style=\"position:fixed;top:0;left:0\">fixed</button>`;
        window.hits = []; document.onclick = e => hits.push(e.target.id || e.target.localName); 1";
    client.evaluate(&session, build).await;
    for selector in ["#low", "select", "#fixed"] {
        let center = format!(
            "(() => {{ const e = document.querySelector('{selector}'); e.scrollIntoView();
            const b = e.getBoundingClientRect(); return [b.x + b.width / 2, b.y + b.height / 2]; }})()"
        );
        let at = client.evaluate(&session, &center).await;
        for kind in ["mousePressed", "mouseReleased"] {
            let params =
                json!({ "type": kind, "x": at[0], "y": at[1], "button": "left", "clickCount": 1 });
            client
                .call(&session, "Input.dispatchMouseEvent", params)
                .await;
        }
    }
    assert!(client.evaluate(&session, "scrollY").await.as_f64().unwrap() > 1000.0);
    let hits = client.evaluate(&session, "hits").await;
    assert_eq!(hits, json!(["low", "select", "fixed"]));
}
