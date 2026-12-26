//! Rate limiting per client address: a token bucket that refills evenly
//! over a minute.

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use axum::extract::{ConnectInfo, Request, State};
use axum::http::{Extensions, HeaderMap, HeaderName, HeaderValue, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};

use crate::{ApiError, ApiErrorBody};

/// Most clients remembered; past this the one idle longest is forgotten.
const MAX_CLIENTS: usize = 10_000;
/// Live views one client may have open at once.
pub(crate) const STREAMS_PER_CLIENT: usize = 2;

/// Settings of the HTTP server.
#[derive(Debug, Clone, Default)]
pub struct ServerOptions {
    /// Requests each client address may make per minute; `None` for no
    /// limit. A batch counts once per URL, a live view as five and a run once
    /// more for every ten steps. With a limit, clients also have at most
    /// [`SESSIONS_PER_CLIENT`](crate::SESSIONS_PER_CLIENT) sessions and only
    /// get back plans of their own.
    pub rate_limit: Option<u32>,
    /// Seconds of live view each client address gets per day (UTC), counted
    /// from the first picture; `None` for no limit.
    pub live_per_day: Option<u32>,
    /// Take the client address from the last `X-Forwarded-For` entry. Only
    /// for servers reachable solely through a proxy that sets it, as clients
    /// can write anything there themselves.
    pub trust_proxy: bool,
    /// Take the client address from this header, which the proxy in front
    /// sets itself. Goes before `trust_proxy`, with the same caveat.
    pub client_ip_header: Option<HeaderName>,
    /// Also serve the files in this directory as a website, with the API
    /// under `/api` as the demo expects.
    pub web_dir: Option<PathBuf>,
    /// Only answer requests with this in `Authorization: Bearer …`, except
    /// for `/health` and the website.
    pub token: Option<String>,
}

struct Client {
    tokens: f64,
    at: Instant,
    streams: usize,
    /// Live view used on `day`.
    watched: Duration,
    day: u64,
}

pub(crate) struct Limiter {
    per_minute: Option<f64>,
    live_per_day: Option<Duration>,
    trust_proxy: bool,
    client_ip_header: Option<HeaderName>,
    clients: Mutex<HashMap<IpAddr, Client>>,
}

/// The address a request is counted against.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct ClientAddr(IpAddr);

/// A live view being counted; dropping it frees the place.
pub(crate) struct StreamSlot(Arc<Limiter>, IpAddr);

impl StreamSlot {
    /// Counts `time` as watched; see [`Limiter::watch`].
    pub(crate) fn watch(&self, time: Duration) -> Option<Duration> {
        self.0.watch(self.1, time)
    }
}

/// Seconds in a day.
const DAY: u64 = 86_400;

fn unix_seconds() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |t| t.as_secs())
}

impl Drop for StreamSlot {
    fn drop(&mut self) {
        if let Some(client) = self.0.lock().get_mut(&self.1) {
            client.streams = client.streams.saturating_sub(1);
        }
    }
}

impl Limiter {
    pub(crate) fn new(options: ServerOptions) -> Self {
        Self {
            per_minute: options.rate_limit.map(|n| f64::from(n.max(1))),
            live_per_day: options.live_per_day.map(|s| Duration::from_secs(s.into())),
            trust_proxy: options.trust_proxy,
            client_ip_header: options.client_ip_header,
            clients: Mutex::default(),
        }
    }

    /// Whether clients are strangers to each other, who must not be able to
    /// use everything up or see each other's data.
    pub(crate) fn is_public(&self) -> bool {
        self.per_minute.is_some()
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<IpAddr, Client>> {
        self.clients.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn client_entry<'a>(
        &self,
        clients: &'a mut HashMap<IpAddr, Client>,
        ip: IpAddr,
        now: Instant,
    ) -> &'a mut Client {
        if clients.len() >= MAX_CLIENTS && !clients.contains_key(&ip) {
            let idle = clients.iter().filter(|(_, c)| c.streams == 0);
            if let Some(oldest) = idle.min_by_key(|(_, c)| c.at).map(|(ip, _)| *ip) {
                clients.remove(&oldest);
            }
        }
        let today = unix_seconds() / DAY;
        let client = clients.entry(ip).or_insert(Client {
            tokens: self.per_minute.unwrap_or_default(),
            at: now,
            streams: 0,
            watched: Duration::ZERO,
            day: today,
        });
        if client.day != today {
            client.day = today;
            client.watched = Duration::ZERO;
        }
        client
    }

    /// Adds `time` to the live view the client has used today and returns
    /// what is left, or `None` when there is no limit.
    fn watch(&self, ip: IpAddr, time: Duration) -> Option<Duration> {
        let limit = self.live_per_day?;
        let mut clients = self.lock();
        let client = self.client_entry(&mut clients, ip, Instant::now());
        client.watched += time;
        Some(limit.saturating_sub(client.watched))
    }

