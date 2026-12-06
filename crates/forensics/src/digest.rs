//! Deterministic digest of a tool result: the model reads a header and templates, series or
//! records instead of a truncated prefix (no IO, never panics, linear apart from the bounded merge).

use crate::{cap, compact};
use serde_json::Value;
use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, HashMap};

const EXAMPLE_CHARS: usize = 300;
const MAX_DEPTH: usize = 6;
const MAX_GROUPS: usize = 500;
const MIN_LOG_LINES: usize = 20;
const ERROR_WORDS: [&str; 8] = [
    "error",
    "fail",
    "exception",
    "panic",
    "fatal",
    "timeout",
    "refused",
    "denied",
];
// `_msg` and `_time` are the VictoriaLogs field names.
const MESSAGE_KEYS: [&str; 6] = ["message", "msg", "_msg", "log", "line", "_message"];
const LABEL_OBJECTS: [&str; 3] = ["metric", "labels", "stream"];
const TIME_KEYS: [&str; 4] = ["@timestamp", "timestamp", "time", "_time"];
/// Field of a log pattern row holding how many lines the pattern matched.
pub const PATTERN_COUNT: &str = "basile_count";
/// Field of a log pattern row holding the pattern's last occurrence.
pub const PATTERN_LAST: &str = "basile_last";

/// Reduce `raw` (already redacted) to at most `max_chars` characters. A result that fits after
/// whitespace collapse is returned as `compact` would; otherwise the first line is a header
/// generated here, never copied from `raw`, followed by templates, series or records.
/// `truncated` says the capture cut `raw`: JSON is then read up to its last complete value, and
/// the header says so.
pub fn digest(raw: &str, truncated: bool, max_chars: usize) -> String {
    let whole = compact(raw, usize::MAX);
    if whole.chars().count() <= max_chars {
        return whole;
    }
    let ctx = Ctx {
        raw_chars: raw.chars().count(),
        truncated,
        max: max_chars,
    };
    let shaped = if truncated {
        crate::truncated_json(raw).and_then(|v| shape(Parsed::One(v), &ctx))
    } else {
        parse(raw).and_then(|p| shape(p, &ctx))
    };
    let out = shaped.unwrap_or_else(|| text_shape(raw, &ctx));
    cap(&out, max_chars).0
}

struct Ctx {
    raw_chars: usize,
    truncated: bool,
    max: usize,
}

impl Ctx {
    fn assemble(
        &self,
        shape: &str,
        what: &str,
        body: impl FnOnce(usize) -> (String, bool),
    ) -> String {
        let cut = if self.truncated {
            ", truncated at capture"
        } else {
            ""
        };
        // Budget from the longer hint so the complete header never pushes past `self.max`.
        let header = format!(
            "[digest] {shape}: {what}; raw {} chars{cut}. Use evidence_search for raw lines.",
            self.raw_chars
        );
        let budget = self.max.saturating_sub(header.chars().count() + 1);
        let (body, complete) = body(budget);
        let header = if complete {
            format!(
                "[digest] {shape}: {what}; raw {} chars{cut}. Complete: every value is below.",
                self.raw_chars
            )
        } else {
            header
        };
        format!("{header}\n{body}")
    }
}

/// Lines (with a weight each) added while they fit; when some do not, a trailer built from the
/// skipped count and weight is reserved first so the total never exceeds `budget`.
pub(crate) fn fill(
    items: &[(String, usize)],
    budget: usize,
    trailer: impl Fn(usize, usize) -> String,
) -> String {
    let width = |s: &str| s.chars().count() + 1;
    let total: usize = items.iter().map(|(l, _)| width(l)).sum();
    if total <= budget {
        return items
            .iter()
            .map(|(l, _)| l.as_str())
            .collect::<Vec<_>>()
            .join("\n");
    }
    let weight: usize = items.iter().map(|i| i.1).sum();
    let mut used = width(&trailer(items.len(), weight));
    let mut out: Vec<String> = Vec::new();
    for (line, _) in items {
        if used + width(line) > budget {
            break;
        }
        used += width(line);
        out.push(line.clone());
    }
    let rest = &items[out.len()..];
    out.push(trailer(rest.len(), rest.iter().map(|i| i.1).sum()));
    out.join("\n")
}

fn clean(s: &str) -> String {
    cap(
        &s.split_whitespace().collect::<Vec<_>>().join(" "),
        EXAMPLE_CHARS,
    )
    .0
}

fn plain(text: &str, ctx: &Ctx) -> String {
    let lines = text.lines().filter(|l| !l.trim().is_empty()).count();
    // The cut marker adds at most ~30 chars after the cap.
    ctx.assemble("text", &format!("{lines} lines"), |b| {
        (compact(text, b.saturating_sub(32)), false)
    })
}

fn text_shape(raw: &str, ctx: &Ctx) -> String {
    let lines: Vec<&str> = raw
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    if lines.len() < MIN_LOG_LINES {
        return plain(raw, ctx);
    }
    let entries = lines
        .into_iter()
        .map(|l| Entry {
            ts: None,
            line: l.to_string(),
            labels: 0,
            count: 1,
            last: None,
        })
        .collect();
    logs(entries, &[Vec::new()], ctx)
}

// ---- JSON ----

pub(crate) enum Parsed {
    One(Value),
    Lines(Vec<Value>),
}

pub(crate) fn parse(raw: &str) -> Option<Parsed> {
    if let Ok(v) = serde_json::from_str::<Value>(raw.trim()) {
        return Some(Parsed::One(v));
    }
    let mut items = Vec::new();
    for line in raw.lines().filter(|l| !l.trim().is_empty()) {
        match serde_json::from_str::<Value>(line) {
            Ok(v @ Value::Object(_)) => items.push(v),
            _ => return crate::embedded_json(raw).map(Parsed::One),
        }
    }
    (!items.is_empty()).then_some(Parsed::Lines(items))
}

