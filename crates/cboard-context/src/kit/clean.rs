//! `cboard clean`: what the graph checks found, read from the configured server. It only reads.

use std::io::Write;
use std::path::Path;

use serde_json::{json, Value};

use super::config::{find_root, read_token, resolve_config, Env, KitConfig};
use super::init::local_session;
use super::mcp::http_client;

const USAGE: &str = "usage: cboard clean [--check NAME] [--format text|json]";
const TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);
/// The most findings the route puts in one page.
const PAGE_LIMIT: &str = "200";
/// How often a list starts again because the graph changed while it was read.
const RESTARTS: usize = 3;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CleanArgs {
    /// `--check`; None is the count of every check.
    pub check: Option<String>,
    /// `--format json`.
    pub json: bool,
}

/// INV: an unknown option, a positional argument or an option without its value is an error.
pub fn parse_clean_args(argv: &[String]) -> Result<CleanArgs, String> {
    let mut args = CleanArgs::default();
    let mut rest = argv.iter();
    while let Some(arg) = rest.next() {
        let (flag, inline) = match arg.split_once('=') {
            Some((f, v)) => (f, Some(v.to_string())),
            None => (arg.as_str(), None),
        };
        if !["--check", "--format"].contains(&flag) {
            return Err(format!("unknown option {arg}"));
        }
        let value = inline
            .or_else(|| rest.next().filter(|v| !v.starts_with("--")).cloned())
            .filter(|v| !v.is_empty())
            .ok_or_else(|| format!("{flag} needs a value"))?;
        match (flag, value.as_str()) {
            ("--check", _) => args.check = Some(value),
            (_, "text") => args.json = false,
            (_, "json") => args.json = true,
            _ => return Err(format!("--format is text or json, not {value}")),
        }
    }
    Ok(args)
}

/// Why a read failed.
struct Failed {
    /// The graph changed since the cursor was made.
    stale: bool,
    message: String,
}

impl From<String> for Failed {
    fn from(message: String) -> Self {
        Self {
            stale: false,
            message,
        }
    }
}

/// One authorized reader of the project's `clean` route.
struct Server {
    client: reqwest::Client,
    url: reqwest::Url,
    auth: Option<(reqwest::header::HeaderName, String)>,
    api: String,
}

impl Server {
    async fn open(config: &KitConfig, env: Env<'_>) -> Result<Self, String> {
        let api = config.api.clone();
        let project = config
            .project_id
            .as_deref()
            .ok_or("no projectId in .cboard.json")?;
        let url = reqwest::Url::parse(&format!("{api}/v1/graph/projects/{project}/clean"))
            .map_err(|e| format!("{api}: {e}"))?;
        let auth = if config.hosted {
            let token = read_token(config, env);
            let token = token.expose();
            (!token.is_empty()).then(|| (reqwest::header::AUTHORIZATION, format!("Bearer {token}")))
        } else {
            let (cookie, _csrf) = local_session(&api).await?;
            Some((reqwest::header::COOKIE, cookie))
        };
        Ok(Self {
            client: http_client(),
            url,
            auth,
            api,
        })
    }

    async fn get(&self, query: &[(&str, &str)]) -> Result<Value, Failed> {
        let fail = |what: &str| format!("{}: {what}", self.api);
        let mut url = self.url.clone();
        if !query.is_empty() {
            url.query_pairs_mut().extend_pairs(query);
        }
        let mut request = self.client.get(url).timeout(TIMEOUT);
        if let Some((name, value)) = &self.auth {
            request = request.header(name, value);
        }
        let res = request.send().await.map_err(|_| fail("no answer"))?;
        let status = res.status();
        let body: Value = res.json().await.unwrap_or_default();
        if !status.is_success() {
            let why = body["error"]["message"]
                .as_str()
                .unwrap_or("no reason given");
            return Err(Failed {
                stale: body["error"]["code"] == "stale_cursor",
                message: fail(&format!("could not read the checks ({status}): {why}")),
            });
        }
        Ok(body)
    }
}

/// Every page of one check, joined into the `items` of the first.
/// INV: all items are of one graph revision: a stale cursor drops what was read.
async fn all_pages(server: &Server, check: &str) -> Result<Value, String> {
    for _ in 0..=RESTARTS {
        match pages(server, check).await {
            Err(failed) if failed.stale => continue,
            done => return done.map_err(|failed| failed.message),
        }
    }
    Err("the graph keeps changing while the check is read; try again later".into())
}

