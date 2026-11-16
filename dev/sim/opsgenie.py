#!/usr/bin/env python3
"""Read-only Opsgenie Alert API v2 simulator for Basile dev/sim."""

import argparse
import hmac
import json
import os
import random
import re
import uuid
from datetime import datetime, timedelta, timezone
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from urllib.parse import parse_qs, unquote, urlencode, urlsplit

SCRIPT_DIR = Path(__file__).resolve().parent
STATE_PATH = SCRIPT_DIR / ".state.json"
SCENARIO_DIR = SCRIPT_DIR / "scenarios"

SORT_FIELDS = {
    "createdAt", "updatedAt", "tinyId", "alias", "message", "status",
    "acknowledged", "isSeen", "snoozed", "snoozedUntil", "count",
    "lastOccurredAt", "source", "owner", "integration.name",
    "integration.type", "report.ackTime", "report.closeTime",
    "report.acknowledgedBy", "report.closedBy",
}
TIME_FIELDS = {"createdAt", "updatedAt", "lastOccurredAt"}
TIME_OPS = {">", "<", ">=", "<="}
FIELD_NAMES = {
    "status", "priority", "alias", "tinyid", "owner", "source", "entity",
    "acknowledged", "isseen", "tag", "tags", "message", "description",
    "teams", "responders",
}
PRIORITIES = {"P1", "P2", "P3", "P4", "P5"}


class QueryError(Exception):
    pass


def iso_z(dt: datetime) -> str:
    dt = dt.astimezone(timezone.utc)
    return dt.strftime("%Y-%m-%dT%H:%M:%S.") + f"{dt.microsecond // 1000:03d}Z"


def epoch_ms(dt: datetime) -> int:
    return int(dt.timestamp() * 1000)


def parse_day(value: str) -> datetime:
    try:
        return datetime.strptime(value, "%Y-%m-%d").replace(tzinfo=timezone.utc)
    except Exception:
        raise SystemExit(f"opsgenie: invalid --day: {value!r}")


def parse_offset(value, day: datetime, context: str) -> datetime:
    if not isinstance(value, str):
        raise SystemExit(f"opsgenie: bad {context}: expected offset string")
    m = re.fullmatch(r"([+-])(\d+)d (\d{2}):(\d{2}):(\d{2})", value)
    if not m:
        raise SystemExit(f"opsgenie: bad {context}: {value!r}")
    sign, days_s, hh, mm, ss = m.groups()
    days = int(days_s)
    if sign == "-" and days == 0:
        raise SystemExit(f"opsgenie: bad {context}: -0d is not allowed")
    h, mi, s = int(hh), int(mm), int(ss)
    if not (0 <= h <= 23 and 0 <= mi <= 59 and 0 <= s <= 59):
        raise SystemExit(f"opsgenie: bad {context}: {value!r}")
    delta = timedelta(days=days, hours=h, minutes=mi, seconds=s)
    if sign == "-":
        delta = -delta
    return day + delta


def deterministic_uuid4(rng: random.Random) -> str:
    val = rng.getrandbits(128)
    val = (val & ~(0xF << 76)) | (4 << 76)
    val = (val & ~(0x3 << 62)) | (0x2 << 62)
    return str(uuid.UUID(int=val))


def stable_uuid(name: str) -> str:
    return str(uuid.uuid5(uuid.NAMESPACE_DNS, f"opsgenie-sim:{name}"))


def make_integration(source: str) -> dict:
    if source == "vmalert":
        return {"id": stable_uuid("integration:vmalert"), "name": "vmalert", "type": "Prometheus"}
    if source == "uptime-kuma":
        return {"id": stable_uuid("integration:uptime-kuma"), "name": "Uptime Kuma", "type": "API"}
    return {"id": stable_uuid(f"integration:{source}"), "name": source, "type": "API"}


def make_responders(team: str) -> list:
    if not team:
        return []
    team_id = stable_uuid(f"team:{team}")
    return [{"type": "team", "id": team_id, "name": team}]


