/// Minimum segment length for a change-point split.
pub(crate) const MIN_SEGMENT: usize = 4;

/// Welch t threshold for reporting a mean shift.
pub(crate) const SHIFT_T: f64 = 4.0;

/// Share of the variance the split must explain: a step explains nearly all of it, a linear
/// ramp only 75%, and a ramp is a trend, not a level shift.
pub(crate) const SHIFT_R2: f64 = 0.8;

/// Modified z-score threshold for robust outliers.
pub(crate) const OUTLIER_Z: f64 = 3.5;

/// Outliers are rare by definition; more than this share means a level change, not outliers.
pub(crate) const MAX_OUTLIER_SHARE_DIVISOR: usize = 10;

/// One mean shift: the split that best explains the series as two constant levels.
#[derive(Debug, Clone, PartialEq)]
pub struct Shift {
    /// Index of the first point of the second segment.
    pub at: usize,
    pub before: f64,
    pub after: f64,
    /// Two-sample t statistic of the split (Welch), absolute value.
    pub t: f64,
}

/// At most one change (AMOC, binary segmentation step): the split k in [MIN_SEGMENT, n - MIN_SEGMENT]
/// minimising the summed squared error of the two segments, computed in O(n) with prefix sums.
/// Returns Some only when n >= 2 * MIN_SEGMENT, |t| >= SHIFT_T and the split explains at least
/// SHIFT_R2 of the variance.
pub fn mean_shift(xs: &[f64]) -> Option<Shift> {
    if xs.len() < 2 * MIN_SEGMENT || xs.iter().any(|x| !x.is_finite()) {
        return None;
    }

    // Centering keeps sum-of-squares precise on large values such as byte counters.
    let original = xs;
    let offset = original.iter().sum::<f64>() / original.len() as f64;
    let centered: Vec<f64> = original.iter().map(|x| x - offset).collect();
    let xs = centered.as_slice();
    let n = xs.len();
    let total_sum: f64 = xs.iter().sum();
    let total_ssq: f64 = xs.iter().map(|x| x * x).sum();

    let mut sum = 0.0;
    let mut ssq = 0.0;
    let mut best_k = MIN_SEGMENT;
    let mut best_sum = 0.0;
    let mut best_ssq = 0.0;
    let mut best_sse = f64::INFINITY;

    // Prefix sums keep the split scan linear; a rescan per split would be O(n^2).
    for (i, &x) in xs.iter().enumerate() {
        sum += x;
        ssq += x * x;
        let k = i + 1;
        if k < MIN_SEGMENT || k > n - MIN_SEGMENT {
            continue;
        }

        let left_n = k as f64;
        let right_n = (n - k) as f64;
        let left_sse = (ssq - sum * sum / left_n).max(0.0);
        let right_sum = total_sum - sum;
        let right_ssq = total_ssq - ssq;
        let right_sse = (right_ssq - right_sum * right_sum / right_n).max(0.0);
        let sse = left_sse + right_sse;

        if sse < best_sse {
            best_sse = sse;
            best_k = k;
            best_sum = sum;
            best_ssq = ssq;
        }
    }

    // Centered means drive the t statistic; original means avoid a -0 after shifting back.
    let centered_before = best_sum / best_k as f64;
    let centered_after = (total_sum - best_sum) / (n - best_k) as f64;
    let before = original[..best_k].iter().sum::<f64>() / best_k as f64;
    let after = original[best_k..].iter().sum::<f64>() / (n - best_k) as f64;
    let total_sse = total_ssq - total_sum * total_sum / n as f64;
    if centered_before == centered_after || best_sse > (1.0 - SHIFT_R2) * total_sse {
        return None;
    }

    let var1 = sample_variance(best_sum, best_ssq, best_k);
    let var2 = sample_variance(total_sum - best_sum, total_ssq - best_ssq, n - best_k);
    let denom = (var1 / best_k as f64 + var2 / (n - best_k) as f64).sqrt();

    let t = if denom == 0.0 {
        f64::INFINITY
    } else {
        (centered_after - centered_before).abs() / denom
    };

    (t >= SHIFT_T).then_some(Shift {
        at: best_k,
        before,
        after,
        t,
    })
}

/// Robust outliers (Iglewicz and Hoaglin modified z-score): points with
/// 0.6745 * |x - median| / MAD > OUTLIER_Z, where median and MAD come from `reference`
/// (the baseline when there is one, else the series itself). Returns the indices into `xs`,
/// sorted by |x - median| descending (ties: index ascending). Returns empty when the flagged
/// count exceeds max(1, xs.len() / MAX_OUTLIER_SHARE_DIVISOR): many outliers mean a level change.
/// MAD == 0: returns the indices of points different from the median only if the reference has
/// at least MIN_SEGMENT points (a flat reference makes any change an outlier), else empty;
/// a value the baseline already takes at least as often is its usual noise, not an outlier.
pub fn outliers(xs: &[f64], reference: &[f64]) -> Vec<usize> {
    if xs.is_empty()
        || xs.iter().any(|x| !x.is_finite())
        || reference.iter().any(|x| !x.is_finite())
    {
        return Vec::new();
    }

    let ref_values = if reference.is_empty() { xs } else { reference };
    if ref_values.is_empty() {
        return Vec::new();
    }

    let med = median(ref_values);
    let mad = mad(ref_values, med);

    let mut flagged: Vec<usize> = if mad == 0.0 {
        if ref_values.len() < MIN_SEGMENT {
            return Vec::new();
        }
        let share = |values: &[f64], x: f64| {
            values.iter().filter(|&&v| v == x).count() as f64 / values.len() as f64
        };
        // ponytail: quadratic in the series length, only on the MAD == 0 path of short series.
        xs.iter()
            .enumerate()
            .filter(|&(_, &x)| {
                x != med && (reference.is_empty() || share(xs, x) > share(reference, x))
            })
            .map(|(i, _)| i)
            .collect()
    } else {
        xs.iter()
            .enumerate()
            .filter(|&(_, &x)| 0.6745 * (x - med).abs() / mad > OUTLIER_Z)
            .map(|(i, _)| i)
            .collect()
    };

    // A majority of points cannot be outliers; that pattern is a level change.
    let max_outliers = (xs.len() / MAX_OUTLIER_SHARE_DIVISOR).max(1);
    if flagged.len() > max_outliers {
        return Vec::new();
    }

    flagged.sort_by(|&a, &b| {
        (xs[b] - med)
            .abs()
            .total_cmp(&(xs[a] - med).abs())
            .then_with(|| a.cmp(&b))
    });
    flagged
}

