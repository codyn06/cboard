//! Agent board elements (packages/board-sync agent.ts): the whitelist of fields an agent may send,
//! the merge with server defaults, and the "rendered element" check every stored agent element
//! passes. Pure functions over JSON; the storage crate drives them inside its transaction.

use crate::text::utf16_len;
use serde_json::{json, Map, Value};
use std::collections::HashMap;

const MAX_SAFE: f64 = 9_007_199_254_740_991.0;

/// Keys the server assigns; an agent sending one gets SERVER_METADATA.
const FORBIDDEN: [&str; 20] = [
    "id",
    "version",
    "versionNonce",
    "index",
    "isDeleted",
    "updated",
    "seed",
    "author_kind",
    "author_id",
    "last_editor_kind",
    "last_editor_id",
    "authorKind",
    "authorId",
    "lastEditorKind",
    "lastEditorId",
    "createdByKind",
    "createdBy",
    "created_by",
    "created_by_kind",
    "seq",
];

const TYPES: [&str; 8] = [
    "rectangle",
    "ellipse",
    "diamond",
    "text",
    "arrow",
    "line",
    "freedraw",
    "frame",
];
const FILLS: [&str; 4] = ["solid", "hachure", "cross-hatch", "zigzag"];
const STROKES: [&str; 3] = ["solid", "dashed", "dotted"];
const ALIGNS: [&str; 3] = ["left", "center", "right"];
const VALIGNS: [&str; 3] = ["top", "middle", "bottom"];
const ARROWHEADS: [&str; 12] = [
    "arrow",
    "bar",
    "dot",
    "circle",
    "circle_outline",
    "triangle",
    "triangle_outline",
    "diamond",
    "diamond_outline",
    "crowfoot_one",
    "crowfoot_many",
    "crowfoot_one_or_many",
];

/// Why an element of an op was refused before anything was written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ElementError {
    /// A server-assigned key (HTTP 400 SERVER_METADATA).
    ServerMetadata,
    /// Outside the renderer whitelist or its value ranges (400 INVALID_ELEMENT).
    Invalid,
    /// A bound element entry that is not an object (400 INVALID_BINDING).
    Binding,
}

impl ElementError {
    pub fn code(self) -> &'static str {
        match self {
            Self::ServerMetadata => "SERVER_METADATA",
            Self::Invalid => "INVALID_ELEMENT",
            Self::Binding => "INVALID_BINDING",
        }
    }
}

fn num(v: &Value) -> Option<f64> {
    v.as_f64().filter(|_| v.is_number())
}

/// `z.number().int()`: a safe integer.
fn int(v: &Value) -> Option<i64> {
    let f = num(v)?;
    (f.fract() == 0.0 && f.abs() <= MAX_SAFE).then_some(f as i64)
}

fn id_text(v: &Value) -> bool {
    v.as_str()
        .is_some_and(|s| (1..=128).contains(&utf16_len(s)))
}

fn max_str(v: &Value, max: usize) -> bool {
    v.as_str().is_some_and(|s| utf16_len(s) <= max)
}

fn one_of(v: &Value, set: &[&str]) -> bool {
    v.as_str().is_some_and(|s| set.contains(&s))
}

fn between(v: &Value, lo: f64, hi: f64) -> bool {
    num(v).is_some_and(|n| n >= lo && n <= hi)
}

fn point(v: &Value) -> bool {
    v.as_array()
        .is_some_and(|a| a.len() == 2 && a.iter().all(|n| num(n).is_some()))
}

fn nullable(v: &Value, ok: impl Fn(&Value) -> bool) -> bool {
    v.is_null() || ok(v)
}

fn only_keys(o: &Map<String, Value>, allowed: &[&str]) -> bool {
    o.keys().all(|k| allowed.contains(&k.as_str()))
}

fn binding(v: &Value) -> bool {
    let Some(o) = v.as_object() else { return false };
    only_keys(o, &["elementId", "focus", "gap", "fixedPoint"])
        && o.get("elementId").is_some_and(id_text)
        && o.get("focus").and_then(num).is_some()
        && o.get("gap").and_then(num).is_some()
        && o.get("fixedPoint").is_none_or(|p| nullable(p, point))
}

fn bound_element(v: &Value) -> bool {
    v.as_object().is_some_and(|o| {
        only_keys(o, &["id", "type"])
            && o.get("id").is_some_and(id_text)
            && o.get("type").is_some_and(|t| one_of(t, &["text", "arrow"]))
    })
}

