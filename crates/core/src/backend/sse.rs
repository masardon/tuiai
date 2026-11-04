pub struct LineBuffer {
    buf: Vec<u8>,
}

impl Default for LineBuffer {
    fn default() -> Self {
        LineBuffer {
            buf: Vec::with_capacity(8192),
        }
    }
}

impl LineBuffer {
    pub fn push(&mut self, chunk: &[u8]) -> Vec<String> {
        self.buf.extend_from_slice(chunk);
        let mut lines = vec![];
        while let Some(pos) = self.buf.iter().position(|&b| b == b'\n') {
            let mut line: Vec<u8> = self.buf.drain(..=pos).collect();
            line.pop();
            if line.last() == Some(&b'\r') {
                line.pop();
            }
            lines.push(String::from_utf8_lossy(&line).into_owned());
        }
        lines
    }
}

pub fn sse_data(line: &str) -> Option<&str> {
    let rest = line.strip_prefix("data:")?;
    let rest = rest.strip_prefix(' ').unwrap_or(rest);
    Some(rest)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_lines_across_chunks() {
        let mut lb = LineBuffer::default();
        assert!(lb.push(b"hello ").is_empty());
        let lines = lb.push(b"world\ndata: {\"x\":1}\r\n");
        assert_eq!(
            lines,
            vec!["hello world".to_string(), "data: {\"x\":1}".to_string()]
        );
    }

    #[test]
    fn sse_data_parses() {
        assert_eq!(sse_data("data: hi"), Some("hi"));
        assert_eq!(sse_data("data:hi"), Some("hi"));
        assert_eq!(sse_data("event: x"), None);
        assert_eq!(sse_data(": comment"), None);
    }
}
