//! The token a handler renders into its page, and finding it in a form
//! body.

use std::fmt;

use toxi_core::{Body, Error, FromRequest, RawBody, Result, ToxiRequest};

/// The form field the layer reads the token from when the header is
/// absent.
pub const CSRF_FORM_FIELD: &str = "csrf_token";

/// This request's CSRF token, to put in the page.
///
/// [`CsrfLayer`](super::CsrfLayer) puts it on every request it passes on,
/// so a handler takes it as an argument and renders it into a form or a
/// meta tag. It is the value of the visitor's `csrf_token` cookie, or the
/// one the response is about to set when they have none yet.
///
/// ```rust
/// use toxi_core::{Response, Result};
/// use toxi_middleware::CsrfToken;
///
/// async fn new_post(csrf: CsrfToken) -> Result<Response> {
///     Ok(Response::html(format!(
///         r#"<form method="post" action="/posts">{}<button>Save</button></form>"#,
///         csrf.hidden_input()
///     )))
/// }
/// ```
///
/// Taking it on a route the layer does not cover is a 500, since the
/// page would go out with a token nothing checks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CsrfToken(pub(crate) String);

impl CsrfToken {
    /// The token itself, for a template variable or a meta tag.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// `<input type="hidden" name="csrf_token" value="...">`, ready to go
    /// inside a `<form>`. The token is url-safe base64, so it needs no
    /// escaping.
    pub fn hidden_input(&self) -> String {
        format!(r#"<input type="hidden" name="{CSRF_FORM_FIELD}" value="{}">"#, self.0)
    }
}

impl fmt::Display for CsrfToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl FromRequest for CsrfToken {
    async fn from_request(req: &mut ToxiRequest) -> Result<Self> {
        req.extensions().get::<CsrfToken>().cloned().ok_or_else(|| {
            Error::InternalServerError("CsrfToken asked for on a route without CsrfLayer".into())
        })
    }
}

/// A cookie value is only taken as a token if it looks like one we
/// issued, so whatever ends up rendered into a page is plain base64.
pub(crate) fn well_formed(token: &str) -> bool {
    (16..=512).contains(&token.len())
        && token.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// The token from a urlencoded or multipart form body, if the request is
/// one. The body is read under the server's body limit and put back for
/// the handler.
pub(crate) async fn from_form(req: &mut ToxiRequest) -> Result<Option<String>> {
    let content_type = req
        .headers()
        .get(http::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();
    let boundary = if content_type.starts_with("application/x-www-form-urlencoded") {
        None
    } else if content_type.starts_with("multipart/form-data") {
        match boundary_of(req) {
            Some(b) => Some(b),
            None => return Ok(None),
        }
    } else {
        return Ok(None);
    };

    let RawBody(bytes) = RawBody::<bytes::Bytes>::from_request(req).await?;
    let found = match &boundary {
        None => form_urlencoded::parse(&bytes)
            .find(|(k, _)| k == CSRF_FORM_FIELD)
            .map(|(_, v)| v.into_owned()),
        Some(b) => multipart_field(&bytes, b, CSRF_FORM_FIELD),
    };
    *req.body_mut() = Body::from(bytes);
    Ok(found)
}

// the boundary keeps its case, so it is read from the original header
fn boundary_of(req: &ToxiRequest) -> Option<String> {
    let ct = req.headers().get(http::header::CONTENT_TYPE)?.to_str().ok()?;
    ct.split(';').find_map(|p| {
        let (k, v) = p.trim().split_once('=')?;
        k.eq_ignore_ascii_case("boundary").then(|| v.trim_matches('"').to_string())
    })
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

/// A small text field out of a multipart body. Only what the check needs:
/// the part named `field`, its value up to the next boundary.
pub(crate) fn multipart_field(body: &[u8], boundary: &str, field: &str) -> Option<String> {
    let delim = format!("--{boundary}");
    let want = format!("name=\"{field}\"");
    let mut rest = body;
    while let Some(at) = find(rest, delim.as_bytes()) {
        rest = &rest[at + delim.len()..];
        let Some(part) = rest.strip_prefix(b"\r\n") else { continue };
        let Some(head_end) = find(part, b"\r\n\r\n") else { return None };
        let head = std::str::from_utf8(&part[..head_end]).ok()?;
        let named = head.split("\r\n").any(|line| {
            let (name, value) = line.split_once(':').unwrap_or(("", ""));
            name.trim().eq_ignore_ascii_case("content-disposition")
                && value.split(';').any(|p| p.trim() == want)
        });
        if named {
            let value = &part[head_end + 4..];
            let end = find(value, format!("\r\n{delim}").as_bytes())?;
            return std::str::from_utf8(&value[..end]).ok().map(str::to_string);
        }
    }
    None
}
