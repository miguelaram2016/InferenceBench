//! Server-sent-events framing: events end at a blank line, never at TCP packet boundaries.
//! Accepts the line endings the SSE spec allows (`\n`, `\r\n`, lone `\r`), a leading UTF-8 BOM, `data` lines without a colon, and
//! tolerates invalid UTF-8 inside an event (lossy decode: a damaged event fails its JSON parse, it does not kill the whole request).
use anyhow::Result;
use std::borrow::Cow;

/// Upper bound on bytes buffered without seeing a line end.
const MAX_PENDING: usize = 64 << 20;

#[derive(Default)]
pub struct Sse {
    pending: Vec<u8>,
    data: Vec<String>,
    started: bool,
}

fn text(b: &[u8]) -> Cow<'_, str> {
    String::from_utf8_lossy(b)
}

impl Sse {
    /// Zero-copy framing: lines are scanned in place, the buffer is compacted once per call, and a single-line event is handed to `f`
    /// as a slice of the buffer (no per-line or per-event allocation when the bytes are valid UTF-8). `f` returns Ok(true) to stop
    /// reading (e.g. after `[DONE]`).
    #[allow(clippy::while_let_loop)] // the loop also breaks mid-body (CR at the end of the buffer), so it is not a plain while-let
    pub fn feed<F: FnMut(&str) -> Result<bool>>(&mut self, bytes: &[u8], mut f: F) -> Result<bool> {
        if self.pending.len() + bytes.len() > MAX_PENDING {
            anyhow::bail!("SSE line exceeds {} MiB without a newline: refusing to buffer a hostile or broken stream", MAX_PENDING >> 20);
        }
        self.pending.extend_from_slice(bytes);
        if !self.started && self.pending.len() >= 3 {
            self.started = true;
            if self.pending.starts_with(&[0xEF, 0xBB, 0xBF]) {
                self.pending.drain(..3);
            }
        } else if !self.started
            && !self.pending.is_empty()
            && !b"\xEF\xBB\xBF".starts_with(&self.pending[..self.pending.len().min(3)])
        {
            self.started = true; // cannot be a BOM
        }
        let mut pos = 0;
        let mut first: Option<(usize, usize)> = None; // the one data line of the event being read, as a span in `pending`
        let mut stop = false;
        loop {
            let Some(rel) = self.pending[pos..]
                .iter()
                .position(|b| *b == b'\n' || *b == b'\r')
            else {
                break;
            };
            let (start, mut end) = (pos, pos + rel);
            let mut next = end + 1;
            if self.pending[end] == b'\r' {
                match self.pending.get(end + 1) {
                    Some(b'\n') => next = end + 2,
                    Some(_) => {}  // lone CR terminates the line
                    None => break, // CR at the very end of the buffer: wait to see whether an LF follows
                }
            }
            pos = next;
            if end > start && self.pending[end - 1] == b'\r' {
                end -= 1;
            }
            if start == end {
                // blank line: dispatch
                if let Some((a, b)) = first.take() {
                    // an empty event (keep-alive `data:`) is not dispatched: it would only fail JSON parsing downstream
                    if a < b && f(&text(&self.pending[a..b]))? {
                        stop = true;
                        break;
                    }
                } else if !self.data.is_empty() {
                    let j = self.data.join("\n");
                    self.data.clear();
                    if !j.is_empty() && f(&j)? {
                        stop = true;
                        break;
                    }
                }
            } else {
                let line = &self.pending[start..end];
                let (is_data, skip) = if line.starts_with(b"data:") {
                    (true, 5)
                } else if line == b"data" {
                    (true, 4)
                } else {
                    (false, 0)
                };
                if is_data {
                    let (mut a, b) = (start + skip, end);
                    if a < b && self.pending[a] == b' ' {
                        a += 1;
                    }
                    if first.is_none() && self.data.is_empty() {
                        first = Some((a, b));
                    } else {
                        if let Some((x, y)) = first.take() {
                            self.data.push(text(&self.pending[x..y]).into_owned());
                        }
                        self.data.push(text(&self.pending[a..b]).into_owned());
                    }
                }
            }
        }
        // an event still open at the end of this chunk is carried over (copied: the buffer is compacted below)
        if !stop {
            if let Some((x, y)) = first.take() {
                self.data.push(text(&self.pending[x..y]).into_owned());
            }
        }
        if self.data.iter().map(String::len).sum::<usize>() > MAX_PENDING {
            anyhow::bail!(
                "SSE event exceeds {} MiB of data lines without a terminator: refusing",
                MAX_PENDING >> 20
            );
        }
        self.pending.drain(..pos);
        Ok(stop)
    }

