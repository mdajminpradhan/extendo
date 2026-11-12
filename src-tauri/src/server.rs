//! HTTP (viewer page) + WebSocket signaling on one LAN port.
use crate::peer;
use crate::state::{lock, App};
use crate::streamer::{Ctrl, Screen};
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{ConnectInfo, Path, State};
use axum::http::header;
use axum::response::{Html, IntoResponse, Response};
use axum::routing::get;
use axum::Router;
use serde_json::{json, Value};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::atomic::Ordering;
use std::sync::{Arc, OnceLock};
use tokio::sync::mpsc;
use tracing::{info, warn};

fn viewer_html() -> &'static str {
    static HTML: OnceLock<String> = OnceLock::new();
    HTML.get_or_init(|| {
        include_str!("../../viewer/viewer.html").replace("/*__VIEWER_JS__*/", include_str!("../../viewer/dist/viewer.js"))
    })
}

/// Bind the configured port, or the next free one of the following 10.
pub async fn start(app: Arc<App>) -> Result<u16, String> {
    let base = app.general().port;
    let mut listener = None;
    for p in base..base.saturating_add(11) {
        match tokio::net::TcpListener::bind((Ipv4Addr::UNSPECIFIED, p)).await {
            Ok(l) => {
                listener = Some(l);
                break;
            }
            Err(e) => warn!(port = p, error = %e, "port unavailable"),
        }
    }
    let listener = listener.ok_or_else(|| format!("Ports {base}-{} are all in use", base + 10))?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    if port != base {
        app.report_error(format!("Port {base} is in use; using {port} instead"));
    }
    app.port.store(port, Ordering::Relaxed);
    let router = Router::new()
        .route("/", get(index))
        .route("/d/{id}", get(viewer))
        .route("/ws/{id}", get(ws))
        .with_state(app);
    tauri::async_runtime::spawn(async move {
        if let Err(e) = axum::serve(listener, router.into_make_service_with_connect_info::<SocketAddr>()).await {
            warn!(error = %e, "http server stopped");
        }
    });
    info!(port, "server listening");
    Ok(port)
}

async fn index(State(app): State<Arc<App>>) -> Html<String> {
    let items: String = lock(&app.cfg)
        .displays
        .iter()
        .map(|d| format!("<li><a href=\"/d/{}\">{}</a> <small>{}×{}</small></li>", d.id, html_escape(&d.name), d.width, d.height))
        .collect();
    Html(format!(
        "<!doctype html><meta name=viewport content=\"width=device-width\"><title>Extendo</title>\
         <body style=\"font:16px system-ui;background:#111;color:#eee;padding:24px\"><h1>Extendo displays</h1><ul>{items}</ul>"
    ))
}

fn html_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

async fn viewer(Path(_id): Path<String>) -> Response {
    ([(header::CACHE_CONTROL, "no-store")], Html(viewer_html())).into_response()
}

async fn ws(ws: WebSocketUpgrade, Path(id): Path<String>, State(app): State<Arc<App>>, ConnectInfo(addr): ConnectInfo<SocketAddr>) -> Response {
    ws.on_upgrade(move |socket| session(app, id, addr, socket))
}

fn parse_screen(v: &Value) -> Screen {
    let g = |k: &str| v.get(k).and_then(Value::as_f64).unwrap_or(0.0);
    Screen { w: g("w").max(0.0) as u32, h: g("h").max(0.0) as u32, dpr: g("dpr") as f32 }
}

async fn session(app: Arc<App>, id: String, addr: SocketAddr, mut socket: WebSocket) {
    let (out_tx, mut out_rx) = mpsc::unbounded_channel::<String>();
    let Some(streamer) = app.streamer(&id) else {
        let _ = socket.send(Message::Text(json!({"type":"error","fatal":true,"text":"Unknown display. Check the URL in the Extendo app."}).to_string().into())).await;
        return;
    };
    let peer_id = app.next_peer_id();
    let mut hello: Option<(String, String, Screen)> = None;
    let mut close_tx: Option<mpsc::Sender<()>> = None;
    let mut joined = false;
    info!(peer = peer_id, %addr, display = %id, "viewer websocket opened");

    loop {
        tokio::select! {
            out = out_rx.recv() => {
                let Some(out) = out else { break };
                if socket.send(Message::Text(out.into())).await.is_err() { break; }
            }
            msg = socket.recv() => {
                let Some(Ok(msg)) = msg else { break };
                let Message::Text(text) = msg else { continue };
                let Ok(v) = serde_json::from_str::<Value>(&text) else { continue };
                match v.get("type").and_then(Value::as_str).unwrap_or("") {
                    "hello" => {
                        let key = v.get("deviceKey").and_then(Value::as_str).unwrap_or("").chars().take(64).collect::<String>();
                        let label = v.get("label").and_then(Value::as_str).unwrap_or("Viewer").chars().take(64).collect::<String>();
                        let screen = parse_screen(v.get("screen").unwrap_or(&Value::Null));
                        hello = Some((key, label, screen));
                        let _ = out_tx.send(json!({"type":"ready"}).to_string());
                    }
                    "offer" => {
                        let Some((key, label, screen)) = hello.clone() else { continue };
                        let sdp = v.get("sdp").and_then(Value::as_str).unwrap_or("");
                        let local_ip = crate::net::local_ip_for(addr.ip()).unwrap_or(IpAddr::V4(Ipv4Addr::UNSPECIFIED));
                        let kbps = app.display_cfg(&id).map(|d| d.quality.target().bitrate_kbps).unwrap_or(5000);
                        match peer::create(local_ip, sdp, kbps).await {
                            Ok(p) => {
                                if joined { let _ = streamer.tx.send(Ctrl::Leave { peer: peer_id }); }
                                let _ = out_tx.send(json!({"type":"answer","sdp":p.answer}).to_string());
                                let (ctx, crx) = mpsc::channel(1);
                                close_tx = Some(ctx);
                                let _ = streamer.tx.send(Ctrl::Join { peer: peer_id, high: p.high, notify: out_tx.clone(), device_key: key, label, screen });
                                joined = true;
                                let frames = streamer.frames.subscribe();
                                let ctrl = streamer.tx.clone();
                                tauri::async_runtime::spawn(peer::run(p.rtc, p.socket, peer_id, p.high, frames, ctrl, crx));
                            }
                            Err(e) => {
                                warn!(peer = peer_id, error = %e, "offer rejected");
                                let _ = out_tx.send(json!({"type":"error","text":e}).to_string());
                            }
                        }
                    }
                    "stats" => { let _ = streamer.tx.send(Ctrl::ViewerStats { peer: peer_id, stats: v.get("stats").cloned().unwrap_or(Value::Null) }); }
                    "screen" => {
                        let s = parse_screen(v.get("screen").unwrap_or(&Value::Null));
                        if let Some(h) = hello.as_mut() { h.2 = s; }
                        let _ = streamer.tx.send(Ctrl::Screen { peer: peer_id, screen: s });
                    }
                    "match-request" => { let _ = streamer.tx.send(Ctrl::MatchRequest { peer: peer_id }); }
                    "keyframe" => { let _ = streamer.tx.send(Ctrl::Keyframe); }
                    "ping" => { let _ = out_tx.send(json!({"type":"pong"}).to_string()); }
                    _ => {}
                }
            }
        }
    }
    if joined {
        let _ = streamer.tx.send(Ctrl::Leave { peer: peer_id });
    }
    drop(close_tx);
    info!(peer = peer_id, "viewer websocket closed");
}