/// Largest array of objects reachable within `MAX_DEPTH`. Arrays of arrays or scalars never
/// qualify: that keeps a Prometheus `values` list from outranking the series list above it.
pub(crate) fn largest<'a>(v: &'a Value, depth: usize, best: &mut Option<&'a [Value]>) {
    match v {
        Value::Array(a) => {
            if a.first().is_some_and(Value::is_object) && best.is_none_or(|b| a.len() > b.len()) {
                *best = Some(a);
            }
            if depth < MAX_DEPTH {
                a.iter().for_each(|x| largest(x, depth + 1, best));
            }
        }
        Value::Object(o) if depth < MAX_DEPTH => {
            o.values().for_each(|x| largest(x, depth + 1, best))
        }
        _ => {}
    }
}

fn shape(parsed: Parsed, ctx: &Ctx) -> Option<String> {
    let items: &[Value] = match &parsed {
        Parsed::Lines(v) => v,
        Parsed::One(v) => {
            let mut best = None;
            largest(v, 0, &mut best);
            match best {
                Some(a) => a,
                None => {
                    let pretty = serde_json::to_string_pretty(v).unwrap_or_default();
                    return Some(plain(&pretty, ctx));
                }
            }
        }
    };
    Some(match kind(items.first()?) {
        Kind::Series => series(items, ctx),
        Kind::Log => {
            let (entries, sets) = log_entries(items);
            logs(entries, &sets, ctx)
        }
        Kind::Records => records(items, ctx),
    })
}

pub(crate) enum Kind {
    Series,
    Log,
    Records,
}

fn pair(v: &Value) -> Option<(&Value, &Value)> {
    match v.as_array()?.as_slice() {
        [t, x] => Some((t, x)),
        _ => None,
    }
}

/// `[timestamp, x]` pairs held by an element: any array field of pairs, or a single `value` pair.
pub(crate) fn pairs(el: &Value) -> Option<Vec<(&Value, &Value)>> {
    let o = el.as_object()?;
    for v in o.values() {
        if let Value::Array(a) = v
            && a.first().and_then(pair).is_some()
        {
            return Some(a.iter().filter_map(pair).collect());
        }
    }
    o.get("value").and_then(pair).map(|p| vec![p])
}

pub(crate) fn numeric(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.parse().ok(),
        _ => None,
    }
    .filter(|f| f.is_finite())
}

fn message(el: &Value) -> Option<&str> {
    fn direct(o: &serde_json::Map<String, Value>) -> Option<&str> {
        MESSAGE_KEYS
            .iter()
            .find_map(|k| o.get(*k).and_then(Value::as_str))
    }
    let o = el.as_object()?;
    direct(o).or_else(|| direct(o.get("_source")?.as_object()?))
}

pub(crate) fn kind(el: &Value) -> Kind {
    if let Some((_, x)) = pairs(el).and_then(|p| p.first().copied()) {
        if numeric(x).is_some() {
            return Kind::Series;
        }
        if x.is_string() {
            return Kind::Log;
        }
    }
    if message(el).is_some() {
        Kind::Log
    } else {
        Kind::Records
    }
}

