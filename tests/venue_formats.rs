use marketdatakit::venue_formats::*;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::process::Command;

fn check(venue: &str, v: Value) {
    let d = decode_candles(venue, v).unwrap();
    assert_eq!(d.rejected, 0);
    assert_eq!(d.rows.len(), 1);
    let x = &d.rows[0];
    assert_eq!(
        (x.ts_ms, x.open, x.high, x.low, x.close, x.volume, x.turnover),
        (946857600000_i64, 10., 12., 9., 11., 2., 22.)
    );
}
#[test]
fn binance_wire_uses_quote_volume_not_end_time() {
    check(
        "binance",
        json!([[
            946857600000_i64,
            "10",
            "12",
            "9",
            "11",
            "2",
            946857899999_i64,
            "22"
        ]]),
    )
}
#[test]
fn bybit_wire_requires_success_and_numeric_strings() {
    check(
        "bybit",
        json!({"retCode":0,"result":{"list":[["946857600000","10","12","9","11","2","22"]]}}),
    );
    assert!(decode_candles("bybit", json!({"retCode":1,"result":{"list":[]}})).is_err())
}
#[test]
fn okx_wire_prefers_explicit_quote_amount() {
    check(
        "okx",
        json!({"code":"0","data":[["946857600000","10","12","9","11","2","999","22","1"]]}),
    );
}
#[test]
fn missing_notional_unfinalized_bars_and_bad_values_are_counted() {
    let a = decode_candles(
        "binance",
        json!([[
            946857600000_i64,
            "10",
            "12",
            "9",
            "11",
            "2",
            946857899999_i64
        ]]),
    )
    .unwrap();
    assert_eq!((a.rows.len(), a.rejected), (0, 1));
    let b=decode_candles("okx",json!({"code":"0","data":[["946857600000","10","12","9","11","2","999","22","0"],["946857600000","10","12","9","11","2","999"],["946857600000","10","8","9","11","2","999","22","1"]]})).unwrap();
    assert_eq!((b.rows.len(), b.rejected), (0, 3));
}
#[test]
fn native_order_is_preserved_and_input_is_not_silently_sorted() {
    let d=decode_candles("bybit",json!({"retCode":0,"result":{"list":[["946857900000","10","12","9","11","2","22"],["946857600000","10","12","9","11","2","22"]]}})).unwrap();
    assert!(d.rows[0].ts_ms > d.rows[1].ts_ms);
}
#[test]
fn okx_oi_distinguishes_contracts_coins_and_optional_quote_value() {
    let t = okx_open_interest(&json!(["946857600000", "999", "2.5", "50"])).unwrap();
    assert_eq!(t, (946857600000_i64, 2.5, Some(50.)));
    let t = okx_open_interest(&json!([946857600000_i64, 999, 2.5, null])).unwrap();
    assert_eq!(t.2, None);
    assert!(okx_open_interest(&json!([946857600000_i64, 999, null, "50"])).is_none());
}
#[test]
fn native_depth_preserves_real_zero_size_but_skips_malformed_levels() {
    let symbols = HashMap::from([("SIMUNIT".to_owned(), 7)]);
    let v = json!({"data":{"e":"depthUpdate","s":"SIMUNIT","E":946857600000_i64,"U":51,"u":52,"pu":50,"b":[["10","0"],["8","bad"]],"a":[["12","4"]]}});
    let (id, e) = binance_depth(&v.to_string(), &symbols).unwrap();
    assert_eq!(id, 7);
    assert_eq!((e.first_id, e.last_id, e.prev_id), (51, 52, Some(50)));
    assert_eq!(e.bids, vec![10., 0.]);
    assert_eq!(e.asks, vec![12., 4.]);
    assert!(binance_depth(&v.to_string(), &HashMap::new()).is_none());
}
#[test]
fn normalize_cli_uses_only_the_named_local_fixture() {
    let f = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/synthetic-bybit.json");
    let o = Command::new(env!("CARGO_BIN_EXE_marketdatakit"))
        .args(["normalize", "bybit"])
        .arg(&f)
        .output()
        .unwrap();
    assert!(o.status.success());
    let j: Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(j["rows"].as_array().unwrap().len(), 2);
    assert_eq!(j["rows"][1]["turnover"], 36.);
    assert_eq!(j["rejected"], 0);
}
