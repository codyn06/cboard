//! `cboard project export|import`: one project as a `.cboard` file. Both work on the database, so
//! the app may be running.

use crate::{
    config::{parse_data_dir_only, Command},
    migrate::DB_FILE,
    serve::resolve_project,
};
use cboard_core::{
    policy::Role,
    seams::{Clock, SystemClock, SystemIdGen},
};
use cboard_server::{
    archive::{self, export_project, import_project},
    ensure_local_user, migrate_all,
};
use cboard_storage::{access::member_role, Db};
use std::{
    fs::File,
    path::{Path, PathBuf},
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectConfig {
    pub action: Action,
    pub data_dir: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// A project by id or name, and where to write it.
    Export {
        project: String,
        out: Option<PathBuf>,
    },
    Import {
        file: PathBuf,
    },
}

const USAGE: &str = "usage: cboard project export <ID_OR_NAME> [--out FILE] | import <FILE>";

/// The words after `project`. `--data-dir` is read as for the other commands.
pub fn parse(args: &[String], env: &impl Fn(&str) -> Option<String>) -> Result<Command, String> {
    let (mut words, mut data_dir, mut out) = (Vec::new(), Vec::new(), None);
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        let (flag, value) = match arg.split_once('=') {
            Some((flag, value)) if flag.starts_with("--") => (flag, Some(value.to_owned())),
            _ => (arg.as_str(), None),
        };
        match flag {
            "-h" | "--help" => return Ok(Command::Help),
            "--data-dir" | "--out" => {
                let value = value
                    .or_else(|| rest.next().cloned())
                    .filter(|v| !v.is_empty())
                    .ok_or_else(|| format!("{flag} needs a value"))?;
                if flag == "--out" {
                    out = Some(PathBuf::from(value));
                } else {
                    data_dir = vec![flag.to_owned(), value];
                }
            }
            _ if flag.starts_with('-') => return Err(format!("unknown option {arg}")),
            _ => words.push(arg.clone()),
        }
    }
    let action = match words.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        ["export", project] => Action::Export {
            project: project.to_owned(),
            out,
        },
        ["import", file] if out.is_none() => Action::Import { file: file.into() },
        _ => return Err(USAGE.to_owned()),
    };
    let (data_dir, _) = parse_data_dir_only(&data_dir, env)?;
    Ok(Command::Project(ProjectConfig { action, data_dir }))
}

fn open(data_dir: &Path) -> Result<(Db, String), String> {
    std::fs::create_dir_all(data_dir)
        .map_err(|e| format!("cannot create {}: {e}", data_dir.display()))?;
    let path = data_dir.join(DB_FILE);
    let db = Db::open(&path).map_err(|e| format!("cannot open {}: {e}", path.display()))?;
    migrate_all(&db).map_err(|e| format!("migration failed: {e}"))?;
    let user =
        ensure_local_user(&db, &SystemIdGen, SystemClock.now()).map_err(|e| e.to_string())?;
    Ok((db, user))
}

/// A file name for a project's title.
fn file_name(title: &str) -> String {
    let name: String = title
        .chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => '-',
            c if c.is_control() => '-',
            c => c,
        })
        .take(80)
        .collect();
    let name = name.trim_matches(['.', ' ']);
    let name = if name.is_empty() { "project" } else { name };
    format!("{name}.{}", archive::EXTENSION)
}

pub fn run(cfg: ProjectConfig) -> Result<(), String> {
    match cfg.action {
        Action::Export { project, out } => {
            if !cfg.data_dir.join(DB_FILE).is_file() {
                return Err(format!("no database in {}", cfg.data_dir.display()));
            }
            let (db, user) = open(&cfg.data_dir)?;
            let id = resolve_project(&db, &user, &project)?;
            let title: String = {
                let conn = db.reader().map_err(|e| e.to_string())?;
                if member_role(&conn, &id, &user).map_err(|e| e.to_string())? != Some(Role::Owner) {
                    return Err("only the project owner may export it".into());
                }
                conn.query_row("SELECT title FROM projects WHERE id = ?1", [&id], |r| {
                    r.get(0)
                })
                .map_err(|e| e.to_string())?
            };
            let out = out.unwrap_or_else(|| PathBuf::from(file_name(&title)));
            write_new(&out, |file| {
                export_project(&db, &id, SystemClock.now(), file).map_err(|e| e.to_string())
            })?;
            println!("Exported \"{title}\" to {}", out.display());
            println!("The file is not encrypted.");
        }
        Action::Import { file } => {
            let source =
                File::open(&file).map_err(|e| format!("cannot read {}: {e}", file.display()))?;
            let (db, user) = open(&cfg.data_dir)?;
            let made = import_project(&db, &SystemIdGen, &user, source)
                .map_err(|e| format!("import failed: {e}"))?;
            println!("Imported \"{}\" as project {}", made.title, made.id);
        }
    }
    Ok(())
}

/// Writes `path` through a file beside it, and only if nothing is there.
fn write_new(
    path: &Path,
    write: impl FnOnce(&mut File) -> Result<(), String>,
) -> Result<(), String> {
    let failed = |e: std::io::Error| format!("cannot write {}: {e}", path.display());
    let taken = || format!("{} already exists; it was not replaced", path.display());
    if path.symlink_metadata().is_ok() {
        return Err(taken());
    }
    let folder = match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    };
    let mut temp = tempfile::NamedTempFile::new_in(folder).map_err(failed)?;
    write(temp.as_file_mut())?;
    temp.persist_noclobber(path).map_err(|e| {
        if e.error.kind() == std::io::ErrorKind::AlreadyExists {
            taken()
        } else {
            failed(e.error)
        }
    })?;
    Ok(())
}
