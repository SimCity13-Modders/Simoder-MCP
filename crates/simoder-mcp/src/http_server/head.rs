#![forbid(unsafe_code)]

//! Bounded HTTP request-head parsing and chunked body framing.
//!
//! Every read is capped by the transport line and header limits, and every malformed or oversize
//! input maps to a typed error instead of a partial parse.

use super::*;

/// A malformed or over-limit request head; each variant maps to the same bounded HTTP error shape
/// the previous hand-rolled reader returned (plus a strict `Content-Length` rejection).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum RequestHeadError {
    UnreadableRequestLine,
    MalformedRequestLine,
    UnreadableHeaders,
    HeadersTooLarge,
    MalformedHeaders,
    InvalidContentLength,
}

impl RequestHeadError {
    pub(super) fn response(self) -> (&'static str, &'static [u8]) {
        match self {
            Self::UnreadableRequestLine => (
                "400 Bad Request",
                b"Malformed or oversized HTTP request line",
            ),
            Self::MalformedRequestLine => ("400 Bad Request", b"Malformed HTTP request line"),
            Self::UnreadableHeaders => ("400 Bad Request", b"Malformed or oversized HTTP headers"),
            Self::HeadersTooLarge => (
                "431 Request Header Fields Too Large",
                b"HTTP headers exceed limit",
            ),
            Self::MalformedHeaders => ("400 Bad Request", b"Malformed HTTP headers"),
            Self::InvalidContentLength => ("400 Bad Request", b"Malformed Content-Length"),
        }
    }
}

/// Owned, bounded request head parsed by `httparse`.
#[derive(Debug)]
pub(super) struct RequestHead {
    pub(super) method: String,
    /// Request-target including any query string; callers strip the query.
    pub(super) path: String,
    pub(super) content_length: usize,
    pub(super) is_chunked: bool,
    pub(super) auth_bearer: Option<String>,
    pub(super) session_header: Option<String>,
    pub(super) host_header: Option<String>,
    pub(super) origin_header: Option<String>,
}

/// Read one complete bounded HTTP line without allocating from untrusted length.
pub(super) fn read_bounded_line<R: BufRead>(
    reader: &mut R,
    line: &mut String,
    limit: usize,
) -> std::io::Result<usize> {
    line.clear();
    let n = reader.take((limit as u64) + 1).read_line(line)?;
    if n > limit || (n != 0 && !line.ends_with('\n')) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "HTTP line exceeds limit or is incomplete",
        ));
    }
    Ok(n)
}

#[derive(Debug)]
pub(super) enum ChunkedReadError {
    TooLarge,
    Malformed,
}

/// Read the bounded HTTP request head (request line + header lines through the blank line) into a
/// byte buffer, enforcing the same per-line and total-header byte limits as before.
pub(super) fn read_request_head<R: BufRead>(reader: &mut R) -> Result<Vec<u8>, RequestHeadError> {
    let mut head = Vec::new();
    let mut first = true;
    loop {
        let mut line = Vec::new();
        let n = reader
            .by_ref()
            .take((MAX_HTTP_LINE_BYTES as u64) + 1)
            .read_until(b'\n', &mut line)
            .map_err(|_| {
                if first {
                    RequestHeadError::UnreadableRequestLine
                } else {
                    RequestHeadError::UnreadableHeaders
                }
            })?;
        if n == 0 || !line.ends_with(b"\n") || n > MAX_HTTP_LINE_BYTES {
            return Err(if first {
                RequestHeadError::UnreadableRequestLine
            } else {
                RequestHeadError::UnreadableHeaders
            });
        }
        head.extend_from_slice(&line);
        if head.len() > MAX_HTTP_HEADER_BYTES {
            return Err(RequestHeadError::HeadersTooLarge);
        }
        let blank = line == b"\r\n" || line == b"\n";
        if first && blank {
            return Err(RequestHeadError::MalformedRequestLine);
        }
        first = false;
        if blank {
            return Ok(head);
        }
    }
}

