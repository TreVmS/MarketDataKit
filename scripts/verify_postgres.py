#!/usr/bin/env python3
"""Exercise all storage stages against a private, disposable PostgreSQL cluster; never connects to an existing DB."""
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
sys.dont_write_bytecode = True
from fixture_http import verify_http

ROOT = Path(__file__).resolve().parents[1]
NAME = "marketdatakit_synthetic"
PORT = "55439"  # only on a newly-created Unix socket in its own mode-0700 directory


def main():
    if sys.argv[1:] not in ([],["--serve"]): raise SystemExit("usage: verify_postgres.py [--serve]")
    if hasattr(os, "geteuid") and os.geteuid() == 0:
        raise SystemExit("Run as a normal user; PostgreSQL refuses initdb as root.")
    for program in ("initdb", "pg_ctl", "createdb", "psql", "cargo"):
        if shutil.which(program) is None:
            raise SystemExit(f"{program} must be on PATH.")
    env = {k: v for k, v in os.environ.items() if not k.startswith("PG")}
    env.update({"LC_ALL": "C", "TZ": "UTC", "CARGO_NET_OFFLINE": "true"})
    # A short local socket path is required by AF_UNIX on macOS and Linux.
    with tempfile.TemporaryDirectory(prefix="mdk-pg-", dir="/tmp") as tmp:
        base = Path(tmp)
        sock, data = base / "s", base / "data"
        sock.mkdir(mode=0o700)
        (sock / "MARKETDATAKIT_DISPOSABLE_SOCKET").write_text("synthetic fixtures only\n")
        def command(*args, capture=True):
            proc = subprocess.run([str(x) for x in args], cwd=ROOT, env=env, text=True, capture_output=capture)
            if proc.returncode:
                raise RuntimeError(f"{Path(str(args[0])).name} failed: {(proc.stderr or '').strip()[-1500:]}")
            return proc.stdout or ""
        command("initdb", "-D", data, "-U", "fixture_owner", "--no-locale", "--encoding=UTF8", "--auth-local=trust", "--auth-host=reject")
        up = False
        try:
            # Empty listen_addresses means this process has NO TCP listener.
            command("pg_ctl", "-D", data, "-l", base/"postgres.log", "-o",
                    f"-c listen_addresses='' -k {sock} -p {PORT} -c shared_buffers=16MB -c unix_socket_permissions=0700",
                    "-w", "start")
            up = True
            opts = ["-h", sock, "-p", PORT, "-U", "fixture_owner"]
            command("createdb", *opts, NAME)
            def sql(query):
                return command("psql", "-X", *opts, "-d", NAME, "-v", "ON_ERROR_STOP=1", "-At", "-F", "|", "-c", query).strip()
            assert sql("select current_database()") == NAME
            assert sql("show listen_addresses") == ""
            for f in ("sql/schema.sql", "sql/synthetic.sql"):
                command("psql", "-X", *opts, "-d", NAME, "-v", "ON_ERROR_STOP=1", "-q", "-f", ROOT/f)
            assert sql("select count(*) from bronze.ohlcv_5m") == "288"
            def pipeline():
                out=json.loads(command("cargo","run","-q","--offline","--locked","--features","postgres","--bin","pg_pipeline","--",sock))
                assert out["source"]=="synthetic" and len(out["stages"]) == 11
                return out
            first=pipeline()
            # Independent SQL invariants for the public entry point and every source stream.
            relations=["silver.ohlcv_5m","silver.oi_5m","silver.funding","silver.funding_pred_5m","silver.basis_5m","silver.cvd_5m","gold.ohlcv","gold.oi","gold.funding_pred","gold.basis","gold.cvd","platinum.features"]
            def counts():
                return {name:int(sql(f"SELECT count(*) FROM {name}")) for name in relations}
            one=counts()
            assert all(one[k] > 0 for k in relations),one
            assert one["silver.ohlcv_5m"] == 144 and one["silver.funding"] == 2,one
            assert sql("SELECT min(n_sources), max(n_sources), sum(volume)::numeric FROM silver.ohlcv_5m") == "2|2|432"
            assert sql("SELECT count(*),min(n_base_bars),max(n_base_bars) FROM gold.ohlcv WHERE timeframe='1h'") == "12|12|12"
            # Check OHLC boundaries against independently aggregated source bars.
            assert sql("SELECT (count(*)=0)::int FROM gold.ohlcv g WHERE g.timeframe='1h' AND (g.high<>(SELECT max(high) FROM silver.ohlcv_5m s WHERE s.ts>=g.ts AND s.ts<g.ts+interval '1 hour') OR g.low<>(SELECT min(low) FROM silver.ohlcv_5m s WHERE s.ts>=g.ts AND s.ts<g.ts+interval '1 hour'))")=="1"
            assert int(sql("SELECT max(n_ready) FROM platinum.features")) > 0
            assert sql("SELECT NOT (features ? 'funding_settle') FROM platinum.features WHERE timeframe='5m' ORDER BY ts LIMIT 1")=="t"
            assert float(sql("SELECT features->>'funding_settle' FROM platinum.features WHERE timeframe='5m' AND ts='2000-01-03 02:00:00+00'"))==0.0001
            assert float(sql("SELECT features->>'funding_settle' FROM platinum.features WHERE timeframe='5m' ORDER BY ts DESC LIMIT 1"))==0.0002
            assert sql("SELECT bool_and(n_ready<=n_total AND n_total>0 AND jsonb_typeof(features)='object') FROM platinum.features")=="t"
            # A second replay must not duplicate keys or change deterministic feature payloads.
            def fingerprint():
                rows = sql("SELECT features::text FROM platinum.features ORDER BY instrument_id,timeframe,ts")
                return hashlib.sha256(rows.encode("utf-8")).hexdigest()
            fp=fingerprint();pipeline();assert counts()==one and fingerprint()==fp
            http=verify_http(command,env,ROOT,sock,sql,serve="--serve" in sys.argv[1:])
            print(json.dumps({"postgres_version":sql("show server_version"),"source":"synthetic","stages":first["stages"],"table_rows":one,"repeat_idempotent":True,"postgres_network":"private Unix socket only","http":http},sort_keys=True))
        finally:
            if up:
                command("pg_ctl","-D",data,"-m","fast","-w","stop")


if __name__ == "__main__":
    try: main()
    except (OSError,ValueError,RuntimeError,AssertionError) as exc:
        import traceback
        frame=traceback.extract_tb(exc.__traceback__)[-1]
        print(f"verification failed at {Path(frame.filename).name}:{frame.lineno}: {exc or 'assertion failed'}",file=sys.stderr)
        raise SystemExit(1)
