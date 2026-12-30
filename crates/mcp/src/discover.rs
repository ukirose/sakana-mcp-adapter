use crate::{
    Broken, Endpoint, Http, Request,
    wire::{Fault, Operation},
};
use serde::Deserialize;
use serde_json::Value;
use std::{collections::BTreeSet, fmt, io};

/// A tool listed by the server. The caller checks each tool's input schema
/// and optional metadata.
#[derive(Debug, Deserialize)]
pub struct Tool {
    /// Server-side name.
    pub name: String,
    /// Original input schema.
    #[serde(rename = "inputSchema", default)]
    pub input_schema: Value,
    /// Optional fields, including description, annotations and execution.
    #[serde(flatten)]
    pub metadata: serde_json::Map<String, Value>,
}

/// Discovery never returns a partial list.
#[derive(Debug, PartialEq)]
pub enum Error {
    /// A legacy handshake would be needed.
    Older,
    /// Discovery failed because of a transport error, a protocol error, or a resource limit.
    Failed(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Older => f.write_str(
                "sakana-mcp doesn't yet support servers that use older versions of MCP.",
            ),
            Self::Failed(reason) => f.write_str(reason),
        }
    }
}
impl std::error::Error for Error {}

fn refusal(status: u16, fault: Fault, first_page: bool) -> Error {
    match fault.code {
        -32022 if first_page && status < 500 => {
            let known = ["2025-11-25", "2025-06-18", "2025-03-26"];
            if let Some(supported) = fault.data.get("supported")
                && let Ok(versions) = Vec::<&str>::deserialize(supported)
                && versions.iter().any(|v| known.contains(v))
            {
                Error::Older
            } else {
                Error::Failed("The server didn't offer a supported version of MCP.".into())
            }
        }
        code => {
            let mut reason = format!(
                "The server returned error {code} ({})",
                crate::line(&fault.message)
            );
            if first_page && code != -32603 && status < 500 {
                reason.push_str(
                    ". The server may use an older version of MCP that sakana-mcp doesn't support yet.",
                );
            }
            Error::Failed(reason)
        }
    }
}

