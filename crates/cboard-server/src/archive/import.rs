//! Reading a file that somebody else made. It is unpacked into a temporary folder and checked
//! first, with names made here; then it is stored as a project that nobody can see until all of it
//! is there (`cboard_storage::staged`).

use super::*;
use crate::mcp::transport::LOCAL_MCP_AGENT_ID;
use cboard_core::{graph::documents::is_uuid_shape, seams::IdGen, time::Timestamp};
use cboard_storage::{staged::Staged, Db};
use cboard_sync::{
    scene::{only_scene_roots, portable, prepare_doc, project},
    scene_store::{insert_link, insert_row},
};
use loro::{ExportMode, LoroDoc, LoroValue};
use rusqlite::{types::Value as Sql, Connection};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet},
    fs::File,
    io::{BufRead, BufReader, BufWriter, Read, Seek, SeekFrom, Write},
    panic::{catch_unwind, AssertUnwindSafe},
    path::Path,
};
use zip::{result::ZipError, ZipArchive};

const MAX_DIRECTORY: u64 = 64 << 20;
const MAX_MANIFEST: u64 = 64 << 10;

/// The project an import made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Imported {
    pub id: String,
    pub title: String,
}

type Result<T, E = ArchiveError> = std::result::Result<T, E>;
type Row = Map<String, Value>;

fn refused(why: impl Into<String>) -> ArchiveError {
    ArchiveError::Refused(why.into())
}

fn damaged(what: impl std::fmt::Display) -> ArchiveError {
    refused(format!("the file is damaged: {what}"))
}

/// Imports `file` as a new private project of `importer`. A project id that is already here gets
/// a new one; nothing is merged or replaced.
pub fn import_project(
    db: &Db,
    ids: &dyn IdGen,
    importer: &str,
    mut file: impl Read + Seek,
) -> Result<Imported> {
    check_directory(&mut file)?;
    let mut zip = ZipArchive::new(file).map_err(|_| not_a_project())?;
    let (old_id, title) = manifest(&mut zip)?;
    let temp = tempfile::tempdir()?;
    unpack_tables(&mut zip, temp.path())?;
    let assets = unpack_assets(&mut zip, temp.path())?;
    let scene = read_scene(&mut zip)?;
    drop(zip);
    store(
        db,
        ids,
        importer,
        temp.path(),
        &assets,
        scene,
        old_id,
        title,
    )
}

fn not_a_project() -> ArchiveError {
    refused("this is not a cboard project file")
}

/// The zip reader holds the whole directory in memory, so its size is checked before.
fn check_directory(file: &mut (impl Read + Seek)) -> Result<()> {
    let size = file.seek(SeekFrom::End(0))?;
    if size > MAX_FILE {
        return Err(refused("the file is too large"));
    }
    let tail = size.min(22 + 0xffff + 20 + 56);
    file.seek(SeekFrom::Start(size - tail))?;
    let mut bytes = Vec::new();
    file.take(tail).read_to_end(&mut bytes)?;
    file.seek(SeekFrom::Start(0))?;
    let le = |at: usize, len: usize| {
        bytes.get(at..at + len).map(|b| {
            b.iter()
                .rev()
                .fold(0u64, |n, byte| (n << 8) | u64::from(*byte))
        })
    };
    let mut found = false;
    // Every end record is checked: the reader may take any of them.
    for at in 0..bytes.len().saturating_sub(3) {
        let limits = match &bytes[at..at + 4] {
            b"PK\x05\x06" => (le(at + 10, 2), le(at + 12, 4), 0xffff, 0xffff_ffff),
            b"PK\x06\x06" => (le(at + 32, 8), le(at + 40, 8), u64::MAX, u64::MAX),
            _ => continue,
        };
        let (Some(count), Some(length), no_count, no_length) = limits else {
            continue;
        };
        found = true;
        if (count != no_count && count > MAX_ENTRIES)
            || (length != no_length && length > MAX_DIRECTORY)
        {
            return Err(refused("the file has too many entries"));
        }
    }
    if found {
        Ok(())
    } else {
        Err(not_a_project())
    }
}

