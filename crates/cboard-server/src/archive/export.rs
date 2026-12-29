//! Writing the file. Everything is read in one read transaction, so writers are not held up.

use super::*;
use crate::mcp::transport::LOCAL_MCP_AGENT_ID;
use cboard_core::{graph::documents::is_uuid_shape, time::Timestamp};
use cboard_storage::Db;
use cboard_sync::{
    scene::{portable, project},
    scene_store::stored_doc,
};
use rusqlite::{types::ValueRef, Connection, OptionalExtension};
use serde_json::{json, Map, Value};
use std::{
    collections::{HashMap, HashSet},
    io::{BufWriter, Seek, Write},
};
use zip::{write::SimpleFileOptions, CompressionMethod, ZipWriter};

/// Writes project `id` into `out`. The caller has checked who may do this.
pub fn export_project(
    db: &Db,
    id: &str,
    now: Timestamp,
    out: impl Write + Seek,
) -> Result<(), ArchiveError> {
    let conn = db.reader()?;
    conn.execute_batch("BEGIN")?;
    let done = write_file(&conn, &id.to_ascii_lowercase(), now, out);
    conn.execute_batch("ROLLBACK")?;
    done
}

/// Ids of people, so that none is left inside a JSON value or the scene.
fn people(conn: &Connection, project: &str) -> Result<HashMap<String, String>, ArchiveError> {
    let mut selects = vec![
        "SELECT id FROM users".to_owned(),
        "SELECT user_id FROM project_members WHERE project_id = ?1".to_owned(),
        "SELECT owner_id FROM projects WHERE id = ?1".to_owned(),
    ];
    for table in TABLES {
        // The rows' own condition, without its order.
        let rows = table.rows.split("ORDER BY").next().unwrap_or(table.rows);
        for actor in table.actors {
            selects.push(format!("SELECT {actor} FROM {} WHERE {rows}", table.table));
        }
    }
    let mut ids = HashMap::new();
    for select in selects {
        let mut st = conn.prepare(&select)?;
        let found = if st.parameter_count() == 0 {
            st.query_map([], |r| r.get::<_, String>(0))?
                .collect::<Result<Vec<_>, _>>()?
        } else {
            st.query_map([project], |r| r.get::<_, String>(0))?
                .collect::<Result<Vec<_>, _>>()?
        };
        ids.extend(
            found
                .into_iter()
                .filter(|id| is_uuid_shape(id) && id != LOCAL_MCP_AGENT_ID)
                .map(|id| (id, OWNER.to_owned())),
        );
    }
    Ok(ids)
}

fn too_large(what: &str) -> ArchiveError {
    ArchiveError::NotExported(format!("{what} larger than a file can hold"))
}

/// Counts what goes through, and stops at `left`.
struct Counted<W> {
    out: W,
    left: u64,
}

impl<W: Write> Write for Counted<W> {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        if bytes.len() as u64 > self.left {
            return Err(std::io::ErrorKind::FileTooLarge.into());
        }
        let n = self.out.write(bytes)?;
        self.left -= n as u64;
        Ok(n)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.out.flush()
    }
}

fn text_options() -> SimpleFileOptions {
    SimpleFileOptions::default().compression_method(CompressionMethod::Deflated)
}

/// Files are pictures, PDFs and fonts, most of them compressed already.
fn file_options() -> SimpleFileOptions {
    SimpleFileOptions::default().compression_method(CompressionMethod::Stored)
}

fn write_file(
    conn: &Connection,
    id: &str,
    now: Timestamp,
    out: impl Write + Seek,
) -> Result<(), ArchiveError> {
    let title: String = conn
        .query_row("SELECT title FROM projects WHERE id = ?1", [id], |r| {
            r.get(0)
        })
        .optional()?
        .ok_or(ArchiveError::NotFound)?;
    let people = people(conn, id)?;
    let mut zip = ZipWriter::new(out);
    zip.start_file(MANIFEST, text_options()).map_err(internal)?;
    let manifest = json!({
        "format": FORMAT,
        "version": VERSION,
        "app": env!("CARGO_PKG_VERSION"),
        "exported_at": now.to_string(),
        "project": {"id": id, "title": title},
    });
    serde_json::to_writer_pretty(&mut zip, &manifest).map_err(internal)?;

    let mut left = MAX_TEXT;
    for table in TABLES {
        zip.start_file(table.file, text_options())
            .map_err(internal)?;
        let most = left.min(limits(table).1);
        let mut out = Counted {
            out: BufWriter::new(&mut zip),
            left: most,
        };
        write_table(conn, id, table, &people, &mut out)?;
        left -= most - out.left;
    }
    write_scene(conn, id, &people, &mut zip)?;
    write_assets(conn, id, &mut zip)?;
    zip.finish().map_err(internal)?.flush()?;
    Ok(())
}

