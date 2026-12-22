//! Proofs of [`PendingStrokes`]: named cases, then every small interleaving of one client, its
//! server and its page reads, checked against a reference that is told the whole history.

use super::*;

const NB: &str = "1@1";
const PAGE: &str = "2@1";
const OTHER_PAGE: &str = "3@1";

/// The colours tell the strokes apart; everything else about them is the same.
const COLORS: [&str; 2] = ["#2563eb", "#dc2626"];

fn key(k: usize) -> String {
    format!("0193e4a0-0000-7000-8000-00000000000{k}")
}

fn meta(color: &str) -> Value {
    let samples = [
        Sample::new(100.0, 100.0, 0.5),
        Sample::new(140.0, 100.0, 0.5),
    ];
    notes::stroke_meta(&samples, 2.0, color, false, None).unwrap()
}

/// The notebook as the server has it: two pages, and on the first the saved strokes
/// `(id, client key, colour)`.
fn scene(saved: &[(&str, &str, &str)]) -> SceneResponse {
    let mut nodes = vec![
        json!({"id": NB, "kind": "NotebookDoc", "meta": {"title": "N", "format": "notebook"}}),
        json!({"id": PAGE, "kind": "SpatialCanvas", "parent": NB, "meta": {"template": "ruled"}}),
        json!({"id": OTHER_PAGE, "kind": "SpatialCanvas", "parent": NB, "position": 1, "meta": {"template": "ruled"}}),
        json!({"id": "4@1", "kind": "InkLayer", "parent": PAGE, "meta": {}}),
    ];
    for (i, (id, key, color)) in saved.iter().enumerate() {
        let mut meta = meta(color);
        meta["client_key"] = json!(key);
        nodes.push(
            json!({"id": id, "kind": "InkStroke", "parent": "4@1", "position": i, "meta": meta}),
        );
    }
    serde_json::from_value(json!({ "nodes": nodes })).unwrap()
}

/// What one client shows: its pages, and the strokes no read has settled.
#[derive(Clone)]
struct Client {
    pages: Vec<Page>,
    pending: PendingStrokes,
}

impl Client {
    fn open(resp: &SceneResponse) -> Self {
        Self {
            pages: notes::pages_of(resp, NB),
            pending: PendingStrokes::default(),
        }
    }

    fn draw(&mut self, key: &str, color: &str) {
        let stroke = local_stroke("new", &meta(color)).unwrap();
        self.pending.push(&mut self.pages, key, PAGE, stroke);
    }

    fn fail(&mut self, key: &str) {
        self.pending.fail(&mut self.pages, key);
    }

    /// A page read arrives: the pages are replaced, then merged.
    fn read(&mut self, resp: &SceneResponse, gen: u64) {
        self.pages = notes::pages_of(resp, NB);
        self.pending.merge(&mut self.pages, resp, gen);
    }

    fn ids(&self) -> Vec<&str> {
        self.pages[0]
            .strokes
            .iter()
            .map(|s| s.id.as_str())
            .collect()
    }

    /// Ids on the page, with every unsaved one as "pending".
    fn shown(&self) -> Vec<&str> {
        let short = |id| if is_pending(id) { "pending" } else { id };
        self.ids().into_iter().map(short).collect()
    }
}

#[test]
fn a_new_stroke_shows_at_once_and_stays_through_stale_reads() {
    let before = scene(&[]);
    let mut c = Client::open(&before);
    c.draw(&key(0), COLORS[0]);
    assert_eq!(c.shown(), ["pending"], "shown as soon as the pen lifts");
    assert!(!c.pending.is_empty());
    let drawn = c.pages[0].strokes[0].clone();
    // Read 1 began before the stroke; reads 2 and 3 before the server had it.
    for gen in 1..=3 {
        c.read(&before, gen);
        assert_eq!(
            c.pages[0].strokes,
            std::slice::from_ref(&drawn),
            "read {gen}"
        );
        assert!(c.pages[1].strokes.is_empty(), "on its own page only");
    }
    // The reply came while read 3 was the newest: read 3 may be older than the write.
    c.pending.confirm(&key(0), 3);
    c.read(&before, 3);
    assert_eq!(
        c.pages[0].strokes,
        [drawn],
        "confirmed, but this read is stale"
    );
}

#[test]
fn a_read_that_holds_the_saved_stroke_replaces_the_shown_one() {
    let mut c = Client::open(&scene(&[]));
    c.draw(&key(0), COLORS[0]);
    c.pending.confirm(&key(0), 1);
    assert_eq!(
        c.shown(),
        ["pending"],
        "the reply alone changes nothing on the page"
    );
    c.read(&scene(&[("9@1", &key(0), COLORS[0])]), 2);
    assert_eq!(c.shown(), ["9@1"]);
    assert!(c.pending.is_empty());
}