/// Copies at most `limit` bytes of an entry, counted as they are unpacked: what the zip says about
/// a size is not believed.
fn copy_entry<R: Read + Seek>(
    zip: &mut ZipArchive<R>,
    name: &str,
    limit: u64,
    out: &mut impl Write,
) -> Result<Option<u64>> {
    let entry = match zip.by_name(name) {
        Ok(entry) => entry,
        Err(ZipError::FileNotFound) => return Ok(None),
        Err(e) => return Err(damaged(e)),
    };
    let mut entry = entry.take(limit.saturating_add(1));
    let mut buffer = vec![0; 64 << 10];
    let mut total = 0u64;
    loop {
        let n = entry.read(&mut buffer).map_err(damaged)?;
        if n == 0 {
            return Ok(Some(total));
        }
        total += n as u64;
        if total > limit {
            return Err(refused(format!("{name} is too large")));
        }
        out.write_all(&buffer[..n])?;
    }
}

fn manifest<R: Read + Seek>(zip: &mut ZipArchive<R>) -> Result<(String, String)> {
    let mut bytes = Vec::new();
    copy_entry(zip, MANIFEST, MAX_MANIFEST, &mut bytes)?.ok_or_else(not_a_project)?;
    let manifest: Value = serde_json::from_slice(&bytes).map_err(|_| not_a_project())?;
    if manifest["format"] != FORMAT {
        return Err(not_a_project());
    }
    match manifest["version"].as_i64() {
        Some(VERSION) => {}
        Some(v) if v > VERSION => return Err(ArchiveError::NewerVersion),
        _ => return Err(not_a_project()),
    }
    let id = manifest["project"]["id"].as_str().unwrap_or_default();
    let title = manifest["project"]["title"].as_str().unwrap_or_default();
    let title = title.trim();
    if !is_uuid_shape(id) || !(1..=200).contains(&title.encode_utf16().count()) {
        return Err(damaged("the project has no valid id or title"));
    }
    Ok((id.to_ascii_lowercase(), title.to_owned()))
}

fn temp_name(table: &Table) -> String {
    format!("{}.jsonl", table.table)
}

/// Reads lines of at most `MAX_LINE` bytes, each a JSON object.
fn for_each_row(path: &Path, mut f: impl FnMut(Row) -> Result<()>) -> Result<()> {
    let mut reader = BufReader::new(File::open(path)?);
    let mut line = Vec::new();
    loop {
        line.clear();
        if (&mut reader)
            .take(MAX_LINE + 1)
            .read_until(b'\n', &mut line)?
            == 0
        {
            return Ok(());
        }
        if line.len() as u64 > MAX_LINE {
            return Err(refused("a line in the file is too long"));
        }
        // serde_json refuses more than 128 levels of nesting.
        f(serde_json::from_slice(&line).map_err(damaged)?)?;
    }
}

fn unpack_tables<R: Read + Seek>(zip: &mut ZipArchive<R>, temp: &Path) -> Result<()> {
    let mut left = MAX_TEXT;
    for table in TABLES {
        let path = temp.join(temp_name(table));
        let mut out = BufWriter::new(File::create(&path)?);
        let (most_rows, most_text) = limits(table);
        left -= copy_entry(zip, table.file, left.min(most_text), &mut out)?.unwrap_or(0);
        out.flush()?;
        drop(out);
        let mut rows = 0;
        for_each_row(&path, |_| {
            rows += 1;
            if rows > most_rows {
                return Err(refused(format!("{} has too many rows", table.file)));
            }
            Ok(())
        })?;
    }
    Ok(())
}

fn str_of<'a>(row: &'a Row, column: &str) -> &'a str {
    row.get(column).and_then(Value::as_str).unwrap_or_default()
}

