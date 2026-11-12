use std::collections::HashSet;

/// Score at or above which two names are a linking candidate.
pub const SIMILAR_CANDIDATE: f64 = 0.9;
/// Score below which a name match is dropped; between this and `SIMILAR_CANDIDATE` the model decides.
pub const SIMILAR_MIN: f64 = 0.7;

/// Environment and platform words that say nothing about which service a name designates.
const NOISE: [&str; 6] = ["prod", "prd", "dev", "staging", "k8s", "svc"];

/// Name tokens: split on `- _ . / :` and on lower-to-upper camel boundaries (read before
/// lowercasing, which erases them), with `NOISE` words dropped.
fn tokens(name: &str) -> Vec<String> {
    let mut out = vec![String::new()];
    let mut prev_lower = false;
    for c in name.chars() {
        if matches!(c, '-' | '_' | '.' | '/' | ':') || (prev_lower && c.is_uppercase()) {
            out.push(String::new());
        }
        if !matches!(c, '-' | '_' | '.' | '/' | ':') {
            out.last_mut()
                .expect("never empty")
                .extend(c.to_lowercase());
        }
        prev_lower = c.is_lowercase();
    }
    out.retain(|t| !t.is_empty() && !NOISE.contains(&t.as_str()));
    out
}

/// Similarity of two service names in `0.0..=1.0`: the better of token Jaccard and Jaro-Winkler on
/// the concatenated tokens. `0.0` when either side has no tokens left after dropping noise words,
/// so two all-noise names (`prod`, `dev`) never count as identical.
pub fn similar(a: &str, b: &str) -> f64 {
    let (ta, tb) = (tokens(a), tokens(b));
    if ta.is_empty() || tb.is_empty() {
        return 0.0;
    }
    let (sa, sb): (HashSet<_>, HashSet<_>) = (ta.iter().collect(), tb.iter().collect());
    let jaccard = sa.intersection(&sb).count() as f64 / sa.union(&sb).count() as f64;
    jaccard.max(strsim::jaro_winkler(&ta.concat(), &tb.concat()))
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAIRS: [(&str, &str); 3] = [
        ("payments-api-prd", "PaymentsApi"),
        ("payments-api", "billing-worker"),
        ("prod", "dev"),
    ];

    #[test]
    fn same_service_in_two_notations_is_a_candidate() {
        assert!(similar(PAIRS[0].0, PAIRS[0].1) >= SIMILAR_CANDIDATE);
    }

    #[test]
    fn unrelated_names_fall_below_the_minimum() {
        assert!(similar(PAIRS[1].0, PAIRS[1].1) < SIMILAR_MIN);
    }

    #[test]
    fn names_of_only_noise_words_score_zero() {
        assert_eq!(similar("prod", "dev"), 0.0);
    }

    #[test]
    fn score_is_symmetric() {
        for (a, b) in PAIRS {
            assert_eq!(similar(a, b), similar(b, a));
        }
    }
}
