use mcp::{Broken, Http, Reply, Request};
use std::{
    io::{self, Read},
    time::{Duration, Instant},
};

const TIMEOUT: &str = "Listing tools took longer than 60 seconds.";

fn listing_error(error: ureq::Error) -> io::Error {
    match error {
        ureq::Error::Timeout(_) => io::Error::new(io::ErrorKind::TimedOut, TIMEOUT),
        ureq::Error::Io(ref e) if e.kind() == io::ErrorKind::TimedOut => {
            io::Error::new(io::ErrorKind::TimedOut, TIMEOUT)
        }
        _ => io::Error::other(format!("Cannot list tools. {error}")),
    }
}

pub(crate) struct Body(ureq::BodyReader<'static>);

impl Read for Body {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.0.read(buf).map_err(|e| listing_error(e.into()))
    }
}

pub(crate) struct Client {
    agent: ureq::Agent,
    deadline: Instant,
}

impl Client {
    pub fn new() -> Self {
        let config = ureq::Agent::config_builder()
            .proxy(None)
            .max_redirects(0)
            .http_status_as_error(false)
            .max_idle_connections(0)
            .build();
        Self {
            agent: config.into(),
            deadline: Instant::now() + Duration::from_secs(60),
        }
    }
}

impl Http for Client {
    type Body = Body;

    fn send(&self, req: &Request<'_>) -> Result<Reply<Self::Body>, Broken> {
        let remaining = self
            .deadline
            .checked_duration_since(Instant::now())
            .ok_or_else(|| Broken::NotSent(TIMEOUT.into()))?;
        let unknown = |e| Broken::Unknown(listing_error(e).to_string());
        let method = if req.body.is_some() { "POST" } else { "DELETE" };
        let mut request = ureq::http::Request::builder()
            .method(method)
            .uri(req.at.to_string());
        for (key, value) in &req.headers {
            request = request.header(*key, value);
        }
        let request = request
            .body(req.body.as_deref().unwrap_or_default())
            .map_err(|e| unknown(e.into()))?;
        let request = self
            .agent
            .configure_request(request)
            .timeout_global(Some(remaining))
            .build();
        let response = self.agent.run(request).map_err(unknown)?;
        let header = |name: &str| {
            let value = response.headers().get(name)?;
            Some(String::from_utf8_lossy(value.as_bytes()).into_owned())
        };
        Ok(Reply {
            status: response.status().as_u16(),
            location: header("location"),
            content_type: header("content-type").unwrap_or_default(),
            session_id: header("mcp-session-id"),
            body: Body(response.into_body().into_reader()),
        })
    }
}

#[cfg(test)]
#[test]
fn listing_shows_the_redirect_as_sent() {
    use ureq::{SendBody, http::Response, middleware::MiddlewareNext};
    for (location, shown) in [
        ("https://example.com/mcp/", "https://example.com/mcp/"),
        ("/mcp/\t  \u{200b}next", "/mcp/ next"),
    ] {
        let mut client = Client::new();
        assert_eq!(client.agent.config().max_redirects(), 0);
        client.agent = ureq::Agent::config_builder()
            .middleware(move |_: ureq::http::Request<SendBody>, _: MiddlewareNext| {
                Ok(Response::builder()
                    .status(307)
                    .header("location", location.as_bytes())
                    .body(ureq::Body::builder().data(""))
                    .unwrap())
            })
            .build()
            .into();
        let err = mcp::discover(&client, &"http://localhost/mcp".parse().unwrap()).unwrap_err();
        assert_eq!(
            err.to_string(),
            format!(
                "The server returned an HTTP 307 redirect to {shown}. Run add again with the new address only if you trust it."
            )
        );
    }
}

#[cfg(test)]
#[test]
fn listing_timeout_before_or_during_body_reads() {
    use ureq::{Error, SendBody, Timeout, http::Response, middleware::MiddlewareNext};
    struct Stalled;
    impl Read for Stalled {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            Err(Error::Timeout(Timeout::Global).into_io())
        }
    }
    for body in [false, true] {
        let mut client = Client::new();
        client.agent = ureq::Agent::config_builder()
            .middleware(move |_: ureq::http::Request<SendBody>, _: MiddlewareNext| {
                if body {
                    Ok(Response::new(ureq::Body::builder().reader(Stalled)))
                } else {
                    Err(Error::Timeout(Timeout::Global))
                }
            })
            .build()
            .into();
        let err = mcp::discover(&client, &"http://localhost/".parse().unwrap()).unwrap_err();
        assert_eq!(
            err.to_string(),
            "Listing tools took longer than 60 seconds."
        );
    }
}