fn sample_variance(sum: f64, ssq: f64, n: usize) -> f64 {
    if n <= 1 {
        return 0.0;
    }
    let n_f = n as f64;
    ((ssq - sum * sum / n_f) / (n_f - 1.0)).max(0.0)
}

fn median(values: &[f64]) -> f64 {
    let mut v = values.to_vec();
    // total_cmp makes NaN ordering irrelevant, but non-finite values are rejected earlier.
    v.sort_by(f64::total_cmp);
    let n = v.len();
    if n == 0 {
        return 0.0;
    }
    if n % 2 == 1 {
        v[n / 2]
    } else {
        (v[n / 2 - 1] + v[n / 2]) / 2.0
    }
}

fn mad(values: &[f64], med: f64) -> f64 {
    let devs: Vec<f64> = values.iter().map(|x| (x - med).abs()).collect();
    median(&devs)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_step() {
        let xs: Vec<f64> = (0..40)
            .map(|i| {
                if i < 20 {
                    10.0 + (i % 3) as f64 * 0.1
                } else {
                    50.0 + (i % 3) as f64 * 0.1
                }
            })
            .collect();
        let s = mean_shift(&xs).unwrap();
        assert_eq!(s.at, 20);
        assert!((s.before - 10.0).abs() < 0.5);
        assert!((s.after - 50.0).abs() < 0.5);
    }

    #[test]
    fn flat_noisy_is_not_a_shift() {
        let xs: Vec<f64> = (0..40).map(|i| 10.0 + (i % 5) as f64 * 0.2).collect();
        assert!(mean_shift(&xs).is_none());
    }

    #[test]
    fn ramp_is_a_trend_not_a_shift() {
        let xs: Vec<f64> = (0..300).map(|i| i as f64).collect();
        assert_eq!(mean_shift(&xs), None);
    }

    #[test]
    fn step_on_large_values_keeps_its_levels() {
        let xs: Vec<f64> = (0..40)
            .map(|i| if i < 20 { 1e12 } else { 1e12 + 5e6 } + (i % 3) as f64)
            .collect();
        let s = mean_shift(&xs).expect("shift");
        assert_eq!(s.at, 20);
        assert!((s.after - s.before - 5e6).abs() < 10.0);
    }

    #[test]
    fn too_short_is_none() {
        let xs = vec![1.0; 7];
        assert!(mean_shift(&xs).is_none());
    }

    #[test]
    fn outlier_against_noisy_reference() {
        let reference: Vec<f64> = (0..30).map(|i| 100.0 + (i % 4) as f64).collect();
        let mut xs = reference.clone();
        xs[12] = 400.0;
        assert_eq!(outliers(&xs, &reference), vec![12]);
    }

    #[test]
    fn flat_reference_flags_changed_point() {
        let reference = vec![0.0; 30];
        let xs = vec![0.0, 0.0, 143.0];
        assert_eq!(outliers(&xs, &reference), vec![2]);
    }

    #[test]
    fn short_flat_reference_is_empty() {
        let reference = vec![0.0; 3];
        let xs = vec![0.0, 0.0, 143.0];
        assert!(outliers(&xs, &reference).is_empty());
    }

    #[test]
    fn value_the_baseline_takes_as_often_is_not_an_outlier() {
        let reference: Vec<f64> = (0..301)
            .map(|i| if i % 16 == 0 { 0.0 } else { 1.0 })
            .collect();
        let xs: Vec<f64> = (0..301)
            .map(|i| if i % 33 == 0 { 0.0 } else { 1.0 })
            .collect();

        assert!(outliers(&xs, &reference).is_empty());
    }

    #[test]
    fn value_rarer_in_the_baseline_is_an_outlier() {
        let reference: Vec<f64> = (0..301).map(|i| if i == 0 { 0.0 } else { 1.0 }).collect();
        let xs: Vec<f64> = (0..301)
            .map(|i| if (100..105).contains(&i) { 0.0 } else { 1.0 })
            .collect();

        assert_eq!(outliers(&xs, &reference).len(), 5);
    }

    #[test]
    fn many_changed_points_are_a_level_change_not_outliers() {
        let reference = vec![1.0; 30];
        let xs: Vec<f64> = vec![1.0; 20].into_iter().chain(vec![0.0; 20]).collect();
        assert!(outliers(&xs, &reference).is_empty());
    }

    #[test]
    fn clean_step_reports_zero_after_without_negative_zero() {
        let xs: Vec<f64> = vec![1.0; 20].into_iter().chain(vec![0.0; 20]).collect();
        let s = mean_shift(&xs).unwrap();
        assert_eq!(s.after, 0.0);
        assert!(!format!("{}", s.after).starts_with('-'));
    }
}
