//! Crew: a board as a page, for Crew's browser panel (docs/crew/crew-board.md,
//! "The page"; its design is Paper's "Crew Board — swarm panel").
//!
//! Each board this engine leads is served at `http://127.0.0.1:<port>/b/<token>/`:
//! - the page itself (`crew_board_page.html`: one file, in Crew's look);
//! - `state`: the board as JSON (its cursor and token left out);
//! - `events`: the same again on every change, as server-sent events;
//! - `say`, `cancel`, `add` (POST, JSON): a note to every agent, a cancel
//!   (some tasks, or all open work), one more task.
//!
//! The token is the board's own (random, kept with it), and the port is kept
//! and taken again while it's free, so a link lasts across restarts. Loopback
//! only. A request must name this port's own host (no DNS rebinding); a POST
//! must be JSON, which a page elsewhere can't send without a preflight that
//! is never answered, and from this origin when it says one. The page sends
//! no referrer, so following a link out never carries its address.

use std::convert::Infallible;
use std::path::PathBuf;
use std::sync::Weak;
use std::time::Duration;

use bytes::Bytes;
use futures::StreamExt as _;
use http_body_util::combinators::UnsyncBoxBody;
use http_body_util::{BodyExt as _, Full, Limited, StreamBody};
use hyper::body::{Frame, Incoming};
use hyper::header::{self, HeaderValue};
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::sync::watch;
use zeron_harness::CancellationToken;

use super::{BoardError, BoardView, CrewBoard, Inner, StartParams, TaskInput};

type Body = UnsyncBoxBody<Bytes, Infallible>;

const PAGE: &str = include_str!("crew_board_page.html");
/// The largest act the page sends (a note is at most 16,000 characters).
const MAX_POST: usize = 96 * 1024;
/// A comment down a quiet event stream, so nothing between closes it.
const KEEP_ALIVE: Duration = Duration::from_secs(15);
const SECURITY: &str = "default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src 'self' data:; connect-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'";

/// Serve the pages of `inner`'s boards; the port they're on.
pub(super) async fn serve(inner: Weak<Inner>, port_file: PathBuf, stop: CancellationToken) -> std::io::Result<u16> {
    let kept = std::fs::read_to_string(&port_file)
        .ok()
        .and_then(|text| text.trim().parse::<u16>().ok())
        .filter(|port| *port != 0);
    let listener = match kept {
        Some(port) => match TcpListener::bind(("127.0.0.1", port)).await {
            Ok(listener) => listener,
            Err(_) => TcpListener::bind(("127.0.0.1", 0)).await?,
        },
        None => TcpListener::bind(("127.0.0.1", 0)).await?,
    };
    let port = listener.local_addr()?.port();
    if kept != Some(port)
        && let Err(error) = std::fs::write(&port_file, port.to_string())
    {
        tracing::warn!(%error, "crew: the boards' page port couldn't be kept");
    }
    tokio::spawn(async move {
        loop {
            let accepted = tokio::select! {
                _ = stop.cancelled() => break,
                accepted = listener.accept() => accepted,
            };
            let stream = match accepted {
                Ok((stream, _)) => stream,
                Err(_) => {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    continue;
                }
            };
            let (inner, stop) = (inner.clone(), stop.clone());
            tokio::spawn(async move {
                let service = hyper::service::service_fn(move |request| {
                    let (inner, stop) = (inner.clone(), stop.clone());
                    async move { Ok::<_, Infallible>(route(&inner, port, &stop, request).await) }
                });
                let _ = hyper::server::conn::http1::Builder::new()
                    .serve_connection(TokioIo::new(stream), service)
                    .await;
            });
        }
    });
    Ok(port)
}

async fn route(inner: &Weak<Inner>, port: u16, stop: &CancellationToken, request: Request<Incoming>) -> Response<Body> {
    if !own_host(&request, port) {
        return words(StatusCode::MISDIRECTED_REQUEST, "This page answers only at its own address.");
    }
    let path = request.uri().path().to_owned();
    let Some(rest) = path.strip_prefix("/b/") else {
        return words(StatusCode::NOT_FOUND, "No such page.");
    };
    let Some((token, action)) = rest.split_once('/') else {
        // The page's own addresses are relative to the slash.
        return redirect(&format!("/b/{rest}/"));
    };
    let Some(inner) = inner.upgrade() else {
        return words(StatusCode::SERVICE_UNAVAILABLE, "Crew is stopping.");
    };
    let Some(board) = inner.by_token(token) else {
        return words(StatusCode::NOT_FOUND, "No such board here.");
    };
    let chat = board.chat_id.clone();
    let method = request.method().clone();
    match (method, action) {
        (Method::GET, "") => page(),
        (Method::GET, "state") => json_body(StatusCode::OK, &public(&board.view.borrow())),
        (Method::GET, "events") => events(board.view.subscribe(), stop.clone()),
        (Method::POST, "say" | "cancel" | "add") => {
            if !own_json(&request, port) {
                return json_body(StatusCode::FORBIDDEN, &json!({ "ok": false, "error": "Only this page's own acts are taken." }));
            }
            let body = match read_json(request).await {
                Ok(body) => body,
                Err(error) => return json_body(StatusCode::BAD_REQUEST, &json!({ "ok": false, "error": error })),
            };
            let boards = CrewBoard { inner };
            let text = |key: &str| body.get(key).and_then(Value::as_str).unwrap_or_default().to_owned();
            let done = match action {
                "say" => boards.say(&chat, &text("text"), &text("requestId")).await.map(|message| json!({ "ok": true, "message": message })),
                "cancel" => {
                    let ids = body.get("taskIds").and_then(Value::as_array).map(|ids| {
                        ids.iter().filter_map(Value::as_str).map(str::to_owned).collect::<Vec<_>>()
                    });
                    boards.cancel(&chat, ids).await.map(|cancelled| json!({ "ok": true, "cancelled": cancelled }))
                }
                _ => boards
                    .start(StartParams {
                        chat_id: chat,
                        tasks: vec![TaskInput { title: text("title"), body: text("body"), after: vec![] }],
                        settings: None,
                        agents: None,
                        request_id: text("requestId"),
                    })
                    .await
                    .map(|_| json!({ "ok": true })),
            };
            match done {
                Ok(answer) => json_body(StatusCode::OK, &answer),
                Err(error) => json_body(status_of(&error), &json!({ "ok": false, "error": error.to_string() })),
            }
        }
        _ => words(StatusCode::NOT_FOUND, "No such page."),
    }
}

