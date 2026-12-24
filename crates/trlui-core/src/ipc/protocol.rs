//! NDJSON IPC v1: one request, one response per connection.

use serde::Serialize;
use serde_json::Value;

pub const PROTOCOL_VERSION: u64 = 1;
pub const MAX_LINE_BYTES: usize = 64 * 1024;
pub const UNSUPPORTED_MESSAGE: &str = "Unsupported IPC version or message type";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IpcRequest {
    Focus,
    OpenPath { path: String },
}

impl IpcRequest {
    pub fn to_line(&self) -> String {
        let v = match self {
            IpcRequest::Focus => serde_json::json!({"v": PROTOCOL_VERSION, "type": "focus"}),
            IpcRequest::OpenPath { path } => {
                serde_json::json!({"v": PROTOCOL_VERSION, "type": "open_path", "path": path})
            }
        };
        format!("{v}\n")
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct IpcResponse {
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl IpcResponse {
    pub fn ok() -> Self {
        Self {
            ok: true,
            error: None,
        }
    }

    pub fn error(msg: impl Into<String>) -> Self {
        Self {
            ok: false,
            error: Some(msg.into()),
        }
    }

    pub fn to_line(&self) -> String {
        format!("{}\n", serde_json::to_string(self).expect("response serializes"))
    }

    pub fn parse(line: &[u8]) -> Option<Self> {
        let v: Value = serde_json::from_slice(line).ok()?;
        Some(Self {
            ok: v.get("ok")?.as_bool()?,
            error: v.get("error").and_then(Value::as_str).map(str::to_string),
        })
    }
}

/// Parse one request line. `Err` carries the response to send back.
pub fn parse_request(line: &[u8]) -> Result<IpcRequest, IpcResponse> {
    let v: Value = serde_json::from_slice(line)
        .map_err(|_| IpcResponse::error("Malformed IPC request"))?;
    let unsupported = || IpcResponse::error(UNSUPPORTED_MESSAGE);
    if v.get("v").and_then(Value::as_u64) != Some(PROTOCOL_VERSION) {
        return Err(unsupported());
    }
    match v.get("type").and_then(Value::as_str) {
        Some("focus") => Ok(IpcRequest::Focus),
        Some("open_path") => match v.get("path").and_then(Value::as_str) {
            Some(p) if !p.is_empty() => Ok(IpcRequest::OpenPath { path: p.to_string() }),
            _ => Err(IpcResponse::error("open_path requires a non-empty path")),
        },
        _ => Err(unsupported()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_valid() {
        assert_eq!(
            parse_request(br#"{"v":1,"type":"focus"}"#),
            Ok(IpcRequest::Focus)
        );
        assert_eq!(
            parse_request(br#"{"v":1,"type":"open_path","path":"/x"}"#),
            Ok(IpcRequest::OpenPath { path: "/x".into() })
        );
    }

    #[test]
    fn rejects_unknown() {
        for bad in [
            &br#"{"v":2,"type":"focus"}"#[..],
            br#"{"v":1,"type":"nope"}"#,
            br#"{"type":"focus"}"#,
        ] {
            let e = parse_request(bad).unwrap_err();
            assert_eq!(e.error.as_deref(), Some(UNSUPPORTED_MESSAGE));
        }
        assert!(!parse_request(b"not json").unwrap_err().ok);
        assert!(!parse_request(br#"{"v":1,"type":"open_path"}"#).unwrap_err().ok);
    }

    #[test]
    fn response_lines() {
        assert_eq!(IpcResponse::ok().to_line(), "{\"ok\":true}\n");
        let r = IpcResponse::error("boom");
        assert_eq!(IpcResponse::parse(r.to_line().trim().as_bytes()), Some(r));
    }

    #[test]
    fn request_roundtrip() {
        let r = IpcRequest::OpenPath { path: "/a b".into() };
        assert_eq!(parse_request(r.to_line().trim().as_bytes()), Ok(r));
    }
}
