//! MarketDataKit: offline analytics over user-supplied or synthetic records.
pub mod book;
pub mod compute;
pub mod diff_book;
pub mod funding;
pub mod liquidations;
pub mod metrics;
pub mod options;
pub mod timeframe;
pub mod types;
pub mod volatility;

#[cfg(feature = "postgres")]
pub mod gold;
#[cfg(feature = "postgres")]
pub mod platinum;
#[cfg(feature = "postgres")]
pub mod silver;

#[cfg(feature = "fixture-http")]
pub mod http_local;
pub mod venue_formats;
