//! Read-only gap report over head revisions of active knowledge nodes (health.ts).

use super::contributions::near_duplicates_counted;
use super::documents::load_documents;
use super::read::{Reader, Session};
use super::visibility::{hand_written, marked, node_visible};
use super::*;
use cboard_core::{
    graph::registry::{
        knowledge_types, vocabulary, CLOSED_STATUSES, OPEN_STATUSES, STALE_OPEN_TYPES,
    },
    time::Timestamp,
};
use serde_json::json;
use std::collections::{HashMap, HashSet};

const EXAMPLES: usize = 5;
const STALE_DAYS: i64 = 7;
/// Three quarters of the 8,192-byte body limit: by then a node holds more than one item.
const TOO_LARGE_CHARS: usize = 6_000;
/// A trimmed body shorter than this says no more than a title does.
const TOO_THIN_CHARS: usize = 40;
/// Types whose title carries the content: the question, the source's name, the milestone's name.
const SHORT_BODY_TYPES: &[&str] = &["question", "source", "milestone"];
/// Each replaces its predecessor, and `activeHandoffs` reports the extra ones.
const HANDOFF_TYPES: &[&str] = &["status_update", "handoff_note"];

struct K {
    id: String,
    ty: String,
    title: String,
    status: Option<String>,
    created_at: String,
    revision: i64,
    namespace: String,
    aliases: Vec<String>,
    /// Body length in characters, as stored and without surrounding whitespace.
    chars: usize,
    trimmed_chars: usize,
    /// Written by `cboard docs sync` or the issue mirror: the text belongs to the repository, so
    /// agents cannot split, extend or merge it here.
    mirrored: bool,
}

/// A node finding: what a contribution needs to revise it.
fn item(k: &K) -> Value {
    json!({"id": k.id, "type": k.ty, "title": k.title, "status": k.status, "revision": k.revision})
}

fn items<'a>(rows: impl IntoIterator<Item = &'a K>) -> Vec<Value> {
    rows.into_iter().map(item).collect()
}

fn pick(item: &Value, keys: &[&str]) -> Value {
    keys.iter()
        .map(|&k| (k.to_owned(), item[k].clone()))
        .collect::<serde_json::Map<_, _>>()
        .into()
}

/// The count and first examples of one check, in the shape `graph_health` has for it.
fn bucket(name: &str, found: &[Value]) -> Value {
    let example = |f: &Value| match name {
        "stalePages" => f.clone(),
        "nearDuplicates" => {
            let node = |i: usize| pick(&f["nodes"][i], &["id", "type", "title"]);
            json!({"nodes": [node(0), node(1)]})
        }
        _ => pick(f, &["id", "type", "title", "status"]),
    };
    json!({
        "count": found.len(),
        "examples": found.iter().take(EXAMPLES).map(example).collect::<Vec<_>>(),
    })
}

