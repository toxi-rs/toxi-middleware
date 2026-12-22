//! Response compression that actually wraps a Toxi handler.
//!
//! tower-http's CompressionLayer changes the response body type, and an
//! `Endpoint` has to hand back a `ToxiResponse`, so it cannot sit in a Toxi
//! stack at all. Applications were compressing by hand in the handler, setting
//! `Content-Encoding` themselves. This does it once, in the right place.
//!
//! ```rust
//! use toxi_core::{Request, Response, Result, Router};
//! use toxi_middleware::Compress;
//!
//! # async fn hello(_req: Request) -> Result<Response> { Ok(Response::text("hi")) }
//! # fn build() -> Router { let mut r = Router::new(); r.get("/", hello); r }
//! let _app = Compress::new(build());                 // gzip and deflate
//! let _app = Compress::new(build()).level(1);        // faster, bigger
//! let _app = Compress::new(build()).min_size(4096);  // leave small bodies alone
//! ```
//!
//! The whole body is buffered before it is compressed, so this suits the
//! JSON and HTML responses it is meant for rather than a long download.

use std::future::Future;
use std::io::Write;
use std::pin::Pin;
use std::task::{Context, Poll};

use flate2::write::{DeflateEncoder, GzEncoder};
use http::header::{ACCEPT_ENCODING, CONTENT_ENCODING, CONTENT_LENGTH, CONTENT_TYPE, VARY};
use http::HeaderValue;
use http_body_util::BodyExt;
use tower::{Layer, Service};
use toxi_core::{Error as CoreError, ToxiRequest, ToxiResponse};

/// What the client said it would accept, and we can produce.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Encoding {
    Gzip,
    Deflate,
}

impl Encoding {
    fn header(self) -> HeaderValue {
        match self {
            Encoding::Gzip => HeaderValue::from_static("gzip"),
            Encoding::Deflate => HeaderValue::from_static("deflate"),
        }
    }
}

/// Pick the first encoding the client listed that we can produce.
///
/// Not a full q-value negotiation: it honours `q=0` as a refusal and otherwise
/// takes the client's order, which is what every real client sends anyway.
fn negotiate(header: Option<&HeaderValue>) -> Option<Encoding> {
    let value = header?.to_str().ok()?;
    for part in value.split(',') {
        let mut bits = part.split(';');
        let name = bits.next()?.trim();
        let refused = bits.any(|p| p.trim().replace(' ', "") == "q=0");
        if refused {
            continue;
        }
        match name {
            "gzip" => return Some(Encoding::Gzip),
            "deflate" => return Some(Encoding::Deflate),
            _ => {}
        }
    }
    None
}

/// Compressing a JPEG wastes CPU and usually makes it bigger.
fn worth_compressing(content_type: Option<&HeaderValue>) -> bool {
    let Some(value) = content_type.and_then(|v| v.to_str().ok()) else {
        // No content type: assume it is worth a try.
        return true;
    };
    let value = value.to_ascii_lowercase();
    if value.starts_with("text/") {
        return true;
    }
    const COMPRESSIBLE: [&str; 8] = [
        "json",
        "javascript",
        "xml",
        "html",
        "yaml",
        "csv",
        "wasm",
        "x-shellscript",
    ];
    if COMPRESSIBLE.iter().any(|needle| value.contains(needle)) {
        return true;
    }
    false
}

/// Compresses responses whose client asked for it.
///
/// Reads `accept-encoding`, takes the first of gzip and deflate the client
/// listed, and buffers the whole body before encoding it. A response that
/// is already encoded, one whose content type is not worth compressing,
/// one under `min_size`, and one that does not shrink are all sent as they
/// are. `vary: accept-encoding` goes on either way.
#[derive(Clone)]
pub struct Compress<S> {
    inner: S,
    level: u32,
    min_size: usize,
}

