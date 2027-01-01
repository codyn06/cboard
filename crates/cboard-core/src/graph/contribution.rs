//! Contribution input: strict parsing equal to the zod `contributionSchema` of packages/graph
//! types.ts (unknown keys, nulls and wrong types are rejected; defaults are applied).

use super::dead_end;
use super::registry::{
    is_knowledge_type, is_relation, layer_of, BODY_LIMIT, DOCUMENT_PAGE_BODY_LIMIT,
};
use serde_json::{Map, Value};

pub type Props = Map<String, Value>;

#[derive(Debug, Clone)]
pub struct NodeInput {
    pub r#ref: Option<String>,
    pub client_key: Option<String>,
    pub namespace: String,
    pub node_type: String,
    pub title: String,
    pub body: String,
    pub status: Option<String>,
    pub aliases: Vec<String>,
    pub properties: Props,
    pub provenance: Vec<Value>,
    pub derivation: String,
    pub public: Option<bool>,
}

#[derive(Debug, Clone)]
pub struct Revision {
    pub node_id: String,
    pub expected_revision: i64,
    pub title: Option<String>,
    pub body: Option<String>,
    pub status: Option<String>,
    pub aliases: Option<Vec<String>>,
    pub properties: Option<Props>,
    pub lifecycle: Option<String>,
    pub reason: Option<String>,
    pub merged_into: Option<String>,
    pub provenance: Vec<Value>,
    pub derivation: Option<String>,
    pub public: Option<bool>,
}

#[derive(Debug, Clone)]
pub struct EdgeInput {
    pub edge_type: String,
    pub from: String,
    pub to: String,
    pub provenance: Vec<Value>,
    pub derivation: String,
    pub properties: Props,
}

#[derive(Debug, Clone)]
pub struct EdgeRevision {
    pub edge_id: String,
    pub expected_revision: i64,
    pub edge_type: Option<String>,
    pub from: Option<String>,
    pub to: Option<String>,
    pub provenance: Vec<Value>,
    pub properties: Option<Props>,
    pub derivation: Option<String>,
    pub lifecycle: Option<String>,
    pub reason: Option<String>,
}

#[derive(Debug, Clone)]
pub struct Contribution {
    pub contribution_id: String,
    pub summary: String,
    pub base_revision: Option<i64>,
    pub nodes: Vec<NodeInput>,
    pub edges: Vec<EdgeInput>,
    pub revisions: Vec<Revision>,
    pub edge_revisions: Vec<EdgeRevision>,
}

type V<T> = Result<T, ()>;

fn u16len(s: &str) -> usize {
    s.encode_utf16().count()
}

/// zod 4 `z.uuid()`: RFC 4122 variant, version 1-8, plus the nil and max UUIDs.
pub fn is_zod_uuid(s: &str) -> bool {
    if !super::documents::is_uuid_shape(s) {
        return false;
    }
    let l = s.to_ascii_lowercase();
    let b = l.as_bytes();
    l == "00000000-0000-0000-0000-000000000000"
        || l == "ffffffff-ffff-ffff-ffff-ffffffffffff"
        || ((b'1'..=b'8').contains(&b[14]) && matches!(b[19], b'8' | b'9' | b'a' | b'b'))
}

fn field<'a>(m: &'a Props, k: &str) -> V<Option<&'a Value>> {
    match m.get(k) {
        None => Ok(None),
        Some(Value::Null) => Err(()),
        Some(v) => Ok(Some(v)),
    }
}

fn strict(m: &Props, allowed: &[&str]) -> V<()> {
    if m.keys().all(|k| allowed.contains(&k.as_str())) {
        Ok(())
    } else {
        Err(())
    }
}

fn string(m: &Props, k: &str, min: usize, max: usize) -> V<Option<String>> {
    match field(m, k)? {
        None => Ok(None),
        Some(Value::String(s)) if (min..=max).contains(&u16len(s)) => Ok(Some(s.clone())),
        Some(_) => Err(()),
    }
}

fn required<T>(v: Option<T>) -> V<T> {
    v.ok_or(())
}

