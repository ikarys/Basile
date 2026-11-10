"""Seed a local Elasticsearch with ~400 heterogeneous log indices.
Run: python3 dev/elasticsearch/seed.py [--url URL] [--reset]"""
import argparse
import json
import random
import urllib.request
from datetime import datetime, timedelta, timezone

random.seed(42)

SERVICES = [
    "checkout", "payment", "cart", "catalog", "search", "inventory",
    "shipping", "pricing", "auth", "users", "notifications", "email",
    "recommendations", "reviews", "orders", "invoices", "refunds", "fraud",
    "gateway", "cdn-edge", "ingress-nginx", "coredns", "kube-apiserver",
    "postgres-main", "redis-cache", "kafka", "batch-reports", "etl-nightly",
]
LEGACY = ["legacy-app-logs", "old-audit", "test-index-do-not-use"]
INDEX_PATTERNS = [
    "logs-{service}-{date}", "app-{service}-{date}", "k8s-{service}-{date}",
    "access-{service}-{date}", "java-{service}-{date}",
]
DATE_FORMATS = ["%Y.%m.%d", "%Y-%m-%d", "%Y%m%d", "%Y.%m.%d", "%Y.%m.%d"]
TIME_FIELDS = ["@timestamp", "timestamp", "time", "@timestamp", "ts"]
TIME_FORMATS = [
    "date_optional_time", "epoch_millis", "date_optional_time",
    "date_optional_time", "date_optional_time",
]
INCIDENT = {"checkout", "payment", "postgres-main", "gateway"}
USER_AGENTS = [
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36",
    "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) Safari/605.1.15",
    "curl/8.4.0",
    "python-requests/2.31.0",
]
PATHS = [
    "/api/checkout", "/api/cart", "/api/items/1001", "/api/search?q=shoes",
    "/api/user/42", "/api/inventory", "/api/orders/77", "/health",
]
CLASSES = ["OrderService", "PaymentClient", "InventoryRepo", "SessionFilter", "ReportJob"]


def http(base, method, path, payload=None, content_type="application/json"):
    data = None
    if payload is not None:
        data = payload if isinstance(payload, bytes) else json.dumps(payload).encode()
    req = urllib.request.Request(base + path, data=data, method=method)
    if data:
        req.add_header("Content-Type", content_type)
    try:
        with urllib.request.urlopen(req, timeout=30) as resp:
            body = resp.read()
    except urllib.request.HTTPError as exc:
        body = exc.read()
        if method == "PUT" and exc.code == 400 and b"resource_already_exists_exception" in body:
            return {}
        if method == "DELETE" and exc.code == 404:
            return {}
        raise
    return json.loads(body) if body else {}


def create_index(base, index, family):
    if family is None:
        field, fmt = "@timestamp", "date_optional_time"
    else:
        field, fmt = TIME_FIELDS[family], TIME_FORMATS[family]
    body = {
        "settings": {"number_of_replicas": 0, "number_of_shards": 1},
        "mappings": {"properties": {field: {"type": "date", "format": fmt}}},
    }
    http(base, "PUT", f"/{index}", body)


def bulk(base, index, docs):
    lines = []
    for doc in docs:
        lines.append(json.dumps({"index": {"_index": index}}))
        lines.append(json.dumps(doc))
    resp = http(base, "POST", "/_bulk", ("\n".join(lines) + "\n").encode(), "application/x-ndjson")
    if resp.get("errors"):
        for item in resp.get("items", []):
            for action in item.values():
                if isinstance(action, dict) and "error" in action:
                    raise RuntimeError(action["error"].get("reason", "bulk error"))


def hx(n):
    return format(random.getrandbits(n * 4), f"0{n}x")


def iso(ts):
    return ts.isoformat().replace("+00:00", "Z")


def ms(ts):
    return int(ts.timestamp() * 1000)


def level():
    return random.choices(["info", "warn", "error"], weights=[90, 8, 2], k=1)[0]


def incident_msg(service):
    if service in ("checkout", "payment"):
        return random.choice([
            "connection pool exhausted",
            "timeout acquiring connection from pool (postgres-main)",
        ])
    if service == "postgres-main":
        return "too many connections"
    return "connection pool exhausted"


