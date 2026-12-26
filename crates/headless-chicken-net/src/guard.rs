//! Keeps requests off private networks ([`FetchConfig::block_private`]).
//!
//! The check runs on the addresses a connection is about to use, not on a
//! separate lookup beforehand, so a name that changes its answer between
//! the two (DNS rebinding) gains nothing.
//!
//! [`FetchConfig::block_private`]: crate::FetchConfig::block_private

use std::collections::HashMap;
use std::future::Future;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use hyper_util::client::legacy::connect::dns::{GaiResolver, Name};
use tokio::sync::OnceCell;
use tower_service::Service;
use url::{Host, Url};

/// The host resolves to private addresses only.
#[derive(Debug, thiserror::Error)]
#[error("private address")]
pub(crate) struct Blocked;

/// How long the addresses of a host are used again. The system does not say
/// how long they are valid.
const REMEMBERED: Duration = Duration::from_secs(30);
/// Hosts remembered; past this many, all are forgotten.
const MAX_HOSTS: usize = 1024;

/// Addresses of a host, filled in by the first request that needs them.
struct Lookup {
    started: Instant,
    found: Arc<OnceCell<Vec<SocketAddr>>>,
}

/// The system resolver, optionally without private addresses. A page can
/// open dozens of connections to a host at once; they share one lookup.
#[derive(Clone)]
pub(crate) struct Resolver {
    system: GaiResolver,
    block_private: bool,
    known: Arc<Mutex<HashMap<String, Lookup>>>,
}

impl Resolver {
    pub(crate) fn new(block_private: bool) -> Self {
        Self {
            system: GaiResolver::new(),
            block_private,
            known: Arc::default(),
        }
    }

    fn lookup(&self, name: &Name) -> Arc<OnceCell<Vec<SocketAddr>>> {
        let mut known = self.known.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(lookup) = known.get(name.as_str())
            && lookup.started.elapsed() < REMEMBERED
        {
            return Arc::clone(&lookup.found);
        }
        if known.len() >= MAX_HOSTS {
            known.clear();
        }
        let found = Arc::default();
        let lookup = Lookup {
            started: Instant::now(),
            found: Arc::clone(&found),
        };
        known.insert(name.as_str().to_owned(), lookup);
        found
    }
}

type BoxError = Box<dyn std::error::Error + Send + Sync>;

impl Service<Name> for Resolver {
    type Response = std::vec::IntoIter<SocketAddr>;
    type Error = BoxError;
    type Future = Pin<Box<dyn Future<Output = Result<Self::Response, BoxError>> + Send>>;

    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), BoxError>> {
        self.system.poll_ready(cx).map_err(Into::into)
    }

    fn call(&mut self, name: Name) -> Self::Future {
        let lookup = self.lookup(&name);
        let mut system = self.system.clone();
        let block = self.block_private;
        Box::pin(async move {
            // A failure is not kept: the next request asks again.
            let found = lookup
                .get_or_try_init(async || Ok::<_, BoxError>(system.call(name).await?.collect()))
                .await?;
            let mut found = found.clone();
            let any = !found.is_empty();
            found.retain(|addr| !block || is_public(addr.ip()));
            if any && found.is_empty() {
                return Err(Blocked.into());
            }
            Ok(found.into_iter())
        })
    }
}

/// Ports of services that are not websites, from the Fetch standard. Browsers
/// refuse them, as a request can look like a command to a mail server.
const BAD_PORTS: &[u16] = &[
    0, 1, 7, 9, 11, 13, 15, 17, 19, 20, 21, 22, 23, 25, 37, 42, 43, 53, 69, 77, 79, 87, 95, 101,
    102, 103, 104, 109, 110, 111, 113, 115, 117, 119, 123, 135, 137, 139, 143, 161, 179, 389, 427,
    465, 512, 513, 514, 515, 526, 530, 531, 532, 540, 548, 554, 556, 563, 587, 601, 636, 989, 990,
    993, 995, 1719, 1720, 1723, 2049, 3659, 4045, 4190, 5060, 5061, 6000, 6566, 6665, 6666, 6667,
    6668, 6669, 6679, 6697, 10080,
];

/// The port of `url`, when browsers do not connect to it.
pub(crate) fn bad_port(url: &Url) -> Option<u16> {
    url.port().filter(|port| BAD_PORTS.contains(port))
}

