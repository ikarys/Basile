#!/usr/bin/env python3
import argparse
import http.cookiejar
import json
import math
import random
import re
import subprocess
import sys
import time
import urllib.error
import urllib.parse
import urllib.request
from datetime import date, datetime, time as dtime, timedelta, timezone
from pathlib import Path
from uuid import UUID

HERE = Path(__file__).resolve().parent
STATE = HERE / ".state.json"
SCENARIOS = HERE / "scenarios"
RESULTS = HERE / "results.jsonl"
UTC = timezone.utc
# Set by `seed`: every series and line sent goes through the same deterministic damage.
DIRT = {"level": 0, "rng": random.Random(1)}


def die(msg: str) -> None:
    raise SystemExit(msg)


def load_scenario(name: str) -> dict:
    if not re.fullmatch(r"[a-z0-9-]+", name):
        die(f"bad scenario name: {name}")
    path = SCENARIOS / f"{name}.json"
    if not path.is_file():
        die(f"scenario not found: {path}")
    return json.loads(path.read_text(encoding="utf-8"))


def read_day() -> date:
    if not STATE.is_file():
        die("missing .state.json; run seed first")
    return date.fromisoformat(json.loads(STATE.read_text(encoding="utf-8"))["day"])


def http_request(method: str, url: str, data=None, headers=None, jar=None, timeout=30):
    body = None
    if data is not None:
        if isinstance(data, str):
            body = data.encode("utf-8")
        elif isinstance(data, bytes):
            body = data
        else:
            body = json.dumps(data).encode("utf-8")

    req = urllib.request.Request(url, data=body, method=method)
    if body is not None and not (headers and "Content-Type" in headers):
        req.add_header("Content-Type", "application/json")
    if headers:
        for key, value in headers.items():
            req.add_header(key, value)

    opener = urllib.request.build_opener()
    if jar is not None:
        opener.add_handler(urllib.request.HTTPCookieProcessor(jar))

    try:
        with opener.open(req, timeout=timeout) as resp:
            return resp.status, resp.read().decode("utf-8")
    except urllib.error.HTTPError as exc:
        return exc.code, exc.read().decode("utf-8")


def http_ok(method: str, url: str, data=None, headers=None, jar=None, timeout=30, allow=()):
    status, body = http_request(method, url, data=data, headers=headers, jar=jar, timeout=timeout)
    if not (200 <= status < 300 or status in allow):
        die(f"HTTP {status} {method} {url}: {body}")
    return body


def validate_uuid(value: str) -> str:
    try:
        return str(UUID(value))
    except (TypeError, ValueError):
        die(f"bad uuid: {value}")


def psql_query(db: str, query: str) -> str:
    cmd = ["docker", "exec", "-i", "devpg", "psql", "-U", "dev", "-d", db, "-Atc", query]
    proc = subprocess.run(cmd, capture_output=True, text=True)
    if proc.returncode != 0:
        die(f"psql failed: {proc.stderr.strip()}")
    return proc.stdout.strip()


def rfc3339_ms(dt: datetime) -> str:
    return dt.astimezone(UTC).isoformat(timespec="milliseconds").replace("+00:00", "Z")


def epoch_ms(dt: datetime) -> int:
    return int(dt.timestamp() * 1000)


def epoch_s(dt: datetime) -> int:
    return int(dt.timestamp())


def vm_delete(vm: str) -> None:
    query = urllib.parse.urlencode({"match[]": '{__name__=~".+"}'})
    http_ok("POST", f"{vm}/api/v1/admin/tsdb/delete_series?{query}")


def vm_import(vm: str, series: list) -> None:
    series = dirty_series(series, DIRT["level"], DIRT["rng"])
    if not series:
        return
    body = "\n".join(json.dumps(item) for item in series)
    http_ok("POST", f"{vm}/api/v1/import", data=body, headers={"Content-Type": "application/json"})
    # Queries made before the import are cached and would hide the backfilled samples.
    http_ok("GET", f"{vm}/internal/resetRollupResultCache")


def vl_insert(vl: str, lines: list, headers=None) -> None:
    lines = dirty_lines(lines, DIRT["level"], DIRT["rng"])
    if not lines:
        return
    body = "\n".join(json.dumps(item) for item in lines)
    url = f"{vl}/insert/jsonline?_stream_fields=unit,host&_time_field=_time&_msg_field=_msg"
    hdrs = {"Content-Type": "application/json"}
    if headers:
        hdrs.update(headers)
    http_ok("POST", url, data=body, headers=hdrs)


