//! Helpers for positional JSPB arrays (JSON arrays whose meaning is their index).

use serde_json::Value;

/// The value at `path` (list indices), or `None` when any step is missing or not a list.
pub(crate) fn at<'a>(node: &'a Value, path: &[usize]) -> Option<&'a Value> {
    path.iter()
        .try_fold(node, |current, &i| current.as_array()?.get(i))
}

/// The value at `path` inside `items` (the first index selects from `items` itself).
pub(crate) fn at_in<'a>(items: &'a [Value], path: &[usize]) -> Option<&'a Value> {
    let (first, rest) = path.split_first()?;
    at(items.get(*first)?, rest)
}

/// The string at `path`, if it is one.
pub(crate) fn str_at<'a>(node: &'a Value, path: &[usize]) -> Option<&'a str> {
    at(node, path)?.as_str()
}

/// The integer at `path`, if it is one (booleans are not integers).
pub(crate) fn i64_at(node: &Value, path: &[usize]) -> Option<i64> {
    at(node, path)?.as_i64()
}

/// Every string anywhere under `node`, depth first.
pub(crate) fn strings(node: &Value) -> Vec<&str> {
    let mut out = Vec::new();
    collect_strings(node, &mut out);
    out
}

fn collect_strings<'a>(node: &'a Value, out: &mut Vec<&'a str>) {
    match node {
        Value::String(s) => out.push(s),
        Value::Array(items) => {
            for item in items {
                collect_strings(item, out);
            }
        }
        _ => {}
    }
}

/// Every list under `node` (itself included), depth first, pre-order.
pub(crate) fn lists(node: &Value) -> Vec<&Vec<Value>> {
    let mut out = Vec::new();
    collect_lists(node, &mut out);
    out
}

fn collect_lists<'a>(node: &'a Value, out: &mut Vec<&'a Vec<Value>>) {
    if let Value::Array(items) = node {
        out.push(items);
        for item in items {
            collect_lists(item, out);
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn test_should_walk_positional_paths() {
        let v = json!([null, [1, ["x"]]]);
        assert_eq!(str_at(&v, &[1, 1, 0]), Some("x"));
        assert_eq!(i64_at(&v, &[1, 0]), Some(1));
        assert!(at(&v, &[0, 0]).is_none());
        assert!(at(&v, &[5]).is_none());
    }

    #[test]
    fn test_should_collect_strings_and_lists_depth_first() {
        let v = json!(["a", [1, "b", ["c"]]]);
        assert_eq!(strings(&v), vec!["a", "b", "c"]);
        assert_eq!(lists(&v).len(), 3);
    }
}
