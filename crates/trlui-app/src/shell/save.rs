//! Keeps a debounced writer in order.

/// Orders file writes so a stale snapshot never overwrites a newer one.
#[derive(Default)]
pub struct SaveSequencer {
    issued: u64,
    last_written: u64,
}

impl SaveSequencer {
    pub fn next(&mut self) -> u64 {
        self.issued += 1;
        self.issued
    }

    pub fn should_write(&mut self, generation: u64) -> bool {
        if generation > self.last_written {
            self.last_written = generation;
            true
        } else {
            false
        }
    }
}

