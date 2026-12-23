# MarketDataKit

An offline toolkit for decoding market-data messages, replaying order books and turning bars into reproducible analytics. The archive includes a Rust library and CLI, an optional PostgreSQL pipeline, and five read-only HTTP routes for a disposable local database. Every supplied example is artificial. Nothing connects to an exchange or starts a production service.

## Quick start

From the repository root, use a current Rust toolchain (tested with Rust 1.98.0). Fetch the pinned public Rust dependencies once if your Cargo cache is empty. All commands after the first work offline.

```sh
cargo fetch --locked
cargo run --locked --offline -- demo
cargo run --locked --offline -- analyze examples/synthetic-candles.json
cargo run --locked --offline -- catalog
cargo run --locked --offline -- normalize bybit examples/synthetic-bybit.json
cargo test --locked --offline
```

The example has 20 five-minute bars. The last three closes are 117, 118 and 119, so the resulting three-period moving average must be **118**. The built-in demo also replays a duplicate book update, detects a missing sequence and recovers with a fresh snapshot. Its example chain produces two option expiries.

**No crate cache and no internet?** With only `rustc` and Python 3 installed, `python3 scripts/check_books.py` compiles and tests the two order-book modules directly. This checks replay logic, not the entire Cargo package.

## Supply your own candles

`analyze` takes a local JSON array in increasing UTC order. Required fields in every object: `ts_ms` (Unix milliseconds), `open`, `high`, `low`, `close`, `volume`, `turnover`. Times must lie on the five-minute grid. Prices must be positive and form a valid OHLC range; volume and turnover must be non-negative. Input is capped at 5,000 rows and 2 MiB.

A missing interval is **not** turned into a synthetic bar. The result reports the number of breaks and calculates trailing indicators from the last contiguous segment. A metric without enough observations returns null. Supplied indicators describe data, not a trading recommendation.

## Decode native-shaped files

`normalize binance|bybit|okx FILE.json` runs the recovered venue-specific five-minute candle parsers on a file you supply: a Binance row array, a successful Bybit `result.list` envelope, or a successful OKX `data` envelope. It preserves source order, reports rejected rows, and requires an explicit quote turnover rather than filling it with zero or substituting a base quantity. An explicitly unconfirmed OKX candle is rejected. Normalize does not fetch prices, sort, deduplicate or fill missing intervals. The library also exposes the OKX open-interest decoder and the Binance depth-message decoder. These code paths were tested with artificial messages, **not** certified against live venues.

## What is inside

| Component | Purpose |
| --- | --- |
| Native message formats | Binance, Bybit and OKX candlesticks; OKX OI coin/quote units; Binance order-book deltas |
| Book state and diff replay | Sequence continuity, duplicate detection, snapshot bridging and explicit resynchronization |
| Candle/feature engine | UTC buckets, moving averages, returns, volatility and flow features; 81 feature slots, with readiness tracked separately |
| Derivatives analytics | Observed versus reported funding schedules, option exposure/smile/term structure, constant-maturity volatility and liquidation coverage estimates |
| Optional database pipeline | Bronze (raw inputs) → Silver (consolidation) → Gold (timeframes) → feature rows, using the original window recomputation logic |

## Verify the database path

Install PostgreSQL client/server tools (`initdb`, `pg_ctl`, `createdb`, `psql`) and Python 3. Run as a normal user on macOS or Linux:

```sh
cargo fetch --locked
cargo test --all-features --locked --offline
python3 scripts/verify_postgres.py
```

The verifier creates its **own** temporary cluster; it listens only on a private Unix socket, never TCP. It does not use or alter your existing database. It seeds two fictional venues and 288 input candles, runs all six Silver and five Gold streams, checks OHLC/volume invariants, then runs the full pipeline again to verify idempotence. The temporary server is stopped and removed afterwards. The SQL files are a local bootstrap for an **empty** database, not production migrations.

Verified on PostgreSQL **17.11**: 144 consolidated five-minute candles, 208 time-window candle rows and 208 feature rows. Wider venue coverage, production ingestion, retention and PostgreSQL 16 equivalence were not verified by this archive.

## Try the original market-only HTTP routes

`python3 scripts/verify_postgres.py` also sends real HTTP requests to a random IPv4 loopback port and verifies that the responses match the independently stored fixture features. For interactive inspection, run `python3 scripts/verify_postgres.py --serve`. It prints the temporary port. The five GET routes are:

- `/instruments` and `/instruments/SIM-UNIT`
- `/metrics/catalog`
- `/metrics/latest?symbol=SIM-UNIT&timeframe=5m`
- `/metrics/history?symbol=SIM-UNIT&timeframe=5m&limit=2`

The HTTP metric catalog reports the 81 stored-feature keys; the CLI catalog also includes series functions. The Axum handlers and symbol resolution come from the original market-serving code. The local adapter refuses a database outside the marked synthetic fixture and sets every serving connection to read-only. There is no option to bind a public address. Ctrl-C stops the HTTP server and removes its disposable database.

The synthetic checks also verify that the stored and HTTP close-of-bar feature maps use the same lookback and the last **actual** funding settlement known by each bar end. A predicted rate is not substituted when no settlement has yet been observed.

## Scope and license

This is a working source archive of the offline data engine. It preserves selected decoders used by the former collectors, not the live connector orchestration. It excludes private account/administration and payment code, the hosted production API as a whole, production deployment settings, market archives and exchange datasets. No exchange license, data redistribution right or production access is supplied. Optional venue conventions in the code describe the inputs expected by these algorithms; this is not a current live-venue interoperability certification.

Project source is licensed under the MIT license in `LICENSE`. Its original copyright notice is retained. Registry dependencies are not vendored and retain their own licenses; see `DEPENDENCIES.md`. `MANIFEST.sha256` records the release files other than itself.
