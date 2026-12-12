//! Counted facts for a model: window versus baseline, capped and cited, never verdicts.

use crate::cap;
use crate::digest::{
    Entry, Kind, Parsed, Template, fill, iso, kind, labels, largest, log_entries, mask, num,
    numeric, pairs, parse, render_labels, shown, similar, templates, vstr,
};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

/// Upper bound on the rendered brief, in chars.
pub const BRIEF_MAX_CHARS: usize = 12_000;

const MAX_TEMPLATES: usize = 20;
const MAX_SERIES: usize = 10;
const MIN_POINTS: usize = 30;
const PLAN_CHARS: usize = 400;
const LIMITS_CHARS: usize = 2_000;
const HEADING_CHARS: usize = 64;
const MAX_EVENTS: usize = 12;
const TIMELINE_CHARS: usize = 1_500;

/// `Fetched::signal` of a silent-series result: series whose last sample is before the window.
/// Each series comes as two one-point rows told apart by the `SILENT_LABEL` label, `time` (the
/// epoch of the last sample) and `value` (the last sample).
pub const SILENT: &str = "silent series";
/// The label a recipe's silent query sets on its rows.
pub const SILENT_LABEL: &str = "basile_last";

/// One fetched window result plus its optional baseline.
#[derive(Clone, Copy)]
pub struct Fetched<'a> {
    /// Source name.
    pub source: &'a str,
    /// Entity name.
    pub subject: &'a str,
    /// Signal name, e.g. "errors".
    pub signal: &'a str,
    /// Evidence id of the window result.
    pub evidence: i64,
    /// Window result text.
    pub raw: &'a str,
    /// Baseline evidence id and raw text, if present.
    pub baseline: Option<(i64, &'a str)>,
}

struct Event {
    at: String,
    what: String,
    kind: &'static str,
}

/// Plan-level limits that should be surfaced as facts.
pub struct Limits<'a> {
    /// What the plan could not resolve.
    pub unknown: &'a [String],
    /// Intents not run because a cap was reached.
    pub not_run: &'a [String],
    /// Sources that failed.
    pub failed: &'a [String],
    /// Selectors used that are not verified.
    pub unverified: &'a [String],
}