#[test]
fn a_key_seen_before_the_reply_never_draws_the_stroke_twice() {
    let saved = scene(&[("9@1", &key(0), COLORS[0])]);
    let mut c = Client::open(&scene(&[]));
    c.draw(&key(0), COLORS[0]);
    assert_eq!(c.shown(), ["pending"]);
    c.read(&saved, 1);
    assert_eq!(c.shown(), ["9@1"], "one copy, the saved one");
    assert!(c.pending.is_empty());
    // The late reply finds nothing to do.
    c.pending.confirm(&key(0), 1);
    assert_eq!(c.shown(), ["9@1"]);
    c.read(&saved, 2);
    assert_eq!(c.shown(), ["9@1"]);
}

#[test]
fn two_identical_strokes_are_told_apart_by_their_keys() {
    let mut c = Client::open(&scene(&[]));
    c.draw(&key(0), COLORS[0]);
    c.draw(&key(1), COLORS[0]);
    assert_eq!(c.shown(), ["pending", "pending"]);
    assert_ne!(c.ids()[0], c.ids()[1], "each has its own id");
    // The server has only the first so far: the second stays.
    c.read(&scene(&[("9@1", &key(0), COLORS[0])]), 1);
    assert_eq!(c.shown(), ["9@1", "pending"]);
    c.read(
        &scene(&[("9@1", &key(0), COLORS[0]), ("10@1", &key(1), COLORS[0])]),
        2,
    );
    assert_eq!(c.shown(), ["9@1", "10@1"]);
    assert!(c.pending.is_empty());
}

#[test]
fn a_failed_stroke_goes_at_once_and_takes_nothing_else_with_it() {
    let server = scene(&[("9@1", "someone-elses-key", COLORS[0])]);
    let mut c = Client::open(&server);
    c.draw(&key(0), COLORS[0]);
    let without = c.pages.clone();
    c.draw(&key(1), COLORS[0]);
    assert_eq!(c.shown(), ["9@1", "pending", "pending"]);
    c.fail(&key(1));
    assert_eq!(
        c.pages, without,
        "only the failed one, with no read in between"
    );
    c.read(&server, 1);
    assert_eq!(
        c.shown(),
        ["9@1", "pending"],
        "a read does not bring it back"
    );
    // Failing it again, or a key that was never here, changes nothing.
    let same = c.pages.clone();
    c.fail(&key(1));
    c.fail("unknown");
    assert_eq!(c.pages, same);
    c.fail(&key(0));
    assert_eq!(c.shown(), ["9@1"]);
    assert!(c.pending.is_empty());
}

/// The connection can drop after the server saved the stroke: the saved copy is the server's.
#[test]
fn a_failure_after_a_read_showed_the_stroke_keeps_the_saved_copy() {
    let saved = scene(&[("9@1", &key(0), COLORS[0])]);
    let mut c = Client::open(&scene(&[]));
    c.draw(&key(0), COLORS[0]);
    assert_eq!(c.shown(), ["pending"]);
    c.read(&saved, 1);
    c.fail(&key(0));
    assert_eq!(c.shown(), ["9@1"]);
}

#[test]
fn a_confirmed_stroke_deleted_elsewhere_is_gone_with_the_next_read() {
    let mut c = Client::open(&scene(&[]));
    c.draw(&key(0), COLORS[0]);
    c.draw(&key(1), COLORS[1]);
    c.pending.confirm(&key(0), 4);
    assert_eq!(c.shown(), ["pending", "pending"]);
    // Undone or deleted before any read saw it. Read 5 began after the reply, so it wins.
    c.read(&scene(&[]), 5);
    assert_eq!(c.shown(), ["pending"], "the other stroke has no reply yet");
    assert_eq!(c.pages[0].strokes[0].color, COLORS[1]);
}

#[test]
fn a_confirmed_stroke_cannot_be_erased_or_picked_until_a_read_holds_it() {
    let none = HashSet::new();
    let on_it = (120.0, 100.0);
    let around = [(50.0, 50.0), (200.0, 50.0), (200.0, 150.0), (50.0, 150.0)];
    // The view skips a hit whose id starts with `pending-`; lasso and click pick do it here.
    let reach = |p: &Page| {
        let erasable = erase_at(p, &none, &[on_it], ERASER_TOL)
            .into_iter()
            .filter(|id| !is_pending(id))
            .count();
        let picked = usize::from(stroke_at(p, &none, on_it).is_some());
        (erasable, picked, lasso_select(p, &none, &around).len())
    };
    let mut c = Client::open(&scene(&[]));
    c.draw(&key(0), COLORS[0]);
    assert_eq!(
        (c.shown(), reach(&c.pages[0])),
        (vec!["pending"], (0, 0, 0))
    );
    c.pending.confirm(&key(0), 1);
    assert_eq!(
        (c.shown(), reach(&c.pages[0])),
        (vec!["pending"], (0, 0, 0))
    );
    c.read(&scene(&[]), 1);
    assert_eq!(
        (c.shown(), reach(&c.pages[0])),
        (vec!["pending"], (0, 0, 0))
    );
    c.read(&scene(&[("9@1", &key(0), COLORS[0])]), 2);
    assert_eq!((c.shown(), reach(&c.pages[0])), (vec!["9@1"], (1, 1, 1)));
}

