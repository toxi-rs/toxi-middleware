use toxi_core::{ToxiRequest, Error as CoreError};
use tower::{Service, Layer};
use std::task::{Context, Poll};
use std::future::Future;
use std::pin::Pin;


use base64::{Engine as _, engine::general_purpose};
use rand::Rng;

mod token;
pub use token::{CsrfToken, CSRF_FORM_FIELD};

const CSRF_TOKEN_HEADER: &str = "x-csrf-token";
const CSRF_COOKIE_NAME: &str = "csrf_token";

/// Double submit CSRF check.
///
/// `POST`, `PUT`, `DELETE` and `PATCH` have to carry the same token as the
/// `csrf_token` cookie, either in the `x-csrf-token` header or, for an HTML
/// form, in a `csrf_token` form field (urlencoded or multipart). Anything
/// else, and anything under an exempt path prefix, passes through. A
/// missing token is `Error::BadRequest("Missing CSRF token")` and a
/// mismatch is `Error::BadRequest("Invalid CSRF token")`, both before the
/// handler runs. The comparison runs over the whole value without an
/// early exit.
///
/// A request arriving with no `csrf_token` cookie gets one on the
/// response: `token_length` random bytes, url-safe base64 without
/// padding, with `HttpOnly`, `Secure`, `SameSite=Strict` and `Path=/`.
/// Page JavaScript cannot read it, so the handler renders the token into
/// the page: take a [`CsrfToken`] argument and put
/// [`CsrfToken::hidden_input`] inside the form, or the token in a meta tag
/// for `fetch` to send back in the header.
///
/// To find the form field the layer reads the body, under the server's
/// body limit, and hands it on to the handler unchanged. A request that
/// sends the header is not read.
#[derive(Clone)]
pub struct CsrfMiddleware<S> {
    inner: S,
    config: CsrfConfig,
}

/// Configuration for the CSRF protection middleware.
#[derive(Clone, Debug)]
pub struct CsrfConfig {
    /// Bytes of randomness behind an issued token, before encoding.
    /// Floored at 16.
    pub token_length: usize,
    /// Paths to skip, matched with `starts_with`, so a trailing slash is
    /// the difference between `/web` and `/webhooks/`.
    pub exempt_paths: Vec<String>,
}

impl Default for CsrfConfig {
    fn default() -> Self {
        Self {
            token_length: 32,
            exempt_paths: vec![],
        }
    }
}

impl<S> CsrfMiddleware<S> {
    /// Create a new `CsrfMiddleware` with the given configuration
    pub fn new(inner: S, config: CsrfConfig) -> Self {
        Self { inner, config }
    }

    fn is_exempt(&self, path: &str) -> bool {
        self.config.exempt_paths.iter().any(|exempt| path.starts_with(exempt))
    }

    fn generate_token(len: usize) -> String {
        // One RNG draw fills the whole buffer. The previous form built a
        // fresh generator per byte, paying setup cost thirty-two times.
        let mut bytes = vec![0u8; len.max(16)];
        rand::rng().fill(&mut bytes[..]);
        // Unpadded, so the value carries no '=' and survives a cookie
        // split on the first one.
        general_purpose::URL_SAFE_NO_PAD.encode(bytes)
    }

    /// Compare tokens without early exit so matching time does not reveal
    /// how many leading bytes are correct.
    fn verify_token(token: &str, cookie_token: &str) -> bool {
        let (a, b) = (token.as_bytes(), cookie_token.as_bytes());
        if a.len() != b.len() {
            return false;
        }
        let mut diff = 0u8;
        for i in 0..a.len() {
            diff |= a[i] ^ b[i];
        }
        diff == 0
    }
}

