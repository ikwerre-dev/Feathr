//! Well-known hosts that only serve ads or watch visitors.
//!
//! Pages work the same without them, so [`Fetcher::without_trackers`]
//! refuses them to save time. The list is short on purpose: a few companies
//! are on most websites, and a host that also serves something people want to
//! see, such as the company's own website, must not be here.

#[cfg(doc)]
use crate::Fetcher;
use url::Url;

/// Each entry covers its subdomains. Sorted.
const HOSTS: &[&str] = &[
    "2mdn.net",
    "3lift.com",
    "adform.net",
    "adnxs.com",
    "ads.pubmatic.com",
    "ads.rubiconproject.com",
    "adsafeprotected.com",
    "adsrvr.org",
    "adsystem.com",
    "agkn.com",
    "amazon-adsystem.com",
    "amplify.outbrain.com",
    "analytics.tiktok.com",
    "analytics.twitter.com",
    "analytics.yahoo.com",
    "api-js.mixpanel.com",
    "api.amplitude.com",
    "api.permutive.com",
    "api.segment.io",
    "app-measurement.com",
    "bat.bing.com",
    "bidswitch.net",
    "bluekai.com",
    "bounceexchange.com",
    "c.statcounter.com",
    "casalemedia.com",
    "cdn.amplitude.com",
    "cdn.branch.io",
    "cdn.doubleverify.com",
    "cdn.mixpanel.com",
    "cdn.mouseflow.com",
    "cdn.parsely.com",
    "cdn.permutive.com",
    "cdn.segment.com",
    "cdn.taboola.com",
    "chartbeat.net",
    "clarity.ms",
    "cloudflareinsights.com",
    "connect.facebook.net",
    "contentsquare.net",
    "contextual.media.net",
    "criteo.net",
    "crwdcntrl.net",
    "demdex.net",
    "dotmetrics.net",
    "doubleclick.net",
    "dynamic.criteo.com",
    "edge.fullstory.com",
    "everesttech.net",
    "exelator.com",
    "google-analytics.com",
    "googleadservices.com",
    "googlesyndication.com",
    "googletagmanager.com",
    "googletagservices.com",
    "gum.criteo.com",
    "heapanalytics.com",
    "hotjar.io",
    "hs-analytics.net",
    "imrworldwide.com",
    "indexww.com",
    "krxd.net",
    "matomo.cloud",
    "mc.yandex.ru",
    "moatads.com",
    "mxpnl.com",
    "nr-data.net",
    "omtrdc.net",
    "openx.net",
    "pixel.wp.com",
    "quantcount.com",
    "quantserve.com",
    "rlcdn.com",
    "s.adroll.com",
    "scorecardresearch.com",
    "script.crazyegg.com",
    "script.hotjar.com",
    "sharethrough.com",
    "smartadserver.com",
    "snap.licdn.com",
    "static.ads-twitter.com",
    "static.chartbeat.com",
    "static.hotjar.com",
    "stats.wp.com",
    "teads.tv",
    "tr.snapchat.com",
    "trc.taboola.com",
    "websdk.appsflyer.com",
    "widgets.outbrain.com",
    "yieldmo.com",
    "zemanta.com",
];

/// Whether `url` belongs to a host on the list.
pub(crate) fn is_tracker(url: &Url) -> bool {
    let Some(mut name) = url.domain() else {
        return false;
    };
    loop {
        if HOSTS.contains(&name) {
            return true;
        }
        match name.split_once('.') {
            Some((_, parent)) => name = parent,
            None => return false,
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn listed_hosts_and_their_subdomains_are_trackers() {
        let tracker = |url: &str| is_tracker(&Url::parse(url).unwrap());
        assert!(tracker("https://www.googletagmanager.com/gtag/js?id=1"));
        assert!(tracker("https://doubleclick.net/"));
        assert!(!tracker("https://notdoubleclick.net/"));
        assert!(!tracker("https://doubleclick.net.shop.test/"));
        assert!(!tracker("https://www.facebook.net/"));
        assert!(!tracker("http://127.0.0.1/doubleclick.net"));
    }

    #[test]
    fn the_list_is_sorted_and_has_no_repeats() {
        assert!(HOSTS.is_sorted_by(|a, b| a < b));
    }
}
