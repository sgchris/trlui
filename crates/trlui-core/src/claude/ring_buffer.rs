//! Fixed-size circular byte buffer for the stderr of a Claude process.

pub const STDERR_CAPACITY: usize = 64 * 1024;
pub const STDERR_TAIL_BYTES: usize = 4 * 1024;

#[derive(Debug)]
pub struct StderrRingBuffer {
    buf: Vec<u8>,
    capacity: usize,
    /// Index of the next write once the buffer is full.
    head: usize,
}

impl Default for StderrRingBuffer {
    fn default() -> Self {
        Self::with_capacity(STDERR_CAPACITY)
    }
}

impl StderrRingBuffer {
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            buf: Vec::new(),
            capacity: capacity.max(1),
            head: 0,
        }
    }

    pub fn len(&self) -> usize {
        self.buf.len()
    }

    pub fn is_empty(&self) -> bool {
        self.buf.is_empty()
    }

    pub fn push(&mut self, mut data: &[u8]) {
        if data.len() >= self.capacity {
            data = &data[data.len() - self.capacity..];
            self.buf.clear();
            self.buf.extend_from_slice(data);
            self.head = 0;
            return;
        }
        let room = self.capacity - self.buf.len();
        if room > 0 {
            let n = room.min(data.len());
            self.buf.extend_from_slice(&data[..n]);
            data = &data[n..];
            if self.buf.len() < self.capacity {
                return;
            }
            self.head = 0;
        }
        for &b in data {
            self.buf[self.head] = b;
            self.head = (self.head + 1) % self.capacity;
        }
    }

    /// All retained bytes, oldest first.
    pub fn contents(&self) -> Vec<u8> {
        if self.buf.len() < self.capacity {
            return self.buf.clone();
        }
        let mut out = Vec::with_capacity(self.capacity);
        out.extend_from_slice(&self.buf[self.head..]);
        out.extend_from_slice(&self.buf[..self.head]);
        out
    }

    /// Last `max_bytes` as lossy UTF-8; a character cut by the window is dropped.
    pub fn tail_utf8(&self, max_bytes: usize) -> String {
        let all = self.contents();
        let mut start = all.len().saturating_sub(max_bytes);
        while start < all.len() && start > 0 && (all[start] & 0xC0) == 0x80 {
            start += 1;
        }
        String::from_utf8_lossy(&all[start..]).into_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wraps_beyond_capacity() {
        let mut b = StderrRingBuffer::with_capacity(8);
        b.push(b"abcdef");
        assert_eq!(b.contents(), b"abcdef");
        b.push(b"ghij");
        assert_eq!(b.contents(), b"cdefghij");
        b.push(b"k");
        assert_eq!(b.contents(), b"defghijk");
        b.push(b"0123456789ABCDEF");
        assert_eq!(b.contents(), b"89ABCDEF");
    }

    #[test]
    fn default_is_64k_and_tail_is_4k() {
        let mut b = StderrRingBuffer::default();
        let chunk = vec![b'x'; 10_000];
        for _ in 0..10 {
            b.push(&chunk);
        }
        b.push(b"END");
        assert_eq!(b.len(), STDERR_CAPACITY);
        let tail = b.tail_utf8(STDERR_TAIL_BYTES);
        assert_eq!(tail.len(), STDERR_TAIL_BYTES);
        assert!(tail.ends_with("xxxEND"));
    }

    #[test]
    fn tail_drops_partial_char() {
        let mut b = StderrRingBuffer::with_capacity(64);
        b.push("é".repeat(10).as_bytes()); // 20 bytes
        let tail = b.tail_utf8(5);
        assert!(!tail.contains('\u{FFFD}'));
        assert_eq!(tail, "éé");
    }

    #[test]
    fn invalid_utf8_is_lossy() {
        let mut b = StderrRingBuffer::default();
        b.push(&[b'a', 0xFF, b'b']);
        assert_eq!(b.tail_utf8(10), "a\u{FFFD}b");
    }
}
