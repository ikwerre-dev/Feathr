//! Opening connections, directly or through a proxy.

use std::future::Future;
use std::io;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use http::{HeaderValue, Uri};
use hyper::rt::{Read, ReadBufCursor, Write};
use hyper_rustls::HttpsConnector;
use hyper_util::client::legacy::connect::proxy::{SocksV5, Tunnel};
use hyper_util::client::legacy::connect::{Connected, Connection, HttpConnector};
use hyper_util::rt::TokioIo;
use tokio::net::TcpStream;
use tower_service::Service;
use url::{Host, Url};

use crate::{FetchError, guard};

type Error = Box<dyn std::error::Error + Send + Sync>;
type Tcp = HttpConnector<guard::Resolver>;

/// Where requests go instead of straight to the website.
pub(crate) struct Proxy {
    address: Uri,
    kind: Kind,
    /// Name and password, percent-decoded.
    auth: Option<(String, String)>,
    /// Hosts reached directly, lower-case and without a leading dot.
    except: Vec<String>,
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Http,
    Socks,
}

impl Proxy {
    pub(crate) fn new(url: &str, except: &str) -> Result<Self, FetchError> {
        let bad = |why: &str| FetchError::Proxy(why.to_owned());
        let url = if url.contains("://") {
            Url::parse(url)
        } else {
            Url::parse(&format!("http://{url}"))
        }
        .map_err(|_| bad("not a valid URL"))?;
        let (kind, port) = match url.scheme() {
            "http" => (Kind::Http, 80),
            "https" => (Kind::Http, 443),
            "socks5" | "socks5h" => (Kind::Socks, 1080),
            _ => return Err(bad("use http://, https:// or socks5://")),
        };
        let host = url.host_str().ok_or_else(|| bad("it names no host"))?;
        let port = url.port_or_known_default().unwrap_or(port);
        // Only TLS to the proxy itself makes a difference from here on.
        let scheme = if url.scheme() == "https" {
            "https"
        } else {
            "http"
        };
        let address = format!("{scheme}://{host}:{port}/")
            .parse()
            .map_err(|_| bad("not a valid address"))?;
        let auth = (!url.username().is_empty()).then(|| {
            (
                decoded(url.username()),
                decoded(url.password().unwrap_or("")),
            )
        });
        let except = except
            .split(',')
            .map(|host| host.trim().trim_start_matches('*').trim_start_matches('.'))
            .filter(|host| !host.is_empty())
            .map(str::to_ascii_lowercase)
            .collect();
        Ok(Self {
            address,
            kind,
            auth,
            except,
        })
    }

    /// Whether requests to `host` go through the proxy. This computer never
    /// does, unless its name is hidden behind another.
    fn serves(&self, host: &str) -> bool {
        let host = host.trim_matches(['[', ']']).to_ascii_lowercase();
        let own = host == "localhost"
            || host.ends_with(".localhost")
            || host
                .parse::<std::net::IpAddr>()
                .is_ok_and(|ip| ip.is_loopback());
        !own && !self.except.iter().any(|name| {
            host.strip_suffix(name.as_str())
                .is_some_and(|rest| rest.is_empty() || rest.ends_with('.'))
        })
    }

    /// The header plain HTTP requests carry to a proxy that asks for a
    /// password.
    pub(crate) fn authorization(&self, url: &Url) -> Option<HeaderValue> {
        let Some(Host::Domain(_) | Host::Ipv4(_) | Host::Ipv6(_)) = url.host() else {
            return None;
        };
        let used = self.kind == Kind::Http
            && url.scheme() == "http"
            && url.host_str().is_some_and(|host| self.serves(host));
        used.then(|| self.basic()).flatten()
    }

    fn basic(&self) -> Option<HeaderValue> {
        let (name, password) = self.auth.as_ref()?;
        let both = BASE64.encode(format!("{name}:{password}"));
        let mut value = HeaderValue::from_str(&format!("Basic {both}")).ok()?;
        value.set_sensitive(true);
        Some(value)
    }
}

