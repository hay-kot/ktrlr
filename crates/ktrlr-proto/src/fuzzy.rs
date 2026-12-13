//! Fuzzy matching for pickers and completions, shared by the desktop app and the phone's core so a query finds the
//! same items on both.

/// Scores how well `query` matches `text` as a fuzzy subsequence: word starts and runs count more, long gaps less.
/// None: no match.
pub fn score(query: &str, text: &str) -> Option<f32> {
    let text: Vec<char> = text.to_lowercase().chars().collect();
    let (mut score, mut at, mut run, mut hits) = (0.0_f32, 0_usize, 0_u32, 0_u32);
    for ch in query.to_lowercase().chars() {
        let i = at + text.get(at..)?.iter().position(|t| *t == ch)?;
        let start = i == 0 || matches!(text[i - 1], ' ' | '\t' | ':' | '.' | '-' | '_' | '/');
        run = if i == at && hits > 0 { run + 1 } else { 0 };
        score += 1.0 + if start { 6.0 } else { 0.0 } + run as f32 * 3.0 - (i - at).min(6) as f32 * 0.3;
        hits += 1;
        at = i + 1;
    }
    Some(score - text.len() as f32 * 0.02)
}

/// The items whose `name` matches `query`, best first; equal scores keep their order. An empty query keeps every
/// item in its order.
pub fn rank<T>(items: Vec<T>, query: &str, name: impl Fn(&T) -> &str) -> Vec<T> {
    if query.is_empty() {
        return items;
    }
    let mut scored: Vec<(f32, T)> = items.into_iter().filter_map(|item| score(query, name(&item)).map(|s| (s, item))).collect();
    // A stable sort, so ties stay in the order the caller gave.
    scored.sort_by(|(a, _), (b, _)| b.total_cmp(a));
    scored.into_iter().map(|(_, item)| item).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_subsequences_and_prefers_word_starts() {
        assert!(score("ktl", "ktrlr").is_some());
        assert!(score("zz", "ktrlr").is_none());
        assert!(score("kt", "ktrlr").unwrap() > score("kt", "work-tool").unwrap());
    }

    #[test]
    fn rank_puts_the_best_first_keeps_ties_in_order_and_an_empty_query_keeps_all() {
        let names = vec!["compact", "clear", "context", "review"];
        assert_eq!(rank(names.clone(), "", |n| n), names);
        assert_eq!(rank(names.clone(), "rev", |n| n), ["review"]);
        assert_eq!(rank(vec!["cat-b", "cat-a"], "cat", |n| n), ["cat-b", "cat-a"], "equal scores keep their order");
        assert_eq!(rank(names.clone(), "cle", |n| n)[0], "clear");
        assert!(rank(names, "zzz", |n| n).is_empty());
    }
}
