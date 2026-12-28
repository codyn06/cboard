//! Error lines for every cboard program, and the desktop app's log file.

use std::{
    fmt,
    fs::{self, OpenOptions},
    io::Write as _,
    panic,
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock, TryLockError},
    thread,
    time::Duration,
};

use time::OffsetDateTime;

/// The file is renamed to `cboard.log.1` before it would pass this size.
pub const MAX_BYTES: u64 = 1024 * 1024;
pub const FILE_NAME: &str = "cboard.log";

/// `eprintln!` that also reaches the log file, when this process has one.
#[macro_export]
macro_rules! log_error {
    ($($arg:tt)*) => {
        $crate::log::error(format_args!($($arg)*))
    };
}

static SINK: OnceLock<FileLog> = OnceLock::new();
/// A longer entry is cut.
const MAX_ENTRY: u64 = 16 * 1024;

pub fn error(args: fmt::Arguments<'_>) {
    let line = args.to_string();
    // `eprintln!` panics when stderr is gone.
    let _ = writeln!(std::io::stderr(), "{line}");
    if let Some(log) = SINK.get() {
        log.write(&line);
    }
}

/// Removes quoted text, invite links, credentials, URL queries and long secrets. UUIDs stay.
pub fn redact(text: &str) -> String {
    let text = redact_single_quoted(&redact_quoted(text));
    let lines: Vec<String> = text.split('\n').map(redact_line).collect();
    lines.join("\n")
}

/// Errors and panics quote the value they failed on, which may be project text.
///
/// Everything from the first quote to the last goes, since quoted text can hold quotes.
/// With an odd number of one kind, everything after the first goes.
fn redact_quoted(text: &str) -> String {
    // The standard unwrap messages quote code, not values.
    let kept = [
        "called `Result::unwrap()` on an `Err` value",
        "called `Option::unwrap()` on a `None` value",
    ]
    .iter()
    .find_map(|p| {
        let at = text.find(p)?;
        (!text[..at].contains(['`', '"'])).then_some(at + p.len())
    })
    .unwrap_or(0);
    let (head, rest) = text.split_at(kept);
    let (Some(first), Some(last)) = (rest.find(['`', '"']), rest.rfind(['`', '"'])) else {
        return text.to_owned();
    };
    let unmatched = ['`', '"'].iter().any(|&quote| {
        let mut escaped = false;
        let mut count = 0;
        for c in rest.chars() {
            count += usize::from(c == quote && !escaped);
            escaped = c == '\\' && !escaped;
        }
        count % 2 == 1
    });
    let tail = if unmatched { "" } else { &rest[last + 1..] };
    format!("{head}{}\"…\"{tail}", &rest[..first])
}

/// The same for `'…'`. A quote inside a word is an apostrophe.
fn redact_single_quoted(text: &str) -> String {
    let word = |c: Option<char>| c.is_some_and(char::is_alphanumeric);
    let (mut first, mut last) = (None, None);
    for (i, _) in text.match_indices('\'') {
        let before = word(text[..i].chars().next_back());
        let after = word(text[i + 1..].chars().next());
        if first.is_none() && !before {
            first = Some(i);
        } else if first.is_some() && !after {
            last = Some(i);
        }
    }
    match first {
        Some(a) => {
            let tail = last.map_or("", |b| &text[b + 1..]);
            format!("{}'…'{tail}", &text[..a])
        }
        None => text.to_owned(),
    }
}

fn redact_line(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut after_bearer = false;
    for token in line.split_inclusive(char::is_whitespace) {
        let body = token.trim_end();
        let space = &token[body.len()..];
        if body.is_empty() {
            out.push_str(token);
            continue;
        }
        let lower = body.to_ascii_lowercase();
        if let Some(i) = lower.find("authorization") {
            out.push_str(&body[..i + "authorization".len()]);
            out.push_str(": …");
            break;
        }
        if after_bearer {
            out.push('…');
        } else if let Some(i) = lower.find("cboard://") {
            out.push_str(&body[..i]);
            out.push_str("[link]");
        } else {
            out.push_str(&redact_url(body));
        }
        after_bearer = lower
            .trim_end_matches(|c: char| !c.is_ascii_alphanumeric())
            .ends_with("bearer");
        out.push_str(space);
    }
    redact_secrets(&out)
}

