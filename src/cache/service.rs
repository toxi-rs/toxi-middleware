//! The service: look in the store, call inwards on a miss, store what
//! comes back when that is safe.

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::{Context, Poll};

use http::Method;
use http_body::Body as _;
use http_body_util::BodyExt;
use tower::Service;
use toxi_core::types::Body;
use toxi_core::{Error as CoreError, ToxiRequest, ToxiResponse};

use super::policy::{self, Freshness};
use super::store::{Store, Stored};
use super::CacheConfig;

/// Serves a stored response when there is a live one, and stores what the
/// inner service returns when that is safe to do.
///
/// `Clone`, and it takes a `ToxiRequest`, so it goes anywhere in a
/// `ServiceBuilder` chain. Every clone shares the one store held by the
/// [`CacheLayer`](super::CacheLayer) that built it.
#[derive(Clone)]
pub struct CacheMiddleware<S> {
    pub(super) inner: S,
    pub(super) config: CacheConfig,
    pub(super) store: Arc<Mutex<Store>>,
}

/// A thread that panicked holding the lock has not corrupted a cache: the
/// worst in there is an entry someone has to fetch again.
fn locked(store: &Arc<Mutex<Store>>) -> MutexGuard<'_, Store> {
    store.lock().unwrap_or_else(PoisonError::into_inner)
}

impl<S> Service<ToxiRequest> for CacheMiddleware<S>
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
        let mut inner = self.inner.clone();
        let config = self.config.clone();
        let store = Arc::clone(&self.store);

        Box::pin(crate::error_response::outgoing(async move {
            let freshness = policy::freshness(req.headers());
            if freshness == Freshness::Off || !config.allows(req.method()) {
                return toxi_core::service::normalize(inner.call(req)).await;
            }

            let (req, key) = keyed(req, config.max_body_bytes).await?;
            let Some(key) = key else {
                return toxi_core::service::normalize(inner.call(req)).await;
            };

            if freshness == Freshness::Stored {
                // The guard goes out of scope at the end of this statement,
                // which is what keeps the future Send.
                let hit = locked(&store).get(&key).map(Stored::replay);
                if let Some(response) = hit {
                    return Ok(response);
                }
            }

            let response = toxi_core::service::normalize(inner.call(req)).await?;
            keep(response, &key, &config, &store).await
        }))
    }
}

/// The key for this request, and the request to pass on.
///
/// `None` for the key means this one is not cacheable: a header that is not
/// readable as text, or a POST whose body is streamed or too large to hold.
async fn keyed(
    req: ToxiRequest,
    limit: usize,
) -> Result<(ToxiRequest, Option<String>), CoreError> {
    let Some(key) = policy::key(req.method(), req.uri(), req.headers()) else {
        return Ok((req, None));
    };
    if req.method() != Method::POST {
        return Ok((req, Some(key)));
    }

    // Two POSTs to one URI differ only in the body, so the body is part of
    // the key or the second caller is handed the first one's answer.
    let (parts, body) = req.into_parts();
    let fits = body
        .size_hint()
        .exact()
        .is_some_and(|len| len <= limit as u64);
    if !fits {
        return Ok((ToxiRequest::from_parts(parts, body), None));
    }

    let bytes = body
        .collect()
        .await
        .map_err(|e| CoreError::InternalServerError(format!("reading request body: {e}")))?
        .to_bytes();
    let key = policy::with_body(key, &bytes);
    Ok((ToxiRequest::from_parts(parts, Body::from(bytes)), Some(key)))
}

/// Store the response if it is one a cache may keep, and hand it on either
/// way.
async fn keep(
    response: ToxiResponse,
    key: &str,
    config: &CacheConfig,
    store: &Arc<Mutex<Store>>,
) -> Result<ToxiResponse, CoreError> {
    if !policy::storable(response.status(), response.headers()) {
        return Ok(response);
    }
    let Some(ttl) = policy::ttl(response.headers(), config.default_ttl) else {
        return Ok(response);
    };

    let (parts, body) = response.0.into_parts();

    // A streamed body has no exact length, and the only way to find one out
    // is to hold all of it. It goes to the client untouched and unstored.
    let fits = body
        .size_hint()
        .exact()
        .is_some_and(|len| len <= config.max_body_bytes as u64);
    if !fits {
        return Ok(ToxiResponse(http::Response::from_parts(parts, body)));
    }

    let bytes = body
        .collect()
        .await
        .map_err(|e| CoreError::InternalServerError(format!("reading response body: {e}")))?
        .to_bytes();

    let entry = Stored::new(
        parts.status,
        parts.headers.clone(),
        bytes.clone(),
        ttl,
        key.len(),
    );
    locked(store).insert(key, entry);

    Ok(ToxiResponse(http::Response::from_parts(
        parts,
        Body::from(bytes),
    )))
}
