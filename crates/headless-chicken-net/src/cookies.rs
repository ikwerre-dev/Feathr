//! A small cookie jar for browsing sessions (RFC 6265, the parts that
//! matter for logins and preferences).
//!
//! Supported: host-only and `Domain` cookies (not for public suffixes such as
//! `co.uk`), `Path`, `Secure`, `SameSite`, the `__Secure-` and `__Host-`
//! prefixes, `Max-Age` and `Expires` (a past date or `Max-Age=0` deletes).
//! Every request here is a top-level navigation. Cookies without `SameSite`
//! are sent with all of them, as in Firefox and Safari.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::SystemTime;

use url::Url;

/// Most cookies kept per jar; the oldest are dropped first.
pub const MAX_COOKIES: usize = 300;
/// Largest accepted `name=value` pair, in bytes.
pub const MAX_COOKIE_BYTES: usize = 4096;

/// Which navigations started by other websites a cookie goes along with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SameSite {
    /// All of them. Also stands for a cookie that does not say.
    None,
    /// Links, but not forms that `POST`.
    Lax,
    /// None of them.
    Strict,
}

/// One cookie of a [`CookieJar`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cookie {
    /// Its name.
    pub name: String,
    /// Its value.
    pub value: String,
    /// The host it belongs to, without a leading dot.
    pub domain: String,
    /// Whether subdomains of `domain` do not get it.
    pub host_only: bool,
    /// Requests to this path and below carry it.
    pub path: String,
    /// Only for encrypted connections.
    pub secure: bool,
    /// Hidden from scripts.
    pub http_only: bool,
    /// Which navigations from other websites carry it.
    pub same_site: SameSite,
    /// When it goes away; `None` for a session cookie.
    pub expires: Option<SystemTime>,
}