/// Parse the read request head with `httparse`, then extract the bounded auth/routing fields.
///
/// `httparse` owns the request-line and header grammar; this function keeps the MCP-specific
/// limits: `MAX_HTTP_HEADERS` fields (`431` beyond it), strict `Content-Length` digits with
/// duplicate-value agreement (conflicts and non-numeric values are `400`), and the existing
/// case-insensitive header handling. Body framing (Content-Length or chunked) remains below.
pub(super) fn parse_request_head(head: &[u8]) -> Result<RequestHead, RequestHeadError> {
    let mut headers = [httparse::EMPTY_HEADER; MAX_HTTP_HEADERS];
    let mut request = httparse::Request::new(&mut headers);
    match request.parse(head) {
        Ok(httparse::Status::Complete(_)) => {}
        Ok(httparse::Status::Partial) => return Err(RequestHeadError::MalformedRequestLine),
        Err(httparse::Error::TooManyHeaders) => return Err(RequestHeadError::HeadersTooLarge),
        Err(
            httparse::Error::HeaderName | httparse::Error::HeaderValue | httparse::Error::NewLine,
        ) => return Err(RequestHeadError::MalformedHeaders),
        Err(_) => return Err(RequestHeadError::MalformedRequestLine),
    }
    let method = request
        .method
        .ok_or(RequestHeadError::MalformedRequestLine)?
        .to_owned();
    let path = request
        .path
        .ok_or(RequestHeadError::MalformedRequestLine)?
        .to_owned();
    let mut content_length: Option<usize> = None;
    let mut is_chunked = false;
    let mut auth_bearer = None;
    let mut session_header = None;
    let mut host_header = None;
    let mut origin_header = None;
    for header in request.headers.iter() {
        let Ok(value) = std::str::from_utf8(header.value) else {
            return Err(RequestHeadError::MalformedHeaders);
        };
        let trimmed = value.trim();
        if header.name.eq_ignore_ascii_case("content-length") {
            if trimmed.is_empty() || !trimmed.bytes().all(|byte| byte.is_ascii_digit()) {
                return Err(RequestHeadError::InvalidContentLength);
            }
            let parsed = trimmed
                .parse::<usize>()
                .map_err(|_| RequestHeadError::InvalidContentLength)?;
            if content_length.is_some_and(|previous| previous != parsed) {
                return Err(RequestHeadError::InvalidContentLength);
            }
            content_length = Some(parsed);
        } else if header.name.eq_ignore_ascii_case("transfer-encoding") {
            if trimmed
                .split(',')
                .any(|part| part.trim().eq_ignore_ascii_case("chunked"))
            {
                is_chunked = true;
            }
        } else if header.name.eq_ignore_ascii_case("authorization") {
            if let Some(token) = trimmed
                .strip_prefix("Bearer ")
                .or_else(|| trimmed.strip_prefix("bearer "))
            {
                auth_bearer = Some(token.trim().to_owned());
            }
        } else if header.name.eq_ignore_ascii_case("mcp-session-id") && !trimmed.is_empty() {
            session_header = Some(trimmed.to_owned());
        } else if header.name.eq_ignore_ascii_case("host") && !trimmed.is_empty() {
            host_header = Some(trimmed.to_owned());
        } else if header.name.eq_ignore_ascii_case("origin") && !trimmed.is_empty() {
            origin_header = Some(trimmed.to_owned());
        }
    }
    Ok(RequestHead {
        method,
        path,
        content_length: content_length.unwrap_or(0),
        is_chunked,
        auth_bearer,
        session_header,
        host_header,
        origin_header,
    })
}

pub(super) fn read_chunked_body<R: BufRead>(
    reader: &mut R,
    max_bytes: usize,
) -> Result<Vec<u8>, ChunkedReadError> {
    let mut out = Vec::new();
    let mut line = String::new();
    loop {
        if read_bounded_line(reader, &mut line, MAX_HTTP_LINE_BYTES).unwrap_or(0) == 0 {
            return Err(ChunkedReadError::Malformed);
        }
        let Ok(httparse::Status::Complete((_, chunk_len))) =
            httparse::parse_chunk_size(line.as_bytes())
        else {
            return Err(ChunkedReadError::Malformed);
        };
        let Ok(chunk_len) = usize::try_from(chunk_len) else {
            return Err(ChunkedReadError::TooLarge);
        };
        if chunk_len == 0 {
            let mut trailer_bytes = 0usize;
            loop {
                let n = read_bounded_line(reader, &mut line, MAX_HTTP_LINE_BYTES).unwrap_or(0);
                if n == 0 {
                    return Err(ChunkedReadError::Malformed);
                }
                trailer_bytes = trailer_bytes.saturating_add(n);
                if trailer_bytes > MAX_HTTP_HEADER_BYTES {
                    return Err(ChunkedReadError::TooLarge);
                }
                if line == "\r\n" || line == "\n" {
                    break;
                }
            }
            return Ok(out);
        }
        if chunk_len > max_bytes || out.len().saturating_add(chunk_len) > max_bytes {
            return Err(ChunkedReadError::TooLarge);
        }
        let start = out.len();
        out.resize(start + chunk_len, 0);
        if reader.read_exact(&mut out[start..]).is_err() {
            return Err(ChunkedReadError::Malformed);
        }
        let crlf_n = read_bounded_line(reader, &mut line, 2).unwrap_or(0);
        if crlf_n == 0 || (line != "\r\n" && line != "\n") {
            return Err(ChunkedReadError::Malformed);
        }
    }
}
