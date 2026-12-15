use axum::body::Body;
use axum::extract::Path;
use axum::http::{StatusCode, header};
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
pub async fn ui_index() -> Response {
    serve_asset("index.html")
}

/// Serve static WebUI assets under `/ui/{*path}` with SPA fallback to `index.html`.
pub async fn ui_asset(Path(path): Path<String>) -> Response {
    let clean = path.trim_start_matches('/');
    if clean.is_empty() {
        return serve_asset("index.html");
    }
    if WebUiAssets::get(clean).is_some() {
        return serve_asset(clean);
    }
    // SPA fallback for client-side routes without file extensions.
    if !clean.contains('.') {
        return serve_asset("index.html");
    }
    (StatusCode::NOT_FOUND, "asset not found").into_response()
}

fn serve_asset(path: &str) -> Response {
    let Some(file) = WebUiAssets::get(path) else {
        return (
            StatusCode::NOT_FOUND,
            "WebUI bundle not built; run `pnpm --dir webui build` before compiling",
        )
            .into_response();
    };
    let mime = mime_guess::from_path(path).first_or_octet_stream();
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, mime.as_ref())
        .body(Body::from(file.data.into_owned()))
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}