/// True when the URL names a private address directly. The connector never
/// asks the resolver about those.
pub(crate) fn names_private_address(url: &Url) -> bool {
    match url.host() {
        Some(Host::Ipv4(ip)) => !is_public(ip.into()),
        Some(Host::Ipv6(ip)) => !is_public(ip.into()),
        _ => false,
    }
}

/// True when a request failed because of [`Blocked`].
pub(crate) fn was_blocked(err: &(dyn std::error::Error + 'static)) -> bool {
    std::iter::successors(Some(err), |e| e.source()).any(|e| e.is::<Blocked>())
}

/// True for addresses on the public internet: not loopback, link-local
/// (cloud metadata), private, carrier, multicast, test or reserved ranges.
fn is_public(ip: IpAddr) -> bool {
    match ip.to_canonical() {
        IpAddr::V4(ip) => is_public_v4(ip),
        IpAddr::V6(ip) => is_public_v6(ip),
    }
}

fn is_public_v4(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    !matches!(
        (a, b, c),
        (0 | 10 | 127 | 224..=255, ..)
            | (100, 64..=127, _)
            | (169, 254, _)
            | (172, 16..=31, _)
            | (192, 0, 0 | 2)
            | (192, 88, 99)
            | (192, 168, _)
            | (198, 18 | 19, _)
            | (198, 51, 100)
            | (203, 0, 113)
    )
}

fn is_public_v6(ip: Ipv6Addr) -> bool {
    let s = ip.segments();
    // NAT64 carries an IPv4 address in its last 32 bits.
    if s[..6] == [0x64, 0xff9b, 0, 0, 0, 0] {
        return is_public_v4(Ipv4Addr::from_bits(ip.to_bits() as u32));
    }
    // Only 2000::/3 is handed out; the rest is local, multicast or unused.
    // Inside it: tunnels and protocol use, documentation, and 6to4.
    s[0] & 0xe000 == 0x2000
        && !(s[0] == 0x2001 && (s[1] < 0x200 || s[1] == 0xdb8))
        && s[0] != 0x2002
        && !(s[0] == 0x3fff && s[1] < 0x1000)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[tokio::test]
    async fn requests_at_once_share_one_lookup() {
        let mut resolver = Resolver::new(false);
        let name = || "localhost".parse::<Name>().unwrap();
        let (a, b) = tokio::join!(resolver.clone().call(name()), resolver.call(name()));
        assert!(a.unwrap().eq(b.unwrap()));
        assert_eq!(resolver.known.lock().unwrap().len(), 1);
        assert!(resolver.lookup(&name()).initialized());

        let missing = || "missing.invalid".parse::<Name>().unwrap();
        assert!(resolver.call(missing()).await.is_err());
        assert!(!resolver.lookup(&missing()).initialized());

        let mut guarded = Resolver::new(true);
        for _ in 0..2 {
            let err = guarded.call(name()).await.unwrap_err();
            assert!(err.is::<Blocked>());
        }
    }

    #[test]
    fn private_and_special_addresses_are_not_public() {
        for ip in [
            "0.0.0.0",
            "10.1.2.3",
            "100.64.0.1",
            "127.0.0.1",
            "127.9.9.9",
            "169.254.169.254",
            "172.16.0.1",
            "172.31.255.255",
            "192.0.0.1",
            "192.168.1.1",
            "198.18.0.1",
            "224.0.0.1",
            "255.255.255.255",
            "::",
            "::1",
            "fe80::1",
            "fc00::1",
            "fd00:ec2::254",
            "ff02::1",
            "::ffff:127.0.0.1",
            "::ffff:10.0.0.1",
            "::127.0.0.1",
            "64:ff9b::a00:1",
            "2002:7f00:1::",
            "2001::1",
            "2001:db8::1",
        ] {
            assert!(!is_public(ip.parse().unwrap()), "{ip}");
        }
        for ip in [
            "1.1.1.1",
            "100.63.0.1",
            "172.15.0.1",
            "172.32.0.1",
            "192.167.1.1",
            "223.255.255.1",
            "2606:4700:4700::1111",
            "2001:4860:4860::8888",
            "::ffff:1.1.1.1",
            "64:ff9b::101:101",
        ] {
            assert!(is_public(ip.parse().unwrap()), "{ip}");
        }
    }
}
