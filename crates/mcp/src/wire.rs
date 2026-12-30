use crate::{Endpoint, sse};
use serde::{
    Deserialize, Deserializer, Serialize,
    de::{DeserializeOwned, Error},
};
use serde_json::{Map, Value, json};
use std::io::{self, Read};

/// Maximum byte count in either direction for one tool call.
pub const MAX_BYTES: usize = 1 << 20;
pub(crate) const REVISION: &str = "2026-07-28";
const VERSION: &str = env!("CARGO_PKG_VERSION");
pub(crate) const AGENT: &str = concat!("sakana-mcp/", env!("CARGO_PKG_VERSION"));

/// A fully framed request. The transport supplies Host.
pub struct Request<'a> {
    /// Checked destination.
    pub at: &'a Endpoint,
    /// JSON-RPC method, `ping` for the answer to one, or `DELETE`. For the log.
    pub name: &'static str,
    /// Includes a single Content-Length if there is a body.
    pub headers: Vec<(&'static str, String)>,
    /// UTF-8 JSON-RPC message of a POST. A DELETE has none.
    pub body: Option<Vec<u8>>,
}

/// The HTTP response before the first matching JSON-RPC response is decoded.
pub struct Reply<B> {
    /// HTTP status.
    pub status: u16,
    /// Location as sent by the server, for display during discovery.
    pub location: Option<String>,
    /// Content-Type, or the empty string if absent.
    pub content_type: String,
    /// Mcp-Session-Id as sent by an older server.
    pub session_id: Option<String>,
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

/// A struct that comes from an object. Serde alone would also fill it from an array.
/// Every struct that a server or a manifest supplies is read through this.
pub struct Object<T>(pub T);

impl<'de, T: DeserializeOwned> Deserialize<'de> for Object<T> {
    fn deserialize<D: Deserializer<'de>>(source: D) -> Result<Self, D::Error> {
        let map = Map::deserialize(source)?;
        T::deserialize(Value::Object(map))
            .map(Self)
            .map_err(D::Error::custom)
    }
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
    #[serde(skip_serializing_if = "Option::is_none")]
    _meta: Option<Value>,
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

/// The name and version that every server gets.
pub(crate) fn client() -> Value {
    json!({"name": "sakana-mcp", "version": VERSION})
}

impl<'a> Request<'a> {
    /// `tools/list` or `tools/call` of the current revision.
    pub(crate) fn current(
        at: &'a Endpoint,
        id: u32,
        operation: Operation<'_>,
    ) -> Result<Self, String> {
        let tool = match operation {
            Operation::List { .. } => None,
            Operation::Call { name, .. } => {
                if name.is_empty() || !name.bytes().all(|b| b.is_ascii_graphic()) {
                    return Err("invalid MCP tool name".into());
                }
                Some(("mcp-name", name.into()))
            }
        };
        let meta = json!({
            "io.modelcontextprotocol/protocolVersion": REVISION,
            "io.modelcontextprotocol/clientInfo": client(),
            "io.modelcontextprotocol/clientCapabilities": {}
        });
        let mut request = Self::operation(at, id, Some(meta), operation)?;
        request.headers.extend([
            ("mcp-protocol-version", REVISION.into()),
            ("mcp-method", request.name.into()),
        ]);
        request.headers.extend(tool);
        Ok(request)
    }

    /// The same for an older revision. The headers of its session are still missing.
    pub(crate) fn older(
        at: &'a Endpoint,
        id: u32,
        operation: Operation<'_>,
    ) -> Result<Self, String> {
        Self::operation(at, id, None, operation)
    }

    fn operation(
        at: &'a Endpoint,
        id: u32,
        meta: Option<Value>,
        operation: Operation<'_>,
    ) -> Result<Self, String> {
        let method = match operation {
            Operation::List { .. } => "tools/list",
            Operation::Call { .. } => "tools/call",
        };
        let params = Params {
            _meta: meta,
            operation,
        };
        let message = Message {
            jsonrpc: "2.0",
            id,
            method,
            params,
        };
        let body = serde_json::to_vec(&message).map_err(|e| e.to_string())?;
        Ok(Self::post(at, method, body))
    }

    /// Any JSON-RPC message. The headers that name a revision are still missing.
    pub(crate) fn post(at: &'a Endpoint, name: &'static str, body: Vec<u8>) -> Self {
        let headers = vec![
            ("content-type", "application/json".into()),
            ("accept", "application/json, text/event-stream".into()),
            ("accept-encoding", "identity".into()),
            ("content-length", body.len().to_string()),
            ("user-agent", AGENT.into()),
        ];
        Self {
            at,
            name,
            headers,
            body: Some(body),
        }
    }
}

impl<B: Read> Reply<B> {
    /// Read up to the first response with this ID. Pass on the ID of every `ping` before it.
    pub(crate) fn response(
        self,
        id: u32,
        left: &mut u64,
        ping: &mut dyn FnMut(&Value),
    ) -> io::Result<Response> {
        let events = self
            .content_type
            .split(';')
            .next()
            .is_some_and(|s| s.trim().eq_ignore_ascii_case("text/event-stream"));
        let mut reader = self.body.take(*left + 1);
        let response = if events {
            sse::first(&mut reader, |bytes| {
                decode(bytes, id, false, ping).ok().flatten()
            })
        } else {
            let mut bytes = Vec::new();
            match reader.read_to_end(&mut bytes) {
                Ok(_) if reader.limit() == 0 => Ok(None),
                Ok(_) => decode(&bytes, id, true, ping),
                Err(e) => Err(e),
            }
        };
        // Even an answer that nobody can read uses up the budget.
        *left = reader.limit().saturating_sub(1);
        let response = response?;
        if response.is_none() && reader.limit() == 0 {
            return Err(io::Error::other("response exceeds the byte limit"));
        }
        response.ok_or_else(|| io::Error::other("no matching JSON-RPC response"))
    }
}

/// What an HTTP status says about a failed request.
pub(crate) fn describe(status: u16) -> String {
    let detail = match status {
        300..=399 => " redirect was not followed",
        401 => ", this tool requires login, which this version doesn't support",
        403 => ", access denied. Login may be required but isn't supported in this version",
        404 => ", not found. Check the MCP server address",
        405 => ", POST not allowed at this address. Check the MCP server address",
        413 => ", the request is too large",
        429 => ", too many requests. Try again later",
        _ => "",
    };
    format!("HTTP {status}{detail}")
}

fn decode(
    bytes: &[u8],
    id: u32,
    whole_body: bool,
    ping: &mut dyn FnMut(&Value),
) -> io::Result<Option<Response>> {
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
        let valid_version = message.get("jsonrpc").and_then(Value::as_str) == Some("2.0");
        if valid_version
            && message.get("method").and_then(Value::as_str) == Some("ping")
            && let Some(id) = message.get("id")
            && (id.is_string() || id.is_i64() || id.is_u64())
        {
            ping(id);
        }
        if (!single_error && message.get("id").and_then(Value::as_u64) != Some(id.into()))
            || message.get("method").is_some()
        {
            continue;
        }
        if !valid_version {
            return Err(io::Error::other("invalid JSON-RPC version"));
        }
        let Some(map) = message.as_object_mut() else {
            continue;
        };
        match (map.remove("result"), map.remove("error")) {
            (Some(result), None) if result.is_object() => return Ok(Some(Ok(result))),
            (None, Some(error)) => {
                let Object(fault) = serde_json::from_value(error)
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