fn roundness(v: &Value) -> bool {
    v.as_object().is_some_and(|o| {
        only_keys(o, &["type", "value"])
            && o.get("type")
                .and_then(int)
                .is_some_and(|t| (1..=3).contains(&t))
            && o.get("value")
                .is_none_or(|x| num(x).is_some_and(|n| n >= 0.0))
    })
}

/// One renderer field (the `rendererFields` of agent.ts); false for an unknown key.
fn renderer_field(key: &str, v: &Value) -> bool {
    match key {
        "type" => one_of(v, &TYPES),
        "x" | "y" | "angle" | "baseline" => num(v).is_some(),
        "width" | "height" => num(v).is_some_and(|n| n >= 0.0),
        "strokeColor" | "backgroundColor" => max_str(v, 100),
        "fillStyle" => one_of(v, &FILLS),
        "strokeWidth" => between(v, 0.0, 100.0),
        "strokeStyle" => one_of(v, &STROKES),
        "roughness" => between(v, 0.0, 10.0),
        "opacity" => between(v, 0.0, 100.0),
        "groupIds" => v
            .as_array()
            .is_some_and(|a| a.len() <= 200 && a.iter().all(id_text)),
        "frameId" | "containerId" => nullable(v, id_text),
        "boundElements" => nullable(v, |b| {
            b.as_array()
                .is_some_and(|a| a.len() <= 200 && a.iter().all(bound_element))
        }),
        "link" => nullable(v, |s| max_str(s, 4096)),
        "locked" | "autoResize" | "elbowed" | "simulatePressure" => v.is_boolean(),
        "roundness" => nullable(v, roundness),
        "text" | "originalText" => v.is_string(),
        "fontSize" => num(v).is_some_and(|n| n > 0.0 && n <= 1000.0),
        "fontFamily" => int(v).is_some_and(|n| (1..=10).contains(&n)),
        "textAlign" => one_of(v, &ALIGNS),
        "verticalAlign" => one_of(v, &VALIGNS),
        "lineHeight" => num(v).is_some_and(|n| n > 0.0 && n <= 10.0),
        "points" => v
            .as_array()
            .is_some_and(|a| (1..=10_000).contains(&a.len()) && a.iter().all(point)),
        "startBinding" | "endBinding" => nullable(v, binding),
        "startArrowhead" | "endArrowhead" => nullable(v, |a| one_of(a, &ARROWHEADS)),
        "pressures" => v
            .as_array()
            .is_some_and(|a| a.len() <= 10_000 && a.iter().all(|n| between(n, 0.0, 1.0))),
        "lastCommittedPoint" => nullable(v, point),
        "name" => nullable(v, |s| max_str(s, 1000)),
        "customData" => v.is_object(),
        _ => false,
    }
}

const RENDERER_KEYS: [&str; 44] = [
    "type",
    "x",
    "y",
    "width",
    "height",
    "angle",
    "strokeColor",
    "backgroundColor",
    "fillStyle",
    "strokeWidth",
    "strokeStyle",
    "roughness",
    "opacity",
    "groupIds",
    "frameId",
    "boundElements",
    "link",
    "locked",
    "roundness",
    "text",
    "originalText",
    "fontSize",
    "fontFamily",
    "textAlign",
    "verticalAlign",
    "containerId",
    "autoResize",
    "lineHeight",
    "baseline",
    "points",
    "startBinding",
    "endBinding",
    "startArrowhead",
    "endArrowhead",
    "elbowed",
    "pressures",
    "simulatePressure",
    "lastCommittedPoint",
    "name",
    "customData",
    "id",
    "version",
    "seed",
    "updated",
];

/// `validateRaw`: no server key, only renderer fields in range.
pub fn validate_raw(raw: &Map<String, Value>) -> Result<(), ElementError> {
    if raw.keys().any(|k| FORBIDDEN.contains(&k.as_str())) {
        return Err(ElementError::ServerMetadata);
    }
    if raw.iter().all(|(k, v)| renderer_field(k, v)) {
        Ok(())
    } else {
        Err(ElementError::Invalid)
    }
}

