//! Exposure and smile functions over an option chain snapshot.
//! These are not stored. The chain rows are the source of truth.

use chrono::Datelike;
use serde_json::{json, Value};

fn f64_of(v: &Value, key: &str) -> Option<f64> {
    v.get(key).and_then(|x| x.as_f64())
}

fn side_sign(row: &Value) -> f64 {
    if row.get("option_type").and_then(|v| v.as_str()) == Some("put") {
        -1.0
    } else {
        1.0
    }
}

pub fn dispatch(metric: &str, rows: &[Value]) -> Value {
    match metric {
        "gex" => exposure(rows, "gex"),
        "dex" => exposure(rows, "dex"),
        "vega" => exposure(rows, "vega"),
        "theta" => exposure(rows, "theta"),
        "vanna" | "charm" => unsupported_greek(rows, metric),
        "gex_profile" => profile(rows),
        "iv_smile" => smile(rows),
        "term_structure" => term(rows),
        _ => {
            json!({ "error": "unknown options metric", "known": ["gex", "dex", "vega", "theta", "vanna", "charm", "gex_profile", "iv_smile", "term_structure"] })
        }
    }
}

fn exposure(rows: &[Value], metric: &str) -> Value {
    let mut spot = 0.0;
    let mut by_strike = std::collections::BTreeMap::<i64, (f64, f64, f64)>::new();
    let mut by_expiry = std::collections::BTreeMap::<String, (f64, f64, f64)>::new();
    let mut total = 0.0;
    let mut calls = 0.0;
    let mut puts = 0.0;
    let mut used = 0usize;
    let mut skipped = 0usize;
    for row in rows {
        let strike = f64_of(row, "strike");
        let oi = f64_of(row, "open_interest");
        let und = f64_of(row, "underlying_price");
        if let Some(u) = und {
            spot = u;
        }
        let (Some(strike), Some(oi)) = (strike, oi) else {
            skipped += 1;
            continue;
        };
        let mult = 1.0; // OI is already normalized to base quantity.
        let greek_key = match metric {
            "gex" => "gamma",
            "dex" => "delta",
            "vega" => "vega",
            "theta" => "theta",
            _ => unreachable!(),
        };
        let Some(greek) = f64_of(row, greek_key) else {
            skipped += 1;
            continue;
        };
        let value = match metric {
            "gex" => side_sign(row) * greek * oi * mult * spot * spot * 0.01,
            "dex" => greek * oi * mult * spot,
            "vega" | "theta" => greek * oi * mult,
            _ => 0.0,
        };
        let key = (strike * 100.0).round() as i64;
        let entry = by_strike.entry(key).or_default();
        entry.0 += value;
        let kind = row.get("option_type").and_then(Value::as_str).unwrap_or("");
        if kind == "call" {
            entry.1 += value;
        } else if kind == "put" {
            entry.2 += value;
        }
        let expiry = row
            .get("expiry")
            .or_else(|| row.get("expiry_label"))
            .and_then(Value::as_str)
            .unwrap_or("unknown")
            .to_string();
        let entry = by_expiry.entry(expiry).or_default();
        entry.0 += value;
        if kind == "call" {
            entry.1 += value;
        } else if kind == "put" {
            entry.2 += value;
        }
        total += value;
        if kind == "call" {
            calls += value;
        } else if kind == "put" {
            puts += value;
        }
        used += 1;
    }
    let strike_rows: Vec<Value> = by_strike
        .into_iter()
        .map(|(k, (value, call, put))| json!({ "strike": k as f64 / 100.0, "value": value, "calls": call, "puts": put }))
        .collect();
    let expiry_rows: Vec<Value> = by_expiry
        .into_iter()
        .map(|(expiry, (value, call, put))| json!({ "expiry": expiry, "value": value, "calls": call, "puts": put }))
        .collect();
    json!({
        "metric": metric, "spot": spot, "total": total, "calls": calls, "puts": puts,
        "by_strike": strike_rows, "by_expiry": expiry_rows,
        "contracts_used": used, "contracts_skipped": skipped,
        "assumptions": {
            "contract_multiplier": "1: option OI is base quantity; lot size is not applied twice",
            "gex_scale": if metric == "gex" { json!("gamma × OI × multiplier × spot² × 1%") } else { Value::Null },
            "gex_sign": if metric == "gex" { json!("call positive, put negative; a model convention, not dealer positioning fact") } else { Value::Null },
            "greek_units": "upstream Greek per base unit multiplied by base-quantity OI"
        }
    })
}

fn unsupported_greek(rows: &[Value], metric: &str) -> Value {
    let input_key = metric;
    let available = rows
        .iter()
        .filter(|row| f64_of(row, input_key).is_some())
        .count();
    json!({
        "metric": metric,
        "status": "unavailable",
        "value": null,
        "contracts_used": available,
        "contracts_skipped": rows.len().saturating_sub(available),
        "reason": format!("The current Deribit public ticker does not provide {metric}; no synthetic value is inferred."),
        "assumptions": { "source": "upstream exchange Greek required" }
    })
}

fn profile(rows: &[Value]) -> Value {
    let base = exposure(rows, "gex");
    let spot = base.get("spot").and_then(|v| v.as_f64()).unwrap_or(0.0);
    let strikes = base
        .get("by_strike")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let mut curve = Vec::new();
    if spot > 0.0 {
        for step in -20..=20 {
            let shock = spot * (1.0 + step as f64 * 0.01);
            let mut total = 0.0;
            for row in rows {
                let Some(g) = f64_of(row, "gamma") else {
                    continue;
                };
                let Some(oi) = f64_of(row, "open_interest") else {
                    continue;
                };
                let mult = 1.0; // OI is already normalized to base quantity.
                total += side_sign(row) * g * oi * mult * shock * shock * 0.01;
            }
            curve.push(json!({ "spot": shock, "gex": total }));
        }
    }
    json!({ "spot": spot, "by_strike": strikes, "profile": curve, "assumptions": base.get("assumptions") })
}