def build_scenario_alerts(scenario_data: dict, day: datetime, rng: random.Random) -> list:
    alerts = []
    entries = scenario_data.get("opsgenie", [])
    if entries is None:
        entries = []
    if not isinstance(entries, list):
        raise SystemExit("opsgenie: scenario 'opsgenie' must be a list")

    for idx, entry in enumerate(entries):
        ctx = f"opsgenie entry {idx}"
        if not isinstance(entry, dict):
            raise SystemExit(f"opsgenie: bad {ctx}: expected object")
        alias = entry.get("alias")
        message = entry.get("message")
        priority = entry.get("priority")
        at = entry.get("at")
        if not isinstance(alias, str) or not alias:
            raise SystemExit(f"opsgenie: bad {ctx}: missing alias")
        if not isinstance(message, str) or not message:
            raise SystemExit(f"opsgenie: bad {ctx}: missing message")
        if priority not in PRIORITIES:
            raise SystemExit(f"opsgenie: bad {ctx}: missing/invalid priority")
        created = parse_offset(at, day, f"{ctx}.at")

        last = created
        if "last_at" in entry:
            last = parse_offset(entry["last_at"], day, f"{ctx}.last_at")
        acked = None
        if "acked_at" in entry:
            acked = parse_offset(entry["acked_at"], day, f"{ctx}.acked_at")
        closed = None
        if "closed_at" in entry:
            closed = parse_offset(entry["closed_at"], day, f"{ctx}.closed_at")

        notes = []
        if "notes" in entry:
            raw_notes = entry["notes"]
            if not isinstance(raw_notes, list):
                raise SystemExit(f"opsgenie: bad {ctx}: notes must be a list")
            for nidx, note in enumerate(raw_notes):
                nctx = f"{ctx}.notes[{nidx}]"
                if not isinstance(note, dict):
                    raise SystemExit(f"opsgenie: bad {nctx}: expected object")
                nat = note.get("at")
                owner = note.get("owner")
                text = note.get("note")
                if not isinstance(nat, str) or not isinstance(owner, str) or not isinstance(text, str):
                    raise SystemExit(f"opsgenie: bad {nctx}: at/owner/note required")
                notes.append({"at": parse_offset(nat, day, f"{nctx}.at"), "owner": owner, "note": text})

        count = entry.get("count", 1)
        if not isinstance(count, int) or count < 0:
            raise SystemExit(f"opsgenie: bad {ctx}: count must be int >= 0")
        tags = entry.get("tags", [])
        if not isinstance(tags, list):
            raise SystemExit(f"opsgenie: bad {ctx}: tags must be a list")
        details = entry.get("details", {})
        if not isinstance(details, dict):
            raise SystemExit(f"opsgenie: bad {ctx}: details must be an object")
        details = {str(k): str(v) for k, v in details.items()}

        team = entry.get("team", "platform")
        source = entry.get("source", "vmalert")
        alerts.append({
            "id": deterministic_uuid4(rng),
            "tinyId": "0",
            "alias": alias,
            "message": message,
            "tags": [str(t) for t in tags],
            "source": source,
            "entity": str(entry.get("entity", "")),
            "team": team,
            "owner": team,
            "priority": priority,
            "count": count,
            "description": str(entry.get("description", "")),
            "details": details,
            "created": created,
            "last": last,
            "acked": acked,
            "acked_by": entry.get("acked_by") if acked else None,
            "closed": closed,
            "closed_by": entry.get("closed_by") if closed else None,
            "notes": notes,
            "integration": make_integration(source),
            "ownerTeamId": stable_uuid(f"team:{team}") if team else "",
            "responders": make_responders(team),
        })
    return alerts


