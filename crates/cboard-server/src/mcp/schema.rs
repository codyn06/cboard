//! Argument validation against a tool's JSON `inputSchema` (the schema the SDK derived from zod),
//! with zod v4's English messages, so `Input validation error: ...` reads as it did in Node.
//! Only the keywords the tool schemas use are understood: string (`format: uuid`, `maxLength`,
//! `pattern`), integer/number (`minimum`, `maximum`), boolean, array (`maxItems`, `items`), `enum`,
//! object (checked as an object only), `default`, `required`. Unknown keys are dropped (zod's default).

use cboard_core::{graph::contribution::is_zod_uuid, text::utf16_len};
use serde_json::{Map, Value};

/// The only `pattern` of the tool schemas that is not a UUID (`render_view`'s slug).
const SLUG_PATTERN: &str = "^[a-z0-9-]+$";

fn received(v: &Value) -> &'static str {
    match v {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

/// The type name zod prints in `expected ...`.
fn expected(schema: &Value) -> &'static str {
    match schema["type"].as_str() {
        Some("integer" | "number") => "number",
        Some("boolean") => "boolean",
        Some("array") => "array",
        Some("object") => "object",
        _ => "string",
    }
}

fn number(n: f64) -> String {
    if n.fract() == 0.0 && n.abs() < 1e15 {
        format!("{}", n as i64)
    } else {
        n.to_string()
    }
}

fn enum_message(options: &[Value]) -> String {
    let list: Vec<String> = options.iter().map(Value::to_string).collect();
    format!("Invalid option: expected one of {}", list.join("|"))
}

fn missing(schema: &Value) -> String {
    match schema.get("enum").and_then(Value::as_array) {
        Some(options) => enum_message(options),
        None => format!(
            "Invalid input: expected {}, received undefined",
            expected(schema)
        ),
    }
}

type Issues = Vec<(String, String)>;

fn wrong_type(schema: &Value, v: &Value, path: &str, issues: &mut Issues) {
    issues.push((
        path.to_owned(),
        format!(
            "Invalid input: expected {}, received {}",
            expected(schema),
            received(v)
        ),
    ));
}

