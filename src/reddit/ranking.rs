//! Pure ranking/sorting helpers used to approximate Reddit's `hot`, `top` and comment sorts from Arctic Shift data
//! (PLAN.md §6). No I/O here, so everything is unit-tested.

use super::CommentSort;
use serde_json::Value;
use std::cmp::Ordering;
use std::collections::HashSet;

/// Reddit's classic "hot" epoch offset (2005-12-08), from the open-sourced ranking code.
const HOT_EPOCH: f64 = 1_134_028_003.0;

/// Reddit's classic hot formula: `sign(s) * log10(max(|s|, 1)) + (created_utc - epoch) / 45000`.
/// The epoch offset does not change the order; it is kept so values match the published formula.
pub fn hot_score(score: i64, created_utc: f64) -> f64 {
    let order = (score.unsigned_abs().max(1) as f64).log10();
    let sign = match score.cmp(&0) {
        Ordering::Greater => 1.0,
        Ordering::Less => -1.0,
        Ordering::Equal => 0.0,
    };
    sign * order + (created_utc - HOT_EPOCH) / 45_000.0
}

pub fn score_of(v: &Value) -> i64 {
    v.get("score").and_then(|s| s.as_i64().or_else(|| s.as_f64().map(|f| f as i64))).unwrap_or(0)
}

pub fn created_of(v: &Value) -> f64 {
    v.get("created_utc").and_then(|c| c.as_f64().or_else(|| c.as_str().and_then(|s| s.parse().ok()))).unwrap_or(0.0)
}

fn id_of(v: &Value) -> Option<&str> {
    v.get("id").and_then(Value::as_str)
}

/// Drop items whose `id` was already seen (pages can overlap at timestamp boundaries).
pub fn dedupe_by_id(items: Vec<Value>) -> Vec<Value> {
    let mut seen = HashSet::new();
    items.into_iter().filter(|v| id_of(v).map(|id| seen.insert(id.to_string())).unwrap_or(true)).collect()
}

/// Sort posts by approximate hot rank, best first. Ties break on newer first, then id, so output is stable.
pub fn rank_hot(mut posts: Vec<Value>) -> Vec<Value> {
    posts.sort_by(|a, b| {
        hot_score(score_of(b), created_of(b))
            .partial_cmp(&hot_score(score_of(a), created_of(a)))
            .unwrap_or(Ordering::Equal)
            .then_with(|| created_of(b).partial_cmp(&created_of(a)).unwrap_or(Ordering::Equal))
            .then_with(|| id_of(a).cmp(&id_of(b)))
    });
    posts
}

/// Sort posts by score, highest first; ties break on newer first, then id.
pub fn rank_top(mut posts: Vec<Value>) -> Vec<Value> {
    posts.sort_by(|a, b| {
        score_of(b).cmp(&score_of(a)).then_with(|| created_of(b).partial_cmp(&created_of(a)).unwrap_or(Ordering::Equal)).then_with(|| id_of(a).cmp(&id_of(b)))
    });
    posts
}

/// Offset-based paging over an already ranked sample. The cursor is the decimal offset of the next item.
pub fn page_by_offset(items: Vec<Value>, after: Option<&str>, limit: usize) -> Result<(Vec<Value>, Option<String>), &'static str> {
    let start = match after {
        None | Some("") => 0,
        Some(c) => c.parse::<usize>().map_err(|_| "after cursor is invalid for this sort")?,
    };
    let total = items.len();
    let page: Vec<Value> = items.into_iter().skip(start).take(limit).collect();
    let next = start + page.len();
    let more = next < total && !page.is_empty();
    Ok((page, more.then(|| next.to_string())))
}

pub fn is_more(node: &Value) -> bool {
    node.get("kind").and_then(Value::as_str) == Some("more")
}

