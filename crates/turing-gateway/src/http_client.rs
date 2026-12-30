//! Minimal async HTTP/1.1 JSON client built directly on `tokio::net::TcpStream`
//! so `turing-gateway` adds zero new external dependencies to the workspace.

use serde_json::Value;
use std::collections::HashMap;
use std::time::Duration;
use thiserror::Error;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::timeout;

const DEFAULT_TIMEOUT: Duration = Duration::from_secs(15);
const WEBHOOK_TIMEOUT: Duration = Duration::from_secs(3);
const MAX_RESPONSE_BYTES: usize = 8 * 1024 * 1024;

#[derive(Debug, Error)]
pub enum HttpClientError {
    #[error("unsupported or invalid URL '{0}' (expected http://host[:port][/path])")]
    InvalidUrl(String),
    #[error("network I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("request timed out")]
    Timeout,
    #[error("malformed HTTP response: {0}")]
    MalformedResponse(String),
    #[error("invalid JSON response: {0}")]
    InvalidJson(#[from] serde_json::Error),
}

#[derive(Clone, Debug)]
pub struct ParsedUrl {
    pub host: String,
    pub port: u16,
    pub path: String,
}

impl ParsedUrl {
    pub fn parse(raw: &str) -> Result<Self, HttpClientError> {
        let trimmed = raw.trim();
        let rest = trimmed
            .strip_prefix("http://")
            .ok_or_else(|| HttpClientError::InvalidUrl(trimmed.to_string()))?;
        let (authority, path) = match rest.find('/') {
            Some(idx) => (&rest[..idx], rest[idx..].to_string()),
            None => (rest, "/".to_string()),
        };
        if authority.is_empty() {
            return Err(HttpClientError::InvalidUrl(trimmed.to_string()));
        }
        let (host, port) = if authority.starts_with('[') {
            // IPv6 literal like [::1]:8545
            let end = authority
                .find(']')
                .ok_or_else(|| HttpClientError::InvalidUrl(trimmed.to_string()))?;
            let host = authority[..=end].to_string();
            let after = &authority[end + 1..];
            let port = if let Some(p) = after.strip_prefix(':') {
                p.parse::<u16>()
                    .map_err(|_| HttpClientError::InvalidUrl(trimmed.to_string()))?
            } else if after.is_empty() {
                80
            } else {
                return Err(HttpClientError::InvalidUrl(trimmed.to_string()));
            };
            (host, port)
        } else if let Some((h, p)) = authority.rsplit_once(':') {
            let port = p
                .parse::<u16>()
                .map_err(|_| HttpClientError::InvalidUrl(trimmed.to_string()))?;
            (h.to_string(), port)
        } else {
            (authority.to_string(), 80)
        };
        if host.is_empty() {
            return Err(HttpClientError::InvalidUrl(trimmed.to_string()));
        }
        Ok(Self { host, port, path })
    }

    pub fn host_header(&self) -> String {
        if self.port == 80 {
            self.host.clone()
        } else {
            format!("{}:{}", self.host, self.port)
        }
    }

    pub fn connect_addr(&self) -> String {
        format!("{}:{}", self.host, self.port)
    }
}

#[derive(Debug)]
pub struct HttpJsonResponse {
    pub status: u16,
    pub body: Value,
}

fn join_base_and_path(base_url: &str, path: &str) -> String {
    let base = base_url.trim().trim_end_matches('/');
    let rel = if path.starts_with('/') {
        path.to_string()
    } else {
        format!("/{path}")
    };
    format!("{base}{rel}")
}

fn decode_chunked(raw: &[u8]) -> Result<Vec<u8>, HttpClientError> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    loop {
        let rel_crlf = raw[pos..]
            .windows(2)
            .position(|w| w == b"\r\n")
            .ok_or_else(|| HttpClientError::MalformedResponse("missing chunk size CRLF".into()))?;
        let line = std::str::from_utf8(&raw[pos..pos + rel_crlf])
            .map_err(|_| HttpClientError::MalformedResponse("non-utf8 chunk size".into()))?;
        let size_hex = line.split(';').next().unwrap_or("").trim();
        let size = usize::from_str_radix(size_hex, 16)
            .map_err(|_| HttpClientError::MalformedResponse(format!("bad chunk size: {line}")))?;
        pos += rel_crlf + 2;
        if size == 0 {
            break;
        }
        if pos + size > raw.len() {
            return Err(HttpClientError::MalformedResponse(
                "truncated chunk payload".into(),
            ));
        }
        out.extend_from_slice(&raw[pos..pos + size]);
        pos += size;
        if raw.get(pos..pos + 2) == Some(b"\r\n") {
            pos += 2;
        }
    }
    Ok(out)
}