fn decoded(text: &str) -> String {
    let mut out = Vec::new();
    let mut bytes = text.bytes();
    while let Some(b) = bytes.next() {
        let mut ahead = bytes.clone();
        let hex = (b == b'%')
            .then(|| Some((ahead.next()?, ahead.next()?)))
            .flatten()
            .and_then(|(a, b)| {
                let digit = |b: u8| char::from(b).to_digit(16);
                Some(digit(a)? * 16 + digit(b)?)
            });
        match hex {
            Some(value) => {
                out.push(value as u8);
                bytes = ahead;
            }
            None => out.push(b),
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Opens connections for the HTTP client.
#[derive(Clone)]
pub(crate) struct Dial {
    direct: Tcp,
    proxy: Option<Through>,
    /// Never ask the proxy to fetch, only to pass bytes on.
    tunnel: bool,
}

#[derive(Clone)]
struct Through {
    proxy: Arc<Proxy>,
    /// Reaches the proxy itself, with TLS if it wants that.
    reach: HttpsConnector<Tcp>,
}

impl Dial {
    pub(crate) fn new(
        direct: Tcp,
        proxy: Option<(Arc<Proxy>, HttpsConnector<Tcp>)>,
        tunnel: bool,
    ) -> Self {
        Self {
            direct,
            proxy: proxy.map(|(proxy, reach)| Through { proxy, reach }),
            tunnel,
        }
    }
}

impl Service<Uri> for Dial {
    type Response = Stream;
    type Error = Error;
    type Future = Pin<Box<dyn Future<Output = Result<Stream, Error>> + Send>>;

    fn poll_ready(&mut self, _: &mut Context<'_>) -> Poll<Result<(), Error>> {
        Poll::Ready(Ok(()))
    }

    fn call(&mut self, to: Uri) -> Self::Future {
        let through = self
            .proxy
            .clone()
            .filter(|t| to.host().is_some_and(|host| t.proxy.serves(host)));
        let Some(Through { proxy, mut reach }) = through else {
            let connecting = self.direct.call(to);
            return Box::pin(async move { Ok(Stream::Direct(connecting.await?)) });
        };
        let tunnel = self.tunnel || to.scheme_str() != Some("http");
        Box::pin(async move {
            let address = proxy.address.clone();
            let (io, asks_proxy): (Box<dyn Pipe>, bool) = match proxy.kind {
                Kind::Socks => {
                    let mut socks = SocksV5::new(address, reach);
                    if let Some((name, password)) = proxy.auth.clone() {
                        socks = socks.with_auth(name, password);
                    }
                    (Box::new(socks.call(to).await?), false)
                }
                Kind::Http if tunnel => {
                    let mut tunnel = Tunnel::new(address, reach);
                    if let Some(auth) = proxy.basic() {
                        tunnel = tunnel.with_auth(auth);
                    }
                    (Box::new(tunnel.call(to).await?), false)
                }
                Kind::Http => (Box::new(reach.call(address).await?), true),
            };
            Ok(Stream::Proxied { io, asks_proxy })
        })
    }
}

/// What a connection has to do.
pub(crate) trait Pipe: Read + Write + Unpin + Send {}

impl<T: Read + Write + Unpin + Send> Pipe for T {}

/// An open connection.
pub(crate) enum Stream {
    Direct(TokioIo<TcpStream>),
    Proxied {
        io: Box<dyn Pipe>,
        /// Whether requests name the whole URL, for a proxy that fetches it.
        asks_proxy: bool,
    },
}

impl Connection for Stream {
    fn connected(&self) -> Connected {
        match self {
            Self::Direct(io) => io.connected(),
            Self::Proxied { asks_proxy, .. } => Connected::new().proxy(*asks_proxy),
        }
    }
}

impl Read for Stream {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: ReadBufCursor<'_>,
    ) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Self::Direct(io) => Pin::new(io).poll_read(cx, buf),
            Self::Proxied { io, .. } => Pin::new(io).poll_read(cx, buf),
        }
    }
}

