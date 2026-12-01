//! Asking other stv.tfs and sites over HTTP.

use std::time::Duration;

/// An agent whose requests take at most `timeout` each and follow no redirect: a key or token
/// sent with one goes nowhere else.
pub(crate) fn agent(timeout: Duration) -> ureq::Agent {
    ureq::AgentBuilder::new().timeout(timeout).redirects(0).build()
}
