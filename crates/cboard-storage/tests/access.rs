mod common;

use cboard_core::{
    policy::{Action, Surface},
    time::Timestamp,
};
use cboard_storage::{
    access::{authorize, list_projects, AccessError, Agent, Principal},
    projects, tokens,
};
use common::Local;
use serde_json::Value;
use std::collections::HashMap;

fn status(r: Result<impl std::fmt::Debug, AccessError>) -> (u16, &'static str) {
    match r {
        Err(AccessError::Denied { status, code, .. }) => (status, code),
        other => panic!("expected a denial, got {other:?}"),
    }
}

fn az(
    l: &Local,
    who: &Principal,
    project: &str,
    action: Action,
) -> Result<cboard_storage::access::ProjectAccess, AccessError> {
    authorize(&l.db.writer(), l.tick(), who, project, action, None)
}

/// Every row of the 1a Cedar truth table (10752 rows, forbids included), decided through real
/// projects, memberships and tokens.
#[test]
fn access_authorize_matches_the_policy_truth_table() {
    let l = Local::new();
    let outsider = l.new_user();
    let home = l.project_for(&outsider, "home", "private");
    let (viewer, editor) = (l.new_user(), l.new_user());
    let mut targets: HashMap<bool, String> = HashMap::new();
    for public in [false, true] {
        let p = l.project_for(
            &l.user.clone(),
            if public { "pub" } else { "priv" },
            if public { "public" } else { "private" },
        );
        l.add_member(&p, &viewer, "viewer");
        l.add_member(&p, &editor, "editor");
        targets.insert(public, p);
    }
    let mut agents: HashMap<(bool, bool, bool, String), Principal> = HashMap::new();
    let table: Value = serde_json::from_str(include_str!("fixtures/truth-table.json")).unwrap();
    let (mut checked, mut allowed) = (0, 0);
    for r in table["rows"].as_array().unwrap() {
        let (kind, action) = (r[0].as_str().unwrap(), r[1].as_str().unwrap());
        let (public, member, writer) = (
            r[2].as_bool().unwrap(),
            r[3].as_bool().unwrap(),
            r[4].as_bool().unwrap(),
        );
        let (scopes, surface, expected) = (
            r[5].as_str().unwrap(),
            r[6].as_str().unwrap(),
            r[7].as_bool().unwrap(),
        );
        let project = &targets[&public];
        let principal = match kind {
            // Anonymous callers have no membership, whatever the row says; the policy must not care.
            "anonymous" => Principal::Anonymous,
            "human" => {
                if writer && !member {
                    continue;
                }
                let id = if !member {
                    &outsider
                } else if writer {
                    &editor
                } else {
                    &viewer
                };
                Principal::Human { id: id.clone() }
            }
            _ => {
                // Tokens always carry at least one scope (trigger agent_grants_scopes).
                if (writer && !member) || scopes.is_empty() {
                    continue;
                }
                agents
                    .entry((public, member, writer, scopes.to_owned()))
                    .or_insert_with(|| {
                        let list: Vec<&str> = scopes.split(',').filter(|s| !s.is_empty()).collect();
                        if !member {
                            l.agent(&home, &outsider, &list)
                        } else {
                            l.agent(project, if writer { &editor } else { &viewer }, &list)
                        }
                    })
                    .clone()
            }
        };
        let surface: Surface = surface.parse().unwrap();
        let got = authorize(
            &l.db.writer(),
            l.now(),
            &principal,
            project,
            action.parse().unwrap(),
            Some(surface),
        );
        assert_eq!(got.is_ok(), expected, "{r}");
        if let Err(e) = &got {
            assert!(
                matches!(
                    e,
                    AccessError::Denied {
                        status: 403 | 404,
                        ..
                    }
                ),
                "{r}: {e:?}"
            );
        }
        checked += 1;
        allowed += usize::from(expected);
    }
    assert!(
        checked > 8_000 && allowed > 1_000,
        "{checked} rows, {allowed} allowed"
    );
}

