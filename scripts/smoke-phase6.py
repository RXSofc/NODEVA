#!/usr/bin/env python3
"""NODEVA Phase 6 integration smoke: one standalone-binary run,
end to end, fresh empty dirs -> password setup (env) -> health/status
-> auth fail/success -> upload/download/range -> website public vs
auth -> media list/stream range -> service toggle -> sync pair
two-way + conflict -> backup export/import -> 16 concurrent clients
-> TLS (unverified handshake + fingerprint match vs status API).

Usage:
  python3 scripts/smoke-phase6.py [--binary engine/target/release/nodeva-engine]

Prints one PASS/FAIL line per check and a summary; exit 1 on any FAIL.
Everything runs in a fresh temp dir that is removed afterwards.
"""
import argparse
import concurrent.futures
import hashlib
import http.client
import json
import os
import shutil
import socket
import ssl
import subprocess
import sys
import tempfile
import time
import urllib.parse

RESULTS = []


def check(name, ok, detail=""):
    RESULTS.append((name, bool(ok), detail))
    print(f"{'PASS' if ok else 'FAIL'}  {name}" + (f"  ({detail})" if detail else ""))


def free_port():
    s = socket.socket()
    s.bind(("127.0.0.1", 0))
    port = s.getsockname()[1]
    s.close()
    return port


