"""Run the four-route exercise locally with an existing radis-edge binary."""
import argparse
from contextlib import ExitStack
from datetime import datetime, timezone
import hashlib
from http.client import HTTPConnection
import json
from pathlib import Path
import secrets
import socket
import subprocess
import tempfile
import time

ROOT = Path(__file__).resolve().parent
ORIGIN = "https://shop.example"
HOST = "shop.example"


def now():
    return datetime.now(timezone.utc).isoformat()


def port():
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        return sock.getsockname()[1]


def start(stack, command, log, listen):
    proc = subprocess.Popen(command, stdout=log, stderr=log)
    def stop():
        if proc.poll() is None:
            proc.terminate()
            try:
                proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                proc.kill()
                proc.wait()
    stack.callback(stop)
    for _ in range(100):
        if proc.poll() is not None:
            detail = Path(log.name).read_text()[-1200:]
            raise RuntimeError(f"process exited during startup: {command[0]}\n{detail}")
        try:
            with socket.create_connection(("127.0.0.1",listen),timeout=.15):
                return
        except OSError:
            time.sleep(.05)
    raise RuntimeError("local listener did not become ready")


def call(listen, method, path, headers=None):
    conn = HTTPConnection("127.0.0.1",listen, timeout=5)
    try:
        conn.request(method,path,headers={"Host":HOST, **(headers or {})})
        response = conn.getresponse()
        return response.status, response.read().decode().strip(), response.getheader("Cache-Status")
    finally:
        conn.close()


def run(edge):
    scenario = json.loads((ROOT/"scenario.json").read_text())
    with tempfile.TemporaryDirectory() as directory, ExitStack() as stack:
        tmp = Path(directory)
        edition = tmp/"edition"
        edition.write_text("before")
        upstream, downstream = port(), port()
        while upstream == downstream:
            downstream = port()
        log = tmp/"origin.log"
        start(stack,["node",str(ROOT/"origin.mts"),ORIGIN,"netlify",str(edition),str(upstream)],
              stack.enter_context(log.open("w")),upstream)
        token = "fixture-" + secrets.token_urlsafe(24)
        start(stack,[str(edge),"--listen",f"127.0.0.1:{downstream}","--origin",f"127.0.0.1:{upstream}",
                     "--external-scheme","https","--auth-token",token,"--invalidate-origin",ORIGIN],
              stack.enter_context((tmp/"edge.log").open("w")),downstream)

        def read(path):
            status,body,cache = call(downstream,"GET",path)
            assert status == 200, (path,status)
            hits = [json.loads(line) for line in log.read_text().splitlines() if line.startswith("{")]
            count = sum(item["path"] == path for item in hits)
            return {"time_utc":now(),"body":body,"cache":cache,"origin_count":count}

        def invalidate(authorized):
            headers = {"RADIS-Invalidation-Origin":json.dumps(ORIGIN), "Cache-Group-Invalidation":'"product:42"'}
            if authorized:
                headers["Authorization"] = "Bearer " + token
            return call(downstream,"POST","/.well-known/radis/invalidate",headers)[0]

        results = {}
        for route in scenario["routes"]:
            path = route["path"]
            assert read(path)["body"] == route["before"]
            warm = read(path)
            assert warm["body"] == route["before"] and "hit" in warm["cache"] and warm["origin_count"] == 1
            results[path] = {"warm":warm}
        edition.write_text("after")
        requested_at = now()
        assert invalidate(True) == 204
        acknowledged_at = now()
        for route in scenario["routes"]:
            path = route["path"]
            obs = read(path)
            assert obs["body"] == route["after"] and obs["origin_count"] == (2 if route["group"] == scenario["mutation"] else 1)
            if route["group"] != scenario["mutation"]:
                assert "hit" in obs["cache"]
            results[path]["after"] = obs
        edition.write_text("before")
        refused = invalidate(False)
        assert refused in (401,403)
        stale = read("/products/42")
        assert stale["body"] == scenario["routes"][0]["after"] and "hit" in stale["cache"]
        assert invalidate(True) == 204
        assert read("/products/42")["body"] == scenario["routes"][0]["before"]
        return {"scenario":scenario["id"], "date_utc":now(), "runner":"OpenRADIS project",
                "environment":"local", "product":"OpenRADIS reference edge",
                "build":"radis-edge sha256:"+hashlib.sha256(edge.read_bytes()).hexdigest(),
                "scope":"one loopback edge, one origin, one variant per URL",
                "operation":{"name":"native named-group invalidation", "acknowledgment":"HTTP 204 from the local edge",
                             "completion":None, "requested_at":requested_at, "acknowledged_at":acknowledged_at}, "routes":results, "result":"observed",
                "recovery":f"Second edit. The missing credential returned HTTP {refused}; the prior edition was still a hit. Restoring the credential returned 204 and the edited body was read.",
                "limitations":["No CDN account was used. This run observes one local cache instance."]}


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("edge",type=Path)
    args = parser.parse_args()
    print(json.dumps(run(args.edge.resolve()),indent=2))
