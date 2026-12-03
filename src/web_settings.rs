use crate::monitor::App;
use a16t::archive::SettingsUpdate;
use axum::{
    Json,
    extract::{ConnectInfo, State, rejection::JsonRejection},
    http::{HeaderMap, StatusCode, Uri, header},
    response::{IntoResponse, Response},
};
use serde_json::json;
use std::net::{IpAddr, SocketAddr};

/// The LAN dashboard can read settings. Mutations require a local connection or a
/// loopback proxy serving the operator's explicitly trusted, authenticated HTTPS origin.
fn editor_origin(
    headers: &HeaderMap,
    peer: SocketAddr,
    trusted_origin: Option<&str>,
) -> Option<String> {
    if !peer.ip().is_loopback() {
        return None;
    }
    let authority = headers.get(header::HOST)?.to_str().ok()?;
    let parsed = authority.parse::<axum::http::uri::Authority>().ok()?;
    let host = parsed.host().trim_matches(['[', ']']);
    if host.eq_ignore_ascii_case("localhost")
        || host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
    {
        return Some(format!("http://{authority}"));
    }
    let origin: Uri = trusted_origin?.parse().ok()?;
    if origin.scheme_str() == Some("https")
        && origin.authority() == Some(&parsed)
        && matches!(origin.path(), "" | "/")
        && origin.query().is_none()
    {
        return Some(format!("https://{authority}"));
    }
    None
}

fn trusted_editor(headers: &HeaderMap, peer: SocketAddr) -> Option<String> {
    editor_origin(
        headers,
        peer,
        std::env::var("A16T_SETTINGS_ORIGIN").ok().as_deref(),
    )
}

fn problem(status: StatusCode, message: &str) -> Response {
    (
        status,
        [(header::CACHE_CONTROL, "no-store")],
        Json(json!({"error":message})),
    )
        .into_response()
}

async fn response(app: App, editable: bool) -> Response {
    let archive = app.archive;
    match tokio::task::spawn_blocking(move || archive.settings()).await {
        Ok(Ok(settings)) => {
            #[derive(serde::Serialize)]
            struct Data {
                #[serde(flatten)]
                settings: a16t::archive::WatchboardSettings,
                settings_editable: bool,
            }
            (
                [(header::CACHE_CONTROL, "no-store")],
                Json(Data {
                    settings,
                    settings_editable: editable,
                }),
            )
                .into_response()
        }
        _ => problem(
            StatusCode::SERVICE_UNAVAILABLE,
            "Could not read the recording settings.",
        ),
    }
}

pub async fn read(
    State(app): State<App>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Response {
    response(app, trusted_editor(&headers, peer).is_some()).await
}

pub async fn update(
    State(app): State<App>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: Result<Json<SettingsUpdate>, JsonRejection>,
) -> Response {
    let editor = trusted_editor(&headers, peer);
    if editor.is_none()
        || editor.as_deref() != headers.get(header::ORIGIN).and_then(|o| o.to_str().ok())
    {
        return problem(
            StatusCode::FORBIDDEN,
            "Open Settings through the local dashboard connection to make changes.",
        );
    }
    let Ok(Json(update)) = body else {
        return problem(
            StatusCode::BAD_REQUEST,
            "Provide valid settings as a JSON object.",
        );
    };
    let archive = app.archive.clone();
    match tokio::task::spawn_blocking(move || archive.update_settings(update)).await {
        Ok(Ok(())) => response(app, true).await,
        Ok(Err(error)) => problem(StatusCode::BAD_REQUEST, &error.to_string()),
        Err(_) => problem(
            StatusCode::SERVICE_UNAVAILABLE,
            "Could not save the recording settings.",
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn origin(host: &str, peer: &str, trusted: Option<&str>) -> Option<String> {
        let mut headers = HeaderMap::new();
        headers.insert(header::HOST, host.parse().unwrap());
        editor_origin(&headers, peer.parse().unwrap(), trusted)
    }

    #[test]
    fn only_local_or_explicit_https_proxy_can_edit() {
        let peer = "127.0.0.1:2000";
        assert_eq!(
            origin("127.0.0.1:8787", peer, None).as_deref(),
            Some("http://127.0.0.1:8787")
        );
        assert!(origin("[::1]:8787", "[::1]:5000", None).is_some());
        assert!(origin("localhost:8787", "10.1.1.3:5000", None).is_none());
        assert!(origin("remote.example", peer, None).is_none());
        assert!(origin("pi.local", peer, Some("http://pi.local")).is_none());
        assert!(origin("other.local", peer, Some("https://pi.local")).is_none());
        assert!(origin("pi.local", peer, Some("https://pi.local")).is_some());
    }
}