async fn request_json(
    method: &str,
    full_url: &str,
    payload: Option<&Value>,
    req_timeout: Duration,
) -> Result<HttpJsonResponse, HttpClientError> {
    let url = ParsedUrl::parse(full_url)?;
    let body_bytes = match payload {
        Some(v) => serde_json::to_vec(v)?,
        None => Vec::new(),
    };

    let mut req = format!(
        "{method} {} HTTP/1.1\r\nHost: {}\r\nAccept: application/json\r\nConnection: close\r\n",
        url.path,
        url.host_header()
    );
    if payload.is_some() {
        req.push_str("Content-Type: application/json\r\n");
        req.push_str(&format!("Content-Length: {}\r\n", body_bytes.len()));
    }
    req.push_str("\r\n");

    let raw_response = timeout(req_timeout, async {
        let mut stream = TcpStream::connect(url.connect_addr()).await?;
        stream.write_all(req.as_bytes()).await?;
        if !body_bytes.is_empty() {
            stream.write_all(&body_bytes).await?;
        }
        stream.flush().await?;

        let mut buf = Vec::new();
        let mut chunk = [0u8; 8192];
        loop {
            let n = stream.read(&mut chunk).await?;
            if n == 0 {
                break;
            }
            if buf.len() + n > MAX_RESPONSE_BYTES {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "response exceeded max allowed size",
                ));
            }
            buf.extend_from_slice(&chunk[..n]);
        }
        Ok::<Vec<u8>, std::io::Error>(buf)
    })
    .await
    .map_err(|_| HttpClientError::Timeout)??;

    let header_end = raw_response
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or_else(|| HttpClientError::MalformedResponse("missing header terminator".into()))?;
    let header_str = std::str::from_utf8(&raw_response[..header_end])
        .map_err(|_| HttpClientError::MalformedResponse("non-utf8 headers".into()))?;
    let body_raw = &raw_response[header_end + 4..];

    let mut lines = header_str.split("\r\n");
    let status_line = lines
        .next()
        .ok_or_else(|| HttpClientError::MalformedResponse("missing status line".into()))?;
    let status = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse::<u16>().ok())
        .ok_or_else(|| HttpClientError::MalformedResponse(format!("bad status: {status_line}")))?;

    let mut headers = HashMap::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_ascii_lowercase());
        }
    }

    let decoded = if headers
        .get("transfer-encoding")
        .map(|v| v.contains("chunked"))
        .unwrap_or(false)
    {
        decode_chunked(body_raw)?
    } else if let Some(len) = headers
        .get("content-length")
        .and_then(|v| v.parse::<usize>().ok())
    {
        if len <= body_raw.len() {
            body_raw[..len].to_vec()
        } else {
            return Err(HttpClientError::MalformedResponse(
                "body shorter than Content-Length".into(),
            ));
        }
    } else {
        body_raw.to_vec()
    };

    let body = if decoded.trim_ascii().is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&decoded)?
    };
    Ok(HttpJsonResponse { status, body })
}

pub async fn get_json(base_url: &str, path: &str) -> Result<HttpJsonResponse, HttpClientError> {
    let full = join_base_and_path(base_url, path);
    request_json("GET", &full, None, DEFAULT_TIMEOUT).await
}

pub async fn post_json(
    base_url: &str,
    path: &str,
    body: &Value,
) -> Result<HttpJsonResponse, HttpClientError> {
    let full = join_base_and_path(base_url, path);
    request_json("POST", &full, Some(body), DEFAULT_TIMEOUT).await
}

pub async fn fire_webhook(url: &str, payload: &Value) -> Result<u16, HttpClientError> {
    let resp = request_json("POST", url, Some(payload), WEBHOOK_TIMEOUT).await?;
    Ok(resp.status)
}