/// Another notebook's pages can be read in between: the stroke is not drawn there and is not lost.
#[test]
fn a_stroke_waits_while_its_page_is_not_open() {
    let mut c = Client::open(&scene(&[]));
    c.draw(&key(0), COLORS[0]);
    let mut elsewhere = scene(&[]);
    elsewhere.nodes.retain(|n| n.id != PAGE);
    c.read(&elsewhere, 1);
    assert!(c.pages.iter().all(|p| p.strokes.is_empty()));
    c.read(&scene(&[]), 2);
    assert_eq!(c.shown(), ["pending"]);
}

// ---- Every small interleaving ------------------------------------------------------------------

/// One step of the client (C) or its server (S). At most one read is open, as in the view: a new one
/// replaces it.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Ev {
    /// C: the pen lifts on stroke k; its write is sent.
    Draw(usize),
    /// S: takes the write of stroke k.
    Commit(usize),
    /// C: hears that the write was accepted.
    ReplyOk(usize),
    /// C: hears an error; the server may have taken the write all the same.
    ReplyErr(usize),
    /// S: stroke k is deleted, by someone else or by an undo.
    Delete(usize),
    /// C: a page read begins.
    ReadStart,
    /// S: answers the open read with what it has now.
    Answer,
    /// C: the answer arrives.
    Deliver,
}
use Ev::*;

/// The reference. It looks at the whole history, in the order things really happened, so it needs no
/// read numbers and no list that is kept up to date.
mod oracle {
    use super::*;

    pub fn at(log: &[Ev], ev: Ev) -> Option<usize> {
        log.iter().position(|e| *e == ev)
    }

    /// The strokes the server has after `log`.
    pub fn on_server(log: &[Ev]) -> Vec<usize> {
        (0..COLORS.len())
            .filter(|k| at(log, Commit(*k)).is_some() && at(log, Delete(*k)).is_none())
            .collect()
    }

    /// The open read: when it began, and its answer once the server has given one.
    pub fn open_read(log: &[Ev]) -> Option<(usize, Option<Vec<usize>>)> {
        let began = log.iter().rposition(|e| *e == ReadStart)?;
        if log[began..].contains(&Deliver) {
            return None;
        }
        let answer = log[began..].iter().position(|e| *e == Answer);
        Some((began, answer.map(|i| on_server(&log[..began + i]))))
    }

    /// The reads that reached the page: when each began, and the strokes it held.
    pub fn delivered(log: &[Ev]) -> Vec<(usize, Vec<usize>)> {
        (0..log.len())
            .filter(|t| log[*t] == Deliver)
            .map(|t| open_read(&log[..t]).expect("an open read"))
            .map(|(began, answer)| (began, answer.expect("answered")))
            .collect()
    }

    /// What must be on the page after `log`: the saved strokes, then the unsaved ones.
    pub fn shown(log: &[Ev]) -> (Vec<usize>, Vec<usize>) {
        let reads = delivered(log);
        let saved = reads.last().map(|r| r.1.clone()).unwrap_or_default();
        let settled = |k: usize| {
            at(log, ReplyErr(k)).is_some()
                || reads.iter().any(|(began, held)| {
                    held.contains(&k) || at(log, ReplyOk(k)).is_some_and(|reply| reply < *began)
                })
        };
        let unsaved = (0..COLORS.len())
            .filter(|k| at(log, Draw(*k)).is_some() && !settled(*k))
            .collect();
        (saved, unsaved)
    }
}

/// The steps that can come after `log`, with at most `strokes` strokes and `reads` reads.
fn next(log: &[Ev], strokes: usize, reads: usize) -> Vec<Ev> {
    let had = |ev| oracle::at(log, ev).is_some();
    let mut out = Vec::new();
    for k in 0..strokes {
        let replied = had(ReplyOk(k)) || had(ReplyErr(k));
        if !had(Draw(k)) {
            if k == 0 || had(Draw(k - 1)) {
                out.push(Draw(k));
            }
            continue;
        }
        if !had(Commit(k)) && !replied {
            out.push(Commit(k));
        }
        if had(Commit(k)) && !replied {
            out.push(ReplyOk(k));
        }
        if !replied {
            out.push(ReplyErr(k));
        }
        if had(Commit(k)) && !had(Delete(k)) {
            out.push(Delete(k));
        }
    }
    if log.iter().filter(|e| **e == ReadStart).count() < reads {
        out.push(ReadStart);
    }
    match oracle::open_read(log) {
        Some((_, None)) => out.push(Answer),
        Some((_, Some(_))) => out.push(Deliver),
        None => {}
    }
    out
}

