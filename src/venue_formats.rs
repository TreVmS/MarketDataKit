//! Offline decoders adapted from the corresponding venue-facing source routines.
//! Only caller-supplied payloads are interpreted. No REST request or subscription is made.
use crate::diff_book::DiffEvent;
use crate::types::SymbolId;
use serde::Serialize;
use serde_json::Value;
use std::collections::HashMap;
#[derive(Clone, Debug, Serialize)]
pub struct CandleRow {
    pub ts_ms: i64,
    pub open: f64,
    pub high: f64,
    pub low: f64,
    pub close: f64,
    pub volume: f64,
    pub turnover: f64,
}
#[derive(Debug, Serialize)]
pub struct DecodeReport {
    pub rows: Vec<CandleRow>,
    pub rejected: usize,
}
fn number(value: Option<&Value>) -> Option<f64> {
    let x = value?;
    x.as_f64()
        .or_else(|| x.as_str()?.parse::<f64>().ok())
        .filter(|v| v.is_finite())
}
fn binance_rows(list: Vec<Value>) -> Vec<(i64, f64, f64, f64, f64, f64, f64)> {
    list.into_iter()
        .filter_map(|row| {
            let arr = row.as_array()?;
            if arr.len() < 8 {
                return None;
            }
            Some((
                arr[0].as_i64()?,
                arr[1].as_str()?.parse().ok()?,
                arr[2].as_str()?.parse().ok()?,
                arr[3].as_str()?.parse().ok()?,
                arr[4].as_str()?.parse().ok()?,
                arr[5].as_str()?.parse().ok()?,
                arr.get(7)?.as_str()?.parse().ok()?,
            ))
        })
        .collect()
}

fn bybit_rows(list: Vec<Vec<String>>) -> Vec<(i64, f64, f64, f64, f64, f64, f64)> {
    list.into_iter()
        .filter_map(|row| {
            if row.len() < 7 {
                return None;
            }
            Some((
                row[0].parse().ok()?,
                row[1].parse().ok()?,
                row[2].parse().ok()?,
                row[3].parse().ok()?,
                row[4].parse().ok()?,
                row[5].parse().ok()?,
                row[6].parse().ok()?,
            ))
        })
        .collect()
}

fn okx_rows(list: Vec<Value>) -> Vec<(i64, f64, f64, f64, f64, f64, f64)> {
    list.into_iter()
        .filter_map(|row| {
            let arr = row.as_array()?;
            if arr.len() < 8 || arr.get(8).is_some_and(|v| v.as_str() != Some("1")) {
                return None;
            }
            // [ts,o,h,l,c,vol,volCcy,volCcyQuote,confirm]
            // A missing quote notional is unknown, not zero or a base-currency volume.
            let turnover = arr
                .get(7)
                .and_then(|x| x.as_str())
                .and_then(|s| s.parse().ok())?;
            Some((
                arr[0].as_str()?.parse().ok()?,
                arr[1].as_str()?.parse().ok()?,
                arr[2].as_str()?.parse().ok()?,
                arr[3].as_str()?.parse().ok()?,
                arr[4].as_str()?.parse().ok()?,
                arr[5].as_str()?.parse().ok()?,
                turnover,
            ))
        })
        .collect()
}

/// OKX rubik OI history row: `[ts, oi_contracts, oiCcy_coins, oiUsd]`.
/// Returns `(ts_ms, coins, usdt_notional)`. Prefer oiCcy; never treat contracts as coins.
pub fn okx_open_interest(row: &Value) -> Option<(i64, f64, Option<f64>)> {
    let cell = |i: usize| {
        row.get(i).and_then(|x| {
            x.as_str()
                .and_then(|s| s.parse().ok())
                .or_else(|| x.as_f64())
                .or_else(|| x.as_i64().map(|n| n as f64))
        })
    };
    let stamp = row.get(0)?;
    let ts = stamp
        .as_i64()
        .or_else(|| stamp.as_str()?.parse::<i64>().ok())?;
    let coins = cell(2).filter(|v| v.is_finite() && *v > 0.0)?;
    let usd = cell(3).filter(|v| v.is_finite() && *v > 0.0);
    Some((ts, coins, usd))
}

