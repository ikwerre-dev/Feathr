//! Cookies in the shapes of the protocol.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use headless_chicken::{Cookie, CookieJar, SameSite};
use serde::Deserialize;
use serde_json::{Value, json};
use url::Url;

use crate::CdpError;

/// Most cookies set with one command.
const MOST: usize = 5000;

pub(crate) fn show(cookie: &Cookie) -> Value {
    let expires = cookie
        .expires
        .and_then(|at| at.duration_since(UNIX_EPOCH).ok())
        .map_or(-1.0, |since| since.as_secs_f64());
    let domain = if cookie.host_only {
        cookie.domain.clone()
    } else {
        format!(".{}", cookie.domain)
    };
    let mut shown = json!({
        "name": cookie.name,
        "value": cookie.value,
        "domain": domain,
        "path": cookie.path,
        "expires": expires,
        "size": cookie.name.len() + cookie.value.len(),
        "httpOnly": cookie.http_only,
        "secure": cookie.secure,
        "session": cookie.expires.is_none(),
        "priority": "Medium",
        "sourceScheme": if cookie.secure { "Secure" } else { "NonSecure" },
        "sourcePort": -1,
    });
    let same_site = match cookie.same_site {
        SameSite::Strict => "Strict",
        SameSite::Lax => "Lax",
        SameSite::None => return shown,
    };
    shown["sameSite"] = same_site.into();
    shown
}

/// Cookies sent to any of `urls`.
pub(crate) fn for_urls(jar: &CookieJar, urls: &[Url]) -> Vec<Value> {
    let now = SystemTime::now();
    jar.list()
        .iter()
        .filter(|cookie| urls.iter().any(|url| cookie.matches(url, now)))
        .map(show)
        .collect()
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Given {
    name: String,
    value: String,
    url: Option<String>,
    domain: Option<String>,
    path: Option<String>,
    #[serde(default)]
    secure: bool,
    #[serde(default)]
    http_only: bool,
    same_site: Option<String>,
    expires: Option<f64>,
}

fn read(given: Given) -> Option<Cookie> {
    let url = given.url.as_deref().and_then(|url| Url::parse(url).ok());
    let domain = given.domain.filter(|domain| !domain.is_empty());
    let (domain, host_only) = match &domain {
        Some(domain) => match domain.strip_prefix('.') {
            Some(domain) => (domain.to_owned(), false),
            None => (domain.clone(), true),
        },
        None => (url.as_ref()?.host_str()?.to_owned(), true),
    };
    let expires = given.expires.filter(|at| *at >= 0.0).map(|at| {
        // Years beyond what a clock can hold mean "never".
        let since = Duration::try_from_secs_f64(at.min(253_402_300_799.0));
        UNIX_EPOCH + since.unwrap_or_default()
    });
    Some(Cookie {
        name: given.name,
        value: given.value,
        domain: domain.to_ascii_lowercase(),
        host_only,
        path: given.path.unwrap_or_else(|| "/".to_owned()),
        secure: given.secure || url.is_some_and(|url| url.scheme() == "https"),
        http_only: given.http_only,
        same_site: match given.same_site.as_deref() {
            Some("Strict") => SameSite::Strict,
            Some("Lax") => SameSite::Lax,
            _ => SameSite::None,
        },
        expires,
    })
}

/// Sets one cookie. False if it is not a valid one.
pub(crate) fn set(jar: &CookieJar, given: Value) -> Result<bool, CdpError> {
    let given: Given =
        serde_json::from_value(given).map_err(|err| CdpError::InvalidParams(err.to_string()))?;
    let Some(cookie) = read(given) else {
        return Err(CdpError::failed(
            "At least one of the url and domain needs to be specified",
        ));
    };
    // A date in the past deletes it.
    if cookie.expires.is_some_and(|at| at <= SystemTime::now()) {
        jar.remove(|old| {
            old.name == cookie.name && old.domain == cookie.domain && old.path == cookie.path
        });
        return Ok(true);
    }
    Ok(jar.put(cookie))
}

pub(crate) fn set_all(jar: &CookieJar, params: &mut Value) -> Result<(), CdpError> {
    let Value::Array(list) = params["cookies"].take() else {
        return Err(CdpError::InvalidParams("cookies: array expected".into()));
    };
    if list.len() > MOST {
        return Err(CdpError::Limit("cookies"));
    }
    for given in list {
        if !set(jar, given)? {
            return Err(CdpError::failed("Invalid cookie fields"));
        }
    }
    Ok(())
}

/// Deletes the cookies `Network.deleteCookies` names.
pub(crate) fn delete(jar: &CookieJar, params: &Value) -> Result<(), CdpError> {
    let text = |name: &str| params[name].as_str();
    let name = text("name").ok_or_else(|| CdpError::InvalidParams("name expected".into()))?;
    let url = text("url").and_then(|url| Url::parse(url).ok());
    let domain = text("domain").map(|d| d.trim_start_matches('.').to_ascii_lowercase());
    if url.is_none() && domain.is_none() {
        return Err(CdpError::failed(
            "At least one of the url and domain needs to be specified",
        ));
    }
    let path = text("path");
    let now = SystemTime::now();
    jar.remove(|cookie| {
        cookie.name == name
            && domain.as_ref().is_none_or(|domain| cookie.domain == *domain)
            && path.is_none_or(|path| cookie.path == path)
            // Any path of the address will do.
            && url.as_ref().is_none_or(|url| {
                let mut url = url.clone();
                url.set_path(&cookie.path);
                cookie.matches(&url, now)
            })
    });
    Ok(())
}
