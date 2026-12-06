//! Cache key and time-window classification for read-tool results. Pure: no IO, no clock.

use basile_domain::settings::Settings;
use serde_json::Value;
use sha2::{Digest, Sha256};
use time::format_description::well_known::Rfc3339;
use time::{Duration, OffsetDateTime, UtcOffset};

/// Relative instants are floored to this many seconds so that "the last 15 minutes" asked a few
/// seconds apart shares one entry. Absolute instants are keyed exactly.
const BUCKET: i64 = 60;
/// A window ending less than this long ago may still receive data, so it is not closed.
const SETTLE: i64 = 300;
const TIME_ARGS: [&str; 7] = ["start", "end", "time", "from", "to", "since", "until"];
const END_ARGS: [&str; 4] = ["end", "time", "to", "until"];

/// How stable a tool result is, which decides how long it may be reused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Window {
    /// The time range ended long enough ago that the data no longer changes.
    Closed,
    /// The range reaches now, is relative, or could not be understood.
    Open,
    /// A `list*` tool without any time argument.
    Listing,
}

/// The cache key of a call (lowercase hex SHA-256 of the canonical call) and its window class.
/// Argument order does not matter; time arguments are resolved against `now` (relative ones are
/// bucketed, absolute ones kept exact), so an argument that cannot be parsed stays raw in the key
/// and makes the call `Open`.
pub fn key(source: &str, tool: &str, args: &Value, now: OffsetDateTime) -> (String, Window) {
    let mut norm = args.clone();
    let mut any_time = false;
    let mut all_absolute = true;
    let mut latest_end: Option<OffsetDateTime> = None;
    let mut latest: Option<OffsetDateTime> = None;
    if let Value::Object(map) = &mut norm {
        for (k, v) in map.iter_mut() {
            let lk = k.to_ascii_lowercase();
            if !TIME_ARGS.contains(&lk.as_str()) {
                continue;
            }
            any_time = true;
            match parse_time(v, now) {
                Some((t, absolute)) => {
                    let t = if absolute { t } else { floor(t) };
                    // Years before 0 cannot be written as RFC 3339; keep the raw value then.
                    let Ok(text) = t.format(&Rfc3339) else {
                        all_absolute = false;
                        continue;
                    };
                    all_absolute &= absolute;
                    latest = latest.max(Some(t));
                    if END_ARGS.contains(&lk.as_str()) {
                        latest_end = latest_end.max(Some(t));
                    }
                    *v = Value::String(text);
                }
                None => all_absolute = false,
            }
        }
    }
    let window = if any_time {
        let settled = latest.is_some_and(|t| t <= now - Duration::seconds(SETTLE));
        if latest_end.is_some() && all_absolute && settled {
            Window::Closed
        } else {
            Window::Open
        }
    } else if tool.to_ascii_lowercase().starts_with("list") {
        Window::Listing
    } else {
        Window::Open
    };
    let mut canon = String::from("{\"a\":");
    write_canonical(&norm, &mut canon);
    canon.push_str(",\"s\":");
    write_canonical(&Value::String(source.to_owned()), &mut canon);
    canon.push_str(",\"t\":");
    write_canonical(&Value::String(tool.to_owned()), &mut canon);
    canon.push('}');
    let digest = Sha256::digest(canon.as_bytes());
    (digest.iter().map(|b| format!("{b:02x}")).collect(), window)
}

/// How long a result of this window class may be reused.
pub fn ttl(window: Window, settings: &Settings) -> Duration {
    let secs = match window {
        Window::Closed => settings.source_cache_closed_seconds,
        Window::Open => settings.source_cache_open_seconds,
        Window::Listing => settings.source_cache_listing_seconds,
    };
    // Settings are bounded far below i64::MAX.
    Duration::seconds(secs as i64)
}

fn floor(t: OffsetDateTime) -> OffsetDateTime {
    let s = t.unix_timestamp();
    OffsetDateTime::from_unix_timestamp(s - s.rem_euclid(BUCKET)).unwrap_or(t)
}

/// The instant a time argument denotes and whether it was absolute. Total over any JSON value:
/// overflow or an unknown shape is `None`.
fn parse_time(v: &Value, now: OffsetDateTime) -> Option<(OffsetDateTime, bool)> {
    match v {
        Value::Number(n) => epoch(n.as_i64()?).map(|t| (t, true)),
        Value::String(s) => {
            let s = s.trim();
            if let Ok(t) = OffsetDateTime::parse(s, &Rfc3339) {
                return Some((t.to_offset(UtcOffset::UTC), true));
            }
            if let Ok(n) = s.parse::<i64>() {
                return epoch(n).map(|t| (t, true));
            }
            relative(s, now).map(|t| (t, false))
        }
        _ => None,
    }
}

/// Unix seconds below 10^11 (year 5138), milliseconds above. Numbers before 2001 are not times:
/// `from`/`to` are also pagination names, so `0` or `10` must stay raw in the key.
fn epoch(n: i64) -> Option<OffsetDateTime> {
    if n < 1_000_000_000 {
        None
    } else if n < 100_000_000_000 {
        OffsetDateTime::from_unix_timestamp(n).ok()
    } else {
        OffsetDateTime::from_unix_timestamp_nanos(i128::from(n) * 1_000_000).ok()
    }
}

