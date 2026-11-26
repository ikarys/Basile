//! Which alert rules fire together, computed from the alert history without IO.

use chrono::{DateTime, Duration, Utc};
use std::collections::{BTreeMap, BTreeSet};

/// One alert start as the store keeps it.
#[derive(Clone, Debug, PartialEq)]
pub struct Firing {
    pub alertname: String,
    pub starts_at: DateTime<Utc>,
}

/// `follower` started within the window after `leader` in `together` of `leader_episodes`.
#[derive(Clone, Debug, PartialEq)]
pub struct CoFiring {
    pub leader: String,
    pub follower: String,
    pub together: i64,
    pub leader_episodes: i64,
    /// How much more often than chance: (together / leader_episodes) / P(a random window holds a follower start).
    pub lift: f64,
}

/// Minimum episodes in common before a pair is reported.
pub const MIN_TOGETHER: i64 = 3;
/// Minimum share of the leader's episodes that the follower joins.
pub const MIN_CONFIDENCE: f64 = 0.5;
/// Minimum lift.
pub const MIN_LIFT: f64 = 3.0;

/// Finds rule pairs that fire together.
///
/// `firings` need not be sorted. A burst of the same rule whose starts are
/// closer than `window` to the previous start of that rule counts as one
/// episode. Only pairs passing the three thresholds are returned, sorted by
/// lift descending, then leader, then follower.
pub fn co_firing(firings: &[Firing], window: Duration) -> Vec<CoFiring> {
    if window <= Duration::zero() || firings.len() < 2 {
        return Vec::new();
    }

    let mut sorted = firings.to_vec();
    sorted.sort_by(|a, b| {
        a.starts_at
            .cmp(&b.starts_at)
            .then_with(|| a.alertname.cmp(&b.alertname))
    });

    let mut last_starts: BTreeMap<String, DateTime<Utc>> = BTreeMap::new();
    let mut episode_starts: Vec<(DateTime<Utc>, String)> = Vec::new();
    for firing in &sorted {
        let new_episode = match last_starts.get(&firing.alertname) {
            None => true,
            Some(previous) => firing.starts_at - *previous > window,
        };
        if new_episode {
            episode_starts.push((firing.starts_at, firing.alertname.clone()));
        }
        last_starts.insert(firing.alertname.clone(), firing.starts_at);
    }

    let Some(first) = sorted.first() else {
        return Vec::new();
    };
    let Some(last) = sorted.last() else {
        return Vec::new();
    };
    let span = last.starts_at - first.starts_at + window;
    let window_secs = (window.num_seconds() as f64).max(1.0);
    let span_secs = (span.num_seconds() as f64).max(window_secs).max(1.0);

    let mut episodes_per_rule: BTreeMap<String, i64> = BTreeMap::new();
    for (_, rule) in &episode_starts {
        *episodes_per_rule.entry(rule.clone()).or_insert(0) += 1;
    }

    let mut together: BTreeMap<(String, String), i64> = BTreeMap::new();
    for (i, (start, leader)) in episode_starts.iter().enumerate() {
        let limit = *start + window;
        let mut followers = BTreeSet::new();

        let mut j = i;
        while j > 0 {
            let (previous_start, previous_rule) = &episode_starts[j - 1];
            if *previous_start != *start {
                break;
            }
            if previous_rule != leader {
                followers.insert(previous_rule.clone());
            }
            j -= 1;
        }

        for (follower_start, follower_rule) in &episode_starts[i + 1..] {
            if *follower_start > limit {
                break;
            }
            if follower_rule != leader {
                followers.insert(follower_rule.clone());
            }
        }

        for follower in followers {
            *together.entry((leader.clone(), follower)).or_insert(0) += 1;
        }
    }

    let mut pairs = Vec::new();
    for ((leader, follower), &count) in &together {
        let Some(&leader_episodes) = episodes_per_rule.get(leader) else {
            continue;
        };
        let Some(&follower_episodes) = episodes_per_rule.get(follower) else {
            continue;
        };
        if leader_episodes == 0 || follower_episodes == 0 {
            continue;
        }

        let confidence = count as f64 / leader_episodes as f64;
        let probability = (follower_episodes as f64 * window_secs / span_secs).min(1.0);
        if probability <= 0.0 {
            continue;
        }
        let lift = confidence / probability;

        if count >= MIN_TOGETHER && confidence >= MIN_CONFIDENCE && lift >= MIN_LIFT {
            pairs.push(CoFiring {
                leader: leader.clone(),
                follower: follower.clone(),
                together: count,
                leader_episodes,
                lift,
            });
        }
    }

    pairs.sort_by(|a, b| {
        let lift_order = match b.lift.partial_cmp(&a.lift) {
            Some(order) => order,
            None => std::cmp::Ordering::Equal,
        };
        lift_order
            .then_with(|| a.leader.cmp(&b.leader))
            .then_with(|| a.follower.cmp(&b.follower))
    });
    pairs
}