/// `references`: ids a batch created (by client_id) replace the placeholder in the element
/// references of the raw element; everything else stays data.
pub fn references(
    raw: &Map<String, Value>,
    ids: &HashMap<String, String>,
) -> Result<Map<String, Value>, ElementError> {
    let swap = |v: &Value| -> Value {
        match v.as_str().and_then(|s| ids.get(s)) {
            Some(real) => Value::String(real.clone()),
            None => v.clone(),
        }
    };
    let mut out = raw.clone();
    for key in ["containerId", "frameId"] {
        if out.get(key).is_some_and(Value::is_string) {
            let v = swap(&out[key]);
            out.insert(key.to_owned(), v);
        }
    }
    if let Some(list) = out.get("boundElements").and_then(Value::as_array) {
        let mut mapped = Vec::new();
        for b in list {
            let Some(o) = b.as_object() else {
                return Err(ElementError::Binding);
            };
            let mut o = o.clone();
            if let Some(id) = o.get("id").filter(|i| i.is_string()) {
                let v = swap(id);
                o.insert("id".to_owned(), v);
            }
            mapped.push(Value::Object(o));
        }
        out.insert("boundElements".to_owned(), Value::Array(mapped));
    }
    for key in ["startBinding", "endBinding"] {
        if let Some(o) = out.get(key).and_then(Value::as_object) {
            let mut o = o.clone();
            if let Some(id) = o.get("elementId").filter(|i| i.is_string()) {
                let v = swap(id);
                o.insert("elementId".to_owned(), v);
            }
            out.insert(key.to_owned(), Value::Object(o));
        }
    }
    Ok(out)
}

/// The defaults of a new element, under whatever the stored row and the op bring.
pub fn base_defaults() -> Map<String, Value> {
    let Value::Object(m) = json!({
        "type": "rectangle", "x": 0, "y": 0, "width": 100, "height": 100, "angle": 0,
        "strokeColor": "#1b1b1f", "backgroundColor": "transparent", "fillStyle": "solid",
        "strokeWidth": 1, "strokeStyle": "solid", "roughness": 0, "opacity": 100,
        "groupIds": [], "frameId": null, "roundness": null, "boundElements": null,
        "link": null, "locked": false
    }) else {
        unreachable!()
    };
    m
}

/// Type-specific defaults (agent.ts, after the merge). `raw_text` is the op's own `text`.
pub fn complete(data: &mut Map<String, Value>, raw: Option<&Map<String, Value>>) {
    let kind = data
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    if kind == "text" {
        let original = data.get("text").cloned().unwrap_or_else(|| json!(""));
        let mut defaults = Map::new();
        for (k, v) in [
            ("fontSize", json!(20)),
            ("fontFamily", json!(5)),
            ("textAlign", json!("left")),
            ("verticalAlign", json!("top")),
            ("containerId", Value::Null),
            ("originalText", original),
            ("autoResize", json!(true)),
            ("lineHeight", json!(1.25)),
            ("text", json!("")),
        ] {
            defaults.insert(k.to_owned(), v);
        }
        for (k, v) in std::mem::take(data) {
            defaults.insert(k, v);
        }
        *data = defaults;
    }
    if (kind == "arrow" || kind == "line") && !data.contains_key("points") {
        let corner = json!([
            data.get("width").cloned().unwrap_or(Value::Null),
            data.get("height").cloned().unwrap_or(Value::Null)
        ]);
        data.insert("points".into(), json!([[0, 0], corner]));
        data.insert("startBinding".into(), Value::Null);
        data.insert("endBinding".into(), Value::Null);
        data.insert("startArrowhead".into(), Value::Null);
        data.insert(
            "endArrowhead".into(),
            if kind == "arrow" {
                json!("arrow")
            } else {
                Value::Null
            },
        );
        data.insert("elbowed".into(), json!(false));
    }
    if let Some(raw) = raw {
        if let (Some(t), false) = (raw.get("text"), raw.contains_key("originalText")) {
            data.insert("originalText".into(), t.clone());
        }
    }
    if kind == "freedraw" {
        for (k, v) in [
            ("pressures", json!([])),
            ("simulatePressure", json!(true)),
            ("lastCommittedPoint", Value::Null),
        ] {
            data.entry(k.to_owned()).or_insert(v);
        }
    }
}

