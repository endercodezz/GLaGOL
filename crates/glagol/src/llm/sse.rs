//! Minimal server-sent events decoder: yields the `data` of each event.

#[derive(Default)]
pub struct Decoder {
    line: Vec<u8>,
    data: String,
}

impl Decoder {
    /// Feeds one network chunk, which may cut lines and characters anywhere.
    pub fn push(&mut self, chunk: &[u8]) -> Vec<String> {
        let mut events = Vec::new();
        for &byte in chunk {
            if byte != b'\n' {
                self.line.push(byte);
                continue;
            }
            let line = std::mem::take(&mut self.line);
            let line = String::from_utf8_lossy(line.strip_suffix(b"\r").unwrap_or(&line));
            if line.is_empty() {
                if !self.data.is_empty() {
                    events.push(std::mem::take(&mut self.data));
                }
            } else if let Some(value) = line.strip_prefix("data:") {
                if !self.data.is_empty() {
                    self.data.push('\n');
                }
                self.data.push_str(value.strip_prefix(' ').unwrap_or(value));
            }
        }
        events
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn survives_any_chunk_size() {
        let stream = "event: a\r\ndata: {\"т\":1}\r\n\r\n: ping\n\ndata: один\ndata: два\n\n".as_bytes();
        for size in 1..=stream.len() {
            let mut decoder = Decoder::default();
            let events: Vec<_> = stream.chunks(size).flat_map(|c| decoder.push(c)).collect();
            assert_eq!(events, ["{\"т\":1}", "один\nдва"], "chunk size {size}");
        }
    }
}