/// Checks one value; returns it (integers normalised) when it is valid.
fn check(schema: &Value, v: &Value, path: &str, issues: &mut Issues) -> Option<Value> {
    if let Some(options) = schema.get("enum").and_then(Value::as_array) {
        if options.contains(v) {
            return Some(v.clone());
        }
        issues.push((path.to_owned(), enum_message(options)));
        return None;
    }
    match schema["type"].as_str() {
        Some("string") => {
            let Some(s) = v.as_str() else {
                wrong_type(schema, v, path, issues);
                return None;
            };
            let before = issues.len();
            let uuid = schema["format"] == "uuid";
            if uuid && !is_zod_uuid(s) {
                issues.push((path.to_owned(), "Invalid UUID".to_owned()));
            }
            if let Some(max) = schema["maxLength"].as_u64() {
                if utf16_len(s) as u64 > max {
                    issues.push((
                        path.to_owned(),
                        format!("Too big: expected string to have <={max} characters"),
                    ));
                }
            }
            if let Some(p) = schema["pattern"].as_str().filter(|_| !uuid) {
                let ok = p != SLUG_PATTERN
                    || (!s.is_empty()
                        && s.bytes()
                            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-'));
                if !ok {
                    issues.push((
                        path.to_owned(),
                        format!("Invalid string: must match pattern /{p}/"),
                    ));
                }
            }
            (issues.len() == before).then(|| v.clone())
        }
        Some(kind @ ("integer" | "number")) => {
            let Some(n) = v.as_f64().filter(|_| v.is_number()) else {
                wrong_type(schema, v, path, issues);
                return None;
            };
            if kind == "integer" && n.fract() != 0.0 {
                issues.push((
                    path.to_owned(),
                    "Invalid input: expected int, received number".to_owned(),
                ));
                return None;
            }
            if let Some(min) = schema["minimum"].as_f64().filter(|m| n < *m) {
                issues.push((
                    path.to_owned(),
                    format!("Too small: expected number to be >={}", number(min)),
                ));
                return None;
            }
            if let Some(max) = schema["maximum"].as_f64().filter(|m| n > *m) {
                issues.push((
                    path.to_owned(),
                    format!("Too big: expected number to be <={}", number(max)),
                ));
                return None;
            }
            Some(if n.fract() == 0.0 {
                Value::from(n as i64)
            } else {
                v.clone()
            })
        }
        Some("boolean") => {
            if v.is_boolean() {
                Some(v.clone())
            } else {
                wrong_type(schema, v, path, issues);
                None
            }
        }
        Some("array") => {
            let Some(items) = v.as_array() else {
                wrong_type(schema, v, path, issues);
                return None;
            };
            let before = issues.len();
            if let Some(max) = schema["maxItems"]
                .as_u64()
                .filter(|m| items.len() as u64 > *m)
            {
                issues.push((
                    path.to_owned(),
                    format!("Too big: expected array to have <={max} items"),
                ));
            }
            let mut out = Vec::new();
            for (i, item) in items.iter().enumerate() {
                if let Some(x) = check(&schema["items"], item, &format!("{path}.{i}"), issues) {
                    out.push(x);
                }
            }
            (issues.len() == before).then_some(Value::Array(out))
        }
        Some("object") => {
            if v.is_object() {
                Some(v.clone())
            } else {
                wrong_type(schema, v, path, issues);
                None
            }
        }
        _ => Some(v.clone()),
    }
}

fn join(issues: &Issues) -> String {
    issues
        .iter()
        .map(|(path, msg)| {
            if path.is_empty() {
                msg.clone()
            } else {
                format!("{path}: {msg}")
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// Validates `args` (an object, or null for none) against an object schema. Ok: the known
/// properties with defaults applied. Err: zod's issue list as one line.
pub fn validate(schema: &Value, args: &Value) -> Result<Map<String, Value>, String> {
    let empty = Map::new();
    let given = match args {
        Value::Object(o) => o,
        Value::Null => &empty,
        other => {
            return Err(format!(
                "Invalid input: expected object, received {}",
                received(other)
            ))
        }
    };
    let required: Vec<&str> = schema["required"]
        .as_array()
        .map(|r| r.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let mut issues = Vec::new();
    let mut out = Map::new();
    // zod reports in shape order. serde_json's map is sorted, but `required` keeps the shape order,
    // so required properties come first in it.
    // shortcut: optional properties follow alphabetically; exact only when at most one is invalid.
    let props = schema["properties"].as_object().unwrap_or(&empty);
    let first = required.iter().filter_map(|r| props.get_key_value(*r));
    let rest = props
        .iter()
        .filter(|(k, _)| !required.contains(&k.as_str()));
    for (name, prop) in first.chain(rest) {
        match given.get(name) {
            None => {
                if let Some(d) = prop.get("default") {
                    out.insert(name.clone(), d.clone());
                } else if required.contains(&name.as_str()) {
                    issues.push((name.clone(), missing(prop)));
                }
            }
            Some(v) => {
                if let Some(ok) = check(prop, v, name, &mut issues) {
                    out.insert(name.clone(), ok);
                }
            }
        }
    }
    if issues.is_empty() {
        Ok(out)
    } else {
        Err(join(&issues))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn schema() -> Value {
        json!({
            "type": "object",
            "properties": {
                "project_id": {"type": "string", "format": "uuid"},
                "node_id": {"type": "string", "format": "uuid"},
                "max_depth": {"default": 4, "type": "integer", "minimum": 1, "maximum": 6},
                "view": {"type": "string", "pattern": "^[a-z0-9-]+$"},
                "direction": {"type": "string", "enum": ["in", "out", "both"]},
                "types": {"maxItems": 2, "type": "array", "items": {"type": "string"}},
                "text": {"type": "string", "maxLength": 3},
            },
            "required": ["project_id", "node_id"],
        })
    }

    const ID: &str = "019a4000-0000-7000-8000-0000000000aa";

    #[test]
    fn mcp_graph_schema_zod_messages() {
        let cases = [
            (
                json!({"project_id": "zzz"}),
                "project_id: Invalid UUID, node_id: Invalid input: expected string, received undefined",
            ),
            (
                json!({"project_id": ID, "node_id": ID, "max_depth": 9}),
                "max_depth: Too big: expected number to be <=6",
            ),
            (
                json!({"project_id": ID, "node_id": ID, "max_depth": 0}),
                "max_depth: Too small: expected number to be >=1",
            ),
            (
                json!({"project_id": ID, "node_id": ID, "max_depth": 1.5}),
                "max_depth: Invalid input: expected int, received number",
            ),
            (
                json!({"project_id": ID, "node_id": ID, "max_depth": "3"}),
                "max_depth: Invalid input: expected number, received string",
            ),
            (
                json!({"project_id": ID, "node_id": ID, "view": "Not Valid"}),
                "view: Invalid string: must match pattern /^[a-z0-9-]+$/",
            ),
            (
                json!({"project_id": ID, "node_id": ID, "direction": "up"}),
                "direction: Invalid option: expected one of \"in\"|\"out\"|\"both\"",
            ),
            (
                json!({"project_id": ID, "node_id": ID, "types": ["a", 1, "c"]}),
                "types: Too big: expected array to have <=2 items, types.1: Invalid input: expected string, received number",
            ),
            (
                json!({"project_id": ID, "node_id": ID, "text": "abcd"}),
                "text: Too big: expected string to have <=3 characters",
            ),
            (
                json!({"project_id": null, "node_id": ID}),
                "project_id: Invalid input: expected string, received null",
            ),
        ];
        for (args, want) in cases {
            assert_eq!(validate(&schema(), &args).unwrap_err(), want, "{args}");
        }
        assert_eq!(
            validate(&schema(), &json!([1])).unwrap_err(),
            "Invalid input: expected object, received array"
        );
    }

    #[test]
    fn mcp_graph_schema_defaults_and_unknown_keys() {
        let ok = validate(
            &schema(),
            &json!({"project_id": ID, "node_id": ID, "extra": true, "types": ["x"]}),
        )
        .unwrap();
        assert_eq!(ok["max_depth"], 4);
        assert!(!ok.contains_key("extra"));
        let ok = validate(
            &schema(),
            &json!({"project_id": ID, "node_id": ID, "max_depth": 3.0}),
        )
        .unwrap();
        assert_eq!(ok["max_depth"].as_i64(), Some(3), "3.0 is an integer");
        assert!(validate(&json!({"type": "object", "properties": {}}), &Value::Null).is_ok());
    }

    #[test]
    fn mcp_graph_schema_patterns_are_known() {
        let tools: Value = serde_json::from_str(include_str!("tools.json")).unwrap();
        let mut seen = 0;
        for t in tools.as_array().unwrap() {
            for (_, p) in t["inputSchema"]["properties"].as_object().unwrap() {
                if let Some(pattern) = p["pattern"].as_str().filter(|_| p["format"] != "uuid") {
                    assert_eq!(pattern, SLUG_PATTERN, "the validator knows one pattern");
                    seen += 1;
                }
            }
        }
        assert_eq!(seen, 1);
    }
}