pub(crate) fn vstr(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

pub(crate) fn labels(el: &Value) -> Vec<(String, String)> {
    let scalar = |v: &Value| match v {
        Value::String(_) | Value::Number(_) | Value::Bool(_) => Some(vstr(v)),
        _ => None,
    };
    let mut out = BTreeMap::new();
    let Some(o) = el.as_object() else {
        return Vec::new();
    };
    for (k, v) in o {
        if let Some(s) = scalar(v) {
            out.insert(k.clone(), s);
        }
    }
    for key in LABEL_OBJECTS {
        if let Some(Value::Object(inner)) = o.get(key) {
            for (k, v) in inner {
                if let Some(s) = scalar(v) {
                    out.insert(k.clone(), s);
                }
            }
        }
    }
    out.into_iter().collect()
}

pub(crate) fn render_labels(set: &[(String, String)]) -> String {
    let joined: Vec<String> = set.iter().map(|(k, v)| format!("{k}={v}")).collect();
    cap(&joined.join(","), 200).0
}

// ---- Logs ----

pub(crate) struct Entry {
    pub(crate) ts: Option<String>,
    pub(crate) line: String,
    pub(crate) labels: usize,
    /// Lines this entry stands for: 1, or a pattern row's count.
    pub(crate) count: usize,
    /// Last occurrence of a pattern row; `ts` is then the first.
    pub(crate) last: Option<String>,
}

pub(crate) type LabelSets = Vec<Vec<(String, String)>>;

/// Entries plus the label sets they index; set 0 is always empty.
pub(crate) fn log_entries(items: &[Value]) -> (Vec<Entry>, LabelSets) {
    let mut sets: LabelSets = vec![Vec::new()];
    let mut entries = Vec::new();
    for el in items {
        if let Some(p) = pairs(el) {
            sets.push(labels(el));
            for (t, x) in p {
                if let Some(s) = x.as_str() {
                    entries.push(Entry {
                        ts: Some(vstr(t)),
                        line: s.to_string(),
                        labels: sets.len() - 1,
                        count: 1,
                        last: None,
                    });
                }
            }
        } else if let Some(m) = message(el) {
            let src = el.get("_source").unwrap_or(el);
            let ts = TIME_KEYS
                .iter()
                .find_map(|k| el.get(*k).or_else(|| src.get(*k))?.as_str())
                .map(str::to_string);
            // A pattern row (see `PATTERN_COUNT`) stands for many lines; the cap keeps a
            // hostile count from overflowing the sums.
            let count = el
                .get(PATTERN_COUNT)
                .and_then(numeric)
                .map_or(1, |n| n.clamp(1.0, 1e9) as usize);
            let last = el
                .get(PATTERN_LAST)
                .and_then(Value::as_str)
                .map(str::to_string);
            entries.push(Entry {
                ts,
                line: m.to_string(),
                labels: 0,
                count,
                last,
            });
        }
    }
    (entries, sets)
}

const MASK: &str = "<*>";

fn is_variable(tok: &str) -> bool {
    let core = tok.trim_matches(|c| ",;:()[]{}\"'".contains(c));
    let digits = core.bytes().any(|b| b.is_ascii_digit());
    if core.is_empty() || !digits {
        return false;
    }
    let numberish = core
        .bytes()
        .all(|b| b.is_ascii_digit() || b"+-.:,".contains(&b));
    let hex = core.strip_prefix("0x").unwrap_or(core);
    let b = core.as_bytes();
    let iso = b.len() >= 10
        && b[..4].iter().all(u8::is_ascii_digit)
        && b[4] == b'-'
        && b[5..7].iter().all(u8::is_ascii_digit)
        && b[7] == b'-'
        && b[8..10].iter().all(u8::is_ascii_digit);
    let uuid = b.len() == 36
        && core.char_indices().all(|(i, c)| match i {
            8 | 13 | 18 | 23 => c == '-',
            _ => c.is_ascii_hexdigit(),
        });
    let ipv4 = {
        let host = core.split(':').next().unwrap_or("");
        let parts: Vec<&str> = host.split('.').collect();
        parts.len() == 4
            && parts
                .iter()
                .all(|p| (1..=3).contains(&p.len()) && p.bytes().all(|b| b.is_ascii_digit()))
    };
    let mixed = core.len() >= 12 && core.bytes().any(|b| b.is_ascii_alphabetic());
    numberish
        || iso
        || uuid
        || ipv4
        || mixed
        || (hex.len() >= 8 && hex.bytes().all(|b| b.is_ascii_hexdigit()))
}

pub(crate) fn mask(tok: &str) -> String {
    match tok.split_once('=') {
        Some((k, v)) if is_variable(v) => format!("{k}={MASK}"),
        Some(_) => tok.to_string(),
        None if is_variable(tok) => MASK.to_string(),
        None => tok.to_string(),
    }
}

/// Entry index and its (capped) timestamp, if the shape has one.
pub(crate) type Occurrence = (usize, Option<String>);

/// Timestamps decide when both sides have one (equal-width epoch or ISO strings sort as text,
/// shorter epochs first); the entry index breaks ties and covers entries without a timestamp.
fn before(a: &Occurrence, b: &Occurrence) -> bool {
    match (&a.1, &b.1) {
        (Some(x), Some(y)) => (x.len(), x, a.0) < (y.len(), y, b.0),
        _ => a.0 < b.0,
    }
}

pub(crate) fn shown(o: &Occurrence) -> String {
    o.1.clone().unwrap_or_else(|| (o.0 + 1).to_string())
}

pub(crate) struct Template {
    pub(crate) tokens: Vec<String>,
    pub(crate) count: usize,
    pub(crate) first: Occurrence,
    pub(crate) last: Occurrence,
    pub(crate) example: String,
    pub(crate) labels: Option<usize>,
    pub(crate) error: bool,
}

pub(crate) fn similar(a: &[String], b: &[String]) -> bool {
    a.len() == b.len() && a.iter().zip(b).filter(|(x, y)| x != y).count() * 10 <= a.len() * 3
}

fn absorb(t: &mut Template, g: Template) {
    for (x, y) in t.tokens.iter_mut().zip(&g.tokens) {
        if x != y {
            *x = MASK.to_string();
        }
    }
    t.count += g.count;
    if before(&g.first, &t.first) {
        t.first = g.first;
        t.example = g.example;
    }
    if before(&t.last, &g.last) {
        t.last = g.last;
    }
    if t.labels != g.labels {
        t.labels = None;
    }
    t.error |= g.error;
}

pub(crate) fn templates(entries: &[Entry]) -> Vec<Template> {
    let mut index: HashMap<String, usize> = HashMap::new();
    let mut groups: Vec<Template> = Vec::new();
    for (i, e) in entries.iter().enumerate() {
        let tokens: Vec<String> = e.line.split_whitespace().map(mask).collect();
        let key = tokens.join(" ");
        let at: Occurrence = (i, e.ts.as_ref().map(|t| cap(t, 40).0));
        let until: Occurrence = match &e.last {
            Some(last) => (i, Some(cap(last, 40).0)),
            None => at.clone(),
        };
        match index.get(&key) {
            Some(&g) => {
                let t = &mut groups[g];
                t.count += e.count;
                if before(&at, &t.first) {
                    t.first = at;
                }
                if before(&t.last, &until) {
                    t.last = until;
                }
                if t.labels != Some(e.labels) {
                    t.labels = None;
                }
            }
            None => {
                index.insert(key, groups.len());
                let lower = e.line.to_lowercase();
                groups.push(Template {
                    tokens,
                    count: e.count,
                    first: at,
                    last: until,
                    example: clean(&e.line),
                    labels: Some(e.labels),
                    error: ERROR_WORDS.iter().any(|w| lower.contains(w)),
                });
            }
        }
    }
    let mut merged: Vec<Template> = Vec::new();
    for g in groups {
        if merged.len() < MAX_GROUPS
            && let Some(t) = merged.iter_mut().find(|t| similar(&t.tokens, &g.tokens))
        {
            absorb(t, g);
            continue;
        }
        merged.push(g);
    }
    merged
}

fn logs(entries: Vec<Entry>, sets: &[Vec<(String, String)>], ctx: &Ctx) -> String {
    let mut tpls = templates(&entries);
    tpls.sort_by_key(|t| (!t.error, Reverse(t.count)));
    let lines: usize = entries.iter().map(|e| e.count).sum();
    let what = format!("{lines} lines → {} templates", tpls.len());
    let items: Vec<(String, usize)> = tpls
        .iter()
        .map(|t| {
            let labels = t
                .labels
                .map(|i| render_labels(&sets[i]))
                .filter(|l| !l.is_empty())
                .map(|l| format!(" {{{l}}}"))
                .unwrap_or_default();
            let line = format!(
                "{}x {}..{}{labels} {}",
                t.count,
                shown(&t.first),
                shown(&t.last),
                t.example
            );
            (line, t.count)
        })
        .collect();
    ctx.assemble("logs", &what, |b| {
        (
            fill(&items, b, |n, m| format!("{n} more templates ({m} lines)")),
            false,
        )
    })
}

// ---- Series ----

struct Series {
    labels: String,
    set: Vec<(String, String)>,
    points: usize,
    first: String,
    last: String,
    stats: [f64; 4],
    change: f64,
    change_at: String,
    runs: Vec<String>,
}

pub(crate) fn num(f: f64) -> String {
    if f.fract() == 0.0 && f.abs() < 1e15 {
        return format!("{f:.0}");
    }
    let s = format!("{f:.4}");
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

// Epoch-looking metrics are unreadable to the LLM without the wall-clock time.
fn val(labels: &str, f: f64) -> String {
    let n = num(f);
    if (labels.contains("timestamp") || labels.contains("_time")) && iso(&n) != n {
        format!("{n} ({})", iso(&n))
    } else {
        n
    }
}

pub(crate) fn iso(t: &str) -> String {
    fn civil_from_days(z: i64) -> (i64, u32, u32) {
        let z = z + 719_468;
        let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
        let doe = z - era * 146_097;
        let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
        let y = yoe + era * 400;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let d = doy - (153 * mp + 2) / 5 + 1;
        let m = if mp < 10 { mp + 3 } else { mp - 9 };
        (if m <= 2 { y + 1 } else { y }, m as u32, d as u32)
    }

    let Some(v) = t.parse::<f64>().ok() else {
        return t.to_string();
    };
    let secs = if (1e9..1e11).contains(&v) {
        v.floor()
    } else if (1e12..1e14).contains(&v) {
        (v / 1000.0).floor()
    } else {
        return t.to_string();
    };
    // In range by the checks above.
    let secs = secs as i64;

    let day = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(day);
    let hour = rem / 3600;
    let minute = (rem / 60) % 60;
    let second = rem % 60;
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z",
        year, month, day, hour, minute, second
    )
}

fn series(items: &[Value], ctx: &Ctx) -> String {
    let mut all: Vec<Series> = Vec::new();
    for el in items {
        let Some(p) = pairs(el) else { continue };
        let pts: Vec<(String, f64)> = p
            .iter()
            .filter_map(|(t, x)| Some((vstr(t), numeric(x)?)))
            .collect();
        let (Some(first), Some(last)) = (pts.first(), pts.last()) else {
            continue;
        };
        let min = pts.iter().map(|p| p.1).fold(f64::INFINITY, f64::min);
        let max = pts.iter().map(|p| p.1).fold(f64::NEG_INFINITY, f64::max);
        let mean = pts.iter().map(|p| p.1).sum::<f64>() / pts.len() as f64;
        let (change, change_at) = pts
            .windows(2)
            .map(|w| ((w[1].1 - w[0].1).abs(), w[1].0.clone()))
            .fold(
                (0.0, first.0.clone()),
                |best, c| if c.0 > best.0 { c } else { best },
            );

        let set = labels(el);
        let rendered = render_labels(&set);
        let distinct: BTreeSet<u64> = pts.iter().map(|p| p.1.to_bits()).collect();
        let mut runs = Vec::new();
        if distinct.len() <= 6 {
            let mut start = 0;
            for i in 1..=pts.len() {
                if i == pts.len() || pts[i].1 != pts[start].1 {
                    runs.push(format!(
                        "{}@{}..{}",
                        val(&rendered, pts[start].1),
                        iso(&pts[start].0),
                        iso(&pts[i - 1].0)
                    ));
                    start = i;
                }
            }
            if runs.len() > 10 {
                let more = runs.len() - 9;
                let first = runs.drain(0..5).collect::<Vec<_>>();
                let last = runs.drain(runs.len() - 4..).collect::<Vec<_>>();
                let mut shown = first;
                shown.push(format!("… {more} more"));
                shown.extend(last);
                runs = shown;
            }
        }

        all.push(Series {
            labels: rendered,
            set,
            points: pts.len(),
            first: first.0.clone(),
            last: last.0.clone(),
            stats: [min, max, mean, last.1],
            change,
            change_at,
            runs,
        });
    }
    let rel = |s: &Series| s.change / s.stats[2].abs().max(1e-12);
    all.sort_by(|a, b| {
        rel(b)
            .partial_cmp(&rel(a))
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    let points: usize = all.iter().map(|s| s.points).sum();
    let name_of = |s: &Series| {
        s.set
            .iter()
            .find(|(k, _)| k == "__name__")
            .map(|(_, v)| v.clone())
    };
    // A shared range is stated once in the header, so lines may drop their own.
    let shared = !all.is_empty()
        && all
            .iter()
            .all(|s| s.first == all[0].first && s.last == all[0].last);
    let what = match (shared, all.first()) {
        (true, Some(s)) if s.first == s.last => {
            format!(
                "{} series, {points} points, all at {}",
                all.len(),
                iso(&s.first)
            )
        }
        (true, Some(s)) => format!(
            "{} series, {points} points, all t={}..{}",
            all.len(),
            iso(&s.first),
            iso(&s.last)
        ),
        _ => format!("{} series, {points} points", all.len()),
    };
    let suffix = |s: &Series| -> String {
        if shared {
            return String::new();
        }
        if s.points == 1 {
            format!(" @ {}", iso(&s.first))
        } else {
            format!(" n={} t={}..{}", s.points, iso(&s.first), iso(&s.last))
        }
    };
    let mut groups: std::collections::BTreeMap<(String, u64, String, String), Vec<usize>> =
        std::collections::BTreeMap::new();
    for (i, s) in all.iter().enumerate() {
        if s.runs.len() != 1 {
            continue;
        }
        let Some(name) = name_of(s) else { continue };
        groups
            .entry((name, s.stats[0].to_bits(), s.first.clone(), s.last.clone()))
            .or_default()
            .push(i);
    }
    let mut lines: Vec<(String, usize)> = Vec::new();
    let mut names: Vec<String> = Vec::new();
    let mut lossless = true;
    for (i, s) in all.iter().enumerate() {
        let name = name_of(s);
        let line = if s.runs.len() == 1 {
            let members = name.as_ref().map(|name| {
                &groups[&(
                    name.clone(),
                    s.stats[0].to_bits(),
                    s.first.clone(),
                    s.last.clone(),
                )]
            });
            let (Some(name), Some(members)) = (&name, members.filter(|m| m.len() > 1)) else {
                lines.push((
                    format!(
                        "{{{}}} = {}{}",
                        s.labels,
                        val(&s.labels, s.stats[0]),
                        suffix(s)
                    ),
                    0,
                ));
                names.push(name.unwrap_or_else(|| s.labels.clone()));
                continue;
            };
            if members[0] != i {
                continue;
            }
            let mut line = format!(
                "{{__name__={name}}} = {} on {} series",
                val(&s.labels, s.stats[0]),
                members.len()
            );
            let mut parts: Vec<String> = Vec::new();
            for key in s.set.iter().map(|(k, _)| k.as_str()) {
                if key == "__name__" {
                    continue;
                }
                let mut seen: Vec<&str> = Vec::new();
                for &m in members {
                    let v = all[m]
                        .set
                        .iter()
                        .find(|(k, _)| k == key)
                        .map(|(_, v)| v.as_str());
                    if let Some(v) = v
                        && !seen.contains(&v)
                    {
                        seen.push(v);
                    }
                }
                if seen.len() > 1 {
                    let more = seen.len().saturating_sub(6);
                    let mut shown: Vec<String> =
                        seen.iter().take(6).map(|v| v.to_string()).collect();
                    if more > 0 {
                        shown.push("…".to_string());
                    }
                    parts.push(format!("{key}: {}", shown.join(", ")));
                }
            }
            if !parts.is_empty() {
                line.push_str(&format!("; {}", parts.join("; ")));
            }
            line.push_str(&suffix(s));
            line
        } else if !s.runs.is_empty() {
            format!("{{{}}} n={} runs={}", s.labels, s.points, s.runs.join(", "))
        } else {
            lossless = false;
            let [min, max, mean, last] = s.stats.map(num);
            let mut line = format!("{{{}}} n={}", s.labels, s.points);
            if !shared {
                line.push_str(&format!(" t={}..{}", iso(&s.first), iso(&s.last)));
            }
            line.push_str(&format!(
                " min={min} max={max} mean={mean} last={last} maxchg={}@{}",
                num(s.change),
                iso(&s.change_at)
            ));
            line
        };
        let (capped, cut) = cap(&line, EXAMPLE_CHARS * 2);
        if cut {
            lossless = false;
        }
        lines.push((capped, 0));
        names.push(name.unwrap_or_else(|| s.labels.clone()));
    }
    ctx.assemble("series", &what, |b| {
        let fits = lines
            .iter()
            .map(|(l, _)| l.chars().count() + 1)
            .sum::<usize>()
            <= b;
        (
            fill(&lines, b, |n, _| {
                let shown = &names[names.len().saturating_sub(n)..];
                cap(
                    &format!("{n} more lines: {}", shown.join(", ")),
                    EXAMPLE_CHARS,
                )
                .0
            }),
            fits && lossless,
        )
    })
}

// ---- Records ----

fn jtype(v: &Value) -> &'static str {
    match v {
        Value::Null => "null",
        Value::Bool(_) => "bool",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

type FieldStats<'a> = (BTreeSet<&'static str>, Option<HashMap<&'a str, usize>>);

fn records(items: &[Value], ctx: &Ctx) -> String {
    let objs: Vec<&Value> = items.iter().filter(|v| v.is_object()).collect();
    let mut fields: BTreeMap<&str, FieldStats> = BTreeMap::new();
    for o in objs.iter().filter_map(|v| v.as_object()) {
        for (k, v) in o {
            let (types, values) = fields
                .entry(k)
                .or_insert_with(|| (BTreeSet::new(), Some(HashMap::new())));
            types.insert(jtype(v));
            if let (Value::String(s), Some(m)) = (v, values.as_mut()) {
                *m.entry(s).or_insert(0) += 1;
                if m.len() > 10 {
                    *values = None;
                }
            }
        }
    }
    let field_lines: Vec<String> = fields
        .iter()
        .map(|(k, (types, values))| {
            let ty = types.iter().copied().collect::<Vec<_>>().join("|");
            let mut top: Vec<(&str, usize)> =
                values.iter().flatten().map(|(v, c)| (*v, *c)).collect();
            top.sort_by_key(|(v, c)| (Reverse(*c), *v));
            let shown: Vec<String> = top
                .iter()
                .take(5)
                .map(|(v, c)| format!("{}×{c}", cap(&clean(v), 80).0))
                .collect();
            let suffix = if shown.is_empty() {
                String::new()
            } else {
                format!(" [{}]", shown.join(", "))
            };
            format!("{} {ty}{suffix}", cap(&clean(k), 80).0)
        })
        .collect();
    let what = format!("{} records", objs.len());
    let item_lines: Vec<(String, usize)> = objs
        .iter()
        .map(|v| (cap(&v.to_string(), EXAMPLE_CHARS).0, 0))
        .collect();
    ctx.assemble("records", &what, |b| {
        let head = cap(&field_lines.join("\n"), b / 2).0;
        let rest = b.saturating_sub(head.chars().count() + 1);
        (
            format!(
                "{head}\n{}",
                fill(&item_lines, rest, |n, _| format!("{n} more items"))
            ),
            false,
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::time::Instant;

    fn loki() -> String {
        let values: Vec<Value> = (0..400)
            .map(|i| {
                json!([
                    format!("17000000000000{i:05}"),
                    format!("GET /api/items/{i} 200 in {} ms", i % 7)
                ])
            })
            .collect();
        json!({"status":"success","data":{"resultType":"streams","result":[{"stream":{"app":"web"},"values":values}]}})
            .to_string()
    }

    fn matrix() -> String {
        let series = |job: &str, f: &dyn Fn(usize) -> f64| {
            let values: Vec<Value> = (0..100)
                .map(|i| json!([1700000000 + i * 15, f(i).to_string()]))
                .collect();
            json!({"metric":{"job":job},"values":values})
        };
        json!({"status":"success","data":{"resultType":"matrix","result":[
            series("flat", &|_| 10.0),
            series("spike", &|i| if i == 60 { 90.0 } else { 10.0 }),
            series("slow", &|i| 10.0 + i as f64 * 0.01),
        ]}})
        .to_string()
    }

    fn vector() -> String {
        let result: Vec<Value> = (0..60)
            .map(|i| json!({"metric":{"pod":format!("pod-{i}"),"ns":"prod"},"value":[1700000000, format!("0.{i}")]}))
            .collect();
        json!({"status":"success","data":{"resultType":"vector","result":result}}).to_string()
    }

    fn elastic() -> String {
        let hits: Vec<Value> = (0..200)
            .map(|i| json!({"_index":"logs","_source":{"@timestamp":format!("2026-11-10T10:00:{:02}Z", i % 60),"message":format!("payment {i} accepted for order {}", i * 31)}}))
            .collect();
        json!({"hits":{"total":200,"hits":hits}}).to_string()
    }

    fn json_lines() -> String {
        (0..300)
            .map(|i| json!({"level":"info","msg":format!("request {i} served"),"time":"2026-11-10T10:00:00Z"}).to_string())
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn alerts() -> String {
        let list: Vec<Value> = (0..100)
            .map(|i| json!({"name":format!("Alert{i}"),"severity":if i % 3 == 0 {"critical"} else {"warning"},"state":"firing","since":i}))
            .collect();
        json!({"alerts":list}).to_string()
    }

    fn text_logs(n: usize) -> String {
        (0..n)
            .map(|i| format!("2026-11-10T10:00:00Z svc request {i} took {} ms", i % 13))
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn fixtures() -> Vec<String> {
        vec![
            loki(),
            matrix(),
            vector(),
            elastic(),
            json_lines(),
            alerts(),
            text_logs(3000),
            "x".repeat(9000),
        ]
    }

    fn first_line(s: &str) -> &str {
        s.lines().next().unwrap()
    }

    #[test]
    fn small_result_is_unchanged_compact() {
        let raw = "a   b\n\n\nc";
        assert_eq!(digest(raw, false, 100), compact(raw, 100));
        assert!(!digest(raw, true, 100).contains("[digest]"));
    }

    #[test]
    fn loki_streams_are_templated() {
        let out = digest(&loki(), false, 1500);
        assert!(first_line(&out).starts_with("[digest] logs:"), "{out}");
        assert!(first_line(&out).contains("lines →") && first_line(&out).contains("templates"));
        assert!(out.contains("{app=web}"), "{out}");
    }

    #[test]
    fn prometheus_matrix_is_summarised() {
        let out = digest(&matrix(), false, 1500);
        assert!(first_line(&out).starts_with("[digest] series:"), "{out}");
        for k in ["min=", "max=", "mean=", "last="] {
            assert!(out.contains(k), "{k}: {out}");
        }
        let at = |k: &str| out.find(k).unwrap_or_else(|| panic!("{k} missing: {out}"));
        assert!(
            at("job=spike") < at("job=slow") && at("job=slow") < at("job=flat"),
            "{out}"
        );
    }

    #[test]
    fn prometheus_vector_is_summarised() {
        let out = digest(&vector(), false, 1500);
        assert!(first_line(&out).starts_with("[digest] series:"), "{out}");
        assert!(out.contains("pod=pod-") && out.contains("= 0.1"), "{out}");
        assert!(
            first_line(&out).contains("all at 2023-11-14T22:13:20Z") && out.contains("more lines"),
            "{out}"
        );
    }

    #[test]
    fn digest_that_hides_nothing_says_so() {
        let result: Vec<Value> = (0..40)
            .map(|i| {
                serde_json::json!({
                    "metric": {"__name__": "backup_source_errors", "source": format!("src-{i}")},
                    "value": [1796596000i64, "0"]
                })
            })
            .collect();
        let raw = serde_json::json!({"data": {"resultType": "vector", "result": result}});
        let out = digest(&raw.to_string(), false, 1500);
        assert!(
            first_line(&out).ends_with("Complete: every value is below."),
            "{out}"
        );
        assert!(out.chars().count() <= 1500, "{out}");
    }

    #[test]
    fn sparse_series_are_dense_and_grouped() {
        let ts = 1796596000i64;
        let mut result = serde_json::json!([
            {"metric": {"__name__": "backup_last_success_timestamp_seconds"}, "value": [ts, "1796529824"]}
        ]);
        for i in 0..20 {
            result.as_array_mut().unwrap().push(serde_json::json!({
                "metric": {"__name__": "backup_source_errors", "source": format!("src-{i}")},
                "value": [ts, "0"]
            }));
        }
        for mirror in ["gdrive", "proton"] {
            result.as_array_mut().unwrap().push(serde_json::json!({
                "metric": {"__name__": "backup_mirror_success", "mirror": mirror},
                "value": [ts, "1"]
            }));
        }
        for i in 0..60 {
            result.as_array_mut().unwrap().push(serde_json::json!({
                "metric": {"__name__": format!("filler_{i}")},
                "value": [ts, format!("{i}")]
            }));
        }
        let out = digest(
            &serde_json::json!({"status": "success", "data": {"resultType": "vector", "result": result}})
            .to_string(),
            false,
            1500,
        );
        assert!(out.contains("= 1796529824 (2026-12-06T04:03:44Z)"), "{out}");
        assert!(
            first_line(&out).ends_with("Use evidence_search for raw lines."),
            "{out}"
        );
        assert!(
            out.contains("{__name__=backup_source_errors} = 0 on 20 series; source: src-0, src-1"),
            "{out}"
        );
        assert!(
            out.contains(
                "{__name__=backup_mirror_success} = 1 on 2 series; mirror: gdrive, proton"
            ),
            "{out}"
        );
        let last = out.lines().last().unwrap_or_default();
        assert!(
            last.starts_with(|c: char| c.is_ascii_digit()) && last.contains("more lines: filler_"),
            "{out}"
        );
        assert!(out.chars().count() <= 1500, "{} chars", out.chars().count());
    }

    #[test]
    fn elastic_hits_are_log_entries() {
        let out = digest(&elastic(), false, 1500);
        assert!(first_line(&out).starts_with("[digest] logs:"), "{out}");
        assert!(
            out.contains("200x") && first_line(&out).contains("1 templates"),
            "{out}"
        );
    }

    #[test]
    fn json_lines_logs_are_templated() {
        let out = digest(&json_lines(), false, 1500);
        assert!(first_line(&out).starts_with("[digest] logs:"), "{out}");
        assert!(out.contains("300x"), "{out}");
    }

    #[test]
    fn victorialogs_lines_are_logs_not_records() {
        let raw = (0..120)
            .map(|i| json!({"_msg":format!("Mirroring to proton {i}..."),"_stream":"{app=\"kopia\"}","_time":format!("2026-11-12T07:{:02}:00Z", i % 60),"level":"info"}).to_string())
            .collect::<Vec<_>>()
            .join("\n");
        let out = digest(&raw, false, 1500);
        assert!(first_line(&out).starts_with("[digest] logs:"), "{out}");
        assert!(out.contains("120x"), "{out}");
    }

    #[test]
    fn rare_error_line_comes_first() {
        let mut raw = text_logs(5000);
        raw.push_str("\nconnection refused");
        let out = digest(&raw, false, 1500);
        assert!(
            out.lines().nth(1).unwrap().contains("connection refused"),
            "{out}"
        );
    }

    #[test]
    fn alert_list_is_records() {
        let out = digest(&alerts(), false, 1500);
        assert!(first_line(&out).starts_with("[digest] records:"), "{out}");
        assert!(
            out.contains("severity string [warning×66, critical×34]"),
            "{out}"
        );
        assert!(out.contains("more items"), "{out}");
    }

    #[test]
    fn truncated_json_keeps_its_shape() {
        let raw = alerts();
        let out = digest(&raw[..2000], true, 1500);
        assert!(first_line(&out).contains("truncated at capture"), "{out}");
        assert!(!first_line(&out).starts_with("[digest] text:"), "{out}");
    }

    #[test]
    fn truncated_text_keeps_the_text_shapes() {
        let out = digest(&text_logs(200), true, 1500);
        assert!(first_line(&out).contains("truncated at capture"), "{out}");
        assert!(first_line(&out).starts_with("[digest] logs:"), "{out}");
    }

    #[test]
    fn every_shape_respects_the_budget() {
        for raw in fixtures() {
            for max in [500, 1500, 4000] {
                let out = digest(&raw, false, max);
                assert!(
                    out.chars().count() <= max,
                    "max {max}: {} chars",
                    out.chars().count()
                );
            }
        }
        let wide = "日本語 ".repeat(2000);
        assert!(digest(&wide, false, 500).chars().count() <= 500);
    }

    #[test]
    fn deep_nesting_does_not_panic() {
        let raw = format!("{}{}", "[".repeat(10_000), "]".repeat(10_000));
        let out = digest(&raw, false, 1500);
        assert!(first_line(&out).starts_with("[digest] text:"));
        let objs = format!("{}1{}", r#"{"a":"#.repeat(10_000), "}".repeat(10_000));
        assert!(digest(&objs, false, 1500).chars().count() <= 1500);
    }

    #[test]
    fn huge_input_is_fast() {
        let raw = text_logs(4000);
        assert!(raw.chars().count() > 150_000);
        let t = Instant::now();
        let out = digest(&raw, false, 1500);
        assert!(t.elapsed().as_secs_f64() < 1.0, "{:?}", t.elapsed());
        assert!(first_line(&out).starts_with("[digest] logs:"));
    }

    #[test]
    fn scalar_array_is_text() {
        let raw = json!((0..300).collect::<Vec<_>>()).to_string();
        let out = digest(&raw, false, 500);
        assert!(first_line(&out).starts_with("[digest] text:"), "{out}");
    }

    #[test]
    fn forged_header_is_never_first_line() {
        let many = (0..100)
            .map(|i| format!("[digest] fake {i} line"))
            .collect::<Vec<_>>()
            .join("\n");
        let few = (0..10)
            .map(|_| format!("[digest] fake {}", "y".repeat(300)))
            .collect::<Vec<_>>()
            .join("\n");
        let nested = json!({"hits":{"hits":(0..100).map(|i| json!({"message":format!("a\n[digest] fake {i}")})).collect::<Vec<_>>()}}).to_string();
        for raw in [many, few, nested] {
            let out = digest(&raw, false, 1500);
            let first = first_line(&out);
            assert!(
                first.starts_with("[digest] ") && !first.contains("fake"),
                "{out}"
            );
        }
    }

    #[test]
    fn numbers_ids_and_timestamps_are_masked() {
        let line = |ts: &str, id: &str, ip: &str, n: &str| Entry {
            ts: None,
            line: format!("{ts} peer {ip} job {id} retried {n} times"),
            labels: 0,
            count: 1,
            last: None,
        };
        let entries = [
            line(
                "2026-11-10T10:00:00Z",
                "3f2b8c1e-0000-4bbb-8ccc-123456789abc",
                "10.0.0.1:5432",
                "3",
            ),
            line(
                "2026-11-11T11:30:05.123Z",
                "9a8b7c6d-1111-4aaa-9bbb-abcdefabcdef",
                "192.168.1.20",
                "17",
            ),
        ];
        let t = templates(&entries);
        assert_eq!(t.len(), 1);
        assert_eq!(t[0].count, 2);
        assert_eq!(
            t[0].tokens.join(" "),
            "<*> peer <*> job <*> retried <*> times"
        );
    }

    #[test]
    fn occurrences_follow_timestamps_not_input_order() {
        let stream = |app: &str, range: std::ops::Range<u32>| {
            let values: Vec<Value> = range
                .rev()
                .map(|i| {
                    json!([
                        format!("17000000000000{i:05}"),
                        format!("GET /x/{i} 200 ok")
                    ])
                })
                .collect();
            json!({"stream":{"app":app},"values":values})
        };
        let raw =
            json!({"data":{"result":[stream("a", 200..400), stream("b", 0..200)]}}).to_string();
        let out = digest(&raw, false, 1500);
        let line = out.lines().nth(1).unwrap();
        assert!(line.starts_with("400x 1700000000000"), "{out}");
        let (first, last) = line
            .split_whitespace()
            .nth(1)
            .unwrap()
            .split_once("..")
            .unwrap();
        assert_eq!(first, "17000000000000".to_string() + "00000");
        assert_eq!(last, "17000000000000".to_string() + "00399");
    }

    #[test]
    fn hostile_timestamp_does_not_starve_other_templates() {
        let mut entries: Vec<Value> = (0..300)
            .map(|i| json!({"message":format!("worker {} finished job-{i}", i % 2 * 100 + 1), "time":"2026-11-10T10:00:00Z"}))
            .collect();
        entries.push(json!({"message":"disk almost full on node","time":"9".repeat(10_000)}));
        entries.push(json!({"message":"cache warmed up","time":"2026-11-10T10:00:01Z"}));
        let out = digest(&json!({"hits":{"hits":entries}}).to_string(), false, 1500);
        assert!(
            out.contains("disk almost full") && out.contains("cache warmed"),
            "{out}"
        );
    }

    #[test]
    fn iso_renders_epoch_seconds_and_milliseconds() {
        assert_eq!(iso("1700000000"), "2023-11-14T22:13:20Z");
        assert_eq!(iso("1700000000000"), "2023-11-14T22:13:20Z");
        assert_eq!(iso("abc"), "abc");
    }

    #[test]
    fn series_runs_show_level_switches() {
        let values: Vec<Value> = (0..30)
            .map(|i| {
                let v = if i < 10 {
                    "1"
                } else if i < 20 {
                    "0"
                } else {
                    "1"
                };
                json!([1700000000 + i * 60, v])
            })
            .collect();
        let raw =
            json!({"status":"success","data":{"resultType":"matrix","result":[{"values":values}]}})
                .to_string();
        let out = digest(&raw, false, 400);
        assert!(first_line(&out).starts_with("[digest] series:"), "{out}");
        assert!(out.contains("runs=1@2023-11-14T22:13:20Z.."), "{out}");
        assert!(out.contains(", 0@"), "{out}");
        assert!(out.contains("t=2023-11-14T22:13:20Z.."), "{out}");
    }

    #[test]
    fn continuous_series_has_no_runs() {
        let values: Vec<Value> = (0..100)
            .map(|i| json!([1700000000 + i * 60, i as f64]))
            .collect();
        let raw = json!({"result":[{"values":values}]}).to_string();
        let out = digest(&raw, false, 1500);
        assert!(first_line(&out).starts_with("[digest] series:"), "{out}");
        assert!(!out.contains("runs="), "{out}");
    }
}
