//! Evidence citations (`[E-<n>]`) in model conclusions.

/// Evidence ids cited as `[E-<n>]`, unique, in order of first appearance.
/// Anything else (`[E-x]`, `[e-2]`) is ignored.
pub fn parse(text: &str) -> Vec<i64> {
    let mut ids = Vec::new();
    for part in text.split("[E-").skip(1) {
        let Some((digits, _)) = part.split_once(']') else {
            continue;
        };
        if let Ok(id) = digits.parse::<i64>()
            && digits.bytes().all(|b| b.is_ascii_digit())
            && !ids.contains(&id)
        {
            ids.push(id);
        }
    }
    ids
}

/// The cited ids that are not in `admitted`.
pub fn invalid(cited: &[i64], admitted: &[i64]) -> Vec<i64> {
    cited
        .iter()
        .copied()
        .filter(|id| !admitted.contains(id))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_citations_unique_in_order() {
        assert_eq!(parse("a [E-3] b [E-1] [E-3] [E-x] [e-2]"), vec![3, 1]);
    }

    #[test]
    fn invalid_citations_are_the_unadmitted_ones() {
        assert_eq!(invalid(&[3, 1, 9], &[1, 3]), vec![9]);
        assert!(invalid(&[1], &[1]).is_empty());
    }
}
