use crate::{
    Broken, Endpoint, Http, Link, Object, Request,
    older::{Failure, REVISIONS, Session},
    wire::{Fault, Operation, REVISION},
};
use serde::Deserialize;
use serde_json::Value;
use std::{collections::BTreeSet, io};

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

/// A server that `add` can use.
#[derive(Debug)]
pub struct Found {
    /// The revision both sides use, for display.
    pub revision: &'static str,
    /// How to call the tools.
    pub link: Link,
    /// All tools of the server.
    pub tools: Vec<Tool>,
}

enum Error {
    /// The first answer fits an older server. The text is its error or empty.
    Older(String),
    /// Discovery failed because of a transport error, a protocol error, or a resource limit.
    Failed(String),
}

fn refusal(status: u16, fault: Fault, first: bool) -> Error {
    let code = fault.code;
    let reason = format!(
        "The server returned error {code} ({})",
        crate::line(&fault.message)
    );
    match code {
        _ if !first || status >= 500 => Error::Failed(reason),
        // Only servers that know the current revision send the first two codes.
        -32020 | -32021 | -32603 => Error::Failed(reason),
        -32022 => {
            if let Some(supported) = fault.data.get("supported")
                && let Ok(versions) = Vec::<&str>::deserialize(supported)
                && versions.iter().any(|v| REVISIONS.contains(v))
            {
                Error::Older(reason)
            } else {
                Error::Failed("The server didn't offer a supported version of MCP.".into())
            }
        }
        _ => Error::Older(reason),
    }
}

/// Fetch the complete tool list, with the older handshake if the server needs it.
/// The transport enforces one deadline for all requests.
pub fn discover(http: &impl Http, at: &Endpoint) -> Result<Found, String> {
    let mut left = 4 << 20;
    let error = match list(http, at, None, &mut left) {
        Ok(tools) => {
            return Ok(Found {
                revision: REVISION,
                link: Link::Current,
                tools,
            });
        }
        Err(Error::Failed(reason)) => return Err(reason),
        Err(Error::Older(error)) if error.is_empty() => error,
        Err(Error::Older(error)) => error + ". ",
    };
    let mut session = Session::default();
    let found = match session.open(http, at, &mut left) {
        Ok(revision) => list(http, at, Some(&session), &mut left)
            .map(|tools| (revision, tools))
            .map_err(|(Error::Older(reason) | Error::Failed(reason))| reason),
        Err(Failure { reason, message }) => {
            let message = message.map_or(String::new(), |m| format!(" ({})", crate::line(&m)));
            Err(format!(
                "{error}The handshake for older versions of MCP failed. {}{message}.",
                reason.trim_end_matches('.')
            ))
        }
    };
    let end_session = session.end(http, at);
    let (revision, tools) = found?;
    Ok(Found {
        revision,
        link: Link::Older { end_session },
        tools,
    })
}

/// Never returns a partial list. Without a session, use the current revision.
fn list(
    http: &impl Http,
    at: &Endpoint,
    session: Option<&Session>,
    left: &mut u64,
) -> Result<Vec<Tool>, Error> {
    let mut tools = Vec::new();
    let mut names = BTreeSet::new();
    let mut cursor = None;
    for page in 1..=20 {
        let first = session.is_none() && page == 1;
        let operation = Operation::List {
            cursor: cursor.as_deref(),
        };
        let mut request = match session {
            None => Request::current(at, page, operation),
            Some(_) => Request::older(at, page, operation),
        }
        .map_err(Error::Failed)?;
        if let Some(session) = session {
            request.headers.extend(session.headers());
        }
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
            // The official Rust SDK before 1.0 sends 422 where others send 400.
            200 | 400 | 422 | 500..=599 => (),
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
        let mut ping = |id: &Value| {
            if let Some(session) = session {
                session.pong(http, at, id);
            }
        };
        let mut result = match reply.response(page, left, &mut ping) {
            Err(e) if e.kind() == io::ErrorKind::TimedOut => {
                return Err(Error::Failed(e.to_string()));
            }
            Ok(Err(fault)) => return Err(refusal(status, fault, first)),
            _ if first && matches!(status, 400 | 422) => {
                return Err(Error::Older(format!(
                    "The server returned HTTP {status} for the tool list request"
                )));
            }
            _ if status != 200 => return Err(failure("")),
            Err(e) => return Err(failure(&format!("Cannot read the response ({e})."))),
            Ok(Ok(value)) => value,
        };
        let list = result
            .get_mut("tools")
            .filter(|v| v.is_array())
            .ok_or_else(|| Error::Failed("The server didn't return a list of tools.".into()))?;
        let items: Vec<Object<Tool>> = serde_json::from_value(list.take())
            .map_err(|_| Error::Failed("The server returned an invalid tool list.".into()))?;
        if tools.len() + items.len() > 500 {
            return Err(Error::Failed(
                "The server lists more than 500 tools.".into(),
            ));
        }
        for Object(tool) in items {
            if !names.insert(tool.name.clone()) {
                return Err(Error::Failed(format!(
                    "The server listed the tool {:?} more than once.",
                    tool.name
                )));
            }
            tools.push(tool);
        }
        cursor = match result.get_mut("nextCursor").map(Value::take) {
            None => None,
            Some(Value::String(s)) => Some(s),
            _ => {
                return Err(Error::Failed(
                    "The server returned an invalid nextCursor.".into(),
                ));
            }
        };
        match result.get("resultType") {
            _ if session.is_some() => (),
            None if first => return Err(Error::Older(String::new())),
            Some(v) if v == "complete" => (),
            _ => {
                return Err(Error::Failed(
                    "The server returned an incomplete tool list.".into(),
                ));
            }
        }
        if cursor.is_none() {
            return Ok(tools);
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
            (422, json!({"message":"no session"})),
            (422, error(-32000, json!(null))),
        ] {
            let reason = list(status, vec![value]).unwrap_err();
            assert!(reason.ends_with(HANDSHAKE), "{status} {reason}");
        }
        for status in [202, 301, 401, 403, 404, 405, 406, 429, 500] {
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