NOISE_NODES = ["node-1", "node-2", "node-3"]
NOISE_HOSTS = ["host-alpha", "host-beta", "host-gamma"]
NOISE_JOBS = ["metrics", "node-exporter", "blackbox", "smtp", "dns"]
NOISE_PODS = ["redis", "nginx", "rabbitmq", "minio"]
NOISE_TEMPLATES = [
    ("Disk usage above 80% on node {node}", ["disk", "node"], "vmalert", "{node}",
     {"alertname": "DiskUsageHigh", "node": "{node}"}),
    ("Certificate for {host} expires in 14 days", ["certificate", "tls"], "vmalert", "{host}",
     {"alertname": "CertificateExpiry", "host": "{host}"}),
    ("Target {job} down", ["target", "down"], "vmalert", "{job}",
     {"alertname": "TargetDown", "job": "{job}"}),
    ("High load on {node}", ["load", "node"], "vmalert", "{node}",
     {"alertname": "HighLoad", "node": "{node}"}),
    ("Pod {pod} restarted", ["pod", "restart"], "vmalert", "apps/{pod}",
     {"alertname": "PodRestart", "pod": "{pod}"}),
    ("Uptime Kuma: {host} unreachable", ["uptime", "http"], "uptime-kuma", "{host}",
     {"alertname": "UptimeDown", "host": "{host}"}),
]


def build_noise_alerts(noise: int, day: datetime, now: datetime, seed: int) -> list:
    rng = random.Random(seed)
    alerts = []
    if noise <= 0:
        return alerts

    start = day - timedelta(days=1)
    end = now
    if end < start:
        end = start
    span = max(0.0, (end - start).total_seconds())

    for i in range(noise):
        template = rng.choice(NOISE_TEMPLATES)
        msg_tpl, tags, source, entity_tpl, details_tpl = template
        keys = re.findall(r"\{(\w+)\}", msg_tpl + entity_tpl + "".join(details_tpl.values()))
        values = {}
        for key in set(keys):
            if key == "node":
                values[key] = rng.choice(NOISE_NODES)
            elif key == "host":
                values[key] = rng.choice(NOISE_HOSTS)
            elif key == "job":
                values[key] = rng.choice(NOISE_JOBS)
            elif key == "pod":
                values[key] = rng.choice(NOISE_PODS)
            else:
                values[key] = "x"
        message = msg_tpl.format(**values)
        entity = entity_tpl.format(**values)
        details = {k: v.format(**values) for k, v in details_tpl.items()}

        created = start + timedelta(seconds=rng.random() * span)
        if created > now:
            created = now
        priority = rng.choices(["P2", "P3", "P4", "P5"], weights=[10, 40, 30, 20])[0]
        team = rng.choice(["nas-ops", "platform", "apps"])
        count = 1
        if rng.random() < 0.2:
            count = rng.randint(2, 5)
        last = created
        if count > 1:
            last = created + timedelta(seconds=rng.randint(60, 3600))
            if last > now:
                last = now

        acked = None
        acked_by = None
        closed = None
        closed_by = None
        if rng.random() < 0.7:
            closed = created + timedelta(seconds=rng.randint(300, 7200))
            if closed > now:
                closed = now
            closed_by = "System"
            if rng.random() < 0.4:
                acked = created + timedelta(seconds=rng.randint(60, 300))
                if closed and acked > closed:
                    acked = closed - timedelta(seconds=1)
                if acked < created:
                    acked = created
                if acked > now:
                    acked = now
                acked_by = rng.choice(["tony", "platform-bot", "ops"])
        elif rng.random() < 0.3:
            acked = created + timedelta(seconds=rng.randint(60, 3600))
            if acked > now:
                acked = now
            acked_by = rng.choice(["tony", "platform-bot", "ops"])

        alerts.append({
            "id": deterministic_uuid4(rng),
            "tinyId": "0",
            "alias": f"noise-{i:04d}",
            "message": message,
            "tags": tags,
            "source": source,
            "entity": entity,
            "team": team,
            "owner": team,
            "priority": priority,
            "count": count,
            "description": message,
            "details": details,
            "created": created,
            "last": last,
            "acked": acked,
            "acked_by": acked_by,
            "closed": closed,
            "closed_by": closed_by,
            "notes": [],
            "integration": make_integration(source),
            "ownerTeamId": stable_uuid(f"team:{team}"),
            "responders": make_responders(team),
        })
    return alerts


def assign_tiny_ids(alerts: list) -> None:
    ordered = sorted(alerts, key=lambda a: (a["created"], a["alias"]))
    for idx, alert in enumerate(ordered, 1):
        alert["tinyId"] = str(idx)


