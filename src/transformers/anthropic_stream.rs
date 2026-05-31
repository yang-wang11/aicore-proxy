//! Reframe Bedrock-style `data: {...}\n\n` SSE into Anthropic-style
//! `event: <type>\ndata: {...}\n\n` SSE.
//!
//! Stateful: holds a partial-frame buffer between calls. The bytes from the
//! upstream stream are pushed in via `push`, and the caller drains complete
//! reframed frames via the returned `Bytes`.
//!
//! On malformed JSON inside a `data:` line, the reframer emits a synthetic
//! `event: error\ndata: {"type":"error","error":{"type":"upstream_parse_error","message":"..."}}\n\n`
//! frame and continues with the next frame. It does not poison the stream.

use bytes::{Bytes, BytesMut};
use serde_json::Value;

#[derive(Default)]
pub struct AnthropicReframer {
    /// Bytes that have not yet completed a frame (no `\n\n` seen).
    pending: BytesMut,
}

impl AnthropicReframer {
    pub fn new() -> Self {
        Self::default()
    }

    /// Push raw upstream bytes; return zero or more reframed bytes ready to
    /// forward to the client. Output is empty if no complete frame is available.
    pub fn push(&mut self, chunk: &[u8]) -> Bytes {
        self.pending.extend_from_slice(chunk);
        let mut out = BytesMut::new();
        loop {
            // Find frame boundary `\n\n` or `\r\n\r\n`.
            let Some((end, boundary_len)) = find_double_newline(&self.pending) else {
                break;
            };
            // Drain `frame` (without the boundary) and then skip the boundary itself.
            let frame = self.pending.split_to(end);
            let _ = self.pending.split_to(boundary_len);
            if let Some(reframed) = reframe_one(&frame) {
                out.extend_from_slice(&reframed);
            }
        }
        out.freeze()
    }

    /// Called when the upstream stream ends. If a partial frame is buffered,
    /// emit a synthetic error frame; otherwise emit nothing.
    pub fn flush(&mut self) -> Bytes {
        if self.pending.is_empty() {
            return Bytes::new();
        }
        let pending = std::mem::take(&mut self.pending);
        // Treat trailing partial frame as truncation.
        synthetic_error(
            "upstream_truncated",
            &format!("stream ended mid-frame; {} bytes buffered", pending.len()),
        )
    }
}

fn find_double_newline(buf: &[u8]) -> Option<(usize, usize)> {
    // Returns (frame_end, boundary_len): index before the boundary and the
    // boundary's byte length (2 for `\n\n`, 4 for `\r\n\r\n`).
    let mut i = 0;
    while i + 1 < buf.len() {
        if buf[i] == b'\n' && buf[i + 1] == b'\n' {
            return Some((i, 2));
        }
        if i + 3 < buf.len()
            && buf[i] == b'\r'
            && buf[i + 1] == b'\n'
            && buf[i + 2] == b'\r'
            && buf[i + 3] == b'\n'
        {
            return Some((i, 4));
        }
        i += 1;
    }
    None
}

fn reframe_one(frame: &[u8]) -> Option<Bytes> {
    // A frame may contain comments (`: keepalive\n`), `event:` lines (which we
    // ignore — we re-derive event from `data` JSON), and `data:` lines.
    // Concatenate all `data:` line values.
    let mut data = String::new();
    for line in frame.split(|b| *b == b'\n') {
        let line = trim_cr(line);
        if line.is_empty() || line.starts_with(b":") {
            continue;
        }
        if let Some(rest) = line.strip_prefix(b"data:") {
            let rest = trim_leading_space(rest);
            // Drop terminal sentinel emitted by some upstreams.
            if rest == b"[DONE]" {
                return None;
            }
            if !data.is_empty() {
                data.push('\n');
            }
            data.push_str(std::str::from_utf8(rest).unwrap_or(""));
        }
    }

    if data.is_empty() {
        return None;
    }

    let parsed: Result<Value, _> = serde_json::from_str(&data);
    match parsed {
        Ok(v) => {
            let event = v.get("type").and_then(Value::as_str).unwrap_or("message");
            let mut out = BytesMut::with_capacity(data.len() + event.len() + 16);
            out.extend_from_slice(b"event: ");
            out.extend_from_slice(event.as_bytes());
            out.extend_from_slice(b"\ndata: ");
            out.extend_from_slice(data.as_bytes());
            out.extend_from_slice(b"\n\n");
            Some(out.freeze())
        }
        Err(e) => Some(synthetic_error("upstream_parse_error", &e.to_string())),
    }
}

fn synthetic_error(kind: &str, msg: &str) -> Bytes {
    let body = serde_json::json!({
        "type": "error",
        "error": { "type": kind, "message": msg }
    });
    let json = serde_json::to_string(&body).unwrap();
    let mut out = BytesMut::with_capacity(json.len() + 32);
    out.extend_from_slice(b"event: error\ndata: ");
    out.extend_from_slice(json.as_bytes());
    out.extend_from_slice(b"\n\n");
    out.freeze()
}

fn trim_cr(line: &[u8]) -> &[u8] {
    if let Some((&b'\r', rest)) = line.split_last() {
        rest
    } else {
        line
    }
}

