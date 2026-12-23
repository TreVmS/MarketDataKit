//! Order book integrity. A gap invalidates the book until a snapshot reseeds it.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BookState {
    Initializing,
    Healthy,
    GapDetected,
    Resyncing,
    Stale,
    Unavailable,
}

impl BookState {
    pub fn as_str(self) -> &'static str {
        match self {
            BookState::Initializing => "INITIALIZING",
            BookState::Healthy => "HEALTHY",
            BookState::GapDetected => "GAP_DETECTED",
            BookState::Resyncing => "RESYNCING",
            BookState::Stale => "STALE",
            BookState::Unavailable => "UNAVAILABLE",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GapReason {
    UpstreamSequenceGap,
    ExchangeReconnect,
    BufferOverflow,
    SourceReset,
    ChecksumFailure,
}

impl GapReason {
    pub fn as_str(self) -> &'static str {
        match self {
            GapReason::UpstreamSequenceGap => "upstream_sequence_gap",
            GapReason::ExchangeReconnect => "exchange_reconnect",
            GapReason::BufferOverflow => "buffer_overflow",
            GapReason::SourceReset => "source_reset",
            GapReason::ChecksumFailure => "checksum_failure",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Discontinuity {
    pub reason: GapReason,
    pub last_valid_sequence: i64,
    pub received_sequence: i64,
    pub book_state: BookState,
}

#[derive(Clone, Debug)]
pub struct BookMachine {
    pub state: BookState,
    pub last_sequence: Option<i64>,
    pub gaps: u64,
    pub duplicates: u64,
    pub resyncs: u64,
    pub snapshot_id: u64,
    pub last_exchange_ms: i64,
    pub last_local_sequence: u64,
}

impl Default for BookMachine {
    fn default() -> Self {
        Self {
            state: BookState::Initializing,
            last_sequence: None,
            gaps: 0,
            duplicates: 0,
            resyncs: 0,
            snapshot_id: 0,
            last_exchange_ms: 0,
            last_local_sequence: 0,
        }
    }
}

impl BookMachine {
    /// Set the expected previous id before a bridging diff that the venue
    /// does not number as `last_snapshot + 1` (Binance `U <= lastUpdateId <= u`).
    pub fn prime(&mut self, sequence: i64) {
        if sequence > 0 {
            self.last_sequence = Some(sequence);
            self.state = BookState::Healthy;
        }
    }

    /// Apply one exchange event.
    /// `sequence == 0` means the venue did not provide an id; the book stays usable
    /// but is not treated as sequence-validated.
    pub fn observe(
        &mut self,
        sequence: i64,
        prev_sequence: Option<i64>,
        is_snapshot: bool,
    ) -> Option<Discontinuity> {
        if sequence <= 0 {
            if is_snapshot && self.state != BookState::Healthy {
                self.state = BookState::Healthy;
                self.resyncs += 1;
                self.snapshot_id += 1;
            }
            return None;
        }
        if is_snapshot {
            self.last_sequence = Some(sequence);
            self.state = BookState::Healthy;
            self.resyncs += 1;
            self.snapshot_id += 1;
            return None;
        }
        let Some(last) = self.last_sequence else {
            if self.state == BookState::GapDetected || self.state == BookState::Resyncing {
                return Some(Discontinuity {
                    reason: GapReason::UpstreamSequenceGap,
                    last_valid_sequence: 0,
                    received_sequence: sequence,
                    book_state: BookState::GapDetected,
                });
            }
            self.last_sequence = Some(sequence);
            self.state = BookState::Healthy;
            return None;
        };
        if sequence == last {
            self.duplicates += 1;
            return None;
        }
        let contiguous = match prev_sequence {
            Some(prev) if prev != last => false,
            Some(_) => sequence > last,
            None => sequence == last + 1,
        };
        if !contiguous {
            return self.gap(last, sequence);
        }
        self.last_sequence = Some(sequence);
        self.state = BookState::Healthy;
        None
    }

    pub fn overflow(&mut self, sequence: i64) -> Discontinuity {
        let last = self.last_sequence.unwrap_or(0);
        self.gaps += 1;
        self.state = BookState::GapDetected;
        Discontinuity {
            reason: GapReason::BufferOverflow,
            last_valid_sequence: last,
            received_sequence: sequence,
            book_state: BookState::GapDetected,
        }
    }

    fn gap(&mut self, last: i64, received: i64) -> Option<Discontinuity> {
        self.gaps += 1;
        self.state = BookState::GapDetected;
        self.last_sequence = None;
        Some(Discontinuity {
            reason: GapReason::UpstreamSequenceGap,
            last_valid_sequence: last,
            received_sequence: received,
            book_state: BookState::GapDetected,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_then_contiguous_deltas_stay_healthy() {
        let mut book = BookMachine::default();
        assert!(book.observe(10, None, true).is_none());
        assert!(book.observe(11, Some(10), false).is_none());
        assert!(book.observe(12, None, false).is_none());
        assert_eq!(book.state, BookState::Healthy);
        assert_eq!(book.gaps, 0);
    }

    #[test]
    fn a_skipped_sequence_invalidates_until_reseed() {
        let mut book = BookMachine::default();
        book.observe(10, None, true);
        let gap = book.observe(13, None, false).expect("gap");
        assert_eq!(gap.reason, GapReason::UpstreamSequenceGap);
        assert_eq!(gap.last_valid_sequence, 10);
        assert_eq!(gap.received_sequence, 13);
        assert_eq!(book.state, BookState::GapDetected);
        assert!(book.observe(14, None, false).is_some());
        assert!(book.observe(20, None, true).is_none());
        assert_eq!(book.state, BookState::Healthy);
        assert!(book.observe(21, Some(20), false).is_none());
    }

    #[test]
    fn buffer_overflow_is_explicit() {
        let mut book = BookMachine::default();
        book.observe(5, None, true);
        let event = book.overflow(6);
        assert_eq!(event.reason, GapReason::BufferOverflow);
        assert_eq!(book.state, BookState::GapDetected);
    }
}