/// Sort every sibling group of a normalised comment tree (see `arctic::normalize_tree`) in place.
/// `more` placeholders always stay after real comments, like on Reddit.
pub fn sort_comment_tree(nodes: &mut [Value], sort: CommentSort) {
    nodes.sort_by(|a, b| match (is_more(a), is_more(b)) {
        (true, false) => Ordering::Greater,
        (false, true) => Ordering::Less,
        (true, true) => Ordering::Equal,
        (false, false) => {
            let by = match sort {
                CommentSort::New => created_of(b).partial_cmp(&created_of(a)).unwrap_or(Ordering::Equal),
                CommentSort::Old => created_of(a).partial_cmp(&created_of(b)).unwrap_or(Ordering::Equal),
                CommentSort::Top => score_of(b).cmp(&score_of(a)),
            };
            by.then_with(|| id_of(a).cmp(&id_of(b)))
        }
    });
    for n in nodes.iter_mut() {
        if let Some(Value::Array(kids)) = n.get_mut("replies") {
            sort_comment_tree(kids, sort);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn p(id: &str, score: i64, created: i64) -> Value {
        json!({ "id": id, "score": score, "created_utc": created })
    }
    fn ids(v: &[Value]) -> Vec<&str> {
        v.iter().map(|x| x["id"].as_str().unwrap()).collect()
    }

    #[test]
    fn hot_formula_matches_reddit_reference_values() {
        // log10(1000) = 3 ; created exactly at the epoch -> 3.0
        assert!((hot_score(1000, HOT_EPOCH) - 3.0).abs() < 1e-9);
        assert!((hot_score(-1000, HOT_EPOCH) + 3.0).abs() < 1e-9);
        assert!((hot_score(0, HOT_EPOCH)).abs() < 1e-9);
        // 45000 s newer == one order of magnitude of votes
        assert!((hot_score(10, HOT_EPOCH + 45_000.0) - hot_score(100, HOT_EPOCH)).abs() < 1e-9);
    }

    #[test]
    fn hot_prefers_fresh_posts_over_slightly_higher_older_ones() {
        let now = 1_800_000_000;
        let ranked = rank_hot(vec![p("old", 200, now - 86_400), p("new", 50, now), p("neg", -5, now)]);
        assert_eq!(ids(&ranked), ["new", "old", "neg"]);
    }

    #[test]
    fn top_sorts_by_score_with_stable_ties() {
        let ranked = rank_top(vec![p("a", 5, 10), p("b", 9, 1), p("c", 5, 20), p("d", 5, 20)]);
        assert_eq!(ids(&ranked), ["b", "c", "d", "a"]);
    }

    #[test]
    fn dedupe_keeps_first() {
        assert_eq!(ids(&dedupe_by_id(vec![p("a", 1, 1), p("b", 1, 1), p("a", 9, 9)])), ["a", "b"]);
    }

    #[test]
    fn offset_paging() {
        let items: Vec<Value> = (0..5).map(|i| p(&i.to_string(), 0, 0)).collect();
        let (pg, next) = page_by_offset(items.clone(), None, 2).unwrap();
        assert_eq!((ids(&pg), next.as_deref()), (vec!["0", "1"], Some("2")));
        let (pg, next) = page_by_offset(items.clone(), Some("4"), 2).unwrap();
        assert_eq!((ids(&pg), next), (vec!["4"], None));
        let (pg, next) = page_by_offset(items.clone(), Some("9"), 2).unwrap();
        assert!(pg.is_empty() && next.is_none());
        assert!(page_by_offset(items, Some("abc"), 2).is_err());
    }

    #[test]
    fn comment_tree_sorts_each_sibling_group_and_keeps_more_last() {
        let mut tree = vec![
            json!({ "kind": "more", "id": "m", "children": ["x"] }),
            json!({ "kind": "comment", "id": "a", "score": 1, "created_utc": 30, "replies": [
                json!({ "kind": "comment", "id": "a1", "score": 1, "created_utc": 40, "replies": [] }),
                json!({ "kind": "comment", "id": "a2", "score": 7, "created_utc": 35, "replies": [] }),
            ]}),
            json!({ "kind": "comment", "id": "b", "score": 9, "created_utc": 10, "replies": [] }),
        ];
        sort_comment_tree(&mut tree, CommentSort::Top);
        assert_eq!(ids(&tree), ["b", "a", "m"]);
        assert_eq!(ids(tree[1]["replies"].as_array().unwrap()), ["a2", "a1"]);
        sort_comment_tree(&mut tree, CommentSort::New);
        assert_eq!(ids(&tree), ["a", "b", "m"]);
        assert_eq!(ids(tree[0]["replies"].as_array().unwrap()), ["a1", "a2"]);
        sort_comment_tree(&mut tree, CommentSort::Old);
        assert_eq!(ids(&tree), ["b", "a", "m"]);
    }
}
