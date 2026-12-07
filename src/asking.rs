//! Asking other stv.tfs and sites over HTTP.

use std::time::Duration;

/// An agent whose requests take at most `timeout` each and follow no redirect: a key or token
/// sent with one goes nowhere else.
pub(crate) fn agent(timeout: Duration) -> ureq::Agent {
    ureq::Agent::config_builder().timeout_global(Some(timeout)).max_redirects(0).build().into()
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
}