fn trim_leading_space(line: &[u8]) -> &[u8] {
    if line.first() == Some(&b' ') {
        &line[1..]
    } else {
        line
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(b: &Bytes) -> String {
        String::from_utf8(b.to_vec()).unwrap()
    }

    #[test]
    fn single_complete_frame() {
        let mut r = AnthropicReframer::new();
        let out = r.push(b"data: {\"type\":\"message_start\",\"id\":\"x\"}\n\n");
        assert_eq!(
            s(&out),
            "event: message_start\ndata: {\"type\":\"message_start\",\"id\":\"x\"}\n\n"
        );
    }

    #[test]
    fn frame_split_across_two_chunks() {
        let mut r = AnthropicReframer::new();
        let a = r.push(b"data: {\"ty");
        assert_eq!(a.len(), 0);
        let b = r.push(b"pe\":\"ping\"}\n\n");
        assert_eq!(s(&b), "event: ping\ndata: {\"type\":\"ping\"}\n\n");
    }

    #[test]
    fn frame_split_across_five_chunks() {
        let mut r = AnthropicReframer::new();
        for piece in [
            b"da" as &[u8],
            b"ta:",
            b" {\"type\":",
            b"\"ping\"",
            b"}\n\n",
        ] {
            let _ = r.push(piece);
        }
        // Final push contains the boundary; gather everything.
        let mut all = BytesMut::new();
        all.extend_from_slice(&r.push(b""));
        // Now do it fresh and concatenate output as we go:
        let mut r2 = AnthropicReframer::new();
        let mut out = BytesMut::new();
        for piece in [
            b"da" as &[u8],
            b"ta:",
            b" {\"type\":",
            b"\"ping\"",
            b"}\n\n",
        ] {
            out.extend_from_slice(&r2.push(piece));
        }
        assert_eq!(
            String::from_utf8(out.to_vec()).unwrap(),
            "event: ping\ndata: {\"type\":\"ping\"}\n\n"
        );
    }

    #[test]
    fn multiple_frames_in_one_chunk() {
        let mut r = AnthropicReframer::new();
        let buf = b"data: {\"type\":\"a\"}\n\ndata: {\"type\":\"b\"}\n\n";
        let out = r.push(buf);
        let s = s(&out);
        assert!(s.contains("event: a\ndata: {\"type\":\"a\"}\n\n"));
        assert!(s.contains("event: b\ndata: {\"type\":\"b\"}\n\n"));
    }

    #[test]
    fn trailing_partial_frame_buffers() {
        let mut r = AnthropicReframer::new();
        let out1 = r.push(b"data: {\"type\":\"a\"}\n\ndata: {\"ty");
        assert!(s(&out1).contains("event: a"));
        assert!(!s(&out1).contains("event: b"));
        let out2 = r.push(b"pe\":\"b\"}\n\n");
        assert!(s(&out2).contains("event: b"));
    }

    #[test]
    fn malformed_json_emits_error_frame_and_continues() {
        let mut r = AnthropicReframer::new();
        let out = r.push(b"data: not json\n\ndata: {\"type\":\"ok\"}\n\n");
        let s = s(&out);
        assert!(s.contains("event: error"));
        assert!(s.contains("upstream_parse_error"));
        assert!(s.contains("event: ok"));
    }

    #[test]
    fn done_sentinel_is_dropped() {
        let mut r = AnthropicReframer::new();
        let out = r.push(b"data: [DONE]\n\n");
        assert_eq!(out.len(), 0);
    }

    #[test]
    fn empty_stream_yields_nothing() {
        let mut r = AnthropicReframer::new();
        assert_eq!(r.push(b"").len(), 0);
        assert_eq!(r.flush().len(), 0);
    }

    #[test]
    fn flush_on_partial_frame_emits_truncation_error() {
        let mut r = AnthropicReframer::new();
        let _ = r.push(b"data: {\"ty");
        let out = r.flush();
        let s = s(&out);
        assert!(s.contains("event: error"));
        assert!(s.contains("upstream_truncated"));
    }

    #[test]
    fn comment_lines_are_ignored() {
        let mut r = AnthropicReframer::new();
        let out = r.push(b": keepalive\ndata: {\"type\":\"ping\"}\n\n");
        assert_eq!(s(&out), "event: ping\ndata: {\"type\":\"ping\"}\n\n");
    }

    #[test]
    fn missing_type_field_falls_back_to_message() {
        let mut r = AnthropicReframer::new();
        let out = r.push(b"data: {\"foo\":1}\n\n");
        assert_eq!(s(&out), "event: message\ndata: {\"foo\":1}\n\n");
    }

    #[test]
    fn crlf_line_endings_supported() {
        let mut r = AnthropicReframer::new();
        let out = r.push(b"data: {\"type\":\"x\"}\r\n\r\n");
        assert_eq!(s(&out), "event: x\ndata: {\"type\":\"x\"}\n\n");
    }

    #[test]
    fn two_crlf_frames_back_to_back() {
        let mut r = AnthropicReframer::new();
        let out = r.push(b"data: {\"type\":\"a\"}\r\n\r\ndata: {\"type\":\"b\"}\r\n\r\n");
        let s = String::from_utf8(out.to_vec()).unwrap();
        // Both frames must be present and well-formed; no stray \r should leak.
        assert!(
            s.contains("event: a\ndata: {\"type\":\"a\"}\n\n"),
            "got: {s:?}"
        );
        assert!(
            s.contains("event: b\ndata: {\"type\":\"b\"}\n\n"),
            "got: {s:?}"
        );
        assert!(!s.contains('\r'), "stray CR leaked into output: {s:?}");
    }

    /// Property-style: feed the same payload one byte at a time and expect
    /// the same final output as feeding it as one chunk.
    #[test]
    fn byte_by_byte_equivalence() {
        let payload: &[u8] = b"data: {\"type\":\"a\"}\n\ndata: {\"type\":\"b\",\"x\":42}\n\n";

        let mut whole = AnthropicReframer::new();
        let one_shot = whole.push(payload);

        let mut byte_by_byte = AnthropicReframer::new();
        let mut acc = BytesMut::new();
        for b in payload {
            acc.extend_from_slice(&byte_by_byte.push(&[*b]));
        }
        assert_eq!(s(&one_shot), String::from_utf8(acc.to_vec()).unwrap());
    }
}
