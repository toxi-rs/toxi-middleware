use toxi_core::ToxiRequest;
#[cfg(test)]
use toxi_core::{ToxiResponse, Error as CoreError};
use tower::{Service, Layer};
use std::task::{Context, Poll};
use std::future::Future;
use std::pin::Pin;
use uuid::Uuid;

const REQUEST_ID_HEADER: &str = "x-request-id";

/// Longest id accepted from a caller. Anything longer is replaced, not
/// truncated: a prefix of someone else's id is worse than a fresh one.
const MAX_LEN: usize = 128;

/// The id for this request, in `http::Extensions`.
///
/// A newtype rather than a bare `String` because extensions are keyed by
/// type: a `String` in there collides with every other `String` any other
/// layer puts in.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct RequestId(pub String);

impl RequestId {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for RequestId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// Is this something safe to echo back and write to a log?
///
/// The id travels from a caller we do not control into response headers and
/// into every log line about the request. Visible ASCII only, and bounded,
/// so a log sink that is not escaping cannot be fed a newline and a forged
/// record, and a caller cannot make every line 64 KiB.
fn acceptable(candidate: &str) -> bool {
    !candidate.is_empty()
        && candidate.len() <= MAX_LEN
        && candidate
            .bytes()
            .all(|b| b.is_ascii_graphic() && b != b'"' && b != b'\\')
}

/// Request ID middleware
#[derive(Clone)]
pub struct RequestIdMiddleware<S> {
    inner: S,
}

impl<S> RequestIdMiddleware<S> {
    /// Create a new `RequestIdMiddleware` wrapping the inner service
    pub fn new(inner: S) -> Self {
        Self { inner }
    }
}

impl<S> Service<ToxiRequest> for RequestIdMiddleware<S>
where
    S: Service<ToxiRequest> + Clone + Send + 'static,
    S::Future: Send + 'static,
    S::Response: toxi_core::service::IntoServiceResponse,
    S::Error: Into<toxi_core::service::BoxError> + 'static,
{
    type Response = toxi_core::service::HttpResponse;
    type Error = toxi_core::Error;
    type Future = Pin<Box<dyn Future<Output = Result<Self::Response, Self::Error>> + Send>>;

    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        self.inner.poll_ready(cx).map_err(toxi_core::service::into_error)
    }

    fn call(&mut self, req: ToxiRequest) -> Self::Future {
        // Extract or generate request ID
        let request_id = req
            .headers()
            .get(REQUEST_ID_HEADER)
            .and_then(|h| h.to_str().ok())
            .filter(|candidate| acceptable(candidate))
            .map(|s| s.to_string())
            .unwrap_or_else(|| Uuid::new_v4().to_string());

        let mut inner = self.inner.clone();

        Box::pin(crate::error_response::outgoing(async move {
            let mut req = req;
            req.extensions_mut().insert(RequestId(request_id.clone()));
            // an error becomes its response here, so it carries the id too
            let mut response = match toxi_core::service::normalize(inner.call(req)).await {
                Ok(response) => response,
                Err(error) => crate::error_response::into_response(error),
            };

            // Add request ID to response headers
            if let Ok(header_value) = request_id.parse() {
                response.headers_mut().insert(REQUEST_ID_HEADER, header_value);
            }

            Ok(response)
        }))
    }
}

/// Layer for Request ID middleware
#[derive(Clone, Default)]
pub struct RequestIdLayer;

impl RequestIdLayer {
    /// Create a new `RequestIdLayer`
    pub fn new() -> Self {
        Self
    }
}

impl<S> Layer<S> for RequestIdLayer {
    type Service = RequestIdMiddleware<S>;

    fn layer(&self, inner: S) -> Self::Service {
        RequestIdMiddleware::new(inner)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_normal_id_is_kept() {
        assert!(acceptable("trace-abc-123"));
        assert!(acceptable("0cced0f1-cb46-4746-97e8-59aa5e4c952f"));
        assert!(acceptable(&"a".repeat(MAX_LEN)));
    }

    #[test]
    fn a_caller_cannot_forge_a_log_record() {
        // The id lands in response headers and in every log line about the
        // request. A quote or a space is enough to end a field and start
        // another one in half the log formats there are.
        assert!(!acceptable(r#"ok" level="FATAL"#));
        assert!(!acceptable("two words"));
        assert!(!acceptable("line\nbreak"));
        assert!(!acceptable("tab\there"));
        assert!(!acceptable("back\\slash"));
    }

    #[test]
    fn an_oversized_id_is_replaced_not_truncated() {
        assert!(!acceptable(&"a".repeat(MAX_LEN + 1)));
        assert!(!acceptable(&"a".repeat(64 * 1024)));
    }

    #[test]
    fn an_empty_id_is_not_an_id() {
        assert!(!acceptable(""));
    }

    #[derive(Clone)]
    struct Echo;

    impl Service<ToxiRequest> for Echo {
        type Response = ToxiResponse;
        type Error = CoreError;
        type Future =
            Pin<Box<dyn Future<Output = Result<ToxiResponse, CoreError>> + Send>>;

        fn poll_ready(&mut self, _cx: &mut Context<'_>) -> Poll<Result<(), CoreError>> {
            Poll::Ready(Ok(()))
        }

        fn call(&mut self, req: ToxiRequest) -> Self::Future {
            let seen = req
                .extensions()
                .get::<RequestId>()
                .map(|id| id.as_str().to_string())
                .unwrap_or_default();
            Box::pin(async move { Ok(ToxiResponse::text(seen)) })
        }
    }

    async fn round_trip(header: &str) -> (String, String) {
        use toxi_core::BodyExt;

        let mut svc = RequestIdMiddleware::new(Echo);
        let req = http::Request::builder()
            .uri("/x")
            .header(REQUEST_ID_HEADER, header)
            .body(toxi_core::types::Body::empty())
            .unwrap();
        let res = svc.call(req).await.unwrap();
        let echoed = res
            .headers()
            .get(REQUEST_ID_HEADER)
            .map(|v| v.to_str().unwrap().to_string())
            .unwrap_or_default();
        let body = res
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes();
        (echoed, String::from_utf8_lossy(&body).into_owned())
    }

    #[tokio::test]
    async fn a_hostile_header_does_not_come_back_out() {
        let hostile = "x".repeat(4096);
        let (echoed, seen) = round_trip(&hostile).await;
        assert_ne!(echoed, hostile, "a 4 KiB caller-supplied id was echoed back");
        assert_eq!(echoed, seen, "the handler and the response must agree");
        assert!(echoed.len() <= MAX_LEN);

        let (echoed, _) = round_trip(r#"ok" level="FATAL"#).await;
        assert_ne!(echoed, r#"ok" level="FATAL"#);
        assert!(acceptable(&echoed));
    }

    #[tokio::test]
    async fn a_sane_header_is_passed_through_untouched() {
        let (echoed, seen) = round_trip("trace-abc-123").await;
        assert_eq!(echoed, "trace-abc-123");
        assert_eq!(seen, "trace-abc-123");
    }
}