/// Renders the lines an alert investigation reads for the rules in `alertnames`.
///
/// Returns an empty string when no pair applies.
pub fn render(pairs: &[CoFiring], alertnames: &[String], window: Duration) -> String {
    let wanted: BTreeSet<&str> = alertnames.iter().map(String::as_str).collect();
    let selected: Vec<&CoFiring> = pairs
        .iter()
        .filter(|pair| {
            wanted.contains(pair.leader.as_str()) || wanted.contains(pair.follower.as_str())
        })
        .take(10)
        .collect();

    if selected.is_empty() {
        return String::new();
    }

    let minutes = window.num_minutes();
    let mut lines = vec![
        "Alert rules that usually fire together, counted by the platform over its alert history:"
            .to_string(),
    ];
    for pair in selected {
        let unit = if minutes == 1 {
            "1 minute".to_string()
        } else {
            format!("{minutes} minutes")
        };
        lines.push(format!(
            "- {} started within {} after {} in {} of {} episodes (lift {:.1})",
            pair.follower, unit, pair.leader, pair.together, pair.leader_episodes, pair.lift
        ));
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(minute: i64, name: &str) -> Firing {
        let base = DateTime::parse_from_rfc3339("2026-01-01T00:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        Firing {
            alertname: name.to_string(),
            starts_at: base + Duration::minutes(minute),
        }
    }

    #[test]
    fn follower_within_window_is_found() {
        let firings = vec![
            at(0, "DiskFull"),
            at(1440, "DiskFull"),
            at(2880, "DiskFull"),
            at(4320, "DiskFull"),
            at(3, "BackupFailed"),
            at(1443, "BackupFailed"),
            at(2883, "BackupFailed"),
            at(4323, "BackupFailed"),
            at(100, "HighCPU"),
            at(5000, "HighCPU"),
            at(9000, "HighCPU"),
        ];

        let pairs = co_firing(&firings, Duration::minutes(10));

        assert_eq!(pairs.len(), 1);
        let pair = &pairs[0];
        assert_eq!(pair.leader, "DiskFull");
        assert_eq!(pair.follower, "BackupFailed");
        assert_eq!(pair.together, 4);
        assert_eq!(pair.leader_episodes, 4);
        assert!(pair.lift >= MIN_LIFT);
    }

    #[test]
    fn a_burst_counts_once() {
        let firings = vec![
            at(0, "Pod"),
            at(1, "Pod"),
            at(2, "Pod"),
            at(3, "Pod"),
            at(1000, "Pod"),
            at(1001, "Pod"),
            at(2000, "Pod"),
            at(3000, "Pod"),
            at(5, "Svc"),
            at(1005, "Svc"),
            at(2005, "Svc"),
            at(3005, "Svc"),
        ];

        let pairs = co_firing(&firings, Duration::minutes(10));
        let pair = pairs
            .iter()
            .find(|pair| pair.leader == "Pod" && pair.follower == "Svc")
            .unwrap();

        assert_eq!(pair.leader_episodes, 4);
        assert_eq!(pair.together, 4);
    }

    #[test]
    fn rare_pairs_are_dropped() {
        let firings = vec![at(0, "A"), at(100, "A"), at(1, "B"), at(101, "B")];

        assert!(co_firing(&firings, Duration::minutes(10)).is_empty());
    }

    #[test]
    fn frequent_follower_has_low_lift() {
        let mut firings: Vec<Firing> = (0..288).map(|i| at(i * 5, "Noisy")).collect();
        firings.extend([
            at(2, "Rare"),
            at(302, "Rare"),
            at(602, "Rare"),
            at(902, "Rare"),
        ]);

        let pairs = co_firing(&firings, Duration::minutes(3));

        assert!(!pairs.iter().any(|pair| pair.follower == "Noisy"));
    }

    #[test]
    fn zero_window_is_empty() {
        let firings = vec![at(0, "A"), at(1, "B")];

        assert!(co_firing(&firings, Duration::zero()).is_empty());
    }

    #[test]
    fn render_filters_and_formats() {
        let pairs = vec![
            CoFiring {
                leader: "A".to_string(),
                follower: "B".to_string(),
                together: 4,
                leader_episodes: 5,
                lift: 3.2,
            },
            CoFiring {
                leader: "C".to_string(),
                follower: "D".to_string(),
                together: 6,
                leader_episodes: 6,
                lift: 9.9,
            },
        ];
        let alertnames = vec!["A".to_string(), "C".to_string()];

        let text = render(&pairs, &alertnames, Duration::minutes(10));
        assert_eq!(
            text,
            concat!(
                "Alert rules that usually fire together, counted by the platform over its alert history:\n",
                "- B started within 10 minutes after A in 4 of 5 episodes (lift 3.2)\n",
                "- D started within 10 minutes after C in 6 of 6 episodes (lift 9.9)"
            )
        );

        let one_minute = render(&pairs, &alertnames, Duration::minutes(1));
        assert_eq!(
            one_minute,
            concat!(
                "Alert rules that usually fire together, counted by the platform over its alert history:\n",
                "- B started within 1 minute after A in 4 of 5 episodes (lift 3.2)\n",
                "- D started within 1 minute after C in 6 of 6 episodes (lift 9.9)"
            )
        );

        assert_eq!(
            render(&pairs, &["E".to_string()], Duration::minutes(10)),
            ""
        );
    }
}