fn is_sha256(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Whether the file starts as its type does. Not the rules of uploads: files of shared projects
/// are stored without them, and what shows a picture checks it first.
fn content_is(mime: &str, data: &[u8]) -> bool {
    match mime {
        "image/png" => data.starts_with(b"\x89PNG\r\n\x1a\n"),
        "image/jpeg" => data.starts_with(b"\xff\xd8\xff"),
        "image/webp" => data.starts_with(b"RIFF") && data.get(8..12) == Some(b"WEBP"),
        "image/gif" => data.starts_with(b"GIF8"),
        "image/svg+xml" => std::str::from_utf8(data)
            .is_ok_and(|s| s.trim_start().starts_with('<') && s.contains("<svg")),
        "application/pdf" => data.starts_with(b"%PDF-"),
        "font/woff2" => data.starts_with(b"wOF2"),
        "font/woff" => data.starts_with(b"wOFF"),
        "font/ttf" => data.starts_with(&[0, 1, 0, 0]) || data.starts_with(b"true"),
        "font/otf" => data.starts_with(b"OTTO"),
        _ => false,
    }
}

/// Puts each listed file into `temp` under its hash, once its bytes have that hash.
fn unpack_assets<R: Read + Seek>(zip: &mut ZipArchive<R>, temp: &Path) -> Result<HashSet<String>> {
    let mut listed = HashMap::new();
    for table in [&ASSETS, &BOARD_FILES] {
        for_each_row(&temp.join(temp_name(table)), |row| {
            let (sha256, mime) = (str_of(&row, "sha256"), str_of(&row, "mime"));
            if !is_sha256(sha256) {
                return Err(damaged("a file has no valid hash"));
            }
            let (mime, _) = MIMES
                .into_iter()
                .find(|(known, _)| *known == mime)
                .ok_or_else(|| refused("a file in it has a type that is not allowed"))?;
            if !listed.contains_key(sha256) {
                let size = row.get("byte_size").and_then(Value::as_u64);
                listed.insert(sha256.to_owned(), (mime, size));
            }
            if listed.len() as u64 > MAX_ENTRIES {
                return Err(refused("the file has too many entries"));
            }
            Ok(())
        })?;
    }
    let mut done = HashSet::new();
    let mut left = MAX_ASSETS;
    for (sha256, (mime, size)) in listed {
        let name = asset_name(&sha256, mime).ok_or_else(|| internal("unknown file type"))?;
        let mut data = Vec::new();
        let length = copy_entry(zip, &name, MAX_ASSET.min(left), &mut data)?
            .ok_or_else(|| damaged(format!("{name} is missing")))?;
        left -= length;
        if size != Some(length) || format!("{:x}", Sha256::digest(&data)) != sha256 {
            return Err(damaged(format!("{name} does not match its hash")));
        }
        if !content_is(mime, &data) {
            return Err(refused(format!("{name} is not a valid {mime} file")));
        }
        std::fs::write(temp.join(&sha256), &data)?;
        done.insert(sha256);
    }
    Ok(done)
}

/// Loro and the walks over its values recurse, and a file can nest deeply.
pub(super) fn on_deep_stack<T: Send>(work: impl FnOnce() -> Result<T> + Send) -> Result<T> {
    std::thread::scope(|scope| {
        std::thread::Builder::new()
            .stack_size(64 << 20)
            .spawn_scoped(scope, move || {
                catch_unwind(AssertUnwindSafe(work))
                    .unwrap_or_else(|_| Err(damaged("the scene cannot be read")))
            })?
            .join()
            .unwrap_or_else(|_| Err(damaged("the scene cannot be read")))
    })
}

fn too_deep(value: &LoroValue, left: usize) -> bool {
    match value {
        LoroValue::List(list) => left == 0 || list.iter().any(|v| too_deep(v, left - 1)),
        LoroValue::Map(map) => left == 0 || map.values().any(|v| too_deep(v, left - 1)),
        _ => false,
    }
}

pub(super) fn check_scene(doc: &LoroDoc) -> Result<()> {
    if !only_scene_roots(doc) {
        return Err(refused("the scene holds something that is not a scene"));
    }
    let tree = doc.get_tree(cboard_sync::scene::SCENE_TREE);
    let mut metas = Vec::new();
    for id in tree.nodes() {
        metas.push(tree.get_meta(id).map_err(damaged)?.get_deep_value());
    }
    metas.push(doc.get_map(cboard_sync::scene::TOKENS).get_deep_value());
    if metas.iter().any(|v| too_deep(v, MAX_VALUE_DEPTH)) {
        return Err(refused("the scene is nested too deeply"));
    }
    if project(doc).0.iter().any(|row| row.depth > MAX_TREE_DEPTH) {
        return Err(refused("the scene is nested too deeply"));
    }
    Ok(())
}

fn read_scene<R: Read + Seek>(zip: &mut ZipArchive<R>) -> Result<Option<LoroDoc>> {
    let mut bytes = Vec::new();
    if copy_entry(zip, SCENE, MAX_SCENE, &mut bytes)?.is_none() {
        return Ok(None);
    }
    on_deep_stack(move || {
        let doc = LoroDoc::new();
        prepare_doc(&doc);
        let status = doc
            .import(&bytes)
            .map_err(|_| damaged("the scene cannot be read"))?;
        // A shallow document cannot be shared later.
        if status.pending.is_some() || doc.is_shallow() {
            return Err(damaged("the scene is not whole"));
        }
        check_scene(&doc)?;
        Ok(Some(doc))
    })
}

/// New ids for the ids of the file that this database already has.
struct Ids {
    project: String,
    /// Old to new, only of those that change.
    changed: HashMap<String, String>,
    boards: HashSet<String>,
}

fn exists(conn: &Connection, sql: &str, id: &str) -> Result<bool> {
    Ok(conn.query_row(&format!("SELECT EXISTS ({sql})"), [id], |r| r.get(0))?)
}

fn plan(db: &Db, ids: &dyn IdGen, temp: &Path, old_project: String) -> Result<Ids> {
    let conn = db.reader()?;
    let mut changed = HashMap::new();
    let mut claim = |id: &str, taken: bool| -> String {
        if taken {
            let new = ids.new_id().to_string();
            changed.insert(id.to_owned(), new.clone());
            return new;
        }
        id.to_owned()
    };
    let taken = exists(&conn, "SELECT 1 FROM projects WHERE id = ?1", &old_project)?;
    let project = claim(&old_project, taken);
    let mut boards = HashSet::new();
    for (table, sql) in [
        (&BOARDS, "SELECT 1 FROM whiteboards WHERE id = ?1"),
        (&JOURNAL, "SELECT 1 FROM journal_entries WHERE id = ?1"),
        (
            &EVENTS,
            "SELECT 1 FROM project_lifecycle_events WHERE id = ?1",
        ),
    ] {
        for_each_row(&temp.join(temp_name(table)), |row| {
            let id = str_of(&row, "id");
            if !is_uuid_shape(id) {
                return Err(damaged(format!(
                    "{} has a row without a valid id",
                    table.file
                )));
            }
            // A project that was deleted left its events, and it is back with its id: they are the
            // same events.
            let same = std::ptr::eq(table, &EVENTS) && is_event_of(&conn, id, &project)?;
            let new = claim(id, !same && exists(&conn, sql, id)?);
            if std::ptr::eq(table, &BOARDS) {
                boards.insert(new);
            }
            Ok(())
        })?;
    }
    Ok(Ids {
        project,
        changed,
        boards,
    })
}

fn is_event_of(conn: &Connection, id: &str, project: &str) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM project_lifecycle_events WHERE id = ?1 AND project_id = ?2)",
        [id, project],
        |r| r.get(0),
    )?)
}

