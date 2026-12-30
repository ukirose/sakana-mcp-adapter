use std::{fmt, str::FromStr};

/// An absolute MCP URL. Both transports can use its authority and request target unchanged.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Endpoint {
    https: bool,
    authority: String,
    path: String,
}

impl Endpoint {
    /// Whether the connection requires TLS.
    pub fn https(&self) -> bool {
        self.https
    }
    /// Host and optional port.
    pub fn authority(&self) -> &str {
        &self.authority
    }
    /// Absolute path, with no query or fragment.
    pub fn path(&self) -> &str {
        &self.path
    }
}

impl fmt::Display for Endpoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let scheme = if self.https { "https" } else { "http" };
        write!(f, "{scheme}://{}{}", self.authority, self.path)
    }
}

impl FromStr for Endpoint {
    type Err = &'static str;

    fn from_str(url: &str) -> Result<Self, Self::Err> {
        let https = url.starts_with("https://");
        let rest = url
            .strip_prefix("https://")
            .or_else(|| url.strip_prefix("http://"))
            .ok_or("Use an HTTPS URL. HTTP is allowed only for localhost and 127.0.0.1.")?;
        if rest.contains(['?', '#', '\\']) || !rest.bytes().all(|b| b.is_ascii_graphic()) {
            return Err("Use an ASCII URL without spaces, backslashes, a query or a fragment.");
        }
        let (authority, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
        let host = match authority.split_once(':') {
            Some((host, port))
                if port.bytes().all(|b| b.is_ascii_digit())
                    && matches!(port.parse::<u16>(), Ok(1..)) =>
            {
                host
            }
            Some(_) => {
                return Err(
                    "Use a host name without credentials. If you specify a port, use a number from 1 to 65535.",
                );
            }
            None => authority,
        };
        if host.len() > 253
            || host.split('.').any(|s| {
                s.is_empty()
                    || s.len() > 63
                    || s.starts_with('-')
                    || s.ends_with('-')
                    || !s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
            })
        {
            return Err("Use a valid host name without credentials.");
        }
        if !https && !matches!(host, "127.0.0.1" | "localhost") {
            return Err(
                "HTTP is allowed only for localhost and 127.0.0.1. Use HTTPS for this server.",
            );
        }
        let mut bytes = path.bytes();
        while let Some(b) = bytes.next() {
            if b == b'%' {
                for _ in 0..2 {
                    if !bytes.next().is_some_and(|c| c.is_ascii_hexdigit()) {
                        return Err(
                            "Invalid percent encoding in the URL path. Each % must be followed by two hexadecimal digits.",
                        );
                    }
                }
            } else if !b.is_ascii_alphanumeric() && !b"-._~!$&'()*+,;=:@/".contains(&b) {
                return Err("Percent-encode special characters in the path.");
            }
        }
        Ok(Self {
            https,
            authority: authority.into(),
            path: if path.is_empty() { "/" } else { path }.into(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_unambiguous_destinations() {
        for url in [
            "http://example.org",
            "http://localhost.example",
            "http://127.1",
            "http://localhost@remote",
            "https://a:b@host",
            "https://host?q",
            "https://host/#f",
            "https://[::1]",
            "https://:123",
            "https://a:65536",
            "https://a:0",
            "https://a\\b",
            "https://a/%zz",
            "https://a/\nx",
        ] {
            assert!(url.parse::<Endpoint>().is_err(), "{url}");
        }
        for url in [
            "http://127.0.0.1:8000/mcp",
            "https://localhost:443/a%20b",
            "https://a-b.co/",
        ] {
            assert_eq!(url.parse::<Endpoint>().unwrap().to_string(), url);
        }
        assert_eq!("http://localhost".parse::<Endpoint>().unwrap().path(), "/");
    }
}