#[test]
fn access_denials_distinguish_visible_from_hidden_projects() {
    let l = Local::new();
    let private = l.project("private");
    let public = l.project_for(&l.user.clone(), "public", "public");
    let anon = Principal::Anonymous;
    assert_eq!(
        status(az(&l, &anon, &private, Action::GraphRead)),
        (404, "not_found")
    );
    assert!(az(&l, &anon, &public, Action::GraphRead).is_ok());
    assert!(az(&l, &anon, &public, Action::BoardRead).is_ok());
    assert_eq!(
        status(az(&l, &anon, &public, Action::GraphContribute)),
        (403, "forbidden")
    );
    assert_eq!(
        status(az(&l, &anon, &public, Action::BoardWrite)),
        (403, "forbidden")
    );
    assert_eq!(
        status(az(&l, &anon, &public, Action::JournalRead)),
        (404, "not_found")
    );
    assert_eq!(
        status(az(&l, &anon, &public, Action::JournalWrite)),
        (404, "not_found")
    );
    let stranger = Principal::Human { id: l.new_user() };
    assert!(az(&l, &stranger, &public, Action::GraphRead).is_ok());
    assert_eq!(
        status(az(&l, &stranger, &private, Action::GraphRead)),
        (404, "not_found")
    );
    assert_eq!(
        status(az(&l, &stranger, &public, Action::GraphPublish)),
        (403, "forbidden")
    );
    assert_eq!(
        status(az(&l, &l.human(), &l.ids_str(), Action::GraphRead)),
        (404, "not_found")
    );
    assert_eq!(
        status(az(&l, &l.human(), "not-a-uuid", Action::GraphRead)),
        (404, "not_found")
    );
    // Upper-case ids from a URL resolve to the stored lower-case project.
    assert_eq!(
        az(&l, &l.human(), &private.to_uppercase(), Action::GraphRead)
            .unwrap()
            .id,
        private
    );
}

#[test]
fn access_read_context_and_project_fields() {
    let l = Local::new();
    let p = l.project_for(&l.user.clone(), "Fields", "public");
    let human = az(&l, &l.human(), &p, Action::GraphRead).unwrap();
    assert!(human.read_context && !human.archived);
    assert_eq!(
        (
            human.title.as_str(),
            human.visibility.as_str(),
            human.owner_id.as_str()
        ),
        ("Fields", "public", l.user.as_str())
    );
    assert!(
        !az(&l, &Principal::Anonymous, &p, Action::GraphRead)
            .unwrap()
            .read_context
    );
    let graph = l.agent(&p, &l.user.clone(), &["graph:read"]);
    let board = l.agent(&p, &l.user.clone(), &["board:read"]);
    assert!(az(&l, &graph, &p, Action::GraphRead).unwrap().read_context);
    assert!(
        !az(&l, &board, &p, Action::GraphRead).unwrap().read_context,
        "public read, but no code context"
    );
    let j = human.to_json();
    for k in [
        "id",
        "title",
        "visibility",
        "readContext",
        "owner_id",
        "archived",
    ] {
        assert!(j.get(k).is_some(), "{k}");
    }
}

#[test]
fn access_archived_projects_stay_readable_and_refuse_writes_after_the_policy() {
    let l = Local::new();
    let p = l.project("Frozen");
    let stranger = Principal::Human { id: l.new_user() };
    let agent = l.agent(
        &p,
        &l.user.clone(),
        &["graph:contribute", "board:write", "graph:read"],
    );
    projects::archive(&l.db, &l.ids, l.tick(), &l.user, &p).unwrap();
    assert!(az(&l, &l.human(), &p, Action::GraphRead).unwrap().archived);
    let human = l.human();
    let write = |a, s| authorize(&l.db.writer(), l.tick(), &human, &p, a, s);
    assert_eq!(
        status(write(Action::GraphPublish, None)),
        (409, "PROJECT_ARCHIVED")
    );
    assert_eq!(
        status(write(Action::JournalWrite, Some(Surface::Human))),
        (409, "PROJECT_ARCHIVED")
    );
    assert_eq!(
        status(az(&l, &agent, &p, Action::GraphContribute)),
        (409, "PROJECT_ARCHIVED")
    );
    // The policy runs first: an outsider still gets 404, a forbidden action still 403.
    assert_eq!(
        status(az(&l, &stranger, &p, Action::GraphContribute)),
        (404, "not_found")
    );
    assert_eq!(
        status(az(&l, &l.human(), &p, Action::GraphContribute)),
        (403, "forbidden")
    );
}