impl<S> Compress<S> {
    /// Wrap a service. Defaults: level 4, bodies from 1 KiB up.
    pub fn new(inner: S) -> Self {
        Self {
            inner,
            // 6 is zlib's default and roughly twice the CPU of 4 for a few
            // percent of size on JSON. 4 is the better trade for a server.
            level: 4,
            min_size: 1024,
        }
    }

    /// 0 is no compression, 9 is smallest and slowest.
    pub fn level(mut self, level: u32) -> Self {
        self.level = level.min(9);
        self
    }

    /// Bodies smaller than this are sent as they are.
    pub fn min_size(mut self, bytes: usize) -> Self {
        self.min_size = bytes;
        self
    }
}

/// [`Compress`] as a tower Layer.
///
/// ```rust
/// use toxi_middleware::CompressLayer;
///
/// let _default = CompressLayer::new();
/// let _tuned = CompressLayer::new().level(1).min_size(4096);
/// ```
#[derive(Clone)]
pub struct CompressLayer {
    level: u32,
    min_size: usize,
}

impl CompressLayer {
    /// Defaults: level 4, bodies from 1 KiB up.
    pub fn new() -> Self {
        Self {
            level: 4,
            min_size: 1024,
        }
    }

    /// 0 is no compression, 9 is smallest and slowest.
    pub fn level(mut self, level: u32) -> Self {
        self.level = level.min(9);
        self
    }

    /// Bodies smaller than this are sent as they are.
    pub fn min_size(mut self, bytes: usize) -> Self {
        self.min_size = bytes;
        self
    }
}

impl Default for CompressLayer {
    fn default() -> Self {
        Self::new()
    }
}

impl<S> Layer<S> for CompressLayer {
    type Service = Compress<S>;

    fn layer(&self, inner: S) -> Self::Service {
        Compress {
            inner,
            level: self.level,
            min_size: self.min_size,
        }
    }
}

fn encode(bytes: &[u8], encoding: Encoding, level: u32) -> std::io::Result<Vec<u8>> {
    let level = flate2::Compression::new(level);
    match encoding {
        Encoding::Gzip => {
            let mut encoder = GzEncoder::new(Vec::with_capacity(bytes.len() / 3), level);
            encoder.write_all(bytes)?;
            encoder.finish()
        }
        Encoding::Deflate => {
            let mut encoder = DeflateEncoder::new(Vec::with_capacity(bytes.len() / 3), level);
            encoder.write_all(bytes)?;
            encoder.finish()
        }
    }
}

impl<S> Service<ToxiRequest> for Compress<S>
where
    S: Service<ToxiRequest, Response = ToxiResponse, Error = CoreError> + Clone + Send + 'static,
    S::Future: Send + 'static,
{
    type Response = ToxiResponse;
    type Error = CoreError;
    type Future = Pin<Box<dyn Future<Output = Result<Self::Response, Self::Error>> + Send>>;

    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        self.inner.poll_ready(cx)
    }

    fn call(&mut self, req: ToxiRequest) -> Self::Future {
        let wanted = negotiate(req.headers().get(ACCEPT_ENCODING));
        let future = self.inner.call(req);
        let level = self.level;
        let min_size = self.min_size;

        Box::pin(async move {
            let response = future.await?;

            let Some(encoding) = wanted else {
                return Ok(response);
            };

            let (mut parts, body) = response.0.into_parts();

            // Someone upstream already encoded it; leave it alone.
            if parts.headers.contains_key(CONTENT_ENCODING) {
                return Ok(ToxiResponse(http::Response::from_parts(parts, body)));
            }
            if !worth_compressing(parts.headers.get(CONTENT_TYPE)) {
                return Ok(ToxiResponse(http::Response::from_parts(parts, body)));
            }

            let collected = body
                .collect()
                .await
                .map_err(|e| CoreError::InternalServerError(format!("reading body: {e}")))?
                .to_bytes();

            // Tell caches the answer varies, whether or not we compress this one.
            parts
                .headers
                .insert(VARY, HeaderValue::from_static("accept-encoding"));

            if collected.len() < min_size {
                return Ok(ToxiResponse(http::Response::from_parts(
                    parts,
                    full_body(collected),
                )));
            }

            let compressed = match encode(&collected, encoding, level) {
                Ok(bytes) => bytes,
                // If compression fails there is still a perfectly good body.
                Err(e) => {
                    log::warn!("compression failed, sending uncompressed: {e}");
                    return Ok(ToxiResponse(http::Response::from_parts(
                        parts,
                        full_body(collected),
                    )));
                }
            };

            // Losing to the compressor happens on small or random data.
            if compressed.len() >= collected.len() {
                return Ok(ToxiResponse(http::Response::from_parts(
                    parts,
                    full_body(collected),
                )));
            }

            parts.headers.insert(CONTENT_ENCODING, encoding.header());
            parts.headers.insert(
                CONTENT_LENGTH,
                HeaderValue::from_str(&compressed.len().to_string())
                    .unwrap_or_else(|_| HeaderValue::from_static("0")),
            );

            Ok(ToxiResponse(http::Response::from_parts(
                parts,
                full_body(bytes::Bytes::from(compressed)),
            )))
        })
    }
}