/// Fetch the complete tool list. The transport enforces one deadline for all pages.
pub fn discover(http: &impl Http, at: &Endpoint) -> Result<Vec<Tool>, Error> {
    let mut left = 4 << 20;
    let mut tools = Vec::new();
    let mut names = BTreeSet::new();
    let mut cursor = None;
    for page in 1..=20 {
        let request = Request::post(
            at,
            page,
            Operation::List {
                cursor: cursor.as_deref(),
            },
        )
        .map_err(Error::Failed)?;
        let reply = http.send(&request).map_err(|e| match e {
            Broken::NotSent(s) | Broken::Unknown(s) => Error::Failed(s),
        })?;
        let status = reply.status;
        let failure = |reason: &str| {
            Error::Failed(
                format!("The server returned HTTP {status} for the tool list request. {reason}")
                    .trim_end()
                    .into(),
            )
        };
        match status {
            200 | 400 | 500..=599 => (),
            300..=303 | 307 | 308 => {
                let address = crate::line(reply.location.as_deref().unwrap_or_default());
                if address.is_empty() {
                    return Err(failure(""));
                }
                return Err(Error::Failed(format!(
                    "The server returned an HTTP {status} redirect to {address}. Run add again with the new address only if you trust it."
                )));
            }
            404 | 405 => return Err(failure("Check the MCP server address.")),
            429 => return Err(failure("Too many requests. Try again later.")),
            401 => {
                return Err(failure(
                    "This server requires login, which this version of sakana-mcp doesn't support.",
                ));
            }
            403 => {
                return Err(failure(
                    "Access denied. The server may require login, which this version of sakana-mcp doesn't support.",
                ));
            }
            _ => return Err(failure("")),
        }
        let mut result = match request.response(reply, &mut left) {
            Err(e) if e.kind() == io::ErrorKind::TimedOut => {
                return Err(Error::Failed(e.to_string()));
            }
            Ok(Err(fault)) => return Err(refusal(status, fault, page == 1)),
            _ if status != 200 => return Err(failure("")),
            Err(e) => return Err(failure(&format!("Cannot read the response ({e})."))),
            Ok(Ok(value)) => value,
        };
        let list = result
            .get_mut("tools")
            .filter(|v| v.is_array())
            .ok_or_else(|| Error::Failed("The server didn't return a list of tools.".into()))?;
        let items: Vec<Tool> = serde_json::from_value(list.take())
            .map_err(|_| Error::Failed("The server returned an invalid tool list.".into()))?;
        match result.get("resultType") {
            None if page == 1 => return Err(Error::Older),
            Some(v) if v == "complete" => (),
            _ => {
                return Err(Error::Failed(
                    "The server returned an incomplete tool list.".into(),
                ));
            }
        }
        if tools.len() + items.len() > 500 {
            return Err(Error::Failed(
                "The server lists more than 500 tools.".into(),
            ));
        }
        for tool in items {
            if !names.insert(tool.name.clone()) {
                return Err(Error::Failed(format!(
                    "The server listed the tool {:?} more than once.",
                    tool.name
                )));
            }
            tools.push(tool);
        }
        match result.get_mut("nextCursor").map(Value::take) {
            None => return Ok(tools),
            Some(Value::String(s)) => cursor = Some(s),
            _ => {
                return Err(Error::Failed(
                    "The server returned an invalid nextCursor.".into(),
                ));
            }
        }
    }
    Err(Error::Failed(
        "The server's tool list spans more than 20 pages.".into(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Reply;
    use serde_json::json;
    use std::cell::RefCell;

    struct Pages(u16, RefCell<std::vec::IntoIter<Value>>);
    impl Http for Pages {
        type Body = std::io::Cursor<Vec<u8>>;
        fn send(&self, req: &Request<'_>) -> Result<Reply<Self::Body>, Broken> {
            if req.name != "tools/list" {
                return Err(Broken::NotSent("offline".into()));
            }
            let body: Value = serde_json::from_slice(req.body.as_ref().unwrap()).unwrap();
            assert_eq!(body["method"], "tools/list");
            assert!(!req.headers.iter().any(|(k, _)| *k == "mcp-name"));
            if body["id"] == 1 {
                assert!(body["params"].get("cursor").is_none());
            } else {
                assert_eq!(body["params"]["cursor"], "");
            }
            let mut value = self.1.borrow_mut().next().unwrap();
            if value.get("jsonrpc").is_none() {
                value["jsonrpc"] = json!("2.0");
                value["id"] = body["id"].clone();
            }
            Ok(Reply {
                status: self.0,
                location: None,
                content_type: "text/plain".into(),
                session_id: None,
                body: std::io::Cursor::new(value.to_string().into_bytes()),
            })
        }
    }

    fn list(status: u16, pages: Vec<Value>) -> Result<Vec<Tool>, String> {
        let found = discover(
            &Pages(status, RefCell::new(pages.into_iter())),
            &"https://example.org".parse().unwrap(),
        )?;
        assert_eq!((found.revision, found.link), ("2026-07-28", Link::Current));
        Ok(found.tools)
    }

    const HANDSHAKE: &str = "The handshake for older versions of MCP failed. initialize: offline.";

    #[test]
    fn empty_cursor_is_a_page_and_duplicates_fail_the_whole_list() {
        let first =
            json!({"result":{"resultType":"complete","tools":[{"name":"a"}],"nextCursor":""}});
        let last = |name| json!({"result":{"resultType":"complete","tools":[{"name":name}]}});
        assert_eq!(list(200, vec![first.clone(), last("b")]).unwrap().len(), 2);
        assert_eq!(
            list(200, vec![first, last("a")]).unwrap_err(),
            r#"The server listed the tool "a" more than once."#
        );
        assert!(
            list(
                200,
                vec![json!({"result":{"resultType":"complete","tools":[],"nextCursor":""}}); 20]
            )
            .is_err()
        );
    }

    #[test]
    fn only_the_first_page_can_suggest_an_older_server() {
        let first = json!({"result":{"resultType":"complete","tools":[],"nextCursor":""}});
        for (second, reason) in [
            (
                json!({"error":{"code":-32602,"message":"cursor expired"}}),
                "The server returned error -32602 (cursor expired)",
            ),
            (
                json!({"error":{"code":-32022,"message":"version","data":{"supported":["2025-11-25"]}}}),
                "The server returned error -32022 (version)",
            ),
            (
                json!({"result":{"tools":[]}}),
                "The server returned an incomplete tool list.",
            ),
        ] {
            assert_eq!(list(200, vec![first.clone(), second]).unwrap_err(), reason);
        }
    }

    #[test]
    fn distinguish_older_servers_from_http_and_protocol_failures() {
        let error = |code, versions: Value| json!({"error":{"code":code,"message":"no","data":{"requested":"2026-07-28","supported":versions}}});
        for (status, value) in [
            (200, json!({"result":{"tools":[]}})),
            (200, error(-32022, json!(["2025-11-25"]))),
            (400, error(-32022, json!(["2026-07-28", "2025-03-26"]))),
            (200, error(-32000, json!(null))),
            (400, error(-32601, json!(null))),
            (400, json!({"result":{"resultType":"complete","tools":[]}})),
            (400, json!({"message":"no session"})),
        ] {
            let reason = list(status, vec![value]).unwrap_err();
            assert!(reason.ends_with(HANDSHAKE), "{status} {reason}");
        }
        for status in [202, 301, 401, 403, 404, 405, 422, 429, 500] {
            for value in [error(-32000, json!([])), json!({"result":{"tools":[]}})] {
                let reason = list(status, vec![value]).unwrap_err();
                assert!(!reason.contains("handshake"), "{status} {reason}");
            }
        }
        for code in [-32020, -32021, -32022, -32603] {
            for status in [200, 400] {
                let reason = list(status, vec![error(code, json!(["unknown"]))]).unwrap_err();
                assert!(!reason.contains("handshake"), "{code} {reason}");
            }
        }
    }

    #[test]
    fn listing_reports_the_actual_error() {
        for (status, code, hint) in [
            (200, -32603, false),
            (400, -32000, true),
            (200, -32601, true),
            (200, -32020, false),
            (500, -32000, false),
            (503, -32603, false),
        ] {
            for id in [json!(null), json!("server-error")] {
                let reply = json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":"  database\n  \tis\u{e0100}\u{2028}\u{3000}down  "}});
                let suffix = if hint {
                    format!(". {HANDSHAKE}")
                } else {
                    String::new()
                };
                assert_eq!(
                    list(status, vec![reply]).unwrap_err(),
                    format!("The server returned error {code} (database is down){suffix}")
                );
            }
        }
        for status in [404, 405] {
            assert_eq!(
                list(status, vec![json!({})]).unwrap_err(),
                format!(
                    "The server returned HTTP {status} for the tool list request. Check the MCP server address."
                )
            );
        }
        for (status, reason) in [
            (401, "This server requires login"),
            (403, "Access denied. The server may require login"),
        ] {
            assert_eq!(
                list(status, vec![json!({})]).unwrap_err(),
                format!(
                    "The server returned HTTP {status} for the tool list request. {reason}, which this version of sakana-mcp doesn't support."
                )
            );
        }
    }

    #[test]
    fn only_supported_lists_the_offered_revisions() {
        for data in [
            json!({"supportedVersions":["2025-06-18"]}),
            json!({"supportedProtocolVersions":["2025-06-18"]}),
            json!({"requested":"2025-06-18","supported":["other"]}),
            json!({"supported":"2025-06-18"}),
            json!({"supported":[false,"2025-06-18"]}),
        ] {
            let reply = json!({"error":{"code":-32022,"message":"no","data":data}});
            assert_eq!(
                list(400, vec![reply]).unwrap_err(),
                "The server didn't offer a supported version of MCP."
            );
        }
    }

    #[test]
    fn listing_tells_the_user_when_to_try_again() {
        let error = list(429, vec![json!({})]).unwrap_err();
        assert!(
            error.contains("429") && error.contains("Try again later."),
            "{error}"
        );
    }

    #[test]
    fn limits_apply_across_pages() {
        let tools: Vec<_> = (0..500).map(|n| json!({"name":n.to_string()})).collect();
        let first = json!({"result":{"resultType":"complete","tools":tools,"nextCursor":""}});
        let one_more = json!({"result":{"resultType":"complete","tools":[{"name":"extra"}]}});
        assert!(
            list(200, vec![first, one_more])
                .unwrap_err()
                .contains("500")
        );
        let large = json!({"result":{"resultType":"complete","tools":[],"nextCursor":"","note":"a".repeat(2<<20)}});
        assert!(
            list(200, vec![large.clone(), large])
                .unwrap_err()
                .contains("byte limit")
        );
        assert!(
            list(
                200,
                vec![json!({"result":{"resultType":"complete","tools":[],"nextCursor":null}})]
            )
            .is_err()
        );
    }
}
