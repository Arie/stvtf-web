//! Answers to requests, and the early ones that end a request before its work.

use std::sync::Arc;

use anyhow::Result;
use axum::Json;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};

use crate::app::App;
use crate::matches::recording::Mark;

/// A handler's answer, or the answer that ended the request early: a refusal, a redirect, a fault.
pub(crate) type Answered = Result<Response, Early>;

pub(crate) struct Early(pub(crate) Box<Response>);

impl IntoResponse for Early {
    fn into_response(self) -> Response {
        *self.0
    }
}

/// The app, as every handler has it.
pub(crate) type Shared = Arc<App>;

impl From<Response> for Early {
    fn from(response: Response) -> Self {
        Early(Box::new(response))
    }
}

/// A fault: logged and told to Sentry, and answered with a bare `500`.
impl From<anyhow::Error> for Early {
    fn from(e: anyhow::Error) -> Self {
        crate::report::failed(&e);
        StatusCode::INTERNAL_SERVER_ERROR.into_response().into()
    }
}

impl From<std::io::Error> for Early {
    fn from(e: std::io::Error) -> Self {
        anyhow::Error::from(e).into()
    }
}

/// `pairs` as a query string.
pub(super) fn query_of(pairs: &[(&str, &str)]) -> String {
    serde_urlencoded::to_string(pairs).unwrap_or_default()
}

/// The marks from the one `asked` names onward, and how many there are in all.
pub(super) fn marks_from(asked: &super::asked::Marks, marks: impl FnOnce(usize) -> (Vec<Mark>, usize)) -> Response {
    let (marks, all) = marks(asked.from());
    Json(serde_json::json!({ "marks": marks, "all": all })).into_response()
}

/// `204` when `done` is `Ok`, else `400` with the reason.
pub(super) fn done(done: Result<()>) -> Response {
    match done {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, format!("{e:#}")).into_response(),
    }
}

pub(super) fn unix_now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

#[cfg(test)]
mod tests {
    use anyhow::Context;

    use super::*;

    #[test]
    fn a_fault_is_told_with_its_causes_and_answered_bare() {
        let failed = || -> Result<()> { Err(std::io::Error::other("disk full")).context("cannot keep a test's match") };
        let mut answer = None;
        let events = sentry::test::with_captured_events(|| answer = Some(Early::from(failed().unwrap_err()).into_response()));
        let answer = answer.unwrap();
        assert_eq!(answer.status(), StatusCode::INTERNAL_SERVER_ERROR);
        let told: Vec<_> = events[0].exception.iter().filter_map(|e| e.value.as_deref()).collect();
        assert_eq!(told, ["disk full", "cannot keep a test's match"]);
    }
}
