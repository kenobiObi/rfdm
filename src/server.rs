//! Local HTTP API used for browser integration and by `rfdm add` to reach a running instance.
//!
//! * `GET  /ping`  → `{"ok":true}`
//! * `POST /add`   → body `{"url":"…","urls":["…"],"referer":"…","cookies":"…","user_agent":"…","filename":"…"}`
//!
//! Every request must carry the shared secret in the `X-Token` header.

use std::collections::HashMap;
use std::net::SocketAddr;

use anyhow::Result;
use serde::Deserialize;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

use crate::manager::{LogLevel, Manager};
use crate::model::NewDownload;

#[derive(Deserialize, Default)]
struct AddRequest {
    url: Option<String>,
    #[serde(default)]
    urls: Vec<String>,
    referer: Option<String>,
    cookies: Option<String>,
    user_agent: Option<String>,
    filename: Option<String>,
}

/// Starts the server; returns an error if the port cannot be bound.
pub async fn run(manager: Manager, port: u16, token: String) -> Result<()> {
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let listener = TcpListener::bind(addr).await?;
    loop {
        let (stream, _) = listener.accept().await?;
        let manager = manager.clone();
        let token = token.clone();
        tokio::spawn(async move {
            let _ = handle(stream, manager, &token).await;
        });
    }
}

async fn respond(stream: &mut TcpStream, status: &str, body: &str) -> Result<()> {
    let msg = format!(
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(msg.as_bytes()).await?;
    stream.shutdown().await.ok();
    Ok(())
}

async fn handle(mut stream: TcpStream, manager: Manager, token: &str) -> Result<()> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    let header_end = loop {
        let n = tokio::time::timeout(std::time::Duration::from_secs(5), stream.read(&mut chunk)).await??;
        if n == 0 {
            return Ok(());
        }
        buf.extend_from_slice(&chunk[..n]);
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos;
        }
        if buf.len() > 64 * 1024 {
            return respond(&mut stream, "431 Request Header Fields Too Large", "{}").await;
        }
    };
    let head = String::from_utf8_lossy(&buf[..header_end]).to_string();
    let mut lines = head.lines();
    let request_line = lines.next().unwrap_or("");
    let mut parts = request_line.split_whitespace();
    let (method, path) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""));
    let headers: HashMap<String, String> = lines
        .filter_map(|l| l.split_once(':'))
        .map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_string()))
        .collect();

    if headers.get("x-token").map(String::as_str) != Some(token) {
        return respond(&mut stream, "403 Forbidden", r#"{"ok":false,"error":"bad token"}"#).await;
    }
    let length: usize = headers.get("content-length").and_then(|v| v.parse().ok()).unwrap_or(0);
    if length > 1_000_000 {
        return respond(&mut stream, "413 Payload Too Large", "{}").await;
    }
    let mut body = buf[header_end + 4..].to_vec();
    while body.len() < length {
        let n = tokio::time::timeout(std::time::Duration::from_secs(5), stream.read(&mut chunk)).await??;
        if n == 0 {
            break;
        }
        body.extend_from_slice(&chunk[..n]);
    }

    match (method, path) {
        ("GET", "/ping") => respond(&mut stream, "200 OK", r#"{"ok":true}"#).await,
        ("POST", "/add") => {
            let req: AddRequest = match serde_json::from_slice(&body) {
                Ok(r) => r,
                Err(e) => return respond(&mut stream, "400 Bad Request", &format!(r#"{{"ok":false,"error":"{e}"}}"#)).await,
            };
            let mut urls = req.urls.clone();
            urls.extend(req.url.clone());
            let template = NewDownload {
                referer: req.referer,
                cookies: req.cookies,
                user_agent: req.user_agent,
                name: if urls.len() == 1 { req.filename } else { None },
                start: true,
                ..NewDownload::default()
            };
            let report = manager.add_items(urls.iter().flat_map(|u| u.split_whitespace().map(str::to_string)).collect(), &template);
            manager.log(LogLevel::Info, format!("Browser integration: {} link(s) received", report.ids.len()));
            let body = serde_json::json!({ "ok": report.errors.is_empty(), "added": report.ids.len(), "errors": report.errors });
            respond(&mut stream, "200 OK", &body.to_string()).await
        }
        _ => respond(&mut stream, "404 Not Found", "{}").await,
    }
}

/// Sends links to an already running instance. Returns `Ok(true)` when it accepted them.
pub async fn send_to_running(port: u16, token: &str, urls: &[String]) -> Result<bool> {
    let client = reqwest::Client::builder().timeout(std::time::Duration::from_secs(3)).build()?;
    let resp = client
        .post(format!("http://127.0.0.1:{port}/add"))
        .header("X-Token", token)
        .json(&serde_json::json!({ "urls": urls }))
        .send()
        .await;
    Ok(matches!(resp, Ok(r) if r.status().is_success()))
}
