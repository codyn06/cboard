//! Edits one value of a JSON document in place. The rest of the file stays byte for byte as it was:
//! key order, indentation, escapes and number spellings. `serde_json` would sort the keys of a file
//! such as `~/.claude.json`, which other tools own and rewrite.

use serde_json::Value;

fn skip_ws(b: &[u8], mut i: usize) -> usize {
    while i < b.len() && b[i].is_ascii_whitespace() {
        i += 1;
    }
    i
}

/// Index after the string that starts at `i`.
fn skip_string(b: &[u8], mut i: usize) -> Option<usize> {
    debug_assert_eq!(b.get(i), Some(&b'"'));
    i += 1;
    while i < b.len() {
        match b[i] {
            b'\\' => i += 2,
            b'"' => return Some(i + 1),
            _ => i += 1,
        }
    }
    None
}

/// Index after the value that starts at `i`.
fn skip_value(b: &[u8], i: usize) -> Option<usize> {
    match *b.get(i)? {
        b'"' => skip_string(b, i),
        open @ (b'{' | b'[') => {
            let close = if open == b'{' { b'}' } else { b']' };
            let mut j = skip_ws(b, i + 1);
            if b.get(j) == Some(&close) {
                return Some(j + 1);
            }
            loop {
                if open == b'{' {
                    j = skip_ws(b, skip_string(b, j)?);
                    if b.get(j) != Some(&b':') {
                        return None;
                    }
                    j = skip_ws(b, j + 1);
                }
                j = skip_ws(b, skip_value(b, j)?);
                match b.get(j)? {
                    b',' => j = skip_ws(b, j + 1),
                    c if *c == close => return Some(j + 1),
                    _ => return None,
                }
            }
        }
        _ => {
            let mut j = i;
            while j < b.len() && !matches!(b[j], b',' | b']' | b'}') && !b[j].is_ascii_whitespace()
            {
                j += 1;
            }
            (j > i).then_some(j)
        }
    }
}

struct Member {
    key: String,
    start: usize,
    value: (usize, usize),
}

/// The members of the object at `i`, and the index of its closing brace.
fn members(text: &str, i: usize) -> Option<(Vec<Member>, usize)> {
    let b = text.as_bytes();
    if b.get(i) != Some(&b'{') {
        return None;
    }
    let mut out = Vec::new();
    let mut j = skip_ws(b, i + 1);
    if b.get(j) == Some(&b'}') {
        return Some((out, j));
    }
    loop {
        let key_end = skip_string(b, j)?;
        let key: String = serde_json::from_str(&text[j..key_end]).ok()?;
        let colon = skip_ws(b, key_end);
        if b.get(colon) != Some(&b':') {
            return None;
        }
        let value_start = skip_ws(b, colon + 1);
        let value_end = skip_value(b, value_start)?;
        out.push(Member {
            key,
            start: j,
            value: (value_start, value_end),
        });
        j = skip_ws(b, value_end);
        match b.get(j)? {
            b',' => j = skip_ws(b, j + 1),
            b'}' => return Some((out, j)),
            _ => return None,
        }
    }
}

/// The whitespace that starts the line holding `at`, when nothing else precedes it there.
fn line_indent(text: &str, at: usize) -> Option<&str> {
    let line_start = text[..at].rfind('\n').map_or(0, |n| n + 1);
    let indent = &text[line_start..at];
    (indent.chars().all(|c| c == ' ' || c == '\t') && line_start > 0).then_some(indent)
}

fn render(value: &Value, indent: &str) -> String {
    let pretty = serde_json::to_string_pretty(value).unwrap_or_default();
    pretty.replace('\n', &format!("\n{indent}"))
}

