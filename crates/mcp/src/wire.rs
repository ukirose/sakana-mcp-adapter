use crate::{Endpoint, sse};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::io::{self, Read};

/// Maximum byte count in either direction for one tool call.
pub const MAX_BYTES: usize = 1 << 20;
const REVISION: &str = "2026-07-28";
const VERSION: &str = env!("CARGO_PKG_VERSION");

/// A fully framed POST. The transport supplies Host.
pub struct Request<'a> {
    /// Checked destination.
    pub at: &'a Endpoint,
    /// Includes a single Content-Length.
    pub headers: Vec<(&'static str, String)>,
    /// UTF-8 JSON-RPC message.
    pub body: Vec<u8>,
    id: u32,
}

/// The HTTP response before the first matching JSON-RPC response is decoded.
pub struct Reply<B> {
    /// HTTP status.
    pub status: u16,
    /// Location as sent by the server, for display during discovery.
    pub location: Option<String>,
    /// Content-Type, or the empty string if absent.
    pub content_type: String,
    /// Raw, undecoded response bytes.
    pub body: B,
}

/// A transport error records whether the server could have acted.
#[derive(Debug)]
pub enum Broken {
    /// Failed before delivery was possible.
    NotSent(String),
    /// Delivery cannot be ruled out.
    Unknown(String),
}

/// A single attempt, without redirects or retries.
pub trait Http {
    /// A zero-length read into a nonempty buffer means EOF.
    type Body: Read;
    /// Hand the request to the transport exactly once.
    fn send(&self, request: &Request<'_>) -> Result<Reply<Self::Body>, Broken>;
}

#[derive(Deserialize)]
pub(crate) struct Fault {
    pub code: i64,
    pub message: String,
    #[serde(default)]
    pub data: Value,
}

pub(crate) type Response = Result<Value, Fault>;

#[derive(Serialize)]
struct Message<'a> {
    jsonrpc: &'static str,
    id: u32,
    method: &'static str,
    params: Params<'a>,
}

#[derive(Serialize)]
struct Params<'a> {
    _meta: Value,
    #[serde(flatten)]
    operation: Operation<'a>,
}

#[derive(Serialize)]
#[serde(untagged)]
pub(crate) enum Operation<'a> {
    List {
        #[serde(skip_serializing_if = "Option::is_none")]
        cursor: Option<&'a str>,
    },
    Call {
        name: &'a str,
        arguments: &'a Map<String, Value>,
    },
}

impl<'a> Request<'a> {
    pub(crate) fn post(
        at: &'a Endpoint,
        id: u32,
        operation: Operation<'_>,
    ) -> Result<Self, String> {
        let (method, name) = match operation {
            Operation::List { .. } => ("tools/list", None),
            Operation::Call { name, .. } => {
                if name.is_empty() || !name.bytes().all(|b| b.is_ascii_graphic()) {
                    return Err("invalid MCP tool name".into());
                }
                ("tools/call", Some(name))
            }
        };
        let params = Params {
            _meta: json!({
                "io.modelcontextprotocol/protocolVersion": REVISION,
                "io.modelcontextprotocol/clientInfo": {"name": "sakana-mcp", "version": VERSION},
                "io.modelcontextprotocol/clientCapabilities": {}
            }),
            operation,
        };
        let body = serde_json::to_vec(&Message {
            jsonrpc: "2.0",
            id,
            method,
            params,
        })
        .map_err(|e| e.to_string())?;
        let mut headers = vec![
            ("content-type", "application/json".into()),
            ("accept", "application/json, text/event-stream".into()),
            ("accept-encoding", "identity".into()),
            ("content-length", body.len().to_string()),
            ("user-agent", format!("sakana-mcp/{VERSION}")),
            ("mcp-protocol-version", REVISION.into()),
            ("mcp-method", method.into()),
        ];
        if let Some(name) = name {
            headers.push(("mcp-name", name.into()));
        }
        Ok(Self {
            at,
            headers,
            body,
            id,
        })
    }

    pub(crate) fn response(&self, reply: Reply<impl Read>, left: &mut u64) -> io::Result<Response> {
        let events = reply
            .content_type
            .split(';')
            .next()
            .is_some_and(|s| s.trim().eq_ignore_ascii_case("text/event-stream"));
        let mut reader = reply.body.take(*left + 1);
        let response = if events {
            sse::first(&mut reader, |bytes| {
                decode(bytes, self.id, false).ok().flatten()
            })?
        } else {
            let mut bytes = Vec::new();
            reader.read_to_end(&mut bytes)?;
            if reader.limit() == 0 {
                None
            } else {
                decode(&bytes, self.id, true)?
            }
        };
        *left = reader.limit().saturating_sub(1);
        if response.is_none() && reader.limit() == 0 {
            return Err(io::Error::other("response exceeds the byte limit"));
        }
        response.ok_or_else(|| io::Error::other("no matching JSON-RPC response"))
    }
}

fn decode(bytes: &[u8], id: u32, whole_body: bool) -> io::Result<Option<Response>> {
    let value: Value = serde_json::from_slice(bytes)
        .or_else(|_| {
            // Truncating a UTF-16 string in JavaScript can split a surrogate pair.
            let mut fixed = bytes.to_vec();
            let mut rest = fixed.as_mut_slice();
            while let Some(pos) = rest.iter().position(|&b| b == b'\\') {
                let (_, escape) = rest.split_at_mut(pos);
                let Some(high) = surrogate(escape) else {
                    let Some((_, tail)) = escape.split_first_chunk_mut::<2>() else {
                        break;
                    };
                    rest = tail;
                    continue;
                };
                let (unit, tail) = escape.split_at_mut(6);
                rest = if high && surrogate(tail) == Some(false) {
                    tail.split_at_mut(6).1
                } else {
                    unit.copy_from_slice(br"\ufffd");
                    tail
                };
            }
            serde_json::from_slice(&fixed)
        })
        .map_err(|_| io::Error::other("invalid JSON response"))?;
    let single_error = whole_body && value.get("error").is_some();
    let messages = match value {
        Value::Array(items) => items,
        single => vec![single],
    };
    for mut message in messages {
        if (!single_error && message.get("id").and_then(Value::as_u64) != Some(id.into()))
            || message.get("method").is_some()
        {
            continue;
        }
        if message.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
            return Err(io::Error::other("invalid JSON-RPC version"));
        }
        let Some(map) = message.as_object_mut() else {
            continue;
        };
        match (map.remove("result"), map.remove("error")) {
            (Some(result), None) if result.is_object() => return Ok(Some(Ok(result))),
            (None, Some(error)) => {
                let fault = serde_json::from_value(error)
                    .map_err(|_| io::Error::other("invalid JSON-RPC error"))?;
                return Ok(Some(Err(fault)));
            }
            _ => return Err(io::Error::other("invalid JSON-RPC response")),
        }
    }
    Ok(None)
}

// true for a high surrogate, false for a low one.
fn surrogate(bytes: &[u8]) -> Option<bool> {
    let [b'\\', b'u', b'd' | b'D', digit, a, b, ..] = bytes else {
        return None;
    };
    if !a.is_ascii_hexdigit() || !b.is_ascii_hexdigit() {
        return None;
    }
    match digit.to_ascii_lowercase() {
        b'8' | b'9' | b'a' | b'b' => Some(true),
        b'c'..=b'f' => Some(false),
        _ => None,
    }
}
