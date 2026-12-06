/* global process, console */
/**
 * Ticket 1b checks for .agents/specs/schema.sql. Read-only outside .agents/specs (reads the Postgres migrations); writes nothing.
 *
 *   node .agents/specs/tools/check-schema.js            FK audit + trigger behaviour + similarity oracle (exit 1 on any failure)
 *   node .agents/specs/tools/check-schema.js --bench    also the 5k-node search measurement (search.md section 7)
 *
 * Uses node:sqlite (SQLite bundled with Node >= 22.13), so the schema is exercised exactly as DDL, with similarity() and
 * norm_title() registered the way cboard-storage registers them (application functions are used in queries only).
 */
import { readFileSync, readdirSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { DatabaseSync } from "node:sqlite";
import { performance } from "node:perf_hooks";

const here = path.dirname(fileURLToPath(import.meta.url));
const specs = path.resolve(here, "..");
const repo = path.resolve(specs, "..", "..");
const schema = readFileSync(path.join(specs, "schema.sql"), "utf8");
const bench = process.argv.includes("--bench");
let failures = 0;
const check = (ok, label, detail = "") => {
  if (!ok) failures++;
  console.log(`${ok ? "ok  " : "FAIL"} ${label}${detail ? `: ${detail}` : ""}`);
};

// Spec section 6 keep list, plus the internal project_delete_guard table (translation.md 3.4).
const KEPT = new Set([
  "users", "auth_identities", "projects", "project_members", "project_lifecycle_events", "agent_clients", "agent_grants",
  "access_tokens", "graph_node_types", "graph_relation_types", "graph_sequences", "graph_contributions", "graph_nodes",
  "graph_edges", "graph_node_heads", "graph_edge_heads", "graph_node_provenance", "graph_edge_provenance", "graph_identities",
  "graph_node_public", "graph_code_retention", "whiteboards", "whiteboard_seq", "whiteboard_elements", "whiteboard_element_log",
  "whiteboard_files", "journal_entries", "project_delete_guard",
]);

// ── pg_trgm similarity, C-locale semantics (search.md section 5) ──
const asciiLower = (s) => s.replace(/[A-Z]/g, (c) => c.toLowerCase());
export function trigrams(s) {
  const set = new Set();
  for (const word of asciiLower(s).split(/[^a-z0-9]+/)) {
    if (!word) continue;
    const padded = `  ${word} `;
    for (let i = 0; i + 3 <= padded.length; i++) set.add(padded.slice(i, i + 3));
  }
  return set;
}
export function similarity(a, b) {
  const ta = trigrams(a);
  const tb = trigrams(b);
  if (!ta.size || !tb.size) return 0;
  let shared = 0;
  for (const t of ta) if (tb.has(t)) shared++;
  return Math.fround(Math.fround(shared) / Math.fround(ta.size + tb.size - shared));
}
export const normTitle = (s) => s.normalize("NFKC").toLowerCase().trim().replace(/\s+/g, " ");

function open() {
  const db = new DatabaseSync(":memory:");
  db.function("similarity", { deterministic: true }, (a, b) => similarity(String(a ?? ""), String(b ?? "")));
  db.function("norm_title", { deterministic: true }, (a) => normTitle(String(a ?? "")));
  db.exec(schema);
  return db;
}

// ── 1. Schema loads; DDL uses no application function ──
{
  const plain = new DatabaseSync(":memory:");
  let error = null;
  try {
    plain.exec(schema);
  } catch (e) {
    error = e;
  }
  check(!error, "schema.sql loads without application functions", error ? String(error) : "");
  const v = plain.prepare("SELECT sqlite_version() v").get().v;
  check(v.localeCompare("3.44", undefined, { numeric: true }) >= 0, "SQLite >= 3.44", v);
  check(!/\bREGEXP\b|similarity\(|norm_title\(/i.test(schema.replace(/--.*$/gm, "")), "no REGEXP/similarity/norm_title in DDL");
}

// ── 2. FK audit: kept tables -> dropped tables must be empty ──
{
  const db = open();
  const tables = db
    .prepare("SELECT name FROM sqlite_schema WHERE type='table' AND name NOT LIKE 'sqlite_%' AND sql NOT LIKE 'CREATE VIRTUAL%'")
    .all()
    .map((r) => r.name)
    .filter((n) => !/_(data|idx|content|docsize|config)$/.test(n));
  const extra = tables.filter((t) => !KEPT.has(t));
  const missing = [...KEPT].filter((t) => !tables.includes(t));
  check(!extra.length, "schema has no table outside the keep list", extra.join(","));
  check(!missing.length, "schema has every kept table", missing.join(","));
  const toDropped = [];
  const badParent = [];
  for (const t of tables) {
    const fks = db.prepare(`SELECT * FROM pragma_foreign_key_list('${t}')`).all();
    const byId = new Map();
    for (const fk of fks) byId.set(fk.id, [...(byId.get(fk.id) ?? []), fk]);
    for (const cols of byId.values()) {
      const parent = cols[0].table;
      if (!KEPT.has(parent) || !tables.includes(parent)) toDropped.push(`${t} -> ${parent}`);
      const parentCols = cols.map((c) => c.to).join(",");
      const pk = db.prepare(`SELECT name FROM pragma_table_info('${parent}') WHERE pk>0 ORDER BY pk`).all().map((r) => r.name).join(",");
      const uniques = db
        .prepare(`SELECT name FROM pragma_index_list('${parent}') WHERE "unique"=1`)
        .all()
        .map((i) => db.prepare(`SELECT name FROM pragma_index_info('${i.name}') ORDER BY seqno`).all().map((r) => r.name).join(","));
      if (parentCols !== pk && !uniques.includes(parentCols)) badParent.push(`${t}(${cols.map((c) => c.from)}) -> ${parent}(${parentCols})`);
    }
  }
  check(!toDropped.length, "FKs from kept tables to dropped tables (SQLite schema)", toDropped.length ? toDropped.join("; ") : "[] (empty)");
  check(!badParent.length, "every FK parent key is a PRIMARY KEY or UNIQUE", badParent.join("; "));

  // Same audit on the Postgres side: REFERENCES inside CREATE/ALTER TABLE of kept tables, all migrations.
  const dir = path.join(repo, "packages", "postgres", "migrations");
  const pgRefs = [];
  for (const f of readdirSync(dir).filter((x) => x.endsWith(".sql")).sort()) {
    const sql = readFileSync(path.join(dir, f), "utf8");
    for (const m of sql.matchAll(/(?:CREATE TABLE|ALTER TABLE)\s+(\w+)([\s\S]*?);/g)) {
      const owner = m[1];
      if (!KEPT.has(owner)) continue;
      for (const r of m[2].matchAll(/REFERENCES\s+(\w+)/g)) if (!KEPT.has(r[1])) pgRefs.push(`${f}: ${owner} -> ${r[1]}`);
    }
  }
  check(!pgRefs.length, "FKs from kept tables to dropped tables (Postgres migrations)", pgRefs.length ? pgRefs.join("; ") : "[] (empty)");
}

// ── 3. Trigger behaviour ──
{
  const db = open();
  const ts = "2026-12-06T00:00:00.000Z";
  const U = "019a0000-0000-7000-8000-000000000001";
  const P = "019a0000-0000-7000-8000-000000000002";
  const HB = "019a0000-0000-7000-8000-000000000003";
  const AB = "019a0000-0000-7000-8000-000000000004";
  const N1 = "019a0000-0000-7000-8000-000000000005";
  const N2 = "019a0000-0000-7000-8000-000000000006";
  const expectErr = (label, prefix, fn) => {
    let msg = "";
    try {
      fn();
    } catch (e) {
      msg = String(e.message);
    }
    check(msg.includes(prefix), label, msg || "no error");
  };
  const run = (sql, ...args) => db.prepare(sql).run(...args);
  run("INSERT INTO users(id,email,display_name) VALUES(?,NULL,'You')", U);
  run("INSERT INTO projects(id,title,visibility,owner_id) VALUES(?,?,?,?)", P, "Demo", "private", U);
  run("INSERT INTO project_members(project_id,user_id,role) VALUES(?,?,'owner')", P, U);
  run("INSERT INTO whiteboards(id,project_id,surface,name,created_by,created_by_kind) VALUES(?,?,'human','Human board',?,'system')", HB, P, U);
  run("INSERT INTO whiteboards(id,project_id,surface,name,created_by,created_by_kind) VALUES(?,?,'ai','AI board',?,'system')", AB, P, U);
  check(db.prepare("SELECT count(*) c FROM whiteboard_seq").get().c === 2, "seq_init trigger creates whiteboard_seq rows");
  expectErr("agent cannot create a human board", "CB403:", () =>
    run("INSERT INTO whiteboards(id,project_id,surface,name,created_by,created_by_kind) VALUES('x',?,'human','H',?,'agent')", P, U));
  expectErr("AI board sources must be human boards", "CB400:", () =>
    run("INSERT INTO whiteboards(id,project_id,surface,name,created_by,created_by_kind,source_board_ids) VALUES('y',?,'ai','A',?,'agent',?)", P, U, JSON.stringify([AB])));

  // Graph: one contribution with two nodes, inside one transaction (deferred FKs).
  db.exec("BEGIN IMMEDIATE");
  const node = (id, rev, title, body, gr) =>
    run(
      "INSERT INTO graph_nodes(project_id,id,revision,type,title,body,aliases,status,namespace,client_key,properties,derivation,lifecycle,created_by,contribution_id,graph_revision) VALUES(?,?,?,'decision',?,?,'[]',NULL,'default',NULL,'{}','extracted','active',?,'c1',?)",
      P, id, rev, title, body, U, gr,
    );
  node(N1, 1, "Pelicans migrate along coastlines", "Observed every spring.", 1);
  node(N2, 1, "Quartz sampling needs calibration", "The probe drifts.", 1);
  run("INSERT INTO graph_node_heads(project_id,id,revision) VALUES(?,?,1),(?,?,1)", P, N1, P, N2);
  run("INSERT INTO graph_sequences(project_id,revision) VALUES(?,1)", P);
  run("INSERT INTO graph_contributions(project_id,id,actor_id,digest,receipt,graph_revision) VALUES(?,'c1',?,'d','{}',1)", P, U);
  db.exec("COMMIT");
  check(db.prepare("PRAGMA foreign_key_check").all().length === 0, "graph contribution satisfies deferred FKs");
  expectErr("graph_nodes UPDATE refused", "CB500:", () => run("UPDATE graph_nodes SET title='x' WHERE id=?", N1));
  expectErr("graph_nodes DELETE refused", "CB500:", () => run("DELETE FROM graph_nodes WHERE id=?", N1));
  expectErr("graph head cannot skip a revision", "CB500:", () => run("UPDATE graph_node_heads SET revision=3 WHERE id=?", N1));
  expectErr("graph sequence advances by one", "CB500:", () => run("UPDATE graph_sequences SET revision=5 WHERE project_id=?", P));
  expectErr("withdrawn needs a reason", "CHECK constraint failed", () =>
    run("INSERT INTO graph_nodes(project_id,id,revision,type,title,body,aliases,namespace,properties,derivation,lifecycle,created_by,contribution_id,graph_revision) VALUES(?,?,2,'decision','t','b','[]','default','{}','extracted','withdrawn',?,'c1',2)", P, N1, U));
  expectErr("8 KB body limit for non-document nodes", "graph_nodes_body_check", () =>
    run("INSERT INTO graph_nodes(project_id,id,revision,type,title,body,aliases,namespace,properties,derivation,lifecycle,created_by,contribution_id,graph_revision) VALUES(?,?,2,'decision','t',?,'[]','default','{}','extracted','active',?,'c1',2)", P, N1, "x".repeat(8193), U));
  const fts = db
    .prepare("SELECT n.id FROM graph_nodes_fts f JOIN graph_nodes n ON n.row_id=f.rowid WHERE graph_nodes_fts MATCH ? ORDER BY bm25(graph_nodes_fts)")
    .all("migrating")
    .map((r) => r.id);
  check(fts.length === 1 && fts[0] === N1, "porter FTS: 'migrating' matches 'migrate' via stemming");
  const tri = db.prepare("SELECT rowid FROM graph_nodes_tri WHERE graph_nodes_tri MATCH ?").all('"BE DRIFT"').length;
  check(tri === 1, "trigram FTS: case-insensitive substring over title || ' ' || body");
  const sim = db.prepare("SELECT count(*) c FROM graph_nodes WHERE similarity(lower(title), lower(?)) >= 0.3").get("pelican migration").c;
  check(sim === 1, "similarity() usable in queries");

  // Elements.
  const bumpSeq = (b) => db.prepare("UPDATE whiteboard_seq SET seq=seq+1 WHERE board_id=? RETURNING seq").get(b).seq;
  const insertEl = (b, el, kind, seq) =>
    run("INSERT INTO whiteboard_elements(board_id,element_id,version,version_nonce,\"index\",data,author_kind,author_id,last_editor_kind,last_editor_id,seq) VALUES(?,?,1,7,'a0','{}',?,?,?,?,?)", b, el, kind, U, kind, U, seq);
  expectErr("agent cannot write a human board", "CB403:agents cannot write human boards", () => insertEl(HB, "e0", "agent", bumpSeq(HB)));
  insertEl(HB, "e1", "human", bumpSeq(HB));
  expectErr("element seq must be the advanced board seq", "CB500:", () => insertEl(HB, "e2", "human", 99));
  expectErr("element version must increase", "CB409:element version must increase", () =>
    run("UPDATE whiteboard_elements SET version=1, seq=? WHERE board_id=? AND element_id='e1'", bumpSeq(HB), HB));
  insertEl(AB, "h1", "human", bumpSeq(AB));
  expectErr("agent cannot modify a human-created element", "CB403:agents cannot modify", () =>
    run("UPDATE whiteboard_elements SET version=2, last_editor_kind='agent', seq=? WHERE board_id=? AND element_id='h1'", bumpSeq(AB), AB));
  expectErr("element data limit 262144 bytes", "CB400:too_large", () =>
    run("INSERT INTO whiteboard_elements(board_id,element_id,version,version_nonce,data,author_kind,author_id,last_editor_kind,last_editor_id,seq) VALUES(?,?,1,7,?,'human',?,'human',?,?)", AB, "big", JSON.stringify("x".repeat(262144)), U, U, bumpSeq(AB)));
  check(db.prepare("SELECT count(*) c FROM whiteboard_element_log").get().c === 2, "element log trigger writes one row per accepted write");

  // Files and quota.
  const file = (b, hash, size, kind = "human") =>
    run("INSERT INTO whiteboard_files(board_id,sha256,mime,byte_size,data,created_by,author_kind) VALUES(?,?,'image/png',?,?,?,?)", b, hash, size, new Uint8Array(size), U, kind);
  const h = (c) => c.repeat(64);
  expectErr("sha256 must be lowercase hex", "CHECK constraint failed", () => file(HB, h("Z"), 1));
  expectErr("agent cannot upload to a human board", "CB403:", () => file(HB, h("a"), 1, "agent"));
  for (let i = 0; i < 10; i++) file(AB, i.toString(16).repeat(64), 5242880);
  expectErr("50 MB project quota", "CB413:project upload quota exceeded", () => file(AB, h("b"), 1));

  // Journal.
  const J = "019a0000-0000-7000-8000-000000000007";
  run("INSERT INTO journal_entries(id,project_id,journal,author_kind,author_id,kind,title,tags) VALUES(?,?,'human','human',?,'plan','Ship it','[\"a\"]')", J, P, U);
  expectErr("journal tags are 1..40 characters", "CB400:invalid journal tags", () => run("UPDATE journal_entries SET tags=? WHERE id=?", JSON.stringify(["x".repeat(41)]), J));
  expectErr("journal: humans never write the AI journal", "CHECK constraint failed", () =>
    run("INSERT INTO journal_entries(id,project_id,journal,author_kind,author_id,kind,title) VALUES('j2',?,'ai','human',?,'note','t')", P, U));
  expectErr("journal kind is immutable", "CB409:", () => run("UPDATE journal_entries SET kind='did' WHERE id=?", J));

  // Tokens.
  run("INSERT INTO agent_clients(id,user_id,label) VALUES('c',?,'cli')", U);
  expectErr("grant scopes are a subset of the five scopes", "CB400:invalid scopes", () =>
    run("INSERT INTO agent_grants(id,client_id,project_id,user_id,scopes) VALUES('g0','c',?,?,'[\"graph:admin\"]')", P, U));
  expectErr("grant scopes have no duplicates", "CB400:invalid scopes", () =>
    run("INSERT INTO agent_grants(id,client_id,project_id,user_id,scopes) VALUES('g0','c',?,?,'[\"graph:read\",\"graph:read\"]')", P, U));
  run("INSERT INTO agent_grants(id,client_id,project_id,user_id,scopes) VALUES('g1','c',?,?,'[\"graph:read\",\"board:write\"]')", P, U);
  run("INSERT INTO access_tokens(id,grant_id,token_hash,expires_at) VALUES('t1','g1',?,?)", h("0"), ts);

  // Archive: every guarded insert fails with CB451.
  run("UPDATE projects SET archived_at=?, archived_visibility=visibility, visibility='private' WHERE id=?", ts, P);
  expectErr("archived project: contribution insert", "CB451:PROJECT_ARCHIVED", () =>
    run("INSERT INTO graph_contributions(project_id,id,actor_id,digest,receipt,graph_revision) VALUES(?,'c2',?,'d','{}',2)", P, U));
  expectErr("archived project: element write", "CB451:", () => insertEl(AB, "z", "human", bumpSeq(AB)));
  expectErr("archived project: journal write", "CB451:", () => run("UPDATE journal_entries SET title='x' WHERE id=?", J));
  expectErr("archived project: token issue", "CB451:", () =>
    run("INSERT INTO access_tokens(id,grant_id,token_hash,expires_at) VALUES('t2','g1',?,?)", h("1"), ts));
  expectErr("archived project: publish mark", "CB451:", () =>
    run("INSERT INTO graph_node_public(project_id,node_id,set_by_kind,set_by,graph_revision) VALUES(?,?,'human',?,2)", P, N1, U));
  run("UPDATE access_tokens SET revoked_at=? WHERE id='t1'", ts);
  check(true, "archived project: token revoke still allowed");

  // Delete project (translation.md 3.4): guard row, children in order, tombstone, guard row removed.
  db.exec("BEGIN IMMEDIATE");
  run("INSERT INTO project_delete_guard(project_id) VALUES(?)", P);
  const boards = "(SELECT id FROM whiteboards WHERE project_id=?)";
  for (const sql of [
    "DELETE FROM journal_entries WHERE project_id=?",
    `DELETE FROM whiteboard_element_log WHERE board_id IN ${boards}`,
    `DELETE FROM whiteboard_files WHERE board_id IN ${boards}`,
    `DELETE FROM whiteboard_elements WHERE board_id IN ${boards}`,
    `DELETE FROM whiteboard_seq WHERE board_id IN ${boards}`,
    "DELETE FROM whiteboards WHERE project_id=?",
    "DELETE FROM graph_node_provenance WHERE project_id=?",
    "DELETE FROM graph_edge_provenance WHERE project_id=?",
    "DELETE FROM graph_identities WHERE project_id=?",
    "DELETE FROM graph_edges WHERE project_id=?",
    "DELETE FROM graph_nodes WHERE project_id=?",
    "DELETE FROM graph_edge_heads WHERE project_id=?",
    "DELETE FROM graph_node_heads WHERE project_id=?",
    "DELETE FROM graph_contributions WHERE project_id=?",
    "DELETE FROM graph_sequences WHERE project_id=?",
    "DELETE FROM access_tokens WHERE grant_id IN (SELECT id FROM agent_grants WHERE project_id=?)",
  ])
    run(sql, P);
  const clients = db.prepare("SELECT DISTINCT client_id c FROM agent_grants WHERE project_id=?").all(P).map((r) => r.c);
  run("DELETE FROM agent_grants WHERE project_id=?", P);
  for (const c of clients) run("DELETE FROM agent_clients WHERE id=? AND NOT EXISTS (SELECT 1 FROM agent_grants WHERE client_id=?)", c, c);
  run("DELETE FROM project_members WHERE project_id=?", P);
  run("DELETE FROM projects WHERE id=?", P);
  run("INSERT INTO project_lifecycle_events(id,project_id,project_name,action,actor_id) VALUES('ev',?,'Demo','delete',?)", P, U);
  run("DELETE FROM project_delete_guard WHERE project_id=?", P);
  db.exec("COMMIT");
  const left = db.prepare("SELECT (SELECT count(*) FROM graph_nodes)+(SELECT count(*) FROM whiteboards)+(SELECT count(*) FROM agent_clients)+(SELECT count(*) FROM graph_nodes_fts) c").get().c;
  check(left === 0 && db.prepare("PRAGMA foreign_key_check").all().length === 0, "delete_project removes every child row, FTS rows and orphaned clients");
  expectErr("lifecycle events are never deletable", "CB500:", () => run("DELETE FROM project_lifecycle_events"));
  check(db.prepare("PRAGMA integrity_check").get().integrity_check === "ok", "integrity_check ok");
}

// ── 4. Similarity oracle: the 1a Postgres pairs ──
{
  const fx = JSON.parse(readFileSync(path.join(specs, "fixtures", "similarity", "pairs.json"), "utf8"));
  let worst = 0;
  let trigramMismatch = 0;
  let normMismatch = 0;
  for (const p of fx.pairs) {
    worst = Math.max(worst, Math.abs(similarity(p.a, p.b) - p.similarity));
    const same = (mine, theirs) => mine.size === theirs.length && theirs.every((t) => mine.has(t));
    if (!same(trigrams(p.a), p.trigrams_a) || !same(trigrams(p.b), p.trigrams_b)) trigramMismatch++;
    if (normTitle(p.raw_a) !== p.a || normTitle(p.raw_b) !== p.b) normMismatch++;
  }
  check(worst <= 1e-6, `similarity matches all ${String(fx.pairs.length)} pg pairs within 1e-6`, `max |diff| = ${String(worst)}`);
  check(trigramMismatch === 0, "trigram sets equal show_trgm() for every pair", String(trigramMismatch));
  check(normMismatch === 0, "norm_title(raw) equals the fixture's normalised title", String(normMismatch));
}

// ── 5. Measured comparison (search.md section 7) ──
if (bench) {
  const WORDS =
    "graph node edge board token journal project search index trigram stemming contribution revision decision requirement task plan risk milestone handoff status update owner agent human whiteboard element sequence cursor keyset similarity duplicate conflict archive restore delete visibility publish document page citation layer namespace client key provenance repository module file symbol dependency config question source claim hypothesis idea migration schema sqlite postgres rust server session cookie csrf origin websocket presence snapshot delta ack reject quota limit".split(" ");
  let seed = 42;
  const rnd = () => (seed = (seed * 1103515245 + 12345) % 2147483648) / 2147483648;
  const pick = (n) => Array.from({ length: n }, () => WORDS[Math.floor(rnd() * WORDS.length)]).join(" ");
  const measure = (withTri, n = 5000) => {
    seed = 42;
    const db = new DatabaseSync(":memory:");
    db.function("similarity", { deterministic: true }, (a, b) => similarity(String(a ?? ""), String(b ?? "")));
    db.exec(withTri ? schema : schema.replace(/CREATE VIRTUAL TABLE graph_nodes_tri[\s\S]*?\);/, "").replace(/\s*INSERT INTO graph_nodes_tri[^;]*;/, "").replace(/\s*DELETE FROM graph_nodes_tri[^;]*;/, ""));
    const P = "019a0000-0000-7000-8000-0000000000aa";
    db.exec(`INSERT INTO projects(id,title,visibility,owner_id) VALUES('${P}','Bench','private','u')`);
    const ins = db.prepare("INSERT INTO graph_nodes(project_id,id,revision,type,title,body,aliases,namespace,properties,derivation,lifecycle,created_by,contribution_id,graph_revision) VALUES(?,?,1,'task',?,?,'[]','default','{}','extracted','active','u','c',1)");
    const head = db.prepare("INSERT INTO graph_node_heads(project_id,id,revision) VALUES(?,?,1)");
    const t0 = performance.now();
    db.exec("BEGIN");
    for (let i = 0; i < n; i++) {
      const id = `019a0000-0000-7000-8000-${i.toString().padStart(12, "0")}`;
      ins.run(P, id, pick(6), pick(60));
      head.run(P, id);
    }
    db.exec(`INSERT INTO graph_contributions(project_id,id,actor_id,digest,receipt,graph_revision) VALUES('${P}','c','u','d','{}',1)`);
    db.exec("COMMIT");
    const insertMs = performance.now() - t0;
    const size = db.prepare("SELECT page_count*page_size b FROM pragma_page_count(), pragma_page_size()").get().b;
    const heads = `FROM graph_node_heads h JOIN graph_nodes n ON n.project_id=h.project_id AND n.id=h.id AND n.revision=h.revision WHERE h.project_id='${P}'`;
    const q = {
      fts: [`SELECT n.id FROM graph_nodes_fts f JOIN graph_nodes n ON n.row_id=f.rowid JOIN graph_node_heads h ON h.project_id=n.project_id AND h.id=n.id AND h.revision=n.revision WHERE graph_nodes_fts MATCH ? AND n.project_id='${P}'`, "trigram AND stemming"],
      instr: [`SELECT n.id ${heads} AND instr(lower(n.title||' '||n.body), lower(?))>0`, "gram st"],
      tri: [`SELECT n.id FROM graph_nodes_tri t JOIN graph_nodes n ON n.row_id=t.rowid JOIN graph_node_heads h ON h.project_id=n.project_id AND h.id=n.id AND h.revision=n.revision WHERE graph_nodes_tri MATCH '"gram st"' AND n.project_id='${P}' AND instr(lower(n.title||' '||n.body), lower(?))>0`, "gram st"],
      similarity: [`SELECT n.id ${heads} AND similarity(lower(n.title), lower(?))>=0.3`, "trigram stemming search"],
      strictTier: [`SELECT n.id, bm25(graph_nodes_fts) s FROM graph_nodes_fts f JOIN graph_nodes n ON n.row_id=f.rowid WHERE graph_nodes_fts MATCH ? AND n.project_id='${P}' UNION SELECT n.id, 0 ${heads} AND (similarity(lower(n.title), lower('trigram stemming'))>=0.3 OR instr(lower(n.title||' '||n.body), 'trigram stemming')>0)`, "trigram AND stemming"],
    };
    const out = { n, insertMs: Math.round(insertMs), dbBytes: size };
    for (const [name, [sql, arg]] of Object.entries(q)) {
      if (name === "tri" && !withTri) continue;
      const st = db.prepare(sql);
      const times = [];
      let rows = 0;
      for (let i = 0; i < 15; i++) {
        const s = performance.now();
        rows = st.all(arg).length;
        times.push(performance.now() - s);
      }
      times.sort((a, b) => a - b);
      out[name] = `${times[7].toFixed(2)} ms (${String(rows)} rows)`;
    }
    return out;
  };
  console.log("bench two-FTS-table (porter + trigram):", JSON.stringify(measure(true)));
  console.log("bench porter only + scans           :", JSON.stringify(measure(false)));
}

console.log(failures ? `\n${String(failures)} check(s) failed` : "\nall checks passed");
process.exit(failures ? 1 : 0);