/// Drops the user info, query and fragment of a URL or an absolute request path.
fn redact_url(token: &str) -> String {
    let mut url = token.to_owned();
    let start = match url.find("://") {
        Some(i) => {
            let start = i + 3;
            let end = url[start..]
                .find(['/', '?', '#'])
                .map_or(url.len(), |n| start + n);
            if let Some(at) = url[start..end].rfind('@') {
                url.replace_range(start..=start + at, "");
            }
            start
        }
        None => match url.find('?') {
            Some(q) if url[..q].contains('/') => q,
            _ => return url,
        },
    };
    if let Some(q) = url[start..].find(['?', '#']).map(|n| start + n) {
        let end = url[q..]
            .find(['"', '\'', '`', '>', ')'])
            .map_or(url.len(), |n| q + n);
        url.replace_range(q..end, "");
    }
    url
}

fn is_uuid(bytes: &[u8]) -> bool {
    bytes.len() == 36
        && bytes.iter().enumerate().all(|(i, b)| match i {
            8 | 13 | 18 | 23 => *b == b'-',
            _ => b.is_ascii_hexdigit(),
        })
}

/// Replaces runs of 32 or more hex or base64 characters.
fn redact_secrets(line: &str) -> String {
    let bytes = line.as_bytes();
    let mut out = String::with_capacity(line.len());
    let (mut copied, mut start, mut i) = (0, 0, 0);
    while i <= bytes.len() {
        let uuid = bytes.get(i..i + 36).is_some_and(is_uuid);
        let part = bytes
            .get(i)
            .is_some_and(|b| b.is_ascii_alphanumeric() || b"+/_-".contains(b));
        if part && !uuid {
            i += 1;
            continue;
        }
        if is_secret(&bytes[start..i]) {
            out.push_str(&line[copied..start]);
            out.push('…');
            copied = i;
        }
        i += if uuid { 36 } else { 1 };
        start = i;
    }
    out.push_str(&line[copied..]);
    out
}

fn is_secret(run: &[u8]) -> bool {
    run.len() >= 32
        && (run.iter().any(u8::is_ascii_digit)
            || (run.iter().any(u8::is_ascii_uppercase)
                && run.iter().any(u8::is_ascii_lowercase)
                && !run.contains(&b'/')))
}

fn utc_now() -> String {
    let t = OffsetDateTime::now_utc();
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z",
        t.year(),
        u8::from(t.month()),
        t.day(),
        t.hour(),
        t.minute(),
        t.second()
    )
}

/// INV: at most two files, `cboard.log` and `cboard.log.1`; nothing here panics or waits long.
pub struct FileLog {
    dir: PathBuf,
    max_bytes: u64,
    lock: Mutex<()>,
}

impl FileLog {
    pub fn new(dir: PathBuf, max_bytes: u64) -> Self {
        Self {
            dir,
            max_bytes,
            lock: Mutex::new(()),
        }
    }

    pub fn write(&self, line: &str) {
        let lines = redact(line);
        let mut entry = format!(
            "{} {}",
            utc_now(),
            lines.lines().collect::<Vec<_>>().join(" | ")
        );
        let mut end = entry
            .len()
            .min(self.max_bytes.min(MAX_ENTRY).saturating_sub(1) as usize);
        while !entry.is_char_boundary(end) {
            end -= 1;
        }
        entry.truncate(end);
        entry.push('\n');

        // A panic inside this function must not deadlock: without the lock, append only.
        let lock = self.try_lock();
        let _ = fs::create_dir_all(&self.dir);
        let path = self.dir.join(FILE_NAME);
        let size = fs::metadata(&path).map_or(0, |m| m.len());
        if lock.is_some() && size + entry.len() as u64 > self.max_bytes {
            let _ = fs::rename(&path, self.dir.join(format!("{FILE_NAME}.1")));
        }
        if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(path) {
            let _ = file.write_all(entry.as_bytes());
        }
    }

