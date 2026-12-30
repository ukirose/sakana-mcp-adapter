use std::io::{self, BufReader, Read};

/// Dispatch at the blank line, even if the server never sends the next byte.
pub(crate) fn first<T>(
    body: impl Read,
    mut parse: impl FnMut(&[u8]) -> Option<T>,
) -> io::Result<Option<T>> {
    let mut line = Vec::new();
    let mut data = Vec::new();
    let mut after_cr = false;
    let mut first_line = true;
    for byte in BufReader::new(body).bytes() {
        let byte = byte?;
        if std::mem::replace(&mut after_cr, byte == b'\r') && byte == b'\n' {
            continue;
        }
        if !matches!(byte, b'\r' | b'\n') {
            line.push(byte);
            continue;
        }
        let mut field = line.as_slice();
        if first_line {
            field = field.strip_prefix(b"\xef\xbb\xbf").unwrap_or(field);
            first_line = false;
        }
        if field.is_empty() {
            if !data.is_empty()
                && let Some(response) = parse(&data)
            {
                return Ok(Some(response));
            }
            data.clear();
        } else if let Some(value) = field.strip_prefix(b"data:") {
            data.extend_from_slice(value.strip_prefix(b" ").unwrap_or(value));
            data.push(b'\n');
        } else if field == b"data" {
            data.push(b'\n');
        }
        line.clear();
    }
    Ok(None)
}
