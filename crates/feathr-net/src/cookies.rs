//! A small cookie jar for browsing sessions (RFC 6265, the parts that
//! matter for logins and preferences).
//!
//! Supported: host-only and `Domain` cookies, `Path`, `Secure`, `Max-Age`
//! and `Expires` (a past date or `Max-Age=0` deletes). Not supported:
//! the public-suffix list (a `Domain` must contain a dot and match the
//! host) and `SameSite` (every request here is a top-level navigation).

use std::sync::{Arc, Mutex, PoisonError};
use std::time::SystemTime;

use url::Url;

/// Most cookies kept per jar; the oldest are dropped first.
pub const MAX_COOKIES: usize = 300;
/// Largest accepted `name=value` pair, in bytes.
pub const MAX_COOKIE_BYTES: usize = 4096;

#[derive(Debug, Clone)]
struct Cookie {
    name: String,
    value: String,
    domain: String,
    host_only: bool,
    path: String,
    secure: bool,
    expires: Option<SystemTime>,
}

impl Cookie {
    fn matches(&self, url: &Url, now: SystemTime) -> bool {
        let Some(host) = url.host_str() else {
            return false;
        };
        let host = host.to_ascii_lowercase();
        let domain_ok = if self.host_only {
            host == self.domain
        } else {
            domain_match(&host, &self.domain)
        };
        domain_ok
            && path_match(url.path(), &self.path)
            && (!self.secure || url.scheme() == "https")
            && self.expires.is_none_or(|at| at > now)
    }
}

/// Cookies shared by the requests of one session. Cheap to clone; clones
/// share the same cookies.
#[derive(Debug, Clone, Default)]
pub struct CookieJar {
    cookies: Arc<Mutex<Vec<Cookie>>>,
}

impl CookieJar {
    /// An empty jar.
    pub fn new() -> Self {
        Self::default()
    }

    /// Number of cookies held (including expired ones not yet pruned).
    pub fn len(&self) -> usize {
        self.lock().len()
    }

    /// True when the jar holds no cookies.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Vec<Cookie>> {
        // A panic while holding the lock cannot leave the list half
        // updated (every change is a single push, remove or retain).
        self.cookies.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The `Cookie` header to send to `url`, if any cookie applies.
    pub fn header_for(&self, url: &Url) -> Option<String> {
        let now = SystemTime::now();
        let mut cookies = self.lock();
        cookies.retain(|c| c.expires.is_none_or(|at| at > now));
        let mut matching: Vec<&Cookie> = cookies.iter().filter(|c| c.matches(url, now)).collect();
        if matching.is_empty() {
            return None;
        }
        // Longer paths first, as browsers send them.
        matching.sort_by_key(|c| std::cmp::Reverse(c.path.len()));
        Some(
            matching
                .iter()
                .map(|c| format!("{}={}", c.name, c.value))
                .collect::<Vec<_>>()
                .join("; "),
        )
    }

    /// Stores a `Set-Cookie` header received from `url`. Invalid or
    /// oversized cookies are ignored.
    pub fn store(&self, url: &Url, header: &str) {
        let Some(cookie) = parse(url, header) else {
            return;
        };
        let mut cookies = self.lock();
        cookies.retain(|c| {
            !(c.name == cookie.name && c.domain == cookie.domain && c.path == cookie.path)
        });
        if cookie.expires.is_some_and(|at| at <= SystemTime::now()) {
            return;
        }
        if cookies.len() >= MAX_COOKIES {
            cookies.remove(0);
        }
        cookies.push(cookie);
    }
}