/// Walks every history up to `depth` steps; `step` applies the last event of the log and checks.
/// Returns how many histories it checked.
fn explore<S: Clone>(
    state: &S,
    log: &mut Vec<Ev>,
    (strokes, reads, depth): (usize, usize, usize),
    step: &impl Fn(&mut S, &[Ev]),
) -> usize {
    let mut count = 0;
    if log.len() == depth {
        return count;
    }
    for ev in next(log, strokes, reads) {
        let mut after = state.clone();
        log.push(ev);
        step(&mut after, log);
        count += 1 + explore(&after, log, (strokes, reads, depth), step);
        log.pop();
    }
    count
}

/// What the owner sees, without the reference: a stroke is never there twice, and one that neither
/// failed nor was deleted never leaves the page.
fn assert_no_flicker(saved: &[usize], unsaved: &[usize], log: &[Ev]) {
    for k in 0..COLORS.len() {
        let copies = saved.iter().chain(unsaved).filter(|s| **s == k).count();
        assert!(copies <= 1, "stroke {k} is drawn {copies} times: {log:?}");
        let had = |ev| oracle::at(log, ev).is_some();
        if had(Draw(k)) && !had(ReplyErr(k)) && !had(Delete(k)) {
            assert_eq!(copies, 1, "stroke {k} left the page: {log:?}");
        }
    }
}

/// Every history of one stroke with three reads, and of two strokes with two reads cut at
/// `TWO_STROKE_DEPTH` steps.
const ONE_STROKE: (usize, usize, usize) = (1, 3, usize::MAX);
const TWO_STROKES: (usize, usize, usize) = (2, 2, TWO_STROKE_DEPTH);
const TWO_STROKE_DEPTH: usize = 9;

#[test]
fn the_reference_itself_shows_each_stroke_once_and_never_drops_one() {
    for limits in [ONE_STROKE, TWO_STROKES] {
        let checked = explore(&(), &mut Vec::new(), limits, &|(), log| {
            let (saved, unsaved) = oracle::shown(log);
            assert_no_flicker(&saved, &unsaved, log);
        });
        assert!(checked > 1_000, "only {checked} histories");
    }
}

#[test]
fn pending_strokes_match_the_reference_over_every_small_interleaving() {
    // The server's answer for each set of strokes it can hold.
    let answer = |held: &[usize]| {
        let ids = ["20@1", "21@1"];
        let keys = [key(0), key(1)];
        let saved: Vec<_> = held
            .iter()
            .map(|k| (ids[*k], keys[*k].as_str(), COLORS[*k]))
            .collect();
        scene(&saved)
    };
    let answers = [answer(&[]), answer(&[0]), answer(&[1]), answer(&[0, 1])];
    let step = |(client, gen): &mut (Client, u64), log: &[Ev]| {
        match *log.last().unwrap() {
            Draw(k) => client.draw(&key(k), COLORS[k]),
            ReplyOk(k) => client.pending.confirm(&key(k), *gen),
            ReplyErr(k) => client.fail(&key(k)),
            ReadStart => *gen += 1,
            Deliver => {
                let (_, held) = oracle::delivered(log).pop().unwrap();
                let set = usize::from(held.contains(&0)) + 2 * usize::from(held.contains(&1));
                client.read(&answers[set], *gen);
            }
            Commit(_) | Delete(_) | Answer => {}
        }
        let shown = |pending: bool| -> Vec<usize> {
            let mut v: Vec<usize> = client.pages[0]
                .strokes
                .iter()
                .filter(|s| is_pending(&s.id) == pending)
                .map(|s| COLORS.iter().position(|c| *c == s.color).unwrap())
                .collect();
            v.sort_unstable();
            v
        };
        let (saved, unsaved) = (shown(false), shown(true));
        assert_no_flicker(&saved, &unsaved, log);
        assert_eq!(client.pending.is_empty(), unsaved.is_empty(), "{log:?}");
        assert_eq!(
            (saved, unsaved),
            oracle::shown(log),
            "(saved, unsaved) after {log:?}"
        );
    };
    for limits in [ONE_STROKE, TWO_STROKES] {
        let start = (Client::open(&answers[0]), 0);
        let checked = explore(&start, &mut Vec::new(), limits, &step);
        assert!(checked > 1_000, "only {checked} histories");
    }
}