def effective_alerts(base_alerts: list, now: datetime) -> list:
    out = []
    for a in base_alerts:
        if a["created"] > now:
            continue
        created = a["created"]
        last = a["last"]
        if last < created:
            last = created
        if last > now:
            last = now
        ack = a["acked"] if a["acked"] and a["acked"] <= now else None
        closed = a["closed"] if a["closed"] and a["closed"] <= now else None
        notes = [n for n in a["notes"] if n["at"] <= now]
        status = "closed" if closed else "open"
        acknowledged = bool(ack)
        is_seen = bool(ack or closed)
        times = [created, last]
        if ack:
            times.append(ack)
        if closed:
            times.append(closed)
        for n in notes:
            times.append(n["at"])
        updated = max(times)

        report = {}
        if ack:
            report["ackTime"] = epoch_ms(ack)
            report["acknowledgedBy"] = a.get("acked_by") or "System"
        if closed:
            report["closeTime"] = epoch_ms(closed)
            report["closedBy"] = a.get("closed_by") or "System"

        out.append({
            "id": a["id"],
            "tinyId": a["tinyId"],
            "alias": a["alias"],
            "message": a["message"],
            "status": status,
            "acknowledged": acknowledged,
            "isSeen": is_seen,
            "tags": a["tags"],
            "snoozed": False,
            "count": a["count"],
            "lastOccurredAt": iso_z(last),
            "createdAt": iso_z(created),
            "updatedAt": iso_z(updated),
            "source": a["source"],
            "owner": a["owner"],
            "priority": a["priority"],
            "responders": a["responders"],
            "integration": a["integration"],
            "report": report,
            "ownerTeamId": a["ownerTeamId"],
            "_created_ms": epoch_ms(created),
            "_updated_ms": epoch_ms(updated),
            "_last_ms": epoch_ms(last),
            "_ack_ms": epoch_ms(ack) if ack else 0,
            "_closed_ms": epoch_ms(closed) if closed else 0,
            "_entity": a["entity"],
            "_description": a["description"],
            "_details": a["details"],
            "_notes": notes,
        })
    return out


def public_alert(alert: dict) -> dict:
    return {k: v for k, v in alert.items() if not k.startswith("_")}


def detail_alert(alert: dict) -> dict:
    d = public_alert(alert)
    d["description"] = alert["_description"]
    d["details"] = alert["_details"]
    d["actions"] = []
    d["entity"] = alert["_entity"]
    return d


def tokenize_query(text: str) -> list:
    tokens = []
    cur = []
    in_quote = False
    for ch in text:
        if ch == '"':
            in_quote = not in_quote
            cur.append(ch)
        elif ch.isspace() and not in_quote:
            if cur:
                tokens.append("".join(cur))
                cur = []
        else:
            if ch in "()":
                raise QueryError("simulator: OR, NOT and parentheses are not supported")
            cur.append(ch)
    if in_quote:
        raise QueryError("unterminated quote in query")
    if cur:
        tokens.append("".join(cur))
    return tokens


def make_time_predicate(field: str, op: str, ms: int):
    key = {"createdAt": "_created_ms", "updatedAt": "_updated_ms", "lastOccurredAt": "_last_ms"}[field]
    if op == ">":
        return lambda a: a.get(key, 0) > ms
    if op == "<":
        return lambda a: a.get(key, 0) < ms
    if op == ">=":
        return lambda a: a.get(key, 0) >= ms
    return lambda a: a.get(key, 0) <= ms


def make_field_predicate(field: str, value: str):
    v = value.lower()
    if field in {"status", "priority", "alias", "tinyid", "owner", "source"}:
        return lambda a: str(a.get(field, "")).lower() == v
    if field == "entity":
        return lambda a: str(a.get("_entity", "")).lower() == v
    if field in {"acknowledged", "isseen"}:
        if v not in {"true", "false"}:
            raise QueryError(f"{field} must be true or false")
        want = v == "true"
        return lambda a: bool(a.get(field)) == want
    if field in {"tag", "tags"}:
        return lambda a: any(str(t).lower() == v for t in a.get("tags", []))
    if field in {"teams", "responders"}:
        return lambda a: any(str(r.get("name", "")).lower() == v for r in a.get("responders", []))
    if field == "message":
        return lambda a: v in str(a.get("message", "")).lower()
    if field == "description":
        return lambda a: v in str(a.get("_description", "")).lower()
    if field.startswith("details."):
        key = field.split(".", 1)[1]
        return lambda a: str(a.get("_details", {}).get(key, "")).lower() == v
    raise QueryError(f"unknown field: {field}")


