//! The headers that tell a browser what a page of ours may do, set with tower-http.

use axum::http::header::{self, HeaderValue};
use tower_http::set_header::SetResponseHeaderLayer;

type Set = SetResponseHeaderLayer<HeaderValue>;

/// What a page may load: only our own files, no inline script. Styles also from `style`
/// attributes, which the feed and the HUD write; pictures also from `data:` (icons in the CSS, a
/// camera's snapshot). Forms post to us only, and `<base>` stays ours.
macro_rules! policy {
    () => {
        "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; style-src-elem 'self'; \
         img-src 'self' data:; object-src 'none'; base-uri 'self'; form-action 'self'"
    };
}
const POLICY: &str = policy!();
/// The same for a page no other site may frame.
const POLICY_UNFRAMED: &str = concat!(policy!(), "; frame-ancestors 'none'");

/// 30 days, this host only, not for browsers' preload lists.
const HTTPS_ONLY: &str = "max-age=2592000";

/// On every answer: the policy (unless a route set its own), links elsewhere carry no address of
/// ours (a match's or room's link is all it takes to watch), and where a site with https is in
/// front (`https`), browsers are told to come back over https only.
pub(super) fn headers(https: bool) -> (Set, Set, SetResponseHeaderLayer<Option<HeaderValue>>) {
    (
        SetResponseHeaderLayer::if_not_present(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static(POLICY)),
        SetResponseHeaderLayer::overriding(header::REFERRER_POLICY, HeaderValue::from_static("same-origin")),
        SetResponseHeaderLayer::overriding(header::STRICT_TRANSPORT_SECURITY, https.then(|| HeaderValue::from_static(HTTPS_ONLY))),
    )
}

/// On the pages that act for whoever opens them: no other site frames them.
pub(super) fn unframed() -> (Set, Set) {
    (
        SetResponseHeaderLayer::overriding(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY")),
        SetResponseHeaderLayer::overriding(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static(POLICY_UNFRAMED)),
    )
}