fn int_of(v: &Value) -> Option<i64> {
    match v {
        Value::Number(n) => n.as_i64().or_else(|| {
            n.as_f64()
                .filter(|f| f.fract() == 0.0 && f.abs() < 9.0e15)
                .map(|f| f as i64)
        }),
        _ => None,
    }
}

fn int(m: &Props, k: &str, min: i64) -> V<Option<i64>> {
    match field(m, k)? {
        None => Ok(None),
        Some(v) => match int_of(v) {
            Some(i) if i >= min => Ok(Some(i)),
            _ => Err(()),
        },
    }
}

fn boolean(m: &Props, k: &str) -> V<Option<bool>> {
    match field(m, k)? {
        None => Ok(None),
        Some(Value::Bool(b)) => Ok(Some(*b)),
        Some(_) => Err(()),
    }
}

fn object(m: &Props, k: &str) -> V<Option<Props>> {
    match field(m, k)? {
        None => Ok(None),
        Some(Value::Object(o)) => Ok(Some(o.clone())),
        Some(_) => Err(()),
    }
}

/// Node properties; a `deadEnd` tag must be well formed.
fn node_properties(m: &Props) -> V<Option<Props>> {
    let properties = object(m, "properties")?;
    if let Some(p) = &properties {
        dead_end::parse(p).map_err(|_| ())?;
    }
    Ok(properties)
}

fn uuid(m: &Props, k: &str) -> V<Option<String>> {
    match field(m, k)? {
        None => Ok(None),
        Some(Value::String(s)) if is_zod_uuid(s) => Ok(Some(s.to_ascii_lowercase())),
        Some(_) => Err(()),
    }
}

fn one_of(m: &Props, k: &str, set: &[&str]) -> V<Option<String>> {
    match field(m, k)? {
        None => Ok(None),
        Some(Value::String(s)) if set.contains(&s.as_str()) => Ok(Some(s.clone())),
        Some(_) => Err(()),
    }
}

fn aliases(m: &Props) -> V<Option<Vec<String>>> {
    match field(m, "aliases")? {
        None => Ok(None),
        Some(Value::Array(a)) if a.len() <= 30 => a
            .iter()
            .map(|v| match v {
                Value::String(s) if (1..=300).contains(&u16len(s)) => Ok(s.clone()),
                _ => Err(()),
            })
            .collect::<V<Vec<_>>>()
            .map(Some),
        Some(_) => Err(()),
    }
}

const DERIVATIONS: &[&str] = &["extracted", "inferred", "ambiguous"];
const LIFECYCLES: &[&str] = &["active", "superseded", "merged_into", "withdrawn"];

fn url_ok(s: &str) -> bool {
    if s.is_empty() || u16len(s) > 4096 || s.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return false;
    }
    let Some((scheme, rest)) = s.split_once(':') else {
        return false;
    };
    let mut cs = scheme.chars();
    cs.next().is_some_and(|c| c.is_ascii_alphabetic())
        && cs.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | '-'))
        && !rest.is_empty()
        && (!matches!(scheme.to_ascii_lowercase().as_str(), "http" | "https")
            || rest
                .strip_prefix("//")
                .is_some_and(|h| !h.is_empty() && !h.starts_with('/')))
}

fn one_provenance(v: &Value) -> V<()> {
    let m = v.as_object().ok_or(())?;
    let kind = m.get("kind").and_then(Value::as_str).ok_or(())?;
    match kind {
        "repo" => {
            strict(
                m,
                &["kind", "repo", "commit", "path", "startLine", "endLine"],
            )?;
            string(m, "repo", 1, 2048)?.ok_or(())?;
            let commit = string(m, "commit", 40, 40)?.ok_or(())?;
            // Only zeros is git's "no commit".
            if !commit
                .bytes()
                .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
                || commit.bytes().all(|c| c == b'0')
            {
                return Err(());
            }
            string(m, "path", 1, 2048)?.ok_or(())?;
            let start = int(m, "startLine", 1)?.ok_or(())?;
            let end = int(m, "endLine", 1)?.ok_or(())?;
            if end < start {
                return Err(());
            }
        }
        "url" => {
            strict(m, &["kind", "ref"])?;
            if !url_ok(&string(m, "ref", 1, 4096)?.ok_or(())?) {
                return Err(());
            }
        }
        "excerpt" | "node" => {
            strict(m, &["kind", "ref"])?;
            uuid(m, "ref")?.ok_or(())?;
        }
        "contribution" => {
            strict(m, &["kind", "ref"])?;
            string(m, "ref", 1, 200)?.ok_or(())?;
        }
        "board_element" => {
            strict(m, &["kind", "boardId", "elementId", "version"])?;
            uuid(m, "boardId")?.ok_or(())?;
            string(m, "elementId", 1, usize::MAX)?.ok_or(())?;
            int(m, "version", 0)?.ok_or(())?;
        }
        _ => return Err(()),
    }
    Ok(())
}