    /// Takes `cost` from the client's budget and returns what is left, or
    /// `None` when there is no limit. `paid` is what this request has cost
    /// so far: together they must fit in a full budget, or it never could.
    pub(crate) fn charge(
        &self,
        ClientAddr(ip): ClientAddr,
        paid: usize,
        cost: usize,
    ) -> Result<Option<u32>, ApiError> {
        let Some(limit) = self.per_minute else {
            return Ok(None);
        };
        if (paid + cost) as f64 > limit {
            return Err(ApiError {
                retry_after: None,
                status: StatusCode::PAYLOAD_TOO_LARGE,
                body: ApiErrorBody {
                    code: "over_rate_limit",
                    message: format!("this needs more than the {limit} requests allowed a minute"),
                },
            });
        }
        let cost = cost as f64;
        let now = Instant::now();
        let mut clients = self.lock();
        let client = self.client_entry(&mut clients, ip, now);
        let refill = now.duration_since(client.at).as_secs_f64() * limit / 60.0;
        client.tokens = (client.tokens + refill).min(limit);
        client.at = now;
        if client.tokens < cost {
            let wait = ((cost - client.tokens) * 60.0 / limit).ceil() as u64;
            return Err(ApiError {
                retry_after: Some(wait),
                status: StatusCode::TOO_MANY_REQUESTS,
                body: ApiErrorBody {
                    code: "rate_limited",
                    message: format!("too many requests; try again in {wait} s"),
                },
            });
        }
        client.tokens -= cost;
        Ok(Some(client.tokens as u32))
    }

    /// Counts a live view against the client, on top of its request.
    /// Refuses one with no live view left today.
    pub(crate) fn start_stream(self: &Arc<Self>, addr: ClientAddr) -> Result<StreamSlot, ApiError> {
        if self.watch(addr.0, Duration::ZERO) == Some(Duration::ZERO) {
            let limit = self.live_per_day.unwrap_or_default().as_secs();
            return Err(ApiError {
                retry_after: Some(DAY - unix_seconds() % DAY),
                status: StatusCode::TOO_MANY_REQUESTS,
                body: ApiErrorBody {
                    code: "daily_limit",
                    message: format!("you have used today's {limit} seconds of live view"),
                },
            });
        }
        if self.per_minute.is_some() || self.live_per_day.is_some() {
            if self.lock().get(&addr.0).map_or(0, |c| c.streams) >= STREAMS_PER_CLIENT {
                return Err(ApiError {
                    retry_after: None,
                    status: StatusCode::TOO_MANY_REQUESTS,
                    body: ApiErrorBody {
                        code: "too_many_streams",
                        message: format!("at most {STREAMS_PER_CLIENT} live views each"),
                    },
                });
            }
            self.charge(addr, 1, 4)?;
            if let Some(client) = self.lock().get_mut(&addr.0) {
                client.streams += 1;
            }
        }
        Ok(StreamSlot(Arc::clone(self), addr.0))
    }

    fn client(&self, headers: &HeaderMap, extensions: &Extensions) -> ClientAddr {
        let named = || {
            let value = headers
                .get_all(self.client_ip_header.as_ref()?)
                .iter()
                .next_back()?;
            value.to_str().ok()?.trim().parse().ok()
        };
        let forwarded = || {
            let last = headers.get_all("x-forwarded-for").iter().next_back()?;
            last.to_str().ok()?.rsplit(',').next()?.trim().parse().ok()
        };
        let peer = || Some(extensions.get::<ConnectInfo<SocketAddr>>()?.0.ip());
        let ip = named()
            .or_else(|| self.trust_proxy.then(forwarded).flatten())
            .or_else(peer)
            .unwrap_or(IpAddr::V4(Ipv4Addr::UNSPECIFIED));
        ClientAddr(match ip.to_canonical() {
            // One IPv6 customer usually holds a whole /64.
            IpAddr::V6(v6) => Ipv6Addr::from_bits(v6.to_bits() >> 64 << 64).into(),
            v4 => v4,
        })
    }
}

/// Middleware: counts the request, and reports the budget in
/// `x-ratelimit-limit` and `x-ratelimit-remaining`.
pub(crate) async fn count(
    State(limiter): State<Arc<Limiter>>,
    mut request: Request,
    next: Next,
) -> Response {
    let addr = limiter.client(request.headers(), request.extensions());
    request.extensions_mut().insert(addr);
    if let Err(refused) = limiter.charge(addr, 0, 1) {
        return refused.into_response();
    }
    let mut response = next.run(request).await;
    // Charging nothing reads what is left after any extra the handler took.
    if let (Some(limit), Ok(Some(left))) = (limiter.per_minute, limiter.charge(addr, 0, 0)) {
        let headers = response.headers_mut();
        headers.insert("x-ratelimit-limit", HeaderValue::from(limit as u64));
        headers.insert("x-ratelimit-remaining", HeaderValue::from(left));
    }
    response
}