fn full_body(bytes: bytes::Bytes) -> toxi_core::types::Body {
    toxi_core::types::Body::from(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_clients_order_wins() {
        let v = HeaderValue::from_static("deflate, gzip");
        assert_eq!(negotiate(Some(&v)), Some(Encoding::Deflate));
        let v = HeaderValue::from_static("gzip, deflate");
        assert_eq!(negotiate(Some(&v)), Some(Encoding::Gzip));
    }

    #[test]
    fn unknown_encodings_are_skipped_not_fatal() {
        let v = HeaderValue::from_static("br, zstd, gzip");
        assert_eq!(negotiate(Some(&v)), Some(Encoding::Gzip));
        let v = HeaderValue::from_static("br, zstd");
        assert_eq!(negotiate(Some(&v)), None);
    }

    #[test]
    fn a_refused_encoding_is_not_used() {
        let v = HeaderValue::from_static("gzip;q=0, deflate");
        assert_eq!(negotiate(Some(&v)), Some(Encoding::Deflate));
    }

    #[test]
    fn nothing_offered_means_nothing_chosen() {
        assert_eq!(negotiate(None), None);
    }

    #[test]
    fn only_compressible_types_are_tried() {
        let json = HeaderValue::from_static("application/json");
        let html = HeaderValue::from_static("text/html; charset=utf-8");
        let jpeg = HeaderValue::from_static("image/jpeg");
        let zip = HeaderValue::from_static("application/zip");
        assert!(worth_compressing(Some(&json)));
        assert!(worth_compressing(Some(&html)));
        assert!(!worth_compressing(Some(&jpeg)));
        assert!(!worth_compressing(Some(&zip)));
        assert!(worth_compressing(None));
    }

    #[test]
    fn gzip_round_trips() {
        use flate2::read::GzDecoder;
        use std::io::Read;

        let original = b"{\"items\":[1,2,3,4,5,6,7,8,9,10]}".repeat(64);
        let compressed = encode(&original, Encoding::Gzip, 4).unwrap();
        assert!(compressed.len() < original.len(), "it should get smaller");

        let mut out = Vec::new();
        GzDecoder::new(&compressed[..]).read_to_end(&mut out).unwrap();
        assert_eq!(out, original);
    }

    #[test]
    fn deflate_round_trips() {
        use flate2::read::DeflateDecoder;
        use std::io::Read;

        let original = b"hello hello hello hello hello hello".repeat(64);
        let compressed = encode(&original, Encoding::Deflate, 4).unwrap();
        let mut out = Vec::new();
        DeflateDecoder::new(&compressed[..]).read_to_end(&mut out).unwrap();
        assert_eq!(out, original);
    }
}
