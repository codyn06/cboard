mod common;

use cboard_storage::workspaces::{get_root, set_root};
use common::Fixture;

#[test]
fn workspace_root_round_trips_rebinds_and_cascades_with_the_project() {
    let f = Fixture::new();
    let conn = f.db.writer();
    assert_eq!(get_root(&conn, &f.project).unwrap(), None);

    set_root(&conn, &f.project, "C:\\repo", f.tick()).unwrap();
    assert_eq!(
        get_root(&conn, &f.project).unwrap().as_deref(),
        Some("C:\\repo")
    );

    set_root(&conn, &f.project, "/other", f.tick()).unwrap();
    assert_eq!(
        get_root(&conn, &f.project).unwrap().as_deref(),
        Some("/other")
    );
    let rows: i64 = conn
        .query_row("SELECT count(*) FROM project_workspaces", [], |r| r.get(0))
        .unwrap();
    assert_eq!(rows, 1, "a rebind replaces the row");

    conn.execute("DELETE FROM projects WHERE id=?1", [&f.project])
        .unwrap();
    assert_eq!(get_root(&conn, &f.project).unwrap(), None);
}