/// Every finding of every check but `missingLinks`, by check name, oldest first. The one
/// implementation behind `graph_health` and `cboard clean`. With `only`, the costly parts that
/// check does not need are skipped and the other checks may come back empty.
pub(crate) fn findings(
    s: &Session<'_>,
    now: Timestamp,
    only: Option<&str>,
) -> GResult<Vec<(&'static str, Vec<Value>)>> {
    let wants = |name: &str| only.is_none_or(|o| o == name);
    let types: Vec<String> = knowledge_types().iter().map(|t| (*t).to_owned()).collect();
    let hw = hand_written(
        "n",
        "(SELECT layer FROM graph_node_types WHERE type=n.type)",
    );
    let mk = marked("n");
    let mut ks = s.rows(
        &format!(
            "SELECT n.id, n.type, n.title, n.status, n.created_at, n.aliases, length(n.body),
               length(trim(n.body, char(9,10,11,12,13,32))),
               coalesce(json_extract(n.properties,'$.pointer')='repo', 0) OR n.namespace LIKE 'issues:%',
               n.revision, n.namespace FROM graph_node_heads h
             JOIN graph_nodes n ON n.project_id=h.project_id AND n.id=h.id AND n.revision=h.revision
             WHERE n.project_id=:pid AND n.lifecycle='active' AND n.type IN (SELECT value FROM json_each(:types))
               AND (:ctx OR ({hw} AND {mk}))"
        ),
        vec![(":types", list(Some(&types)))],
        |r| {
            let aliases: String = r.get(5)?;
            Ok(K {
                id: r.get(0)?,
                ty: r.get(1)?,
                title: r.get(2)?,
                status: r.get(3)?,
                created_at: r.get(4)?,
                aliases: serde_json::from_str(&aliases).unwrap_or_default(),
                chars: r.get::<_, i64>(6)? as usize,
                trimmed_chars: r.get::<_, i64>(7)? as usize,
                mirrored: r.get(8)?,
                revision: r.get(9)?,
                namespace: r.get(10)?,
            })
        },
    )?;
    ks.sort_by(|a, b| (&a.created_at, &a.id).cmp(&(&b.created_at, &b.id)));
    let linking = ["orphans", "supersededActive", "finished", "nearDuplicates"]
        .into_iter()
        .any(wants);
    let ends = if linking { ends(s)? } else { HashMap::new() };
    let edges = if !linking {
        Vec::new()
    } else {
        s.rows(
        "SELECT e.from_id, e.to_id, e.type FROM graph_edge_heads h JOIN graph_edges e ON e.project_id=h.project_id AND e.id=h.id AND e.revision=h.revision
               WHERE e.project_id=:pid AND e.lifecycle='active' AND (:ctx OR NOT EXISTS (SELECT 1 FROM graph_edge_provenance p WHERE p.project_id=e.project_id AND p.id=e.id AND p.revision=e.revision AND json_extract(p.locator,'$.kind')='repo'))",
        vec![],
        |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?)),
    )?
    };
    // An edge to a node the reader cannot see does not exist for that reader.
    let edges: Vec<_> = edges
        .into_iter()
        .filter(|(from, to, _)| ends.contains_key(from) && ends.contains_key(to))
        .collect();
    let active = |id: &str| ends[id].lifecycle == "active";
    let known: HashMap<&str, &K> = ks.iter().map(|k| (k.id.as_str(), k)).collect();
    let closed = |k: &K| {
        k.status
            .as_deref()
            .is_some_and(|st| CLOSED_STATUSES.contains(&st))
    };

    let mut linked: HashSet<&str> = HashSet::new();
    let mut awaited: HashSet<&str> = HashSet::new();
    let mut superseders: HashMap<&str, Vec<&str>> = HashMap::new();
    for (from, to, ty) in &edges {
        for (a, b) in [(from, to), (to, from)] {
            if active(b) {
                linked.insert(a);
            }
            // Open work on the other side keeps a finished item worth reading.
            if ty != "mentions" && a != b && known.get(b.as_str()).is_some_and(|k| !closed(k)) {
                awaited.insert(a);
            }
        }
        if ty == "supersedes" && from != to && ends[from].lifecycle != "withdrawn" {
            superseders.entry(to).or_default().push(from);
        }
    }
    // Pairs kept apart on purpose, in both directions.
    let kept: HashSet<(&str, &str)> = edges
        .iter()
        .filter(|(.., ty)| ty == "contradicts" || ty == "supersedes")
        .flat_map(|(a, b, _)| [(a.as_str(), b.as_str()), (b.as_str(), a.as_str())])
        .collect();
    let newer = |k: &K| {
        ks.iter()
            .any(|n| n.ty == k.ty && (&n.created_at, &n.id) > (&k.created_at, &k.id))
    };
    let cutoff = Timestamp::from_unix_ms(now.unix_ms() - STALE_DAYS * 86_400_000).to_string();

    // The newest note of each kind is the current one and waits for nothing to link to it.
    let orphans = items(ks.iter().filter(|k| {
        !linked.contains(k.id.as_str()) && (!HANDOFF_TYPES.contains(&k.ty.as_str()) || newer(k))
    }));
    let superseded: Vec<Value> = ks
        .iter()
        .filter_map(|k| {
            let mut by = superseders.get(k.id.as_str())?.clone();
            by.sort_unstable();
            by.dedup();
            let by: Vec<Value> = by
                .iter()
                .map(|&id| {
                    let n = &ends[id];
                    json!({"id": id, "type": n.ty, "title": n.title, "lifecycle": n.lifecycle})
                })
                .collect();
            let mut found = item(k);
            found["by"] = by.into();
            Some(found)
        })
        .collect();
    let closed_notes = items(ks.iter().filter(|k| {
        HANDOFF_TYPES.contains(&k.ty.as_str()) && k.status.as_deref() == Some("closed")
    }));
    let missing_files = if wants("missingFiles") {
        missing_files(s, &ks)?
    } else {
        Vec::new()
    };
    let finished = items(ks.iter().filter(|k| {
        (k.ty == "task" || k.ty == "open_issue")
            && closed(k)
            && !k.namespace.starts_with("issues:")
            && !awaited.contains(k.id.as_str())
    }));
    let stale_open = items(ks.iter().filter(|k| {
        STALE_OPEN_TYPES.contains(&k.ty.as_str())
            && k.status
                .as_deref()
                .is_some_and(|st| OPEN_STATUSES.contains(&st))
            && k.created_at < cutoff
    }));
    // One active node per type is normal; report the older extra ones (to supersede).
    let handoffs = items(
        ks.iter()
            .filter(|k| HANDOFF_TYPES.contains(&k.ty.as_str()) && newer(k)),
    );
    let unknown = items(
        ks.iter()
            .filter(|k| match (k.status.as_deref(), vocabulary(&k.ty)) {
                (Some(st), Some(v)) if !st.is_empty() => !v.contains(&st),
                _ => false,
            }),
    );
    let own: Vec<&K> = ks.iter().filter(|k| !k.mirrored).collect();
    let too_large = items(own.iter().copied().filter(|k| k.chars > TOO_LARGE_CHARS));
    let too_thin = items(own.iter().copied().filter(|k| {
        k.trimmed_chars < TOO_THIN_CHARS && !SHORT_BODY_TYPES.contains(&k.ty.as_str())
    }));
    let comparable: Vec<&K> = own
        .iter()
        .copied()
        .filter(|k| wants("nearDuplicates") && !HANDOFF_TYPES.contains(&k.ty.as_str()))
        .collect();
    let names: Vec<(&str, &str, &[String])> = comparable
        .iter()
        .map(|k| (k.ty.as_str(), k.title.as_str(), k.aliases.as_slice()))
        .collect();
    let (pairs, _) = near_duplicates_counted(&names, |a, b| {
        !kept.contains(&(comparable[a].id.as_str(), comparable[b].id.as_str()))
    });
    let duplicates: Vec<Value> = pairs
        .iter()
        .map(|&(a, b)| json!({"nodes": [item(comparable[a]), item(comparable[b])]}))
        .collect();
    let docs = if wants("stalePages") {
        load_documents(s)?.docs
    } else {
        Vec::new()
    };
    let stale_pages: Vec<Value> = docs
        .iter()
        .flat_map(|d| {
            d.pages.iter().filter(|p| !p.stale.is_empty()).map(|p| json!({"id": p.id, "title": p.title, "document": d.slug, "changed": p.stale.len()}))
        })
        .collect();
    Ok(vec![
        ("orphans", orphans),
        ("supersededActive", superseded),
        ("closedNotes", closed_notes),
        ("missingFiles", missing_files),
        ("finished", finished),
        ("staleOpen", stale_open),
        ("activeHandoffs", handoffs),
        ("unknownStatus", unknown),
        ("tooLarge", too_large),
        ("tooThin", too_thin),
        ("nearDuplicates", duplicates),
        ("stalePages", stale_pages),
    ])
}

