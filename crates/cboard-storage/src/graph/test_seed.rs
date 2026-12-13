//! Test-only graph seeding by direct inserts: thousands of node heads in one transaction, without
//! going through `submit_contribution` (whose duplicate probe would make seeding itself slow, and
//! would refuse crafted near-duplicates). Depends on rusqlite and std only, so the crate's unit tests
//! and its integration tests (`#[path]` include) share one copy.
#![allow(dead_code)]

use rusqlite::{params, Connection};

/// One node head to insert as revision 1.
pub struct SeedRow {
    pub id: String,
    pub ty: String,
    pub title: String,
    pub aliases: Vec<String>,
    pub lifecycle: String,
    /// Body text ('' by default).
    pub body: String,
    /// Properties as a JSON object string; `None` is `'{}'`.
    pub properties: Option<String>,
    /// Namespace; `None` is `'seed'`.
    pub namespace: Option<String>,
}

/// One edge head to insert as revision 1: `(id, from, to, relation type)`.
pub type SeedEdge = (String, String, String, String);

/// What `seed` wrote: node ids in insertion order, and the graph revision the project is now at.
pub struct SeedInfo {
    pub ids: Vec<String>,
    pub titles: Vec<String>,
    pub revision: i64,
}

/// A small deterministic generator (xorshift64*), so seeds are reproducible without a dependency.
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Self(seed.max(1))
    }
    pub fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }
    pub fn pick<'a>(&mut self, items: &[&'a str]) -> &'a str {
        items[(self.next() % items.len() as u64) as usize]
    }
}

/// A UUID-shaped id, unique per `(salt, n)`.
pub fn seed_id(salt: u64, n: usize) -> String {
    format!("{:08x}-0000-7000-8000-{:012x}", salt & 0xffff_ffff, n)
}

const CRATES: &[&str] = &[
    "core", "storage", "server", "context", "cli", "sync", "desktop",
];
const DIRS: &[&str] = &[
    "graph", "routes", "mcp", "kit", "api", "model", "text", "db",
];
const FILES: &[&str] = &[
    "mod",
    "read",
    "write",
    "contributions",
    "search",
    "health",
    "schema",
    "tools",
];
const WORDS: &[&str] = &[
    "load", "heads", "edge", "node", "probe", "apply", "submit", "query", "project", "revision",
    "token", "cursor", "batch", "receipt", "status", "title", "alias", "merge", "stamp", "write",
];

/// A code-sync style symbol title: `crates/cboard-x/src/dir/file.rs#a_b_c [hash]`.
pub fn code_title(rng: &mut Rng) -> String {
    format!(
        "crates/cboard-{}/src/{}/{}.rs#{}_{}_{} [{:016x}]",
        rng.pick(CRATES),
        rng.pick(DIRS),
        rng.pick(FILES),
        rng.pick(WORDS),
        rng.pick(WORDS),
        rng.pick(WORDS),
        rng.next()
    )
}

/// `n` active `symbol` heads with code-sync titles. See `seed_rows` for the transaction contract.
pub fn seed(
    conn: &Connection,
    pid: &str,
    actor: &str,
    n: usize,
    rng_seed: u64,
) -> rusqlite::Result<SeedInfo> {
    let mut rng = Rng::new(rng_seed);
    let rows: Vec<SeedRow> = (0..n)
        .map(|i| SeedRow {
            id: seed_id(rng_seed, i),
            ty: "symbol".into(),
            title: code_title(&mut rng),
            aliases: vec![],
            lifecycle: "active".into(),
            body: String::new(),
            properties: None,
            namespace: None,
        })
        .collect();
    seed_rows(conn, pid, actor, &rows)
}

/// Inserts `rows` as revision-1 heads of one seed contribution and sets the project's graph revision.
/// Call inside one write transaction (`Db::write`): nodes and heads reference each other through
/// deferred foreign keys. The project must exist and must not have a graph revision yet.
pub fn seed_rows(
    conn: &Connection,
    pid: &str,
    actor: &str,
    rows: &[SeedRow],
) -> rusqlite::Result<SeedInfo> {
    const REVISION: i64 = 1;
    conn.execute(
        "INSERT INTO graph_contributions(project_id,id,actor_id,digest,receipt,graph_revision) VALUES(?1,'seed',?2,'seed','{}',?3)",
        params![pid, actor, REVISION],
    )?;
    let mut node = conn.prepare(
        "INSERT INTO graph_nodes(project_id,id,revision,type,title,body,aliases,namespace,client_key,properties,derivation,lifecycle,reason,created_by,contribution_id,graph_revision)
         VALUES(?1,?2,1,?3,?4,?11,?5,?12,?6,?13,'extracted',?7,?8,?9,'seed',?10)",
    )?;
    let mut head =
        conn.prepare("INSERT INTO graph_node_heads(project_id,id,revision) VALUES(?1,?2,1)")?;
    let mut identity = conn.prepare(
        "INSERT INTO graph_identities(project_id,id,namespace,client_key) VALUES(?1,?2,?4,?3)",
    )?;
    for (i, r) in rows.iter().enumerate() {
        let key = format!("seed:{i}");
        let aliases = format!(
            "[{}]",
            r.aliases
                .iter()
                .map(|a| format!("\"{}\"", a.replace('\\', "\\\\").replace('"', "\\\"")))
                .collect::<Vec<_>>()
                .join(",")
        );
        let reason = (r.lifecycle == "withdrawn").then_some("seeded");
        let namespace = r.namespace.as_deref().unwrap_or("seed");
        let properties = r.properties.as_deref().unwrap_or("{}");
        node.execute(params![
            pid,
            r.id,
            r.ty,
            r.title,
            aliases,
            key,
            r.lifecycle,
            reason,
            actor,
            REVISION,
            r.body,
            namespace,
            properties
        ])?;
        head.execute(params![pid, r.id])?;
        identity.execute(params![pid, r.id, key, namespace])?;
    }
    conn.execute(
        "INSERT INTO graph_sequences(project_id,revision) VALUES(?1,?2)",
        params![pid, REVISION],
    )?;
    Ok(SeedInfo {
        ids: rows.iter().map(|r| r.id.clone()).collect(),
        titles: rows.iter().map(|r| r.title.clone()).collect(),
        revision: REVISION,
    })
}

/// Inserts `edges` as active revision-1 heads of the seed contribution. Call after `seed_rows`, in
/// the same write transaction; both endpoints must be seeded nodes.
pub fn seed_edges(
    conn: &Connection,
    pid: &str,
    actor: &str,
    edges: &[SeedEdge],
) -> rusqlite::Result<()> {
    let mut edge = conn.prepare(
        "INSERT INTO graph_edges(project_id,id,revision,type,from_id,to_id,properties,derivation,lifecycle,created_by,contribution_id,graph_revision)
         VALUES(?1,?2,1,?3,?4,?5,'{}','extracted','active',?6,'seed',1)",
    )?;
    let mut head =
        conn.prepare("INSERT INTO graph_edge_heads(project_id,id,revision) VALUES(?1,?2,1)")?;
    for (id, from, to, ty) in edges {
        edge.execute(params![pid, id, ty, from, to, actor])?;
        head.execute(params![pid, id])?;
    }
    Ok(())
}
