use crate::{Broken, Endpoint, Http, MAX_BYTES, Request, wire::Operation};
use serde::Deserialize;
use serde_json::{Map, Value};

/// Model-readable text or a summary of a non-text block.
#[derive(Debug, PartialEq)]
pub enum Content {
    /// Original server text.
    Text(String),
    /// Omitted payload.
    Other {
        /// MCP content type.
        kind: String,
        /// Size of the encoded block.
        bytes: usize,
    },
}

/// Delivery and completion status for a single tool call.
#[derive(Debug, PartialEq)]
pub enum Report {
    /// No request could have reached the server.
    NotSent(String),
    /// The call may have taken effect.
    Unknown {
        /// Local assessment.
        reason: String,
        /// JSON-RPC message, if present.
        message: Option<String>,
    },
    /// The server refused the call.
    Refused {
        /// Local assessment.
        reason: String,
        /// JSON-RPC message, if present.
        message: Option<String>,
    },
    /// The server needs an interactive reply.
    NeedsInput,
    /// The server reported a tool result.
    Done {
        /// Whether the tool itself failed.
        is_error: bool,
        /// Content blocks in the order the server returned them.
        content: Vec<Content>,
        /// Optional machine-readable result.
        structured: Option<Value>,
    },
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Complete {
    #[serde(default)]
    is_error: bool,
    content: Vec<Value>,
    structured_content: Option<Value>,
}

fn complete(value: Value) -> Result<Report, &'static str> {
    let result: Complete = serde_json::from_value(value).map_err(|_| "invalid tool result")?;
    let mut content = Vec::new();
    for mut block in result.content {
        let kind = block
            .get("type")
            .and_then(Value::as_str)
            .ok_or("missing or invalid content block type")?;
        if kind == "text" {
            let Some(Value::String(text)) = block.get_mut("text").map(Value::take) else {
                return Err("invalid text block");
            };
            content.push(Content::Text(text));
        } else {
            content.push(Content::Other {
                kind: kind.into(),
                bytes: block.to_string().len(),
            });
        }
    }
    Ok(Report::Done {
        is_error: result.is_error,
        content,
        structured: result.structured_content,
    })
}

