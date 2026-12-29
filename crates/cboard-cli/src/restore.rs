//! `cboard db copies` and `cboard db restore`. There is no HTTP route or MCP tool for either:
//! agents must not be able to restore.

use crate::{
    config::{MigrateConfig, RestoreConfig},
    migrate::DB_FILE,
};
use cboard_storage::{
    copies::{self, CopyInfo, Env, Kind},
    restore::{restore, Damaged},
    Db, DbError,
};
use cboard_sync::scene_store::migrate_all;
use std::{io::Write, time::Duration};

/// For a command that is just ending.
const WAIT: Duration = Duration::from_secs(2);

/// `2026-01-10 12:00 UTC`.
fn date(copy: &CopyInfo) -> String {
    let at = copy.at.to_string();
    format!("{} {} UTC", &at[..10], &at[11..16])
}

fn kind(kind: Kind) -> &'static str {
    match kind {
        Kind::Daily => "daily",
        Kind::Migration(_) => "before an update",
        Kind::Restore => "before a restore",
    }
}

pub fn list(cfg: MigrateConfig) -> Result<(), String> {
    let db_path = cfg.data_dir.join(DB_FILE);
    let found = copies::copies_of(&db_path);
    if found.is_empty() {
        println!("no copies in {}", copies::dir_for(&db_path).display());
    }
    for copy in found {
        println!(
            "{}  {}  {:<16}  {:>8.1} MB",
            copy.name(),
            date(&copy),
            kind(copy.kind),
            copy.bytes as f64 / 1_048_576.0
        );
    }
    Ok(())
}

pub fn run(cfg: RestoreConfig) -> Result<(), String> {
    let db_path = cfg.data_dir.join(DB_FILE);
    let copy = copies::copies_of(&db_path)
        .into_iter()
        .find(|c| c.name() == cfg.name)
        .ok_or_else(|| {
            format!(
                "there is no copy called \"{}\" in {}",
                cfg.name,
                copies::dir_for(&db_path).display()
            )
        })?;
    let declined = || Err("not restored. Nothing was changed.".to_owned());
    if !cfg.yes && !confirmed(&copy)? {
        return declined();
    }
    let run = |damaged| restore(&db_path, &cfg.name, &Env::system(), WAIT, damaged);
    let done = match run(Damaged::Refuse) {
        Err(DbError::Damaged(why)) => {
            println!(
                "The current database is damaged ({why}).\n\
                 It cannot be kept as a copy to go back to. Its files can be set aside, as they \
                 are, in {}.",
                copies::dir_for(&db_path).display()
            );
            if cfg.yes {
                return Err("not restored: run this again without --yes to decide. \
                            Nothing was changed."
                    .into());
            }
            if !ask("Set it aside and restore?")? {
                return declined();
            }
            run(Damaged::SetAside)
        }
        done => done,
    }
    .map_err(|e| e.to_string())?;
    println!("restored the copy from {}", date(&copy));
    if let Some(before) = &done.before {
        let name = before.file_name().unwrap_or_default().to_string_lossy();
        println!("to undo: cboard db restore {name}");
    }
    if let Some(aside) = &done.set_aside {
        println!("the damaged files are in {}", aside.display());
    }
    Db::open(&db_path)
        .and_then(|db| migrate_all(&db))
        .map_err(|e| format!("the copy is restored, but it could not be updated: {e}"))?;
    Ok(())
}

fn confirmed(copy: &CopyInfo) -> Result<bool, String> {
    println!(
        "This replaces the whole database, all projects, with the copy from {}.\n\
         Changes made since are removed; the database is copied first, so this can be undone.\n\
         Shared projects then get what the relay has again.",
        date(copy)
    );
    ask("Restore?")
}

fn ask(question: &str) -> Result<bool, String> {
    print!("{question} [y/N] ");
    std::io::stdout().flush().map_err(|e| e.to_string())?;
    let mut answer = String::new();
    std::io::stdin()
        .read_line(&mut answer)
        .map_err(|e| e.to_string())?;
    Ok(matches!(
        answer.trim().to_ascii_lowercase().as_str(),
        "y" | "yes"
    ))
}
