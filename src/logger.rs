use std::task::{Context, Poll};
use std::time::Instant;
use tower::{Service, Layer};
use toxi_core::ToxiRequest;
use std::future::Future;
use std::pin::Pin;

/// Tower service that logs incoming requests and outgoing responses with timing.
///
/// One line per request through the `log` facade at `Info`, carrying the
/// method, path, status and duration in milliseconds. On an error the
/// error's own status and message go in instead of a response status.
///
/// The line ends with `rid=<id>` when a
/// [`RequestId`](crate::RequestId) is already in extensions, which means
/// [`RequestIdLayer`](crate::RequestIdLayer) has to sit outside this
/// layer. When info logging is off the layer hands back the inner future
/// untouched and allocates nothing.
///
/// # Example
///
/// ```rust,no_run
/// use toxi_core::{Request, Response, Result, Router};
/// use toxi_middleware::{LoggerLayer, RequestIdLayer, ServiceBuilder};
///
/// # async fn hello(_req: Request) -> Result<Response> { Ok(Response::text("hi")) }
/// # fn main() {
/// let mut router = Router::new();
/// router.get("/", hello);
///
/// let _service = ServiceBuilder::new()
///     .layer(RequestIdLayer::new())
///     .layer(LoggerLayer)
///     .service(router);
/// # }
/// ```
#[derive(Clone)]
pub struct Logger<S> {
    inner: S,
}

impl<S> Logger<S> {
    /// Create a new `Logger` wrapping the inner service.
    pub fn new(inner: S) -> Self {
        Self { inner }
    }
}

impl<S> Service<ToxiRequest> for Logger<S>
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
        // Deployments without a logger installed pay nothing: the method
        // clone and path allocation below exist only to format the log
        // line, so skip them entirely when info logging is disabled.
        if !log::log_enabled!(log::Level::Info) {
            return Box::pin(crate::error_response::outgoing(toxi_core::service::normalize(self.inner.call(req))));
        }

        let method = req.method().clone();
        let path = req.uri().path().to_string();
        // Without this the access log of a service behind two hops cannot
        // be joined to the log of the service in front of it. Present only
        // when RequestIdLayer is outside this one, which is the order that
        // makes sense anyway.
        let request_id = req
            .extensions()
            .get::<crate::request_id::RequestId>()
            .map(|id| format!(" rid={id}"))
            .unwrap_or_default();
        let start = Instant::now();
        let fut = toxi_core::service::normalize(self.inner.call(req));

        Box::pin(crate::error_response::outgoing(async move {
            let res = fut.await;
            let elapsed_ms = start.elapsed().as_millis();
            // Routed through the `log` facade rather than standard output:
            // unbuffered per-request writes stall the worker, and operators
            // without a logger installed pay nothing.
            match &res {
                Ok(response) => {
                    log::info!(
                        "{} {} {} ({}ms){}",
                        method, path, response.status(), elapsed_ms, request_id
                    );
                }
                Err(err) => {
                    log::info!(
                        "{} {} {} {} ({}ms){}",
                        method, path, err.status_code(), err, elapsed_ms, request_id
                    );
                }
            }
            res
        }))
    }
}

/// Tower layer that wraps a service with [`Logger`].
pub struct LoggerLayer;

impl<S> Layer<S> for LoggerLayer {
    type Service = Logger<S>;

    fn layer(&self, inner: S) -> Self::Service {
        Logger::new(inner)
    }
}