    /// Convenience for tests and small callers: collect every completed event.
    pub fn push(&mut self, bytes: &[u8]) -> Result<Vec<String>> {
        let mut out = Vec::new();
        self.feed(bytes, |e| {
            out.push(e.to_owned());
            Ok(false)
        })?;
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn all(wire: &[u8]) -> Vec<String> {
        Sse::default().push(wire).unwrap()
    }
    fn bytewise(wire: &[u8]) -> Vec<String> {
        let mut s = Sse::default();
        let mut got = vec![];
        for b in wire {
            got.extend(s.push(&[*b]).unwrap());
        }
        got
    }
    #[test]
    fn fragmented_sse() {
        let mut s = Sse::default();
        assert!(s.push(b"data: {\"x\":").unwrap().is_empty());
        assert_eq!(
            s.push(b"1}\r\n\r\ndata: [DONE]\n\n").unwrap(),
            vec!["{\"x\":1}", "[DONE]"]
        );
    }
    #[test]
    fn bytewise_delivery_matches_whole() {
        let wire = b"data: {\"a\":1}\r\n\r\n: c\ndata: x\ndata: y\n\ndata:z\n\ndata: [DONE]\n\n";
        let want = all(wire);
        assert_eq!(want, vec!["{\"a\":1}", "x\ny", "z", "[DONE]"]);
        assert_eq!(bytewise(wire), want);
    }
    #[test]
    fn lone_cr_and_split_crlf() {
        let wire = b"data: a\r\rdata: b\r\n\r\ndata: c\n\n";
        assert_eq!(all(wire), vec!["a", "b", "c"]);
        assert_eq!(bytewise(wire), vec!["a", "b", "c"]); // CR then LF arriving in different chunks must not become two terminators
    }
    #[test]
    fn bom_and_bare_data_field() {
        let wire = b"\xEF\xBB\xBFdata: a\n\ndata\n\ndata:\n\ndata: b\n\n";
        assert_eq!(all(wire), vec!["a", "b"]); // empty events are not dispatched
        assert_eq!(bytewise(wire), vec!["a", "b"]);
        assert_eq!(all(b"data: x\n\n"), vec!["x"]);
    }
    #[test]
    fn invalid_utf8_damages_one_event_not_the_stream() {
        let got = all(b"data: ok\n\ndata: bad\xFF\xFEbytes\n\ndata: after\n\n");
        assert_eq!(got.len(), 3);
        assert_eq!(got[0], "ok");
        assert!(got[1].starts_with("bad") && got[1].contains('\u{FFFD}'));
        assert_eq!(got[2], "after");
    }
    #[test]
    fn multibyte_char_split_across_chunks_is_intact() {
        let wire = "data: h\u{e9}llo \u{1F600}\n\n".as_bytes();
        assert_eq!(bytewise(wire), vec!["h\u{e9}llo \u{1F600}"]);
    }
    #[test]
    fn interrupted_stream_never_yields_a_partial_event() {
        let mut s = Sse::default();
        assert!(s.push(b"data: {\"cho").unwrap().is_empty());
        assert!(s.push(b"ices\":[]").unwrap().is_empty()); // connection drops here: no newline ever arrives
    }
    #[test]
    fn stop_ends_early() {
        let mut s = Sse::default();
        let mut n = 0;
        assert!(s
            .feed(b"data: a\n\ndata: b\n\n", |_| {
                n += 1;
                Ok(true)
            })
            .unwrap());
        assert_eq!(n, 1);
    }
    #[test]
    fn multiline_sse() {
        let mut s = Sse::default();
        assert_eq!(
            s.push(b": comment\ndata: a\ndata: b\n\n").unwrap(),
            vec!["a\nb"]
        );
    }
    #[test]
    fn unbounded_line_is_refused() {
        let mut s = Sse::default();
        let chunk = vec![b'x'; 1 << 20];
        let r = (0..70).try_for_each(|_| s.push(&chunk).map(|_| ()));
        assert!(r.is_err());
    }

    #[test]
    fn many_data_lines_without_a_terminator_are_bounded() {
        let mut s = Sse::default();
        let line = format!("data: {}\n", "x".repeat(1 << 20));
        let mut err = false;
        for _ in 0..80 {
            if s.push(line.as_bytes()).is_err() {
                err = true;
                break;
            }
        }
        assert!(
            err,
            "80 MiB of unterminated data lines must be refused (cap is 64 MiB)"
        );
    }
}