fn write_table(
    conn: &Connection,
    id: &str,
    table: &Table,
    people: &HashMap<String, String>,
    out: &mut impl Write,
) -> Result<(), ArchiveError> {
    let columns: Vec<String> = table
        .columns
        .iter()
        .map(|(name, _)| *name)
        .chain(table.actors.iter().copied())
        .map(|name| format!("\"{name}\""))
        .collect();
    let mut st = conn.prepare(&format!(
        "SELECT {} FROM {} WHERE {}",
        columns.join(","),
        table.table,
        table.rows
    ))?;
    let mut rows = st.query([id])?;
    let mut count = 0;
    while let Some(row) = rows.next()? {
        count += 1;
        if count > limits(table).0 {
            return Err(too_large(&format!("{} is", table.file)));
        }
        let mut line = Map::new();
        for (i, (name, kind)) in table.columns.iter().enumerate() {
            let value = match row.get_ref(i)? {
                ValueRef::Null => Value::Null,
                ValueRef::Integer(n) => n.into(),
                ValueRef::Text(t) => {
                    let text = std::str::from_utf8(t).map_err(internal)?;
                    if *kind == Kind::Json {
                        let mut value: Value = serde_json::from_str(text).map_err(internal)?;
                        replace_strings(&mut value, people);
                        value
                    } else {
                        text.into()
                    }
                }
                _ => return Err(internal(format!("{}.{name} has a wrong type", table.table))),
            };
            line.insert((*name).to_owned(), value);
        }
        for (i, name) in table.actors.iter().enumerate() {
            let actor: String = row.get(table.columns.len() + i)?;
            if actor == LOCAL_MCP_AGENT_ID {
                line.insert((*name).to_owned(), AGENT.into());
            }
        }
        let mut line = serde_json::to_vec(&line).map_err(internal)?;
        line.push(b'\n');
        if line.len() as u64 > MAX_LINE {
            return Err(too_large(&format!("a row of {} is", table.file)));
        }
        out.write_all(&line).map_err(|e| match e.kind() {
            std::io::ErrorKind::FileTooLarge => too_large(&format!("{} is", table.file)),
            _ => e.into(),
        })?;
    }
    out.flush()?;
    Ok(())
}

fn write_scene<W: Write + Seek>(
    conn: &Connection,
    id: &str,
    people: &HashMap<String, String>,
    zip: &mut ZipWriter<W>,
) -> Result<(), ArchiveError> {
    let Some(doc) = stored_doc(conn, id).map_err(internal)? else {
        return Ok(());
    };
    let clean = portable::current_only(&doc, &|key, value| {
        (key == "author_id" || people.contains_key(value)).then(|| OWNER.to_owned())
    })
    .map_err(internal)?;
    drop(doc);
    let clean = import::on_deep_stack(move || {
        import::check_scene(&clean).map_err(|e| ArchiveError::NotExported(e.to_string()))?;
        Ok(clean)
    })?;
    let snapshot = clean.export(loro::ExportMode::Snapshot).map_err(internal)?;
    if snapshot.len() as u64 > MAX_SCENE {
        return Err(too_large("the scene is"));
    }
    zip.start_file(SCENE, text_options()).map_err(internal)?;
    zip.write_all(&snapshot)?;
    drop(snapshot);
    zip.start_file(SCENE_NODES, text_options())
        .map_err(internal)?;
    let mut out = BufWriter::new(zip);
    for row in project(&clean).0 {
        serde_json::to_writer(&mut out, &row).map_err(internal)?;
        out.write_all(b"\n")?;
    }
    out.flush()?;
    Ok(())
}

/// One file at a time is held in memory.
fn write_assets<W: Write + Seek>(
    conn: &Connection,
    id: &str,
    zip: &mut ZipWriter<W>,
) -> Result<(), ArchiveError> {
    let mut written = HashSet::new();
    let mut left = MAX_ASSETS;
    for select in [
        "SELECT sha256, mime, data FROM project_assets WHERE project_id = ?1 ORDER BY sha256",
        "SELECT f.sha256, f.mime, f.data FROM whiteboard_files f
           JOIN whiteboards b ON b.id = f.board_id WHERE b.project_id = ?1 ORDER BY f.sha256",
    ] {
        let mut st = conn.prepare(select)?;
        let mut rows = st.query([id])?;
        while let Some(row) = rows.next()? {
            let (sha256, mime): (String, String) = (row.get(0)?, row.get(1)?);
            if !written.insert(sha256.clone()) {
                continue;
            }
            let name = asset_name(&sha256, &mime)
                .ok_or_else(|| internal(format!("unknown file type {mime}")))?;
            let data = row.get_ref(2)?.as_blob().map_err(internal)?;
            let size = data.len() as u64;
            // Some entries are not files.
            if size > MAX_ASSET || size > left || written.len() as u64 + 100 > MAX_ENTRIES {
                return Err(too_large("its files are"));
            }
            left -= size;
            zip.start_file(name, file_options()).map_err(internal)?;
            zip.write_all(data)?;
        }
    }
    Ok(())
}