/// The stored value of a string in the scene under `key`.
fn scene_value(key: &str, value: &str, importer: &str, ids: &Ids) -> Option<String> {
    let changed = |id: &str| ids.changed.get(id).cloned();
    match key {
        "author_id" => (value == OWNER).then(|| importer.to_owned()),
        "legacy_id" => {
            let (kind, rest) = value.split_once(':')?;
            let (id, tail) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
            changed(id).map(|new| format!("{kind}:{new}{tail}"))
        }
        _ => changed(value),
    }
}

/// The scene as it is stored. Kept as bytes, so the document takes no memory while files are
/// written.
fn rewrite_scene(doc: LoroDoc, importer: &str, ids: &Ids) -> Result<Vec<u8>> {
    on_deep_stack(move || {
        let rewrite = |key: &str, value: &str| scene_value(key, value, importer, ids);
        let doc = portable::with_values(&doc, &rewrite).map_err(damaged)?;
        doc.export(ExportMode::Snapshot).map_err(internal)
    })
}

#[allow(clippy::too_many_arguments)]
fn store(
    db: &Db,
    ids: &dyn IdGen,
    importer: &str,
    temp: &Path,
    assets: &HashSet<String>,
    scene: Option<LoroDoc>,
    old_project: String,
    title: String,
) -> Result<Imported> {
    let mut staged = Staged::new(db)?;
    let new_ids = plan(db, ids, temp, old_project)?;
    let scene = scene
        .map(|doc| rewrite_scene(doc, importer, &new_ids))
        .transpose()?;
    let peer = (Sha256::digest(ids.new_id().to_string())[..8])
        .iter()
        .fold(0i64, |n, b| (n << 8) | i64::from(*b))
        .saturating_abs()
        .max(2);
    staged
        .start(&new_ids.project, &title, importer)
        .map_err(|e| match e {
            DbError::Coded {
                code: DbCode::Conflict,
                ..
            } => ArchiveError::TooManyProjects,
            e => e.into(),
        })?;
    let mut links = Vec::new();
    if let Some(scene) = scene {
        staged.write(|conn| {
            conn.execute(
                "INSERT INTO project_crdt_state(project_id, snapshot, peer_id) VALUES (?1, ?2, ?3)",
                rusqlite::params![new_ids.project, scene, peer],
            )
        })?;
        staged.commit()?;
        let doc = LoroDoc::new();
        prepare_doc(&doc);
        doc.import(&scene).map_err(internal)?;
        drop(scene);
        let (rows, found) = project(&doc);
        drop(doc);
        for row in &rows {
            staged.write(|conn| insert_row(conn, &new_ids.project, row).map_err(internal))?;
        }
        links = found;
    }
    for table in TABLES {
        insert_table(&mut staged, table, temp, importer, &new_ids, assets)?;
    }
    for link in &links {
        staged.write(|conn| insert_link(conn, &new_ids.project, link).map_err(internal))?;
    }
    // Events outlive a project, so they are written when it is certain that there is one.
    staged.publish(|conn| {
        for_each_row(&temp.join(temp_name(&EVENTS)), |row| {
            if is_event_of(conn, str_of(&row, "id"), &new_ids.project)? {
                return Ok(());
            }
            insert_table_row(conn, &EVENTS, &row, importer, &new_ids, None)
        })
    })?;
    Ok(Imported {
        id: new_ids.project,
        title,
    })
}