/// The board as the page reads it: no cursor, no token; with the scheme its
/// agents' chats open in Crew by (`<scheme>://notification/<chat>`) and the
/// engine's clock.
fn public(view: &BoardView) -> Value {
    let mut value = serde_json::to_value(view).unwrap_or(Value::Null);
    if let Some(object) = value.as_object_mut() {
        object.remove("cursor");
        object.remove("pageToken");
        object.insert("linkScheme".into(), json!(zeron_notify::scheme()));
        object.insert("now".into(), json!(crate::now_ms()));
    }
    value
}

/// The board now, then again on every change, as server-sent events (one
/// line of JSON each), with a comment now and then while it's quiet.
fn events(rx: watch::Receiver<BoardView>, stop: CancellationToken) -> Response<Body> {
    let frames = futures::stream::unfold((rx, stop, true), |(mut rx, stop, first)| async move {
        if first {
            let event = event(&public(&rx.borrow_and_update()));
            return Some((event, (rx, stop, false)));
        }
        tokio::select! {
            _ = stop.cancelled() => None,
            changed = rx.changed() => match changed {
                Ok(()) => {
                    let event = event(&public(&rx.borrow_and_update()));
                    Some((event, (rx, stop, false)))
                }
                Err(_) => None,
            },
            _ = tokio::time::sleep(KEEP_ALIVE) => Some((Bytes::from_static(b": still here\n\n"), (rx, stop, false))),
        }
    });
    let body = StreamBody::new(frames.map(|bytes| Ok::<_, Infallible>(Frame::data(bytes))));
    let mut response = Response::new(body.boxed_unsync());
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("text/event-stream"));
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

fn event(value: &Value) -> Bytes {
    Bytes::from(format!("data: {value}\n\n"))
}

/// The request names this port's own host: never a name that only resolves
/// here (DNS rebinding).
fn own_host(request: &Request<Incoming>, port: u16) -> bool {
    request
        .headers()
        .get(header::HOST)
        .and_then(|host| host.to_str().ok())
        .is_some_and(|host| host == format!("127.0.0.1:{port}") || host == format!("localhost:{port}"))
}

/// A POST of JSON, from this origin when it names one.
fn own_json(request: &Request<Incoming>, port: u16) -> bool {
    let is_json = request
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|kind| kind.to_str().ok())
        .is_some_and(|kind| kind.trim_start().to_ascii_lowercase().starts_with("application/json"));
    let own_origin = match request.headers().get(header::ORIGIN).and_then(|origin| origin.to_str().ok()) {
        None => true,
        Some(origin) => origin == format!("http://127.0.0.1:{port}") || origin == format!("http://localhost:{port}"),
    };
    is_json && own_origin
}

async fn read_json(request: Request<Incoming>) -> Result<Value, &'static str> {
    let bytes = Limited::new(request.into_body(), MAX_POST)
        .collect()
        .await
        .map_err(|_| "the request is too large or broken")?
        .to_bytes();
    serde_json::from_slice(&bytes).map_err(|_| "the request isn't JSON")
}

fn status_of(error: &BoardError) -> StatusCode {
    match error {
        BoardError::Invalid(_) => StatusCode::BAD_REQUEST,
        BoardError::NotHere(_) => StatusCode::NOT_FOUND,
        BoardError::SignedOut(_) => StatusCode::UNAUTHORIZED,
        BoardError::Refused { .. } | BoardError::Unreachable(_) => StatusCode::BAD_GATEWAY,
    }
}

fn full(bytes: impl Into<Bytes>) -> Body {
    Full::new(bytes.into()).map_err(|never| match never {}).boxed_unsync()
}

fn page() -> Response<Body> {
    let mut response = Response::new(full(PAGE));
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("text/html; charset=utf-8"));
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static(SECURITY));
    headers.insert(header::REFERRER_POLICY, HeaderValue::from_static("no-referrer"));
    headers.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    response
}

fn json_body(status: StatusCode, value: &Value) -> Response<Body> {
    let mut response = Response::new(full(value.to_string()));
    *response.status_mut() = status;
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("application/json"));
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

fn words(status: StatusCode, text: &'static str) -> Response<Body> {
    let mut response = Response::new(full(text));
    *response.status_mut() = status;
    response.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static("text/plain; charset=utf-8"));
    response
}

fn redirect(to: &str) -> Response<Body> {
    let mut response = Response::new(full(""));
    *response.status_mut() = StatusCode::MOVED_PERMANENTLY;
    if let Ok(location) = HeaderValue::from_str(to) {
        response.headers_mut().insert(header::LOCATION, location);
    }
    response
}
