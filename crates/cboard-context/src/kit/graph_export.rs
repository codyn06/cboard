//! `cboard graph export`: the nodes and edges of the graph as one JSON object, paged from the
//! configured server.

use std::collections::HashSet;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use super::config::{find_root, read_token, resolve_config, Env, KitConfig};
use super::mcp::{mcp_call, mcp_call_local};

const USAGE: &str =
    "usage: cboard graph export [--out FILE] [--layers a,b] [--lifecycles a,b] [--skeleton]";
/// A page of a large graph can take longer than a single tool call.
const TIMEOUT_MS: u64 = 30_000;
/// The most layers one `query_graph` call takes.
const LAYERS_PER_CALL: usize = 5;
/// An edge read covers the pairs inside its layers. Document pages are read only when named, and
/// all layers do not fit one call, so these reads together cover every pair.
const EDGE_READS: [&[&str]; 3] = [
    &[],
    &["documents", "research", "planning", "handoff", "whiteboard"],
    &["documents", "project_context"],
];

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ExportArgs {
    /// `--out`; None writes to stdout.
    pub out: Option<PathBuf>,
    /// `--layers`; None is every layer.
    pub layers: Option<Vec<String>>,
    /// `--lifecycles`; None is active nodes only.
    pub lifecycles: Option<Vec<String>>,
    pub skeleton: bool,
}

/// INV: an unknown flag, a positional argument or a flag without its value is an error.
pub fn parse_export_args(argv: &[String]) -> Result<ExportArgs, String> {
    let mut args = ExportArgs::default();
    let mut rest = argv.iter();
    while let Some(arg) = rest.next() {
        let (flag, inline) = match arg.split_once('=') {
            Some((f, v)) => (f, Some(v.to_string())),
            None => (arg.as_str(), None),
        };
        if flag == "--skeleton" && inline.is_none() {
            args.skeleton = true;
            continue;
        }
        if !["--out", "--layers", "--lifecycles"].contains(&flag) {
            return Err(format!("unknown option {arg}"));
        }
        let value = inline
            .or_else(|| rest.next().filter(|v| !v.starts_with("--")).cloned())
            .filter(|v| !v.is_empty())
            .ok_or_else(|| format!("{flag} needs a value"))?;
        if flag == "--out" {
            args.out = Some(value.into());
            continue;
        }
        let list: Vec<String> = value
            .split(',')
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(String::from)
            .collect();
        if list.is_empty() {
            return Err(format!("{flag} needs a value"));
        }
        if flag == "--layers" {
            args.layers = Some(list);
        } else {
            args.lifecycles = Some(list);
        }
    }
    Ok(args)
}

struct Server<'a> {
    config: KitConfig,
    env: Env<'a>,
}

impl Server<'_> {
    async fn call(&self, name: &str, mut args: Value) -> Result<Value, String> {
        let config = &self.config;
        let reply = if config.hosted {
            if let Some(project) = &config.project_id {
                args["project_id"] = json!(project);
            }
            let token = read_token(config, self.env);
            mcp_call(&config.api, &token, name, args, TIMEOUT_MS).await
        } else {
            let project = config.project_id.as_deref();
            mcp_call_local(&config.api, project, name, args, TIMEOUT_MS).await
        }
        .map_err(|e| format!("{} (server {})", e.message, config.api))?;
        Ok(reply.get("data").cloned().unwrap_or(reply))
    }
}

/// The items of `key` in a page, and the cursor of the page after it.
fn page(mut data: Value, key: &str) -> Result<(Vec<Value>, Option<String>), String> {
    let next = data["nextCursor"].as_str().map(String::from);
    match data[key].take() {
        Value::Array(items) => Ok((items, next)),
        _ => Err(format!("the reply has no {key}")),
    }
}

fn written(e: std::io::Error) -> String {
    format!("cannot write the export: {e}")
}

/// Appends the items not seen before, comma separated.
fn append(
    to: &mut (dyn Write + Send),
    item: &Value,
    seen: &mut HashSet<String>,
) -> Result<(), String> {
    let id = item["id"].as_str().ok_or("an item has no id")?;
    if seen.insert(id.to_owned()) {
        let comma = if seen.len() > 1 { "," } else { "" };
        write!(to, "{comma}\n{item}").map_err(written)?;
    }
    Ok(())
}

