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
    if let Some(c) = schema.get("const") {
        if v == c {
            return Some(v.clone());
        }
        issues.push((path.to_owned(), format!("Invalid input: expected {c}")));
        return None;
    }
    if let Some(branches) = schema["oneOf"].as_array() {
        return check_union(branches, v, path, issues);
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
            if schema["format"] == "date-time" && !is_iso_datetime(s) {
                issues.push((path.to_owned(), "Invalid ISO datetime".to_owned()));
            }
            if let Some(min) = schema["minLength"].as_u64() {
                if (utf16_len(s) as u64) < min {
                    issues.push((
                        path.to_owned(),
                        format!("Too small: expected string to have >={min} characters"),
                    ));
                }
            }
            if let Some(max) = schema["maxLength"].as_u64() {
                if utf16_len(s) as u64 > max {
                    issues.push((
                        path.to_owned(),
                        format!("Too big: expected string to have <={max} characters"),
                    ));
                }
            }
            if let Some(p) = schema["pattern"]
                .as_str()
                .filter(|_| !uuid && schema["format"] != "date-time")
            {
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
            if let Some(min) = schema["minItems"]
                .as_u64()
                .filter(|m| (items.len() as u64) < *m)
            {
                issues.push((
                    path.to_owned(),
                    format!("Too small: expected array to have >={min} items"),
                ));
            }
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
                if let Some(x) = check(&schema["items"], item, &sub(path, &i.to_string()), issues) {
                    out.push(x);
                }
            }
            (issues.len() == before).then_some(Value::Array(out))
        }
        Some("object") => {
            let Some(given) = v.as_object() else {
                wrong_type(schema, v, path, issues);
                return None;
            };
            // A schema with `properties` is a zod object; without, a record (any keys and values).
            if schema.get("properties").is_some() {
                check_props(schema, given, path, issues).map(Value::Object)
            } else {
                Some(v.clone())
            }
        }
        _ => Some(v.clone()),
    }
}

fn sub(path: &str, name: &str) -> String {
    if path.is_empty() {
        name.to_owned()
    } else {
        format!("{path}.{name}")
    }
}

/// zod's discriminated union: the branch whose literal discriminator equals the value's.
fn check_union(branches: &[Value], v: &Value, path: &str, issues: &mut Issues) -> Option<Value> {
    let Some(given) = v.as_object() else {
        issues.push((
            path.to_owned(),
            format!("Invalid input: expected object, received {}", received(v)),
        ));
        return None;
    };
    let disc = branches
        .first()
        .and_then(|b| b["properties"].as_object())
        // The discriminator is the property every branch pins to a literal.
        .and_then(|p| {
            p.keys().find(|k| {
                branches
                    .iter()
                    .all(|b| b["properties"][k.as_str()].get("const").is_some())
            })
        })
        .cloned()
        .unwrap_or_default();
    let branch = given.get(&disc).and_then(|d| {
        branches
            .iter()
            .find(|b| b["properties"][&disc]["const"] == *d)
    });
    match branch {
        Some(b) => check(b, v, path, issues),
        None => {
            issues.push((sub(path, &disc), "Invalid input".to_owned()));
            None
        }
    }
}

/// The properties of an object schema: required ones first (shape order), then the optional ones.
/// `additionalProperties: false` is zod's `.strict()`.
fn check_props(
    schema: &Value,
    given: &Map<String, Value>,
    path: &str,
    issues: &mut Issues,
) -> Option<Map<String, Value>> {
    let empty = Map::new();
    let required: Vec<&str> = schema["required"]
        .as_array()
        .map(|r| r.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let before = issues.len();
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
        let at = sub(path, name);
        match given.get(name) {
            None => {
                if let Some(d) = prop.get("default") {
                    out.insert(name.clone(), d.clone());
                } else if required.contains(&name.as_str()) {
                    issues.push((at, missing(prop)));
                }
            }
            Some(v) => {
                if let Some(ok) = check(prop, v, &at, issues) {
                    out.insert(name.clone(), ok);
                }
            }
        }
    }
    if schema["additionalProperties"] == false {
        let extra: Vec<String> = given
            .keys()
            .filter(|k| !props.contains_key(*k))
            .map(|k| format!("{k:?}"))
            .collect();
        match extra.len() {
            0 => {}
            1 => issues.push((path.to_owned(), format!("Unrecognized key: {}", extra[0]))),
            _ => issues.push((
                path.to_owned(),
                format!("Unrecognized keys: {}", extra.join(", ")),
            )),
        }
    }
    (issues.len() == before).then_some(out)
}