    fn try_lock(&self) -> Option<std::sync::MutexGuard<'_, ()>> {
        for _ in 0..50 {
            match self.lock.try_lock() {
                Ok(guard) => return Some(guard),
                Err(TryLockError::Poisoned(e)) => return Some(e.into_inner()),
                Err(TryLockError::WouldBlock) => thread::sleep(Duration::from_millis(1)),
            }
        }
        None
    }
}

/// Sends this process's errors and panics to `dir`. The first call wins.
pub fn start(dir: &Path, version: &'static str) {
    if SINK
        .set(FileLog::new(dir.to_path_buf(), MAX_BYTES))
        .is_err()
    {
        return;
    }
    let previous = panic::take_hook();
    panic::set_hook(Box::new(move |info| {
        if let Some(log) = SINK.get() {
            let payload = info.payload();
            let message = payload
                .downcast_ref::<&str>()
                .copied()
                .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
                .unwrap_or("no message");
            let place = info
                .location()
                .map(|l| format!("{}:{}", l.file(), l.line()))
                .unwrap_or_default();
            let current = thread::current();
            log.write(&format!(
                "panic in thread {} at {place}, version {version}: {message}",
                current.name().unwrap_or("unnamed")
            ));
        }
        previous(info);
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

    const UUID: &str = "019a4000-0000-7000-8000-000000000099";

    #[test]
    fn redact_removes_each_kind_of_secret() {
        for (line, secret) in [
            ("join cboard://invite/room?k=abc now", "invite"),
            ("join CBOARD://j/s3cr3t", "s3cr3t"),
            ("Authorization: Bearer s3cr3t", "s3cr3t"),
            ("authorization=s3cr3t", "s3cr3t"),
            ("\"Authorization\": \"Basic s3cr3t\"", "s3cr3t"),
            ("sent bearer s3cr3t ok", "s3cr3t"),
            ("GET https://r.example/x?token=s3cr3t failed", "s3cr3t"),
            ("GET https://r.example/x#s3cr3t failed", "s3cr3t"),
            ("at wss://bob:s3cr3t@r.example/room", "s3cr3t"),
            ("at wss://bob:s3cr3t@r.example/room", "bob"),
            ("GET /v1/x?token=s3cr3t", "s3cr3t"),
            ("key 0123456789abcdef0123456789abcdef", "0123456789abcdef"),
            ("key=QWxhZGRpbjpvcGVuIHNlc2FtZQ9+Zm9v/YmFy==", "QWxhZGRp"),
            ("admin_key=Zk3_dL9-qP0sVx7TnB2mHc5RwY8uJa1E", "Zk3_dL9"),
        ] {
            let out = redact(line);
            assert!(!out.contains(secret), "{line:?} gave {out:?}");
        }
    }

    #[test]
    fn redact_keeps_what_a_reader_needs() {
        for line in [
            format!("cboard-sync: export failed for project {UUID}: timed out"),
            format!("GET /v1/projects/{UUID}/sync failed"),
            format!("project_id={UUID}"),
            "cannot write crates/cboard-desktop-gpui/src/shell_view.rs".to_owned(),
            "Không ghi được tệp — ü 漢字".to_owned(),
            String::new(),
        ] {
            assert_eq!(redact(&line), line);
        }
        assert!(redact("see https://r.example/a?x=1 now").contains("https://r.example/a"));
        assert!(redact("see https://r.example/a?x=1 now").ends_with(" now"));
    }

    #[test]
    fn redact_works_on_every_line() {
        let out = redact("one\nAuthorization: s3cr3t\ncboard://s3cr3t\nlast é");
        assert!(!out.contains("s3cr3t"), "{out:?}");
        assert!(
            out.starts_with("one\n") && out.ends_with("\nlast é"),
            "{out:?}"
        );
    }

    #[test]
    fn panic_messages_lose_what_they_quote() {
        for message in [
            "byte index 1 is not a char boundary; it is inside 'é' (bytes 0..2) of `my secret`",
            "byte index 9 is out of bounds of `my ` secret`",
            "called `Result::unwrap()` on an `Err` value: Bad(\"my \\\" secret\")",
            "bad title \"my\nsecret\"",
            "cut off `my secret",
        ] {
            let out = redact(message);
            assert!(!out.contains("secret"), "{message:?} gave {out:?}");
            assert!(out.contains('…'), "{out:?}");
        }
        let unwrap = redact("called `Result::unwrap()` on an `Err` value: \"x\"");
        assert!(unwrap.starts_with("called `Result::unwrap()` on an `Err` value"));
        assert_eq!(redact("index out of bounds"), "index out of bounds");
    }

    #[test]
    fn errors_lose_the_values_they_quote() {
        let serde = serde_json::from_str::<u32>("\"my secret\"").unwrap_err();
        let debug = format!("{:?}", Some("my \" secret"));
        for line in [
            format!("cboard: internal error: {serde}"),
            format!("export failed: {debug}"),
            "no node 'my secret' here".to_owned(),
            "bad `x` then \"my secret".to_owned(),
            "can't read 'my secret".to_owned(),
        ] {
            let out = redact(&line);
            assert!(!out.contains("secret"), "{line:?} gave {out:?}");
        }
        assert_eq!(redact("cut \"here: and on"), "cut \"…\"");
        for line in ["can't open cboard's file", "the users' files are gone"] {
            assert_eq!(redact(line), line);
        }
    }

    fn files(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("cboard-log-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn the_file_rotates_at_the_limit_and_there_are_never_more_than_two() {
        let dir = temp("rotate");
        let log = FileLog::new(dir.clone(), 200);
        for i in 0..40 {
            log.write(&format!("entry {i}\nsecond line"));
        }
        assert_eq!(files(&dir), ["cboard.log", "cboard.log.1"]);
        for name in files(&dir) {
            assert!(fs::metadata(dir.join(name)).unwrap().len() <= 200);
        }
        let text = fs::read_to_string(dir.join(FILE_NAME)).unwrap();
        let last = text.lines().last().unwrap();
        assert!(last.ends_with("entry 39 | second line"), "{last:?}");
        // 2026-01-02T03:04:05Z and a space.
        assert_eq!(&last[10..11], "T");
        assert_eq!(&last[19..21], "Z ");
        log.write(&"x ".repeat(500));
        assert!(fs::metadata(dir.join(FILE_NAME)).unwrap().len() <= 200);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_folder_that_cannot_be_written_is_ignored() {
        let file = temp("blocked");
        fs::write(&file, "a file, not a folder").unwrap();
        FileLog::new(file.join("logs"), MAX_BYTES).write("lost");
        fs::remove_file(file).unwrap();
    }

    /// Runs only in the process the next test starts: the sink and the hook are process-wide.
    #[test]
    fn hook_child() {
        let Some(dir) = std::env::var_os("CBOARD_LOG_TEST_DIR") else {
            return;
        };
        start(Path::new(&dir), "9.9.9");
        crate::log_error!("sync failed: Bearer {}", "s3cr3t");
        let worker = thread::Builder::new().name("worker-7".into());
        let joined = worker
            .spawn(|| panic!("bad title \"my secret\""))
            .unwrap()
            .join();
        assert!(joined.is_err());
    }

    #[test]
    fn a_panic_and_an_error_reach_the_file() {
        let dir = temp("hook");
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "log::tests::hook_child", "--nocapture"])
            .env("CBOARD_LOG_TEST_DIR", &dir)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        // The previous hook still ran.
        assert!(String::from_utf8_lossy(&out.stderr).contains("my secret"));
        let text = fs::read_to_string(dir.join(FILE_NAME)).unwrap();
        for want in ["sync failed", "panic", "log.rs:", "worker-7", "9.9.9"] {
            assert!(text.contains(want), "no {want:?} in {text:?}");
        }
        assert!(
            !text.contains("secret") && !text.contains("s3cr3t"),
            "{text:?}"
        );
        fs::remove_dir_all(dir).unwrap();
    }
}