/// `renderedElement.safeParse`: every field in range, the server fields present, and the
/// per-type rules. Returns the element with unknown (legacy) keys removed, as zod does.
pub fn rendered(data: &Map<String, Value>) -> Option<Map<String, Value>> {
    let mut out = Map::new();
    for (k, v) in data {
        if RENDERER_KEYS.contains(&k.as_str())
            && !["id", "version", "seed", "updated"].contains(&k.as_str())
        {
            if !renderer_field(k, v) {
                return None;
            }
            out.insert(k.clone(), v.clone());
        }
    }
    let server = [
        ("id", id_text(data.get("id")?)),
        ("version", int(data.get("version")?).is_some_and(|n| n > 0)),
        ("versionNonce", int(data.get("versionNonce")?).is_some()),
        ("index", nullable(data.get("index")?, Value::is_string)),
        ("isDeleted", data.get("isDeleted")?.is_boolean()),
        ("seed", int(data.get("seed")?).is_some()),
        ("updated", num(data.get("updated")?).is_some()),
    ];
    if server.iter().any(|(_, ok)| !ok) {
        return None;
    }
    for (k, _) in server {
        out.insert(k.to_owned(), data[k].clone());
    }
    let kind = out.get("type").and_then(Value::as_str).unwrap_or_default();
    let points = out
        .get("points")
        .and_then(Value::as_array)
        .map_or(0, Vec::len);
    if kind == "text" && !out.get("text").is_some_and(Value::is_string) {
        return None;
    }
    if ["line", "arrow", "freedraw"].contains(&kind) && points == 0 {
        return None;
    }
    if ["line", "arrow"].contains(&kind) && points < 2 {
        return None;
    }
    if kind == "freedraw" {
        let pressures = out.get("pressures").and_then(Value::as_array);
        let simulated = out.get("simulatePressure").and_then(Value::as_bool);
        match (pressures, simulated) {
            (Some(p), Some(sim)) if sim || p.len() == points => {}
            _ => return None,
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn obj(v: Value) -> Map<String, Value> {
        v.as_object().unwrap().clone()
    }

    #[test]
    fn mcp_board_raw_whitelist() {
        assert_eq!(
            validate_raw(&obj(json!({"type": "rectangle", "x": 1, "width": 5}))),
            Ok(())
        );
        assert_eq!(
            validate_raw(&obj(json!({"id": "x"}))),
            Err(ElementError::ServerMetadata)
        );
        assert_eq!(
            validate_raw(&obj(json!({"width": -5}))),
            Err(ElementError::Invalid)
        );
        // Legacy renderer fields are not accepted.
        assert_eq!(
            validate_raw(&obj(json!({"font": "x"}))),
            Err(ElementError::Invalid)
        );
        assert_eq!(
            validate_raw(&obj(
                json!({"startBinding": {"elementId": "a", "focus": 0, "gap": 1, "x": 1}})
            )),
            Err(ElementError::Invalid)
        );
        assert_eq!(
            validate_raw(&obj(json!({"roundness": {"type": 4}}))),
            Err(ElementError::Invalid)
        );
    }

    #[test]
    fn mcp_board_references_rewrite_batch_ids() {
        let ids = HashMap::from([("c-1".to_owned(), "real".to_owned())]);
        let out = references(
            &obj(json!({"containerId": "c-1", "frameId": "other",
                "boundElements": [{"id": "c-1", "type": "text"}],
                "startBinding": {"elementId": "c-1", "focus": 0, "gap": 0}})),
            &ids,
        )
        .unwrap();
        assert_eq!(out["containerId"], "real");
        assert_eq!(out["frameId"], "other");
        assert_eq!(out["boundElements"][0]["id"], "real");
        assert_eq!(out["startBinding"]["elementId"], "real");
        assert_eq!(
            references(&obj(json!({"boundElements": [1]})), &ids),
            Err(ElementError::Binding)
        );
    }

    fn element(extra: Value) -> Map<String, Value> {
        let mut d = base_defaults();
        d.extend(obj(
            json!({"id": "e", "version": 1, "versionNonce": 5, "index": "a0",
            "isDeleted": false, "seed": 9, "updated": 1}),
        ));
        d.extend(obj(extra));
        d
    }

    #[test]
    fn mcp_board_rendered_rules() {
        assert!(rendered(&element(json!({}))).is_some());
        // Unknown legacy keys are dropped, not refused.
        let kept = rendered(&element(json!({"legacy": 1}))).unwrap();
        assert!(!kept.contains_key("legacy"));
        // Per-type rules.
        let mut line = element(json!({"type": "line"}));
        assert!(rendered(&line).is_none());
        complete(&mut line, None);
        assert_eq!(line["points"], json!([[0, 0], [100, 100]]));
        assert!(rendered(&line).is_some());
        let mut text = element(json!({"type": "text", "text": "hi"}));
        complete(&mut text, Some(&obj(json!({"text": "hi"}))));
        assert_eq!(text["originalText"], "hi");
        assert_eq!(text["fontSize"], 20);
        assert!(rendered(&text).is_some());
        let mut pen = element(
            json!({"type": "freedraw", "points": [[0, 0]], "simulatePressure": false, "pressures": []}),
        );
        complete(&mut pen, None);
        assert!(rendered(&pen).is_none(), "pressures must match the points");
        assert!(rendered(&element(json!({"version": 0}))).is_none());
    }
}
