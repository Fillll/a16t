use crate::monitor::{App, now_ms};
use a16t::{archive::Transmission, classification::classify};
use axum::{
    Json, Router,
    body::Body,
    extract::{Path, Query, State},
    http::{StatusCode, header},
    response::{
        Html, IntoResponse, Response,
        sse::{Event, KeepAlive, Sse},
    },
    routing::get,
};
use bytes::Bytes;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::HashMap, convert::Infallible, time::Duration};
use tokio::sync::broadcast::error::RecvError;

async fn snapshot(app: &App) -> Result<Value, String> {
    let archive = app.archive.clone();
    let clips = tokio::task::spawn_blocking(move || archive.recent())
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())?;
    let h = app.health.lock().unwrap();
    Ok(
        json!({"profile":app.profile,"source":app.source,"receiver":h.receiver,"channels":h.channels,
        "clips":clips,"archive_error":h.archive_error,"dropped_clips":h.dropped_clips}),
    )
}
async fn state(State(app): State<App>) -> Response {
    match snapshot(&app).await {
        Ok(value) => Json(value).into_response(),
        Err(error) => {
            eprintln!("State read failed: {error}");
            StatusCode::SERVICE_UNAVAILABLE.into_response()
        }
    }
}
#[derive(Serialize)]
struct TimelineMark {
    #[serde(flatten)]
    recording: Transmission,
    kind: &'static str,
    kind_source: &'static str,
    preview: Option<String>,
}

impl TimelineMark {
    fn new(recording: Transmission, default_kind: &str) -> Self {
        let transcript = recording.transcript.as_deref();
        let (kind, kind_source) = classify(transcript, default_kind);
        let preview = transcript.and_then(transcript_preview);
        Self {
            recording,
            kind,
            kind_source,
            preview,
        }
    }
}

fn transcript_preview(text: &str) -> Option<String> {
    let normalized = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut chars = normalized.chars();
    let mut preview: String = chars.by_ref().take(120).collect();
    if chars.next().is_some() {
        preview.push('…');
    }
    (!preview.is_empty()).then_some(preview)
}

#[derive(Deserialize)]
struct TimelineBounds {
    end_ms: Option<i64>,
}

async fn timeline(State(app): State<App>, Query(bounds): Query<TimelineBounds>) -> Response {
    const HOUR_MS: i64 = 3_600_000;
    let now = now_ms();
    let end_ms = bounds.end_ms.unwrap_or(now).clamp(i64::MIN + HOUR_MS, now);
    let start_ms = end_ms - HOUR_MS;
    let archive = app.archive.clone();
    let source = app.source.clone();
    let channels: HashMap<_, _> = app
        .health
        .lock()
        .unwrap()
        .channels
        .iter()
        .map(|ch| (ch.id.clone(), (ch.frequency_hz, ch.default_kind)))
        .collect();
    let result = tokio::task::spawn_blocking(move || -> anyhow::Result<_> {
        let earliest_ms = archive.earliest_transmission(
            &source,
            channels
                .iter()
                .map(|(channel, &(frequency_hz, _))| (channel.as_str(), frequency_hz)),
        )?;
        let transmissions: Vec<_> = archive
            .transmissions(&source, start_ms, end_ms)?
            .into_iter()
            .filter_map(|recording| {
                let &(frequency, default_kind) = channels.get(&recording.channel)?;
                if frequency != recording.frequency_hz {
                    return None;
                }
                Some(TimelineMark::new(recording, default_kind))
            })
            .collect();
        Ok((earliest_ms, transmissions))
    })
    .await;
    let (earliest_ms, transmissions) = match result {
        Ok(Ok(rows)) => rows,
        Ok(Err(error)) => {
            eprintln!("Timeline read failed: {error}");
            return StatusCode::SERVICE_UNAVAILABLE.into_response();
        }
        Err(error) => {
            eprintln!("Timeline worker failed: {error}");
            return StatusCode::SERVICE_UNAVAILABLE.into_response();
        }
    };
    (
        [(header::CACHE_CONTROL, "no-store")],
        Json(
            json!({"profile":app.profile,"source":app.source,"start_ms":start_ms,"end_ms":end_ms,"earliest_ms":earliest_ms,
            "transmissions":transmissions}),
        ),
    )
        .into_response()
}

#[derive(Deserialize)]
struct HistoryAnchor {
    id: Option<i64>,
    #[serde(default)]
    window: bool,
}

#[derive(Serialize)]
struct ChannelClip<'a> {
    #[serde(flatten)]
    recording: &'a Transmission,
    transcript: Option<&'a str>,
    transcription_status: &'a str,
    kind: &'static str,
    kind_source: &'static str,
}

#[derive(Default, Serialize)]
struct HistoryResponse<'a> {
    clip: Option<ChannelClip<'a>>,
    previous_id: Option<i64>,
    next_id: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    window: Option<HistoryWindow>,
}

#[derive(Default, Serialize)]
struct HistoryWindow {
    items: Vec<TimelineMark>,
    older_id: Option<i64>,
    newer_id: Option<i64>,
}

