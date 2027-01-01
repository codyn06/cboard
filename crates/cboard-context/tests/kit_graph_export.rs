//! `cboard graph export`.

mod kit_support;

use std::path::Path;

use cboard_context::kit::graph_export::{export_in, parse_export_args, ExportArgs};
use kit_support::{env, mcp_ok, mcp_tool_error, repo, tool_name, Mock, Resp, PROJECT};
use serde_json::{json, Value};

fn argv(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| s.to_string()).collect()
}

/// Two node pages, then one edge page; `fail_edges` refuses the edge read.
async fn mock(fail_edges: bool) -> Mock {
    Mock::start(move |req| {
        let args = &req.body["params"]["arguments"];
        let data = |data: Value| mcp_ok(&json!({"data": data}));
        match tool_name(req).as_deref() {
            Some("query_graph") if args["layers"] == json!(["documents"]) => {
                data(json!({"nodes": [], "revision": 8}))
            }
            Some("query_graph") if args["cursor"].is_null() => data(
                json!({"nodes": [{"id": "a", "body": "cut", "bodyTruncated": true}], "revision": 7, "nextCursor": "a"}),
            ),
            Some("query_graph") => data(json!({"nodes": [{"id": "b"}], "revision": 8})),
            Some("get_graph_node") => data(json!({"node": {"id": "a", "body": "whole"}})),
            Some("query_graph_edges") if !fail_edges => data(json!({"edges": [
                {"id": "e1", "from": "a", "to": "b", "lifecycle": "active"},
                {"id": "e2", "from": "a", "to": "gone", "lifecycle": "active"},
                {"id": "e3", "from": "a", "to": "b", "lifecycle": "withdrawn"},
            ]})),
            Some("query_graph_edges") => mcp_tool_error(),
            _ => Resp::status(200),
        }
    })
    .await
}

fn local_repo(url: &str) -> tempfile::TempDir {
    repo(Some(json!({"projectId": PROJECT, "server": url})))
}

async fn export(dir: &Path, args: &ExportArgs) -> (Result<usize, String>, Vec<u8>) {
    let mut out = Vec::new();
    let done = export_in(dir, &env(&[]), args, &mut out).await;
    (done, out)
}

fn files(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

#[test]
fn parses_the_flags_and_refuses_the_rest() {
    let args = argv(&[
        "--out",
        "g.json",
        "--layers=research,planning",
        "--lifecycles",
        "active",
        "--skeleton",
    ]);
    let got = parse_export_args(&args).unwrap();
    assert_eq!(got.out.unwrap(), Path::new("g.json"));
    assert_eq!(got.layers.unwrap(), ["research", "planning"]);
    assert_eq!(got.lifecycles.unwrap(), ["active"]);
    assert!(got.skeleton);
    for bad in [
        &["--bogus"][..],
        &["file"],
        &["--out"],
        &["--out", "--skeleton"],
        &["--layers", ","],
        &["--skeleton=no"],
    ] {
        assert!(parse_export_args(&argv(bad)).is_err(), "{bad:?}");
    }
}

#[tokio::test]
async fn pages_nodes_then_edges_into_one_object() {
    let mock = mock(false).await;
    let dir = local_repo(&mock.url);
    let (done, out) = export(dir.path(), &ExportArgs::default()).await;
    assert_eq!(done, Ok(0));
    let got: Value = serde_json::from_slice(&out).unwrap();
    assert_eq!(
        got,
        json!({"project": PROJECT, "revision": 7,
            "nodes": [{"id": "a", "body": "whole"}, {"id": "b"}],
            "edges": [{"id": "e1", "from": "a", "to": "b", "lifecycle": "active"}]})
    );

    let args = ExportArgs {
        out: Some("g.json".into()),
        skeleton: true,
        lifecycles: Some(vec!["superseded".into()]),
        ..ExportArgs::default()
    };
    std::fs::write(dir.path().join("g.json"), "old").unwrap();
    let (done, printed) = export(dir.path(), &args).await;
    assert_eq!((done, printed.len()), (Ok(0), 0));
    let file = std::fs::read(dir.path().join("g.json")).unwrap();
    assert!(serde_json::from_slice::<Value>(&file).is_ok());
    assert_eq!(files(dir.path()), [".cboard.json", ".git", "g.json"]);
    let last = mock.requests().pop().unwrap();
    assert_eq!(last.body["params"]["arguments"]["include_inactive"], true);
    assert_eq!(last.project, PROJECT);
}

#[tokio::test]
async fn a_failed_export_leaves_no_file() {
    let mock = mock(true).await;
    let dir = local_repo(&mock.url);
    let args = ExportArgs {
        out: Some("g.json".into()),
        ..ExportArgs::default()
    };
    let (done, _) = export(dir.path(), &args).await;
    assert!(done.is_err());
    assert_eq!(files(dir.path()), [".cboard.json", ".git"]);
}
