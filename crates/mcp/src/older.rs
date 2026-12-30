//! What revisions 2025-03-26 to 2025-11-25 need around a request: a handshake and sessions.

use crate::{
    Broken, Endpoint, Http, Reply, Request,
    wire::{AGENT, client, describe},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{cell::Cell, ops::RangeInclusive};

const NEWEST: &str = "2025-11-25";

/// The revisions that begin with `initialize`.
pub(crate) const REVISIONS: [&str; 3] = [NEWEST, "2025-06-18", "2025-03-26"];

/// How to call a server. Its manifest contains this. Inside an `Object`, an array cannot
/// take the place of the fields of `Older` either.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "lowercase", deny_unknown_fields)]
pub enum Link {
    /// Revision 2026-07-28. A call is one request.
    Current,
    /// An older revision. Each call agrees on it again.
    Older {
        /// Whether the server lets the client end a session.
        end_session: bool,
    },
}

/// Why the handshake failed. The call has not left.
pub(crate) struct Failure {
    /// Name of the request and local assessment.
    pub reason: String,
    /// JSON-RPC message, if present.
    pub message: Option<String>,
}

impl Failure {
    fn new(request: &Request<'_>, reason: &str, message: Option<String>) -> Self {
        Self {
            reason: format!("{}: {reason}", request.name),
            message,
        }
    }
}

/// What the server has fixed so far in one conversation.
#[derive(Default)]
pub(crate) struct Session {
    id: Option<String>,
    revision: Option<&'static str>,
    pongs: Cell<u32>,
}

impl Session {
    /// Agree on a revision. Nothing may run a tool before this succeeds.
    pub fn open(
        &mut self,
        http: &impl Http,
        at: &Endpoint,
        left: &mut u64,
    ) -> Result<&'static str, Failure> {
        let message = json!({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {
            "protocolVersion": NEWEST, "capabilities": {}, "clientInfo": client()
        }});
        let request = Request::post(at, "initialize", message.to_string().into());
        let fail = |reason: &str| Failure::new(&request, reason, None);
        let mut reply = send(http, &request, left, 200..=200)?;
        self.id = match reply.session_id.take() {
            Some(id) if id.is_empty() => None,
            Some(id) if id.len() > 4096 || !id.bytes().all(|b| b.is_ascii_graphic()) => {
                return Err(fail("the server sent an invalid session ID"));
            }
            id => id,
        };
        let result = reply
            .response(0, left, &mut |id| self.pong(http, at, id))
            .map_err(|e| fail(&e.to_string()))?
            .map_err(|fault| {
                let reason = format!("JSON-RPC error {}", fault.code);
                Failure::new(&request, &reason, Some(fault.message))
            })?;
        let agreed = result.get("protocolVersion").and_then(Value::as_str);
        let revision = REVISIONS
            .into_iter()
            .find(|&r| agreed == Some(r))
            .ok_or_else(|| fail("the server didn't offer a supported version of MCP"))?;
        self.revision = Some(revision);
        let tools = result.pointer("/capabilities/tools");
        if !tools.is_some_and(Value::is_object) {
            return Err(fail("the server doesn't offer tools"));
        }
        let message = r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#;
        let mut request = Request::post(at, "notifications/initialized", message.into());
        request.headers.extend(self.headers());
        send(http, &request, left, 200..=299)?;
        Ok(revision)
    }

    /// Every request after `initialize` needs these.
    pub fn headers(&self) -> impl Iterator<Item = (&'static str, String)> {
        let revision = self.revision.map(|r| ("mcp-protocol-version", r.into()));
        let id = self.id.clone().map(|id| ("mcp-session-id", id));
        revision.into_iter().chain(id)
    }

    /// Whether a 404 means that the session is gone.
    pub fn has_id(&self) -> bool {
        self.id.is_some()
    }

    /// Answer a `ping`. The server may wait for the answer, but its outcome doesn't matter.
    pub fn pong(&self, http: &impl Http, at: &Endpoint, id: &Value) {
        // One per second at the longest timeout. 1 MiB of pings would cause 20,000 requests.
        if self.pongs.replace(self.pongs.get() + 1) >= 300 {
            return;
        }
        let message = json!({"jsonrpc": "2.0", "id": id, "result": {}});
        let mut request = Request::post(at, "ping", message.to_string().into());
        request.headers.extend(self.headers());
        let _ = http.send(&request);
    }

    /// Ask the server to end the session. Return whether it agrees.
    pub fn end(&self, http: &impl Http, at: &Endpoint) -> bool {
        if self.id.is_none() {
            return false;
        }
        let agent = ("user-agent", AGENT.into());
        let request = Request {
            at,
            name: "DELETE",
            headers: self.headers().chain([agent]).collect(),
            body: None,
        };
        http.send(&request)
            .is_ok_and(|reply| (200..=299).contains(&reply.status))
    }
}