class Client:
    def __init__(self, port, tls=False):
        self.port = port
        self.tls = tls
        self.token = None
        self.csrf = None
        self.cookie = None

    def request(self, method, path, body=None, headers=None, raw=False):
        if self.tls:
            ctx = ssl._create_unverified_context()
            conn = http.client.HTTPSConnection("127.0.0.1", self.port, timeout=20, context=ctx)
        else:
            conn = http.client.HTTPConnection("127.0.0.1", self.port, timeout=20)
        hdrs = dict(headers or {})
        data = None
        if body is not None:
            if raw:
                data = body
            else:
                data = json.dumps(body)
                hdrs.setdefault("Content-Type", "application/json")
        conn.request(method, path, body=data, headers=hdrs)
        resp = conn.getresponse()
        payload = resp.read()
        resp_headers = {k.lower(): v for k, v in resp.getheaders()}
        conn.close()
        return resp.status, resp_headers, payload

    def json(self, method, path, body=None, auth=True, headers=None):
        hdrs = dict(headers or {})
        if auth and self.token:
            hdrs.setdefault("Authorization", f"Bearer {self.token}")
        status, resp_headers, payload = self.request(method, path, body=body, headers=hdrs)
        try:
            value = json.loads(payload or b"{}")
        except json.JSONDecodeError:
            value = {}
        return status, resp_headers, value


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--binary", default="engine/target/release/nodeva-engine")
    args = ap.parse_args()
    binary = os.path.abspath(args.binary)
    if not os.path.isfile(binary):
        print(f"binary not found: {binary} (build: cd engine && cargo build --release)")
        return 2

    base = tempfile.mkdtemp(prefix="nodeva-smoke6-")
    port, tls_port = free_port(), free_port()
    proc = None
    try:
        root_a = os.path.join(base, "root-a")
        root_b = os.path.join(base, "root-b")
        site_pub = os.path.join(base, "site-pub")
        site_priv = os.path.join(base, "site-priv")
        media = os.path.join(base, "media")
        data = os.path.join(base, "data")
        for d in (root_a, root_b, site_pub, site_priv, media, data):
            os.makedirs(d)
        with open(os.path.join(site_pub, "index.html"), "w") as f:
            f.write("<h1>public site</h1>")
        with open(os.path.join(site_priv, "index.html"), "w") as f:
            f.write("<h1>private site</h1>")
        with open(os.path.join(media, "song.mp3"), "wb") as f:
            f.write(b"ID3" + b"\x00" * 4093)
        with open(os.path.join(root_a, "sync.txt"), "w") as f:
            f.write("version one\n")

        env = dict(os.environ, NODEVA_ADMIN_PASSWORD="smoke-password-6")
        proc = subprocess.Popen(
            [binary,
             "--shared-root", f"A={root_a}",
             "--shared-root", f"B={root_b}",
             "--site", f"pub={site_pub}:public",
             "--site", f"priv={site_priv}",
             "--media-root", media,
             "--data-dir", data,
             "--port", str(port),
             "--tls", "--tls-port", str(tls_port)],
            env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
        c = Client(port)

        # Fresh start -> health (password came from env setup).
        deadline = time.time() + 20
        health = None
        while time.time() < deadline:
            if proc.poll() is not None:
                break
            try:
                status, _, health = c.json("GET", "/api/v1/health", auth=False)
                if status == 200:
                    break
            except OSError:
                time.sleep(0.1)
        check("fresh start + health", health and health.get("status") == "ok",
              f"version={health.get('version') if health else None}")

        # Auth fail then success; security headers; cookie flags.
        status, _, _ = c.json("POST", "/api/v1/auth/login",
                              {"username": "admin", "password": "wrong"}, auth=False)
        check("auth failure rejected", status == 401, f"status={status}")
        status, hdrs, body = c.json("POST", "/api/v1/auth/login",
                                    {"username": "admin", "password": "smoke-password-6"},
                                    auth=False)
        check("auth success", status == 200 and bool(body.get("token")), f"status={status}")
        c.token, c.csrf = body.get("token"), body.get("csrf_token")
        cookie = hdrs.get("set-cookie", "")
        check("cookie HttpOnly+SameSite=Strict, no Secure on HTTP",
              "HttpOnly" in cookie and "SameSite=Strict" in cookie and "Secure" not in cookie)
        check("security headers on API",
              hdrs.get("x-content-type-options") == "nosniff"
              and hdrs.get("x-frame-options") == "DENY"
              and hdrs.get("cache-control") == "no-store"
              and "access-control-allow-origin" not in hdrs)

        status, _, status_body = c.json("GET", "/api/v1/status")
        tls_info = status_body.get("tls", {})
        check("status + TLS fingerprint exposed",
              status == 200 and tls_info.get("enabled") is True
              and len(tls_info.get("fingerprint_sha256") or "") == 64,
              f"tls_port={tls_info.get('port')}")

        # Roots + upload/download/range.
        status, _, roots_body = c.json("GET", "/api/v1/roots")
        root_ids = {r["id"] for r in roots_body.get("roots", [])}
        check("roots listed", status == 200 and {"a", "b"} <= root_ids, f"{sorted(root_ids)}")
        status, _, listing = c.json("GET", "/api/v1/files")
        parent_id = next(e["id"] for e in listing["entries"] if e["root_id"] == "a")
        payload = b"hello phase6 " * 100
        q = urllib.parse.urlencode({"parent_id": parent_id, "name": "hello.txt"})
        status, _, up = c.request(
            "POST", f"/api/v1/upload?{q}", body=payload, raw=True,
            headers={"Authorization": f"Bearer {c.token}"})
        check("file upload", status == 201, f"status={status}")
        entry_id = json.loads(up)["entry"]["id"]
        status, _, down = c.request("GET", f"/api/v1/download/{entry_id}",
                                    headers={"Authorization": f"Bearer {c.token}"})
        check("file download roundtrip", status == 200 and down == payload)
        status, hdrs, part = c.request(
            "GET", f"/api/v1/download/{entry_id}",
            headers={"Authorization": f"Bearer {c.token}", "Range": "bytes=6-11"})
        check("download range", status == 206 and part == payload[6:12]
              and hdrs.get("content-range", "").startswith("bytes 6-11/"),
              f"status={status} range={hdrs.get('content-range')}")

        # Websites: public without auth, private requires auth.
        status, _, body = c.request("GET", "/sites/pub/")
        check("public website no-auth", status == 200 and b"public site" in body)
        status, _, _ = c.request("GET", "/sites/priv/")
        check("private website requires auth", status == 401, f"status={status}")
        status, _, body = c.request("GET", "/sites/priv/",
                                    headers={"Authorization": f"Bearer {c.token}"})
        check("private website with auth", status == 200 and b"private site" in body)

        # Media list + stream range.
        status, _, media_body = c.json("GET", "/api/v1/media")
        items = media_body.get("items", [])
        check("media list", status == 200 and len(items) == 1
              and items[0]["name"] == "song.mp3", f"items={len(items)}")
        status, hdrs, part = c.request(
            "GET", f"/api/v1/media/{items[0]['id']}/stream",
            headers={"Authorization": f"Bearer {c.token}", "Range": "bytes=0-2"})
        check("media stream range", status == 206 and part == b"ID3",
              f"status={status}")

        # Service toggle: media off -> 503, back on -> 200.
        status, _, _ = c.json("POST", "/api/v1/services/media/stop")
        s2, _, _ = c.json("GET", "/api/v1/media")
        check("service toggle stop gates routes", status == 200 and s2 == 503,
              f"stop={status} media={s2}")
        status, _, _ = c.json("POST", "/api/v1/services/media/start")
        s2, _, _ = c.json("GET", "/api/v1/media")
        check("service toggle start restores", status == 200 and s2 == 200)

        # Sync pair two-way + conflict.
        status, _, pair_body = c.json("POST", "/api/v1/sync/pairs", {
            "name": "smoke", "source_root_id": "a", "dest_root_id": "b",
            "direction": "two_way", "conflict_policy": "ask"})
        pair_id = pair_body.get("pair", {}).get("id")
        check("sync pair created", status == 201 and bool(pair_id), f"status={status}")
        status, _, run = c.json("POST", f"/api/v1/sync/pairs/{pair_id}/start",
                                {"wait": True})
        synced = open(os.path.join(root_b, "sync.txt")).read() \
            if os.path.exists(os.path.join(root_b, "sync.txt")) else ""
        check("sync two-way initial copy", status == 200 and synced == "version one\n",
              f"run={run.get('run', {}).get('status')}")
        time.sleep(1.1)
        with open(os.path.join(root_a, "sync.txt"), "w") as f:
            f.write("version two from A, longer\n")
        with open(os.path.join(root_b, "sync.txt"), "w") as f:
            f.write("version two from B, also longer!!\n")
        status, _, run = c.json("POST", f"/api/v1/sync/pairs/{pair_id}/start",
                                {"wait": True})
        status, _, conflicts = c.json("GET", "/api/v1/sync/conflicts")
        pending = conflicts.get("conflicts", [])
        check("sync conflict detected (ask)", status == 200 and len(pending) >= 1,
              f"conflicts={len(pending)}")
        if pending:
            status, _, _ = c.json(
                "POST", f"/api/v1/sync/conflicts/{pending[0]['id']}/resolve",
                {"resolution": "keep_both"})
            check("sync conflict resolved keep_both", status == 200, f"status={status}")

        # Backup export/import.
        status, _, export = c.json("GET", "/api/v1/backup/export")
        export_text = json.dumps(export)
        check("backup export sanitized",
              status == 200 and export.get("format") == "nodeva-backup"
              and "admin_password_hash" not in export_text
              and "$argon2id$" not in export_text)
        bad = dict(export, config=dict(export["config"], port=80))
        status, _, _ = c.json("POST", "/api/v1/backup/import", bad)
        check("backup import invalid rejected", status == 400, f"status={status}")
        good = json.loads(export_text)
        good["config"]["max_connections"] = 48
        status, _, imported = c.json("POST", "/api/v1/backup/import", good)
        check("backup import valid + restart reported",
              status == 200 and imported.get("ok") is True
              and imported.get("restart_required") is True
              and "max_connections" in imported.get("pending_restart", []),
              f"pending={imported.get('pending_restart')}")
        status, _, export2 = c.json("GET", "/api/v1/backup/export")
        check("backup roundtrip via export",
              status == 200 and export2["config"]["max_connections"] == 48
              and export2.get("pending_restart") is True)

        # 16 concurrent clients.
        def hit(i):
            cc = Client(port)
            cc.token = c.token
            s, _, b = cc.json("GET", "/api/v1/status")
            return s == 200 and b.get("service") == "nodeva"
        with concurrent.futures.ThreadPoolExecutor(max_workers=16) as pool:
            outcomes = list(pool.map(hit, range(16)))
        check("16 concurrent clients", all(outcomes), f"{sum(outcomes)}/16 ok")

        # TLS: handshake, fingerprint matches status, Secure cookie.
        ctx = ssl._create_unverified_context()
        with socket.create_connection(("127.0.0.1", tls_port), timeout=10) as sock:
            with ctx.wrap_socket(sock, server_hostname="localhost") as ssock:
                der = ssock.getpeercert(binary_form=True)
                version = ssock.version()
        fingerprint = hashlib.sha256(der).hexdigest()
        check("TLS handshake + fingerprint matches status API",
              fingerprint == tls_info.get("fingerprint_sha256"),
              f"{version} sha256={fingerprint[:16]}...")
        tc = Client(tls_port, tls=True)
        status, hdrs, body = tc.json("POST", "/api/v1/auth/login",
                                     {"username": "admin",
                                      "password": "smoke-password-6"}, auth=False)
        check("TLS login + Secure cookie",
              status == 200 and "Secure" in hdrs.get("set-cookie", ""),
              f"status={status}")
        status, _, body = tc.json("GET", "/api/v1/health", auth=False)
        check("TLS health", status == 200 and body.get("status") == "ok")

    finally:
        if proc is not None and proc.poll() is None:
            proc.terminate()
            try:
                proc.wait(timeout=10)
            except subprocess.TimeoutExpired:
                proc.kill()
        shutil.rmtree(base, ignore_errors=True)

    failed = [r for r in RESULTS if not r[1]]
    print(f"\n{len(RESULTS) - len(failed)}/{len(RESULTS)} checks passed")
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