def parse_query(text) -> list:
    if text is None:
        return []
    if not isinstance(text, str):
        raise QueryError("query must be a string")
    if "(" in text or ")" in text:
        raise QueryError("simulator: OR, NOT and parentheses are not supported")
    tokens = tokenize_query(text)
    preds = []
    i = 0
    while i < len(tokens):
        tok = tokens[i]
        if tok.upper() == "AND":
            i += 1
            continue
        if tok.upper() in {"OR", "NOT"}:
            raise QueryError("simulator: OR, NOT and parentheses are not supported")

        if tok in TIME_FIELDS and i + 1 < len(tokens) and tokens[i + 1] in TIME_OPS:
            op = tokens[i + 1]
            i += 2
            if i >= len(tokens):
                raise QueryError(f"missing value for {tok}")
            val = tokens[i]
            if not re.fullmatch(r"\d+", val):
                raise QueryError(f"invalid epoch milliseconds for {tok}")
            preds.append(make_time_predicate(tok, op, int(val)))
            i += 1
            continue

        m = re.fullmatch(r"(createdAt|updatedAt|lastOccurredAt)(>=|<=|>|<)(\d+)", tok)
        if m:
            preds.append(make_time_predicate(m.group(1), m.group(2), int(m.group(3))))
            i += 1
            continue

        if tok in FIELD_NAMES and i + 1 < len(tokens) and tokens[i + 1] in {":", "="}:
            i += 2
            if i >= len(tokens):
                raise QueryError(f"missing value for {tok}")
            val = tokens[i]
            if len(val) >= 2 and val.startswith('"') and val.endswith('"'):
                val = val[1:-1]
            preds.append(make_field_predicate(tok.lower(), val))
            i += 1
            continue

        m = re.fullmatch(r"([^:=]+)(:|=)(.*)", tok)
        if m:
            field = m.group(1).lower()
            if field in FIELD_NAMES or field.startswith("details."):
                val = m.group(3)
                if len(val) >= 2 and val.startswith('"') and val.endswith('"'):
                    val = val[1:-1]
                preds.append(make_field_predicate(field, val))
                i += 1
                continue
            raise QueryError(f"unknown field {m.group(1)}")

        if len(tok) >= 2 and tok.startswith('"') and tok.endswith('"'):
            preds.append(lambda a, v=tok[1:-1].lower(): v in str(a.get("message", "")).lower())
            i += 1
            continue

        preds.append(lambda a, v=tok.lower(): v in str(a.get("message", "")).lower())
        i += 1
    return preds


def matches(alert: dict, preds: list) -> bool:
    return all(p(alert) for p in preds)


def sort_alerts(alerts: list, sort: str, order: str) -> list:
    def key(a):
        if sort == "createdAt":
            return a["_created_ms"]
        if sort == "updatedAt":
            return a["_updated_ms"]
        if sort == "tinyId":
            return int(a["tinyId"])
        if sort == "alias":
            return a["alias"]
        if sort == "message":
            return a["message"]
        if sort == "status":
            return a["status"]
        if sort == "acknowledged":
            return int(a["acknowledged"])
        if sort == "isSeen":
            return int(a["isSeen"])
        if sort == "snoozed":
            return 0
        if sort == "snoozedUntil":
            return 0
        if sort == "count":
            return a["count"]
        if sort == "lastOccurredAt":
            return a["_last_ms"]
        if sort == "source":
            return a["source"]
        if sort == "owner":
            return a["owner"]
        if sort == "integration.name":
            return a["integration"]["name"]
        if sort == "integration.type":
            return a["integration"]["type"]
        if sort == "report.ackTime":
            return a["report"].get("ackTime", 0)
        if sort == "report.closeTime":
            return a["report"].get("closeTime", 0)
        if sort == "report.acknowledgedBy":
            return a["report"].get("acknowledgedBy", "")
        if sort == "report.closedBy":
            return a["report"].get("closedBy", "")
        return ""
    return sorted(alerts, key=key, reverse=(order == "desc"))


