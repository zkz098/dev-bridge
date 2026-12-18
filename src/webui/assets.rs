use std::borrow::Cow;
use std::fmt::Write as _;

use axum::body::Body;
use axum::extract::Path;
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Redirect, Response};
use rust_embed::RustEmbed;

#[derive(RustEmbed)]
#[folder = "webui/dist"]
struct WebUiAssets;

/// Redirect `/ui` to `/ui/` so relative asset paths resolve cleanly.
pub async fn ui_redirect() -> impl IntoResponse {
    Redirect::permanent("/ui/")
}

/// Serve `index.html` at `/ui/`.
pub async fn ui_index(headers: HeaderMap) -> Response {
    serve_asset("index.html", &headers)
}

/// Serve static WebUI assets under `/ui/{*path}` with SPA fallback to `index.html`.
pub async fn ui_asset(Path(path): Path<String>, headers: HeaderMap) -> Response {
    let clean = path.trim_start_matches('/');
    if clean.is_empty() {
        return serve_asset("index.html", &headers);
    }
    if WebUiAssets::get(clean).is_some() {
        return serve_asset(clean, &headers);
    }
    // SPA fallback for client-side routes without file extensions.
    if !clean.contains('.') {
        return serve_asset("index.html", &headers);
    }
    (StatusCode::NOT_FOUND, "asset not found").into_response()
}

fn serve_asset(path: &str, req_headers: &HeaderMap) -> Response {
    let Some(file) = WebUiAssets::get(path) else {
        return (
            StatusCode::NOT_FOUND,
            "WebUI bundle not built; run `pnpm --dir webui build` before compiling",
        )
            .into_response();
    };

    let etag = format_etag(&file.metadata.sha256_hash());
    let cache_control = if path.starts_with("assets/") {
        "public, max-age=31536000, immutable"
    } else {
        "no-cache"
    };

    if matches_if_none_match(req_headers, &etag) {
        return Response::builder()
            .status(StatusCode::NOT_MODIFIED)
            .header(header::ETAG, etag)
            .header(header::CACHE_CONTROL, cache_control)
            .body(Body::empty())
            .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response());
    }

    let mime = mime_guess::from_path(path).first_or_octet_stream();
    let body = match file.data {
        Cow::Borrowed(slice) => Body::from(slice),
        Cow::Owned(vec) => Body::from(vec),
    };
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, mime.as_ref())
        .header(header::ETAG, etag)
        .header(header::CACHE_CONTROL, cache_control)
        .body(body)
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

fn format_etag(hash: &[u8; 32]) -> String {
    // Use first 16 bytes (128 bits) of SHA-256 for a compact strong ETag.
    let mut out = String::with_capacity(34);
    out.push('"');
    for byte in &hash[..16] {
        let _ = write!(&mut out, "{byte:02x}");
    }
    out.push('"');
    out
}

fn matches_if_none_match(headers: &HeaderMap, etag: &str) -> bool {
    let Some(raw) = headers
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
    else {
        return false;
    };
    raw.split(',')
        .map(str::trim)
        .any(|tag| tag == "*" || tag == etag || tag.strip_prefix("W/") == Some(etag))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;

    #[test]
    fn serve_index_returns_etag_no_cache_and_304_on_match() {
        let res = serve_asset("index.html", &HeaderMap::new());
        assert_eq!(res.status(), StatusCode::OK);
        let etag = res
            .headers()
            .get(header::ETAG)
            .and_then(|v| v.to_str().ok())
            .expect("etag header")
            .to_string();
        assert!(etag.starts_with('"') && etag.ends_with('"'));
        assert_eq!(
            res.headers()
                .get(header::CACHE_CONTROL)
                .and_then(|v| v.to_str().ok()),
            Some("no-cache")
        );

        let mut req_headers = HeaderMap::new();
        req_headers.insert(header::IF_NONE_MATCH, HeaderValue::from_str(&etag).unwrap());
        let not_modified = serve_asset("index.html", &req_headers);
        assert_eq!(not_modified.status(), StatusCode::NOT_MODIFIED);

        let mut weak_headers = HeaderMap::new();
        weak_headers.insert(
            header::IF_NONE_MATCH,
            HeaderValue::from_str(&format!("W/{etag}")).unwrap(),
        );
        assert_eq!(
            serve_asset("index.html", &weak_headers).status(),
            StatusCode::NOT_MODIFIED
        );
    }
}