/// Send one request of the handshake. Any status outside `accepted` ends it.
fn send<H: Http>(
    http: &H,
    request: &Request<'_>,
    left: &mut u64,
    accepted: RangeInclusive<u16>,
) -> Result<Reply<H::Body>, Failure> {
    let reply = http.send(request).map_err(|e| match e {
        Broken::NotSent(e) | Broken::Unknown(e) => Failure::new(request, &e, None),
    })?;
    if accepted.contains(&reply.status) {
        return Ok(reply);
    }
    let reason = describe(reply.status);
    let response = reply.response(0, left, &mut |_| ());
    let message = response.ok().and_then(Result::err).map(|f| f.message);
    Err(Failure::new(request, &reason, message))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Broken, Content, Found, Http, MAX_BYTES, Reply, Report, Request, call, discover};
    use serde_json::{Map, Value, json};
    use std::{
        cell::RefCell,
        io::{self, Cursor, Read},
        rc::Rc,
    };

    const JSON: &str = "application/json";
    const SSE: &str = "text/event-stream";

    type Seen = Rc<RefCell<Vec<(&'static str, Value)>>>;

    /// Returns single bytes, except of a large body. The server waits at `gate` for the
    /// answer to its `ping`.
    struct Body {
        data: Cursor<Vec<u8>>,
        gate: Option<u64>,
        broken: Option<io::ErrorKind>,
        seen: Seen,
    }
    impl Read for Body {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if self.gate == Some(self.data.position()) {
                assert_eq!(self.seen.borrow().last().unwrap().0, "ping");
            }
            let large = self.data.get_ref().len() > 65536;
            let n = if large { buf.len() } else { buf.len().min(1) };
            match (self.data.read(&mut buf[..n])?, self.broken) {
                (0, Some(kind)) => Err(io::Error::new(kind, "stopped")),
                (n, _) => Ok(n),
            }
        }
    }

    type Answer = Result<(u16, &'static str, Vec<u8>), Broken>;

    /// An older server that works. `on` and `fail` replace its next answer to one request.
    struct Server {
        revision: &'static str,
        session: Option<String>,
        answers: RefCell<Vec<(&'static str, Answer)>>,
        broken: Option<io::ErrorKind>,
        seen: Seen,
    }

    impl Server {
        fn new(revision: &'static str, session: Option<&str>) -> Self {
            Self {
                revision,
                session: session.map(Into::into),
                answers: RefCell::default(),
                broken: None,
                seen: Seen::default(),
            }
        }
        fn on(
            self,
            name: &'static str,
            status: u16,
            kind: &'static str,
            body: impl Into<Vec<u8>>,
        ) -> Self {
            let answer = Ok((status, kind, body.into()));
            self.answers.borrow_mut().push((name, answer));
            self
        }
        fn fail(self, name: &'static str, broken: Broken) -> Self {
            self.answers.borrow_mut().push((name, Err(broken)));
            self
        }
        fn discover(&self) -> Result<Found, String> {
            discover(self, &"https://example.org".parse().unwrap())
        }
        fn call(&self, end_session: bool) -> Report {
            let arguments = Map::from_iter([("q".into(), json!("fish"))]);
            let at = "https://example.org".parse().unwrap();
            let link = Link::Older { end_session };
            call(self, &at, link, "lookup", &arguments)
        }
        /// The requests since the last time, in order.
        fn names(&self) -> Vec<&'static str> {
            let seen = self.seen.borrow_mut().split_off(0);
            seen.into_iter().map(|(name, _)| name).collect()
        }
    }

    impl Http for Server {
        type Body = Body;
        fn send(&self, req: &Request<'_>) -> Result<Reply<Body>, Broken> {
            let all = |key: &str| {
                let found = req.headers.iter().filter(|(k, _)| *k == key);
                found.map(|(_, v)| v.as_str()).collect::<Vec<_>>()
            };
            let version = all("mcp-protocol-version");
            let name = match req.name {
                "tools/list" if version == ["2026-07-28"] => "probe",
                name => name,
            };
            if name != "probe" {
                let first = name == "initialize";
                let id = self.session.as_deref().filter(|s| !first && !s.is_empty());
                assert_eq!(all("mcp-session-id"), Vec::from_iter(id));
                // Nobody has agreed on a revision before `notifications/initialized`.
                let seen = self.seen.borrow();
                let ready = seen
                    .iter()
                    .rposition(|(n, _)| *n == "notifications/initialized");
                let early = seen.iter().rposition(|(n, _)| *n == "initialize") >= ready
                    && name != "notifications/initialized";
                let agreed = (!first && !early).then_some(self.revision);
                assert_eq!(version, Vec::from_iter(agreed));
                assert!(all("mcp-method").is_empty() && all("mcp-name").is_empty());
            }
            let length = req.body.as_ref().map(|b| b.len().to_string());
            assert_eq!(all("content-length"), Vec::from_iter(length.as_deref()));
            let message: Value = req
                .body
                .as_ref()
                .map_or(Value::Null, |b| serde_json::from_slice(b).unwrap());
            let result = |value: Value| {
                let id = &message["id"];
                json!({"jsonrpc":"2.0","id":id,"result":value}).to_string()
            };
            let mut answers = self.answers.borrow_mut();
            let scripted = answers.iter().position(|(n, _)| *n == name);
            let answer = match (scripted, name) {
                (Some(i), _) => answers.remove(i).1,
                (_, "probe") => Ok((400, "", refusal("Bad Request: Server not initialized"))),
                (_, "initialize") => {
                    let value =
                        json!({"protocolVersion":self.revision,"capabilities":{"tools":{}}});
                    let event = format!("event: message\ndata: {}\n\n", result(value));
                    Ok((200, SSE, event.into()))
                }
                (_, "tools/list") => {
                    let value = json!({"tools":[{"name":"lookup"}]});
                    Ok((200, JSON, result(value).into()))
                }
                (_, "tools/call") => {
                    let value = json!({"content":[{"type":"text","text":"found"}]});
                    Ok((200, JSON, result(value).into()))
                }
                (_, "DELETE") => Ok((200, "", vec![])),
                _ => Ok((202, "", vec![])),
            };
            self.seen.borrow_mut().push((name, message));
            let (status, content_type, body) = answer?;
            let first = body.windows(2).position(|w| w == b"\n\n");
            let first = first.filter(|&n| body[..n].ends_with(br#""method":"ping"}"#));
            Ok(Reply {
                status,
                location: None,
                content_type: content_type.into(),
                session_id: self.session.clone().filter(|_| name == "initialize"),
                body: Body {
                    data: Cursor::new(body),
                    gate: first.map(|n| n as u64 + 2),
                    broken: self.broken,
                    seen: self.seen.clone(),
                },
            })
        }
    }

    fn refusal(message: &str) -> Vec<u8> {
        json!({"jsonrpc":"2.0","error":{"code":-32000,"message":message},"id":null})
            .to_string()
            .into()
    }

    fn found() -> Report {
        Report::Done {
            is_error: false,
            content: vec![Content::Text("found".into())],
            structured: None,
        }
    }

    // The answers of public servers on 2026-12-30, shortened.
    #[test]
    fn recorded_servers_work_in_add_and_in_a_call() {
        let versions = refusal(
            "Bad Request: Unsupported protocol version: 2026-07-28 (supported versions: 2025-11-25, 2025-06-18, 2025-03-26)",
        );
        let session = refusal("Bad Request: Mcp-Session-Id header is required");
        let method = refusal("Method not allowed");
        let list = br#"{"jsonrpc":"2.0","id":1,"result":{"tools":[{"name":"stale"}]}}"#.to_vec();
        for (server, probe, revision, id, ready, delete, end_session) in [
            (
                "grep-app",
                (400, "", &versions),
                "2025-06-18",
                None,
                "",
                None,
                false,
            ),
            (
                "astro-docs",
                (400, "text/plain", &versions),
                "2025-06-18",
                None,
                "",
                None,
                false,
            ),
            (
                "gitmcp",
                (400, "text/plain", &session),
                "2025-03-26",
                Some("9f"),
                "",
                Some((405, "text/plain", method.clone())),
                false,
            ),
            (
                "exa",
                (400, JSON, &versions),
                "2025-11-25",
                Some("9f"),
                "",
                Some((405, JSON, method.clone())),
                false,
            ),
            (
                "aws-knowledge",
                (200, JSON, &list),
                "2025-03-26",
                Some("9f"),
                "",
                Some((200, "", vec![])),
                true,
            ),
            (
                "google-dev",
                (200, JSON, &list),
                "2025-11-25",
                None,
                "",
                None,
                false,
            ),
            // These two also support the current revision. Only their handshake is recorded.
            (
                "huggingface",
                (400, JSON, &versions),
                "2025-06-18",
                Some("9f"),
                "null",
                Some((200, JSON, br#"{"deleted":true}"#.to_vec())),
                true,
            ),
            (
                "ms-learn",
                (400, JSON, &versions),
                "2025-06-18",
                Some("9f"),
                "",
                Some((405, "", vec![])),
                false,
            ),
        ] {
            let mut mock = Server::new(revision, id)
                .on("probe", probe.0, probe.1, probe.2.clone())
                .on("notifications/initialized", 202, "", ready);
            let mut names = vec![
                "probe",
                "initialize",
                "notifications/initialized",
                "tools/list",
            ];
            if let Some((status, kind, body)) = delete {
                mock = mock.on("DELETE", status, kind, body);
                names.push("DELETE");
            }
            let got = mock.discover().unwrap();
            assert_eq!(got.revision, revision, "{server}");
            assert_eq!(got.link, Link::Older { end_session }, "{server}");
            assert_eq!(got.tools.len(), 1, "{server}");
            assert_eq!(got.tools[0].name, "lookup", "{server}");
            assert_eq!(mock.names(), names, "{server}");

            assert_eq!(mock.call(end_session), found(), "{server}");
            let mut names = vec!["initialize", "notifications/initialized", "tools/call"];
            names.extend(end_session.then_some("DELETE"));
            assert_eq!(mock.names(), names, "{server}");
        }
    }

    #[test]
    fn only_a_usable_first_answer_can_start_the_handshake() {
        let list = |id: u32, rest: &str| {
            format!(r#"{{"jsonrpc":"2.0","id":{id},"result":{{"tools":[]{rest}}}}}"#)
        };
        let tools = |names: Vec<String>| {
            let tools: Vec<_> = names.iter().map(|name| json!({"name":name})).collect();
            json!({"jsonrpc":"2.0","id":1,"result":{"tools":tools}}).to_string()
        };
        for body in [
            "{".into(),
            String::new(),
            list(1, r#","resultType":"later""#),
            list(1, r#","nextCursor":2"#),
            list(1, r#","nextCursor":null"#),
            tools(vec!["a".into(), "a".into()]),
            tools((0..501).map(|n| n.to_string()).collect()),
            r#"{"jsonrpc":"2.0","id":1,"result":{}}"#.into(),
        ] {
            let server = Server::new("2025-06-18", None).on("probe", 200, JSON, body.clone());
            let found = server.discover();
            let start = &body[..body.len().min(90)];
            assert!(found.is_err(), "{start} {found:?}");
            assert_eq!(server.names(), ["probe"], "{start}");
        }
        let complete = list(1, r#","resultType":"complete","nextCursor":"2""#);
        for (status, body) in [
            (200, list(2, "").into()),
            (200, "{".into()),
            (400, vec![]),
            (400, refusal("cursor expired")),
            (422, vec![]),
        ] {
            let server = Server::new("2025-06-18", None)
                .on("probe", 200, JSON, complete.clone())
                .on("probe", status, JSON, body);
            assert!(server.discover().is_err());
            assert_eq!(server.names(), ["probe", "probe"]);
        }
    }

    #[test]
    fn an_array_is_not_an_error_object() {
        let error = |id: u32| {
            let data = r#"{"supported":["2025-06-18"]}"#;
            format!(r#"{{"jsonrpc":"2.0","id":{id},"error":[-32022,"details",{data}]}}"#)
        };
        let server = Server::new("2025-06-18", None).on("probe", 200, JSON, error(1));
        assert!(
            server
                .discover()
                .unwrap_err()
                .contains("invalid JSON-RPC error")
        );
        assert_eq!(server.names(), ["probe"]);
        let server = Server::new("2025-06-18", None).on("initialize", 200, JSON, error(0));
        let reason = "initialize: invalid JSON-RPC error";
        assert_eq!(server.call(true), not_sent(reason, None));
        // A tool in the list, a result, and the content of a result.
        for (name, body) in [
            (
                "tools/list",
                r#"{"jsonrpc":"2.0","id":1,"result":{"tools":[["lookup",{}]]}}"#,
            ),
            (
                "tools/list",
                r#"{"jsonrpc":"2.0","id":1,"result":[[{"name":"lookup"}]]}"#,
            ),
            (
                "tools/call",
                r#"{"jsonrpc":"2.0","id":1,"result":[false,[]]}"#,
            ),
            (
                "tools/call",
                r#"{"jsonrpc":"2.0","id":1,"result":{"content":[["text","found"]]}}"#,
            ),
        ] {
            let server = Server::new("2025-06-18", None).on(name, 200, JSON, body);
            if name == "tools/list" {
                assert!(server.discover().is_err(), "{body}");
            } else {
                let report = server.call(true);
                assert!(
                    matches!(report, Report::Unknown { .. }),
                    "{body} {report:?}"
                );
            }
        }
    }

    #[test]
    fn every_answer_counts_toward_the_budget_of_add() {
        let list = r#"{"jsonrpc":"2.0","id":1,"result":{"tools":[]}}"#;
        let error = r#"{"jsonrpc":"2.0","id":1,"error":{"code":-32000,"message":"no"}}"#;
        for (status, first) in [
            (200, list),
            (400, error),
            (400, "{"),
            (422, "{"),
            (400, "[]"),
        ] {
            // Two answers of 2.5 MiB exceed the 4 MiB for all of them.
            let large = |body: &str| format!("{body}{}", " ".repeat(5 << 19));
            let server = Server::new("2025-06-18", None)
                .on("probe", status, JSON, large(first))
                .on("tools/list", 200, JSON, large(list));
            let found = server.discover();
            assert!(
                found.as_ref().is_err_and(|e| e.contains("byte limit")),
                "{status} {first} {found:?}"
            );
        }
    }

    #[test]
    fn only_the_call_carries_arguments() {
        let server = Server::new("2025-06-18", Some("s-1"));
        server.discover().unwrap();
        assert_eq!(server.call(true), found());
        let version = env!("CARGO_PKG_VERSION");
        let initialize = json!({"jsonrpc":"2.0","id":0,"method":"initialize","params":{
            "protocolVersion":"2025-11-25","capabilities":{},
            "clientInfo":{"name":"sakana-mcp","version":version}}});
        let ready = json!({"jsonrpc":"2.0","method":"notifications/initialized"});
        assert_eq!(
            server.seen.borrow()[1..],
            [
                ("initialize", initialize.clone()),
                ("notifications/initialized", ready.clone()),
                (
                    "tools/list",
                    json!({"jsonrpc":"2.0","id":1,"method":"tools/list","params":{}})
                ),
                ("DELETE", Value::Null),
                ("initialize", initialize),
                ("notifications/initialized", ready),
                (
                    "tools/call",
                    json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{
                        "name":"lookup","arguments":{"q":"fish"}}})
                ),
                ("DELETE", Value::Null),
            ]
        );
    }

    #[test]
    fn the_server_chooses_among_three_revisions() {
        for revision in ["2025-11-25", "2025-06-18", "2025-03-26"] {
            let server = Server::new(revision, None);
            assert_eq!(server.discover().unwrap().revision, revision);
            assert_eq!(server.call(false), found());
        }
        let tools = json!({"tools":{}});
        let version = "initialize: the server didn't offer a supported version of MCP";
        let missing = "initialize: the server doesn't offer tools";
        for (result, reason) in [
            (
                json!({"protocolVersion":"2026-07-28","capabilities":tools}),
                version,
            ),
            (
                json!({"protocolVersion":"2024-11-05","capabilities":tools}),
                version,
            ),
            (
                json!({"protocolVersion":"2025-06-18 ","capabilities":tools}),
                version,
            ),
            (
                json!({"protocolVersion":["2025-06-18"],"capabilities":tools}),
                version,
            ),
            (json!({"content":[],"tools":[{"name":"lookup"}]}), version),
            (json!({"protocolVersion":"2025-06-18"}), missing),
            (
                json!({"protocolVersion":"2025-06-18","capabilities":{}}),
                missing,
            ),
            (
                json!({"protocolVersion":"2025-06-18","capabilities":{"tools":null}}),
                missing,
            ),
        ] {
            // The answer to the first list would do, but nobody agreed on its revision.
            let list = r#"{"jsonrpc":"2.0","id":1,"result":{"tools":[{"name":"lookup"}]}}"#;
            let body = json!({"jsonrpc":"2.0","id":0,"result":result}).to_string();
            let server = Server::new("2025-06-18", None)
                .on("probe", 200, JSON, list)
                .on("initialize", 200, JSON, body.clone())
                .on("initialize", 200, JSON, body);
            assert_eq!(
                server.discover().unwrap_err(),
                format!("The handshake for older versions of MCP failed. {reason}.")
            );
            assert_eq!(server.names(), ["probe", "initialize"]);
            assert_eq!(server.call(true), not_sent(reason, None));
            assert_eq!(server.names(), ["initialize"]);
        }
    }

    fn not_sent(reason: &str, message: Option<&str>) -> Report {
        Report::NotSent {
            reason: reason.into(),
            message: message.map(Into::into),
        }
    }

    #[test]
    fn a_session_ends_even_if_the_handshake_fails() {
        for (name, body) in [
            ("initialize", r#"{"jsonrpc":"2.0","id":0,"result":{}}"#),
            ("notifications/initialized", ""),
        ] {
            let status = if name == "initialize" { 200 } else { 500 };
            let server = Server::new("2025-06-18", Some("s-1"))
                .on(name, status, JSON, body)
                .on(name, status, JSON, body);
            assert!(server.discover().is_err());
            assert_eq!(server.names().last(), Some(&"DELETE"));
            assert!(matches!(server.call(true), Report::NotSent { .. }));
            let names = server.names();
            assert_eq!(names.last(), Some(&"DELETE"));
            assert!(!names.contains(&"tools/call"));
        }
    }

    #[test]
    fn session_ids_are_visible_ascii_of_limited_length() {
        let longest = "x".repeat(4096);
        for (id, used) in [("", false), ("!~", true), (longest.as_str(), true)] {
            let server = Server::new("2025-06-18", Some(id));
            let link = server.discover().unwrap().link;
            assert_eq!(link, Link::Older { end_session: used });
            assert_eq!(server.names().last() == Some(&"DELETE"), used);
            assert_eq!(server.call(true), found());
            assert_eq!(server.names().last() == Some(&"DELETE"), used);
        }
        let long = "x".repeat(4097);
        for id in [
            " ",
            "a b",
            "a\tb",
            "a\r\nx: y",
            "\u{7f}",
            "\u{e9}",
            "\u{fffd}",
            &long,
        ] {
            let server = Server::new("2025-06-18", Some(id));
            let reason = "initialize: the server sent an invalid session ID";
            assert!(
                server
                    .discover()
                    .unwrap_err()
                    .ends_with(&format!("{reason}."))
            );
            assert_eq!(server.names(), ["probe", "initialize"]);
            assert_eq!(server.call(true), not_sent(reason, None));
            assert_eq!(server.names(), ["initialize"]);
        }
    }

    #[test]
    fn a_failed_handshake_never_sends_the_call() {
        let fault = r#"{"jsonrpc":"2.0","id":0,"error":{"code":-32602,"message":"details"}}"#;
        let login = "HTTP 401, this tool requires login, which this version doesn't support";
        for (name, status, kind, body, reason, message) in [
            (
                "initialize",
                200,
                JSON,
                fault,
                "JSON-RPC error -32602",
                Some("details"),
            ),
            ("initialize", 200, JSON, "{", "invalid JSON response", None),
            (
                "initialize",
                200,
                JSON,
                "[]",
                "no matching JSON-RPC response",
                None,
            ),
            (
                "initialize",
                200,
                SSE,
                ": hi\n\n",
                "no matching JSON-RPC response",
                None,
            ),
            ("initialize", 202, "", "", "HTTP 202", None),
            (
                "initialize",
                307,
                "",
                "",
                "HTTP 307 redirect was not followed",
                None,
            ),
            ("initialize", 400, JSON, fault, "HTTP 400", Some("details")),
            ("initialize", 401, "", "", login, None),
            ("initialize", 408, "", "", "HTTP 408", None),
            ("initialize", 500, JSON, fault, "HTTP 500", Some("details")),
            (
                "notifications/initialized",
                302,
                "",
                "",
                "HTTP 302 redirect was not followed",
                None,
            ),
            (
                "notifications/initialized",
                400,
                "",
                fault,
                "HTTP 400",
                Some("details"),
            ),
            (
                "notifications/initialized",
                503,
                "",
                "<p>",
                "HTTP 503",
                None,
            ),
        ] {
            let server = Server::new("2025-06-18", None).on(name, status, kind, body);
            let reason = format!("{name}: {reason}");
            assert_eq!(server.call(true), not_sent(&reason, message));
            assert_eq!(server.names().last(), Some(&name));
        }
        for name in ["initialize", "notifications/initialized"] {
            for broken in [
                Broken::NotSent("no route".into()),
                Broken::Unknown("no route".into()),
            ] {
                let server = Server::new("2025-06-18", None).fail(name, broken);
                let reason = format!("{name}: no route");
                assert_eq!(server.call(true), not_sent(&reason, None));
                assert_eq!(server.names().last(), Some(&name));
            }
        }
        for status in [200, 202, 204, 299] {
            let name = "notifications/initialized";
            let server = Server::new("2025-06-18", None).on(name, status, JSON, "{");
            assert_eq!(server.call(true), found());
        }
    }

    #[test]
    fn a_large_request_stops_before_the_handshake() {
        let server = Server::new("2025-06-18", None);
        let at = "https://example.org".parse().unwrap();
        let link = Link::Older { end_session: true };
        let mut arguments = Map::new();
        arguments.insert("q".into(), json!("x".repeat(MAX_BYTES)));
        assert_eq!(
            call(&server, &at, link, "lookup", &arguments),
            not_sent("request exceeds 1 MiB", None)
        );
        assert!(server.names().is_empty());
    }

    #[test]
    fn the_transport_decides_whether_the_call_left() {
        // The handshake can use up the whole deadline.
        let late = Broken::NotSent("timed out after 2 s".into());
        let server = Server::new("2025-06-18", Some("s-1")).fail("tools/call", late);
        assert_eq!(server.call(false), not_sent("timed out after 2 s", None));
        let lost = Broken::Unknown("connection lost".into());
        let server = Server::new("2025-06-18", Some("s-1")).fail("tools/call", lost);
        assert_eq!(
            server.call(false),
            Report::Unknown {
                reason: "connection lost".into(),
                message: None
            }
        );
        assert_eq!(
            server.names(),
            ["initialize", "notifications/initialized", "tools/call"]
        );
        // Only the reason of an expired deadline stands alone.
        for (kind, reason) in [
            (io::ErrorKind::TimedOut, "stopped"),
            (io::ErrorKind::Other, "HTTP 200, stopped"),
        ] {
            let mut server = Server::new("2025-06-18", None).on("tools/call", 200, JSON, "{");
            server.broken = Some(kind);
            assert_eq!(
                server.call(true),
                Report::Unknown {
                    reason: reason.into(),
                    message: None
                }
            );
        }
    }

    #[test]
    fn a_lost_session_is_a_refusal_without_a_second_try() {
        let body =
            r#"{"jsonrpc":"2.0","error":{"code":-32001,"message":"Session not found"},"id":null}"#;
        for (session, reason) in [
            (Some("s-1"), "HTTP 404, the server ended the session"),
            (None, "HTTP 404, not found. Check the MCP server address"),
        ] {
            let server = Server::new("2025-06-18", session).on("tools/call", 404, JSON, body);
            assert_eq!(
                server.call(false),
                Report::Refused {
                    reason: reason.into(),
                    message: Some("Session not found".into())
                }
            );
            assert_eq!(
                server.names(),
                ["initialize", "notifications/initialized", "tools/call"]
            );
        }
    }

    #[test]
    fn only_a_confirmed_delete_sets_end_session() {
        for status in [200, 202, 204, 302, 400, 404, 405, 500] {
            let server = Server::new("2025-11-25", Some("s-1")).on("DELETE", status, "", "{");
            let link = server.discover().unwrap().link;
            let end_session = status < 300;
            assert_eq!(link, Link::Older { end_session }, "{status}");
        }
        for broken in [
            Broken::NotSent("late".into()),
            Broken::Unknown("late".into()),
        ] {
            let server = Server::new("2025-11-25", Some("s-1")).fail("DELETE", broken);
            let link = server.discover().unwrap().link;
            assert_eq!(link, Link::Older { end_session: false });
        }
    }

    #[test]
    fn delete_never_changes_the_report() {
        let failed = r#"{"jsonrpc":"2.0","id":1,"error":{"code":-32603,"message":"details"}}"#;
        let unknown = Report::Unknown {
            reason: "the server returned JSON-RPC error -32603".into(),
            message: Some("details".into()),
        };
        for status in [200, 202, 302, 401, 404, 405, 500] {
            let server = Server::new("2025-11-25", Some("s-1"))
                .on("DELETE", status, JSON, failed)
                .on("DELETE", status, JSON, failed);
            assert_eq!(server.call(true), found());
            let server = server.on("tools/call", 200, JSON, failed);
            assert_eq!(server.call(true), unknown);
            assert_eq!(server.names().last(), Some(&"DELETE"));
        }
        let lost = Broken::Unknown("connection lost".into());
        let server = Server::new("2025-11-25", Some("s-1")).fail("DELETE", lost);
        assert_eq!(server.call(true), found());
    }

    #[test]
    fn an_older_result_has_no_result_type() {
        for (value, valid) in [
            (json!({"content":[]}), true),
            (json!({"content":[],"resultType":"later"}), true),
            (json!({"resultType":"input_required"}), false),
        ] {
            let body = json!({"jsonrpc":"2.0","id":1,"result":value}).to_string();
            let server = Server::new("2025-11-25", None).on("tools/call", 200, JSON, body);
            let report = server.call(false);
            assert_eq!(matches!(report, Report::Done { .. }), valid, "{report:?}");
            assert_eq!(matches!(report, Report::Unknown { .. }), !valid);
        }
    }

    #[test]
    fn a_ping_gets_its_answer_before_the_response() {
        let response =
            r#"{"jsonrpc":"2.0","id":1,"result":{"content":[{"type":"text","text":"found"}]}}"#;
        for id in [
            json!("p-1"),
            json!(""),
            json!(0),
            json!(1),
            json!(-7),
            json!(u64::MAX),
        ] {
            let ping = format!(r#"{{"jsonrpc":"2.0","id":{id},"method":"ping"}}"#);
            for (kind, body) in [
                (SSE, format!("data: {ping}\n\ndata: {response}\n\n")),
                (SSE, format!("data: [{ping},{response}]\n\n")),
                (JSON, format!("[{ping},{response}]")),
            ] {
                let server =
                    Server::new("2025-03-26", Some("s-1")).on("tools/call", 200, kind, body);
                assert_eq!(server.call(true), found());
                let seen = server.seen.borrow();
                let answer = json!({"jsonrpc":"2.0","id":id,"result":{}});
                assert_eq!(seen[2].0, "tools/call");
                assert_eq!(seen[3..], [("ping", answer), ("DELETE", Value::Null)]);
            }
        }
    }

    #[test]
    fn a_ping_during_the_handshake_or_the_list_gets_an_answer() {
        let ping = r#"data: {"jsonrpc":"2.0","id":"p-1","method":"ping"}"#;
        let hello = r#"{"jsonrpc":"2.0","id":0,"result":{"protocolVersion":"2025-06-18","capabilities":{"tools":{}}}}"#;
        let list = r#"{"jsonrpc":"2.0","id":1,"result":{"tools":[]}}"#;
        let server = Server::new("2025-06-18", Some("s-1"))
            .on(
                "initialize",
                200,
                SSE,
                format!("{ping}\n\ndata: {hello}\n\n"),
            )
            .on(
                "tools/list",
                200,
                SSE,
                format!("{ping}\n\ndata: {list}\n\n"),
            );
        assert!(server.discover().unwrap().tools.is_empty());
        assert_eq!(
            server.names(),
            [
                "probe",
                "initialize",
                "ping",
                "notifications/initialized",
                "tools/list",
                "ping",
                "DELETE"
            ]
        );
    }

    #[test]
    fn nothing_but_a_ping_request_gets_an_answer() {
        let response =
            r#"{"jsonrpc":"2.0","id":1,"result":{"content":[{"type":"text","text":"found"}]}}"#;
        let mut body = String::from("event: ping\ndata: ping\n\n");
        for message in [
            r#"{"id":7,"method":"ping"}"#,
            r#"{"jsonrpc":"1.0","id":7,"method":"ping"}"#,
            r#"{"jsonrpc":"2.0","method":"ping"}"#,
            r#"{"jsonrpc":"2.0","id":null,"method":"ping"}"#,
            r#"{"jsonrpc":"2.0","id":1.5,"method":"ping"}"#,
            r#"{"jsonrpc":"2.0","id":{"a":1},"method":"ping"}"#,
            r#"{"jsonrpc":"2.0","id":7,"method":"Ping"}"#,
            r#"{"jsonrpc":"2.0","id":7,"method":"sampling/createMessage","params":{}}"#,
            r#"{"jsonrpc":"2.0","id":7,"method":"elicitation/create","params":{}}"#,
            r#"{"jsonrpc":"2.0","id":7,"method":"roots/list"}"#,
            response,
            r#"{"jsonrpc":"2.0","id":7,"method":"ping"}"#,
        ] {
            body += &format!("data: {message}\n\n");
        }
        let server = Server::new("2025-06-18", None).on("tools/call", 200, SSE, body);
        assert_eq!(server.call(true), found());
        assert_eq!(
            server.names(),
            ["initialize", "notifications/initialized", "tools/call"]
        );
    }

    #[test]
    fn a_flood_of_pings_gets_300_answers() {
        let ping = "data: {\"jsonrpc\":\"2.0\",\"id\":7,\"method\":\"ping\"}\n\n".repeat(1000);
        let result =
            r#"{"jsonrpc":"2.0","id":1,"result":{"content":[{"type":"text","text":"found"}]}}"#;
        let body = format!("{ping}data: {result}\n\n");
        let server = Server::new("2025-06-18", None).on("tools/call", 200, SSE, body);
        assert_eq!(server.call(true), found());
        let names = server.names();
        assert_eq!(names.iter().filter(|n| **n == "ping").count(), 300);
    }

    #[test]
    fn a_failed_answer_to_a_ping_changes_nothing() {
        let body = "data: {\"jsonrpc\":\"2.0\",\"id\":7,\"method\":\"ping\"}\n\ndata: {\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{\"content\":[{\"type\":\"text\",\"text\":\"found\"}]}}\n\n";
        for status in [200, 302, 400, 404, 500] {
            let server = Server::new("2025-06-18", None)
                .on("tools/call", 200, SSE, body)
                .on("ping", status, JSON, "{");
            assert_eq!(server.call(true), found());
        }
        let server = Server::new("2025-06-18", None)
            .on("tools/call", 200, SSE, body)
            .fail("ping", Broken::Unknown("connection lost".into()));
        assert_eq!(server.call(true), found());
    }

    #[test]
    fn a_stream_cut_at_any_byte_is_never_a_result() {
        let hello = "event: message\nid: 1\ndata: {\"jsonrpc\":\"2.0\",\"id\":0,\"result\":{\"protocolVersion\":\"2025-06-18\",\"capabilities\":{\"tools\":{}}}}\n\n";
        let result = "id: 1\ndata: \n\ndata: {\"jsonrpc\":\"2.0\",\"id\":\"\u{9b5a}\",\"method\":\"ping\"}\n\nevent: message\ndata: [{\"jsonrpc\":\"2.0\",\ndata: \"id\":1,\"result\":{\"content\":[{\"type\":\"text\",\"text\":\"\u{9b5a}\"}]}}]\n\n";
        for broken in [None, Some(io::ErrorKind::Other)] {
            for n in 0..=hello.len() {
                let body = &hello.as_bytes()[..n];
                let mut server = Server::new("2025-06-18", None).on("initialize", 200, SSE, body);
                server.broken = broken;
                let report = server.call(true);
                let left = server.names().contains(&"tools/call");
                assert_eq!(left, n == hello.len());
                assert_eq!(matches!(report, Report::NotSent { .. }), !left);
            }
            for n in 0..=result.len() {
                let body = &result.as_bytes()[..n];
                let mut server = Server::new("2025-06-18", None).on("tools/call", 200, SSE, body);
                server.broken = broken;
                let report = server.call(true);
                let done = matches!(report, Report::Done { .. });
                assert_eq!(done, n == result.len());
                assert_eq!(matches!(report, Report::Unknown { .. }), !done);
                let names = server.names();
                assert_eq!(names.iter().filter(|n| **n == "tools/call").count(), 1);
            }
        }
    }

    #[test]
    fn a_mebibyte_of_the_smallest_elements_is_no_response() {
        let list = |item: &str| {
            let items = vec![item; MAX_BYTES / (item.len() + 1) - 1];
            format!("[{}]", items.join(","))
        };
        let deep = format!("{}{}", "[".repeat(100), "]".repeat(100));
        let objects = format!("{}0{}", "{\"\":".repeat(100), "}".repeat(100));
        for (kind, body) in [
            (JSON, list("0")),
            (JSON, list("[]")),
            (JSON, list("{}")),
            (JSON, list(&deep)),
            (JSON, list(&objects)),
            (SSE, "\n".repeat(MAX_BYTES)),
            (SSE, "data\n\n".repeat(MAX_BYTES / 6)),
            (SSE, "data:0\n\n".repeat(MAX_BYTES / 8)),
        ] {
            assert!(body.len() > MAX_BYTES - 1000 && body.len() <= MAX_BYTES);
            let server = Server::new("2025-03-26", None).on("initialize", 200, kind, body.clone());
            let reason = "initialize: no matching JSON-RPC response";
            assert_eq!(server.call(true), not_sent(reason, None));
            let server = Server::new("2025-03-26", None).on("tools/call", 200, kind, body);
            assert_eq!(
                server.call(true),
                Report::Unknown {
                    reason: "HTTP 200, no matching JSON-RPC response".into(),
                    message: None
                }
            );
        }
    }

    #[test]
    fn one_byte_too_many_is_no_response() {
        let limit = "response exceeds the byte limit";
        for (name, id) in [("initialize", 0), ("tools/call", 1)] {
            let result =
                json!({"content":[],"capabilities":{"tools":{}},"protocolVersion":"2025-06-18"});
            let body = json!({"jsonrpc":"2.0","id":id,"result":result}).to_string();
            for (extra, fits) in [(0, true), (1, false)] {
                let body = format!("{body}{}", " ".repeat(MAX_BYTES - body.len() + extra));
                let server = Server::new("2025-06-18", None).on(name, 200, JSON, body);
                let report = server.call(true);
                match (fits, name) {
                    (true, _) => assert!(matches!(report, Report::Done { .. })),
                    (_, "initialize") => {
                        assert_eq!(report, not_sent(&format!("initialize: {limit}"), None));
                    }
                    _ => assert!(
                        matches!(report, Report::Unknown { reason, .. } if reason.ends_with(limit))
                    ),
                }
            }
        }
    }

    #[test]
    fn an_older_list_can_have_pages() {
        let page = |id: u32, name: &str, more: Value| {
            let mut result = json!({"tools":[{"name":name}]});
            if !more.is_null() {
                result["nextCursor"] = more;
            }
            json!({"jsonrpc":"2.0","id":id,"result":result}).to_string()
        };
        let server = Server::new("2025-06-18", Some("s-1"))
            .on("tools/list", 200, JSON, page(1, "a", json!("")))
            .on("tools/list", 200, JSON, page(2, "b", Value::Null));
        let names: Vec<_> = server
            .discover()
            .unwrap()
            .tools
            .into_iter()
            .map(|t| t.name)
            .collect();
        assert_eq!(names, ["a", "b"]);
        let second = server.seen.borrow()[4].1.clone();
        assert_eq!(
            second,
            json!({"jsonrpc":"2.0","id":2,"method":"tools/list","params":{"cursor":""}})
        );

        // A failed page ends the session, but not with a second handshake.
        for (status, body) in [
            (200, page(2, "a", Value::Null)),
            (400, String::from_utf8(refusal("cursor expired")).unwrap()),
            (400, String::new()),
        ] {
            let server = Server::new("2025-06-18", Some("s-1"))
                .on("tools/list", 200, JSON, page(1, "a", json!("")))
                .on("tools/list", status, JSON, body);
            assert!(server.discover().is_err());
            assert_eq!(
                server.names(),
                [
                    "probe",
                    "initialize",
                    "notifications/initialized",
                    "tools/list",
                    "tools/list",
                    "DELETE"
                ]
            );
        }
    }
}