/// Inserts `member` (already rendered) as the last entry of the object at `open`.
fn insert_member(
    text: &str,
    open: usize,
    key: &str,
    value: &Value,
    depth_indent: &str,
) -> Option<String> {
    let (found, close) = members(text, open)?;
    let key_json = Value::String(key.to_string()).to_string();
    let Some(last) = found.last() else {
        let inner = format!("{depth_indent}  ");
        let member = format!("{key_json}: {}", render(value, &inner));
        return Some(format!(
            "{}{{\n{inner}{member}\n{depth_indent}}}{}",
            &text[..open],
            &text[close + 1..]
        ));
    };
    let end = last.value.1;
    let member_indent = line_indent(text, last.start);
    let (sep, member) = match member_indent {
        Some(indent) => (
            format!(",\n{indent}"),
            format!("{key_json}: {}", render(value, indent)),
        ),
        // A one-line object stays on one line.
        None => (", ".to_string(), format!("{key_json}: {value}")),
    };
    Some(format!("{}{sep}{member}{}", &text[..end], &text[end..]))
}

/// `text` with the member at `path` (keys of nested objects) set to `value`. Missing members, and
/// the objects on the way to them, are created; a non-object on the way is replaced by one. None
/// when `text` is not a JSON object.
pub fn set_member(text: &str, path: &[&str], value: &Value) -> Option<String> {
    let b = text.as_bytes();
    let mut open = skip_ws(b, 0);
    let mut depth_indent = String::new();
    for (n, key) in path.iter().enumerate() {
        let (found, _) = members(text, open)?;
        let last = n + 1 == path.len();
        match found.iter().find(|m| m.key == *key) {
            Some(m) if last => {
                let (s, e) = m.value;
                let indent = line_indent(text, m.start).unwrap_or("").to_string();
                return Some(format!(
                    "{}{}{}",
                    &text[..s],
                    render(value, &indent),
                    &text[e..]
                ));
            }
            Some(m) if text.as_bytes()[m.value.0] == b'{' => {
                depth_indent = line_indent(text, m.start).unwrap_or("").to_string();
                open = m.value.0;
            }
            Some(m) => {
                // Not an object: replace it with one holding the rest of the path.
                let nested = nest(&path[n + 1..], value);
                let indent = line_indent(text, m.start).unwrap_or("").to_string();
                let (s, e) = m.value;
                return Some(format!(
                    "{}{}{}",
                    &text[..s],
                    render(&nested, &indent),
                    &text[e..]
                ));
            }
            None => {
                let nested = nest(&path[n + 1..], value);
                return insert_member(text, open, key, &nested, &depth_indent);
            }
        }
    }
    Some(text.to_string())
}

fn nest(path: &[&str], value: &Value) -> Value {
    path.iter().rev().fold(value.clone(), |inner, key| {
        let mut map = serde_json::Map::new();
        map.insert((*key).to_string(), inner);
        Value::Object(map)
    })
}

