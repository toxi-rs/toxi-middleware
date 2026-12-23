//! What may be keyed, what may be stored and for how long.

use std::time::Duration;

use base64::{engine::general_purpose, Engine as _};
use http::header::{ACCEPT_ENCODING, CACHE_CONTROL, SET_COOKIE, VARY};
use http::{HeaderMap, Method, StatusCode, Uri};
use sha2::{Digest, Sha256};

/// Separates the parts of a key. Not a character a method, a URI or a
/// header value can contain, so no two different requests can be spelled
/// into the same key by putting a separator in one of them.
const SEP: char = '\u{1f}';

/// What a request's own `cache-control` asks of the cache.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Freshness {
    /// A stored entry may be served.
    Stored,
    /// `no-cache`: run the handler, but the answer may still be stored.
    Revalidate,
    /// `no-store`: run the handler and keep nothing.
    Off,
}

fn directives(headers: &HeaderMap) -> Vec<String> {
    headers
        .get_all(CACHE_CONTROL)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .map(|d| d.trim().to_ascii_lowercase().replace(' ', ""))
        .filter(|d| !d.is_empty())
        .collect()
}

pub(super) fn freshness(headers: &HeaderMap) -> Freshness {
    let mut out = Freshness::Stored;
    for directive in directives(headers) {
        match directive.as_str() {
            "no-store" => return Freshness::Off,
            // A client asking for max-age=0 wants what no-cache asks for.
            "no-cache" | "max-age=0" => out = Freshness::Revalidate,
            _ => {}
        }
    }
    out
}

/// How long this response may be kept, or `None` for not at all.
pub(super) fn ttl(headers: &HeaderMap, default: Duration) -> Option<Duration> {
    let mut ttl = default;
    for directive in directives(headers) {
        // `no-cache` means revalidate before reuse. Nothing here can
        // revalidate, so the honest answer is to keep nothing.
        if matches!(directive.as_str(), "no-store" | "private" | "no-cache") {
            return None;
        }
        if let Some(seconds) = directive
            .strip_prefix("max-age=")
            .and_then(|s| s.parse::<u64>().ok())
        {
            ttl = Duration::from_secs(seconds);
        }
    }
    if ttl.is_zero() {
        None
    } else {
        Some(ttl)
    }
}

/// Whether this response is one a shared cache may keep at all.
pub(super) fn storable(status: StatusCode, headers: &HeaderMap) -> bool {
    status.is_success() && !headers.contains_key(SET_COOKIE) && vary_is_covered(headers)
}

/// The key carries `accept-encoding` and nothing else, so that is the only
/// `Vary` this cache can honour. A response that varies on anything else,
/// `*` included, is not stored rather than served to the wrong caller.
pub(super) fn vary_is_covered(headers: &HeaderMap) -> bool {
    for value in headers.get_all(VARY).iter() {
        let Ok(text) = value.to_str() else {
            return false;
        };
        for token in text.split(',').map(str::trim).filter(|t| !t.is_empty()) {
            if !token.eq_ignore_ascii_case("accept-encoding") {
                return false;
            }
        }
    }
    true
}

/// Method, full URI including query, and the `accept-encoding` the answer
/// was built for.
///
/// `None` when a header this depends on is not readable as text, which
/// means the request is passed through rather than keyed on a guess.
pub(super) fn key(method: &Method, uri: &Uri, headers: &HeaderMap) -> Option<String> {
    let encoding = match headers.get(ACCEPT_ENCODING) {
        // Not sorted: `Compress` picks the first encoding the client
        // listed, so the order is part of what comes back.
        Some(value) => value.to_str().ok()?.to_ascii_lowercase().replace(' ', ""),
        None => String::new(),
    };
    Some(format!("{method}{SEP}{uri}{SEP}{encoding}"))
}

/// Fold a request body into a key.
pub(super) fn with_body(mut key: String, body: &[u8]) -> String {
    key.push(SEP);
    key.push_str(&general_purpose::URL_SAFE_NO_PAD.encode(Sha256::digest(body)));
    key
}

#[cfg(test)]
mod tests {
    use super::*;

    fn headers(pairs: &[(&str, &str)]) -> HeaderMap {
        let mut map = HeaderMap::new();
        for (name, value) in pairs {
            map.append(
                http::HeaderName::from_bytes(name.as_bytes()).unwrap(),
                value.parse().unwrap(),
            );
        }
        map
    }

    #[test]
    fn a_request_can_ask_to_skip_the_store_or_to_skip_the_cache_entirely() {
        assert_eq!(freshness(&HeaderMap::new()), Freshness::Stored);
        assert_eq!(
            freshness(&headers(&[("cache-control", "no-cache")])),
            Freshness::Revalidate
        );
        assert_eq!(
            freshness(&headers(&[("cache-control", "max-age=0")])),
            Freshness::Revalidate
        );
        assert_eq!(
            freshness(&headers(&[("cache-control", "no-store")])),
            Freshness::Off
        );
        // no-store wins wherever it appears in the list.
        assert_eq!(
            freshness(&headers(&[("cache-control", "no-cache, no-store")])),
            Freshness::Off
        );
    }