struct End {
    ty: String,
    title: String,
    lifecycle: String,
}

/// The head of every node the reader can see, of any type and lifecycle.
fn ends(s: &Session<'_>) -> GResult<HashMap<String, End>> {
    let rows = s.rows(
        &format!(
            "SELECT n.id, n.type, n.title, n.lifecycle FROM graph_node_heads r
             JOIN graph_nodes n ON n.project_id=r.project_id AND n.id=r.id AND n.revision=r.revision
             WHERE n.project_id=:pid AND (:ctx OR {})",
            node_visible("n.id", true, "1")
        ),
        vec![],
        |r| {
            let end = End {
                ty: r.get(1)?,
                title: r.get(2)?,
                lifecycle: r.get(3)?,
            };
            Ok((r.get::<_, String>(0)?, end))
        },
    )?;
    Ok(rows.into_iter().collect())
}

/// One form for the spellings of a repository: `owner/name` in lowercase, or a bare name.
fn repo_key(repo: &str) -> String {
    let repo = repo.trim().trim_end_matches(['/', '\\']);
    let repo = repo.strip_suffix(".git").unwrap_or(repo);
    // Scheme, user and host go first, so that a one-segment URL keeps only its name.
    let path = match repo.split_once("://") {
        Some((_, rest)) => rest.split_once('/').map_or(rest, |(_, path)| path),
        None => repo
            .split_once('@')
            .and_then(|(_, rest)| rest.split_once(':'))
            .map_or(repo, |(_, path)| path),
    };
    let mut parts: Vec<&str> = path
        .rsplit(['/', '\\', ':'])
        .filter(|part| !part.is_empty())
        .take(2)
        .collect();
    parts.reverse();
    parts.join("/").to_lowercase()
}