/// `text` with `element` appended to the array at `path`. None when there is no such array.
pub fn push_element(text: &str, path: &[&str], element: &Value) -> Option<String> {
    let mut open = skip_ws(text.as_bytes(), 0);
    // (start and end of the array, start of its key)
    let mut target = None;
    for key in path {
        let (found, _) = members(text, open)?;
        let m = found.iter().find(|m| m.key == *key)?;
        target = Some((m.value.0, m.value.1, m.start));
        open = m.value.0;
    }
    let (start, end, key_at) = target?;
    let b = text.as_bytes();
    if b[start] != b'[' {
        return None;
    }
    let inner = skip_ws(b, start + 1);
    let key_indent = line_indent(text, key_at).unwrap_or("").to_string();
    if b.get(inner) == Some(&b']') {
        let child = format!("{key_indent}  ");
        return Some(format!(
            "{}[\n{child}{}\n{key_indent}]{}",
            &text[..start],
            render(element, &child),
            &text[end..]
        ));
    }
    // Elements: find the last one.
    let mut j = inner;
    let last = loop {
        let e = skip_value(b, j)?;
        let this = (j, e);
        let next = skip_ws(b, e);
        match b.get(next)? {
            b',' => j = skip_ws(b, next + 1),
            b']' => break this,
            _ => return None,
        }
    };
    let piece = match line_indent(text, last.0) {
        Some(indent) => format!(",\n{indent}{}", render(element, indent)),
        None => format!(", {element}"),
    };
    Some(format!("{}{piece}{}", &text[..last.1], &text[last.1..]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const DOC: &str = "{\n  \"z\": 1.50,\n  \"mcpServers\": {\n    \"a\": {\"command\": \"x\"}\n  },\n  \"hooks\": {\"S\": [{\"k\": 1}]},\n  \"s\": \"} , \\\" {\"\n}\n";

    fn parsed(t: &str) -> Value {
        serde_json::from_str(t).unwrap_or_else(|e| panic!("{e}: {t}"))
    }

    #[test]
    fn sets_an_existing_member_and_leaves_every_other_byte() {
        let out = set_member(
            DOC,
            &["mcpServers", "a"],
            &json!({"command": "cboard", "args": ["mcp"]}),
        )
        .unwrap();
        assert_eq!(parsed(&out)["mcpServers"]["a"]["args"], json!(["mcp"]));
        assert!(out.starts_with("{\n  \"z\": 1.50,\n  \"mcpServers\": {\n    \"a\": {"));
        assert!(out.ends_with("\"s\": \"} , \\\" {\"\n}\n"), "{out}");
        assert!(out.contains("\"hooks\": {\"S\": [{\"k\": 1}]},"));
    }

    #[test]
    fn creates_missing_members_and_objects() {
        let out = set_member(DOC, &["mcpServers", "cboard"], &json!({"c": 1})).unwrap();
        assert_eq!(parsed(&out)["mcpServers"]["cboard"], json!({"c": 1}));
        assert_eq!(parsed(&out)["mcpServers"]["a"], json!({"command": "x"}));
        let out = set_member(DOC, &["new", "deep"], &json!(true)).unwrap();
        assert_eq!(parsed(&out)["new"]["deep"], json!(true));
        assert!(out.contains("\"z\": 1.50"));
        // A non-object on the way is replaced.
        let out = set_member(DOC, &["z", "q"], &json!(2)).unwrap();
        assert_eq!(parsed(&out)["z"], json!({"q": 2}));
        // Empty and one-line documents.
        assert_eq!(
            parsed(&set_member("{}", &["a", "b"], &json!(1)).unwrap()),
            json!({"a": {"b": 1}})
        );
        assert_eq!(
            parsed(&set_member("{ }", &["a"], &json!(1)).unwrap()),
            json!({"a": 1})
        );
        assert_eq!(
            set_member("{\"a\":1}", &["b"], &json!(2)).unwrap(),
            "{\"a\":1, \"b\": 2}"
        );
        assert_eq!(set_member("[1]", &["a"], &json!(1)), None);
        assert_eq!(set_member("not json", &["a"], &json!(1)), None);
    }

    #[test]
    fn pushes_an_element_onto_an_array() {
        let out = push_element(DOC, &["hooks", "S"], &json!({"k": 2})).unwrap();
        assert_eq!(parsed(&out)["hooks"]["S"], json!([{"k": 1}, {"k": 2}]));
        assert!(out.contains("\"z\": 1.50"));
        let spread = "{\n  \"a\": [\n    1,\n    2\n  ]\n}";
        let out = push_element(spread, &["a"], &json!(3)).unwrap();
        assert_eq!(out, "{\n  \"a\": [\n    1,\n    2,\n    3\n  ]\n}");
        let out = push_element("{\n  \"a\": []\n}", &["a"], &json!({"x": 1})).unwrap();
        assert_eq!(parsed(&out)["a"], json!([{"x": 1}]));
        assert_eq!(push_element(DOC, &["z"], &json!(1)), None);
        assert_eq!(push_element(DOC, &["nope"], &json!(1)), None);
    }
}