async fn channel_history(
    State(app): State<App>,
    Path(channel): Path<String>,
    Query(anchor): Query<HistoryAnchor>,
) -> Response {
    let config = app
        .health
        .lock()
        .unwrap()
        .channels
        .iter()
        .find(|item| item.id == channel)
        .map(|item| (item.frequency_hz, item.default_kind));
    let Some((frequency_hz, default_kind)) = config else {
        return StatusCode::NOT_FOUND.into_response();
    };

    let archive = app.archive.clone();
    let id = anchor.id;
    let mut history = match tokio::task::spawn_blocking(move || {
        if anchor.window {
            archive.channel_history_window(&app.source, &channel, frequency_hz, id)
        } else {
            archive.channel_history(&app.source, &channel, frequency_hz, id)
        }
    })
    .await
    {
        Ok(Ok(history)) => history,
        Ok(Err(error)) => {
            eprintln!("Channel history read failed: {error}");
            return StatusCode::SERVICE_UNAVAILABLE.into_response();
        }
        Err(error) => {
            eprintln!("Channel history worker failed: {error}");
            return StatusCode::SERVICE_UNAVAILABLE.into_response();
        }
    };
    let response = match &mut history {
        Some(history) => {
            let recording = &history.recording;
            let transcript = recording.transcript.as_deref();
            let (kind, kind_source) = classify(transcript, default_kind);
            HistoryResponse {
                clip: Some(ChannelClip {
                    recording,
                    transcript,
                    transcription_status: &recording.transcription_status,
                    kind,
                    kind_source,
                }),
                previous_id: history.previous_id,
                next_id: history.next_id,
                window: history.window.take().map(|window| HistoryWindow {
                    items: window
                        .items
                        .into_iter()
                        .map(|recording| TimelineMark::new(recording, default_kind))
                        .collect(),
                    older_id: window.older_id,
                    newer_id: window.newer_id,
                }),
            }
        }
        None if id.is_some() => return StatusCode::NOT_FOUND.into_response(),
        None => HistoryResponse {
            window: anchor.window.then(HistoryWindow::default),
            ..HistoryResponse::default()
        },
    };
    ([(header::CACHE_CONTROL, "no-store")], Json(response)).into_response()
}

async fn events(State(app): State<App>) -> impl IntoResponse {
    Sse::new(async_stream::stream! {
        let mut tick = tokio::time::interval(Duration::from_millis(350));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tick.tick().await;
            match snapshot(&app).await {
                Ok(value) => yield Ok::<_, Infallible>(Event::default().event("state").data(value.to_string())),
                Err(e) => { eprintln!("Event stream state read failed: {e}"); break; }
            }
        }
    }).keep_alive(KeepAlive::default())
}
async fn clip(State(app): State<App>, Path(id): Path<i64>) -> Response {
    let resource = tokio::task::spawn_blocking(move || app.archive.audio(id)).await;
    match resource {
        Ok(Ok(Some((path, mime)))) => match tokio::fs::read(path).await {
            Ok(bytes) => ([(header::CONTENT_TYPE, mime)], bytes).into_response(),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                StatusCode::NOT_FOUND.into_response()
            }
            Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
        },
        Ok(Ok(None)) => StatusCode::NOT_FOUND.into_response(),
        _ => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}
async fn listen(State(app): State<App>, Path(channel): Path<String>) -> Response {
    let i = app
        .health
        .lock()
        .unwrap()
        .channels
        .iter()
        .position(|ch| ch.id == channel);
    let Some(i) = i else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if app.stream_finished() {
        return StatusCode::GONE.into_response();
    }
    let mut audio = app.audio[i].subscribe();
    let body = async_stream::stream! {
        // RIFF unknown-length PCM stream, mono, 16000 Hz, signed little-endian 16 bit.
        yield Ok::<_, Infallible>(Bytes::from_static(b"RIFF\xff\xff\xff\xffWAVEfmt \x10\0\0\0\x01\0\x01\0\x80\x3e\0\0\0\x7d\0\0\x02\0\x10\0data\xff\xff\xff\xff"));
        loop {
            match tokio::time::timeout(Duration::from_secs(1), audio.recv()).await {
                Ok(Ok(chunk)) => yield Ok(chunk),
                Ok(Err(RecvError::Lagged(_))) => continue,
                Ok(Err(RecvError::Closed)) => break,
                Err(_) if app.stream_finished() => break,
                Err(_) => continue,
            }
        }
    };
    (
        [
            (header::CONTENT_TYPE, "audio/wav"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        Body::from_stream(body),
    )
        .into_response()
}
pub fn router(app: App) -> Router {
    Router::new()
        .route(
            "/",
            get(|| async { Html(include_str!("../web/index.html")) }),
        )
        .route(
            "/a16t-mark.svg",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "image/svg+xml")],
                    include_str!("../web/a16t-mark.svg"),
                )
            }),
        )
        .route(
            "/app.js",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "text/javascript")],
                    include_str!("../web/app.js"),
                )
            }),
        )
        .route(
            "/styles.css",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "text/css")],
                    include_str!("../web/styles.css"),
                )
            }),
        )
        .route(
            "/timeline.js",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "text/javascript")],
                    include_str!("../web/timeline.js"),
                )
            }),
        )
        .route(
            "/timeline.css",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "text/css")],
                    include_str!("../web/timeline.css"),
                )
            }),
        )
        .route(
            "/settings.js",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "text/javascript")],
                    include_str!("../web/settings.js"),
                )
            }),
        )
        .route(
            "/api/settings",
            get(crate::web_settings::read)
                .put(crate::web_settings::update)
                .layer(axum::extract::DefaultBodyLimit::max(16 * 1024)),
        )
        .route("/api/state", get(state))
        .route("/api/timeline", get(timeline))
        .route("/api/channels/{channel}/history", get(channel_history))
        .route("/events", get(events))
        .route("/api/clips/{id}/audio", get(clip))
        .route("/api/listen/{channel}", get(listen))
        .with_state(app)
}
