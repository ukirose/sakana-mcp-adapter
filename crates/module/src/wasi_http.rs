use crate::wasi::{
    clocks::monotonic_clock,
    http::{
        outgoing_handler,
        types::{
            ErrorCode, Fields, FutureIncomingResponse, IncomingBody, IncomingResponse, Method,
            OutgoingBody, OutgoingRequest, RequestOptions, Scheme,
        },
    },
    io::{
        poll::{Pollable, poll},
        streams::{InputStream, StreamError},
    },
};
use mcp::{Broken, Http, Reply, Request};
use std::io::{self, Read};

#[derive(Clone, Copy)]
pub(crate) struct Client {
    start: u64,
    end: u64,
    seconds: u16,
}

impl Client {
    pub fn new(seconds: u16) -> Self {
        let start = monotonic_clock::now();
        Self {
            start,
            end: start.saturating_add(u64::from(seconds) * 1_000_000_000),
            seconds,
        }
    }

    fn left(&self) -> Result<u64, String> {
        let left = self.end.saturating_sub(monotonic_clock::now());
        if left == 0 {
            Err(format!(
                "timed out after {} s. The user can change --timeout",
                self.seconds
            ))
        } else {
            Ok(left)
        }
    }
}

// The host prefixes each log entry with the server's module ID.
// Do not log URLs or payloads.
struct Transfer {
    clock: Client,
    name: &'static str,
    status: Option<u16>,
    bytes: usize,
}

impl Drop for Transfer {
    fn drop(&mut self) {
        let elapsed = monotonic_clock::now().saturating_sub(self.clock.start) / 1_000_000;
        let status = self.status.map_or_else(|| "none".into(), |n| n.to_string());
        crate::sakanacode::tool::host::log(
            "info",
            &format!(
                "{} status={status} bytes={} ms={elapsed}",
                self.name, self.bytes
            ),
        );
    }
}

// Rust drops fields in declaration order, so each WASI resource appears before its parent.
pub(crate) struct Body {
    ready: Pollable,
    stream: InputStream,
    _body: IncomingBody,
    _response: IncomingResponse,
    _headers_ready: Pollable,
    _future: FutureIncomingResponse,
    timer: Pollable,
    transfer: Transfer,
}

fn prepare(request: &Request<'_>) -> Result<OutgoingRequest, String> {
    let headers: Vec<_> = request
        .headers
        .iter()
        .map(|(k, v)| (k.to_string(), v.as_bytes().to_vec()))
        .collect();
    let fields = Fields::from_list(&headers).map_err(|_| "invalid request headers")?;
    let out = OutgoingRequest::new(fields);
    let scheme = if request.at.https() {
        Scheme::Https
    } else {
        Scheme::Http
    };
    let method = if request.body.is_some() {
        Method::Post
    } else {
        Method::Delete
    };
    out.set_method(&method)
        .map_err(|_| "cannot set the request method")?;
    out.set_scheme(Some(&scheme))
        .map_err(|_| "invalid scheme")?;
    out.set_authority(Some(request.at.authority()))
        .map_err(|_| "invalid host")?;
    out.set_path_with_query(Some(request.at.path()))
        .map_err(|_| "invalid path")?;

    let Some(message) = &request.body else {
        return Ok(out);
    };
    let body = out.body().map_err(|_| "cannot create request body")?;
    let stream = body.write().map_err(|_| "cannot open request stream")?;
    // Nothing reads the request body until `outgoing_handler::handle` runs.
    // A blocking write here could wait forever.
    let capacity = stream
        .check_write()
        .map_err(|_| "cannot check write capacity")?;
    if capacity < message.len() as u64 {
        return Err(format!(
            "the host can accept only {capacity} bytes of the request body at once"
        ));
    }
    stream.write(message).map_err(|_| "cannot write request")?;
    drop(stream);
    OutgoingBody::finish(body, None).map_err(|_| "cannot close request body")?;
    Ok(out)
}

fn transport_error(code: ErrorCode) -> Broken {
    use ErrorCode::*;
    match code {
        DnsTimeout
        | DnsError(_)
        | DestinationNotFound
        | DestinationUnavailable
        | DestinationIpProhibited
        | DestinationIpUnroutable
        | ConnectionRefused
        | ConnectionTimeout
        | ConnectionLimitReached
        | TlsCertificateError
        // Sakana Code reports TlsProtocolError only during the handshake.
        | TlsProtocolError => Broken::NotSent(format!("connection failed ({code:?})")),
        _ => Broken::Unknown(format!("HTTP request failed ({code:?})")),
    }
}