def msg(family, lvl):
    if family == 0:
        if lvl == "info":
            return random.choice([
                f"processed order {random.randint(100000, 999999)} in {random.randint(5, 250)} ms",
                f"cached catalog item {random.randint(1000, 9999)} for {random.randint(1, 50)} users",
                f"validated session {hx(16)}",
                f"queued notification {random.randint(1000, 9999)} for user {random.randint(100, 999)}",
            ])
        if lvl == "warn":
            return random.choice([
                f"slow query took {random.randint(500, 5000)} ms for order {random.randint(100000, 999999)}",
                f"retrying payment capture for order {random.randint(100000, 999999)}",
                f"cache miss ratio high for sku {random.randint(1000, 9999)}",
            ])
        return random.choice([
            f"failed to persist order {random.randint(100000, 999999)}: disk full",
            f"timeout calling upstream after {random.randint(1000, 10000)} ms",
            "unhandled exception in checkout flow",
        ])
    if family == 1:
        if lvl == "info":
            return random.choice([
                f"request completed for user {random.randint(100, 999)} in {random.randint(5, 300)} ms",
                f"cart updated with {random.randint(1, 12)} items",
                f"price calculated for sku {random.randint(1000, 9999)}",
                f"email {random.randint(1000, 9999)} queued",
            ])
        if lvl == "warn":
            return random.choice([
                f"high memory usage on pod {random.randint(10, 99)}%",
                f"rate limit near threshold for user {random.randint(100, 999)}",
                f"db latency {random.randint(200, 2000)} ms",
            ])
        return random.choice([
            f"payment declined for order {random.randint(100000, 999999)}",
            f"inventory sync failed for sku {random.randint(1000, 9999)}",
            "connection reset by peer",
        ])
    if family == 2:
        if lvl == "info":
            return random.choice([
                "started container",
                "health check ok",
                f"processed batch of {random.randint(10, 500)} records",
                "config reloaded",
            ])
        if lvl == "warn":
            return random.choice([
                "OOMKilled risk detected",
                f"disk usage {random.randint(70, 95)}%",
                "connection refused to db:5432",
            ])
        return random.choice([
            "connection refused to db:5432",
            "panic: runtime error: index out of range",
            "failed to connect to kafka broker",
        ])
    if family == 4:
        if lvl == "info":
            return random.choice([
                f"Order {random.randint(100000, 999999)} created",
                f"Payment {random.randint(100000, 999999)} captured",
                f"User {random.randint(100, 999)} logged in",
                f"Report {random.randint(1000, 9999)} generated",
            ])
        if lvl == "warn":
            return random.choice([
                f"Slow SQL query {random.randint(500, 5000)} ms",
                "Thread pool near saturation",
                "Deprecated API called",
            ])
        return random.choice([
            "Database connection failed",
            "Null pointer in order service",
            "Timeout acquiring connection from pool",
        ])
    return "access event"


def stack(service):
    return (
        f"java.sql.SQLException: connection pool exhausted\n"
        f"\tat com.shop.{service}.DbPool.acquire(DbPool.java:42)\n"
        f"\tat com.shop.{service}.OrderService.save(OrderService.java:88)"
    )


