#!/usr/bin/env python3
"""NODEVA Phase 5 benchmark (VM measurements — NOT a phone).

Reproducible workload against the standalone release binary:
  startup-to-health (x3, includes Argon2 password hashing in main()),
  idle RSS/threads/fds/CPU, 256 MiB download throughput + peak RSS,
  sync workloads 2000x4KiB / 200x256KiB / 4x32MiB (wait=true),
  optional diagnostics fetch (Phase 5 endpoint; 404 recorded on baseline).

Usage:
  bench-phase5.py --binary engine/target/release/nodeva-engine \
      --label baseline --out docs/perf/baseline.json [--extra-args "--lite-mode"]
Extra args are passed verbatim to the binary (Phase 5 perf flags).
All numbers are this VM (loopback, page-cache warm); see docs/PERFORMANCE.md.
"""
import argparse, http.client, json, os, platform, shlex, shutil, socket
import subprocess, sys, tempfile, threading, time

PASSWORD = "bench-password-123"
BLOCK = bytes((i * 37 + 11) % 251 for i in range(65536))

def free_port():
    s = socket.socket(); s.bind(("127.0.0.1", 0))
    p = s.getsockname()[1]; s.close(); return p

def proc_stats(pid):
    out = {"rss_bytes": None, "threads": None, "open_fds": None, "cpu_secs": None}
    try:
        with open(f"/proc/{pid}/status") as f:
            for line in f:
                if line.startswith("VmRSS:"):
                    out["rss_bytes"] = int(line.split()[1]) * 1024
                elif line.startswith("Threads:"):
                    out["threads"] = int(line.split()[1])
    except OSError:
        pass
    try:
        out["open_fds"] = len(os.listdir(f"/proc/{pid}/fd"))
    except OSError:
        pass
    try:
        with open(f"/proc/{pid}/stat") as f:
            fields = f.read().rsplit(") ", 1)[1].split()
        ticks = int(fields[11]) + int(fields[12])  # utime+stime
        out["cpu_secs"] = ticks / os.sysconf("SC_CLK_TCK")
    except (OSError, IndexError, ValueError):
        pass
    return out

class Server:
    def __init__(self, binary, extra, workdir):
        self.port = free_port()
        self.files = os.path.join(workdir, "files")
        self.src = os.path.join(workdir, "src")
        self.dst = os.path.join(workdir, "dst")
        self.data = os.path.join(workdir, "data")
        for d in (self.files, self.src, self.dst, self.data):
            os.makedirs(d, exist_ok=True)
        env = dict(os.environ, NODEVA_ADMIN_PASSWORD=PASSWORD)
        cmd = [binary, "--root", self.files,
               "--shared-root", f"Src={self.src}",
               "--shared-root", f"Dst={self.dst}",
               "--data-dir", self.data, "--port", str(self.port)] + extra
        self.t0 = time.perf_counter()
        self.proc = subprocess.Popen(cmd, env=env, stdout=subprocess.DEVNULL,
                                     stderr=subprocess.DEVNULL)
        self.token = None

    def request(self, method, path, body=None, headers=None, timeout=600):
        conn = http.client.HTTPConnection("127.0.0.1", self.port, timeout=timeout)
        h = dict(headers or {})
        if self.token:
            h["Authorization"] = f"Bearer {self.token}"
        payload = None
        if body is not None:
            payload = json.dumps(body).encode()
            h["Content-Type"] = "application/json"
        conn.request(method, path, payload, h)
        resp = conn.getresponse()
        data = resp.read()
        conn.close()
        return resp.status, data

    def wait_health(self):
        deadline = time.perf_counter() + 30
        while time.perf_counter() < deadline:
            if self.proc.poll() is not None:
                raise RuntimeError(f"engine exited early rc={self.proc.returncode}")
            try:
                status, _ = self.request("GET", "/api/v1/health", timeout=2)
                if status == 200:
                    return time.perf_counter() - self.t0
            except OSError:
                time.sleep(0.005)
        raise RuntimeError("health timeout")

    def login(self):
        status, data = self.request("POST", "/api/v1/auth/login",
                                    {"username": "admin", "password": PASSWORD})
        assert status == 200, (status, data[:200])
        self.token = json.loads(data)["token"]

    def stop(self):
        self.proc.terminate()
        try:
            self.proc.wait(timeout=10)
        except subprocess.TimeoutExpired:
            self.proc.kill(); self.proc.wait()