/// Render a bounded brief from fetched results and limits.
pub fn brief(plan: &str, fetched: &[Fetched<'_>], limits: &Limits<'_>) -> String {
    let plan_line = plan_line(plan);
    let limits_section = limits_section(limits);
    let used = plan_line.chars().count() + limits_section.chars().count();
    let available = BRIEF_MAX_CHARS.saturating_sub(used);
    let share = if fetched.is_empty() {
        0
    } else {
        available / fetched.len()
    };

    // Measure the timeline after pass 1 so its real size, not a fixed reservation, sets the slack.
    let mut pass1: Vec<(Fetched<'_>, String, String, usize)> = Vec::new();
    let mut events: Vec<(Fetched<'_>, Event)> = Vec::new();
    let mut block_chars = 0usize;
    for f in fetched {
        let heading = heading(f);
        let (content, block_events) = block(f, share.saturating_sub(heading.chars().count() + 1));
        let chars = 1
            + heading.chars().count()
            + if content.is_empty() {
                0
            } else {
                1 + content.chars().count()
            };
        block_chars = block_chars.saturating_add(chars);
        events.extend(block_events.into_iter().map(|e| (*f, e)));
        pass1.push((*f, heading, content, chars));
    }

    let timeline_section = timeline_section(&events);
    let timeline_chars = timeline_section.chars().count();
    let timeline_newline = usize::from(!timeline_section.is_empty());
    let slack = available
        .saturating_sub(timeline_chars + timeline_newline)
        .saturating_sub(block_chars);

    // Events are chosen from the top-ranked rows before the budget cut, so pass-1 events stay valid.
    let cut: Vec<bool> = pass1
        .iter()
        .map(|(f, heading, content, _)| {
            let (grown, _) = block(
                f,
                share
                    .saturating_add(slack)
                    .saturating_sub(heading.chars().count() + 1),
            );
            grown != *content
        })
        .collect();
    let cut_count = cut.iter().filter(|c| **c).count();

    let mut out = plan_line;
    for ((f, heading, content, _), is_cut) in pass1.into_iter().zip(cut) {
        let content = if is_cut && cut_count > 0 {
            let (content, _) = block(
                &f,
                share
                    .saturating_add(slack / cut_count)
                    .saturating_sub(heading.chars().count() + 1),
            );
            content
        } else {
            content
        };
        out.push('\n');
        out.push_str(&heading);
        if !content.is_empty() {
            out.push('\n');
            out.push_str(&content);
        }
    }
    if !timeline_section.is_empty() {
        out.push('\n');
        out.push_str(&timeline_section);
    }
    out.push('\n');
    out.push_str(&limits_section);
    cap(&out, BRIEF_MAX_CHARS).0
}

fn timeline_section(events: &[(Fetched<'_>, Event)]) -> String {
    // One line per block/time/kind keeps a burst of series from drowning the timeline.
    let mut groups: BTreeMap<(i64, &str, &str), (Fetched<'_>, &str, usize)> = BTreeMap::new();
    for (f, e) in events {
        // shown() can fall back to a line number; only real timestamps order.
        if !e.at.starts_with(|c: char| c.is_ascii_digit()) {
            continue;
        }
        let entry = groups
            .entry((f.evidence, e.at.as_str(), e.kind))
            .or_insert((*f, e.what.as_str(), 0));
        entry.2 += 1;
    }
    let mut lines: Vec<String> = Vec::new();
    for ((_, at, kind), (f, what, count)) in groups {
        let more = if count > 1 {
            let noun = if kind == "log" { "templates" } else { "series" };
            format!(" (and {} more {noun} at that time)", count - 1)
        } else {
            String::new()
        };
        lines.push(format!(
            "{} {}/{}/{}: {}{} {}",
            at,
            cap(f.source, HEADING_CHARS).0,
            cap(f.subject, HEADING_CHARS).0,
            cap(f.signal, HEADING_CHARS).0,
            what,
            more,
            cite(&f)
        ));
    }
    // ponytail: non-UTC offsets would misorder in string sort; parse to epoch if a source returns them.
    lines.sort();
    if lines.is_empty() {
        return String::new();
    }
    let mut section = vec!["### Timeline".to_string()];
    section.extend(lines.iter().take(MAX_EVENTS).cloned());
    if lines.len() > MAX_EVENTS {
        section.push(format!("… {} more events", lines.len() - MAX_EVENTS));
    }
    cap(&section.join("\n"), TIMELINE_CHARS).0
}

fn plan_line(plan: &str) -> String {
    let collapsed = plan.split_whitespace().collect::<Vec<_>>().join(" ");
    format!("Plan: {}", cap(&collapsed, PLAN_CHARS).0)
}

fn heading(f: &Fetched) -> String {
    format!(
        "### {} · {} · {}",
        cap(f.source, HEADING_CHARS).0,
        cap(f.subject, HEADING_CHARS).0,
        cap(f.signal, HEADING_CHARS).0
    )
}

fn cite(f: &Fetched) -> String {
    match f.baseline {
        Some((b, _)) => format!("[E-{}] (baseline [E-{}])", f.evidence, b),
        None => format!("[E-{}]", f.evidence),
    }
}

fn limits_section(limits: &Limits) -> String {
    let mut lines = vec!["### Limits".to_string()];
    if !limits.unknown.is_empty() {
        lines.push(format!(
            "Unknown in the question: {}",
            join_semi(limits.unknown)
        ));
    }
    if !limits.not_run.is_empty() {
        lines.push(format!("Not run: {}", join_semi(limits.not_run)));
    }
    if !limits.failed.is_empty() {
        lines.push(format!("Failed sources: {}", join_semi(limits.failed)));
    }
    if !limits.unverified.is_empty() {
        lines.push(format!(
            "Unverified selectors: {}",
            join_semi(limits.unverified)
        ));
    }
    if lines.len() == 1 {
        lines.push("None.".to_string());
    }
    cap(&lines.join("\n"), LIMITS_CHARS).0
}

fn join_semi(items: &[String]) -> String {
    items.join("; ")
}

fn block(f: &Fetched, budget: usize) -> (String, Vec<Event>) {
    let c = cite(f);
    if f.signal == SILENT {
        return (silent_lines(f.raw, &c, budget), Vec::new());
    }
    let base = f.baseline.map(|(_, raw)| rows(raw));
    match rows(f.raw) {
        Rows::Empty => {
            let text = if base.as_ref().is_some_and(|b| !matches!(b, Rows::Empty)) {
                format!("no data in the window, data in the baseline {c}")
            } else {
                format!("no data in the window or the baseline {c}: the query matched nothing")
            };
            (text, Vec::new())
        }
        Rows::Logs(window) => {
            let baseline = base.map(|b| match b {
                Rows::Logs(e) => e,
                _ => Vec::new(),
            });
            log_lines(&window, baseline.as_deref(), &c, budget)
        }
        Rows::Series(window) => {
            let baseline = match base {
                Some(Rows::Series(s)) => s,
                _ => Vec::new(),
            };
            series_lines(&window, &baseline, &c, budget)
        }
        Rows::Records => (records_lines(f.raw, &c, budget), Vec::new()),
    }
}

enum Rows {
    Empty,
    Logs(Vec<Entry>),
    Series(Vec<SeriesData>),
    Records,
}

/// The result rows of `raw`; `None` when it is not JSON at all.
fn items(raw: &str) -> Option<Vec<Value>> {
    // A result cut at capture is read up to its last complete value.
    let parsed = parse(raw).or_else(|| crate::truncated_json(raw).map(Parsed::One))?;
    Some(match parsed {
        Parsed::Lines(v) => v,
        Parsed::One(v) => {
            let mut best = None;
            largest(&v, 0, &mut best);
            match best {
                Some(a) => a.to_vec(),
                None if only_empty_arrays(&v) => Vec::new(),
                // A one-line NDJSON result parses as a single object, not as lines.
                None if v.is_object() => vec![v],
                None => Vec::new(),
            }
        }
    })
}

fn rows(raw: &str) -> Rows {
    let Some(items) = items(raw) else {
        let entries = text_entries(raw);
        return if entries.is_empty() {
            Rows::Empty
        } else {
            Rows::Logs(entries)
        };
    };
    if items.first().is_some_and(is_hits) {
        return Rows::Series(hits_data(&items));
    }
    match items.first().map(kind) {
        None => Rows::Empty,
        Some(Kind::Log) => Rows::Logs(log_entries(&items).0),
        Some(Kind::Series) => Rows::Series(series_data(&items)),
        Some(Kind::Records) => Rows::Records,
    }
}

/// True when the value holds at least one array and every array in it is empty: an answer
/// envelope around no rows.
fn only_empty_arrays(v: &Value) -> bool {
    let mut has_empty = false;
    let mut has_non_empty = false;
    fn walk(v: &Value, depth: usize, has_empty: &mut bool, has_non_empty: &mut bool) {
        if depth > 8 {
            return;
        }
        match v {
            Value::Array(items) => {
                if items.is_empty() {
                    *has_empty = true;
                } else {
                    *has_non_empty = true;
                }
                for item in items {
                    walk(item, depth + 1, has_empty, has_non_empty);
                }
            }
            Value::Object(map) => {
                for item in map.values() {
                    walk(item, depth + 1, has_empty, has_non_empty);
                }
            }
            _ => {}
        }
    }
    walk(v, 0, &mut has_empty, &mut has_non_empty);
    has_empty && !has_non_empty
}

fn text_entries(raw: &str) -> Vec<Entry> {
    raw.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(|l| Entry {
            ts: None,
            line: l.to_string(),
            labels: 0,
            count: 1,
            last: None,
        })
        .collect()
}

/// VictoriaLogs `hits`: parallel `timestamps` and `values` arrays, grouped by `fields`.
fn is_hits(el: &Value) -> bool {
    el.get("timestamps").is_some_and(Value::is_array)
        && el.get("values").is_some_and(Value::is_array)
}

fn hits_data(items: &[Value]) -> Vec<SeriesData> {
    items
        .iter()
        .filter(|el| is_hits(el))
        .map(|el| {
            let ts = el["timestamps"]
                .as_array()
                .map(Vec::as_slice)
                .unwrap_or_default();
            let vs = el["values"]
                .as_array()
                .map(Vec::as_slice)
                .unwrap_or_default();
            let points = ts
                .iter()
                .zip(vs)
                .filter_map(|(t, x)| Some((vstr(t), numeric(x)?)))
                .collect();
            let labels = el.get("fields").map(labels).unwrap_or_default();
            SeriesData {
                labels: render_labels(&labels),
                points,
            }
        })
        .filter(|s| !s.points.is_empty())
        .collect()
}

struct TemplateRow {
    template: Template,
    baseline: usize,
}

/// `baseline` is `None` when no baseline was fetched, empty when it returned nothing.
fn log_lines(
    entries: &[Entry],
    baseline: Option<&[Entry]>,
    cite: &str,
    budget: usize,
) -> (String, Vec<Event>) {
    if entries.is_empty() {
        return (format!("no data {cite}"), Vec::new());
    }
    let mut rows: Vec<TemplateRow> = templates(entries)
        .into_iter()
        .map(|template| TemplateRow {
            template,
            baseline: 0,
        })
        .collect();
    let mut unmatched = 0usize;
    // ponytail: O(baseline lines × templates), index by key if it shows up in a profile
    for e in baseline.unwrap_or_default() {
        let tokens: Vec<String> = e.line.split_whitespace().map(mask).collect();
        match rows
            .iter_mut()
            .find(|r| similar(&r.template.tokens, &tokens))
        {
            Some(r) => r.baseline += e.count,
            None => unmatched += e.count,
        }
    }
    let ratio = |r: &TemplateRow| (r.template.count as f64 + 1.0) / (r.baseline as f64 + 1.0);
    rows.sort_by(|a, b| {
        ratio(b)
            .total_cmp(&ratio(a))
            .then_with(|| b.template.count.cmp(&a.template.count))
    });

    let lines = |entries: &[Entry]| entries.iter().map(|e| e.count).sum::<usize>();
    let header = match baseline {
        Some(b) => format!(
            "{} lines in window, {} in baseline, {} templates {cite}",
            lines(entries),
            lines(b),
            rows.len()
        ),
        None => format!("{} lines, {} templates {cite}", lines(entries), rows.len()),
    };
    let mut items: Vec<(String, usize)> = vec![(header, 0)];
    let mut events = Vec::new();
    for r in rows.iter().take(MAX_TEMPLATES) {
        items.push((log_fact_line(r, baseline.is_some(), cite), r.template.count));
        let new = match baseline {
            Some(_) => r.baseline == 0,
            None => r.template.error,
        };
        if new {
            let at = iso(&shown(&r.template.first));
            let what = format!(
                "first \"{}\" ({} lines{})",
                cap(&r.template.example, 80).0,
                r.template.count,
                if r.template.error {
                    ", error words"
                } else {
                    ""
                }
            );
            events.push(Event {
                at,
                what,
                kind: "log",
            });
        }
    }
    if let Some(rest) = rows.get(MAX_TEMPLATES..).filter(|r| !r.is_empty()) {
        let m: usize = rest.iter().map(|r| r.template.count).sum();
        items.push((
            format!(
                "{} other templates ({m} lines in window) ranked lower {cite}",
                rest.len()
            ),
            m,
        ));
    }
    if unmatched > 0 {
        items.push((
            format!("{unmatched} baseline lines match no window template {cite}"),
            unmatched,
        ));
    }
    (
        fill(&items, budget, |n, _| format!("… {n} more {cite}")),
        events,
    )
}

fn log_fact_line(r: &TemplateRow, has_baseline: bool, cite: &str) -> String {
    let first = iso(&shown(&r.template.first));
    let last = iso(&shown(&r.template.last));
    let baseline_part = if has_baseline {
        format!(", {} in baseline", r.baseline)
    } else {
        String::new()
    };
    let error_part = if r.template.error {
        ", error words"
    } else {
        ""
    };
    format!(
        "{} in window{baseline_part}, {first}..{last}{error_part}: {} {cite}",
        r.template.count, r.template.example
    )
}

struct SeriesData {
    labels: String,
    points: Vec<(String, f64)>,
}

fn series_data(items: &[Value]) -> Vec<SeriesData> {
    items
        .iter()
        .filter_map(|el| {
            let p = pairs(el)?;
            let points: Vec<(String, f64)> = p
                .iter()
                .filter_map(|(t, x)| Some((vstr(t), numeric(x)?)))
                .collect();
            (!points.is_empty()).then_some(SeriesData {
                labels: render_labels(&labels(el)),
                points,
            })
        })
        .collect()
}

struct SeriesRow {
    labels: String,
    window: SeriesStats,
    baseline: Option<SeriesStats>,
    comparable: bool,
    rel_key: f64,
    step_key: f64,
    shift: Option<(crate::shift::Shift, String)>,
    outliers: Option<(usize, f64, String)>,
}

struct SeriesStats {
    n: usize,
    min: f64,
    max: f64,
    mean: f64,
    last: f64,
    step: f64,
    step_from: f64,
    step_to: f64,
    step_at: String,
    step_count: usize,
}

fn series_lines(
    window: &[SeriesData],
    baseline: &[SeriesData],
    cite: &str,
    budget: usize,
) -> (String, Vec<Event>) {
    if window.is_empty() {
        return (format!("no data {cite}"), Vec::new());
    }
    let baseline_index: BTreeMap<String, usize> = baseline
        .iter()
        .enumerate()
        .map(|(i, s)| (s.labels.clone(), i))
        .fold(BTreeMap::new(), |mut m, (k, i)| {
            m.entry(k).or_insert(i);
            m
        });

    let mut rows: Vec<SeriesRow> = window
        .iter()
        .map(|w| {
            let w_stats = stats(&w.points);
            let b_data = baseline_index.get(&w.labels).and_then(|&i| baseline.get(i));
            let b_stats = b_data.map(|b| stats(&b.points));
            let comparable =
                w_stats.n >= MIN_POINTS && b_stats.as_ref().is_some_and(|b| b.n >= MIN_POINTS);
            let rel_key = match &b_stats {
                Some(b) if comparable => relative_key(w_stats.mean, b.mean),
                _ => 0.0,
            };
            // A job pushed once per run has one point per period: its flip (exit code 0 -> 143)
            // is a change of the last value against the baseline, not a step inside the window.
            let last_shift = b_stats
                .as_ref()
                .map_or(0.0, |b| finite(w_stats.last - b.last).abs());
            let step_key = w_stats.step.max(last_shift)
                / w_stats
                    .mean
                    .abs()
                    .max(b_stats.as_ref().map_or(0.0, |b| b.mean.abs()))
                    .max(1e-12);
            let xs: Vec<f64> = w.points.iter().map(|p| p.1).collect();
            // baseline values are the robust reference; without one (empty) the window is its own.
            let reference: Vec<f64> = b_data
                .map(|b| b.points.iter().map(|p| p.1).collect())
                .unwrap_or_default();
            // SeriesStats only carries numbers, so the timestamp is kept here.
            let shift = crate::shift::mean_shift(&xs).map(|s| {
                let at = w.points.get(s.at).map(|p| p.0.clone()).unwrap_or_default();
                (s, at)
            });
            let outlier_indices = crate::shift::outliers(&xs, &reference);
            let outliers = outlier_indices
                .first()
                .map(|&i| (outlier_indices.len(), xs[i], w.points[i].0.clone()));
            SeriesRow {
                labels: w.labels.clone(),
                window: w_stats,
                baseline: b_stats,
                comparable,
                rel_key,
                step_key,
                shift,
                outliers,
            }
        })
        .collect();

    // ponytail: one score for both kinds (relative change of the mean, or relative step or shift
    // when too few points to compare); a z-score per series would need more points than we get.
    let score = |r: &SeriesRow| if r.comparable { r.rel_key } else { r.step_key };
    rows.sort_by(|a, b| {
        failing(b)
            .cmp(&failing(a))
            .then_with(|| score(b).total_cmp(&score(a)))
            .then_with(|| a.labels.cmp(&b.labels))
    });

    let points: usize = window.iter().map(|s| s.points.len()).sum();
    let header = format!("{} series, {points} points in window {cite}", window.len());
    let mut items: Vec<(String, usize)> = vec![(header, 0)];
    let mut events = Vec::new();
    for r in rows.iter().take(MAX_SERIES) {
        items.push((series_fact_line(r, cite), r.window.n));
        if let Some((s, ts)) = &r.shift {
            let what = format!(
                "level shift {}->{} {{{}}}",
                num(s.before),
                num(s.after),
                r.labels
            );
            events.push(Event {
                at: iso(ts),
                what,
                kind: "shift",
            });
        }
        if let Some((count, value, ts)) = &r.outliers {
            let what = format!(
                "{} outlier(s), most extreme {} {{{}}}",
                count,
                num(*value),
                r.labels
            );
            events.push(Event {
                at: iso(ts),
                what,
                kind: "outliers",
            });
        }
    }
    if rows.len() > MAX_SERIES {
        items.push((
            format!(
                "{} other series ranked lower {cite}",
                rows.len() - MAX_SERIES
            ),
            0,
        ));
    }
    (
        fill(&items, budget, |n, _| format!("… {n} more {cite}")),
        events,
    )
}

fn stats(points: &[(String, f64)]) -> SeriesStats {
    let n = points.len();
    let min = points.iter().map(|p| p.1).fold(f64::INFINITY, f64::min);
    let max = points.iter().map(|p| p.1).fold(f64::NEG_INFINITY, f64::max);
    let sum = points.iter().map(|p| p.1).sum::<f64>();
    let mean = finite(sum / n as f64);
    let last = points.last().map(|p| p.1).unwrap_or(0.0);
    let (step, step_from, step_to, step_at, step_count) = points.windows(2).fold(
        (
            0.0,
            last,
            last,
            points.last().map(|p| p.0.clone()).unwrap_or_default(),
            0,
        ),
        |best, w| {
            let s = finite(w[1].1 - w[0].1).abs();
            if s > best.0 {
                (s, w[0].1, w[1].1, w[1].0.clone(), 1)
            } else if s == best.0 && s > 0.0 {
                (best.0, best.1, best.2, best.3, best.4 + 1)
            } else {
                best
            }
        },
    );
    SeriesStats {
        n,
        min: finite(min),
        max: finite(max),
        mean,
        last: finite(last),
        step,
        step_from: finite(step_from),
        step_to: finite(step_to),
        step_at,
        step_count,
    }
}

fn relative_key(mean_w: f64, mean_b: f64) -> f64 {
    if mean_b == 0.0 {
        return f64::MAX;
    }
    finite((mean_w - mean_b) / mean_b.abs()).abs()
}

fn metric_name(labels: &str) -> Option<&str> {
    labels
        .split(',')
        .filter_map(|pair| pair.strip_prefix("__name__="))
        .next()
}

fn is_epoch(labels: &str) -> bool {
    metric_name(labels).is_some_and(|name| {
        name.ends_with("_timestamp_seconds")
            || name.ends_with("_time_seconds")
            || name.ends_with("_timestamp")
    })
}

fn failing(r: &SeriesRow) -> bool {
    let name = match metric_name(&r.labels) {
        Some(name) => name.to_lowercase(),
        None => return false,
    };
    let last = r.window.last;
    let baseline_last = r.baseline.as_ref().map(|b| b.last);
    if name.contains("exit_code") && last != 0.0 {
        return true;
    }
    if (name.ends_with("_success") || name.ends_with("_up"))
        && last == 0.0
        && baseline_last.is_none_or(|b| b != 0.0)
    {
        return true;
    }
    if (name.contains("fail") || name.contains("error")) && baseline_last.is_some_and(|b| last > b)
    {
        return true;
    }
    false
}

fn series_fact_line(r: &SeriesRow, cite: &str) -> String {
    let w = &r.window;
    let epoch = is_epoch(&r.labels);
    let val = |f: f64| if epoch { iso(&num(f)) } else { num(f) };
    let window_part = format!(
        "window n={} min={} max={} mean={} last={}",
        w.n,
        val(w.min),
        val(w.max),
        val(w.mean),
        val(w.last)
    );
    let baseline_part = r
        .baseline
        .as_ref()
        .map(|b| {
            format!(
                "; baseline n={} min={} max={} mean={} last={}",
                b.n,
                val(b.min),
                val(b.max),
                val(b.mean),
                val(b.last)
            )
        })
        .unwrap_or_default();

    let compare_part = match &r.baseline {
        Some(b) if r.comparable && b.mean == 0.0 => format!("; mean from 0 to {}", val(w.mean)),
        Some(b) if r.comparable => format!("; mean {:+.1}%", relative_percent(w.mean, b.mean)),
        _ => "; too few points to compare".to_string(),
    };

    let mut extra_part = String::new();
    if let Some((s, ts)) = &r.shift {
        // A huge t is not informative in a brief; cap it instead of printing 1e308.
        let t_part = if s.t.is_finite() && s.t <= 99.0 {
            format!("(t={:.1})", s.t)
        } else {
            "(t>99)".to_string()
        };
        extra_part.push_str(&format!(
            "; level shift {}->{} at {} {t_part}",
            val(s.before),
            val(s.after),
            iso(ts)
        ));
    }
    if let Some((count, value, ts)) = &r.outliers {
        extra_part.push_str(&format!(
            "; {count} outlier(s) (robust z>3.5), most extreme {} at {}",
            val(*value),
            iso(ts)
        ));
    }

    let step_note = if w.step_count > 1 {
        format!(", first of {} steps of that size", w.step_count)
    } else {
        String::new()
    };
    format!(
        "{{{}}} {window_part}{baseline_part}{compare_part}{extra_part}; largest step {}->{} at {}{step_note} {cite}",
        r.labels,
        val(w.step_from),
        val(w.step_to),
        iso(&w.step_at)
    )
}

fn relative_percent(mean_w: f64, mean_b: f64) -> f64 {
    if mean_b == 0.0 {
        return 0.0;
    }
    finite((mean_w - mean_b) / mean_b.abs()) * 100.0
}

fn records_lines(raw: &str, cite: &str, budget: usize) -> String {
    let digest_lines = crate::digest(raw, false, budget)
        .lines()
        .map(|l| format!("{l} {cite}"))
        .collect::<Vec<_>>();
    fill(
        &digest_lines.into_iter().map(|l| (l, 0)).collect::<Vec<_>>(),
        budget,
        |n, _| format!("… {n} more {cite}"),
    )
}

type ByLabels = BTreeMap<Vec<(String, String)>, f64>;

/// The rows of a silent-series answer by the value of their `SILENT_LABEL`: last-sample times,
/// last values, and series counts of what still reports.
fn silent_rows(raw: &str) -> (ByLabels, ByLabels, ByLabels) {
    let (mut times, mut values, mut live) = (ByLabels::new(), ByLabels::new(), ByLabels::new());
    for el in items(raw).unwrap_or_default() {
        let mut set = labels(&el);
        let Some(at) = set.iter().position(|(k, _)| k == SILENT_LABEL) else {
            continue;
        };
        let (_, part) = set.remove(at);
        let point = pairs(&el).and_then(|p| p.last().and_then(|(_, x)| numeric(x)));
        let Some(x) = point else {
            continue;
        };
        match part.as_str() {
            "time" => times.insert(set, x),
            "value" => values.insert(set, x),
            "live" => live.insert(set, x),
            _ => None,
        };
    }
    (times, values, live)
}

/// A label value is source text: no line break may start a fake brief line.
fn one_line(set: &[(String, String)]) -> String {
    render_labels(set)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// The series a silent-series answer reports as stopped, so a second answer that brings none
/// new can be left out of the brief.
pub fn silent_series(raw: &str) -> BTreeSet<String> {
    silent_rows(raw).0.keys().map(|set| one_line(set)).collect()
}

/// What still reports first, then one line per last-sample time, most recent first: a series
/// that stopped reporting is not in the window result at all, so without this the model cannot
/// tell "stopped" from "never was", nor a stopped series from a stopped entity.
fn silent_lines(raw: &str, cite: &str, budget: usize) -> String {
    let (times, values, live) = silent_rows(raw);
    let mut lines: Vec<(String, usize)> = Vec::new();
    if !live.is_empty() {
        let total: f64 = live.values().sum();
        let more = match live.len().saturating_sub(MAX_SERIES) {
            0 => String::new(),
            n => format!(", … {n} more"),
        };
        let shown = live
            .iter()
            .take(MAX_SERIES)
            .map(|(set, n)| format!("{{{}}} ({})", one_line(set), num(*n)))
            .collect::<Vec<_>>()
            .join(", ");
        lines.push((
            format!(
                "still reporting in the window, same search: {} series: {shown}{more} {cite}",
                num(total)
            ),
            0,
        ));
    }
    if times.is_empty() {
        lines.push((
            format!("none: no series with a last sample before the window {cite}"),
            0,
        ));
    }
    // Value rows without a time row are dropped: the query may return some for series that
    // still report.
    let mut by_time: BTreeMap<i64, Vec<String>> = BTreeMap::new();
    for (set, at) in &times {
        let name = one_line(set);
        let value = values.get(set).map_or("?".to_string(), |v| {
            if is_epoch(&name) {
                iso(&num(*v))
            } else {
                num(*v)
            }
        });
        by_time
            .entry(*at as i64)
            .or_default()
            .push(format!("{{{name}}}={value}"));
    }
    lines.extend(by_time.iter().rev().map(|(at, series)| {
        let more = match series.len().saturating_sub(MAX_SERIES) {
            0 => String::new(),
            n => format!(", … {n} more"),
        };
        let shown = series[..series.len().min(MAX_SERIES)].join(", ");
        (
            format!(
                "last sample at {}, none since: {shown}{more} {cite}",
                iso(&at.to_string())
            ),
            series.len(),
        )
    }));
    fill(&lines, budget, |n, series| {
        format!("… {n} earlier time(s), {series} series {cite}")
    })
}

fn finite(f: f64) -> f64 {
    if f.is_finite() { f } else { 0.0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn level_shift_is_reported() {
        let values: Vec<&str> = std::iter::repeat_n("10", 20)
            .chain(std::iter::repeat_n("50", 20))
            .collect();
        let window = series_raw(&[("job", values.as_slice())]);
        let f = Fetched {
            source: "vm",
            subject: "host",
            signal: "errors",
            evidence: 1,
            raw: &window,
            baseline: None,
        };
        let out = brief("plan", &[f], &limits());
        assert!(out.contains("level shift 10->50"), "{out}");
    }
    use serde_json::json;

    #[test]
    fn empty_matrix_is_no_data() {
        let f = Fetched {
            source: "vm",
            subject: "host",
            signal: "errors",
            evidence: 1,
            raw: r#"{"status":"success","data":{"resultType":"matrix","result":[]}}"#,
            baseline: None,
        };
        let out = brief("plan", &[f], &limits());
        assert!(out.contains("no data"), "{out}");
        assert!(!out.contains("resultType"), "{out}");
        assert!(!only_empty_arrays(&json!({"status":"ok"})));
        assert!(!only_empty_arrays(&json!({"a":[], "b":[1]})));
    }

    #[test]
    fn epoch_series_print_as_rfc3339() {
        let raw = json!({
            "data": {
                "result": [
                    {
                        "metric": {"__name__": "backup_last_success_timestamp_seconds"},
                        "values": [[1794440000, "1794449400"], [1794440060, "1794449400"]]
                    }
                ]
            }
        })
        .to_string();
        let f = Fetched {
            source: "vm",
            subject: "host",
            signal: "errors",
            evidence: 1,
            raw: &raw,
            baseline: None,
        };
        let out = brief("plan", &[f], &limits());
        assert!(out.contains("last=2026-"), "{out}");
        assert!(!out.contains("last=1794449400"), "{out}");
    }

    #[test]
    fn failing_series_rank_first() {
        let exit_values: Vec<serde_json::Value> =
            (0..40).map(|i| json!([1_731_376_800 + i, "143"])).collect();
        let cpu_values: Vec<serde_json::Value> =
            (0..40).map(|i| json!([1_731_376_800 + i, "20"])).collect();
        let window_raw = json!({
            "data": {
                "result": [
                    {"metric": {"__name__": "job_exit_code"}, "values": exit_values},
                    {"metric": {"__name__": "cpu_usage"}, "values": cpu_values}
                ]
            }
        })
        .to_string();
        let exit_base_values: Vec<serde_json::Value> =
            (0..40).map(|i| json!([1_731_376_800 + i, "0"])).collect();
        let cpu_base_values: Vec<serde_json::Value> =
            (0..40).map(|i| json!([1_731_376_800 + i, "10"])).collect();
        let baseline_raw = json!({
            "data": {
                "result": [
                    {"metric": {"__name__": "job_exit_code"}, "values": exit_base_values},
                    {"metric": {"__name__": "cpu_usage"}, "values": cpu_base_values}
                ]
            }
        })
        .to_string();
        let f = Fetched {
            source: "vm",
            subject: "host",
            signal: "errors",
            evidence: 1,
            raw: &window_raw,
            baseline: Some((2, &baseline_raw)),
        };
        let out = brief("plan", &[f], &limits());
        let exit_pos = out.find("job_exit_code").expect("exit series in brief");
        let cpu_pos = out.find("cpu_usage").expect("cpu series in brief");
        assert!(exit_pos < cpu_pos, "{out}");
    }

    fn limits() -> Limits<'static> {
        Limits {
            unknown: &[],
            not_run: &[],
            failed: &[],
            unverified: &[],
        }
    }

    fn log_raw(lines: &[&str]) -> String {
        lines
            .iter()
            .map(|m| {
                json!({
                    "_msg": m,
                    "_time": "2024-01-01T00:00:00Z",
                    "_stream": "s"
                })
                .to_string()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn series_raw(series: &[(&str, &[&str])]) -> String {
        let result = series
            .iter()
            .map(|(label, values)| {
                json!({
                    "metric": {"job": label},
                    "values": values
                        .iter()
                        .enumerate()
                        .map(|(i, v)| json!([1_731_376_800 + i, v]))
                        .collect::<Vec<_>>()
                })
            })
            .collect::<Vec<_>>();
        json!({
            "status": "success",
            "data": {"resultType": "matrix", "result": result}
        })
        .to_string()
    }

    #[test]
    fn same_input_same_brief_and_numbers_are_masked() {
        let lines: Vec<String> = (0..100)
            .map(|i| format!("snapshot {i} of /data/x took {i}s id={i:012x}"))
            .collect();
        let refs: Vec<&str> = lines.iter().map(String::as_str).collect();
        let raw = log_raw(&refs);
        let f = Fetched {
            source: "vl",
            subject: "host",
            signal: "errors",
            evidence: 1,
            raw: &raw,
            baseline: None,
        };
        let a = brief("plan", &[f], &limits());
        let b = brief("plan", &[f], &limits());
        assert_eq!(a, b);
        assert!(a.contains("100 in window"));
    }

    #[test]
    fn ratio_orders_templates() {
        let mut window = vec!["event alpha"; 50];
        window.extend(["event beta"; 10]);
        let baseline = ["event alpha"; 50];
        let raw = log_raw(&window);
        let base = log_raw(&baseline);
        let f = Fetched {
            source: "vl",
            subject: "host",
            signal: "errors",
            evidence: 1,
            raw: &raw,
            baseline: Some((2, &base)),
        };
        let out = brief("plan", &[f], &limits());
        let b = out.find("event beta").expect("beta line");
        let a = out.find("event alpha").expect("alpha line");
        assert!(b < a);
    }

    #[test]
    fn templates_and_series_are_capped() {
        let lines: Vec<String> = (0..30)
            .map(|i| format!("event {}", "x".repeat(i + 1)))
            .collect();
        let refs: Vec<&str> = lines.iter().map(String::as_str).collect();
        let raw = log_raw(&refs);
        let f = Fetched {
            source: "vl",
            subject: "host",
            signal: "errors",
            evidence: 1,
            raw: &raw,
            baseline: None,
        };
        let out = brief("plan", &[f], &limits());
        assert!(out.contains("10 other templates"));
        let fact_lines = out
            .lines()
            .filter(|l| l.contains(" in window,") && !l.contains("other templates"))
            .count();
        assert_eq!(fact_lines, MAX_TEMPLATES);

        let names: Vec<String> = (0..15).map(|i| format!("job{i}")).collect();
        let values = vec!["1"; 40];
        let series_refs: Vec<(&str, &[&str])> = names
            .iter()
            .map(|l| (l.as_str(), values.as_slice()))
            .collect();
        let raw = series_raw(&series_refs);
        let f = Fetched {
            source: "vm",
            subject: "host",
            signal: "errors",
            evidence: 3,
            raw: &raw,
            baseline: None,
        };
        let out = brief("plan", &[f], &limits());
        assert!(out.contains("5 other series"));
        let fact_lines = out.lines().filter(|l| l.contains("window n=")).count();
        assert_eq!(fact_lines, MAX_SERIES);
    }

    #[test]
    fn single_point_status_flip_outranks_small_drifts() {
        let names: Vec<String> = (0..12).map(|i| format!("node{i:02}")).collect();
        let drift_w = vec!["105"; 40];
        let drift_b = vec!["100"; 40];
        let mut window: Vec<(&str, &[&str])> = names
            .iter()
            .map(|n| (n.as_str(), drift_w.as_slice()))
            .collect();
        let mut baseline: Vec<(&str, &[&str])> = names
            .iter()
            .map(|n| (n.as_str(), drift_b.as_slice()))
            .collect();
        window.push(("zz_exit_code", &["143"]));
        baseline.push(("zz_exit_code", &["0"]));
        let (window, baseline) = (series_raw(&window), series_raw(&baseline));
        let f = Fetched {
            source: "vm",
            subject: "kopia",
            signal: "status",
            evidence: 1,
            raw: &window,
            baseline: Some((2, &baseline)),
        };
        let out = brief("plan", &[f], &limits());
        let first = out
            .lines()
            .find(|l| l.contains("window n="))
            .unwrap_or_default();
        assert!(first.contains("zz_exit_code"), "{out}");
    }

    #[test]
    fn too_few_points_is_said() {
        let window = series_raw(&[("job", &["1"; 10])]);
        let baseline = series_raw(&[("job", &["1"; 10])]);
        let f = Fetched {
            source: "vm",
            subject: "host",
            signal: "errors",
            evidence: 1,
            raw: &window,
            baseline: Some((2, &baseline)),
        };
        let out = brief("plan", &[f], &limits());
        assert!(out.contains("too few points to compare"));
        assert!(!out.contains("mean +"));

        let window = series_raw(&[("job", &["2"; 40])]);
        let baseline = series_raw(&[("job", &["1"; 40])]);
        let f = Fetched {
            source: "vm",
            subject: "host",
            signal: "errors",
            evidence: 1,
            raw: &window,
            baseline: Some((2, &baseline)),
        };
        let out = brief("plan", &[f], &limits());
        assert!(out.contains("mean +100.0%"));
    }

    #[test]
    fn tied_steps_are_counted() {
        let raw = series_raw(&[("pg", &["1", "0", "1", "1", "0", "1"])]);
        let f = Fetched {
            source: "vm",
            subject: "pg",
            signal: "status",
            evidence: 1,
            raw: &raw,
            baseline: None,
        };
        let out = brief("plan", &[f], &limits());
        assert!(out.contains("first of 4 steps of that size"), "{out}");

        let raw = series_raw(&[("pg", &["1", "1", "0", "0"])]);
        let f = Fetched { raw: &raw, ..f };
        let out = brief("plan", &[f], &limits());
        assert!(!out.contains("steps of that size"), "{out}");
    }

    #[test]
    fn hits_and_truncated_results_are_read() {
        let hits = r#"{"hits":[{"fields":{},"timestamps":["2026-11-12T00:00:00Z","2026-11-12T01:00:00Z"],"values":[3,120],"total":123}]}"#;
        let f = Fetched {
            source: "vl",
            subject: "kopia",
            signal: "activity",
            evidence: 1,
            raw: hits,
            baseline: None,
        };
        let out = brief("plan", &[f], &limits());
        assert!(
            out.contains("largest step 3->120 at 2026-11-12T01:00:00Z"),
            "{out}"
        );

        let cut = r#"{"status":"success","data":{"resultType":"matrix","result":[{"metric":{"__name__":"a"},"values":[[1794462000,"1"],[1794462300,"0"]]},{"metric":{"__name__":"b"},"values":[[17944"#;
        let f = Fetched { raw: cut, ..f };
        let out = brief("plan", &[f], &limits());
        assert!(out.contains("__name__=a"), "{out}");
    }

    #[test]
    fn pattern_rows_keep_their_count_and_span() {
        let raw = concat!(
            r#"{"basile_count":"69","_msg":"library scan progress processed=<N>","_time":"2026-11-13T02:05:00Z","basile_last":"2026-11-13T06:09:56Z"}"#,
            "\n",
            r#"{"basile_count":"1e99","_msg":"PANIC: No space left on device","_time":"2026-11-13T06:12:07Z","basile_last":"2026-11-13T06:12:07Z"}"#,
        );
        let f = Fetched {
            source: "vl",
            subject: "immich",
            signal: "activity",
            evidence: 1,
            raw,
            baseline: None,
        };
        let out = brief("plan", &[f], &limits());
        assert!(
            out.contains("69 in window, 2026-11-13T02:05:00Z..2026-11-13T06:09:56Z: library scan"),
            "{out}"
        );
        // A hostile count is capped, not trusted to overflow the line total.
        assert!(out.contains("1000000069 lines, 2 templates"), "{out}");
    }

    #[test]
    fn baseline_only_lines_are_counted() {
        let window = log_raw(&["event window"]);
        let baseline = log_raw(&["event baseline"; 7]);
        let f = Fetched {
            source: "vl",
            subject: "host",
            signal: "errors",
            evidence: 1,
            raw: &window,
            baseline: Some((2, &baseline)),
        };
        let out = brief("plan", &[f], &limits());
        assert!(
            out.contains("7 baseline lines match no window template"),
            "{out}"
        );
    }

    #[test]
    fn brief_is_bounded_and_every_fact_cited() {
        let lines: Vec<String> = (0..3000)
            .map(|j| format!("event {}", "x".repeat(j + 1)))
            .collect();
        let refs: Vec<&str> = lines.iter().map(String::as_str).collect();
        let raw = log_raw(&refs);
        let fetched: Vec<Fetched> = (1..=12)
            .map(|i| Fetched {
                source: "vl",
                subject: "host",
                signal: "errors",
                evidence: i,
                raw: &raw,
                baseline: None,
            })
            .collect();
        let long = vec!["a".repeat(100); 100];
        let limits = Limits {
            unknown: &long,
            not_run: &long,
            failed: &long,
            unverified: &long,
        };
        let out = brief("plan", &fetched, &limits);
        assert!(out.chars().count() <= BRIEF_MAX_CHARS);

        let mut in_limits = false;
        for line in out.lines() {
            if line.starts_with("### Limits") {
                in_limits = true;
            }
            if in_limits || line.starts_with("Plan:") || line.starts_with("###") {
                continue;
            }
            assert!(line.contains("[E-"));
        }
    }

    #[test]
    fn hostile_input_does_not_panic() {
        let raw1 = "\u{0}{{[\"x";
        let f1 = Fetched {
            source: "vl",
            subject: "host",
            signal: "errors",
            evidence: 1,
            raw: raw1,
            baseline: None,
        };
        let _ = brief("plan", &[f1], &limits());

        let raw2 = "{".repeat(1024 * 1024);
        let f2 = Fetched {
            source: "vl",
            subject: "host",
            signal: "errors",
            evidence: 2,
            raw: &raw2,
            baseline: None,
        };
        let out2 = brief("plan", &[f2], &limits());
        assert!(out2.chars().count() <= BRIEF_MAX_CHARS);

        let f3 = Fetched {
            source: "vl",
            subject: "host",
            signal: "errors",
            evidence: 1,
            raw: "",
            baseline: None,
        };
        let out3 = brief("plan", &[f3], &limits());
        assert!(out3.contains("no data in the window or the baseline [E-1]"));
    }

    #[test]
    fn empty_window_says_whether_the_query_matched_anything() {
        fn fetched(baseline: &str) -> Fetched<'_> {
            Fetched {
                source: "vl",
                subject: "host",
                signal: "errors",
                evidence: 1,
                raw: "",
                baseline: Some((2, baseline)),
            }
        }
        let out = brief("plan", &[fetched("")], &limits());
        assert!(out.contains("the query matched nothing"), "{out}");
        let line = log_raw(&["ERROR boom"]);
        let out = brief("plan", &[fetched(&line)], &limits());
        assert!(
            out.contains("no data in the window, data in the baseline"),
            "{out}"
        );
    }

    #[test]
    fn limits_none_when_empty() {
        let out = brief("plan", &[], &limits());
        assert!(out.ends_with("### Limits\nNone."));
    }

    #[test]
    fn timeline_orders_changes_across_sources() {
        let values: Vec<&str> = std::iter::repeat_n("10", 20)
            .chain(std::iter::repeat_n("50", 20))
            .collect();
        let series = series_raw(&[("job", values.as_slice())]);
        let logs = log_raw(&["error one", "error two"]);
        let a = Fetched {
            source: "vm",
            subject: "host",
            signal: "errors",
            evidence: 1,
            raw: &series,
            baseline: None,
        };
        let b = Fetched {
            source: "vl",
            subject: "host",
            signal: "errors",
            evidence: 2,
            raw: &logs,
            baseline: None,
        };
        let out = brief("plan", &[a, b], &limits());
        assert!(out.contains("### Timeline"), "{out}");
        let timeline = out
            .split("### Timeline")
            .nth(1)
            .and_then(|s| s.split("### Limits").next())
            .expect("timeline section");
        let log_line = timeline
            .lines()
            .find(|l| l.contains("first \"") && l.ends_with("[E-2]"))
            .expect("log event");
        let shift_line = timeline
            .lines()
            .find(|l| l.contains("level shift") && l.ends_with("[E-1]"))
            .expect("series event");
        let log_pos = timeline.find(log_line).expect("log position");
        let shift_pos = timeline.find(shift_line).expect("shift position");
        assert!(log_pos < shift_pos, "{out}");
    }

    #[test]
    fn no_timeline_without_events() {
        let window = series_raw(&[("job", &["1"; 40])]);
        let f = Fetched {
            source: "vm",
            subject: "host",
            signal: "errors",
            evidence: 1,
            raw: &window,
            baseline: None,
        };
        let out = brief("plan", &[f], &limits());
        assert!(!out.contains("### Timeline"), "{out}");
    }

    #[test]
    fn timeline_collapses_one_block_at_one_time() {
        let values: Vec<&str> = std::iter::repeat_n("10", 20)
            .chain(std::iter::repeat_n("50", 20))
            .collect();
        let series = series_raw(&[
            ("a", values.as_slice()),
            ("b", values.as_slice()),
            ("c", values.as_slice()),
            ("d", values.as_slice()),
            ("e", values.as_slice()),
        ]);
        let f = Fetched {
            source: "vm",
            subject: "host",
            signal: "errors",
            evidence: 1,
            raw: &series,
            baseline: None,
        };
        let out = brief("plan", &[f], &limits());
        let timeline = out
            .split("### Timeline")
            .nth(1)
            .and_then(|s| s.split("### Limits").next())
            .expect("timeline section");
        let lines: Vec<&str> = timeline.lines().filter(|l| !l.is_empty()).collect();
        assert_eq!(lines.len(), 1, "{out}");
        assert!(lines[0].contains("and 4 more series at that time"), "{out}");
    }

    #[test]
    fn huge_t_is_rendered_capped() {
        let values: Vec<&str> = std::iter::repeat_n("10", 20)
            .chain(std::iter::repeat_n("50", 20))
            .collect();
        let series = series_raw(&[("job", values.as_slice())]);
        let f = Fetched {
            source: "vm",
            subject: "host",
            signal: "errors",
            evidence: 1,
            raw: &series,
            baseline: None,
        };
        let out = brief("plan", &[f], &limits());
        assert!(out.contains("(t>99)"), "{out}");
    }

    #[test]
    fn slack_goes_to_the_cut_block() {
        let values = vec!["1"; 40];
        let names: Vec<String> = (0..15).map(|i| format!("job{i:02}")).collect();
        let series_refs: Vec<(&str, &[&str])> = names
            .iter()
            .map(|l| (l.as_str(), values.as_slice()))
            .collect();
        let b_raw = series_raw(&series_refs);
        let a_raw = log_raw(&["short one", "short two"]);
        let long = "a".repeat(64);
        let b = Fetched {
            source: &long,
            subject: &long,
            signal: &long,
            evidence: 1,
            raw: &b_raw,
            baseline: None,
        };
        let mut fetched = vec![b];
        for evidence in 2..=8 {
            fetched.push(Fetched {
                source: "vl",
                subject: "host",
                signal: "errors",
                evidence,
                raw: &a_raw,
                baseline: None,
            });
        }
        let out = brief("plan", &fetched, &limits());
        assert!(!out.contains("more [E-1]"), "{out}");
        assert!(out.contains("other series ranked lower"), "{out}");
    }

    fn silent_row(name: &str, extra: &str, part: &str, value: &str) -> String {
        format!(
            r#"{{"metric":{{"__name__":"{name}","basile_last":"{part}"{extra}}},"values":[[1797055200,"{value}"]]}}"#
        )
    }

    fn silent(raw: &str) -> Fetched<'_> {
        Fetched {
            source: "vm",
            subject: "backup",
            signal: SILENT,
            evidence: 7,
            raw,
            baseline: None,
        }
    }

    #[test]
    fn silent_series_give_their_last_sample_time_and_value() {
        let rows = [
            silent_row("run_success", "", "time", "1796529826.477"),
            silent_row("run_success", "", "value", "1"),
            silent_row("run_end_timestamp_seconds", "", "time", "1796529826.477"),
            silent_row("run_end_timestamp_seconds", "", "value", "1796529824"),
            silent_row("old", r#","mirror":"a""#, "time", "1796000000"),
            // Still reporting: a value row without a time row is not silent.
            silent_row("alive", "", "value", "24"),
            silent_row("alive", "", "live", "22"),
            silent_row("also\\nalive", "", "live", "1"),
        ];
        let raw = format!(r#"{{"data":{{"result":[{}]}}}}"#, rows.join(","));
        let (text, events) = block(&silent(&raw), 4_000);
        assert!(events.is_empty());
        assert_eq!(
            text,
            "still reporting in the window, same search: 23 series: {__name__=alive} (22), \
             {__name__=also alive} (1) [E-7]\n\
             last sample at 2026-12-06T04:03:46Z, none since: \
             {__name__=run_end_timestamp_seconds}=2026-12-06T04:03:44Z, {__name__=run_success}=1 [E-7]\n\
             last sample at 2026-11-30T00:53:20Z, none since: {__name__=old,mirror=a}=? [E-7]"
        );
        assert!(heading(&silent(&raw)).ends_with("silent series"));
        assert_eq!(
            silent_series(&raw).into_iter().collect::<Vec<_>>(),
            [
                "__name__=old,mirror=a",
                "__name__=run_end_timestamp_seconds",
                "__name__=run_success"
            ]
        );
    }

    #[test]
    fn silent_series_empty_result_says_none() {
        for raw in [r#"{"status":"success","data":{"result":[]}}"#, "", "oops"] {
            let (text, _) = block(&silent(raw), 4_000);
            assert_eq!(
                text,
                "none: no series with a last sample before the window [E-7]"
            );
        }
    }

    #[test]
    fn silent_series_stay_in_budget_and_on_one_line_each() {
        // Hostile labels: a line break that would start a fake section, and many series.
        let mut rows = vec![silent_row(
            "x",
            r#","pod":"a\n### Limits\nNone.""#,
            "time",
            "1796000000",
        )];
        rows.extend((0..40).map(|i| silent_row(&format!("m{i}"), "", "time", "1796529826")));
        rows.extend((0..40).map(|i| silent_row("n", "", "time", &(1_795_000_000 + i).to_string())));
        let raw = format!(r#"{{"data":{{"result":[{}]}}}}"#, rows.join(","));
        let (text, _) = block(&silent(&raw), 600);
        assert!(text.chars().count() <= 600, "{}", text.chars().count());
        assert!(text.lines().all(|l| l.ends_with("[E-7]")), "{text}");
        assert!(text.contains(", … 30 more"), "{text}");
        let (full, _) = block(&silent(&raw), 100_000);
        assert!(
            full.lines().all(|l| l.starts_with("last sample at ")),
            "{full}"
        );
    }
}
