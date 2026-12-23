use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

pub type ExchangeId = i16;
pub type SymbolId = i32;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Category {
    Linear,
    Inverse,
    Spot,
}

impl Category {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Linear => "linear",
            Self::Inverse => "inverse",
            Self::Spot => "spot",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "linear" => Some(Self::Linear),
            "inverse" => Some(Self::Inverse),
            "spot" => Some(Self::Spot),
            _ => None,
        }
    }
}

impl std::fmt::Display for Category {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum IngestSource {
    Ws,
    RestBackfill,
    RestRescue,
    RestLive,
}

impl IngestSource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ws => "ws",
            Self::RestBackfill => "rest_backfill",
            Self::RestRescue => "rest_rescue",
            Self::RestLive => "rest_live",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Instrument {
    pub category: Category,
    pub native_symbol: String,
    pub contract_type: String,
    pub base_coin: Option<String>,
    pub quote_coin: Option<String>,
    pub settle_coin: Option<String>,
    pub status: String,
    pub listed_at: Option<DateTime<Utc>>,
    /// Base-asset units per exchange size. OKX linear swaps are contracts (`ctVal`); 1 elsewhere.
    #[serde(default = "default_contract_size")]
    pub contract_size: f64,
    #[serde(default)]
    pub tick_size: Option<f64>,
}

fn default_contract_size() -> f64 {
    1.0
}

#[derive(Debug, Clone)]
pub struct SymbolRow {
    pub symbol_id: SymbolId,
    pub exchange_id: ExchangeId,
    pub exchange_code: String,
    pub category: Category,
    pub contract_type: String,
    pub native_symbol: String,
    pub status: String,
    pub listed_at: Option<DateTime<Utc>>,
    pub priority: i32,
    pub contract_size: f64,
    pub tick_size: Option<f64>,
}

#[derive(Debug, Clone)]
pub struct OhlcvBar {
    pub symbol_id: SymbolId,
    pub ts: DateTime<Utc>,
    pub open: f64,
    pub high: f64,
    pub low: f64,
    pub close: f64,
    pub volume: f64,
    pub turnover: f64,
    pub source: IngestSource,
}

#[derive(Debug, Clone)]
pub struct OiBar {
    pub symbol_id: SymbolId,
    pub ts: DateTime<Utc>,
    pub open_interest: f64,
    pub open_interest_value: Option<f64>,
    pub source: IngestSource,
}

#[derive(Debug, Clone)]
pub struct FundingBar {
    pub symbol_id: SymbolId,
    pub ts: DateTime<Utc>,
    pub funding_rate: f64,
    pub source: IngestSource,
}

/// Predicted / current funding rate sampled on 5m bars (between settlements).
#[derive(Debug, Clone)]
pub struct FundingPredBar {
    pub symbol_id: SymbolId,
    pub ts: DateTime<Utc>,
    pub funding_rate: f64,
    pub next_funding_time: Option<DateTime<Utc>>,
    pub source: IngestSource,
}

/// Mark / index sample on the 5m grid. `basis = mark_price - index_price`.
#[derive(Debug, Clone)]
pub struct BasisBar {
    pub symbol_id: SymbolId,
    pub ts: DateTime<Utc>,
    pub mark_price: f64,
    pub index_price: f64,
    pub basis: f64,
    pub source: IngestSource,
}

/// Per-bar trade imbalance (not cumulative). `delta = buy_qty - sell_qty`.
#[derive(Debug, Clone)]
pub struct CvdBar {
    pub symbol_id: SymbolId,
    pub ts: DateTime<Utc>,
    pub buy_qty: f64,
    pub sell_qty: f64,
    pub delta: f64,
    pub source: IngestSource,
}

/// Public trade tape. `side` is aggressor (taker) buy/sell.
#[derive(Debug, Clone)]
pub struct TradeTick {
    pub symbol_id: SymbolId,
    pub ts: DateTime<Utc>,
    pub trade_id: String,
    pub price: f64,
    pub quantity: f64,
    pub side: AggressorSide,
    pub source: IngestSource,
    /// `individual_execution`, `aggregate_trade`, or `native`.
    pub granularity: &'static str,
}

/// One WS order-book message. Packed `[price, qty, ...]` per side; qty=0 deletes.
#[derive(Debug, Clone)]
pub struct L2Tick {
    pub symbol_id: SymbolId,
    pub ts: DateTime<Utc>,
    pub seq: i64,
    pub prev_seq: Option<i64>,
    pub is_snapshot: bool,
    pub bids: Vec<f64>,
    pub asks: Vec<f64>,
    pub source: IngestSource,
}

/// Top-of-book quote. Emitted on BBO change only.
#[derive(Debug, Clone)]
pub struct QuoteTick {
    pub symbol_id: SymbolId,
    pub ts: DateTime<Utc>,
    pub last_price: Option<f64>,
    pub bid: f64,
    pub ask: f64,
    pub bid_qty: f64,
    pub ask_qty: f64,
    pub mid_price: f64,
    pub spread: f64,
    pub source: IngestSource,
}

/// Forced liquidation / ADL print.
#[derive(Debug, Clone)]
pub struct LiqTick {
    pub symbol_id: SymbolId,
    pub ts: DateTime<Utc>,
    pub side: AggressorSide,
    pub quantity: f64,
    pub price: f64,
    pub source: IngestSource,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AggressorSide {
    Buy,
    Sell,
}

impl AggressorSide {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Buy => "buy",
            Self::Sell => "sell",
        }
    }
}