#[test]
fn access_tokens_that_stop_being_valid_are_401() {
    let l = Local::new();
    let p = l.project("P");
    let t = tokens::issue(
        &l.db,
        &l.ids,
        l.tick(),
        &l.user,
        &p,
        "x",
        &["graph:read".to_owned()],
        1,
    )
    .unwrap();
    let id = t["id"].as_str().unwrap();
    let Principal::Agent(base) = l.agent(&p, &l.user.clone(), &["graph:read"]) else {
        unreachable!()
    };
    // Build the principal the way authenticate does.
    let header = format!("Bearer {}", t["token"].as_str().unwrap());
    let who = cboard_storage::access::authenticate(&l.db.writer(), l.tick(), Some(&header), None)
        .unwrap();
    assert!(az(&l, &who, &p, Action::GraphRead).is_ok());
    // Expired.
    let late = Timestamp::from_unix_ms(l.now().unix_ms() + 2 * 86_400_000);
    assert_eq!(
        status(authorize(
            &l.db.writer(),
            late,
            &who,
            &p,
            Action::GraphRead,
            None
        )),
        (401, "invalid_token")
    );
    // Revoked.
    assert!(tokens::revoke(&l.db, l.tick(), &l.user, &p, id).unwrap());
    assert_eq!(
        status(az(&l, &who, &p, Action::GraphRead)),
        (401, "invalid_token")
    );
    // Forged ids, malformed ids.
    let forged = Principal::Agent(Agent {
        token_id: l.ids_str(),
        ..base.clone()
    });
    assert_eq!(
        status(az(&l, &forged, &p, Action::GraphRead)),
        (401, "invalid_token")
    );
    let malformed = Principal::Agent(Agent {
        grant_id: "x".into(),
        ..base
    });
    assert_eq!(
        status(az(&l, &malformed, &p, Action::GraphRead)),
        (401, "invalid_token")
    );
}

#[test]
fn access_a_token_for_another_project_only_reads_public_projects() {
    let l = Local::new();
    let (mine, other_public, other_private) = (
        l.project("mine"),
        l.project_for(&l.user.clone(), "pub", "public"),
        l.project("priv"),
    );
    let t = l.agent(
        &mine,
        &l.user.clone(),
        &["graph:read", "graph:contribute", "board:write"],
    );
    assert!(az(&l, &t, &mine, Action::GraphContribute).is_ok());
    assert!(az(&l, &t, &other_public, Action::GraphRead).is_ok());
    assert!(
        !az(&l, &t, &other_public, Action::GraphRead)
            .unwrap()
            .read_context
    );
    assert_eq!(
        status(az(&l, &t, &other_public, Action::GraphContribute)),
        (403, "forbidden")
    );
    assert_eq!(
        status(az(&l, &t, &other_private, Action::GraphRead)),
        (404, "not_found")
    );
}

#[test]
fn access_list_projects_shows_what_each_principal_may_read() {
    let l = Local::new();
    let other = l.new_user();
    let mine_private = l.project("mine private");
    let mine_public = l.project_for(&l.user.clone(), "mine public", "public");
    let their_public = l.project_for(&other, "their public", "public");
    let their_private = l.project_for(&other, "their private", "private");
    let ids = |v: Vec<cboard_storage::access::ProjectAccess>| -> Vec<String> {
        v.into_iter().map(|p| p.id).collect()
    };
    let mut want = vec![
        mine_private.clone(),
        mine_public.clone(),
        their_public.clone(),
    ];
    want.sort();
    let conn = l.db.writer();
    assert_eq!(
        ids(list_projects(&conn, l.now(), &l.human()).unwrap()),
        want
    );
    let mut public = vec![mine_public.clone(), their_public.clone()];
    public.sort();
    assert_eq!(
        ids(list_projects(&conn, l.now(), &Principal::Anonymous).unwrap()),
        public
    );
    drop(conn);
    // A token lists its own project only.
    let t = l.agent(&mine_private, &l.user.clone(), &["graph:read"]);
    assert_eq!(
        ids(list_projects(&l.db.writer(), l.now(), &t).unwrap()),
        [mine_private]
    );
    let _ = their_private;
}

#[test]
fn local_agent_authorizes_owned_project_without_token() {
    let l = Local::new();
    let mine = l.project("mine");
    let local_agent = Principal::LocalAgent {
        id: "00000000-0000-7000-8000-000000000001".into(),
        user_id: l.user.clone(),
    };
    let read = az(&l, &local_agent, &mine, Action::GraphRead).unwrap();
    assert!(read.read_context);
    assert!(az(&l, &local_agent, &mine, Action::GraphContribute).is_ok());
    assert!(az(&l, &local_agent, &mine, Action::GraphPublish).is_ok());
    assert!(az(&l, &local_agent, &mine, Action::BoardRead).is_ok());
    assert_eq!(
        status(authorize(
            &l.db.writer(),
            l.now(),
            &local_agent,
            &mine,
            Action::BoardWrite,
            Some(Surface::Human),
        )),
        (403, "forbidden")
    );
    assert!(authorize(
        &l.db.writer(),
        l.now(),
        &local_agent,
        &mine,
        Action::BoardWrite,
        Some(Surface::Ai),
    )
    .is_ok());
    assert_eq!(
        local_agent.agent_id(),
        Some("00000000-0000-7000-8000-000000000001")
    );
    assert_eq!(local_agent.agent_scopes().unwrap().len(), 5);
}