    #[test]
    fn the_response_can_shorten_its_own_ttl_or_refuse_one() {
        let default = Duration::from_secs(300);
        assert_eq!(ttl(&HeaderMap::new(), default), Some(default));
        assert_eq!(
            ttl(&headers(&[("cache-control", "max-age=60")]), default),
            Some(Duration::from_secs(60))
        );
        assert_eq!(ttl(&headers(&[("cache-control", "max-age=0")]), default), None);
        assert_eq!(ttl(&headers(&[("cache-control", "private")]), default), None);
        assert_eq!(ttl(&headers(&[("cache-control", "no-store")]), default), None);
        assert_eq!(ttl(&headers(&[("cache-control", "no-cache")]), default), None);
        // Whitespace and case are not meant to change the answer.
        assert_eq!(
            ttl(&headers(&[("cache-control", "  Public ,  Max-Age=30 ")]), default),
            Some(Duration::from_secs(30))
        );
    }

    #[test]
    fn a_response_that_sets_a_cookie_is_never_stored() {
        let ok = headers(&[("content-type", "text/plain")]);
        assert!(storable(StatusCode::OK, &ok));
        let cookie = headers(&[("set-cookie", "session=abc")]);
        assert!(!storable(StatusCode::OK, &cookie));
    }

    #[test]
    fn only_success_is_stored() {
        let empty = HeaderMap::new();
        assert!(storable(StatusCode::OK, &empty));
        assert!(storable(StatusCode::NO_CONTENT, &empty));
        assert!(!storable(StatusCode::NOT_FOUND, &empty));
        assert!(!storable(StatusCode::INTERNAL_SERVER_ERROR, &empty));
        assert!(!storable(StatusCode::FOUND, &empty));
    }

    #[test]
    fn vary_is_honoured_only_as_far_as_the_key_goes() {
        assert!(vary_is_covered(&HeaderMap::new()));
        assert!(vary_is_covered(&headers(&[("vary", "accept-encoding")])));
        assert!(vary_is_covered(&headers(&[("vary", "Accept-Encoding")])));
        assert!(!vary_is_covered(&headers(&[("vary", "accept-language")])));
        assert!(!vary_is_covered(&headers(&[(
            "vary",
            "accept-encoding, cookie"
        )])));
        assert!(!vary_is_covered(&headers(&[("vary", "*")])));
        // Two Vary headers are the same as one with both tokens.
        let mut two = headers(&[("vary", "accept-encoding")]);
        two.append(VARY, "origin".parse().unwrap());
        assert!(!vary_is_covered(&two));
    }

    #[test]
    fn the_query_string_is_part_of_the_key() {
        let empty = HeaderMap::new();
        let one = key(&Method::GET, &"/items?page=1".parse().unwrap(), &empty);
        let two = key(&Method::GET, &"/items?page=2".parse().unwrap(), &empty);
        assert_ne!(one, two);
    }

    #[test]
    fn the_method_and_the_encoding_are_part_of_the_key() {
        let uri: Uri = "/items".parse().unwrap();
        let plain = key(&Method::GET, &uri, &HeaderMap::new());
        let post = key(&Method::POST, &uri, &HeaderMap::new());
        let gzip = key(&Method::GET, &uri, &headers(&[("accept-encoding", "gzip")]));
        let deflate_first = key(
            &Method::GET,
            &uri,
            &headers(&[("accept-encoding", "deflate, gzip")]),
        );
        let gzip_first = key(
            &Method::GET,
            &uri,
            &headers(&[("accept-encoding", "gzip, deflate")]),
        );

        assert_ne!(plain, post);
        assert_ne!(plain, gzip);
        // The client's order decides what comes back, so it decides the key.
        assert_ne!(deflate_first, gzip_first);
        // Case and spacing do not.
        assert_eq!(
            gzip,
            key(&Method::GET, &uri, &headers(&[("accept-encoding", "GZIP")]))
        );
    }

    #[test]
    fn two_posts_to_one_uri_are_two_keys() {
        let uri: Uri = "/search".parse().unwrap();
        let base = key(&Method::POST, &uri, &HeaderMap::new()).unwrap();
        assert_ne!(
            with_body(base.clone(), b"{\"q\":\"cats\"}"),
            with_body(base.clone(), b"{\"q\":\"dogs\"}")
        );
        assert_eq!(
            with_body(base.clone(), b"same"),
            with_body(base, b"same")
        );
    }
}
