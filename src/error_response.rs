//! Turning an error from further in into the response it would become.

use toxi_core::{Error, ToxiResponse};

/// The same response the server would send for `error`.
///
/// Once a layer answers with this, the server sees a response and not an
/// error, so its usual failure log line is written here instead.
pub(crate) fn into_response(error: Error) -> ToxiResponse {
    if error.is_server_error() {
        let mut chain = String::new();
        let mut source = std::error::Error::source(&error);
        while let Some(cause) = source {
            chain.push_str("\n  caused by: ");
            chain.push_str(&cause.to_string());
            source = cause.source();
        }
        log::error!("{} {error}{chain}", error.status_code().as_u16());
    }
    ToxiResponse::from(error)
}

/// What every layer here answers with: `http::Response<Body>`, so a
/// tower-http layer can sit outside it.
pub(crate) async fn outgoing<F>(work: F) -> Result<toxi_core::service::HttpResponse, Error>
where
    F: std::future::Future<Output = Result<ToxiResponse, Error>>,
{
    work.await.map(ToxiResponse::into_inner)
}
