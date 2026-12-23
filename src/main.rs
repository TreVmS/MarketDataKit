use chrono::{DateTime, Utc};
use marketdatakit::{
    book::BookMachine,
    compute::{self, Candle},
    metrics::{compute_features, BarRow},
    options,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::io::Read;

const HELP: &str = "MarketDataKit (offline)\n  marketdatakit demo\n  marketdatakit catalog\n  marketdatakit analyze FILE.json\n  marketdatakit normalize VENUE FILE.json\nInputs are local, ordered 5-minute candles. No accounts, API keys, or network.";
const MAX_BYTES: usize = 2 * 1024 * 1024;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    ts_ms: i64,
    open: f64,
    high: f64,
    low: f64,
    close: f64,
    volume: f64,
    turnover: f64,
}

fn load(rows: Vec<Input>) -> Result<Vec<Candle>, String> {
    if rows.is_empty() || rows.len() > 5_000 {
        return Err("expected 1..=5000 candles".into());
    }
    let mut prev = None;
    rows.into_iter()
        .enumerate()
        .map(|(i, r)| {
            let err = |why: &str| format!("row {}: {}", i + 1, why);
            if r.ts_ms.rem_euclid(300_000) != 0 || prev.is_some_and(|p| r.ts_ms <= p) {
                return Err(err(
                    "timestamps must strictly increase on the UTC 5-minute grid",
                ));
            }
            let ts = DateTime::<Utc>::from_timestamp_millis(r.ts_ms)
                .ok_or_else(|| err("invalid timestamp"))?;
            if ![r.open, r.high, r.low, r.close, r.volume, r.turnover]
                .into_iter()
                .all(f64::is_finite)
                || r.low <= 0.0
                || r.low > r.open.min(r.close)
                || r.high < r.open.max(r.close)
                || r.volume < 0.0
                || r.turnover < 0.0
            {
                return Err(err("invalid OHLC range, volume, or turnover"));
            }
            prev = Some(r.ts_ms);
            Ok(Candle {
                ts,
                open: r.open,
                high: r.high,
                low: r.low,
                close: r.close,
                volume: r.volume,
                turnover: r.turnover,
                buy_qty: None,
                sell_qty: None,
                mark_price: None,
                index_price: None,
            })
        })
        .collect()
}
fn synthetic() -> Vec<Input> {
    let mut last = 100.0;
    (0..144)
        .map(|i| {
            let close = 100.0 + (i as f64) * 0.045 + ((i % 13) as f64 - 6.0) * 0.22;
            let open = last;
            last = close;
            let volume = 10.0 + (i % 7) as f64;
            Input {
                ts_ms: 946857600000 + i * 300000,
                open,
                high: open.max(close) + 0.4,
                low: open.min(close) - 0.4,
                close,
                volume,
                turnover: volume * close,
            }
        })
        .collect()
}
fn summary(rows: Vec<Input>, kind: &str) -> Result<Value, String> {
    let bars = load(rows)?;
    let start = bars
        .windows(2)
        .rposition(|w| w[1].ts.timestamp() - w[0].ts.timestamp() != 300)
        .map_or(0, |i| i + 1);
    let segment = &bars[start..];
    let fields = segment
        .iter()
        .map(|c| BarRow::market(c.ts, c.open, c.high, c.low, c.close, c.volume, c.turnover))
        .collect::<Vec<_>>();
    let f = compute_features(&fields);
    let metric = |n: &str, p: Value| {
        compute::execute(n, segment, &p)
            .ok()
            .and_then(|points| points.last().map(|x| x.value))
    };
    let gaps = bars
        .windows(2)
        .filter(|w| w[1].ts.timestamp() - w[0].ts.timestamp() != 300)
        .count();
    Ok(
        json!({"input":kind,"rows":bars.len(),"gap_intervals":gaps,"last_contiguous_rows":segment.len(),"first_utc":bars[0].ts,"last_utc":bars.last().unwrap().ts,
        "features_ready":f.n_ready,"feature_slots":f.n_total,"last":{"close":bars.last().unwrap().close,"sma_3":metric("sma",json!({"period":3})),"rsi_14":metric("rsi",json!({"period":14}))},"features":f.features}),
    )
}
fn demo() -> Result<Value, String> {
    let mut book = BookMachine::default();
    book.observe(10, None, true);
    book.observe(11, Some(10), false);
    book.observe(11, Some(10), false);
    let detected = book.observe(14, Some(13), false).is_some();
    book.observe(20, None, true);
    let chain = vec![
        json!({"expiry":"27SEP30","strike":100.0,"mark_iv":0.5,"underlying_price":100.0}),
        json!({"expiry":"28SEP30","strike":100.0,"mark_iv":0.4,"underlying_price":100.0}),
    ];
    Ok(
        json!({"source":"synthetic; not exchange prices","candles":summary(synthetic(),"synthetic")?,
        "book":{"duplicate_count":book.duplicates,"gap_detected":detected,"snapshots":book.snapshot_id,"last_sequence":book.last_sequence},
        "option_term_structure":options::dispatch("term_structure",&chain)}),
    )
}
fn run() -> Result<Option<Value>, String> {
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    match args.as_slice() {
        [] => demo().map(Some),
        [s] if s == "demo" => demo().map(Some),
        [s] if s == "catalog" => Ok(Some(compute::catalog())),
        [s] if s == "--help" || s == "-h" => {
            println!("{HELP}");
            Ok(None)
        }
        [s, venue, f] if s == "normalize" => {
            let input = std::fs::File::open(f).map_err(|e| format!("input file: {e}"))?;
            let mut buf = Vec::new();
            input
                .take(MAX_BYTES as u64 + 1)
                .read_to_end(&mut buf)
                .map_err(|e| e.to_string())?;
            if buf.len() > MAX_BYTES {
                return Err("input exceeds 2 MiB".into());
            }
            let raw = serde_json::from_slice::<Value>(&buf)
                .map_err(|e| format!("invalid venue JSON: {e}"))?;
            let result = marketdatakit::venue_formats::decode_candles(venue, raw)
                .map_err(|e| e.to_string())?;
            Ok(Some(
                serde_json::to_value(result).map_err(|e| e.to_string())?,
            ))
        }
        [s, f] if s == "analyze" => {
            let file = std::fs::File::open(f).map_err(|e| format!("input file: {e}"))?;
            let mut buf = Vec::new();
            file.take(MAX_BYTES as u64 + 1)
                .read_to_end(&mut buf)
                .map_err(|e| e.to_string())?;
            if buf.len() > MAX_BYTES {
                return Err("input exceeds 2 MiB".into());
            }
            let input = serde_json::from_slice::<Vec<Input>>(&buf)
                .map_err(|e| format!("invalid candle JSON: {e}"))?;
            summary(input, "local file").map(Some)
        }
        _ => Err(HELP.into()),
    }
}
fn main() {
    match run() {
        Ok(Some(v)) => println!("{}", serde_json::to_string_pretty(&v).unwrap()),
        Ok(None) => (),
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(2)
        }
    }
}