fn provenance(m: &Props) -> V<Vec<Value>> {
    match field(m, "provenance")? {
        Some(Value::Array(a)) if (1..=30).contains(&a.len()) => {
            a.iter().try_for_each(one_provenance)?;
            Ok(a.clone())
        }
        _ => Err(()),
    }
}

fn array<'a>(m: &'a Props, k: &str) -> V<&'a [Value]> {
    match field(m, k)? {
        None => Ok(&[]),
        Some(Value::Array(a)) if a.len() <= 200 => Ok(a),
        Some(_) => Err(()),
    }
}

fn node(v: &Value) -> V<NodeInput> {
    let m = v.as_object().ok_or(())?;
    strict(
        m,
        &[
            "ref",
            "clientKey",
            "namespace",
            "type",
            "title",
            "body",
            "status",
            "aliases",
            "properties",
            "provenance",
            "derivation",
            "public",
        ],
    )?;
    let node_type = required(one_of(
        m,
        "type",
        &super::registry::NODE_LAYERS
            .iter()
            .map(|(t, _)| *t)
            .collect::<Vec<_>>(),
    )?)?;
    let body = string(m, "body", 0, DOCUMENT_PAGE_BODY_LIMIT)?.unwrap_or_default();
    if node_type != "document_page" && u16len(&body) > BODY_LIMIT {
        return Err(());
    }
    let properties = node_properties(m)?.unwrap_or_default();
    if properties.contains_key(dead_end::KEY) && !is_knowledge_type(&node_type) {
        return Err(());
    }
    Ok(NodeInput {
        r#ref: string(m, "ref", 1, 200)?,
        client_key: string(m, "clientKey", 1, 1024)?,
        namespace: string(m, "namespace", 1, 200)?.unwrap_or_else(|| "default".to_owned()),
        node_type,
        title: required(string(m, "title", 1, 300)?)?,
        body,
        status: string(m, "status", 0, 80)?,
        aliases: aliases(m)?.unwrap_or_default(),
        properties,
        provenance: provenance(m)?,
        derivation: one_of(m, "derivation", DERIVATIONS)?.unwrap_or_else(|| "extracted".to_owned()),
        public: boolean(m, "public")?,
    })
}

fn revision(v: &Value) -> V<Revision> {
    let m = v.as_object().ok_or(())?;
    strict(
        m,
        &[
            "nodeId",
            "expectedRevision",
            "title",
            "body",
            "status",
            "aliases",
            "properties",
            "lifecycle",
            "reason",
            "mergedInto",
            "provenance",
            "derivation",
            "public",
        ],
    )?;
    Ok(Revision {
        node_id: required(uuid(m, "nodeId")?)?,
        expected_revision: required(int(m, "expectedRevision", 1)?)?,
        title: string(m, "title", 1, 300)?,
        body: string(m, "body", 0, DOCUMENT_PAGE_BODY_LIMIT)?,
        status: string(m, "status", 0, 80)?,
        aliases: aliases(m)?,
        properties: node_properties(m)?,
        lifecycle: one_of(m, "lifecycle", LIFECYCLES)?,
        reason: string(m, "reason", 1, 2000)?,
        merged_into: uuid(m, "mergedInto")?,
        provenance: provenance(m)?,
        derivation: one_of(m, "derivation", DERIVATIONS)?,
        public: boolean(m, "public")?,
    })
}