def paging_url(port: int, query: str, offset: int, limit: int, sort: str, order: str) -> str:
    params = urlencode({
        "query": query,
        "offset": str(offset),
        "limit": str(limit),
        "sort": sort,
        "order": order,
    })
    return f"http://127.0.0.1:{port}/v2/alerts?{params}"


def alert_logs(alert: dict) -> list:
    logs = []
    created_ms = alert["_created_ms"]
    owner = alert["owner"] or "system"
    logs.append({
        "log": "Alert created",
        "type": "system",
        "owner": owner,
        "createdAt": alert["createdAt"],
        "offset": str(created_ms),
    })
    logs.append({
        "log": f"Alert notification sent to {owner} via email",
        "type": "alertRecipient",
        "owner": owner,
        "createdAt": alert["createdAt"],
        "offset": str(created_ms),
    })
    if alert["acknowledged"]:
        ack_ms = alert["_ack_ms"]
        ack_owner = alert["report"].get("acknowledgedBy", "System")
        logs.append({
            "log": "Alert acknowledged",
            "type": "acknowledge",
            "owner": ack_owner,
            "createdAt": iso_z(datetime.fromtimestamp(ack_ms / 1000, tz=timezone.utc)),
            "offset": str(ack_ms),
        })
    for note in alert["_notes"]:
        ms = epoch_ms(note["at"])
        logs.append({
            "log": note["note"],
            "type": "note",
            "owner": note["owner"],
            "createdAt": iso_z(note["at"]),
            "offset": str(ms),
        })
    if alert["status"] == "closed":
        close_ms = alert["_closed_ms"]
        close_owner = alert["report"].get("closedBy", "System")
        logs.append({
            "log": "Alert closed",
            "type": "close",
            "owner": close_owner,
            "createdAt": iso_z(datetime.fromtimestamp(close_ms / 1000, tz=timezone.utc)),
            "offset": str(close_ms),
        })
    return logs