/// Nodes citing repository files that are all deleted, each with those `files`.
fn missing_files(s: &Session<'_>, ks: &[K]) -> GResult<Vec<Value>> {
    let cited = s.rows(
        "SELECT n.id, n.type, n.lifecycle, json_extract(p.locator,'$.path'),
           json_extract(p.locator,'$.repo') FROM graph_node_heads h
         JOIN graph_nodes n ON n.project_id=h.project_id AND n.id=h.id AND n.revision=h.revision
         JOIN graph_node_provenance p ON p.project_id=n.project_id AND p.id=n.id AND p.revision=n.revision
         WHERE n.project_id=:pid AND json_extract(p.locator,'$.kind')='repo'",
        vec![],
        |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, Option<String>>(3)?,
                r.get::<_, Option<String>>(4)?,
            ))
        },
    )?;
    // By repository and path: whether any file node for it is still active. Without one it is
    // unknown.
    let mut alive: HashMap<(String, &str), bool> = HashMap::new();
    let mut paths: HashMap<&str, Vec<(String, &str)>> = HashMap::new();
    for (id, ty, lifecycle, path, repo) in &cited {
        let Some(path) = path.as_deref() else {
            continue;
        };
        let file = (repo_key(repo.as_deref().unwrap_or_default()), path);
        if ty == "file" {
            *alive.entry(file).or_default() |= lifecycle == "active";
        } else {
            paths.entry(id).or_default().push(file);
        }
    }
    Ok(ks
        .iter()
        .filter_map(|k| {
            let cited = paths.get(k.id.as_str())?;
            if !cited.iter().all(|f| alive.get(f) == Some(&false)) {
                return None;
            }
            let mut files: Vec<&str> = cited.iter().map(|(_, path)| *path).collect();
            files.sort_unstable();
            files.dedup();
            let mut found = item(k);
            found["files"] = json!(files);
            Some(found)
        })
        .collect())
}