pub fn pack_levels(arr: Option<&Value>, max_levels: usize) -> Vec<f64> {
    let Some(a) = arr.and_then(|v| v.as_array()) else {
        return Vec::new();
    };
    let n = max_levels.max(1).min(a.len());
    let mut out = Vec::with_capacity(n * 2);
    for lvl in a.iter().take(n) {
        let Some(pq) = lvl.as_array() else {
            continue;
        };
        if pq.len() < 2 {
            continue;
        }
        let Some(price) = number(pq.first()) else {
            continue;
        };
        let Some(qty) = number(pq.get(1)) else {
            continue;
        };
        if price.is_finite() && price > 0.0 && qty.is_finite() && qty >= 0.0 {
            out.push(price);
            out.push(qty);
        }
    }
    out
}

pub fn binance_depth(
    text: &str,
    sym_map: &HashMap<String, SymbolId>,
) -> Option<(SymbolId, DiffEvent)> {
    let v: Value = serde_json::from_str(text).ok()?;
    let data = v.get("data").unwrap_or(&v);
    if data.get("e").and_then(|e| e.as_str()) != Some("depthUpdate") {
        return None;
    }
    let symbol = data.get("s").and_then(|s| s.as_str())?.to_uppercase();
    let sid = *sym_map.get(&symbol)?;
    let first_id = data.get("U").and_then(|x| x.as_i64())?;
    let last_id = data.get("u").and_then(|x| x.as_i64())?;
    Some((
        sid,
        DiffEvent {
            first_id,
            last_id,
            prev_id: data.get("pu").and_then(|x| x.as_i64()),
            bids: pack_levels(data.get("b"), 2_000),
            asks: pack_levels(data.get("a"), 2_000),
            ts_ms: data.get("E").and_then(|t| t.as_i64())?,
        },
    ))
}

/// Returns the rows in their source order. No fabricated turnover, deduplication, or sorting.
pub fn decode_candles(venue: &str, payload: Value) -> Result<DecodeReport, &'static str> {
    let (levels, format) = match venue {
        "binance" => (payload, 0),
        "bybit" if payload.get("retCode").and_then(Value::as_i64) == Some(0) => (
            payload
                .pointer("/result/list")
                .cloned()
                .ok_or("missing result.list")?,
            1,
        ),
        "okx" if payload.get("code").and_then(Value::as_str) == Some("0") => {
            (payload.get("data").cloned().ok_or("missing data")?, 2)
        }
        "bybit" | "okx" => return Err("expected a successful venue envelope"),
        _ => return Err("supported venues: binance, bybit, okx"),
    };
    let cells = match levels {
        Value::Array(v) => v,
        _ => return Err("expected an array of rows"),
    };
    let n = cells.len();
    if n > 5000 {
        return Err("at most 5000 rows");
    }
    let decoded = match format {
        0 => binance_rows(cells),
        1 => bybit_rows(
            cells
                .into_iter()
                .filter_map(|r| serde_json::from_value(r).ok())
                .collect(),
        ),
        _ => okx_rows(cells),
    };
    let rows: Vec<_> = decoded
        .into_iter()
        .filter_map(|(ts_ms, open, high, low, close, volume, turnover)| {
            if ![open, high, low, close, volume, turnover]
                .iter()
                .all(|v| v.is_finite())
                || ts_ms.rem_euclid(300000) != 0
                || low <= 0.
                || low > open.min(close)
                || high < open.max(close)
                || volume < 0.
                || turnover < 0.
            {
                return None;
            }
            Some(CandleRow {
                ts_ms,
                open,
                high,
                low,
                close,
                volume,
                turnover,
            })
        })
        .collect();
    Ok(DecodeReport {
        rejected: n - rows.len(),
        rows,
    })
}