/// Attempt one call. No failure, even a timeout, causes a retry.
pub fn call(http: &impl Http, at: &Endpoint, tool: &str, arguments: &Map<String, Value>) -> Report {
    let request = match Request::post(
        at,
        1,
        Operation::Call {
            name: tool,
            arguments,
        },
    ) {
        Ok(r) if r.body.len() <= MAX_BYTES => r,
        Ok(_) => return Report::NotSent("request exceeds 1 MiB".into()),
        Err(e) => return Report::NotSent(e),
    };
    let unknown = |reason| Report::Unknown {
        reason,
        message: None,
    };
    let reply = match http.send(&request) {
        Ok(r) => r,
        Err(Broken::NotSent(e)) => return Report::NotSent(e),
        Err(Broken::Unknown(e)) => return unknown(e),
    };
    let status = reply.status;
    let response = request.response(reply, &mut (MAX_BYTES as u64));
    if (400..500).contains(&status) && status != 408 {
        let detail = match status {
            401 => ", this tool requires login, which this version doesn't support",
            403 => ", access denied. Login may be required but isn't supported in this version",
            404 => ", not found. Check the MCP server address",
            405 => ", POST not allowed at this address. Check the MCP server address",
            413 => ", the request is too large",
            429 => ", too many requests. Try again later",
            _ => "",
        };
        return Report::Refused {
            reason: format!("HTTP {status}{detail}"),
            message: response.ok().and_then(Result::err).map(|f| f.message),
        };
    }
    let value = match response {
        Ok(Err(fault)) => {
            let code = fault.code;
            let message = Some(fault.message);
            return if status < 400
                && matches!(
                    code,
                    -32700 | -32600 | -32601 | -32602 | -32020 | -32021 | -32022
                ) {
                Report::Refused {
                    reason: format!("JSON-RPC error {code}"),
                    message,
                }
            } else {
                Report::Unknown {
                    reason: format!("the server returned JSON-RPC error {code}"),
                    message,
                }
            };
        }
        _ if (300..400).contains(&status) => {
            return unknown(format!("HTTP {status} redirect was not followed"));
        }
        Err(e) if e.kind() == std::io::ErrorKind::TimedOut => return unknown(e.to_string()),
        Err(e) => return unknown(format!("HTTP {status}, {e}")),
        Ok(Ok(_)) if status != 200 => return unknown(format!("unexpected HTTP {status}")),
        Ok(Ok(value)) => value,
    };
    match value.get("resultType").and_then(Value::as_str) {
        Some("input_required") => Report::NeedsInput,
        Some("complete") => complete(value).unwrap_or_else(|s| unknown(s.into())),
        _ => unknown("missing or unknown resultType".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Reply;
    use serde_json::json;
    use std::io::{self, Read};

    struct Server(u16, &'static str, String);
    struct Stream(std::io::Cursor<Vec<u8>>, bool);
    impl Read for Stream {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let n = self.0.read(&mut buf[..1])?;
            assert!(n != 0 || !self.1, "waited past the response");
            Ok(n)
        }
    }
    impl Http for Server {
        type Body = Stream;
        fn send(&self, req: &Request<'_>) -> Result<Reply<Self::Body>, Broken> {
            let body: Value = serde_json::from_slice(req.body.as_ref().unwrap()).unwrap();
            assert_eq!(body["params"]["name"], "remote");
            assert_eq!(
                body["params"]["_meta"]["io.modelcontextprotocol/protocolVersion"],
                "2026-07-28"
            );
            assert!(req.headers.contains(&("mcp-name", "remote".into())));
            Ok(Reply {
                status: self.0,
                location: None,
                content_type: self.1.into(),
                session_id: None,
                body: Stream(
                    std::io::Cursor::new(self.2.as_bytes().to_vec()),
                    !self.1.is_empty(),
                ),
            })
        }
    }
    fn run(server: Server) -> Report {
        call(
            &server,
            &"https://example.org/".parse().unwrap(),
            Link::Current,
            "remote",
            &Map::new(),
        )
    }

    #[test]
    fn open_stream_stops_at_matching_numeric_id() {
        let event = |id: Value, text| {
            format!(
                "data: {}\r\n\r\n",
                json!({"jsonrpc":"2.0","id":id,"result":{"resultType":"complete","content":[{"type":"text","text":text}]}})
            )
        };
        let mut stream = String::from(
            "\u{feff}:keepalive\r\rdata:\n\ndata: {\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"progress\"}\n\n",
        );
        stream += &event(json!(2), "other");
        stream += &event(json!("1"), "string");
        stream += &event(json!(1), "\u{6b63}\u{89e3}").replace(",\"", ",\r\ndata: \"");
        assert_eq!(
            run(Server(200, "Text/Event-Stream; charset=utf-8", stream)),
            Report::Done {
                is_error: false,
                content: vec![Content::Text("\u{6b63}\u{89e3}".into())],
                structured: None
            }
        );
    }

    #[test]
    fn request_and_response_limits_preserve_delivery_state() {
        let server = Server(200, "", String::new());
        let at = "https://example.org".parse().unwrap();
        let mut args = Map::new();
        args.insert("large".into(), Value::String("x".repeat(MAX_BYTES)));
        assert!(matches!(
            call(&server, &at, Link::Current, "remote", &args),
            Report::NotSent { .. }
        ));
        let text = json!({"jsonrpc":"2.0","id":1,"result":{"resultType":"complete","content":[]}})
            .to_string();
        let exact = format!("{text}{}", " ".repeat(MAX_BYTES - text.len()));
        assert!(matches!(
            run(Server(200, "", exact.clone())),
            Report::Done { .. }
        ));
        assert!(matches!(
            run(Server(200, "", exact + " ")),
            Report::Unknown { .. }
        ));
    }

    #[test]
    fn tool_failure_is_distinct_from_rpc_refusal() {
        let reply = json!({"jsonrpc":"2.0","id":1,"result":{
            "resultType":"complete","isError":true,"structuredContent":{"reason":"missing"},
            "content":[{"type":"text","text":"not found"},{"type":"image","data":"abc"}]
        }});
        let Report::Done {
            is_error,
            content,
            structured,
        } = run(Server(200, "", reply.to_string()))
        else {
            panic!("lost tool result")
        };
        assert!(is_error);
        assert_eq!(content[0], Content::Text("not found".into()));
        assert!(matches!(&content[1],Content::Other{kind,bytes} if kind=="image" && *bytes>0));
        assert_eq!(structured, Some(json!({"reason":"missing"})));
    }
}
