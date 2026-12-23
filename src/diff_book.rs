//! Binance USD-M diff-depth bootstrap.
//!
//! Buffer `@depth@100ms` events, pull a REST snapshot, drop events older than
//! `lastUpdateId`, apply the first event that straddles it, then require
//! `pu == previous u`. A break invalidates the book until the next snapshot.

#[derive(Clone, Debug)]
pub struct DiffEvent {
    pub first_id: i64,
    pub last_id: i64,
    pub prev_id: Option<i64>,
    pub bids: Vec<f64>,
    pub asks: Vec<f64>,
    pub ts_ms: i64,
}

#[derive(Clone, Debug)]
pub enum BookAction {
    NeedSnapshot,
    Snapshot {
        seq: i64,
        bids: Vec<f64>,
        asks: Vec<f64>,
        ts_ms: i64,
    },
    Delta {
        seq: i64,
        prev: i64,
        bids: Vec<f64>,
        asks: Vec<f64>,
        ts_ms: i64,
    },
    Gap {
        last: i64,
        got: i64,
    },
}

#[derive(Debug)]
pub struct DiffBook {
    synced: bool,
    last_u: i64,
    buffer: Vec<DiffEvent>,
    awaiting: bool,
    pending: Option<(i64, Vec<f64>, Vec<f64>, i64)>,
}

impl Default for DiffBook {
    fn default() -> Self {
        Self {
            synced: false,
            last_u: 0,
            buffer: Vec::new(),
            awaiting: false,
            pending: None,
        }
    }
}

impl DiffBook {
    pub fn invalidate(&mut self) {
        self.synced = false;
        self.last_u = 0;
        self.awaiting = false;
        self.pending = None;
    }

    pub fn push(&mut self, event: DiffEvent) -> Vec<BookAction> {
        if !self.synced {
            if self.buffer.len() < 4_000 {
                self.buffer.push(event);
            }
            if let Some((id, bids, asks, ts)) = self.pending.clone() {
                return self.on_snapshot(id, bids, asks, ts).unwrap_or_default();
            }
            if self.awaiting {
                return vec![];
            }
            self.awaiting = true;
            return vec![BookAction::NeedSnapshot];
        }
        let prev = event.prev_id.unwrap_or(0);
        if prev != self.last_u || event.last_id <= self.last_u {
            let got = event.last_id;
            let last = self.last_u;
            self.invalidate();
            self.buffer.push(event);
            self.awaiting = true;
            return vec![BookAction::Gap { last, got }, BookAction::NeedSnapshot];
        }
        self.last_u = event.last_id;
        vec![BookAction::Delta {
            seq: event.last_id,
            prev,
            bids: event.bids,
            asks: event.asks,
            ts_ms: event.ts_ms,
        }]
    }

    /// REST `/fapi/v1/depth` snapshot. Returns the snapshot plus any buffered
    /// diffs that can be applied immediately. `None` means the snapshot is
    /// already behind the buffer and must be fetched again.
    pub fn on_snapshot(
        &mut self,
        last_update_id: i64,
        bids: Vec<f64>,
        asks: Vec<f64>,
        ts_ms: i64,
    ) -> Option<Vec<BookAction>> {
        self.awaiting = false;
        if self
            .buffer
            .first()
            .is_some_and(|ev| ev.first_id > last_update_id)
        {
            self.buffer.clear();
            return None;
        }
        self.buffer.retain(|ev| ev.last_id >= last_update_id);
        let bridge = self
            .buffer
            .iter()
            .position(|ev| ev.first_id <= last_update_id && ev.last_id >= last_update_id);
        let Some(bridge) = bridge else {
            self.pending = Some((last_update_id, bids, asks, ts_ms));
            self.awaiting = true;
            return Some(vec![]);
        };
        self.pending = None;
        let mut pending: Vec<DiffEvent> = self.buffer.drain(bridge..).collect();
        self.synced = true;
        self.last_u = last_update_id;
        let mut out = vec![BookAction::Snapshot {
            seq: last_update_id,
            bids,
            asks,
            ts_ms,
        }];
        for event in pending.drain(..) {
            let prev = event.prev_id.unwrap_or(self.last_u);
            if event.last_id < self.last_u {
                continue;
            }
            if self.last_u != last_update_id && prev != self.last_u {
                let last = self.last_u;
                self.invalidate();
                let got = event.last_id;
                self.buffer.push(event);
                self.awaiting = true;
                out.push(BookAction::Gap { last, got });
                out.push(BookAction::NeedSnapshot);
                break;
            }
            // The bridging event overlaps the snapshot. Its `pu` is the id
            // before `lastUpdateId`, so continuity starts at this event's `u`.
            let prev_for_client = if self.last_u == last_update_id {
                last_update_id
            } else {
                prev
            };
            self.last_u = event.last_id;
            out.push(BookAction::Delta {
                seq: event.last_id,
                prev: prev_for_client,
                bids: event.bids,
                asks: event.asks,
                ts_ms: event.ts_ms,
            });
        }
        Some(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ev(first: i64, last: i64, prev: i64) -> DiffEvent {
        DiffEvent {
            first_id: first,
            last_id: last,
            prev_id: Some(prev),
            bids: vec![100.0, 1.0],
            asks: vec![101.0, 1.0],
            ts_ms: 1,
        }
    }

    #[test]
    fn snapshot_bridges_then_pu_must_match() {
        let mut book = DiffBook::default();
        assert!(matches!(
            book.push(ev(90, 100, 89))[0],
            BookAction::NeedSnapshot
        ));
        book.push(ev(101, 110, 100));
        book.push(ev(111, 120, 110));
        let actions = book
            .on_snapshot(105, vec![99.0, 2.0], vec![102.0, 2.0], 1)
            .unwrap();
        assert!(matches!(actions[0], BookAction::Snapshot { seq: 105, .. }));
        assert!(matches!(
            actions[1],
            BookAction::Delta {
                seq: 110,
                prev: 105,
                ..
            }
        ));
        assert!(matches!(
            actions[2],
            BookAction::Delta {
                seq: 120,
                prev: 110,
                ..
            }
        ));
        let next = book.push(ev(121, 130, 120));
        assert!(matches!(
            next[0],
            BookAction::Delta {
                seq: 130,
                prev: 120,
                ..
            }
        ));
        let gap = book.push(ev(140, 150, 139));
        assert!(matches!(
            gap[0],
            BookAction::Gap {
                last: 130,
                got: 150
            }
        ));
    }

    #[test]
    fn stale_snapshot_is_rejected() {
        let mut book = DiffBook::default();
        book.push(ev(200, 210, 199));
        assert!(book.on_snapshot(50, vec![], vec![], 1).is_none());
    }
}