impl Reader<'_> {
    /// `now` is the reference clock (graph rows are append-only, so tests inject it).
    pub fn health(&self, now: Timestamp) -> GResult<Value> {
        self.read(false, |s| {
            let mut out = json!({"totals": totals(s)?, "revision": s.revision});
            for (name, found) in findings(s, now, None)? {
                out[name] = bucket(name, &found);
            }
            Ok(out)
        })
    }
}

/// Head nodes by type, lifecycle and status, and the stored revisions, over every layer.
/// INV: a reader without project context counts only the nodes it can read, and only edges between
/// two of them.
fn totals(s: &Session<'_>) -> GResult<Value> {
    let visible = |id: &str| node_visible(id, true, "1");
    let rows = s.rows(
        &format!(
            "SELECT n.type, n.lifecycle, coalesce(nullif(n.status,''),'none'), count(*) FROM graph_node_heads r
             JOIN graph_nodes n ON n.project_id=r.project_id AND n.id=r.id AND n.revision=r.revision
             WHERE n.project_id=:pid AND (:ctx OR {}) GROUP BY 1,2,3",
            visible("n.id")
        ),
        vec![],
        |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, i64>(3)?,
            ))
        },
    )?;
    let mut nodes = json!({});
    for (ty, lifecycle, status, count) in rows {
        nodes[ty][lifecycle][status] = count.into();
    }
    let sql = format!(
        "SELECT (SELECT count(*) FROM graph_nodes n WHERE n.project_id=:pid AND (:ctx OR ({} AND {}))),
           (SELECT count(*) FROM graph_edges e WHERE e.project_id=:pid AND (:ctx OR (
              NOT EXISTS (SELECT 1 FROM graph_edge_provenance p WHERE p.project_id=e.project_id AND p.id=e.id AND p.revision=e.revision AND json_extract(p.locator,'$.kind')='repo')
              AND {} AND {})))",
        hand_written("n", "(SELECT layer FROM graph_node_types WHERE type=n.type)"),
        visible("n.id"),
        visible("e.from_id"),
        visible("e.to_id")
    );
    let stored = s.rows(&sql, vec![], |r| {
        Ok(json!({"nodes": r.get::<_, i64>(0)?, "edges": r.get::<_, i64>(1)?}))
    })?;
    Ok(json!({"nodes": nodes, "storedRevisions": stored.into_iter().next()}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::test_seed::{code_title, seed_edges, seed_rows, Rng, SeedRow};
    use crate::{migrate::migrate, Db};

    const PID: &str = "019a4000-0000-7000-8000-0000000000aa";
    const ACTOR: &str = "019a4000-0000-7000-8000-0000000000bb";

    fn db(rows: &[SeedRow], edges: &[(usize, usize, &str)]) -> Db {
        let db = Db::open_in_memory().unwrap();
        migrate(&db).unwrap();
        db.writer()
            .execute(
                "INSERT INTO projects(id,title,visibility,owner_id) VALUES(?1,'P','private',?2)",
                (PID, ACTOR),
            )
            .unwrap();
        db.write(|c| {
            seed_rows(c, PID, ACTOR, rows)?;
            let edges: Vec<_> = edges
                .iter()
                .enumerate()
                .map(|(i, (from, to, ty))| {
                    let (from, to) = (rows[*from].id.clone(), rows[*to].id.clone());
                    (format!("e{i}"), from, to, (*ty).to_owned())
                })
                .collect();
            seed_edges(c, PID, ACTOR, &edges)
        })
        .unwrap();
        db
    }

    fn row(n: usize, ty: &str, title: &str, body: &str) -> SeedRow {
        SeedRow {
            id: format!("019a4000-0000-7000-8000-{n:012x}"),
            ty: ty.into(),
            title: title.into(),
            aliases: vec![],
            lifecycle: "active".into(),
            body: body.into(),
            properties: None,
            namespace: None,
        }
    }

    fn health(db: &Db, ctx: bool) -> Value {
        let conn = db.writer();
        let reader = Reader {
            conn: &conn,
            pid: PID.into(),
            ctx,
        };
        reader
            .health(Timestamp::from_unix_ms(1_800_000_000_000))
            .unwrap()
    }

    fn titles(bucket: &Value) -> Vec<&str> {
        let examples = bucket["examples"].as_array().unwrap();
        examples
            .iter()
            .map(|e| e["title"].as_str().unwrap())
            .collect()
    }

    fn pairs(health: &Value) -> Vec<[String; 2]> {
        let examples = health["nearDuplicates"]["examples"].as_array().unwrap();
        examples
            .iter()
            .map(|e| [0, 1].map(|i| e["nodes"][i]["title"].as_str().unwrap().to_owned()))
            .collect()
    }

    #[test]
    fn bodies_past_either_threshold_are_reported() {
        let long = "x".repeat(TOO_LARGE_CHARS);
        let over = "x".repeat(TOO_LARGE_CHARS + 1);
        let enough = "x".repeat(TOO_THIN_CHARS);
        let short = format!(" \n\t{}\r\n ", "é".repeat(TOO_THIN_CHARS - 1));
        let db = db(
            &[
                row(1, "claim", "At the large limit", &long),
                row(2, "claim", "Over the large limit", &over),
                row(3, "decision", "Exactly enough text", &enough),
                row(4, "decision", "Padded but thin", &short),
                row(5, "question", "Is a bare question fine?", ""),
                row(6, "source", "A bare web source", ""),
                row(7, "milestone", "Version two", ""),
            ],
            &[],
        );
        let h = health(&db, true);
        assert_eq!(h["tooLarge"]["count"], 1);
        assert_eq!(titles(&h["tooLarge"]), ["Over the large limit"]);
        assert_eq!(h["tooThin"]["count"], 1);
        assert_eq!(titles(&h["tooThin"]), ["Padded but thin"]);
    }

    #[test]
    fn near_duplicates_follow_the_reviewers_rule() {
        let mut aliased = row(6, "task", "Ship the installer", "");
        aliased.aliases = vec!["Release  PACKAGING".into()];
        let mut inactive = row(9, "claim", "Relays drop idle sockets", "");
        inactive.lifecycle = "superseded".into();
        let db = db(
            &[
                row(1, "claim", "Relays drop idle sockets", ""),
                row(2, "claim", "Relays drop idle socket", ""),
                // Just missed: too different, and another type.
                row(3, "claim", "Relays keep idle sockets open", ""),
                row(4, "decision", "Relays drop idle sockets", ""),
                row(5, "task", "release packaging", ""),
                aliased,
                row(7, "status_update", "Weekly status", ""),
                row(8, "status_update", "Weekly status", ""),
                inactive,
            ],
            &[],
        );
        let h = health(&db, true);
        assert_eq!(h["nearDuplicates"]["count"], 2);
        assert_eq!(
            pairs(&h),
            [
                ["Relays drop idle sockets", "Relays drop idle socket"],
                ["release packaging", "Ship the installer"],
            ]
        );
        let node = &h["nearDuplicates"]["examples"][0]["nodes"][1];
        assert_eq!(node["id"], "019a4000-0000-7000-8000-000000000002");
        assert_eq!(node["type"], "claim");
    }

    #[test]
    fn disagreement_and_supersession_are_not_duplicates() {
        let rows = [
            row(1, "claim", "The cache is safe", ""),
            row(2, "claim", "The cache is safe", ""),
            row(3, "decision", "Store rows in SQLite", ""),
            row(4, "decision", "Store rows in SQLite", ""),
        ];
        let db = db(&rows, &[(1, 0, "contradicts"), (2, 3, "supersedes")]);
        assert_eq!(health(&db, true)["nearDuplicates"]["count"], 0);
    }

    #[test]
    fn a_contradicted_match_does_not_hide_another() {
        let rows: Vec<SeedRow> = (1..=3)
            .map(|n| row(n, "claim", "The cache is safe", ""))
            .collect();
        let db = db(&rows, &[(2, 0, "contradicts")]);
        // Node 2 matches 1; node 3 disagrees with 1 and still matches 2.
        assert_eq!(health(&db, true)["nearDuplicates"]["count"], 2);
    }

    #[test]
    fn nodes_mirrored_from_the_repository_are_left_out_of_the_content_checks() {
        let long = "x".repeat(TOO_LARGE_CHARS + 1);
        let docs = |n, title, body: &str| SeedRow {
            properties: Some(r#"{"pointer":"repo"}"#.into()),
            namespace: Some("docs:abc".into()),
            ..row(n, "excerpt", title, body)
        };
        let issue = |n, body: &str| SeedRow {
            namespace: Some("issues:abc".into()),
            ..row(n, "open_issue", "#1 The app is slow", body)
        };
        let db = db(
            &[
                docs(1, "docs/adr/0004-scene.md: Decision", &long),
                docs(2, "docs/adr/0004-scene.md: Decisions", ""),
                issue(3, &long),
                issue(4, ""),
                row(5, "claim", "An agent's own long note", &long),
            ],
            &[],
        );
        let h = health(&db, true);
        assert_eq!(titles(&h["tooLarge"]), ["An agent's own long note"]);
        assert_eq!(h["tooThin"]["count"], 0);
        assert_eq!(h["nearDuplicates"]["count"], 0);
        assert_eq!(h["orphans"]["count"], 5, "the other checks still see them");
    }

    #[test]
    fn a_public_reader_learns_nothing_of_hidden_nodes() {
        let db = db(
            &[
                row(1, "claim", "Public finding about relays", ""),
                row(
                    2,
                    "claim",
                    "Public finding about relays",
                    &"x".repeat(TOO_LARGE_CHARS + 1),
                ),
            ],
            &[],
        );
        db.writer()
            .execute(
                "INSERT INTO graph_node_public(project_id,node_id,set_by_kind,set_by,graph_revision) VALUES(?1,'019a4000-0000-7000-8000-000000000001','agent',?2,1)",
                (PID, ACTOR),
            )
            .unwrap();
        let h = health(&db, false);
        assert_eq!(h["nearDuplicates"], json!({"count": 0, "examples": []}));
        assert_eq!(h["tooLarge"]["count"], 0);
        assert_eq!(h["tooThin"]["count"], 1);
        assert_eq!(health(&db, true)["nearDuplicates"]["count"], 1);
    }

    #[test]
    fn a_large_graph_is_checked_without_comparing_all_pairs() {
        const N: usize = 5_000;
        let mut rng = Rng::new(17);
        let mut rows: Vec<SeedRow> = (0..N)
            .map(|i| row(i, "claim", &code_title(&mut rng), ""))
            .collect();
        // Many copies of one title are one match each, not every pair.
        rows.extend((N..N + 1_000).map(|i| row(i, "claim", "Same title everywhere", "")));
        let db = db(&rows, &[]);
        let start = std::time::Instant::now();
        let h = health(&db, true);
        eprintln!("health over {} nodes: {:?}", rows.len(), start.elapsed());
        assert_eq!(h["nearDuplicates"]["count"], 999);
        assert_eq!(h["nearDuplicates"]["examples"].as_array().unwrap().len(), 5);

        let names: Vec<_> = rows
            .iter()
            .map(|r| ("claim", r.title.as_str(), &r.aliases[..]))
            .collect();
        let (_, compared) = near_duplicates_counted(&names, |_, _| true);
        assert!(compared < N * N / 40, "compared {compared}");
    }
}
