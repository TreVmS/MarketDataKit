-- Artificial 2000-01-03 data. No exchange observations or credentials.
BEGIN;
CREATE TABLE public.marketdatakit_fixture_scope(marker text NOT NULL);
INSERT INTO public.marketdatakit_fixture_scope VALUES ('synthetic fixtures only');
INSERT INTO meta.exchanges(exchange_id,code,name) VALUES (1,'sim_a','Synthetic A'),(2,'sim_b','Synthetic B');
INSERT INTO meta.symbols(symbol_id,exchange_id,category,native_symbol,base_coin,quote_coin,settle_coin) VALUES (11,1,'linear','SIM-UNIT-A','SIM','UNIT','UNIT'),(12,2,'linear','SIM-UNIT-B','SIM','UNIT','UNIT');
INSERT INTO meta.instruments(instrument_id,code,base_coin,quote_coin,settle_coin,category) VALUES (1,'SIM-UNIT','SIM','UNIT','UNIT','linear');
INSERT INTO meta.instrument_symbols(instrument_id,symbol_id) VALUES(1,11),(1,12);
CREATE TEMP TABLE seed AS
SELECT s AS symbol_id,'2000-01-03 00:00:00+00'::timestamptz + i*interval '5 minutes' AS ts, i,
(100.0+i*0.1+(s-11)*2.0)::double precision AS p, (s-10)::double precision AS vol
FROM generate_series(0,143) i CROSS JOIN generate_series(11,12) s;
INSERT INTO bronze.ohlcv_5m(symbol_id,ts,open,high,low,close,volume,turnover,ingest_source)
SELECT symbol_id,ts,p,p+1,p-1,p+0.25,vol,(p+0.25)*vol,'fixture' FROM seed;
INSERT INTO bronze.oi_5m(symbol_id,ts,open_interest,open_interest_value,ingest_source)
SELECT symbol_id,ts,10+vol,(10+vol)*p,'fixture' FROM seed;
INSERT INTO bronze.basis_5m(symbol_id,ts,mark_price,index_price,basis,ingest_source)
SELECT symbol_id,ts,p+1,p,(1/p),'fixture' FROM seed;
INSERT INTO bronze.cvd_5m(symbol_id,ts,buy_qty,sell_qty,delta,ingest_source)
SELECT symbol_id,ts,2*vol,vol,vol,'fixture' FROM seed;
INSERT INTO bronze.funding_pred_5m(symbol_id,ts,funding_rate,next_funding_time,ingest_source)
SELECT symbol_id,ts,0.0001,ts+interval '8 hours','fixture' FROM seed;
INSERT INTO bronze.funding(symbol_id,ts,funding_rate,ingest_source)
SELECT symbol_id,ts,CASE WHEN i=12 THEN 0.0001 ELSE 0.0002 END,'fixture' FROM seed WHERE i IN (12,96);
COMMIT;