fn parse(url: &Url, header: &str) -> Option<Cookie> {
    let host = url.host_str()?.to_ascii_lowercase();
    let mut parts = header.split(';');
    let pair = parts.next()?.trim();
    if pair.len() > MAX_COOKIE_BYTES {
        return None;
    }
    let (name, value) = pair.split_once('=')?;
    let name = name.trim();
    if name.is_empty() {
        return None;
    }
    let mut cookie = Cookie {
        name: name.to_owned(),
        value: value.trim().trim_matches('"').to_owned(),
        domain: host.clone(),
        host_only: true,
        path: default_path(url),
        secure: false,
        expires: None,
    };
    let mut max_age = None;
    let mut expires = None;
    for attr in parts {
        let (key, val) = attr.split_once('=').unwrap_or((attr, ""));
        let val = val.trim();
        match key.trim().to_ascii_lowercase().as_str() {
            "domain" => {
                let domain = val.trim_start_matches('.').to_ascii_lowercase();
                if !domain.is_empty() {
                    if !domain.contains('.') || !domain_match(&host, &domain) {
                        return None;
                    }
                    cookie.domain = domain;
                    cookie.host_only = false;
                }
            }
            "path" if val.starts_with('/') => cookie.path = val.to_owned(),
            "secure" => cookie.secure = true,
            "max-age" => max_age = val.parse::<i64>().ok(),
            "expires" => expires = httpdate::parse_http_date(val).ok(),
            _ => {}
        }
    }
    cookie.expires = match max_age {
        Some(secs) if secs <= 0 => Some(SystemTime::UNIX_EPOCH),
        Some(secs) => {
            SystemTime::now().checked_add(std::time::Duration::from_secs(secs.unsigned_abs()))
        }
        None => expires,
    };
    Some(cookie)
}

fn domain_match(host: &str, domain: &str) -> bool {
    host == domain
        || (host.len() > domain.len()
            && host.ends_with(domain)
            && host.as_bytes()[host.len() - domain.len() - 1] == b'.')
}

fn path_match(request: &str, cookie: &str) -> bool {
    request == cookie
        || (request.starts_with(cookie)
            && (cookie.ends_with('/') || request.as_bytes().get(cookie.len()) == Some(&b'/')))
}

fn default_path(url: &Url) -> String {
    let path = url.path();
    match path.rfind('/') {
        Some(0) | None => "/".to_owned(),
        Some(i) => path[..i].to_owned(),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn url(s: &str) -> Url {
        Url::parse(s).unwrap()
    }

    #[test]
    fn host_only_cookies_stay_on_their_host() {
        let jar = CookieJar::new();
        jar.store(&url("https://shop.test/login"), "sid=abc; Path=/; HttpOnly");
        assert_eq!(
            jar.header_for(&url("https://shop.test/cart")).as_deref(),
            Some("sid=abc")
        );
        assert_eq!(jar.header_for(&url("https://api.shop.test/")), None);
        assert_eq!(jar.header_for(&url("https://other.test/")), None);
    }

    #[test]
    fn domain_cookies_reach_subdomains_but_not_lookalikes() {
        let jar = CookieJar::new();
        jar.store(&url("https://www.shop.test/"), "a=1; Domain=.shop.test");
        jar.store(&url("https://www.shop.test/"), "evil=1; Domain=other.test");
        jar.store(&url("https://www.shop.test/"), "tld=1; Domain=test");
        assert_eq!(
            jar.header_for(&url("https://api.shop.test/")).as_deref(),
            Some("a=1")
        );
        assert_eq!(jar.header_for(&url("https://notshop.test/")), None);
        assert_eq!(jar.len(), 1);
    }

    #[test]
    fn paths_secure_and_expiry_are_respected() {
        let jar = CookieJar::new();
        jar.store(&url("https://s.test/account/settings"), "deep=1");
        jar.store(&url("https://s.test/"), "root=1; Path=/");
        jar.store(&url("https://s.test/"), "sec=1; Secure");
        assert_eq!(
            jar.header_for(&url("https://s.test/account/x")).as_deref(),
            Some("deep=1; root=1; sec=1")
        );
        assert_eq!(
            jar.header_for(&url("http://s.test/accounts")).as_deref(),
            Some("root=1")
        );

        jar.store(&url("https://s.test/"), "root=gone; Path=/; Max-Age=0");
        jar.store(
            &url("https://s.test/"),
            "sec=gone; Expires=Thu, 01 Jan 1970 00:00:00 GMT",
        );
        assert_eq!(jar.header_for(&url("https://s.test/")), None);
    }

    #[test]
    fn the_jar_is_bounded() {
        let jar = CookieJar::new();
        for i in 0..MAX_COOKIES + 20 {
            jar.store(&url("https://s.test/"), &format!("c{i}=v"));
        }
        assert_eq!(jar.len(), MAX_COOKIES);
        jar.store(
            &url("https://s.test/"),
            &format!("big={}", "x".repeat(MAX_COOKIE_BYTES)),
        );
        assert!(
            !jar.header_for(&url("https://s.test/"))
                .unwrap()
                .contains("big=")
        );
    }
}