/// Writes `{project, revision, nodes, edges}` as the pages arrive. `revision` is the one of the
/// first page, so a later `graph_changed_since` misses nothing. Returns how many bodies the server
/// had to cut.
async fn stream(
    server: &Server<'_>,
    args: &ExportArgs,
    to: &mut (dyn Write + Send),
) -> Result<usize, String> {
    let retired = args.lifecycles.iter().flatten().any(|l| l != "active");
    let node_reads: Vec<Option<Vec<String>>> = match &args.layers {
        Some(layers) => layers
            .chunks(LAYERS_PER_CALL)
            .map(|c| Some(c.to_vec()))
            .collect(),
        None => vec![None, Some(vec!["documents".into()])],
    };
    let (mut nodes, mut cut, mut started) = (HashSet::new(), 0, false);
    for layers in node_reads {
        let mut cursor: Option<String> = None;
        loop {
            let mut call = json!({"limit": 300});
            if let Some(layers) = &layers {
                call["layers"] = json!(layers);
            }
            if let Some(lifecycles) = &args.lifecycles {
                call["lifecycles"] = json!(lifecycles);
            }
            if args.skeleton {
                call["fields"] = json!("skeleton");
            }
            if let Some(cursor) = &cursor {
                call["cursor"] = json!(cursor);
            }
            let data = server.call("query_graph", call).await?;
            if !started {
                let project = json!(server.config.project_id);
                let revision = &data["revision"];
                write!(
                    to,
                    "{{\"project\":{project},\"revision\":{revision},\"nodes\":["
                )
                .map_err(written)?;
                started = true;
            }
            let (items, next) = page(data, "nodes")?;
            for mut node in items {
                if node["bodyTruncated"] == true {
                    // A node read alone has more room for its body.
                    let call = json!({"node_id": node["id"], "include_inactive": retired});
                    let alone = server.call("get_graph_node", call).await?["node"].take();
                    if alone.is_object() && alone["bodyTruncated"] != true {
                        node = alone;
                    } else {
                        cut += 1;
                    }
                }
                append(to, &node, &mut nodes)?;
            }
            cursor = next;
            if cursor.is_none() {
                break;
            }
        }
    }
    write!(to, "\n],\"edges\":[").map_err(written)?;
    let mut edges = HashSet::new();
    for layers in EDGE_READS {
        let mut cursor: Option<String> = None;
        loop {
            let mut call = json!({"limit": 300, "include_inactive": retired});
            if !layers.is_empty() {
                call["layers"] = json!(layers);
            }
            if let Some(cursor) = &cursor {
                call["cursor"] = json!(cursor);
            }
            let (items, next) = page(server.call("query_graph_edges", call).await?, "edges")?;
            for edge in items {
                let exported = |end: &str| edge[end].as_str().is_some_and(|id| nodes.contains(id));
                if edge["lifecycle"].as_str().unwrap_or("active") == "active"
                    && exported("from")
                    && exported("to")
                {
                    append(to, &edge, &mut edges)?;
                }
            }
            cursor = next;
            if cursor.is_none() {
                break;
            }
        }
    }
    writeln!(to, "\n]}}").map_err(written)?;
    to.flush().map_err(written)?;
    Ok(cut)
}

/// Exports the graph of the repository at or above `cwd` to `args.out`, else to `stdout`. Returns
/// how many bodies were cut.
/// INV: `args.out` is replaced only by a complete export.
pub async fn export_in(
    cwd: &Path,
    env: Env<'_>,
    args: &ExportArgs,
    stdout: &mut (dyn Write + Send),
) -> Result<usize, String> {
    let root = find_root(cwd)
        .ok_or("no .cboard.json found; run `cboard connect --project <uuid>` in this repository")?;
    let config = resolve_config(env, &root, true).map_err(|e| e.to_string())?;
    let server = Server { config, env };
    let Some(out) = &args.out else {
        return stream(&server, args, stdout).await;
    };
    let out = cwd.join(out);
    let mut temp = out.clone().into_os_string();
    temp.push(format!(".{}.tmp", std::process::id()));
    let temp = PathBuf::from(temp);
    let file = std::fs::File::create_new(&temp).map_err(written)?;
    let mut to = BufWriter::new(file);
    let done = stream(&server, args, &mut to).await;
    // Closed before the rename, which Windows needs.
    drop(to);
    let done = done.and_then(|cut| {
        std::fs::rename(&temp, &out).map_err(written)?;
        Ok(cut)
    });
    if done.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    done
}

/// Exit 0, 1 when the export fails, 2 on bad arguments.
pub async fn run_export(argv: &[String]) -> i32 {
    let args = match parse_export_args(argv) {
        Ok(args) => args,
        Err(e) => {
            eprintln!("cboard graph export: {e}\n{USAGE}");
            return 2;
        }
    };
    let cwd = std::env::current_dir().unwrap_or_default();
    let root = find_root(&cwd).unwrap_or_else(|| cwd.clone());
    let env = super::util::dotenv_env(&root);
    match export_in(&cwd, &*env, &args, &mut std::io::stdout()).await {
        Ok(cut) => {
            if cut > 0 {
                eprintln!(
                    "cboard graph export: {cut} bodies were too long and are cut (bodyTruncated)"
                );
            }
            0
        }
        Err(e) => {
            eprintln!("cboard graph export: {e}");
            1
        }
    }
}
