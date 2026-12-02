//! Retrieval quality measures against hand-labelled relevance judgements.

use std::collections::HashMap;

/// Fraction of the relevant items that appear in the first `k` results.
pub fn recall_at_k(ranked: &[String], relevant: &HashMap<String, u32>, k: usize) -> f64 {
    let total = relevant.values().filter(|g| **g > 0).count();
    if total == 0 {
        return 1.0;
    }
    let hit = ranked.iter().take(k).filter(|id| relevant.get(*id).map(|g| *g > 0).unwrap_or(false)).count();
    hit as f64 / total as f64
}

/// Normalised discounted cumulative gain with graded relevance (gain `2^g - 1`).
pub fn ndcg_at_k(ranked: &[String], relevant: &HashMap<String, u32>, k: usize) -> f64 {
    let dcg = |gains: &[u32]| -> f64 { gains.iter().take(k).enumerate().map(|(i, g)| ((1u64 << g) - 1) as f64 / ((i + 2) as f64).log2()).sum() };
    let got: Vec<u32> = ranked.iter().take(k).map(|id| relevant.get(id).copied().unwrap_or(0)).collect();
    let mut ideal: Vec<u32> = relevant.values().copied().collect();
    ideal.sort_by(|a, b| b.cmp(a));
    let best = dcg(&ideal);
    if best == 0.0 {
        1.0
    } else {
        dcg(&got) / best
    }
}

/// Mean reciprocal rank of the first relevant item.
pub fn mrr(ranked: &[String], relevant: &HashMap<String, u32>) -> f64 {
    ranked.iter().position(|id| relevant.get(id).map(|g| *g > 0).unwrap_or(false)).map(|p| 1.0 / (p + 1) as f64).unwrap_or(0.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn rel(v: &[(&str, u32)]) -> HashMap<String, u32> {
        v.iter().map(|(k, g)| (k.to_string(), *g)).collect()
    }
    fn r(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }
    #[test]
    fn metrics_match_hand_computed_values() {
        let rj = rel(&[("a", 1), ("b", 1), ("c", 0)]);
        assert_eq!(recall_at_k(&r(&["a", "x", "b"]), &rj, 2), 0.5);
        assert_eq!(recall_at_k(&r(&["a", "x", "b"]), &rj, 3), 1.0);
        // ideal = [1,1]; got [1,0,1] -> dcg = 1/log2(2) + 1/log2(4) = 1.5 ; ideal = 1 + 1/log2(3)
        let ideal = 1.0 + 1.0 / 3f64.log2();
        assert!((ndcg_at_k(&r(&["a", "x", "b"]), &rj, 3) - 1.5 / ideal).abs() < 1e-9);
        assert_eq!(ndcg_at_k(&r(&["a", "b"]), &rj, 5), 1.0);
        assert_eq!(mrr(&r(&["x", "b"]), &rj), 0.5);
    }
}
