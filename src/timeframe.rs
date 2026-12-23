//! UTC bucket and time-frame helpers for historical market events.
use chrono::{TimeZone, Utc};
pub fn ms_to_utc(ms: i64) -> chrono::DateTime<Utc> {
    Utc.timestamp_millis_opt(ms)
        .single()
        .unwrap_or_else(|| Utc.timestamp_opt(0, 0).single().unwrap())
}

pub fn floor_minute_ms(ms: i64) -> i64 {
    ms.saturating_sub(ms.rem_euclid(60_000))
}

/// Floor to 5-minute bar open (exchange candle start).
pub fn floor_5m_ms(ms: i64) -> i64 {
    ms.saturating_sub(ms.rem_euclid(300_000))
}

pub const TF_5M_MS: i64 = 300_000;

/// Gold / feature timeframes rolled up from silver 5m.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Timeframe {
    M5,
    M15,
    H1,
    H4,
    D1,
}

impl Timeframe {
    pub const ALL: [Timeframe; 5] = [
        Timeframe::M5,
        Timeframe::M15,
        Timeframe::H1,
        Timeframe::H4,
        Timeframe::D1,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::M5 => "5m",
            Self::M15 => "15m",
            Self::H1 => "1h",
            Self::H4 => "4h",
            Self::D1 => "1d",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "5m" => Some(Self::M5),
            "15m" => Some(Self::M15),
            "1h" => Some(Self::H1),
            "4h" => Some(Self::H4),
            "1d" => Some(Self::D1),
            _ => None,
        }
    }

    pub fn duration_ms(self) -> i64 {
        match self {
            Self::M5 => 300_000,
            Self::M15 => 900_000,
            Self::H1 => 3_600_000,
            Self::H4 => 14_400_000,
            Self::D1 => 86_400_000,
        }
    }

    /// Expected number of 5m base bars in a complete bucket.
    pub fn expected_base_bars(self) -> i64 {
        self.duration_ms() / TF_5M_MS
    }
}

/// Floor timestamp (ms) to timeframe bar open (UTC for 1d).
pub fn floor_tf_ms(ms: i64, tf: Timeframe) -> i64 {
    let step = tf.duration_ms();
    ms.saturating_sub(ms.rem_euclid(step))
}