class Handler(BaseHTTPRequestHandler):
    server_version = "OpsgenieSim/1.0"

    def log_message(self, format, *args):
        if format == "code %d":
            print(f"{self.command} {self.path} {self.code}")

    def __getattr__(self, name):
        if name.startswith("do_"):
            return self._method_not_allowed
        raise AttributeError(name)

    def _method_not_allowed(self):
        self._send_json(405, {"message": "Method not allowed"}, took=0.0)

    def _send_json(self, status: int, payload: dict, took: float = None, start: float = None):
        if start is None:
            start = datetime.now(timezone.utc).timestamp()
        if took is None:
            took = round(datetime.now(timezone.utc).timestamp() - start, 6)
        body = dict(payload)
        body["took"] = float(took)
        body["requestId"] = str(uuid.uuid4())
        data = json.dumps(body).encode("utf-8")
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def _authorized(self) -> bool:
        expected = self.server.expected_key
        header = self.headers.get("Authorization", "")
        if not header.startswith("GenieKey "):
            return False
        provided = header[len("GenieKey "):]
        return hmac.compare_digest(provided.encode("utf-8"), expected.encode("utf-8"))

    def do_GET(self):
        start = datetime.now(timezone.utc).timestamp()
        if not self._authorized():
            self._send_json(401, {"message": "Could not authenticate"}, took=0.0, start=start)
            return

        parts = urlsplit(self.path)
        path = unquote(parts.path)
        raw_query = parts.query
        if len(raw_query) > 2048:
            self._send_json(422, {"message": "query string too long"}, start=start)
            return
        params = parse_qs(raw_query, keep_blank_values=True)

        if path == "/v2/alerts":
            self._handle_alerts_list(params, start)
            return
        if path == "/v2/alerts/count":
            self._handle_alerts_count(params, start)
            return

        m = re.fullmatch(r"/v2/alerts/([^/]+)(/notes|/logs)?", path)
        if m:
            identifier = m.group(1)
            sub = m.group(2)
            self._handle_alert_detail(identifier, sub, params, start)
            return

        self._send_json(404, {"message": "Not found"}, start=start)

    def _parse_int_param(self, params: dict, name: str, default: int, lo: int, hi: int) -> int:
        if name not in params:
            return default
        values = params[name]
        if len(values) != 1:
            raise QueryError(f"invalid {name}")
        raw = values[0]
        if not re.fullmatch(r"\d+", raw):
            raise QueryError(f"invalid {name}")
        val = int(raw)
        if val < lo or val > hi:
            raise QueryError(f"invalid {name}")
        return val

    def _handle_alerts_list(self, params: dict, start: float):
        try:
            limit = self._parse_int_param(params, "limit", 20, 1, 100)
            offset = self._parse_int_param(params, "offset", 0, 0, 100000)
            sort = params.get("sort", ["createdAt"])[0]
            order = params.get("order", ["desc"])[0]
            if sort not in SORT_FIELDS:
                raise QueryError(f"invalid sort: {sort}")
            if order not in {"asc", "desc"}:
                raise QueryError(f"invalid order: {order}")
            query = params.get("query", [""])[0]
            preds = parse_query(query)
        except QueryError as e:
            self._send_json(422, {"message": str(e)}, start=start)
            return

        now = datetime.now(timezone.utc)
        alerts = effective_alerts(self.server.base_alerts, now)
        alerts = [a for a in alerts if matches(a, preds)]
        alerts = sort_alerts(alerts, sort, order)
        total = len(alerts)
        page = alerts[offset:offset + limit]

        first_offset = 0
        last_offset = max(0, total - limit) if total else 0
        next_offset = offset + limit
        paging = {
            "first": paging_url(self.server.port, query, first_offset, limit, sort, order),
            "last": paging_url(self.server.port, query, last_offset, limit, sort, order),
        }
        if next_offset < total:
            paging["next"] = paging_url(self.server.port, query, next_offset, limit, sort, order)

        self._send_json(200, {"data": [public_alert(a) for a in page], "paging": paging}, start=start)

    def _handle_alerts_count(self, params: dict, start: float):
        try:
            query = params.get("query", [""])[0]
            preds = parse_query(query)
        except QueryError as e:
            self._send_json(422, {"message": str(e)}, start=start)
            return
        now = datetime.now(timezone.utc)
        alerts = effective_alerts(self.server.base_alerts, now)
        count = sum(1 for a in alerts if matches(a, preds))
        self._send_json(200, {"data": {"count": count}}, start=start)

    def _find_alert(self, identifier: str, identifier_type: str, now: datetime):
        alerts = effective_alerts(self.server.base_alerts, now)
        if identifier_type == "id":
            for a in alerts:
                if a["id"] == identifier:
                    return a
        elif identifier_type == "tiny":
            for a in alerts:
                if a["tinyId"] == identifier:
                    return a
        elif identifier_type == "alias":
            for a in alerts:
                if a["alias"] == identifier:
                    return a
        return None

    def _handle_alert_detail(self, identifier: str, sub: str, params: dict, start: float):
        identifier_type = params.get("identifierType", ["id"])[0]
        if identifier_type not in {"id", "tiny", "alias"}:
            self._send_json(422, {"message": f"invalid identifierType: {identifier_type}"}, start=start)
            return
        now = datetime.now(timezone.utc)
        alert = self._find_alert(identifier, identifier_type, now)
        if not alert:
            self._send_json(404, {"message": "Alert does not exist"}, start=start)
            return
        if sub == "/notes":
            data = [
                {"note": n["note"], "owner": n["owner"], "createdAt": iso_z(n["at"])}
                for n in alert["_notes"]
            ]
            self._send_json(200, {"data": data, "paging": {}}, start=start)
            return
        if sub == "/logs":
            self._send_json(200, {"data": alert_logs(alert), "paging": {}}, start=start)
            return
        self._send_json(200, {"data": detail_alert(alert)}, start=start)


