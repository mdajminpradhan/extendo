//! HTTP (viewer page) + WebSocket signaling on one LAN port.
use crate::peer;
use crate::state::{lock, App};
use crate::streamer::{Ctrl, Screen};
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{ConnectInfo, Path, Request, State};
use axum::http::{header, StatusCode};
use axum::middleware::Next;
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
        .route("/{slot}", get(viewer))
        .route("/favicon.ico", get(|| icon(include_bytes!("../icons/32x32.png"))))
        .route("/icon.png", get(|| icon(include_bytes!("../icons/128x128@2x.png"))))
        .route("/d/{id}", get(viewer))
        .route("/ws", get(ws_only))
        .route("/ws/", get(ws_only))
        .route("/ws/{id}", get(ws))
        .layer(axum::middleware::from_fn_with_state(app.clone(), guard))
        .with_state(app);
    tauri::async_runtime::spawn(async move {
        if let Err(e) = axum::serve(listener, router.into_make_service_with_connect_info::<SocketAddr>()).await {
            warn!(error = %e, "http server stopped");
        }
    });
    info!(port, "server listening");
    Ok(port)
}

/// Host names this server is reached by. Anything else is another website pointing its own name
/// at our address (DNS rebinding) to get at the screen.
fn host_allowed(host: &str, own: &str) -> bool {
    let name = match host.rsplit_once(':') {
        Some((n, port)) if port.bytes().all(|b| b.is_ascii_digit()) && !n.ends_with(':') => n,
        _ => host,
    };
    let name = name.trim_matches(['[', ']']).to_ascii_lowercase();
    name.parse::<IpAddr>().is_ok()
        || name == "localhost"
        || name.ends_with(".local")
        // Plain computer names, and names handed out by routers ("pc.lan", "pc.fritz.box").
        || !name.is_empty() && own.trim_end_matches(".local").eq_ignore_ascii_case(name.split('.').next().unwrap_or(""))
}

async fn guard(State(app): State<Arc<App>>, req: Request, next: Next) -> Response {
    let text = |v: Option<&header::HeaderValue>| v.and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
    let host = text(req.headers().get(header::HOST));
    let own = lock(&app.hostname).clone();
    if !host_allowed(&host, &own) {
        warn!(%host, "request for an unknown host name refused");
        return (StatusCode::FORBIDDEN, "Open Extendo by the address shown in the app.").into_response();
    }
    // Browsers let any website open a WebSocket to us; only our own page may.
    let origin = text(req.headers().get(header::ORIGIN));
    if !origin.is_empty() && origin.split_once("://").map(|o| o.1) != Some(host.as_str()) {
        warn!(%origin, "cross-site request refused");
        return StatusCode::FORBIDDEN.into_response();
    }
    next.run(req).await
}

async fn index(State(app): State<Arc<App>>) -> Response {
    let single = lock(&app.cfg).displays.len() == 1;
    if single {
        return viewer(Path(String::new())).await;
    }
    let items: String = lock(&app.cfg)
        .displays
        .iter()
        .map(|d| format!("<a href=\"/{}\"><b>{}</b><span>{} · {}×{}</span></a>", d.slot, d.slot, html_escape(&d.name), d.width, d.height))
        .collect();
    let body = if items.is_empty() { "<p>No displays yet. Add one in the Extendo app, then reload this page.</p>".into() } else { items };
    ([(header::CACHE_CONTROL, "no-store")], Html(include_str!("../../viewer/index.html").replace("<!--DISPLAYS-->", &body))).into_response()
}

fn html_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

async fn icon(png: &'static [u8]) -> Response {
    ([(header::CONTENT_TYPE, "image/png"), (header::CACHE_CONTROL, "max-age=86400")], png).into_response()
}

async fn viewer(Path(_id): Path<String>) -> Response {
    ([(header::CACHE_CONTROL, "no-store")], Html(viewer_html())).into_response()
}

async fn ws_only(ws: WebSocketUpgrade, app: State<Arc<App>>, addr: ConnectInfo<SocketAddr>) -> Response {
    self::ws(ws, Path(String::new()), app, addr).await
}

async fn ws(ws: WebSocketUpgrade, Path(id): Path<String>, State(app): State<Arc<App>>, ConnectInfo(addr): ConnectInfo<SocketAddr>) -> Response {
    ws.max_message_size(256 * 1024).on_upgrade(move |socket| session(app, id, addr, socket))
}

fn parse_screen(v: &Value) -> Screen {
    let g = |k: &str| v.get(k).and_then(Value::as_f64).unwrap_or(0.0);
    Screen { w: g("w").max(0.0) as u32, h: g("h").max(0.0) as u32, dpr: g("dpr") as f32 }
}

async fn session(app: Arc<App>, id: String, addr: SocketAddr, mut socket: WebSocket) {
    let (out_tx, mut out_rx) = mpsc::unbounded_channel::<String>();
    let found = lock(&app.cfg).resolve(&id).map(|d| d.id.clone());
    let Some((id, streamer)) = found.and_then(|id| app.streamer(&id).map(|s| (id, s))) else {
        let _ = socket.send(Message::Text(json!({"type":"error","fatal":true,"text":"This display doesn't exist any more. Check the address in the Extendo app."}).to_string().into())).await;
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
                        match peer::create(local_ip, sdp).await {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_local_host_names_are_served() {
        for ok in ["192.168.1.5:8737", "192.168.1.5", "[fe80::1]:8737", "localhost:8737", "my-pc.local:8737", "My-PC:8737", "my-pc.fritz.box:8737"] {
            assert!(host_allowed(ok, "my-pc.local"), "{ok}");
        }
        for bad in ["evil.com", "evil.com:8737", "192.168.1.5.nip.io:8737", "", "my-pc-evil.com"] {
            assert!(!host_allowed(bad, "my-pc.local"), "{bad}");
        }
        assert!(!host_allowed("", ""));
    }
}