impl<S> Service<ToxiRequest> for CsrfMiddleware<S>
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

    fn call(&mut self, mut req: ToxiRequest) -> Self::Future {
        let method = req.method().clone();
        let unsafe_method = matches!(method.as_str(), "POST" | "PUT" | "DELETE" | "PATCH");
        let needs_check = unsafe_method && !self.is_exempt(req.uri().path());

        let header_token = req
            .headers()
            .get(CSRF_TOKEN_HEADER)
            .and_then(|h| h.to_str().ok())
            .map(|s| s.to_string());

        // a cookie that is not one of ours is treated as no cookie
        let cookie_token = req
            .headers()
            .get("cookie")
            .and_then(|h| h.to_str().ok())
            .and_then(token_from_cookies)
            .filter(|t| token::well_formed(t));

        let issued = cookie_token
            .is_none()
            .then(|| CsrfMiddleware::<S>::generate_token(self.config.token_length));
        let page_token = cookie_token.clone().or_else(|| issued.clone()).unwrap_or_default();
        req.extensions_mut().insert(CsrfToken(page_token));

        let mut inner = self.inner.clone();

        Box::pin(crate::error_response::outgoing(async move {
            if needs_check {
                let sent = match header_token {
                    Some(t) => Some(t),
                    None => token::from_form(&mut req).await?,
                };
                match (sent, cookie_token) {
                    (Some(sent), Some(cookie)) => {
                        if !CsrfMiddleware::<S>::verify_token(&sent, &cookie) {
                            return Err(CoreError::BadRequest("Invalid CSRF token".to_string()));
                        }
                    }
                    _ => return Err(CoreError::BadRequest("Missing CSRF token".to_string())),
                }
            }

            let mut response = toxi_core::service::normalize(inner.call(req)).await?;

            // the same token the handler was given, so a page rendered on
            // this response matches the cookie it sets
            if let Some(new_token) = issued {
                let cookie_value = format!(
                    "{CSRF_COOKIE_NAME}={new_token}; HttpOnly; Secure; SameSite=Strict; Path=/"
                );
                if let Ok(value) = cookie_value.parse() {
                    // Append: the handler may have set a cookie of its own,
                    // and insert would drop it.
                    response.headers_mut().append("set-cookie", value);
                }
            }

            Ok(response)
        }))
    }
}

/// Layer for CSRF middleware
#[derive(Clone)]
pub struct CsrfLayer {
    config: CsrfConfig,
}

impl CsrfLayer {
    /// Create a new `CsrfLayer` with the given configuration
    pub fn new(config: CsrfConfig) -> Self {
        Self { config }
    }

    /// Create a new `CsrfLayer` with default settings
    pub fn with_defaults() -> Self {
        Self {
            config: CsrfConfig::default(),
        }
    }
}

impl<S> Layer<S> for CsrfLayer {
    type Service = CsrfMiddleware<S>;

    fn layer(&self, inner: S) -> Self::Service {
        CsrfMiddleware::new(inner, self.config.clone())
    }
}

/// The `csrf_token` value out of a `Cookie` header.
///
/// Splits on the first `=` only, because a cookie value may contain one,
/// and matches the name exactly so `csrf_token_other` is a different
/// cookie.
fn token_from_cookies(cookies: &str) -> Option<String> {
    cookies.split(';').find_map(|pair| {
        let (name, value) = pair.trim().split_once('=')?;
        (name == CSRF_COOKIE_NAME).then(|| value.trim().to_string())
    })
}

#[cfg(test)]
mod service_tests;

#[cfg(test)]
mod tests {
    use super::*;

    /// The value the browser holds is the value the server reads back.
    /// Anything less and a correct client cannot pass the check.
    #[test]
    fn a_cookie_round_trips_whole() {
        let token = CsrfMiddleware::<()>::generate_token(32);
        let header = format!("{CSRF_COOKIE_NAME}={token}");
        assert_eq!(token_from_cookies(&header).as_deref(), Some(token.as_str()));
        assert!(CsrfMiddleware::<()>::verify_token(
            &token,
            &token_from_cookies(&header).unwrap()
        ));
    }

    /// Padding is where the round trip used to lose a character.
    #[test]
    fn a_value_holding_an_equals_sign_survives() {
        let header = format!("{CSRF_COOKIE_NAME}=abc==");
        assert_eq!(token_from_cookies(&header).as_deref(), Some("abc=="));
    }

    #[test]
    fn the_issued_token_carries_no_padding() {
        for len in [16usize, 32, 64] {
            let token = CsrfMiddleware::<()>::generate_token(len);
            assert!(!token.contains('='), "{token}");
            assert!(!token.is_empty());
        }
    }

    #[test]
    fn the_configured_length_is_used() {
        let short = CsrfMiddleware::<()>::generate_token(16);
        let long = CsrfMiddleware::<()>::generate_token(64);
        assert!(long.len() > short.len(), "{} vs {}", long.len(), short.len());
    }

    /// A cookie whose name merely starts the same is a different cookie.
    #[test]
    fn a_similarly_named_cookie_is_not_taken() {
        let header = "csrf_token_other=nope; other=x";
        assert_eq!(token_from_cookies(header), None);
    }

    #[test]
    fn it_finds_the_token_among_others() {
        let header = "session=abc; csrf_token=wanted; theme=dark";
        assert_eq!(token_from_cookies(header).as_deref(), Some("wanted"));
    }

    #[test]
    fn a_header_with_no_csrf_cookie_is_none() {
        assert_eq!(token_from_cookies("session=abc; theme=dark"), None);
        assert_eq!(token_from_cookies(""), None);
    }
}
