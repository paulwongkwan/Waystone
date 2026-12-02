use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::Html;
use axum::routing::get;
use axum::Router;
use serde::Deserialize;

use crate::AppState;

pub fn router() -> Router<AppState> {
    Router::new().route("/oauth/callback", get(oauth_callback_handler))
}

#[derive(Debug, Deserialize)]
struct OAuthCallbackQuery {
    code: Option<String>,
    state: Option<String>,
    error: Option<String>,
    error_description: Option<String>,
}

async fn oauth_callback_handler(
    State(state): State<AppState>,
    Query(q): Query<OAuthCallbackQuery>,
) -> (StatusCode, Html<String>) {
    if let Some(err) = q.error {
        let desc = q.error_description.unwrap_or_default();
        return (
            StatusCode::BAD_REQUEST,
            Html(format!(
                "<html><body style='font-family:Segoe UI,sans-serif;padding:40px;background:#18181b;color:#f4f4f5'>
                 <h2>Waystone Sign-In Cancelled or Failed</h2>
                 <p>{err}: {desc}</p>
                 <p>You may close this Chrome tab and return to Waystone.</p>
                 </body></html>"
            )),
        );
    }

    let (Some(code), Some(oauth_state)) = (q.code, q.state) else {
        return (
            StatusCode::BAD_REQUEST,
            Html("<html><body><h3>Missing code or state parameter.</h3></body></html>".into()),
        );
    };

    match state.gateway.oauth().handle_callback(&code, &oauth_state).await {
        Ok(plugin_id) => {
            let _ = state.gateway.refresh_plugin_tools(&plugin_id).await;
            let _ = state.oauth_events.send(plugin_id.clone());
            (
                StatusCode::OK,
                Html(format!(
                    "<html><body style='font-family:Segoe UI,sans-serif;padding:40px;background:#18181b;color:#f4f4f5'>
                     <h2>Signed in to Waystone ({plugin_id})</h2>
                     <p>Your OAuth token is encrypted with Windows DPAPI. You may close this Chrome tab.</p>
                     </body></html>"
                )),
            )
        }
        Err(err) => (
            StatusCode::BAD_REQUEST,
            Html(format!(
                "<html><body style='font-family:Segoe UI,sans-serif;padding:40px;background:#18181b;color:#f4f4f5'>
                 <h2>Waystone OAuth Error</h2>
                 <p>{err}</p>
                 </body></html>"
            )),
        ),
    }
}
