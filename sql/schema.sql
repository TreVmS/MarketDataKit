-- For an empty, disposable local database only. Fails if these schemas already exist.

BEGIN;

CREATE SCHEMA meta;

CREATE SCHEMA bronze;

CREATE SCHEMA silver;

CREATE SCHEMA gold;

CREATE SCHEMA platinum;

CREATE TABLE meta.exchanges (
    exchange_id   SMALLSERIAL PRIMARY KEY,
    code          TEXT        NOT NULL UNIQUE,
    name          TEXT        NOT NULL,
    created_at    TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE TABLE meta.symbols (
    symbol_id      SERIAL PRIMARY KEY,
    exchange_id    SMALLINT    NOT NULL REFERENCES meta.exchanges(exchange_id),
    category       TEXT        NOT NULL CHECK (category IN ('linear', 'inverse')),
    contract_type  TEXT        NOT NULL DEFAULT 'perpetual',
    native_symbol  TEXT        NOT NULL,
    base_coin      TEXT,
    quote_coin     TEXT,
    settle_coin    TEXT,
    status         TEXT        NOT NULL DEFAULT 'Trading',
    listed_at      TIMESTAMPTZ,
    created_at     TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at     TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (exchange_id, category, native_symbol)
);

CREATE TABLE bronze.oi_5m (
    symbol_id            INT         NOT NULL,
    ts                   TIMESTAMPTZ NOT NULL,
    open_interest        DOUBLE PRECISION NOT NULL,
    open_interest_value  DOUBLE PRECISION,
    ingest_source        TEXT        NOT NULL DEFAULT 'ws',
    ingested_at          TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (symbol_id, ts)
) PARTITION BY RANGE (ts);

CREATE TABLE bronze.oi_5m_local PARTITION OF bronze.oi_5m DEFAULT;

CREATE TABLE bronze.funding (
    symbol_id     INT         NOT NULL,
    ts            TIMESTAMPTZ NOT NULL,
    funding_rate  DOUBLE PRECISION NOT NULL,
    ingest_source TEXT        NOT NULL DEFAULT 'ws',
    ingested_at   TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (symbol_id, ts)
) PARTITION BY RANGE (ts);

CREATE TABLE bronze.funding_local PARTITION OF bronze.funding DEFAULT;

CREATE TABLE bronze.ohlcv_5m (
    symbol_id     INT         NOT NULL,
    ts            TIMESTAMPTZ NOT NULL,
    open          DOUBLE PRECISION NOT NULL,
    high          DOUBLE PRECISION NOT NULL,
    low           DOUBLE PRECISION NOT NULL,
    close         DOUBLE PRECISION NOT NULL,
    volume        DOUBLE PRECISION NOT NULL,
    turnover      DOUBLE PRECISION NOT NULL DEFAULT 0,
    ingest_source TEXT        NOT NULL DEFAULT 'ws',
    ingested_at   TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (symbol_id, ts)
) PARTITION BY RANGE (ts);

CREATE TABLE bronze.ohlcv_5m_local PARTITION OF bronze.ohlcv_5m DEFAULT;

CREATE TABLE bronze.funding_pred_5m (
    symbol_id          INT         NOT NULL,
    ts                 TIMESTAMPTZ NOT NULL,
    funding_rate       DOUBLE PRECISION NOT NULL,
    next_funding_time  TIMESTAMPTZ,
    ingest_source      TEXT        NOT NULL DEFAULT 'rest_live',
    ingested_at        TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (symbol_id, ts)
) PARTITION BY RANGE (ts);

CREATE TABLE bronze.funding_pred_5m_local PARTITION OF bronze.funding_pred_5m DEFAULT;

CREATE TABLE meta.instruments (
    instrument_id   SERIAL PRIMARY KEY,
    code            TEXT        NOT NULL UNIQUE,
    base_coin       TEXT        NOT NULL,
    quote_coin      TEXT        NOT NULL,
    settle_coin     TEXT        NOT NULL,
    category        TEXT        NOT NULL CHECK (category IN ('linear', 'inverse')),
    contract_type   TEXT        NOT NULL DEFAULT 'perpetual',
    created_at      TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE TABLE meta.instrument_symbols (
    instrument_id INT NOT NULL REFERENCES meta.instruments(instrument_id),
    symbol_id     INT NOT NULL REFERENCES meta.symbols(symbol_id),
    PRIMARY KEY (symbol_id),
    UNIQUE (instrument_id, symbol_id)
);

CREATE TABLE silver.ohlcv_5m (
    instrument_id          INT         NOT NULL,
    ts                     TIMESTAMPTZ NOT NULL,
    open                   DOUBLE PRECISION NOT NULL,
    high                   DOUBLE PRECISION NOT NULL,
    low                    DOUBLE PRECISION NOT NULL,
    close                  DOUBLE PRECISION NOT NULL,
    volume                 DOUBLE PRECISION NOT NULL,
    turnover               DOUBLE PRECISION NOT NULL DEFAULT 0,
    exchange_ids           SMALLINT[]  NOT NULL,
    n_sources              INT         NOT NULL,
    agg_method             TEXT        NOT NULL DEFAULT 'volume_weighted',
    computed_at            TIMESTAMPTZ NOT NULL DEFAULT now(),
    bronze_max_ingested_at TIMESTAMPTZ,
    PRIMARY KEY (instrument_id, ts)
) PARTITION BY RANGE (ts);

CREATE TABLE silver.ohlcv_5m_local PARTITION OF silver.ohlcv_5m DEFAULT;

CREATE TABLE silver.oi_5m (
    instrument_id          INT         NOT NULL,
    ts                     TIMESTAMPTZ NOT NULL,
    open_interest          DOUBLE PRECISION NOT NULL,
    open_interest_value    DOUBLE PRECISION,
    exchange_ids           SMALLINT[]  NOT NULL,
    n_sources              INT         NOT NULL,
    agg_method             TEXT        NOT NULL DEFAULT 'sum',
    computed_at            TIMESTAMPTZ NOT NULL DEFAULT now(),
    bronze_max_ingested_at TIMESTAMPTZ,
    PRIMARY KEY (instrument_id, ts)
) PARTITION BY RANGE (ts);

CREATE TABLE silver.oi_5m_local PARTITION OF silver.oi_5m DEFAULT;

CREATE TABLE silver.funding (
    instrument_id          INT         NOT NULL,
    ts                     TIMESTAMPTZ NOT NULL,
    funding_rate           DOUBLE PRECISION NOT NULL,
    exchange_ids           SMALLINT[]  NOT NULL,
    n_sources              INT         NOT NULL,
    agg_method             TEXT        NOT NULL DEFAULT 'oi_weighted',
    computed_at            TIMESTAMPTZ NOT NULL DEFAULT now(),
    bronze_max_ingested_at TIMESTAMPTZ,
    PRIMARY KEY (instrument_id, ts)
) PARTITION BY RANGE (ts);

CREATE TABLE silver.funding_local PARTITION OF silver.funding DEFAULT;

CREATE TABLE silver.funding_pred_5m (
    instrument_id          INT         NOT NULL,
    ts                     TIMESTAMPTZ NOT NULL,
    funding_rate           DOUBLE PRECISION NOT NULL,
    next_funding_time      TIMESTAMPTZ,
    exchange_ids           SMALLINT[]  NOT NULL,
    n_sources              INT         NOT NULL,
    agg_method             TEXT        NOT NULL DEFAULT 'oi_weighted',
    computed_at            TIMESTAMPTZ NOT NULL DEFAULT now(),
    bronze_max_ingested_at TIMESTAMPTZ,
    PRIMARY KEY (instrument_id, ts)
) PARTITION BY RANGE (ts);

CREATE TABLE silver.funding_pred_5m_local PARTITION OF silver.funding_pred_5m DEFAULT;

CREATE TABLE bronze.basis_5m (
    symbol_id          INT         NOT NULL,
    ts                 TIMESTAMPTZ NOT NULL,
    mark_price         DOUBLE PRECISION NOT NULL,
    index_price        DOUBLE PRECISION NOT NULL,
    basis              DOUBLE PRECISION NOT NULL,
    ingest_source      TEXT        NOT NULL DEFAULT 'ws',
    ingested_at        TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (symbol_id, ts)
) PARTITION BY RANGE (ts);

CREATE TABLE bronze.basis_5m_local PARTITION OF bronze.basis_5m DEFAULT;

CREATE TABLE bronze.cvd_5m (
    symbol_id          INT         NOT NULL,
    ts                 TIMESTAMPTZ NOT NULL,
    buy_qty            DOUBLE PRECISION NOT NULL DEFAULT 0,
    sell_qty           DOUBLE PRECISION NOT NULL DEFAULT 0,
    delta              DOUBLE PRECISION NOT NULL DEFAULT 0,
    ingest_source      TEXT        NOT NULL DEFAULT 'ws',
    ingested_at        TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (symbol_id, ts)
) PARTITION BY RANGE (ts);

CREATE TABLE bronze.cvd_5m_local PARTITION OF bronze.cvd_5m DEFAULT;

CREATE TABLE silver.basis_5m (
    instrument_id          INT         NOT NULL,
    ts                     TIMESTAMPTZ NOT NULL,
    mark_price             DOUBLE PRECISION NOT NULL,
    index_price            DOUBLE PRECISION NOT NULL,
    basis                  DOUBLE PRECISION NOT NULL,
    exchange_ids           SMALLINT[]  NOT NULL,
    n_sources              INT         NOT NULL,
    agg_method             TEXT        NOT NULL DEFAULT 'oi_weighted',
    computed_at            TIMESTAMPTZ NOT NULL DEFAULT now(),
    bronze_max_ingested_at TIMESTAMPTZ,
    PRIMARY KEY (instrument_id, ts)
) PARTITION BY RANGE (ts);

CREATE TABLE silver.basis_5m_local PARTITION OF silver.basis_5m DEFAULT;

CREATE TABLE silver.cvd_5m (
    instrument_id          INT         NOT NULL,
    ts                     TIMESTAMPTZ NOT NULL,
    buy_qty                DOUBLE PRECISION NOT NULL DEFAULT 0,
    sell_qty               DOUBLE PRECISION NOT NULL DEFAULT 0,
    delta                  DOUBLE PRECISION NOT NULL DEFAULT 0,
    exchange_ids           SMALLINT[]  NOT NULL,
    n_sources              INT         NOT NULL,
    agg_method             TEXT        NOT NULL DEFAULT 'sum',
    computed_at            TIMESTAMPTZ NOT NULL DEFAULT now(),
    bronze_max_ingested_at TIMESTAMPTZ,
    PRIMARY KEY (instrument_id, ts)
) PARTITION BY RANGE (ts);

CREATE TABLE silver.cvd_5m_local PARTITION OF silver.cvd_5m DEFAULT;

CREATE TABLE gold.ohlcv (
    instrument_id          INT         NOT NULL,
    timeframe              TEXT        NOT NULL,
    ts                     TIMESTAMPTZ NOT NULL,
    open                   DOUBLE PRECISION NOT NULL,
    high                   DOUBLE PRECISION NOT NULL,
    low                    DOUBLE PRECISION NOT NULL,
    close                  DOUBLE PRECISION NOT NULL,
    volume                 DOUBLE PRECISION NOT NULL,
    turnover               DOUBLE PRECISION NOT NULL DEFAULT 0,
    n_base_bars            INT         NOT NULL,
    agg_method             TEXT        NOT NULL DEFAULT 'ohlcv_resample',
    computed_at            TIMESTAMPTZ NOT NULL DEFAULT now(),
    silver_max_computed_at TIMESTAMPTZ,
    PRIMARY KEY (instrument_id, timeframe, ts)
) PARTITION BY RANGE (ts);

CREATE TABLE gold.ohlcv_local PARTITION OF gold.ohlcv DEFAULT;

CREATE TABLE gold.oi (
    instrument_id          INT         NOT NULL,
    timeframe              TEXT        NOT NULL,
    ts                     TIMESTAMPTZ NOT NULL,
    open_interest          DOUBLE PRECISION NOT NULL,
    open_interest_value    DOUBLE PRECISION,
    n_base_bars            INT         NOT NULL,
    agg_method             TEXT        NOT NULL DEFAULT 'last',
    computed_at            TIMESTAMPTZ NOT NULL DEFAULT now(),
    silver_max_computed_at TIMESTAMPTZ,
    PRIMARY KEY (instrument_id, timeframe, ts)
) PARTITION BY RANGE (ts);

CREATE TABLE gold.oi_local PARTITION OF gold.oi DEFAULT;

CREATE TABLE gold.funding_pred (
    instrument_id          INT         NOT NULL,
    timeframe              TEXT        NOT NULL,
    ts                     TIMESTAMPTZ NOT NULL,
    funding_rate           DOUBLE PRECISION NOT NULL,
    next_funding_time      TIMESTAMPTZ,
    n_base_bars            INT         NOT NULL,
    agg_method             TEXT        NOT NULL DEFAULT 'last',
    computed_at            TIMESTAMPTZ NOT NULL DEFAULT now(),
    silver_max_computed_at TIMESTAMPTZ,
    PRIMARY KEY (instrument_id, timeframe, ts)
) PARTITION BY RANGE (ts);

CREATE TABLE gold.funding_pred_local PARTITION OF gold.funding_pred DEFAULT;

CREATE TABLE gold.basis (
    instrument_id          INT         NOT NULL,
    timeframe              TEXT        NOT NULL,
    ts                     TIMESTAMPTZ NOT NULL,
    mark_price             DOUBLE PRECISION NOT NULL,
    index_price            DOUBLE PRECISION NOT NULL,
    basis                  DOUBLE PRECISION NOT NULL,
    n_base_bars            INT         NOT NULL,
    agg_method             TEXT        NOT NULL DEFAULT 'last',
    computed_at            TIMESTAMPTZ NOT NULL DEFAULT now(),
    silver_max_computed_at TIMESTAMPTZ,
    PRIMARY KEY (instrument_id, timeframe, ts)
) PARTITION BY RANGE (ts);

CREATE TABLE gold.basis_local PARTITION OF gold.basis DEFAULT;

CREATE TABLE gold.cvd (
    instrument_id          INT         NOT NULL,
    timeframe              TEXT        NOT NULL,
    ts                     TIMESTAMPTZ NOT NULL,
    buy_qty                DOUBLE PRECISION NOT NULL DEFAULT 0,
    sell_qty               DOUBLE PRECISION NOT NULL DEFAULT 0,
    delta                  DOUBLE PRECISION NOT NULL DEFAULT 0,
    n_base_bars            INT         NOT NULL,
    agg_method             TEXT        NOT NULL DEFAULT 'sum',
    computed_at            TIMESTAMPTZ NOT NULL DEFAULT now(),
    silver_max_computed_at TIMESTAMPTZ,
    PRIMARY KEY (instrument_id, timeframe, ts)
) PARTITION BY RANGE (ts);

CREATE TABLE gold.cvd_local PARTITION OF gold.cvd DEFAULT;

CREATE TABLE platinum.features (
    instrument_id          INT         NOT NULL,
    timeframe              TEXT        NOT NULL,
    ts                     TIMESTAMPTZ NOT NULL,
    features               JSONB       NOT NULL DEFAULT '{}'::jsonb,
    computed_at            TIMESTAMPTZ NOT NULL DEFAULT now(),
    gold_max_computed_at   TIMESTAMPTZ,
    PRIMARY KEY (instrument_id, timeframe, ts)
) PARTITION BY RANGE (ts);

CREATE TABLE platinum.features_local PARTITION OF platinum.features DEFAULT;

ALTER TABLE platinum.features
    ADD COLUMN n_ready INT NOT NULL DEFAULT 0,
    ADD COLUMN n_total INT NOT NULL DEFAULT 76;

-- A missing quote value can only be valued using an observed price.
CREATE FUNCTION bronze.oi_usdt(oi double precision,oi_val double precision,px double precision)
RETURNS double precision LANGUAGE sql IMMUTABLE AS $$
 SELECT CASE WHEN oi_val IS NOT NULL AND oi_val>=0 THEN oi_val
 WHEN oi IS NOT NULL AND oi>=0 AND px IS NOT NULL AND px>0 THEN oi*px
 ELSE NULL END;
$$;

ALTER TABLE meta.symbols ADD COLUMN contract_size double precision NOT NULL DEFAULT 1;
ALTER TABLE meta.symbols ADD COLUMN tick_size double precision;

COMMIT;