def seed_kopia_metrics(vm: str, day: date) -> None:
    now = datetime.now(UTC)
    d0 = datetime.combine(day, dtime(0, 0), tzinfo=UTC)

    r0_start = d0 - timedelta(hours=1, minutes=20)
    r0_end = d0 + timedelta(hours=2, minutes=10)
    r1_start = d0 + timedelta(hours=23, minutes=39, seconds=34)
    r1_kill = r1_start + timedelta(seconds=21599)
    r1_vis = d0 + timedelta(days=1, hours=5, minutes=40)
    r2_start = d0 + timedelta(days=1, hours=5, minutes=41)
    r2_end = d0 + timedelta(days=1, hours=7, minutes=11, seconds=33)
    r2_vis = d0 + timedelta(days=1, hours=7, minutes=12)

    base = {"job": "kopia-backup", "instance": "nas"}
    out = []

    def add(name: str, labels: dict, segments: list) -> None:
        timestamps = []
        values = []
        for start, end, value in segments:
            if end <= start:
                continue
            t = start
            while t < end and t <= now:
                timestamps.append(epoch_ms(t))
                values.append(value)
                t += timedelta(seconds=120)
        if timestamps:
            out.append({
                "metric": {**base, **labels, "__name__": name},
                "values": values,
                "timestamps": timestamps,
            })

    add("kopia_backup_run_exit_code", {}, [
        (r0_end, r1_vis, 0),
        (r1_vis, r2_vis, 143),
        (r2_vis, now, 1),
    ])
    add("kopia_backup_run_duration_seconds", {}, [
        (r0_end, r1_vis, 9000),
        (r1_vis, r2_vis, 21599),
        (r2_vis, now, 5433),
    ])
    add("kopia_backup_run_start_timestamp_seconds", {}, [
        (r0_end, r1_vis, epoch_s(r0_start)),
        (r1_vis, r2_vis, epoch_s(r1_start)),
        (r2_vis, now, epoch_s(r2_start)),
    ])
    add("kopia_backup_last_success_timestamp_seconds", {}, [
        (r0_end, now, epoch_s(r0_end)),
    ])
    add("kopia_backup_mirror_success", {"mirror": "gdrive"}, [
        (r0_end, r1_vis, 1),
        (r1_vis, r2_vis, 1),
        (r2_vis, now, 0),
    ])
    add("kopia_backup_mirror_duration_seconds", {"mirror": "gdrive"}, [
        (r0_end, r1_vis, 5400),
        (r1_vis, r2_vis, 10970),
        (r2_vis, now, 5195),
    ])
    add("kopia_backup_mirror_success", {"mirror": "proton"}, [
        (r0_end, r1_vis, 1),
        (r1_vis, now, 0),
    ])
    add("kopia_backup_mirror_duration_seconds", {"mirror": "proton"}, [
        (r0_end, r1_vis, 1200),
        (r1_vis, now, 10625),
    ])

    snapshot_counts = {
        "r0": {"photos": 120000, "documents": 45000, "nextcloud": 8000},
        "r1": {"photos": 121500, "documents": 45500, "nextcloud": 8200},
        "r2": {"photos": 123000, "documents": 46000, "nextcloud": 8400},
    }
    for source in ("photos", "documents", "nextcloud"):
        add("kopia_backup_snapshot_files_total", {"source": source}, [
            (r0_end, r1_vis, snapshot_counts["r0"][source]),
            (r1_vis, r2_vis, snapshot_counts["r1"][source]),
            (r2_vis, now, snapshot_counts["r2"][source]),
        ])

    oom_time = d0 + timedelta(days=1, hours=7, minutes=35)
    timestamps = []
    values = []
    t = d0
    while t <= now:
        timestamps.append(epoch_ms(t))
        values.append(4 if t >= oom_time else 3)
        t += timedelta(seconds=60)
    if timestamps:
        out.append({
            "metric": {
                "__name__": "kube_pod_container_status_restarts_total",
                "namespace": "ai",
                "pod": "text-embeddings-7d9f8b6c4-x2x9q",
                "container": "text-embeddings",
            },
            "values": values,
            "timestamps": timestamps,
        })

    timestamps = []
    values = []
    t = d0
    while t <= now:
        timestamps.append(epoch_ms(t))
        values.append(int(6e9 + 1e9 * math.sin(2 * math.pi * t.timestamp() / 86400)))
        t += timedelta(seconds=60)
    if timestamps:
        out.append({
            "metric": {"__name__": "node_memory_MemAvailable_bytes", "instance": "nas"},
            "values": values,
            "timestamps": timestamps,
        })

    vm_import(vm, out)


