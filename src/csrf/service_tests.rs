//! The layer in front of a handler: header, form field, multipart, and
//! the token the handler is given.

use super::*;
use toxi_core::{Body, FromRequest, RawBody, ToxiResponse};
use tower::{service_fn, ServiceExt};

const TOKEN: &str = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";

/// Echoes the token it was given and the body it can still read.
async fn echo(mut req: ToxiRequest) -> Result<ToxiResponse, CoreError> {
    let token = CsrfToken::from_request(&mut req).await?;
    let RawBody(body) = RawBody::<String>::from_request(&mut req).await?;
    Ok(ToxiResponse::text(format!("{token}|{body}")))
}

type EchoFut = Pin<Box<dyn Future<Output = Result<ToxiResponse, CoreError>> + Send>>;
type Echo = tower::util::ServiceFn<fn(ToxiRequest) -> EchoFut>;

fn boxed_echo(req: ToxiRequest) -> EchoFut {
    Box::pin(echo(req))
}

fn svc() -> CsrfMiddleware<Echo> {
    CsrfLayer::with_defaults().layer(service_fn(boxed_echo as fn(_) -> _))
}

fn post(content_type: &str, body: impl Into<String>, cookie: Option<&str>) -> ToxiRequest {
    let mut b = http::Request::builder().method("POST").uri("/form");
    if !content_type.is_empty() {
        b = b.header("content-type", content_type);
    }
    if let Some(c) = cookie {
        b = b.header("cookie", format!("csrf_token={c}"));
    }
    b.body(Body::from(body.into())).unwrap()
}

async fn text(res: toxi_core::service::HttpResponse) -> String {
    use http_body_util::BodyExt;
    String::from_utf8(res.into_body().collect().await.unwrap().to_bytes().to_vec()).unwrap()
}

#[tokio::test]
async fn a_form_field_is_accepted_and_the_body_survives() {
    let body = format!("title=hi&csrf_token={TOKEN}");
    let res = svc()
        .oneshot(post("application/x-www-form-urlencoded", body.clone(), Some(TOKEN)))
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    assert_eq!(text(res).await, format!("{TOKEN}|{body}"));
}

#[tokio::test]
async fn a_wrong_form_field_is_refused() {
    let body = "csrf_token=BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB";
    let err = svc()
        .oneshot(post("application/x-www-form-urlencoded", body, Some(TOKEN)))
        .await
        .unwrap_err();
    assert!(err.to_string().contains("Invalid CSRF token"), "{err}");
}

#[tokio::test]
async fn a_form_without_the_field_is_refused() {
    let err = svc()
        .oneshot(post("application/x-www-form-urlencoded", "title=hi", Some(TOKEN)))
        .await
        .unwrap_err();
    assert!(err.to_string().contains("Missing CSRF token"), "{err}");
}

#[tokio::test]
async fn a_multipart_field_is_accepted() {
    let body = format!(
        "--XyZ\r\nContent-Disposition: form-data; name=\"file\"; filename=\"a.txt\"\r\n\r\nhello\r\n\
         --XyZ\r\nContent-Disposition: form-data; name=\"csrf_token\"\r\n\r\n{TOKEN}\r\n--XyZ--\r\n"
    );
    let res = svc()
        .oneshot(post("multipart/form-data; boundary=XyZ", body.clone(), Some(TOKEN)))
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    assert!(text(res).await.ends_with(&body));
}

#[tokio::test]
async fn the_header_still_works_and_json_bodies_are_not_searched() {
    let mut req = post("application/json", format!("{{\"csrf_token\":\"{TOKEN}\"}}"), Some(TOKEN));
    let err = svc().oneshot(req).await.unwrap_err();
    assert!(err.to_string().contains("Missing CSRF token"), "{err}");

    req = post("application/json", "{}", Some(TOKEN));
    req.headers_mut().insert(CSRF_TOKEN_HEADER, TOKEN.parse().unwrap());
    assert_eq!(svc().oneshot(req).await.unwrap().status(), 200);
}

#[tokio::test]
async fn a_first_visit_gets_the_same_token_in_cookie_and_page() {
    let req = http::Request::builder().uri("/form").body(Body::empty()).unwrap();
    let res = svc().oneshot(req).await.unwrap();
    let cookie = res.headers()["set-cookie"].to_str().unwrap().to_string();
    assert!(cookie.contains("HttpOnly"), "{cookie}");
    let issued = cookie.strip_prefix("csrf_token=").unwrap().split(';').next().unwrap().to_string();
    assert_eq!(text(res).await, format!("{issued}|"));
}

#[tokio::test]
async fn a_cookie_that_is_not_a_token_is_replaced() {
    let req = http::Request::builder()
        .uri("/form")
        .header("cookie", "csrf_token=\"><script>x</script>")
        .body(Body::empty())
        .unwrap();
    let res = svc().oneshot(req).await.unwrap();
    assert!(res.headers().contains_key("set-cookie"));
    assert!(!text(res).await.contains('<'));
}

#[test]
fn the_hidden_input_names_the_field() {
    let t = CsrfToken(TOKEN.to_string());
    assert_eq!(
        t.hidden_input(),
        format!(r#"<input type="hidden" name="csrf_token" value="{TOKEN}">"#)
    );
}

#[test]
fn a_file_part_named_like_the_field_is_not_the_field() {
    let body = b"--b\r\nContent-Disposition: form-data; name=\"x\"; filename=\"csrf_token\"\r\n\r\nv\r\n--b--\r\n";
    assert_eq!(token::multipart_field(body, "b", CSRF_FORM_FIELD), None);
}