fn smile(rows: &[Value]) -> Value {
    let expiry = rows
        .iter()
        .filter_map(|r| {
            r.get("expiry")
                .and_then(|v| v.as_str())
                .or_else(|| r.get("expiry_label").and_then(|v| v.as_str()))
        })
        .min_by_key(|label| expiry_sort_key(label))
        .map(str::to_string);
    let mut points = Vec::new();
    for row in rows {
        let label = row
            .get("expiry")
            .and_then(|v| v.as_str())
            .or_else(|| row.get("expiry_label").and_then(|v| v.as_str()));
        if expiry
            .as_deref()
            .is_some_and(|selected| label != Some(selected))
        {
            continue;
        }
        let Some(strike) = f64_of(row, "strike") else {
            continue;
        };
        let Some(iv) = f64_of(row, "mark_iv") else {
            continue;
        };
        points.push(
            json!({ "strike": strike, "mark_iv": iv, "option_type": row.get("option_type") }),
        );
    }
    points.sort_by(|a, b| {
        f64_of(a, "strike")
            .partial_cmp(&f64_of(b, "strike"))
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    json!({ "expiry": expiry, "data": points })
}

fn term(rows: &[Value]) -> Value {
    let mut best: std::collections::BTreeMap<String, (f64, f64)> =
        std::collections::BTreeMap::new();
    let spot = rows
        .iter()
        .filter_map(|r| f64_of(r, "underlying_price"))
        .next()
        .unwrap_or(0.0);
    for row in rows {
        let Some(expiry) = row
            .get("expiry")
            .and_then(|v| v.as_str())
            .or_else(|| row.get("expiry_label").and_then(|v| v.as_str()))
        else {
            continue;
        };
        let Some(strike) = f64_of(row, "strike") else {
            continue;
        };
        let Some(iv) = f64_of(row, "mark_iv") else {
            continue;
        };
        let dist = (strike - spot).abs();
        let slot = best.entry(expiry.to_string()).or_insert((f64::MAX, 0.0));
        if dist < slot.0 {
            *slot = (dist, iv);
        }
    }
    let mut data: Vec<Value> = best
        .into_iter()
        .map(|(expiry, (_, iv))| json!({ "expiry": expiry, "atm_iv": iv }))
        .collect();
    data.sort_by(|left, right| {
        let left = left.get("expiry").and_then(Value::as_str).unwrap_or("");
        let right = right.get("expiry").and_then(Value::as_str).unwrap_or("");
        expiry_sort_key(left).cmp(&expiry_sort_key(right))
    });
    json!({ "spot": spot, "data": data })
}

fn expiry_sort_key(label: &str) -> (i64, String) {
    let rank = chrono::NaiveDate::parse_from_str(&label.to_ascii_uppercase(), "%d%b%y")
        .or_else(|_| chrono::NaiveDate::parse_from_str(label, "%Y-%m-%d"))
        .map(|date| date.num_days_from_ce() as i64)
        .unwrap_or(i64::MAX);
    (rank, label.to_ascii_uppercase())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gex_and_dex_apply_documented_sign_conventions() {
        let rows = vec![
            json!({
                "option_type": "call", "strike": 100.0, "expiry": "27SEP30",
                "gamma": 0.02, "delta": 0.5, "open_interest": 10.0,
                "contract_size": 1.0, "underlying_price": 100.0
            }),
            json!({
                "option_type": "put", "strike": 100.0, "expiry": "27SEP30",
                "gamma": 0.02, "delta": -0.5, "open_interest": 10.0,
                "contract_size": 1.0, "underlying_price": 100.0
            }),
        ];
        let gex = dispatch("gex", &rows);
        assert_eq!(gex["calls"], 20.0);
        assert_eq!(gex["puts"], -20.0);
        assert_eq!(gex["total"], 0.0);
        let dex = dispatch("dex", &rows);
        assert_eq!(dex["calls"], 500.0);
        assert_eq!(dex["puts"], -500.0);
        assert_eq!(dex["total"], 0.0);
        assert_eq!(dex["contracts_used"], 2);
    }

    #[test]
    fn unsupported_exchange_greeks_are_reported_without_estimates() {
        let rows = vec![json!({ "option_type": "call", "open_interest": 10.0 })];
        let result = dispatch("vanna", &rows);
        assert_eq!(result["status"], "unavailable");
        assert!(result["value"].is_null());
        assert_eq!(result["contracts_skipped"], 1);
    }

    #[test]
    fn smile_and_term_structure_use_chronological_expiry_order() {
        let rows = vec![
            json!({"expiry":"29SEP26", "strike":100.0, "mark_iv":0.5, "underlying_price":100.0}),
            json!({"expiry":"27SEP26", "strike":100.0, "mark_iv":0.4, "underlying_price":100.0}),
        ];
        assert_eq!(dispatch("iv_smile", &rows)["expiry"], "27SEP26");
        let term = dispatch("term_structure", &rows);
        assert_eq!(term["data"][0]["expiry"], "27SEP26");
        assert_eq!(term["data"][1]["expiry"], "29SEP26");
    }
}