/// `z.iso.datetime({offset: true})`: `YYYY-MM-DDTHH:MM:SS[.f+]` and `Z` or `±HH:MM`, a real date.
fn is_iso_datetime(s: &str) -> bool {
    let b = s.as_bytes();
    let digits = |r: std::ops::Range<usize>| {
        b.get(r.clone())
            .filter(|d| d.iter().all(u8::is_ascii_digit))
            .and_then(|_| s[r].parse::<u32>().ok())
    };
    let (Some(y), Some(mo), Some(d), Some(h), Some(mi), Some(se)) = (
        digits(0..4),
        digits(5..7),
        digits(8..10),
        digits(11..13),
        digits(14..16),
        digits(17..19),
    ) else {
        return false;
    };
    if b.len() < 20
        || b[4] != b'-'
        || b[7] != b'-'
        || b[10] != b'T'
        || b[13] != b':'
        || b[16] != b':'
    {
        return false;
    }
    let leap = (y % 4 == 0 && y % 100 != 0) || y % 400 == 0;
    let days = match mo {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => return false,
    };
    if d < 1 || d > days || h > 23 || mi > 59 || se > 59 {
        return false;
    }
    let mut rest = &s[19..];
    if let Some(frac) = rest.strip_prefix('.') {
        let n = frac.bytes().take_while(u8::is_ascii_digit).count();
        if n == 0 {
            return false;
        }
        rest = &frac[n..];
    }
    match rest {
        "Z" => true,
        r if r.len() == 6 && (r.starts_with('+') || r.starts_with('-')) => {
            let ok = r.as_bytes()[3] == b':'
                && r[1..3].parse::<u32>().is_ok_and(|h| h <= 23)
                && r[4..6].parse::<u32>().is_ok_and(|m| m <= 59);
            ok && r[1..3].bytes().all(|c| c.is_ascii_digit())
                && r[4..6].bytes().all(|c| c.is_ascii_digit())
        }
        _ => false,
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
    let mut issues = Vec::new();
    match check_props(schema, given, "", &mut issues) {
        Some(out) if issues.is_empty() => Ok(out),
        _ => Err(join(&issues)),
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
                // date-time is checked by is_iso_datetime, not by its pattern.
                if let Some(pattern) = p["pattern"]
                    .as_str()
                    .filter(|_| p["format"] != "uuid" && p["format"] != "date-time")
                {
                    assert_eq!(pattern, SLUG_PATTERN, "the validator knows one pattern");
                    seen += 1;
                }
            }
        }
        assert_eq!(seen, 1);
    }

    #[test]
    fn mcp_board_schema_unions_literals_and_strict_objects() {
        let schema = json!({
            "type": "object",
            "properties": {
                "ops": {"type": "array", "minItems": 1, "items": {"oneOf": [
                    {"type": "object", "properties": {
                        "op": {"type": "string", "const": "create"},
                        "base_version": {"type": "number", "const": 0},
                        "element": {"type": "object", "propertyNames": {"type": "string"}, "additionalProperties": {}}
                    }, "required": ["op", "base_version", "element"], "additionalProperties": false},
                    {"type": "object", "properties": {
                        "op": {"type": "string", "const": "delete"},
                        "element_id": {"type": "string", "minLength": 1}
                    }, "required": ["op", "element_id"], "additionalProperties": false}
                ]}},
                "since": {"type": "string", "format": "date-time"}
            },
            "required": ["ops"],
            "additionalProperties": false
        });
        let ok = json!({"ops": [{"op": "create", "base_version": 0, "element": {"x": 1}}, {"op": "delete", "element_id": "a"}]});
        assert_eq!(validate(&schema, &ok).unwrap()["ops"], ok["ops"]);
        let err = |v: Value| validate(&schema, &v).unwrap_err();
        assert_eq!(
            err(json!({"ops": []})),
            "ops: Too small: expected array to have >=1 items"
        );
        assert_eq!(
            err(json!({"ops": [{"op": "move"}]})),
            "ops.0.op: Invalid input"
        );
        assert_eq!(
            err(json!({"ops": [{"op": "create", "base_version": 1, "element": {}}]})),
            "ops.0.base_version: Invalid input: expected 0"
        );
        assert_eq!(
            err(json!({"ops": [{"op": "delete", "element_id": "", "extra": 1}]})),
            "ops.0.element_id: Too small: expected string to have >=1 characters, ops.0: Unrecognized key: \"extra\""
        );
        assert_eq!(
            err(json!({"ops": [1]})),
            "ops.0: Invalid input: expected object, received number"
        );
        assert_eq!(
            err(json!({"ops": ok["ops"], "a": 1, "b": 2})),
            "Unrecognized keys: \"a\", \"b\""
        );
        for good in [
            "2026-12-06T10:00:00Z",
            "2026-12-06T10:00:00.123+02:00",
            "2024-02-29T23:59:59-05:30",
        ] {
            assert!(
                validate(&schema, &json!({"ops": ok["ops"], "since": good})).is_ok(),
                "{good}"
            );
        }
        for bad in [
            "2026-12-06",
            "2026-02-29T00:00:00Z",
            "2026-12-06T24:00:00Z",
            "2026-12-06T10:00:00",
            "2026-12-06T10:00:00+0200",
            "x",
        ] {
            assert_eq!(
                err(json!({"ops": ok["ops"], "since": bad})),
                "since: Invalid ISO datetime",
                "{bad}"
            );
        }
    }
}
