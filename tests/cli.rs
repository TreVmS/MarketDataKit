use serde_json::{json, Value};
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};
static NEXT: AtomicUsize = AtomicUsize::new(0);
fn cli(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_marketdatakit"))
        .args(args)
        .output()
        .unwrap()
}
fn parsed(output: Output) -> Value {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}
fn fixture(data: &[u8]) -> Output {
    let p = std::env::temp_dir().join(format!(
        "mdk-fixture-{}-{}.json",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    {
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&p)
            .unwrap();
        f.write_all(data).unwrap();
    }
    let res = cli(&["analyze", p.to_str().unwrap()]);
    std::fs::remove_file(p).unwrap();
    res
}
fn c(t: i64, close: f64) -> Value {
    json!({"ts_ms":t,"open":close,"high":close+1.,"low":close-1.,"close":close,"volume":2.,"turnover":2.*close})
}
#[test]
fn demo_is_deterministic_and_identifies_synthetic_input() {
    let a = cli(&["demo"]);
    let b = cli(&[]);
    assert_eq!(a.stdout, b.stdout);
    let j = parsed(a);
    assert_eq!(j["candles"]["rows"], 144);
    assert_eq!(j["candles"]["feature_slots"], 81);
    assert_eq!(j["book"]["duplicate_count"], 1);
    assert_eq!(j["book"]["gap_detected"], true);
    assert_eq!(j["book"]["last_sequence"], 20);
    assert_eq!(
        j["option_term_structure"]["data"].as_array().unwrap().len(),
        2
    );
}
#[test]
fn documented_example_matches_hand_calculation() {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("examples/synthetic-candles.json");
    let j = parsed(cli(&["analyze", p.to_str().unwrap()]));
    assert_eq!(j["rows"], 20);
    assert_eq!(j["gap_intervals"], 0);
    assert_eq!(j["last"]["sma_3"], 118.0);
    assert_eq!(j["last"]["rsi_14"], 100.0);
}
#[test]
fn gap_is_reported_and_windows_do_not_bridge_it() {
    let j = parsed(fixture(
        serde_json::to_string(&vec![
            c(0, 10.),
            c(300000, 11.),
            c(600000, 12.),
            c(1200000, 13.),
        ])
        .unwrap()
        .as_bytes(),
    ));
    assert_eq!(j["gap_intervals"], 1);
    assert_eq!(j["last_contiguous_rows"], 1);
    assert!(j["last"]["sma_3"].is_null());
}
#[test]
fn missing_fields_or_malformed_json_are_errors() {
    for v in [b"[".as_slice(), b"[{}]".as_slice(), b"[]".as_slice()] {
        let o = fixture(v);
        assert_eq!(o.status.code(), Some(2));
        assert!(o.stdout.is_empty());
    }
}
#[test]
fn duplicate_out_of_order_or_unaligned_time_is_rejected() {
    for rows in [
        vec![c(0, 10.), c(0, 11.)],
        vec![c(600000, 10.), c(300000, 11.)],
        vec![c(1, 10.)],
    ] {
        let o = fixture(serde_json::to_string(&rows).unwrap().as_bytes());
        assert_eq!(o.status.code(), Some(2));
    }
}
#[test]
fn invalid_ohlc_or_negative_notional_is_rejected() {
    for (key, v) in [
        ("low", 200.),
        ("open", 13.),
        ("turnover", -1.),
        ("volume", -0.1),
    ] {
        let mut x = c(0, 10.);
        x[key] = json!(v);
        let o = fixture(serde_json::to_string(&vec![x]).unwrap().as_bytes());
        assert_eq!(o.status.code(), Some(2));
    }
}
#[test]
fn input_limit_is_enforced() {
    let o = fixture(&vec![b' '; 2 * 1024 * 1024 + 1]);
    assert_eq!(o.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&o.stderr).contains("2 MiB"));
}
#[test]
fn catalog_and_help_are_local_and_unknown_command_fails() {
    let j = parsed(cli(&["catalog"]));
    assert!(j["catalog_size"].as_u64().unwrap() > 0);
    assert!(j.to_string().contains("rsi"));
    assert!(cli(&["--help"]).status.success());
    assert_eq!(cli(&["not-a-command"]).status.code(), Some(2));
}
#[test]
fn utc_floor_works_before_and_after_epoch() {
    use marketdatakit::timeframe::*;
    assert_eq!(floor_minute_ms(-1), -60000);
    assert_eq!(floor_5m_ms(-1), -300000);
    assert_eq!(floor_minute_ms(59999), 0);
    assert_eq!(floor_tf_ms(300001, Timeframe::M5), 300000);
}