def write_file(path, size, seed=0):
    with open(path, "wb") as f:
        f.write(bytes([seed % 251]) * min(size, 4096))
        left = size - min(size, 4096)
        while left > 0:
            chunk = BLOCK[:min(left, len(BLOCK))]
            f.write(chunk); left -= len(chunk)

def clear_dir(d):
    for name in os.listdir(d):
        p = os.path.join(d, name)
        shutil.rmtree(p) if os.path.isdir(p) else os.remove(p)

def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--binary", required=True)
    ap.add_argument("--label", required=True)
    ap.add_argument("--out", required=True)
    ap.add_argument("--extra-args", default="")
    ap.add_argument("--skip-sync", action="store_true")
    ap.add_argument("--download-mib", type=int, default=256)
    ap.add_argument("--download-reps", type=int, default=1)
    ap.add_argument("--concurrent-downloads", type=int, default=0)
    args = ap.parse_args()
    extra = shlex.split(args.extra_args)
    binary = os.path.abspath(args.binary)
    result = {
        "label": args.label,
        "environment": "VM (not a phone): loopback, page cache warm",
        "platform": platform.platform(), "machine": platform.machine(),
        "cpu_count": os.cpu_count(),
        "binary": binary, "binary_bytes": os.path.getsize(binary),
        "extra_args": extra, "unix_time": int(time.time()),
    }
    # /tmp may be a small tmpfs; bench files need real disk.
    base = os.environ.get("NODEVA_BENCH_DIR") or os.path.expanduser("~/.cache")
    os.makedirs(base, exist_ok=True)
    workdir = tempfile.mkdtemp(prefix="nodeva-bench-", dir=base)
    try:
        # --- startup x3 (fresh process each; argon2 hash included) ---
        startups = []
        for _ in range(3):
            srv = Server(binary, extra, workdir)
            startups.append(round(srv.wait_health() * 1000, 2))
            srv.stop()
        result["startup_to_health_ms"] = startups

        # --- main run ---
        big = os.path.join(workdir, "files", "big.bin")
        os.makedirs(os.path.dirname(big), exist_ok=True)
        write_file(big, args.download_mib * 1024 * 1024, seed=7)
        srv = Server(binary, extra, workdir)
        result["main_startup_ms"] = round(srv.wait_health() * 1000, 2)
        srv.login()
        time.sleep(1.0)
        result["idle"] = proc_stats(srv.proc.pid)

        # diagnostics (Phase 5; baseline records the 404 honestly)
        status, data = srv.request("GET", "/api/v1/diagnostics")
        result["diagnostics_http_status"] = status
        if status == 200:
            result["diagnostics_idle"] = json.loads(data)

        # --- download throughput + peak RSS sampling ---
        peak = {"rss_bytes": 0, "threads": 0, "open_fds": 0}
        sampling = threading.Event()
        def sampler():
            while not sampling.is_set():
                st = proc_stats(srv.proc.pid)
                for k in peak:
                    if st[k]:
                        peak[k] = max(peak[k], st[k])
                time.sleep(0.01)
        cpu0 = proc_stats(srv.proc.pid)["cpu_secs"]
        th = threading.Thread(target=sampler, daemon=True); th.start()
        def one_download():
            conn = http.client.HTTPConnection("127.0.0.1", srv.port, timeout=600)
            conn.request("GET", "/api/download?path=big.bin",
                         headers={"Authorization": f"Bearer {srv.token}"})
            resp = conn.getresponse()
            assert resp.status == 200, resp.status
            got = 0
            while True:
                chunk = resp.read(1024 * 1024)
                if not chunk:
                    break
                got += len(chunk)
            conn.close()
            return got
        t0 = time.perf_counter()
        got = sum(one_download() for _ in range(args.download_reps))
        elapsed = time.perf_counter() - t0
        sampling.set(); th.join()
        cpu1 = proc_stats(srv.proc.pid)["cpu_secs"]
        result["download"] = {
            "bytes": got, "secs": round(elapsed, 4),
            "mib_per_sec": round(got / elapsed / 1048576, 2),
            "peak": peak,
            "cpu_secs_delta": None if cpu0 is None else round(cpu1 - cpu0, 4),
        }
        result["download"]["reps"] = args.download_reps
        result["after_download"] = proc_stats(srv.proc.pid)

        if args.concurrent_downloads > 0:
            cpu0 = proc_stats(srv.proc.pid)["cpu_secs"]
            results = []
            rejected = []
            def worker():
                try:
                    results.append(one_download())
                except AssertionError:
                    rejected.append(1)  # 503 transfer_limit (Lite/thermal)
            threads = [threading.Thread(target=worker)
                       for _ in range(args.concurrent_downloads)]
            t0 = time.perf_counter()
            for t in threads: t.start()
            for t in threads: t.join()
            elapsed = time.perf_counter() - t0
            cpu1 = proc_stats(srv.proc.pid)["cpu_secs"]
            total = sum(results)
            result["concurrent_download"] = {
                "streams": args.concurrent_downloads, "bytes": total,
                "rejected": len(rejected),
                "secs": round(elapsed, 4),
                "mib_per_sec": round(total / elapsed / 1048576, 2),
                "cpu_secs_delta": None if cpu0 is None else round(cpu1 - cpu0, 4),
                "after": proc_stats(srv.proc.pid),
            }

        # --- sync workloads (same shapes baseline vs after) ---
        if not args.skip_sync:
            workloads = [("small_2000x4KiB", 2000, 4 * 1024),
                         ("medium_200x256KiB", 200, 256 * 1024),
                         ("large_4x32MiB", 4, 32 * 1024 * 1024)]
            result["sync"] = {}
            for name, count, size in workloads:
                clear_dir(srv.src); clear_dir(srv.dst)
                for i in range(count):
                    write_file(os.path.join(srv.src, f"f{i:05d}.bin"), size, seed=i)
                pair_id = f"bench-{name.split('_')[0]}-{int(time.time())}"
                status, data = srv.request("POST", "/api/v1/sync/pairs", {
                    "id": pair_id, "name": pair_id, "source_root_id": "src",
                    "dest_root_id": "dst", "direction": "to_nodeva",
                    "enabled": True, "conflict_policy": "ask",
                    "deletion_policy": "never",
                    "network_requirement": "local_only", "schedule": "manual"})
                assert status in (200, 201), (status, data[:300])
                cpu0 = proc_stats(srv.proc.pid)["cpu_secs"]
                peak = {"rss_bytes": 0, "threads": 0, "open_fds": 0}
                sampling.clear()
                th = threading.Thread(target=sampler, daemon=True); th.start()
                t0 = time.perf_counter()
                status, data = srv.request(
                    "POST", f"/api/v1/sync/pairs/{pair_id}/start",
                    {"wait": True})
                elapsed = time.perf_counter() - t0
                sampling.set(); th.join()
                assert status == 200, (status, data[:300])
                run = json.loads(data).get("run", {})
                cpu1 = proc_stats(srv.proc.pid)["cpu_secs"]
                dst_files = len(os.listdir(srv.dst))
                result["sync"][name] = {
                    "files": count, "file_bytes": size,
                    "total_bytes": count * size,
                    "secs": round(elapsed, 4),
                    "mib_per_sec": round(count * size / elapsed / 1048576, 2),
                    "run_status": run.get("status"),
                    "added": run.get("added"), "errors": run.get("errors"),
                    "dst_files": dst_files, "peak": peak,
                    "messages": run.get("messages"),
                    "cpu_secs_delta": None if cpu0 is None else round(cpu1 - cpu0, 4),
                }
                srv.request("DELETE", f"/api/v1/sync/pairs/{pair_id}")
        result["final"] = proc_stats(srv.proc.pid)
        srv.stop()
    finally:
        shutil.rmtree(workdir, ignore_errors=True)
    os.makedirs(os.path.dirname(os.path.abspath(args.out)), exist_ok=True)
    with open(args.out, "w") as f:
        json.dump(result, f, indent=2)
    print(json.dumps(result, indent=2))

if __name__ == "__main__":
    main()