/// `now`, `now-<n><u>`, `-<n><u>` or `<n><u>`: `n` units before `now`.
fn relative(s: &str, now: OffsetDateTime) -> Option<OffsetDateTime> {
    let rest = s.strip_prefix("now").unwrap_or(s);
    if rest.is_empty() {
        return s.starts_with("now").then_some(now);
    }
    let rest = rest.strip_prefix('-').unwrap_or(rest);
    let unit = rest.chars().last()?;
    let digits = &rest[..rest.len() - unit.len_utf8()];
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let factor: i64 = match unit {
        's' => 1,
        'm' => 60,
        'h' => 3600,
        'd' => 86_400,
        'w' => 604_800,
        _ => return None,
    };
    let secs = digits.parse::<i64>().ok()?.checked_mul(factor)?;
    now.checked_sub(Duration::seconds(secs))
}

/// JSON with object keys sorted at every depth, so equal values serialise identically.
fn write_canonical(v: &Value, out: &mut String) {
    match v {
        Value::Object(map) => {
            let mut entries: Vec<_> = map.iter().collect();
            entries.sort_by(|a, b| a.0.cmp(b.0));
            out.push('{');
            for (i, (k, v)) in entries.into_iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push_str(&Value::String(k.clone()).to_string());
                out.push(':');
                write_canonical(v, out);
            }
            out.push('}');
        }
        Value::Array(items) => {
            out.push('[');
            for (i, v) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write_canonical(v, out);
            }
            out.push(']');
        }
        other => out.push_str(&other.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn at(s: &str) -> OffsetDateTime {
        OffsetDateTime::parse(s, &Rfc3339).unwrap()
    }
    fn now() -> OffsetDateTime {
        at("2026-11-12T10:03:27Z")
    }
    fn k(tool: &str, args: Value) -> (String, Window) {
        key("src", tool, &args, now())
    }

    #[test]
    fn key_ignores_argument_order() {
        assert_eq!(
            k("t", json!({"a":1,"b":2})).0,
            k("t", json!({"b":2,"a":1})).0
        );
    }

    #[test]
    fn relative_windows_share_a_bucket() {
        let a = json!({"start":"now-15m"});
        let f = |t: &str| key("s", "t", &a, at(t));
        let (k1, w1) = f("2026-11-12T10:03:27Z");
        assert_eq!(k1, f("2026-11-12T10:03:50Z").0);
        let (k3, w3) = f("2026-11-12T10:04:01Z");
        assert_ne!(k1, k3);
        assert_eq!((w1, w3), (Window::Open, Window::Open));
    }

    #[test]
    fn closed_window_is_closed() {
        let c = json!({"start":"2026-11-12T08:00:00Z","end":"2026-11-12T09:00:00Z"});
        assert_eq!(k("t", c).1, Window::Closed);
        let o = json!({"start":"2026-11-12T08:00:00Z","end":"2026-11-12T10:00:00Z"});
        assert_eq!(k("t", o).1, Window::Open);
    }

    #[test]
    fn start_only_is_open() {
        assert_eq!(
            k("t", json!({"start":"2026-11-12T08:00:00Z"})).1,
            Window::Open
        );
    }

    #[test]
    fn epoch_seconds_and_millis_agree() {
        assert_eq!(
            k("t", json!({"end":1_700_000_000})).0,
            k("t", json!({"end":"1700000000000"})).0
        );
    }

    #[test]
    fn small_numbers_are_not_times() {
        // `from` is also a pagination offset: 0 and 10 must not collapse to one instant.
        let (a, wa) = k("t", json!({"from":0}));
        let (b, wb) = k("t", json!({"from":10}));
        assert_ne!(a, b);
        assert_eq!((wa, wb), (Window::Open, Window::Open));
    }

    #[test]
    fn absolute_instants_are_not_bucketed() {
        let a = json!({"start":"2026-11-12T08:00:05Z","end":"2026-11-12T09:00:05Z"});
        let b = json!({"start":"2026-11-12T08:00:05Z","end":"2026-11-12T09:00:35Z"});
        assert_ne!(k("t", a).0, k("t", b).0);
    }

    #[test]
    fn unparseable_time_stays_raw_and_open() {
        let (a, w) = k("t", json!({"start":"yesterday"}));
        assert_eq!(w, Window::Open);
        assert_ne!(a, k("t", json!({"start":"today"})).0);
    }

    #[test]
    fn hostile_time_values_do_not_panic() {
        for v in [
            json!(u64::MAX),
            json!(i64::MIN),
            json!(-5),
            json!(1.5e300),
            json!("now-99999999999999999999h"),
            json!("now-9223372036854775807w"),
            json!("-é"),
            json!("é"),
            json!(""),
            json!(null),
            json!([1]),
            json!({"x":1}),
            json!("99999999999999999999"),
        ] {
            assert_eq!(k("t", json!({"end": v})).1, Window::Open);
        }
    }

    #[test]
    fn untimed_call_is_open() {
        assert_eq!(k("get_pods", json!({})).1, Window::Open);
        assert_eq!(k("list_indices", json!({})).1, Window::Listing);
        assert_eq!(k("list_indices", json!({"since":"1h"})).1, Window::Open);
    }

    #[test]
    fn different_source_or_tool_changes_the_key() {
        let a = json!({});
        let base = key("s", "t", &a, now()).0;
        assert_ne!(base, key("s2", "t", &a, now()).0);
        assert_ne!(base, key("s", "t2", &a, now()).0);
    }

    #[test]
    fn ttl_reads_settings() {
        assert_eq!(
            ttl(Window::Closed, &Settings::default()),
            Duration::hours(3)
        );
    }
}
