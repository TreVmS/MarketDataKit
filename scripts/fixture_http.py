"""Probe the recovered Rust handlers through actual HTTP requests on IPv4 loopback, against artificial data only."""
import http.client
import json
from pathlib import Path
import selectors
import signal
import subprocess


def verify_http(command, env, root:Path, sock:Path, sql, serve=False):
    artifacts=command("cargo","build","--locked","--offline","--features","fixture-http","--bin","fixture_api","--message-format=json")
    exe=next(obj["executable"] for line in artifacts.splitlines() if (obj:=json.loads(line)).get("reason")=="compiler-artifact" and obj.get("target",{}).get("name")=="fixture_api" and obj.get("executable"))
    proc=subprocess.Popen([exe,str(sock)],cwd=root,env=env,stdout=subprocess.PIPE,stderr=subprocess.PIPE,text=True)
    try:
        with selectors.DefaultSelector() as sel:
            sel.register(proc.stdout,selectors.EVENT_READ)
            if not sel.select(12):raise RuntimeError("local fixture HTTP server did not start")
        line=proc.stdout.readline()
        if not line:raise RuntimeError("local fixture HTTP server exited before readiness")
        ready=json.loads(line);port=ready["loopback_port"];assert ready["mode"]=="synthetic-read-only" and 0<port<65536
        def get(path,method="GET"):
            conn=http.client.HTTPConnection("127.0.0.1",port,timeout=4)
            try:
                conn.request(method,path);resp=conn.getresponse();data=resp.read()
                return resp.status,json.loads(data) if data and resp.getheader("content-type","").startswith("application/json") else None
            finally:conn.close()
        status,catalog=get("/metrics/catalog");assert status==200 and catalog["n_keys"]==81 and len(catalog["keys"])==81
        status,inst=get("/instruments");assert status==200 and len(inst)==1 and inst[0]["code"]=="SIM-UNIT" and sorted(x["exchange"] for x in inst[0]["venues"])==["sim_a","sim_b"]
        status,detail=get("/instruments/SIM-UNIT");assert status==200 and detail==inst[0]
        status,latest=get("/metrics/latest?symbol=SIM-UNIT&timeframe=5m");assert status==200 and latest["symbol"]=="SIM-UNIT" and latest["n_total"]==81 and latest["n_ready"]>0
        # The HTTP response is compared with independently stored final feature payloads from this fixture.
        persisted=json.loads(sql("SELECT features::text FROM platinum.features WHERE timeframe='5m' ORDER BY ts DESC LIMIT 1"))
        if latest["features"] != persisted:
            mismatches=[k for k in sorted(set(latest["features"])|set(persisted)) if latest["features"].get(k)!=persisted.get(k)]
            raise AssertionError("independent stored/latest feature mismatches: "+", ".join(mismatches[:14]))
        status,history=get("/metrics/history?symbol=SIM-UNIT&timeframe=5m&limit=2");assert status==200 and len(history["data"])==2 and history["data"][-1]["features"]==persisted
        assert get("/instruments/UNKNOWN")[0]==404
        assert get("/metrics/latest?symbol=SIM-UNIT&timeframe=unrecognised")[0]==400
        assert get("/instruments","POST")[0]==405
        assert get("/not-a-route")[0]==404
        if serve:
            print(f"Artificial fixture only: listening on IPv4 loopback port {port}. Press Ctrl-C to remove this temporary service and cluster.",flush=True)
            try:proc.wait()
            except KeyboardInterrupt:pass
        return {"loopback_checked":True,"recovered_routes_checked":5,"success_and_error_checks":9,"matched_stored_feature_json":True}
    finally:
        if proc.poll() is None:
            proc.send_signal(signal.SIGINT)
            try:proc.wait(8)
            except subprocess.TimeoutExpired:
                proc.kill();proc.wait()
