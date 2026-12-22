use toxi_core::{ToxiRequest, ToxiResponse, Error as CoreError};
use tower::{Service, Layer};
use std::task::{Context, Poll};
use std::future::Future;
use std::pin::Pin;


use base64::{Engine as _, engine::general_purpose};
use rand::Rng;

const CSRF_TOKEN_HEADER: &str = "x-csrf-token";
const CSRF_COOKIE_NAME: &str = "csrf_token";

/// Double submit CSRF check.
///
/// `POST`, `PUT`, `DELETE` and `PATCH` have to carry the same token in the
/// `x-csrf-token` header and in a `csrf_token` cookie; anything else, and
/// anything under an exempt path prefix, passes through. A missing token
/// is `Error::BadRequest("Missing CSRF token")` and a mismatch is
/// `Error::BadRequest("Invalid CSRF token")`, both before the handler
/// runs. The comparison runs over the whole value without an early exit.
///
/// A request arriving with no `csrf_token` cookie gets one on the
/// response: 32 random bytes, standard base64, with `HttpOnly`,
/// `SameSite=Strict` and `Path=/`. Being `HttpOnly`, it is not readable
/// from page JavaScript, so render the token into the page server side for
/// the client to put in the header.
#[derive(Clone)]
pub struct CsrfMiddleware<S> {
    inner: S,
    config: CsrfConfig,
}

/// Configuration for the CSRF protection middleware.
#[derive(Clone, Debug)]
pub struct CsrfConfig {
    /// Carried on the config. The token the layer issues is 32 bytes.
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

    fn generate_token() -> String {
        // One RNG draw fills the whole buffer. The previous form built a
        // fresh generator per byte, paying setup cost thirty-two times.
        let random_bytes: [u8; 32] = rand::rng().random();
        general_purpose::STANDARD.encode(random_bytes)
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
    S: Service<ToxiRequest, Response = ToxiResponse, Error = CoreError> + Clone + Send + 'static,
    S::Future: Send + 'static,
{
    type Response = S::Response;
    type Error = S::Error;
    type Future = Pin<Box<dyn Future<Output = Result<Self::Response, Self::Error>> + Send>>;

    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        self.inner.poll_ready(cx)
    }

    fn call(&mut self, req: ToxiRequest) -> Self::Future {
        let path = req.uri().path().to_string();
        let method = req.method().clone();
        
        // Check if path is exempt
        let is_exempt =  self.is_exempt(&path);
        
        // Extract CSRF token from header
        let header_token = req
            .headers()
            .get(CSRF_TOKEN_HEADER)
            .and_then(|h| h.to_str().ok())
            .map(|s| s.to_string());

        // Extract CSRF token from cookie (simplified - in production use proper cookie parsing)
        let cookie_token = req
            .headers()
            .get("cookie")
            .and_then(|h| h.to_str().ok())
            .and_then(|cookies| {
                cookies.split(';')
                    .find(|c| c.trim().starts_with(CSRF_COOKIE_NAME))
                    .and_then(|c| c.split('=').nth(1))
                    .map(|s| s.trim().to_string())
            });

        let mut inner = self.inner.clone();

        Box::pin(async move {
            // Validate CSRF for state-changing methods
            if !is_exempt && (method == "POST" || method == "PUT" || method == "DELETE" || method == "PATCH") {
                match (header_token, cookie_token.clone()) {
                    (Some(h_token), Some(c_token)) => {
                        if !CsrfMiddleware::<S>::verify_token(&h_token, &c_token) {
                            return Err(CoreError::BadRequest("Invalid CSRF token".to_string()));
                        }
                    }
                    _ => {
                        return Err(CoreError::BadRequest("Missing CSRF token".to_string()));
                    }
                }
            }

            let mut response = inner.call(req).await?;

            // Set CSRF token cookie if not present
            if cookie_token.is_none() {
                let new_token = CsrfMiddleware::<S>::generate_token();
                let cookie_value = format!("{}={}; HttpOnly; SameSite=Strict; Path=/", CSRF_COOKIE_NAME, new_token);
                if let Ok(value) = cookie_value.parse() {
                    response.headers_mut().insert("set-cookie", value);
                }
            }

            Ok(response)
        })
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