impl Cookie {
    /// Whether a request to `url` at the time `now` would carry this cookie,
    /// wherever it comes from.
    pub fn matches(&self, url: &Url, now: SystemTime) -> bool {
        let Some(host) = url.host_str() else {
            return false;
        };
        let host = host.to_ascii_lowercase();
        let is_ip = !matches!(url.host(), Some(url::Host::Domain(_)));
        let domain_ok = if self.host_only || is_ip {
            host == self.domain
        } else {
            domain_match(&host, &self.domain)
        };
        domain_ok
            && path_match(url.path(), &self.path)
            && (!self.secure || is_secure(url))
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

    /// A copy of every cookie that has not expired, oldest first.
    pub fn list(&self) -> Vec<Cookie> {
        let now = SystemTime::now();
        let mut cookies = self.lock();
        cookies.retain(|c| c.expires.is_none_or(|at| at > now));
        cookies.clone()
    }

    /// Stores a cookie as it is, in place of one with the same name, domain
    /// and path. Returns `false` for one no website could have set: without a
    /// name or domain, too long, or with characters that end a header field.
    pub fn put(&self, cookie: Cookie) -> bool {
        let broken = |text: &str| text.contains(|c: char| c == ';' || c.is_control());
        if cookie.name.is_empty()
            || cookie.name.contains('=')
            || cookie.domain.is_empty()
            || !cookie.path.starts_with('/')
            || cookie.name.len() + cookie.value.len() >= MAX_COOKIE_BYTES
            || cookie.domain.len() + cookie.path.len() > MAX_COOKIE_BYTES
            || [&cookie.name, &cookie.value, &cookie.domain, &cookie.path]
                .into_iter()
                .any(|text| broken(text))
        {
            return false;
        }
        let mut cookies = self.lock();
        cookies.retain(|c| {
            !(c.name == cookie.name && c.domain == cookie.domain && c.path == cookie.path)
        });
        if cookies.len() >= MAX_COOKIES {
            cookies.remove(0);
        }
        cookies.push(cookie);
        true
    }

    /// Removes the cookies `unwanted` picks.
    pub fn remove(&self, unwanted: impl Fn(&Cookie) -> bool) {
        self.lock().retain(|c| !unwanted(c));
    }

    /// The `Cookie` header to send to `url`, if any cookie applies.
    pub fn header_for(&self, url: &Url) -> Option<String> {
        self.header_for_navigation(url, None, false)
    }

    /// Like [`header_for`](Self::header_for), for a navigation started by
    /// the page `from`. Another website may not use every cookie, least of
    /// all to `post` a form.
    pub fn header_for_navigation(
        &self,
        url: &Url,
        from: Option<&Url>,
        post: bool,
    ) -> Option<String> {
        let cross_site = from.is_some_and(|from| site(from) != site(url));
        let allowed = |c: &Cookie| match c.same_site {
            SameSite::None => true,
            SameSite::Lax => !cross_site || !post,
            SameSite::Strict => !cross_site,
        };
        let now = SystemTime::now();
        let mut cookies = self.lock();
        cookies.retain(|c| c.expires.is_none_or(|at| at > now));
        let mut matching: Vec<&Cookie> = cookies
            .iter()
            .filter(|c| c.matches(url, now) && allowed(c))
            .collect();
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

    /// What `document.cookie` shows on the page `url`.
    pub fn visible_to_scripts(&self, url: &Url) -> String {
        let now = SystemTime::now();
        let cookies = self.lock();
        let visible: Vec<_> = cookies
            .iter()
            .filter(|c| !c.http_only && c.matches(url, now))
            .map(|c| format!("{}={}", c.name, c.value))
            .collect();
        visible.join("; ")
    }

    /// Stores a cookie set through `document.cookie` on the page `url`.
    /// Cookies hidden from scripts can neither be made nor replaced.
    pub fn store_from_script(&self, url: &Url, text: &str) {
        let Some(cookie) = parse(url, text).filter(|c| !c.http_only) else {
            return;
        };
        let hidden = self.lock().iter().any(|c| {
            c.http_only
                && c.name == cookie.name
                && c.domain == cookie.domain
                && c.path == cookie.path
        });
        if !hidden {
            self.store(url, text);
        }
    }

    /// Stores a `Set-Cookie` header received from `url`. Invalid or
    /// oversized cookies are ignored.
    pub fn store(&self, url: &Url, header: &str) {
        let Some(cookie) = parse(url, header) else {
            return;
        };
        let mut cookies = self.lock();
        // An unencrypted page cannot replace what an encrypted one stored.
        if !is_secure(url)
            && cookies.iter().any(|c| {
                c.secure
                    && c.name == cookie.name
                    && (domain_match(&c.domain, &cookie.domain)
                        || domain_match(&cookie.domain, &c.domain))
            })
        {
            return;
        }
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
        http_only: false,
        same_site: SameSite::None,
        expires: None,
    };
    let mut max_age = None;
    let mut expires = None;
    let mut asked_for_none = false;
    for attr in parts {
        let (key, val) = attr.split_once('=').unwrap_or((attr, ""));
        let val = val.trim();
        match key.trim().to_ascii_lowercase().as_str() {
            "domain" => {
                let domain = val.trim_start_matches('.').to_ascii_lowercase();
                if !domain.is_empty() {
                    let is_ip = !matches!(url.host(), Some(url::Host::Domain(_)));
                    if is_ip {
                        if domain != host {
                            return None;
                        }
                    } else if !domain_match(&host, &domain) {
                        return None;
                    }
                    // Nobody owns a suffix like `co.uk`, unless it is itself
                    // the website.
                    let public = !is_ip && psl::suffix_str(&domain) == Some(domain.as_str());
                    if public && domain != host {
                        return None;
                    }
                    cookie.host_only = is_ip || public;
                    cookie.domain = domain;
                }
            }
            "path" if val.starts_with('/') => cookie.path = val.to_owned(),
            "secure" => cookie.secure = true,
            "httponly" => cookie.http_only = true,
            "samesite" => {
                asked_for_none = val.eq_ignore_ascii_case("none");
                cookie.same_site = match val.to_ascii_lowercase().as_str() {
                    "strict" => SameSite::Strict,
                    "lax" => SameSite::Lax,
                    _ => SameSite::None,
                };
            }
            "max-age" => max_age = val.parse::<i64>().ok(),
            "expires" => expires = httpdate::parse_http_date(val).ok(),
            _ => {}
        }
    }
    if cookie.secure && !is_secure(url) || asked_for_none && !cookie.secure {
        return None;
    }
    let named = |prefix: &str| {
        let start = cookie.name.get(..prefix.len());
        start.is_some_and(|start| start.eq_ignore_ascii_case(prefix))
    };
    if named("__Secure-") && !cookie.secure
        || named("__Host-") && !(cookie.secure && cookie.host_only && cookie.path == "/")
    {
        return None;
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

/// Whether nobody on the way can read or change what is sent.
fn is_secure(url: &Url) -> bool {
    url.scheme() == "https"
        || match url.host() {
            Some(url::Host::Domain(name)) => name == "localhost" || name.ends_with(".localhost"),
            Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
            Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
            None => false,
        }
}

/// The website a URL belongs to: `shop.co.uk` for `www.shop.co.uk`.
fn site(url: &Url) -> Option<&str> {
    match url.host()? {
        url::Host::Domain(name) => Some(psl::domain_str(name).unwrap_or(name)),
        _ => url.host_str(),
    }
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
    fn cookies_can_be_listed_put_and_removed() {
        let jar = CookieJar::new();
        jar.store(&url("https://a.test/x/"), "sid=1; HttpOnly; Secure");
        let listed = jar.list();
        assert_eq!(listed.len(), 1);
        assert!(listed[0].http_only && listed[0].host_only && listed[0].path == "/x");
        let mut other = listed[0].clone();
        other.name = "lang".into();
        other.path = "/".into();
        assert!(jar.put(other.clone()));
        assert!(jar.put(other.clone()), "replaces itself");
        assert_eq!(jar.len(), 2);
        for bad in ["", "a;b", "a\r\nx", "a=b"] {
            other.name = bad.into();
            assert!(!jar.put(other.clone()), "{bad:?}");
        }
        jar.remove(|c| c.name == "sid");
        let header = jar.header_for(&url("https://a.test/x/y"));
        assert_eq!(header.as_deref(), Some("lang=1"));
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

    #[test]
    fn ip_addresses_never_domain_match_suffixes() {
        let jar = CookieJar::new();
        jar.store(
            &url("http://127.0.0.1/"),
            "sid=secret; Domain=0.0.1; Path=/",
        );
        assert!(jar.is_empty());
        assert_eq!(jar.header_for(&url("http://192.0.0.1/")), None);
        assert_eq!(jar.header_for(&url("http://10.0.0.1/")), None);

        // Exact IP match stays host-only.
        jar.store(
            &url("http://127.0.0.1/"),
            "exact=1; Domain=127.0.0.1; Path=/",
        );
        assert_eq!(
            jar.header_for(&url("http://127.0.0.1/")).as_deref(),
            Some("exact=1")
        );
        assert_eq!(jar.header_for(&url("http://127.0.0.2/")), None);
    }

    #[test]
    fn public_suffixes_cannot_hold_cookies() {
        let jar = CookieJar::new();
        jar.store(&url("https://a.co.uk/"), "x=1; Domain=co.uk");
        jar.store(&url("https://a.github.io/"), "x=1; Domain=github.io");
        assert!(jar.is_empty());
        jar.store(&url("https://www.a.co.uk/"), "x=1; Domain=a.co.uk");
        assert!(jar.header_for(&url("https://b.a.co.uk/")).is_some());
        assert_eq!(jar.header_for(&url("https://b.co.uk/")), None);
    }

    #[test]
    fn same_site_cookies_stay_out_of_other_sites_requests() {
        let jar = CookieJar::new();
        let shop = url("https://shop.test/");
        jar.store(&shop, "s=1; SameSite=Strict");
        jar.store(&shop, "l=1; SameSite=Lax");
        jar.store(&shop, "n=1; SameSite=None; Secure");
        jar.store(&shop, "u=1");
        jar.store(&shop, "bad=1; SameSite=None");
        let sent = |from: Option<&str>, post| {
            let from = from.map(url);
            jar.header_for_navigation(&shop, from.as_ref(), post)
        };
        let all = Some("s=1; l=1; n=1; u=1".to_owned());
        assert_eq!(sent(None, false), all);
        assert_eq!(sent(Some("https://www.shop.test/cart"), true), all);
        let link = sent(Some("https://other.test/"), false);
        assert_eq!(link.as_deref(), Some("l=1; n=1; u=1"));
        let form = sent(Some("https://other.test/"), true);
        assert_eq!(form.as_deref(), Some("n=1; u=1"));
    }

    #[test]
    fn secure_cookies_and_prefixes_are_protected() {
        let jar = CookieJar::new();
        let (safe, open) = (url("https://s.test/"), url("http://s.test/"));
        for refused in [
            "a=1; Secure",
            "__Secure-a=1",
            "__Host-a=1; Path=/",
            "__secure-a=1",
        ] {
            jar.store(&open, refused);
        }
        jar.store(&safe, "__Host-a=1; Secure; Path=/; Domain=s.test");
        jar.store(&safe, "__Host-a=1; Secure; Path=/deep");
        assert!(jar.is_empty());
        jar.store(&safe, "__Host-a=1; Secure; Path=/");
        jar.store(&safe, "sid=real; Secure");
        jar.store(&open, "sid=fake");
        jar.store(&open, "sid=fake; Domain=s.test");
        let sent = jar.header_for(&safe);
        assert_eq!(sent.as_deref(), Some("__Host-a=1; sid=real"));
        jar.store(&url("http://localhost:3000/"), "dev=1; Secure");
        assert!(jar.header_for(&url("http://localhost:3000/")).is_some());
    }
}