impl Write for Stream {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        match self.get_mut() {
            Self::Direct(io) => Pin::new(io).poll_write(cx, buf),
            Self::Proxied { io, .. } => Pin::new(io).poll_write(cx, buf),
        }
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Self::Direct(io) => Pin::new(io).poll_flush(cx),
            Self::Proxied { io, .. } => Pin::new(io).poll_flush(cx),
        }
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Self::Direct(io) => Pin::new(io).poll_shutdown(cx),
            Self::Proxied { io, .. } => Pin::new(io).poll_shutdown(cx),
        }
    }

    fn is_write_vectored(&self) -> bool {
        match self {
            Self::Direct(io) => io.is_write_vectored(),
            Self::Proxied { io, .. } => io.is_write_vectored(),
        }
    }

    fn poll_write_vectored(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[io::IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        match self.get_mut() {
            Self::Direct(io) => Pin::new(io).poll_write_vectored(cx, bufs),
            Self::Proxied { io, .. } => Pin::new(io).poll_write_vectored(cx, bufs),
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    use super::*;
    use crate::{FetchConfig, Fetcher};

    #[test]
    fn reads_proxy_addresses() {
        let proxy = Proxy::new("socks5://me:p%40ss@10.0.0.1", " .corp.test, *.b.test").unwrap();
        assert_eq!(proxy.address, "http://10.0.0.1:1080/");
        assert_eq!(proxy.auth, Some(("me".to_owned(), "p@ss".to_owned())));
        assert!(proxy.serves("example.com"));
        assert!(proxy.serves("acorp.test"));
        for direct in ["corp.test", "a.corp.test", "x.b.test", "localhost", "[::1]"] {
            assert!(!proxy.serves(direct), "{direct}");
        }
        assert_eq!(
            Proxy::new("proxy.test:3128", "").unwrap().address,
            "http://proxy.test:3128/"
        );
        assert!(Proxy::new("ftp://proxy.test", "").is_err());
    }

    /// Reads up to the end of a request's headers.
    async fn head(stream: &mut TcpStream) -> String {
        let mut seen = Vec::new();
        while !seen.ends_with(b"\r\n\r\n") {
            seen.push(stream.read_u8().await.unwrap());
        }
        String::from_utf8(seen).unwrap()
    }

    const PAGE: &[u8] =
        b"HTTP/1.1 200 OK\r\ncontent-type: text/html\r\ncontent-length: 2\r\n\r\nhi";

    fn url(text: &str) -> Url {
        Url::parse(text).unwrap()
    }

    fn fetcher(proxy: String) -> Fetcher {
        Fetcher::new(&FetchConfig {
            proxy: Some(proxy),
            ..Default::default()
        })
        .unwrap()
    }

    #[tokio::test]
    async fn asks_http_proxies_for_pages() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let proxy = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let asked = head(&mut stream).await;
            stream.write_all(PAGE).await.unwrap();
            // A page with TLS is asked for by its host only.
            let (mut stream, _) = listener.accept().await.unwrap();
            (asked, head(&mut stream).await)
        });
        let fetcher = fetcher(format!("http://user:word@{address}"));
        let page = fetcher.get(&url("http://site.invalid/a?b")).await.unwrap();
        assert_eq!(page.body, "hi");
        assert!(fetcher.get(&url("https://site.invalid/a")).await.is_err());
        let (plain, secure) = proxy.await.unwrap();
        assert!(plain.starts_with("GET http://site.invalid/a?b HTTP/1.1\r\n"));
        assert!(
            plain
                .to_ascii_lowercase()
                .contains("proxy-authorization: basic dxnlcjp3b3jk")
        );
        assert!(secure.starts_with("CONNECT site.invalid:443 HTTP/1.1\r\n"));
        assert!(secure.contains("Basic dXNlcjp3b3Jk"));
    }

    #[tokio::test]
    async fn goes_through_socks_proxies() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let proxy = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut hello = [0; 3];
            stream.read_exact(&mut hello).await.unwrap();
            stream.write_all(&[5, 0]).await.unwrap();
            let mut start = [0; 5];
            stream.read_exact(&mut start).await.unwrap();
            let mut name = vec![0; usize::from(start[4]) + 2];
            stream.read_exact(&mut name).await.unwrap();
            stream
                .write_all(&[5, 0, 0, 1, 0, 0, 0, 0, 0, 0])
                .await
                .unwrap();
            let asked = head(&mut stream).await;
            stream.write_all(PAGE).await.unwrap();
            (name, asked)
        });
        let fetcher = fetcher(format!("socks5://{address}"));
        let page = fetcher.get(&url("http://site.invalid/")).await.unwrap();
        assert_eq!(page.body, "hi");
        let (name, asked) = proxy.await.unwrap();
        assert_eq!(name, b"site.invalid\0\x50");
        assert!(asked.starts_with("GET / HTTP/1.1\r\n"));
    }

    #[test]
    fn cannot_check_addresses_behind_a_proxy() {
        let config = FetchConfig {
            proxy: Some("http://proxy.test".to_owned()),
            block_private: true,
            ..Default::default()
        };
        assert!(matches!(Fetcher::new(&config), Err(FetchError::Proxy(_))));
    }
}