#[derive(Debug, Clone)]
pub enum MarketEvent {
    Ohlcv(OhlcvBar),
    Oi(OiBar),
    Funding(FundingBar),
    FundingPred(FundingPredBar),
    Basis(BasisBar),
    Cvd(CvdBar),
}

/// High-frequency bronze ticks. Isolated from 5m `MarketEvent` so bar ingest is not blocked.
#[derive(Debug, Clone)]
pub enum TickEvent {
    Trade(TradeTick),
    /// Full top-of-book snapshot for the live book.
    L2(L2Tick),
    /// Raw add/delete levels. Qty 0 removes a price.
    L2Delta(L2Tick),
    /// One book frame per minute, for a multi-day heatmap.
    BookMinute(L2Tick),
    Quote(QuoteTick),
    Liq(LiqTick),
}

/// Silver dirty key emitted after bronze writes (stream, instrument, bar ts).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SilverDirtyKey {
    pub stream: String,
    pub instrument_id: i32,
    pub ts: DateTime<Utc>,
    pub reason: String,
}

impl SilverDirtyKey {
    pub fn new(
        stream: impl Into<String>,
        instrument_id: i32,
        ts: DateTime<Utc>,
        reason: impl Into<String>,
    ) -> Self {
        Self {
            stream: stream.into(),
            instrument_id,
            ts,
            reason: reason.into(),
        }
    }
}

/// Gold dirty key: stream + instrument + timeframe + bar open ts.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct GoldDirtyKey {
    pub stream: String,
    pub instrument_id: i32,
    pub timeframe: String,
    pub ts: DateTime<Utc>,
    pub reason: String,
}

impl GoldDirtyKey {
    pub fn new(
        stream: impl Into<String>,
        instrument_id: i32,
        timeframe: impl Into<String>,
        ts: DateTime<Utc>,
        reason: impl Into<String>,
    ) -> Self {
        Self {
            stream: stream.into(),
            instrument_id,
            timeframe: timeframe.into(),
            ts,
            reason: reason.into(),
        }
    }
}

/// Platinum dirty key: instrument + timeframe + bar open ts (all gold streams merged).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct PlatinumDirtyKey {
    pub instrument_id: i32,
    pub timeframe: String,
    pub ts: DateTime<Utc>,
    pub reason: String,
}

impl PlatinumDirtyKey {
    pub fn new(
        instrument_id: i32,
        timeframe: impl Into<String>,
        ts: DateTime<Utc>,
        reason: impl Into<String>,
    ) -> Self {
        Self {
            instrument_id,
            timeframe: timeframe.into(),
            ts,
            reason: reason.into(),
        }
    }

    pub fn from_gold(g: &GoldDirtyKey) -> Self {
        Self::new(g.instrument_id, g.timeframe.clone(), g.ts, g.reason.clone())
    }
}

/// Ultimate dirty key: instrument + timeframe + bar open ts (from platinum features).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct UltimateDirtyKey {
    pub instrument_id: i32,
    pub timeframe: String,
    pub ts: DateTime<Utc>,
    pub reason: String,
}

impl UltimateDirtyKey {
    pub fn new(
        instrument_id: i32,
        timeframe: impl Into<String>,
        ts: DateTime<Utc>,
        reason: impl Into<String>,
    ) -> Self {
        Self {
            instrument_id,
            timeframe: timeframe.into(),
            ts,
            reason: reason.into(),
        }
    }

    pub fn from_platinum(p: &PlatinumDirtyKey) -> Self {
        Self::new(p.instrument_id, p.timeframe.clone(), p.ts, p.reason.clone())
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct TickerSnapshot {
    pub open_interest: Option<f64>,
    pub open_interest_value: Option<f64>,
    pub funding_rate: Option<f64>,
    pub next_funding_time_ms: Option<i64>,
    pub mark_price: Option<f64>,
    pub index_price: Option<f64>,
    pub updated_ms: i64,
}

impl BasisBar {
    pub fn from_prices(
        symbol_id: SymbolId,
        ts: DateTime<Utc>,
        mark_price: f64,
        index_price: f64,
        source: IngestSource,
    ) -> Option<Self> {
        if !(mark_price.is_finite() && index_price.is_finite()) {
            return None;
        }
        if mark_price <= 0.0 || index_price <= 0.0 {
            return None;
        }
        Some(Self {
            symbol_id,
            ts,
            mark_price,
            index_price,
            basis: mark_price - index_price,
            source,
        })
    }
}