impl Http for Client {
    type Body = Body;
    fn send(&self, request: &Request<'_>) -> Result<Reply<Body>, Broken> {
        let mut transfer = Transfer {
            clock: *self,
            name: request.name,
            status: None,
            bytes: 0,
        };
        self.left().map_err(Broken::NotSent)?;
        let timer = monotonic_clock::subscribe_instant(self.end);
        let out = prepare(request).map_err(Broken::NotSent)?;
        let options = RequestOptions::new();
        let connect = self.left().map_err(Broken::NotSent)? / 2;
        options
            .set_connect_timeout(Some(connect))
            .map_err(|_| Broken::NotSent("cannot set the connection timeout".into()))?;
        let future = outgoing_handler::handle(out, Some(options)).map_err(transport_error)?;
        let headers_ready = future.subscribe();
        let response = loop {
            self.left().map_err(Broken::Unknown)?;
            if let Some(result) = future.get() {
                break result
                    .map_err(|_| Broken::Unknown("response unavailable".into()))?
                    .map_err(transport_error)?;
            }
            poll(&[&headers_ready, &timer]);
        };
        let status = response.status();
        transfer.status = Some(status);
        let headers = response.headers();
        let header = |name: &str| {
            let values = headers.get(name);
            values
                .first()
                .map(|v| String::from_utf8_lossy(v).into_owned())
        };
        let content_type = header("content-type").unwrap_or_default();
        let session_id = header("mcp-session-id");
        drop(headers);
        let body = response
            .consume()
            .map_err(|_| Broken::Unknown("missing response body".into()))?;
        let stream = body
            .stream()
            .map_err(|_| Broken::Unknown("missing response stream".into()))?;
        Ok(Reply {
            status,
            location: None,
            content_type,
            session_id,
            body: Body {
                ready: stream.subscribe(),
                stream,
                _body: body,
                _response: response,
                _headers_ready: headers_ready,
                _future: future,
                timer,
                transfer,
            },
        })
    }
}

impl Read for Body {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        loop {
            self.transfer
                .clock
                .left()
                .map_err(|e| io::Error::new(io::ErrorKind::TimedOut, e))?;
            match self.stream.read(buf.len().min(65536) as u64) {
                Ok(chunk) if chunk.is_empty() => {
                    poll(&[&self.ready, &self.timer]);
                }
                Ok(chunk) => {
                    let dest = buf
                        .get_mut(..chunk.len())
                        .ok_or_else(|| io::Error::other("invalid read length"))?;
                    self.transfer.bytes += chunk.len();
                    dest.copy_from_slice(&chunk);
                    return Ok(chunk.len());
                }
                Err(StreamError::Closed) => return Ok(0),
                Err(StreamError::LastOperationFailed(_)) => {
                    return Err(io::Error::other(
                        "connection lost while reading the response",
                    ));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wasi::http::types::{DnsErrorPayload, TlsAlertReceivedPayload};

    #[test]
    fn only_a_failed_connection_proves_that_nothing_was_sent() {
        use ErrorCode::*;
        for code in [
            DnsTimeout,
            DnsError(DnsErrorPayload {
                rcode: None,
                info_code: None,
            }),
            DestinationNotFound,
            DestinationUnavailable,
            DestinationIpProhibited,
            DestinationIpUnroutable,
            ConnectionRefused,
            ConnectionTimeout,
            ConnectionLimitReached,
            TlsCertificateError,
            TlsProtocolError,
        ] {
            let name = format!("{code:?}");
            assert!(
                matches!(transport_error(code), Broken::NotSent(_)),
                "{name}"
            );
        }
        for code in [
            TlsAlertReceived(TlsAlertReceivedPayload {
                alert_id: None,
                alert_message: None,
            }),
            HttpProtocolError,
            HttpResponseIncomplete,
            HttpResponseTimeout,
            ConnectionTerminated,
            ConnectionReadTimeout,
            ConnectionWriteTimeout,
            InternalError(None),
        ] {
            let name = format!("{code:?}");
            assert!(
                matches!(transport_error(code), Broken::Unknown(_)),
                "{name}"
            );
        }
    }
}