def run_check(base_alerts: list) -> None:
    now = datetime.now(timezone.utc)
    alerts = effective_alerts(base_alerts, now)

    assert parse_query("status:open")
    assert parse_query("tag:kopia")
    assert parse_query('"backup failed"')
    assert parse_query("createdAt>1731500000000")
    for bad in ("a OR b", "a NOT b", "(a)"):
        try:
            parse_query(bad)
            raise AssertionError("expected QueryError")
        except QueryError as e:
            assert "OR, NOT" in str(e)
    try:
        parse_query("unknownfield:x")
        raise AssertionError("expected QueryError")
    except QueryError as e:
        assert "unknownfield" in str(e)

    created = now - timedelta(hours=1)
    future = now + timedelta(hours=1)
    base = {
        "id": "check", "tinyId": "1", "alias": "check", "message": "check",
        "tags": ["kopia"], "source": "vmalert", "entity": "nas", "team": "nas-ops",
        "owner": "nas-ops", "priority": "P3", "count": 1, "description": "desc",
        "details": {"job": "kopia"}, "created": created, "last": created,
        "acked": future, "acked_by": "tony", "closed": future, "closed_by": "System",
        "notes": [], "integration": make_integration("vmalert"),
        "ownerTeamId": stable_uuid("team:nas-ops"), "responders": make_responders("nas-ops"),
    }
    eff = effective_alerts([base], now)[0]
    assert eff["status"] == "open"
    assert eff["acknowledged"] is False
    assert "ackTime" not in eff["report"]
    assert matches(eff, parse_query("status:open"))
    assert matches(eff, parse_query("tag:kopia"))
    assert matches(eff, parse_query(f"createdAt>{epoch_ms(created) - 1000}"))

    base_future = dict(base, created=future)
    assert effective_alerts([base_future], now) == []
    print("ok")


def main():
    parser = argparse.ArgumentParser(description="Opsgenie simulator")
    parser.add_argument("--port", type=int, default=18794)
    parser.add_argument("--scenario", default=None)
    parser.add_argument("--day", default=None)
    parser.add_argument("--noise", type=int, default=40)
    parser.add_argument("--seed", type=int, default=1)
    parser.add_argument("--check", action="store_true")
    args = parser.parse_args()

    key = os.environ.get("OPSGENIE_SIM_KEY", "")
    if not key:
        raise SystemExit("opsgenie: OPSGENIE_SIM_KEY is not set")

    scenario = args.scenario
    day = args.day
    if STATE_PATH.exists():
        try:
            state = json.loads(STATE_PATH.read_text())
        except Exception:
            raise SystemExit("opsgenie: could not parse .state.json")
        if scenario is None:
            scenario = state.get("scenario")
        if day is None:
            day = state.get("day")
    else:
        if scenario is None or day is None:
            raise SystemExit("opsgenie: .state.json missing; pass --scenario and --day")

    if not scenario or not day:
        raise SystemExit("opsgenie: scenario and day are required")
    if not re.fullmatch(r"[a-z0-9-]+", scenario):
        raise SystemExit(f"opsgenie: invalid scenario name: {scenario}")
    scenario_path = SCENARIO_DIR / f"{scenario}.json"
    if not scenario_path.exists():
        raise SystemExit(f"opsgenie: scenario file not found: {scenario_path}")

    try:
        scenario_data = json.loads(scenario_path.read_text())
    except Exception:
        raise SystemExit(f"opsgenie: could not parse scenario file: {scenario_path}")

    day_dt = parse_day(day)
    now = datetime.now(timezone.utc)
    rng = random.Random(args.seed)
    base_alerts = build_scenario_alerts(scenario_data, day_dt, rng)
    base_alerts.extend(build_noise_alerts(args.noise, day_dt, now, args.seed))
    assign_tiny_ids(base_alerts)

    if args.check:
        run_check(base_alerts)
        return

    server = ThreadingHTTPServer(("127.0.0.1", args.port), Handler)
    server.expected_key = key
    server.base_alerts = base_alerts
    server.port = args.port
    try:
        server.serve_forever()
    except KeyboardInterrupt:
        pass


if __name__ == "__main__":
    main()
