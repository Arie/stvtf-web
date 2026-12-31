//! Asking other stv.tfs and sites over HTTP.

use std::time::Duration;

use anyhow::{Context, Result, bail};
use ureq::Body;
use ureq::http::Response;

/// An agent whose requests take at most `timeout` each and follow no redirect: a key or token
/// sent with one goes nowhere else.
pub(crate) fn agent(timeout: Duration) -> ureq::Agent {
    ureq::Agent::config_builder().timeout_global(Some(timeout)).max_redirects(0).build().into()
}

/// What is at `url`, within `within`. No redirect is followed: the hosts asked this way send
/// none, and one is no answer.
pub(crate) fn get(url: &str, within: Duration) -> Result<Response<Body>> {
    let answer = agent(within).get(url).call()?;
    if !answer.status().is_success() {
        bail!("{url} answered {}", answer.status());
    }
    Ok(answer)
}

/// The host of `url` if it is an https one with a plain name for a host: anything else (`?`,
/// `#`, `@`, a port) can put the real host elsewhere.
pub(crate) fn https_host(url: &str) -> Option<&str> {
    let host = url.strip_prefix("https://")?.split('/').next()?;
    crate::app::is_name(host, b".-").then_some(host)
}

/// The most redirects a download follows.
const MAX_HOPS: usize = 3;

/// Downloads from where `from` allows only, a redirect's target included.
pub(crate) struct Downloads {
    agent: ureq::Agent,
    from: fn(&str) -> bool,
}

impl Downloads {
    /// Each gets `connect` to connect, gives up once the answer stalls for `stalled`, and takes
    /// `within` in all.
    pub(crate) fn new(connect: Duration, stalled: Duration, within: Duration, from: fn(&str) -> bool) -> Downloads {
        let config = ureq::Agent::config_builder().timeout_connect(Some(connect)).timeout_per_read(Some(stalled));
        Downloads { agent: config.timeout_global(Some(within)).max_redirects(0).build().into(), from }
    }

    /// What is at `url`, or where that redirects to.
    pub(crate) fn get(&self, url: &str) -> Result<Response<Body>> {
        let mut url = url.to_string();
        for _ in 0..=MAX_HOPS {
            if !(self.from)(&url) {
                bail!("not fetched from {url}");
            }
            let answer = self.agent.get(&url).call()?;
            if !answer.status().is_redirection() {
                return Ok(answer);
            }
            let to = answer.headers().get("location").and_then(|l| l.to_str().ok()).context("redirected to nowhere")?;
            // A path is on the same host.
            let origin = url.splitn(4, '/').take(3).collect::<Vec<_>>().join("/");
            url = if to.starts_with('/') && !to.starts_with("//") { format!("{origin}{to}") } else { to.to_string() };
        }
        bail!("redirected too often")
    }
}

#[cfg(test)]
mod tests {
    use crate::sync::lock;
    use crate::testing::answering;

    #[test]
    fn a_redirect_is_not_followed() {
        let (there, asked) = answering("200 OK", "");
        let to: &str = Box::leak(format!("302 Found\r\nLocation: {there}/taken").into_boxed_str());
        let (here, _) = answering(to, "");
        let home = crate::replicated::Home::new(&here, "k3y");
        assert_eq!(home.get("/x").call().unwrap().status(), 302);
        assert!(lock(&asked).is_empty(), "the key went on");
    }

    #[test]
    fn a_download_follows_a_redirect_only_to_where_it_may_fetch_from() {
        use std::time::Duration;

        use super::{Downloads, get, https_host};
        let (there, asked) = answering("200 OK", "demo");
        let moved = |to: &str| answering(Box::leak(format!("302 Found\r\nLocation: {to}").into_boxed_str()), "").0;
        let within = Duration::from_secs(5);
        let anywhere = Downloads::new(within, within, within, |_| true);
        let body = |url: &str| anywhere.get(url).unwrap().into_body().read_to_string().unwrap();
        assert_eq!(body(&moved(&format!("{there}/file"))), "demo");
        // A path is on the same host: redirected there again, and in the end too often.
        let (round, around) = answering("302 Found\r\nLocation: /path", "");
        let lost = anywhere.get(&format!("{round}/x")).unwrap_err();
        assert!(format!("{lost:#}").contains("too often") && lock(&around)[1].starts_with("GET /path "), "{lost:#}");
        // Not to a host it may not fetch from, and a plain fetch follows none.
        let here = Downloads::new(within, within, within, |url| !url.contains("/taken"));
        let refused = here.get(&moved(&format!("{there}/taken"))).unwrap_err();
        assert!(format!("{refused:#}").contains("not fetched from"), "{refused:#}");
        assert!(get(&moved(&format!("{there}/taken")), within).is_err());
        assert_eq!(lock(&asked).len(), 1, "asked once, by the first");
        assert_eq!(https_host("https://static.demos.tf/7.dem"), Some("static.demos.tf"));
        assert_eq!(
            [https_host("http://demos.tf/7"), https_host("https://demos.tf@evil.example/"), https_host("https://demos.tf:81/")],
            [None; 3]
        );
    }
}