def doc(family, service, ts, incident=False):
    if family == 0:
        lvl = "error" if incident else level()
        return {
            "@timestamp": iso(ts),
            "message": incident_msg(service) if incident else msg(0, lvl),
            "log": {"level": lvl},
            "service": {"name": service},
            "host": {"name": f"node-{random.randint(1, 20)}"},
            "trace": {"id": hx(32)},
        }
    if family == 1:
        lvl = "ERROR" if incident else level().upper()
        return {
            "timestamp": ms(ts),
            "msg": incident_msg(service) if incident else msg(1, lvl.lower()),
            "level": lvl,
            "app": service,
            "pod": f"{service}-{hx(5)}-{hx(5)}",
        }
    if family == 2:
        lvl = "ERROR" if incident else level().upper()
        text = incident_msg(service) if incident else msg(2, lvl.lower())
        return {
            "time": iso(ts),
            "log": f"{iso(ts)} {lvl} {text}",
            "stream": "stderr" if lvl in ("WARN", "ERROR") else "stdout",
            "kubernetes": {
                "namespace_name": random.choice(["shop", "platform", "data"]),
                "pod_name": f"{service}-{hx(5)}-{hx(5)}",
                "container_name": service,
                "labels": {"app": service},
            },
        }
    if family == 3:
        if incident:
            status = random.choice([502, 504]) if service == "gateway" else random.choice([502, 503, 504])
            path = "/api/checkout"
            rt = round(random.uniform(5.0, 30.0), 3)
            extra = {"message": "too many connections"} if service == "postgres-main" else {}
        else:
            status = random.choice([200, 200, 200, 201, 301, 404, 500])
            path = random.choice(PATHS)
            rt = round(random.uniform(0.001, 2.0), 3)
            extra = {}
        return {
            "@timestamp": iso(ts),
            "remote_addr": f"10.{random.randint(0, 255)}.{random.randint(0, 255)}.{random.randint(0, 255)}",
            "request": f"GET {path} HTTP/1.1",
            "status": status,
            "request_time": rt,
            "upstream": service,
            "user_agent": random.choice(USER_AGENTS),
            **extra,
        }
    lvl = "ERROR" if incident else level().upper()
    out = {
        "ts": iso(ts),
        "severity": lvl,
        "logger": f"com.shop.{service}.{random.choice(CLASSES)}",
        "thread": f"http-nio-8080-exec-{random.randint(1, 20)}",
        "message": incident_msg(service) if incident else msg(4, lvl.lower()),
    }
    if lvl == "ERROR":
        out["stack_trace"] = stack(service)
    return out


def legacy_doc(index, ts):
    return {
        "@timestamp": iso(ts),
        "message": f"legacy event in {index}: id={random.randint(1000, 9999)}",
        "level": level(),
        "source": index,
    }


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--url", default="http://127.0.0.1:9200")
    parser.add_argument("--reset", action="store_true")
    args = parser.parse_args()
    if not args.url.startswith(("http://", "https://")):
        parser.error("--url must start with http:// or https://")
    base = args.url.rstrip("/")
    now = datetime.now(timezone.utc)
    today = now.date()
    plan = []
    for i, service in enumerate(SERVICES):
        family = i % 5
        for offset in range(13, -1, -1):
            day = today - timedelta(days=offset)
            date_str = day.strftime(DATE_FORMATS[family])
            index = INDEX_PATTERNS[family].format(service=service, date=date_str)
            plan.append((index, family, service, day, day == today))
    for name in LEGACY:
        plan.append((name, None, None, None, False))

    if args.reset:
        for index, *_ in plan:
            http(base, "DELETE", f"/{index}")

    docs_total = 0
    for index, family, service, day, is_today in plan:
        create_index(base, index, family)
        if family is None:
            docs = [
                legacy_doc(index, now - timedelta(seconds=random.uniform(0, 14 * 86400)))
                for _ in range(20)
            ]
        elif is_today:
            docs = []
            if service in INCIDENT:
                for _ in range(20):
                    docs.append(doc(family, service, now - timedelta(minutes=random.uniform(30, 50)), True))
                for _ in range(40):
                    if random.random() < 0.5:
                        ts = now - timedelta(minutes=random.uniform(50, 120))
                    else:
                        ts = now - timedelta(minutes=random.uniform(0, 30))
                    docs.append(doc(family, service, ts, False))
            else:
                docs = [
                    doc(family, service, now - timedelta(seconds=random.uniform(0, 7200)), False)
                    for _ in range(60)
                ]
        else:
            start = datetime(day.year, day.month, day.day, tzinfo=timezone.utc)
            docs = [
                doc(family, service, start + timedelta(seconds=random.uniform(0, 86400)), False)
                for _ in range(20)
            ]
        bulk(base, index, docs)
        docs_total += len(docs)

    http(base, "POST", "/_refresh")
    print(f"seeded {len(plan)} indices, {docs_total} documents")


if __name__ == "__main__":
    main()