def seed_kopia_logs(vl: str, day: date) -> None:
    rng = random.Random(7)
    d0 = datetime.combine(day, dtime(0, 0), tzinfo=UTC)
    now = datetime.now(UTC)

    kopia_lines = []
    k8s_lines = []
    host = "nas"
    unit = "kopia-backup.service"
    sources = ["photos", "documents", "nextcloud"]
    counts = {
        "r0": {"photos": 120000, "documents": 45000, "nextcloud": 8000},
        "r1": {"photos": 121500, "documents": 45500, "nextcloud": 8200},
        "r2": {"photos": 123000, "documents": 46000, "nextcloud": 8400},
    }

    def add_kopia(t: datetime, msg: str, run_id: str, level: str = "info") -> None:
        kopia_lines.append({
            "_time": rfc3339_ms(t),
            "_msg": msg,
            "host": host,
            "unit": unit,
            "run_id": run_id,
            "level": level,
        })

    def snapshots(start: datetime, run_id: str) -> None:
        for i, source in enumerate(sources):
            st = start + timedelta(minutes=10 * i)
            en = st + timedelta(minutes=10)
            add_kopia(st, f"snapshot {source} started", run_id)
            add_kopia(en, f"snapshot {source} done files={counts[run_id][source]}", run_id)

    def progress(name: str, start: datetime, end: datetime, run_id: str, slowing: bool = False) -> None:
        total = 0
        step = 0
        t = start + timedelta(minutes=10)
        while t < end:
            step += 1
            if slowing:
                total += max(1_000_000, rng.randrange(50_000_000, 150_000_000) // step)
            else:
                total += rng.randrange(50_000_000, 150_000_000)
            add_kopia(t, f"mirror {name} progress bytes={total} ", run_id)
            t += timedelta(minutes=10)

    r0_start = d0 - timedelta(hours=1, minutes=20)
    r0_end = d0 + timedelta(hours=2, minutes=10)
    add_kopia(r0_start, "starting kopia backup run", "r0")
    snapshots(r0_start, "r0")
    gdrive_start = r0_start + timedelta(minutes=40)
    gdrive_done = gdrive_start + timedelta(seconds=5400)
    proton_start = gdrive_done
    proton_done = proton_start + timedelta(seconds=1200)
    add_kopia(gdrive_start, "mirror gdrive started", "r0")
    progress("gdrive", gdrive_start, gdrive_done, "r0")
    add_kopia(gdrive_done, "mirror gdrive done in 5400s", "r0")
    add_kopia(proton_start, "mirror proton started", "r0")
    progress("proton", proton_start, proton_done, "r0")
    add_kopia(proton_done, "mirror proton done in 1200s", "r0")
    add_kopia(r0_end, "run finished ok", "r0")

    r1_start = d0 + timedelta(hours=23, minutes=39, seconds=34)
    r1_kill = r1_start + timedelta(seconds=21599)
    add_kopia(r1_start, "starting kopia backup run", "r1")
    snapshots(r1_start, "r1")
    gdrive_start = r1_start + timedelta(minutes=40)
    gdrive_done = gdrive_start + timedelta(seconds=10970)
    proton_start = gdrive_done
    add_kopia(gdrive_start, "mirror gdrive started", "r1")
    progress("gdrive", gdrive_start, gdrive_done, "r1")
    add_kopia(gdrive_done, "mirror gdrive done in 10970s", "r1")
    add_kopia(proton_start, "mirror proton started", "r1")
    progress("proton", proton_start, r1_kill, "r1", slowing=True)
    for offset in (30, 60):
        t = proton_start + timedelta(minutes=offset)
        if t < r1_kill:
            add_kopia(t, "proton: rate limited, retrying in 60s", "r1", level="warn")
    add_kopia(r1_kill, "kopia-backup.service: start operation timed out (TimeoutStartSec=6h). Terminating.", "r1", level="error")
    add_kopia(r1_kill, "kopia-backup.service: Failed with result 'timeout'. exit 143", "r1", level="error")

    r2_start = d0 + timedelta(days=1, hours=5, minutes=41)
    r2_end = d0 + timedelta(days=1, hours=7, minutes=11, seconds=33)
    add_kopia(r2_start, "starting kopia backup run", "r2")
    snapshots(r2_start, "r2")
    gdrive_start = r2_start + timedelta(minutes=40)
    add_kopia(gdrive_start, "mirror gdrive started", "r2")
    progress("gdrive", gdrive_start, r2_end, "r2")
    add_kopia(r2_end, "mirror gdrive failed: context deadline exceeded", "r2", level="error")
    add_kopia(r2_end, "run finished with errors, exit 1", "r2", level="error")

    pods = [
        ("kube-system", "ingress-nginx-controller-abc123", "ingress-nginx"),
        ("kube-system", "coredns-xyz789", "coredns"),
        ("ai", "text-embeddings-7d9f8b6c4-x2x9q", "text-embeddings"),
        ("immich", "immich-server-123456", "immich-server"),
    ]
    messages = [
        "container started",
        "health check ok",
        "request handled",
        "log rotated",
        "ready",
    ]
    span = max(1.0, (now - d0).total_seconds())
    for _ in range(300):
        ns, pod, container = rng.choice(pods)
        t = d0 + timedelta(seconds=rng.uniform(0, span))
        k8s_lines.append({
            "_time": rfc3339_ms(t),
            "_msg": rng.choice(messages),
            "level": "info",
            "kubernetes.namespace_name": ns,
            "kubernetes.pod_name": pod,
            "kubernetes.container_name": container,
            "host": "k3s-node1",
            "unit": "containerd",
        })

    oom_time = d0 + timedelta(days=1, hours=7, minutes=35)
    k8s_lines.append({
        "_time": rfc3339_ms(oom_time),
        "_msg": "OOMKilled: container text-embeddings exceeded memory limit",
        "level": "error",
        "kubernetes.namespace_name": "ai",
        "kubernetes.pod_name": "text-embeddings-7d9f8b6c4-x2x9q",
        "kubernetes.container_name": "text-embeddings",
        "host": "k3s-node1",
        "unit": "containerd",
    })

    kopia_lines.sort(key=lambda item: item["_time"])
    k8s_lines.sort(key=lambda item: item["_time"])
    vl_insert(vl, kopia_lines, headers={"AccountID": "0", "ProjectID": "1"})
    vl_insert(vl, k8s_lines)


def seed_immich_metrics(vm: str, day: date) -> None:
    now = datetime.now(UTC)
    d0 = datetime.combine(day, dtime(0, 0), tzinfo=UTC)
    d1 = d0 + timedelta(days=1)
    pvc_start = d1 + timedelta(hours=2)
    pvc_end = d1 + timedelta(hours=6, minutes=12)
    panic_time = d1 + timedelta(hours=6, minutes=12, seconds=7)
    oom_time = d1 + timedelta(hours=6, minutes=20)
    capacity = 20 * 2 ** 30
    base_free = 9 * 2 ** 30
    rng_pvc = random.Random(11)

    restart_times = [
        d1 + timedelta(hours=6, minutes=13),
        d1 + timedelta(hours=6, minutes=15),
        d1 + timedelta(hours=6, minutes=19),
        d1 + timedelta(hours=6, minutes=27),
        d1 + timedelta(hours=6, minutes=43),
        d1 + timedelta(hours=7, minutes=15),
    ]
    last = restart_times[-1]
    while last + timedelta(minutes=30) <= now:
        last += timedelta(minutes=30)
        restart_times.append(last)

    active_restarts = []
    for t in restart_times:
        if t <= now:
            active_restarts.append(t)

    out = []

    def add_series(name, labels, values, timestamps):
        if not values:
            return
        metric = {"__name__": name}
        for key, value in labels.items():
            metric[key] = value
        out.append({"metric": metric, "values": values, "timestamps": timestamps})

    available_values = []
    available_ts = []
    capacity_values = []
    capacity_ts = []
    t = d0
    while t <= now:
        if t < pvc_start:
            available = int(base_free + rng_pvc.uniform(-0.02 * base_free, 0.02 * base_free))
        elif t <= pvc_end:
            fraction = (t - pvc_start).total_seconds() / (pvc_end - pvc_start).total_seconds()
            available = int(base_free * (1 - fraction))
        else:
            available = 0
        available_values.append(available)
        available_ts.append(epoch_ms(t))
        capacity_values.append(capacity)
        capacity_ts.append(epoch_ms(t))
        t += timedelta(seconds=60)

    add_series(
        "kubelet_volume_stats_available_bytes",
        {"namespace": "immich", "persistentvolumeclaim": "data-immich-postgres-0"},
        available_values,
        available_ts,
    )
    add_series(
        "kubelet_volume_stats_capacity_bytes",
        {"namespace": "immich", "persistentvolumeclaim": "data-immich-postgres-0"},
        capacity_values,
        capacity_ts,
    )

    restart_values = []
    restart_ts = []
    t = d0
    while t <= now:
        count = 0
        for rt in active_restarts:
            if rt <= t:
                count += 1
            else:
                break
        restart_values.append(count)
        restart_ts.append(epoch_ms(t))
        t += timedelta(seconds=60)

    add_series(
        "kube_pod_container_status_restarts_total",
        {"namespace": "immich", "pod": "immich-postgres-0", "container": "postgres"},
        restart_values,
        restart_ts,
    )

    v200_values = []
    v200_ts = []
    v500_values = []
    v500_ts = []
    panic_value_200 = int(40 * (panic_time - d0).total_seconds() / 60)
    t = d0
    while t <= now:
        if t < panic_time:
            v200 = int(40 * (t - d0).total_seconds() / 60)
            v500 = 0
        else:
            v200 = panic_value_200
            v500 = int(40 * (t - panic_time).total_seconds() / 60)
        v200_values.append(v200)
        v200_ts.append(epoch_ms(t))
        v500_values.append(v500)
        v500_ts.append(epoch_ms(t))
        t += timedelta(seconds=60)

    add_series(
        "http_requests_total",
        {"namespace": "immich", "service": "immich-server", "code": "200"},
        v200_values,
        v200_ts,
    )
    add_series(
        "http_requests_total",
        {"namespace": "immich", "service": "immich-server", "code": "500"},
        v500_values,
        v500_ts,
    )

    decoy_restart_values = []
    decoy_restart_ts = []
    t = d0
    while t <= now:
        value = 4 if t >= oom_time else 3
        decoy_restart_values.append(value)
        decoy_restart_ts.append(epoch_ms(t))
        t += timedelta(seconds=60)

    add_series(
        "kube_pod_container_status_restarts_total",
        {"namespace": "ai", "pod": "text-embeddings-7d9f8b6c4-x2x9q", "container": "text-embeddings"},
        decoy_restart_values,
        decoy_restart_ts,
    )

    memory_values = []
    memory_ts = []
    t = d0
    while t <= now:
        offset = (t - d0).total_seconds()
        value = int(6e9 + 1e9 * math.sin(2 * math.pi * offset / 86400))
        memory_values.append(value)
        memory_ts.append(epoch_ms(t))
        t += timedelta(seconds=60)

    add_series(
        "node_memory_MemAvailable_bytes",
        {"instance": "nas"},
        memory_values,
        memory_ts,
    )

    vm_import(vm, out)


def seed_immich_logs(vl: str, day: date) -> None:
    now = datetime.now(UTC)
    d0 = datetime.combine(day, dtime(0, 0), tzinfo=UTC)
    d1 = d0 + timedelta(days=1)
    scan_start = d1 + timedelta(hours=2)
    scan_end = d1 + timedelta(hours=6, minutes=12)
    warn_start = d1 + timedelta(hours=4, minutes=30)
    panic_time = d1 + timedelta(hours=6, minutes=12, seconds=7)
    oom_time = d1 + timedelta(hours=6, minutes=20)

    server_pod = "immich-server-5c8d7f9b4-k2m7p"
    microservices_pod = "immich-microservices-6f4b8c7d5-q9w3e"
    postgres_pod = "immich-postgres-0"
    embeddings_pod = "text-embeddings-7d9f8b6c4-x2x9q"

    entries = []

    def add_line(t, level, namespace, pod, container, msg):
        if t <= now:
            entries.append(
                (
                    t,
                    {
                        "_time": rfc3339_ms(t),
                        "_msg": msg,
                        "level": level,
                        "kubernetes.namespace_name": namespace,
                        "kubernetes.pod_name": pod,
                        "kubernetes.container_name": container,
                        "host": "k3s-node1",
                        "unit": "containerd",
                    },
                )
            )

    add_line(
        scan_start,
        "info",
        "immich",
        microservices_pod,
        "immich-microservices",
        "library scan started library=family-photos assets=48213",
    )

    total_steps = int((scan_end - scan_start).total_seconds() // 300)
    i = 1
    while i <= total_steps:
        t = scan_start + timedelta(minutes=5 * i)
        if t > scan_end or t > now:
            break
        n = int(31000 * i / total_steps)
        m = int(n * 0.25)
        add_line(
            t,
            "info",
            "immich",
            microservices_pod,
            "immich-microservices",
            f"library scan progress processed={n} new_assets={m}",
        )
        i += 1

    t = warn_start
    while t < panic_time and t <= now:
        add_line(
            t,
            "warn",
            "immich",
            postgres_pod,
            "postgres",
            "LOG:  checkpoints are occurring too frequently (24 seconds apart)",
        )
        t += timedelta(minutes=15)

    add_line(
        panic_time,
        "error",
        "immich",
        postgres_pod,
        "postgres",
        'PANIC:  could not write to file "pg_wal/xlogtemp.2741": No space left on device',
    )
    add_line(
        panic_time + timedelta(seconds=1),
        "info",
        "immich",
        postgres_pod,
        "postgres",
        "LOG:  server process (PID 2741) was terminated by signal 6: Aborted",
    )
    add_line(
        panic_time + timedelta(seconds=2),
        "info",
        "immich",
        postgres_pod,
        "postgres",
        "LOG:  database system is shut down",
    )

    restart_times = [
        d1 + timedelta(hours=6, minutes=13),
        d1 + timedelta(hours=6, minutes=15),
        d1 + timedelta(hours=6, minutes=19),
        d1 + timedelta(hours=6, minutes=27),
        d1 + timedelta(hours=6, minutes=43),
        d1 + timedelta(hours=7, minutes=15),
    ]
    last = restart_times[-1]
    while last + timedelta(minutes=30) <= now:
        last += timedelta(minutes=30)
        restart_times.append(last)

    last_known = panic_time.strftime("%Y-%m-%d %H:%M:%S UTC")
    i = 0
    for t in restart_times:
        if t > now:
            break
        pid = 2741 + i
        add_line(
            t,
            "info",
            "immich",
            postgres_pod,
            "postgres",
            f"LOG:  database system was interrupted; last known up at {last_known}",
        )
        add_line(
            t,
            "error",
            "immich",
            postgres_pod,
            "postgres",
            f'FATAL:  could not write to file "pg_wal/xlogtemp.{pid}": No space left on device',
        )
        i += 1

    rng_server = random.Random(13)
    server_messages = [
        "GET /api/assets 200",
        "GET /api/timeline/buckets 200",
        "POST /api/assets 201",
    ]
    t = d0
    while t < panic_time and t <= now:
        add_line(t, "info", "immich", server_pod, "immich-server", rng_server.choice(server_messages))
        t += timedelta(minutes=2)

    t = panic_time
    while t <= now:
        add_line(
            t,
            "error",
            "immich",
            server_pod,
            "immich-server",
            "Error: connect ECONNREFUSED 10.43.12.7:5432",
        )
        add_line(
            t,
            "error",
            "immich",
            server_pod,
            "immich-server",
            "GET /api/assets 500 Internal Server Error",
        )
        t += timedelta(minutes=2)

    add_line(
        oom_time,
        "error",
        "ai",
        embeddings_pod,
        "text-embeddings",
        "OOMKilled: container text-embeddings exceeded memory limit",
    )

    rng = random.Random(7)
    noise_pods = [
        ("kube-system", "coredns-xyz789", "coredns"),
        ("kube-system", "ingress-nginx-controller-abc123", "ingress-nginx"),
    ]
    noise_messages = ["health check ok", "request handled", "ready"]
    if now >= d0:
        span = (now - d0).total_seconds()
        for i in range(200):
            if span > 0:
                t = d0 + timedelta(seconds=span * i / 199)
                if t > now:
                    t = now
            else:
                t = d0
            ns, pod, container = rng.choice(noise_pods)
            msg = rng.choice(noise_messages)
            add_line(t, "info", ns, pod, container, msg)

    entries.sort(key=lambda item: item[0])
    lines = []
    for _, line in entries:
        lines.append(line)
    vl_insert(vl, lines)



def dirty_series(series: list, level: int, rng: random.Random) -> list:
    if level <= 0:
        return series
    p = min(0.15 * level, 0.6)
    drop_labels = ("job", "namespace", "pod", "instance", "service", "container")
    renames = {
        "namespace": ("kubernetes_namespace", "k8s_namespace", "ns", "exported_namespace"),
        "pod": ("pod_name", "kubernetes_pod_name"),
        "job": ("scrape_job", "exported_job"),
        "service": ("svc", "app"),
        "instance": ("host", "node"),
    }
    out = []
    for item in series:
        metric = dict(item.get("metric", {}))
        values = list(item.get("values", []))
        timestamps = list(item.get("timestamps", []))
        if rng.random() < p:
            present = [key for key in drop_labels if key in metric]
            if present:
                del metric[rng.choice(present)]
        if rng.random() < p:
            present = [key for key in renames if key in metric]
            if present:
                old = rng.choice(present)
                metric[rng.choice(renames[old])] = metric.pop(old)
        if rng.random() < p:
            keys = [key for key in metric if key != "__name__"]
            if keys:
                key = rng.choice(keys)
                value = str(metric[key])
                op = rng.randint(0, 4)
                if op == 0:
                    metric[key] = value + "-prod"
                elif op == 1:
                    metric[key] = value + "-v2"
                elif op == 2:
                    metric[key] = value[:1].upper() + value[1:] if value else value
                elif op == 3:
                    metric[key] = value.split("-", 1)[0]
                else:
                    metric[key] = value.replace("-", "_")
        if rng.random() < p and len(values) > 40:
            original_len = len(values)
            for _ in range(rng.randint(1, 3)):
                run_len = max(1, int(original_len * rng.uniform(0.05, 0.15)))
                if run_len < len(values):
                    start = rng.randint(0, len(values) - run_len)
                    del values[start:start + run_len]
                    del timestamps[start:start + run_len]
        out.append({"metric": metric, "values": values, "timestamps": timestamps})
    return out


def dirty_lines(lines: list, level: int, rng: random.Random) -> list:
    if level <= 0:
        return lines
    p = min(0.15 * level, 0.6)
    drop_fields = (
        "kubernetes.namespace_name",
        "kubernetes.pod_name",
        "kubernetes.container_name",
        "level",
        "run_id",
        "host",
        "unit",
    )
    renames = {
        "kubernetes.namespace_name": ("namespace", "k8s.ns", "kubernetes_namespace"),
        "kubernetes.pod_name": ("pod", "k8s.pod"),
        "level": ("severity", "lvl", "log.level"),
    }
    level_values = {
        "error": ("ERROR", "err", "E", "3", "fatal"),
        "warn": ("WARNING", "warning", "W", "4"),
        "info": ("INFO", "I", "6", "notice"),
    }
    out = []
    for line in lines:
        new_line = dict(line)
        if rng.random() < p:
            present = [key for key in drop_fields if key in new_line]
            if present:
                del new_line[rng.choice(present)]
        if rng.random() < p:
            present = [key for key in renames if key in new_line]
            if present:
                old = rng.choice(present)
                new_line[rng.choice(renames[old])] = new_line.pop(old)
        if rng.random() < p:
            for key in ("level", "severity", "lvl", "log.level"):
                if key in new_line:
                    value = str(new_line[key]).lower()
                    if value in level_values:
                        new_line[key] = rng.choice(level_values[value])
                    break
        if rng.random() < p and "_time" in new_line:
            text = str(new_line["_time"])
            if text.endswith("Z"):
                text = text[:-1] + "+00:00"
            try:
                dt = datetime.fromisoformat(text)
                dt = dt + timedelta(seconds=rng.uniform(-5, 5))
                new_line["_time"] = rfc3339_ms(dt)
            except ValueError:
                pass
        out.append(new_line)
        if rng.random() < p:
            out.append(dict(new_line))
    return sorted(out, key=lambda item: str(item.get("_time", "")))


def seed_noise(vm: str, vl: str, day: date, scale: int, rng: random.Random) -> None:
    if scale <= 0:
        return
    d0 = datetime(day.year, day.month, day.day, tzinfo=UTC)
    now = datetime.now(UTC)
    if now < d0:
        return
    teams = ["payments", "search", "checkout", "identity", "catalog", "ml", "data", "platform", "growth", "ads"]
    adjectives = ["blue", "fast", "core", "legacy", "edge", "shadow", "new", "old"]
    nouns = [
        "api", "gateway", "worker", "indexer", "cache", "router", "scheduler", "ingest",
        "billing", "auth", "photo", "media", "storage", "db", "queue", "sync", "backup", "proxy",
    ]
    suffixes = ["svc", "service", "daemon", "job", "consumer", "v2", "app"]
    prefixes = ["app", "svc", "legacy", "go", "jvm", "http", "grpc", "process", "custom"]
    whats = [
        "requests_total", "errors_total", "latency_seconds", "queue_depth",
        "bytes", "connections", "restarts_total", "up",
    ]
    services = []
    for _ in range(scale * 50):
        team = rng.choice(teams)
        namespace = team + rng.choice(["", "-prod", "-staging", "-eu", "-us"])
        if rng.random() < 0.5:
            name = f"{rng.choice(adjectives)}-{rng.choice(nouns)}"
        else:
            name = f"{rng.choice(nouns)}-{rng.choice(suffixes)}"
        pod = name + "-" + "".join(rng.choice("abcdefghijklmnopqrstuvwxyz0123456789") for _ in range(5))
        endpoints = [f"/api/{noun}" for noun in rng.sample(nouns, rng.randint(1, 5))]
        spike_start = 0 if rng.random() < 0.05 else None
        services.append({
            "name": name,
            "namespace": namespace,
            "pod": pod,
            "has_job": rng.random() >= 0.2,
            "endpoints": endpoints,
            "spike_start": spike_start,
        })
    timestamps = []
    current = d0
    step = timedelta(seconds=300)
    while current <= now:
        timestamps.append(epoch_ms(current))
        current += step
    if not timestamps:
        return
    for service in services:
        if service["spike_start"] is not None:
            service["spike_start"] = rng.randint(0, len(timestamps) - 4) if len(timestamps) >= 4 else 0
    pool = [f"{rng.choice(prefixes)}_{rng.choice(nouns)}_{rng.choice(whats)}" for _ in range(scale * 20)]
    if not any(name.endswith("errors_total") for name in pool):
        pool[0] = f"{rng.choice(prefixes)}_{rng.choice(nouns)}_errors_total"
    metric_batch = []
    for service in services:
        metric_names = rng.sample(pool, rng.randint(1, 4))
        if service["spike_start"] is not None and not any(name.endswith("errors_total") for name in metric_names):
            metric_names[0] = rng.choice([name for name in pool if name.endswith("errors_total")])
        for metric_name in metric_names:
            for endpoint in service["endpoints"]:
                labels = {
                    "__name__": metric_name,
                    "namespace": service["namespace"],
                    "pod": service["pod"],
                    "endpoint": endpoint,
                }
                if service["has_job"]:
                    labels["job"] = service["name"]
                if metric_name.endswith("_total"):
                    value = rng.randint(0, 1000)
                    values = []
                    for index, _ in enumerate(timestamps):
                        if (
                            service["spike_start"] is not None
                            and metric_name.endswith("errors_total")
                            and service["spike_start"] <= index < service["spike_start"] + 4
                        ):
                            value += rng.randint(1000, 10000)
                        else:
                            value += rng.randint(0, 100)
                        values.append(value)
                else:
                    base = rng.uniform(0, 1000)
                    value = base
                    values = []
                    for _ in timestamps:
                        value += rng.uniform(-10, 10) + (base - value) * 0.05
                        if value < 0:
                            value = 0.0
                        values.append(value)
                metric_batch.append({"metric": labels, "values": values, "timestamps": timestamps})
                if len(metric_batch) >= 500:
                    vm_import(vm, metric_batch)
                    metric_batch = []
    if metric_batch:
        vm_import(vm, metric_batch)
    total_seconds = (now - d0).total_seconds()
    service_names = [service["name"] for service in services]
    template_weights = [0, 1, 3, 4, 7, 8, 0, 1, 3, 4, 7, 8, 2, 5, 6, 9, 10]
    log_batch = []
    for _ in range(scale * 4000):
        offset = rng.uniform(0, total_seconds) if total_seconds > 0 else 0.0
        dt = d0 + timedelta(seconds=offset)
        if dt > now:
            dt = now
        service = rng.choice(services)
        noun = rng.choice(nouns)
        template = rng.choice(template_weights)
        if template == 0:
            msg = f"GET /api/{noun} 200 {rng.randint(1, 5000)}ms"
            level = "info"
        elif template == 1:
            msg = f"POST /api/{noun} 201"
            level = "info"
        elif template == 2:
            msg = "connection reset by peer"
            level = "warn"
        elif template == 3:
            msg = f"retrying request attempt={rng.randint(1, 10)}"
            level = "info"
        elif template == 4:
            msg = f"cache miss key={''.join(rng.choice('0123456789abcdef') for _ in range(16))}"
            level = "info"
        elif template == 5:
            msg = f"timeout calling {rng.choice(service_names)}"
            level = "warn"
        elif template == 6:
            msg = f"slow query took {rng.randint(100, 10000)}ms"
            level = "warn"
        elif template == 7:
            msg = f"user {rng.randint(100000, 999999)} logged in"
            level = "info"
        elif template == 8:
            msg = f"job {rng.choice(nouns)} finished in {rng.randint(1, 300)}s"
            level = "info"
        elif template == 9:
            msg = f"WARN disk usage at {rng.randint(40, 85)}%"
            level = "warn"
        else:
            msg = f"ERROR failed to process message id={''.join(rng.choice('0123456789abcdef') for _ in range(16))}"
            level = "error"
        line = {"_time": rfc3339_ms(dt), "_msg": msg, "level": level}
        if rng.random() < 0.1:
            line["host"] = f"vm-{rng.randint(1, max(1, scale * 5))}"
            line["unit"] = f"{service['name']}.service"
        else:
            line["kubernetes.namespace_name"] = service["namespace"]
            line["kubernetes.pod_name"] = service["pod"]
            line["kubernetes.container_name"] = service["name"]
            line["host"] = f"k8s-node-{rng.randint(1, max(1, scale * 5))}"
            line["unit"] = "containerd"
        log_batch.append(line)
        if len(log_batch) >= 20000:
            vl_insert(vl, log_batch)
            log_batch = []
    if log_batch:
        vl_insert(vl, log_batch)


SEEDERS = {
    "kopia-timeout": (seed_kopia_metrics, seed_kopia_logs),
    "immich-disk-full": (seed_immich_metrics, seed_immich_logs),
}


def seed(name: str, args) -> None:
    load_scenario(name)
    if name not in SEEDERS:
        die(f"no seeder for scenario {name}")
    seed_metrics, seed_logs = SEEDERS[name]
    day = datetime.now(UTC).date() - timedelta(days=2)
    DIRT["level"] = args.dirt
    DIRT["rng"] = random.Random(args.seed)
    STATE.write_text(
        json.dumps({"day": day.isoformat(), "scenario": name, "dirt": args.dirt, "scale": args.scale, "seed": args.seed}, indent=2) + "\n",
        encoding="utf-8",
    )
    vm_delete(args.vm)
    print("warning: VictoriaLogs cannot be wiped; re-seed duplicates logs unless: docker compose -f dev/compose.yaml rm -sf victorialogs")
    seed_metrics(args.vm, day)
    seed_logs(args.vl, day)
    seed_noise(args.vm, args.vl, day, args.scale, DIRT["rng"])


def run_scenario(name: str, args) -> None:
    scenario = load_scenario(name)
    day = read_day()
    jar = http.cookiejar.CookieJar()

    # The login redirects to the UI, which this server does not serve: only the cookie matters,
    # and /api/me below fails if it was not set.
    http_request("GET", f"{args.basile}/auth/dev-login", jar=jar)
    me = json.loads(http_ok("GET", f"{args.basile}/api/me", jar=jar))
    csrf = me.get("csrf_token")
    if not csrf:
        die("missing csrf_token")

    def hdrs() -> dict:
        return {"x-csrf-token": csrf, "Content-Type": "application/json"}

    status, body = http_request("POST", f"{args.basile}/api/teams", data={"name": "sim"}, headers=hdrs(), jar=jar)
    if 200 <= status < 300:
        team = json.loads(body)
        team_id = team.get("id")
    elif status in (400, 409):
        teams = json.loads(http_ok("GET", f"{args.basile}/api/teams", jar=jar))
        team_id = next((item.get("id") for item in teams if item.get("name") == "sim"), None)
    else:
        die(f"HTTP {status} POST /api/teams: {body}")
    if not team_id:
        die("team sim not found")

    http_ok("PUT", f"{args.basile}/api/teams/{team_id}/groups", data=[{"group": "dev", "role": "operator"}], headers=hdrs(), jar=jar)

    for source in scenario["sources"]:
        # Listing the tools fills the catalog; the policy has nothing to allow before it.
        http_ok("GET", f"{args.basile}/api/mcp/{source}/tools", jar=jar)
        policy = {
            "team_id": None,
            "switches": {"read": True, "write": False, "destructive": False},
            # Without `series` and `hits` no adapter matches, so Limier takes the generic path.
            "overrides": {"series": False, "hits": False} if args.generic else {},
        }
        http_ok("PUT", f"{args.basile}/api/mcp/{source}/policy", data=policy, headers=hdrs(), jar=jar)
        policy["team_id"] = str(team_id)
        http_ok("PUT", f"{args.basile}/api/mcp/{source}/policy", data=policy, headers=hdrs(), jar=jar)

    # Learned aliases and cached source answers would carry one run's findings into the next:
    # every run is measured cold, unless --warm measures what the previous run learned.
    if args.warm:
        psql_query(args.db, "TRUNCATE source_cache")
    else:
        psql_query(args.db, "TRUNCATE entity_alias, entity_relation, entity, source_cache, source_note")

    question = scenario["question"]
    question = question.replace("{day}", day.strftime("%d/%m"))
    question = question.replace("{next_day}", (day + timedelta(days=1)).strftime("%d/%m"))

    body = http_ok(
        "POST",
        f"{args.basile}/api/cases",
        data={"team_id": team_id, "question": question, "connectors": scenario["sources"], "full": args.full},
        headers=hdrs(),
        jar=jar,
    )
    case = json.loads(body)
    case_id = case.get("id")
    if not case_id:
        print(body)
        return
    case_id = validate_uuid(case_id)

    deadline = time.monotonic() + args.timeout
    while True:
        status = psql_query(args.db, f"select status from run where case_id = '{case_id}' order by created_at desc limit 1")
        if status and status not in ("queued", "running"):
            break
        if time.monotonic() >= deadline:
            die(f"timeout waiting for case {case_id}")
        time.sleep(5)

    print(case_id)
    score_case(case_id, name, scenario, args.db, generic=args.generic, warm=args.warm, full=args.full)
    if args.follow_up:
        follow_up(args, jar, hdrs(), case_id, scenario["sources"])


def follow_up(args, jar, headers: dict, case_id: str, sources: list) -> None:
    """Ask one follow-up on the finished case and print what that turn cost and answered."""
    data = {"question": args.follow_up, "connectors": sources, "dig": args.dig}
    http_ok("POST", f"{args.basile}/api/cases/{case_id}/runs", data=data, headers=headers, jar=jar)
    deadline = time.monotonic() + args.timeout
    while True:
        row = psql_query(args.db, f"select id, status from run where case_id = '{case_id}' order by created_at desc limit 1")
        run_id, status = row.split("|")
        if status not in ("queued", "running"):
            break
        if time.monotonic() >= deadline:
            die(f"timeout waiting for the follow-up of case {case_id}")
        time.sleep(5)
    run_id = validate_uuid(run_id)
    used = json.loads(psql_query(args.db, f"select used from run where id = '{run_id}'") or "{}")
    kinds = psql_query(args.db, f"select kind, count(*) from run_step where run_id = '{run_id}' group by kind order by kind")
    print(f"follow-up dig={str(args.dig).lower()} status={status} used={json.dumps(used)}")
    print("steps: " + ", ".join(line.replace("|", "=") for line in kinds.splitlines() if line))
    print(psql_query(args.db, f"select conclusion from run where id = '{run_id}'"))


def score_case(case_id: str, name: str, scenario: dict, db: str, generic: bool = False, warm: bool = False, full: bool = False) -> None:
    case_id = validate_uuid(case_id)
    run_id = psql_query(db, f"select id from run where case_id = '{case_id}' order by created_at desc limit 1")
    if not run_id:
        die(f"no run found for case {case_id}")
    run_id = validate_uuid(run_id)

    status = psql_query(db, f"select status from run where id = '{run_id}'")
    used_raw = psql_query(db, f"select used from run where id = '{run_id}'")
    conclusion = psql_query(db, f"select conclusion from run where id = '{run_id}'")
    evidence_raw = psql_query(db, f"select source, count(*) from evidence where run_id = '{run_id}' group by source")

    evidence = {}
    for line in evidence_raw.splitlines():
        if not line:
            continue
        source, count = line.rsplit("|", 1)
        evidence[source] = int(count)

    try:
        used = json.loads(used_raw) if used_raw else {}
    except json.JSONDecodeError:
        used = {}

    low = conclusion.lower()
    # A keyword in Suggestions or Limits is not a finding: only the named sections count.
    sections = re.split(r"^## +", low, flags=re.M)
    cause_text = "\n".join(
        part for part in sections
        if any(part.startswith(name) for name in scenario.get("root_cause_sections", []))
    ) or low
    root_cause = all(any(term in cause_text for term in group) for group in scenario.get("root_cause_all", []))
    secondary = any(
        all(any(term in line for term in group) for group in scenario.get("secondary_sentence_all", []))
        for line in re.split(r"\n|\.\s", low)
    )
    forbidden_hits = [term for term in scenario.get("forbidden", []) if term in cause_text]
    cited = len(set(re.findall(r"\[E-\d+\]", conclusion)))
    decisive = scenario.get("decisive_evidence")
    decisive_found = bool(decisive) and psql_query(
        db,
        "select count(*) from evidence where run_id = '%s' and source = '%s' and position('%s' in raw::text) > 0"
        % (run_id, decisive["source"].replace("'", "''"), decisive["term"].replace("'", "''")),
    ) not in ("", "0")
    score = (
        int(root_cause) * 5
        + int(secondary) * 2
        + int(decisive_found) * 2
        + (1 if cited >= 2 else 0)
        - 2 * len(forbidden_hits)
    )

    result = {
        "status": status,
        "used": used,
        "root_cause": root_cause,
        "secondary": secondary,
        "forbidden_hits": forbidden_hits,
        "cited": cited,
        "evidence_by_source": evidence,
        "decisive_found": decisive_found,
        "score": score,
    }
    print(json.dumps(result, indent=2))
    print(
        f"{name} score={score}/10 "
        f"root_cause={str(root_cause).lower()} "
        f"secondary={str(secondary).lower()} "
        f"forbidden={json.dumps(forbidden_hits)} "
        f"decisive={str(decisive_found).lower()} "
        f"cited={cited} "
        f"tokens={used.get('tokens', 0)} "
        f"seconds={used.get('seconds', 0)}"
    )

    seeded = json.loads(STATE.read_text(encoding="utf-8")) if STATE.exists() else {}
    record = {**result, "dirt": seeded.get("dirt", 0), "scale": seeded.get("scale", 0), "generic": generic, "warm": warm, "full": full, "scenario": name, "case_id": case_id, "time": datetime.now(UTC).isoformat()}
    with RESULTS.open("a", encoding="utf-8") as fh:
        fh.write(json.dumps(record) + "\n")


def main() -> None:
    parser = argparse.ArgumentParser()
    sub = parser.add_subparsers(dest="cmd", required=True)

    p_seed = sub.add_parser("seed")
    p_seed.add_argument("scenario")
    p_seed.add_argument("--vm", default="http://127.0.0.1:18428")
    p_seed.add_argument("--vl", default="http://127.0.0.1:19428")
    p_seed.add_argument("--dirt", type=int, choices=range(4), default=0, help="0 clean to 3 badly labelled")
    p_seed.add_argument("--scale", type=int, default=0, help="unrelated services, 50 per unit")
    p_seed.add_argument("--seed", type=int, default=1)

    p_run = sub.add_parser("run")
    p_run.add_argument("scenario")
    p_run.add_argument("--basile", default="http://127.0.0.1:8097")
    p_run.add_argument("--db", default="basile_sim")
    p_run.add_argument("--timeout", type=int, default=900)
    p_run.add_argument("--full", action="store_true", help="ask for the full analysis instead of a chat turn")
    p_run.add_argument("--generic", action="store_true", help="hide the adapter tools to measure the generic path")
    p_run.add_argument("--warm", action="store_true", help="keep what earlier runs learned (the source cache is still cleared)")
    p_run.add_argument("--follow-up", help="ask this follow-up once the run ends and report its cost")
    p_run.add_argument("--dig", action="store_true", help="let the follow-up fetch new data")

    p_score = sub.add_parser("score")
    p_score.add_argument("case_id")
    p_score.add_argument("scenario")
    p_score.add_argument("--db", default="basile_sim")

    args = parser.parse_args()
    if args.cmd == "seed":
        seed(args.scenario, args)
    elif args.cmd == "run":
        run_scenario(args.scenario, args)
    elif args.cmd == "score":
        score_case(args.case_id, args.scenario, load_scenario(args.scenario), args.db)


if __name__ == "__main__":
    main()