fn relation(m: &Props, k: &str) -> V<Option<String>> {
    match field(m, k)? {
        None => Ok(None),
        Some(Value::String(s)) if is_relation(s) => Ok(Some(s.clone())),
        Some(_) => Err(()),
    }
}

fn edge(v: &Value) -> V<EdgeInput> {
    let m = v.as_object().ok_or(())?;
    strict(
        m,
        &[
            "type",
            "from",
            "to",
            "provenance",
            "derivation",
            "properties",
        ],
    )?;
    Ok(EdgeInput {
        edge_type: required(relation(m, "type")?)?,
        from: required(string(m, "from", 1, usize::MAX)?)?,
        to: required(string(m, "to", 1, usize::MAX)?)?,
        provenance: provenance(m)?,
        derivation: one_of(m, "derivation", DERIVATIONS)?.unwrap_or_else(|| "extracted".to_owned()),
        properties: object(m, "properties")?.unwrap_or_default(),
    })
}

fn edge_revision(v: &Value) -> V<EdgeRevision> {
    let m = v.as_object().ok_or(())?;
    strict(
        m,
        &[
            "edgeId",
            "expectedRevision",
            "type",
            "from",
            "to",
            "provenance",
            "properties",
            "derivation",
            "lifecycle",
            "reason",
        ],
    )?;
    Ok(EdgeRevision {
        edge_id: required(uuid(m, "edgeId")?)?,
        expected_revision: required(int(m, "expectedRevision", 1)?)?,
        edge_type: relation(m, "type")?,
        from: uuid(m, "from")?,
        to: uuid(m, "to")?,
        provenance: provenance(m)?,
        properties: object(m, "properties")?,
        derivation: one_of(m, "derivation", DERIVATIONS)?,
        lifecycle: one_of(m, "lifecycle", LIFECYCLES)?,
        reason: string(m, "reason", 1, 2000)?,
    })
}

/// Parses a raw contribution; `Err(())` means the schema check failed (reported as INVALID_SCHEMA).
#[allow(clippy::result_unit_err)] // the only failure is "schema invalid"; callers report one fixed conflict
pub fn parse_contribution(raw: &Value) -> Result<Contribution, ()> {
    let m = raw.as_object().ok_or(())?;
    strict(
        m,
        &[
            "contributionId",
            "summary",
            "baseRevision",
            "nodes",
            "edges",
            "revisions",
            "edgeRevisions",
        ],
    )?;
    Ok(Contribution {
        contribution_id: required(string(m, "contributionId", 1, 200)?)?,
        summary: string(m, "summary", 0, 2000)?.unwrap_or_default(),
        base_revision: int(m, "baseRevision", 0)?,
        nodes: array(m, "nodes")?.iter().map(node).collect::<V<_>>()?,
        edges: array(m, "edges")?.iter().map(edge).collect::<V<_>>()?,
        revisions: array(m, "revisions")?
            .iter()
            .map(revision)
            .collect::<V<_>>()?,
        edge_revisions: array(m, "edgeRevisions")?
            .iter()
            .map(edge_revision)
            .collect::<V<_>>()?,
    })
}