/// A rule of the database that the file breaks is the file's fault; anything else is not.
pub(super) fn database(e: rusqlite::Error) -> ArchiveError {
    use rusqlite::ErrorCode::{ConstraintViolation, TooBig};
    match &e {
        rusqlite::Error::SqliteFailure(f, _) if matches!(f.code, ConstraintViolation | TooBig) => {
            damaged(e)
        }
        rusqlite::Error::SqliteFailure(_, Some(m))
            if DbCode::parse_message(m).is_some_and(|(code, _)| code != DbCode::Internal) =>
        {
            damaged(e)
        }
        _ => internal(e),
    }
}

fn sql_value(table: &Table, row: &Row, name: &str, kind: Kind, ids: &Ids) -> Result<Sql> {
    let wrong = || damaged(format!("{} has a wrong {name}", table.file));
    let value = row.get(name).unwrap_or(&Value::Null);
    Ok(match (kind, value) {
        (_, Value::Null) => Sql::Null,
        (Kind::Int, v) => Sql::Integer(v.as_i64().ok_or_else(wrong)?),
        (Kind::Json, v) => {
            let mut v = v.clone();
            replace_strings(&mut v, &ids.changed);
            Sql::Text(v.to_string())
        }
        (Kind::Time, Value::String(s)) => {
            Timestamp::parse_lenient(s).ok_or_else(wrong)?;
            Sql::Text(s.clone())
        }
        (Kind::Text, Value::String(s)) => Sql::Text(s.clone()),
        _ => return Err(wrong()),
    })
}

fn insert_table(
    staged: &mut Staged,
    table: &'static Table,
    temp: &Path,
    importer: &str,
    ids: &Ids,
    assets: &HashSet<String>,
) -> Result<()> {
    if std::ptr::eq(table, &EVENTS) {
        return Ok(());
    }
    let holds_files = std::ptr::eq(table, &ASSETS) || std::ptr::eq(table, &BOARD_FILES);
    for_each_row(&temp.join(temp_name(table)), |row| {
        let mut data = None;
        if holds_files {
            let sha256 = str_of(&row, "sha256");
            if !assets.contains(sha256) {
                return Err(damaged("a file is missing"));
            }
            // Others can write while it is read.
            staged.commit()?;
            data = Some(std::fs::read(temp.join(sha256))?);
        }
        staged.write(|conn| insert_table_row(conn, table, &row, importer, ids, data))
    })
}