/// One pass over the pages of a check.
async fn pages(server: &Server, check: &str) -> Result<Value, Failed> {
    let mut all: Option<Value> = None;
    let mut cursor: Option<String> = None;
    loop {
        let mut query = vec![("check", check), ("limit", PAGE_LIMIT)];
        if let Some(cursor) = &cursor {
            query.push(("cursor", cursor));
        }
        let mut page = server.get(&query).await?;
        let next = page["nextCursor"].as_str().map(String::from);
        let Value::Array(items) = page["items"].take() else {
            return Err("the reply has no items".to_string().into());
        };
        let all = all.get_or_insert_with(|| {
            if let Some(object) = page.as_object_mut() {
                object.remove("nextCursor");
            }
            page["items"] = json!([]);
            page
        });
        if let Some(joined) = all["items"].as_array_mut() {
            joined.extend(items);
        }
        if next.is_none() {
            return Ok(all.take());
        }
        if next == cursor {
            return Err("the server repeated a page".to_string().into());
        }
        cursor = next;
    }
}

/// A value on one line: graph text must not add lines or control the terminal.
fn text(value: &Value) -> String {
    let raw = match value {
        Value::Null => return "-".into(),
        Value::String(s) => s.clone(),
        Value::Array(items) => return items.iter().map(text).collect::<Vec<_>>().join(", "),
        other => other.to_string(),
    };
    raw.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}

/// `id  revision N  type  status  title`, without the fields the item does not have.
fn node(item: &Value) -> String {
    let mut parts = vec![text(&item["id"])];
    if !item["revision"].is_null() {
        parts.push(format!("revision {}", text(&item["revision"])));
    }
    for key in ["type", "status", "title"] {
        if item.get(key).is_some() {
            parts.push(text(&item[key]));
        }
    }
    parts.join("  ")
}

fn item(item: &Value) -> String {
    if item.get("rule").is_some() {
        return format!(
            "{}: {}\n  from {}\n  to   {}",
            text(&item["rule"]),
            text(&item["shared"]),
            node(&item["from"]),
            node(&item["to"])
        );
    }
    if let Some(nodes) = item["nodes"].as_array() {
        return nodes.iter().map(node).collect::<Vec<_>>().join("\n  ");
    }
    let mut out = node(item);
    for by in item["by"].as_array().into_iter().flatten() {
        out.push_str(&format!("\n  by {}", node(by)));
    }
    if item.get("files").is_some() {
        out.push_str(&format!("\n  files {}", text(&item["files"])));
    }
    if item.get("document").is_some() {
        out.push_str(&format!(
            "\n  document {}, changed citations {}",
            text(&item["document"]),
            text(&item["changed"])
        ));
    }
    out
}

fn written(e: std::io::Error) -> String {
    format!("cannot write: {e}")
}

/// Prints the count of each check, or every finding of `args.check`, for the repository at or above
/// `cwd`.
/// INV: sends only reads.
pub async fn clean_in(
    cwd: &Path,
    env: Env<'_>,
    args: &CleanArgs,
    stdout: &mut (dyn Write + Send),
) -> Result<(), String> {
    let root = find_root(cwd)
        .ok_or("no .cboard.json found; run `cboard connect --project <uuid>` in this repository")?;
    let config = resolve_config(env, &root, true).map_err(|e| e.to_string())?;
    let server = Server::open(&config, env).await?;
    let data = match &args.check {
        Some(check) => all_pages(&server, check).await?,
        None => server.get(&[]).await.map_err(|failed| failed.message)?,
    };
    if args.json {
        return writeln!(stdout, "{data}").map_err(written);
    }
    if let Some(check) = &args.check {
        let items = data["items"].as_array().ok_or("the reply has no items")?;
        writeln!(stdout, "{check}: {}", items.len()).map_err(written)?;
        for found in items {
            writeln!(stdout, "{}", item(found)).map_err(written)?;
        }
        return Ok(());
    }
    let checks = data["checks"]
        .as_object()
        .ok_or("the reply has no checks")?;
    for (name, count) in checks {
        writeln!(stdout, "{name}: {count}").map_err(written)?;
    }
    writeln!(
        stdout,
        "Changes nothing. List one check with: cboard clean --check <NAME>"
    )
    .map_err(written)
}

/// Exit 0, 1 when the read fails, 2 on bad arguments.
pub async fn run_clean(argv: &[String]) -> i32 {
    let args = match parse_clean_args(argv) {
        Ok(args) => args,
        Err(e) => {
            eprintln!("cboard clean: {e}\n{USAGE}");
            return 2;
        }
    };
    let cwd = std::env::current_dir().unwrap_or_default();
    let root = find_root(&cwd).unwrap_or_else(|| cwd.clone());
    let env = super::util::dotenv_env(&root);
    match clean_in(&cwd, &*env, &args, &mut std::io::stdout()).await {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("cboard clean: {e}");
            1
        }
    }
}