/// Layer of a node type known to the registry.
pub fn layer(node_type: &str) -> &'static str {
    layer_of(node_type).unwrap_or("")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn prov() -> Value {
        json!([{"kind": "url", "ref": "https://example.org/x"}])
    }

    #[test]
    fn applies_defaults() {
        let c = parse_contribution(&json!({
            "contributionId": "c1",
            "nodes": [{"type": "claim", "title": "T", "provenance": prov()}],
        }))
        .unwrap();
        let n = &c.nodes[0];
        assert_eq!(
            (n.namespace.as_str(), n.body.as_str(), n.derivation.as_str()),
            ("default", "", "extracted")
        );
        assert!(c.edges.is_empty() && n.aliases.is_empty() && n.properties.is_empty());
    }

    #[test]
    fn rejects_what_zod_rejects() {
        let bad = |v: Value| assert!(parse_contribution(&v).is_err(), "{v}");
        bad(json!({"contributionId": "c", "extra": 1}));
        bad(json!({"contributionId": ""}));
        bad(
            json!({"contributionId": "c", "nodes": [{"type": "nope", "title": "T", "provenance": prov()}]}),
        );
        bad(
            json!({"contributionId": "c", "nodes": [{"type": "claim", "title": "T", "provenance": []}]}),
        );
        bad(
            json!({"contributionId": "c", "nodes": [{"type": "claim", "title": "T", "status": null, "provenance": prov()}]}),
        );
        bad(
            json!({"contributionId": "c", "nodes": [{"type": "claim", "title": "T", "body": "x".repeat(8193), "provenance": prov()}]}),
        );
        bad(
            json!({"contributionId": "c", "revisions": [{"nodeId": "not-a-uuid", "expectedRevision": 1, "provenance": prov()}]}),
        );
        bad(json!({"contributionId": "c", "baseRevision": -1}));
        bad(
            json!({"contributionId": "c", "nodes": [{"type": "claim", "title": "T",
            "provenance": [{"kind": "repo", "repo": "r", "commit": "abc", "path": "p", "startLine": 1, "endLine": 1}]}]}),
        );
        bad(
            json!({"contributionId": "c", "nodes": [{"type": "claim", "title": "T",
            "provenance": [{"kind": "repo", "repo": "r", "commit": "a".repeat(40), "path": "p", "startLine": 5, "endLine": 2}]}]}),
        );
        let cite = |commit: &str| json!([{"kind": "repo", "repo": "r", "commit": commit, "path": "p", "startLine": 1, "endLine": 1}]);
        let (a, b) = (
            "0190f3c0-a1b2-7cc0-a1b2-c3d4e5f60718",
            "0190f3c0-a1b2-7cc0-a1b2-c3d4e5f60719",
        );
        let with = |commit: &str| {
            [
                json!({"contributionId": "c", "nodes": [{"type": "claim", "title": "T", "provenance": cite(commit)}]}),
                json!({"contributionId": "c", "edges": [{"type": "supports", "from": a, "to": b, "provenance": cite(commit)}]}),
                json!({"contributionId": "c", "revisions": [{"nodeId": a, "expectedRevision": 1, "provenance": cite(commit)}]}),
            ]
        };
        with(&"0".repeat(40)).into_iter().for_each(bad);
        for v in with(&format!("{}1", "0".repeat(39))) {
            assert!(parse_contribution(&v).is_ok(), "{v}");
        }
    }

    #[test]
    fn a_dead_end_tag_is_checked_on_nodes_and_revisions() {
        let ok = json!({"deadEnd": {"paths": ["src/a.rs"], "reason": "slow"}});
        let bad = json!({"deadEnd": {"paths": ["../a.rs"]}});
        let node = |ty: &str, properties: &Value| {
            parse_contribution(&json!({"contributionId": "c", "nodes": [
                {"type": ty, "title": "T", "properties": properties, "provenance": prov()}]}))
        };
        let revision = |properties: &Value| {
            parse_contribution(&json!({"contributionId": "c", "revisions": [
                {"nodeId": "0190f3c0-a1b2-7cc0-a1b2-c3d4e5f60718", "expectedRevision": 1,
                 "properties": properties, "provenance": prov()}]}))
        };
        assert!(node("claim", &ok).is_ok() && revision(&ok).is_ok());
        assert!(node("claim", &bad).is_err() && revision(&bad).is_err());
        assert!(node("file", &ok).is_err(), "knowledge nodes only");
        assert!(node("document_page", &ok).is_err(), "knowledge nodes only");
    }

    #[test]
    fn document_pages_may_have_long_bodies() {
        let body = "x".repeat(20000);
        assert!(parse_contribution(&json!({"contributionId": "c", "nodes": [
            {"type": "document_page", "title": "T", "body": body, "provenance": prov()}]}))
        .is_ok());
    }

    #[test]
    fn revision_ids_are_lowercased() {
        let id = "0190F3C0-A1B2-7CC0-A1B2-C3D4E5F60718";
        let c = parse_contribution(&json!({"contributionId": "c", "revisions": [
            {"nodeId": id, "expectedRevision": 2.0, "provenance": prov()}]}))
        .unwrap();
        assert_eq!(c.revisions[0].node_id, id.to_ascii_lowercase());
        assert_eq!(c.revisions[0].expected_revision, 2);
    }
}