fn insert_table_row(
    conn: &Connection,
    table: &'static Table,
    row: &Row,
    importer: &str,
    ids: &Ids,
    data: Option<Vec<u8>>,
) -> Result<()> {
    let mut names = Vec::new();
    let mut values = Vec::new();
    for (name, kind) in table.columns {
        // A column that the file leaves out takes the database's default.
        if !row.contains_key(*name) {
            continue;
        }
        let mut value = sql_value(table, row, name, *kind, ids)?;
        // Only the ids that are new for this database are replaced. The `id` of other tables may
        // look the same and mean something else.
        let own_id = [&BOARDS, &JOURNAL, &EVENTS]
            .iter()
            .any(|t| std::ptr::eq(table, *t));
        if *name == "board_id" || (*name == "id" && own_id) {
            if let Sql::Text(id) = &value {
                if let Some(new) = ids.changed.get(id) {
                    value = Sql::Text(new.clone());
                }
            }
        }
        // A board of another project must not get rows from this file.
        if *name == "board_id" && !matches!(&value, Sql::Text(id) if ids.boards.contains(id)) {
            return Err(damaged(format!(
                "{} names a board that is not in it",
                table.file
            )));
        }
        names.push(*name);
        values.push(value);
    }
    for actor in table.actors {
        names.push(actor);
        let actor = match str_of(row, actor) {
            AGENT => LOCAL_MCP_AGENT_ID,
            _ => importer,
        };
        values.push(Sql::Text(actor.to_owned()));
    }
    if let Some(data) = data {
        names.push("data");
        values.push(Sql::Blob(data));
    }
    // These tables have no project column.
    if !matches!(table.table, "whiteboard_elements" | "whiteboard_files") {
        names.push("project_id");
        values.push(Sql::Text(ids.project.clone()));
    }
    if std::ptr::eq(table, &ELEMENTS) {
        return insert_element(conn, &names, values);
    }
    insert(conn, table.table, &names, values)
}

fn insert(conn: &Connection, table: &str, names: &[&str], values: Vec<Sql>) -> Result<()> {
    let columns: Vec<String> = names.iter().map(|n| format!("\"{n}\"")).collect();
    let slots = vec!["?"; names.len()].join(",");
    let run = || {
        let mut st = conn.prepare_cached(&format!(
            "INSERT INTO {table}({}) VALUES ({slots})",
            columns.join(",")
        ))?;
        // SQLite has its own copy of a bound value, so a file is not held twice while it is stored.
        for (i, value) in values.into_iter().enumerate() {
            st.raw_bind_parameter(i + 1, value)?;
        }
        st.raw_execute()
    };
    run().map_err(database)?;
    Ok(())
}

/// The triggers take a new element from its author only, with the board's next number.
fn insert_element(conn: &Connection, names: &[&str], mut values: Vec<Sql>) -> Result<()> {
    let at = |name: &str| names.iter().position(|n| *n == name);
    let (
        Some(board),
        Some(element),
        Some(version),
        Some(author),
        Some(editor),
        Some(author_id),
        Some(editor_id),
    ) = (
        at("board_id"),
        at("element_id"),
        at("version"),
        at("author_kind"),
        at("last_editor_kind"),
        at("author_id"),
        at("last_editor_id"),
    )
    else {
        return Err(damaged("an element lacks a column"));
    };
    let board_id = values[board].clone();
    let element_id = values[element].clone();
    let next = || -> Result<i64> {
        conn.query_row(
            "UPDATE whiteboard_seq SET seq = seq + 1 WHERE board_id = ?1 RETURNING seq",
            [&board_id],
            |r| r.get(0),
        )
        .map_err(database)
    };
    let edited = values[author] != values[editor] || values[author_id] != values[editor_id];
    let Sql::Integer(stored_version) = values[version] else {
        return Err(damaged("an element has no version"));
    };
    let last_editor = (values[editor].clone(), values[editor_id].clone());
    if edited {
        values[editor] = values[author].clone();
        values[editor_id] = values[author_id].clone();
        values[version] = Sql::Integer(stored_version.saturating_sub(1).max(1));
    }
    let mut names = names.to_vec();
    names.push("seq");
    values.push(Sql::Integer(next()?));
    insert(conn, "whiteboard_elements", &names, values)?;
    if edited {
        conn.execute(
            "UPDATE whiteboard_elements SET version = ?3, last_editor_kind = ?4,
                    last_editor_id = ?5, seq = ?6
              WHERE board_id = ?1 AND element_id = ?2",
            rusqlite::params![
                board_id,
                element_id,
                stored_version.max(2),
                last_editor.0,
                last_editor.1,
                next()?
            ],
        )
        .map_err(database)?;
    }
    Ok(())
}
