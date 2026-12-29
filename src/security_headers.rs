use toxi_core::ToxiRequest;
use tower::{Service, Layer};
use std::task::{Context, Poll};
use std::future::Future;
use std::pin::Pin;

/// Sets six response headers, each one optional.
///
/// See [`SecurityHeadersConfig`] for the defaults. Every header is
/// inserted, so a value the handler set is replaced.
#[derive(Clone)]
pub struct SecurityHeadersMiddleware<S> {
    inner: S,
    config: SecurityHeadersConfig,
}

/// Configuration for the security headers middleware.
///
/// `None` or `false` on a field leaves that header off. The defaults are
/// `default-src 'self'`, a year of HSTS with `includeSubDomains`,
/// `SAMEORIGIN`, `nosniff`, `1; mode=block` and
/// `strict-origin-when-cross-origin`.
#[derive(Clone, Debug)]
pub struct SecurityHeadersConfig {
    /// `content-security-policy`, verbatim.
    pub csp: Option<String>,
    /// Seconds for `strict-transport-security`, always with
    /// `includeSubDomains`.
    pub hsts_max_age: Option<u64>,
    /// `x-frame-options`.
    pub frame_options: FrameOptions,
    /// `x-content-type-options: nosniff`.
    pub content_type_options: bool,
    /// `x-xss-protection: 1; mode=block`.
    pub xss_protection: bool,
    /// `referrer-policy`, verbatim.
    pub referrer_policy: Option<String>,
}

/// What to send as `x-frame-options`.
#[derive(Clone, Debug)]
pub enum FrameOptions {
    /// `DENY`.
    Deny,
    /// `SAMEORIGIN`.
    SameOrigin,
    /// No `x-frame-options` header, so the page may be framed. The other
    /// headers are still sent.
    Allow,
}

impl Default for SecurityHeadersConfig {
    fn default() -> Self {
        Self {
            csp: Some("default-src 'self'".to_string()),
            hsts_max_age: Some(31536000), // 1 year
            frame_options: FrameOptions::SameOrigin,
            content_type_options: true,
            xss_protection: true,
            referrer_policy: Some("strict-origin-when-cross-origin".to_string()),
        }
    }
}

impl<S> SecurityHeadersMiddleware<S> {
    /// Create a new security headers middleware with the given config
    pub fn new(inner: S, config: SecurityHeadersConfig) -> Self {
        Self { inner, config }
    }
}

impl<S> Service<ToxiRequest> for SecurityHeadersMiddleware<S>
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
        let config = self.config.clone();
        let mut inner = self.inner.clone();

        Box::pin(crate::error_response::outgoing(async move {
            let mut response = match toxi_core::service::normalize(inner.call(req)).await {
                Ok(response) => response,
                Err(error) => crate::error_response::into_response(error),
            };
            apply(response.headers_mut(), &config);
            Ok(response)
        }))
    }
}

/// Write the configured headers onto a response.
///
/// Each one is independent of the others: `FrameOptions::Allow` means no
/// `x-frame-options`, not no security headers.
fn apply(headers: &mut http::HeaderMap, config: &SecurityHeadersConfig) {
    if let Some(csp) = &config.csp {
        if let Ok(value) = csp.parse() {
            headers.insert("content-security-policy", value);
        }
    }

    if let Some(max_age) = config.hsts_max_age {
        if let Ok(value) = format!("max-age={max_age}; includeSubDomains").parse() {
            headers.insert("strict-transport-security", value);
        }
    }

    let frame_option = match config.frame_options {
        FrameOptions::Deny => Some("DENY"),
        FrameOptions::SameOrigin => Some("SAMEORIGIN"),
        FrameOptions::Allow => None,
    };
    if let Some(frame_option) = frame_option {
        if let Ok(value) = frame_option.parse() {
            headers.insert("x-frame-options", value);
        }
    }

    if config.content_type_options {
        if let Ok(value) = "nosniff".parse() {
            headers.insert("x-content-type-options", value);
        }
    }

    if config.xss_protection {
        if let Ok(value) = "1; mode=block".parse() {
            headers.insert("x-xss-protection", value);
        }
    }

    if let Some(policy) = &config.referrer_policy {
        if let Ok(value) = policy.parse() {
            headers.insert("referrer-policy", value);
        }
    }
}

/// Layer for security headers middleware
#[derive(Clone)]
pub struct SecurityHeadersLayer {
    config: SecurityHeadersConfig,
}

impl SecurityHeadersLayer {
    /// Create a new `SecurityHeadersLayer` with the given configuration
    pub fn new(config: SecurityHeadersConfig) -> Self {
        Self { config }
    }

    /// Create a new `SecurityHeadersLayer` with default security settings
    pub fn with_defaults() -> Self {
        Self {
            config: SecurityHeadersConfig::default(),
        }
    }
}

impl<S> Layer<S> for SecurityHeadersLayer {
    type Service = SecurityHeadersMiddleware<S>;

    fn layer(&self, inner: S) -> Self::Service {
        SecurityHeadersMiddleware::new(inner, self.config.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn headers_for(config: SecurityHeadersConfig) -> http::HeaderMap {
        let mut headers = http::HeaderMap::new();
        apply(&mut headers, &config);
        headers
    }

    /// Allowing a page to be framed says nothing about sniffing, the XSS
    /// filter or the referrer, so those headers still go out.
    #[test]
    fn allowing_frames_keeps_every_other_header() {
        let headers = headers_for(SecurityHeadersConfig {
            frame_options: FrameOptions::Allow,
            ..Default::default()
        });

        assert!(headers.get("x-frame-options").is_none());
        assert_eq!(headers.get("x-content-type-options").unwrap(), "nosniff");
        assert_eq!(headers.get("x-xss-protection").unwrap(), "1; mode=block");
        assert!(headers.get("referrer-policy").is_some());
    }

    #[test]
    fn denying_frames_sets_the_header() {
        let headers = headers_for(SecurityHeadersConfig {
            frame_options: FrameOptions::Deny,
            ..Default::default()
        });
        assert_eq!(headers.get("x-frame-options").unwrap(), "DENY");
        assert_eq!(headers.get("x-content-type-options").unwrap(), "nosniff");
    }

    #[test]
    fn same_origin_sets_the_header() {
        let headers = headers_for(SecurityHeadersConfig {
            frame_options: FrameOptions::SameOrigin,
            ..Default::default()
        });
        assert_eq!(headers.get("x-frame-options").unwrap(), "SAMEORIGIN");
    }

    #[test]
    fn each_header_can_be_turned_off_on_its_own() {
        let headers = headers_for(SecurityHeadersConfig {
            csp: None,
            hsts_max_age: None,
            content_type_options: false,
            xss_protection: false,
            referrer_policy: None,
            frame_options: FrameOptions::Deny,
        });
        assert_eq!(headers.len(), 1);
        assert!(headers.get("x-frame-options").is_some());
    }
}
