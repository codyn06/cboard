use super::*;
use std::time::{Duration, Instant};

/// A box in the row from `lo` to `hi`, or in the column when `axis` is `Y`.
fn along(axis: Axis, lo: f64, hi: f64) -> Aabb {
    match axis {
        Axis::X => Aabb::from_xywh(lo, 0.0, hi - lo, 40.0),
        Axis::Y => Aabb::from_xywh(0.0, lo, 40.0, hi - lo),
    }
}

fn cfg() -> SnapConfig {
    SnapConfig::new(1.0)
}

fn spans(r: &SnapResult, axis: Axis) -> Vec<(f64, f64)> {
    r.gaps
        .iter()
        .filter(|g| g.axis == axis)
        .map(|g| (g.from, g.to))
        .collect()
}

fn moved(axis: Axis, lo: f64, hi: f64, others: &[(f64, f64)]) -> SnapResult {
    let others: Vec<Aabb> = others.iter().map(|&(a, b)| along(axis, a, b)).collect();
    snap_move_spaced(along(axis, lo, hi), &others, &others, &cfg())
}

#[test]
fn a_moved_box_takes_the_gap_its_neighbours_have_after_or_before_them() {
    for axis in [Axis::X, Axis::Y] {
        let row = [(0.0, 50.0), (70.0, 120.0)];
        let after = moved(axis, 143.0, 203.0, &row);
        assert_eq!(range(&after.rect, axis), (140.0, 200.0), "{axis:?}");
        assert_eq!(spans(&after, axis), [(50.0, 70.0), (120.0, 140.0)]);

        let before = moved(axis, -84.0, -23.0, &row);
        assert_eq!(range(&before.rect, axis), (-81.0, -20.0), "{axis:?}");
        assert_eq!(spans(&before, axis), [(-20.0, 0.0), (50.0, 70.0)]);
    }
}

#[test]
fn a_box_between_two_centres_itself_with_equal_gaps() {
    for axis in [Axis::X, Axis::Y] {
        let r = moved(axis, 103.0, 157.0, &[(0.0, 50.0), (200.0, 250.0)]);
        assert_eq!(range(&r.rect, axis), (98.0, 152.0));
        let r = moved(axis, 101.0, 151.0, &[(0.0, 50.0), (200.0, 250.0)]);
        assert_eq!(range(&r.rect, axis), (100.0, 150.0));
        assert_eq!(spans(&r, axis), [(50.0, 100.0), (150.0, 200.0)]);
    }
}

#[test]
fn a_resized_edge_stops_at_the_matching_gap() {
    let row = [
        along(Axis::X, 0.0, 50.0),
        along(Axis::X, 70.0, 120.0),
        along(Axis::X, 300.0, 350.0),
    ];
    let right = snap_resize_spaced(
        along(Axis::X, 141.0, 283.0),
        Handle::E,
        4.0,
        &row,
        &row,
        &cfg(),
    );
    assert_eq!(range(&right.rect, Axis::X), (141.0, 280.0));
    assert_eq!(spans(&right, Axis::X), [(50.0, 70.0), (280.0, 300.0)]);
    let left = snap_resize_spaced(
        along(Axis::X, 143.0, 200.0),
        Handle::W,
        4.0,
        &row,
        &row,
        &cfg(),
    );
    assert_eq!(range(&left.rect, Axis::X), (140.0, 200.0));
}

#[test]
fn only_neighbours_in_the_same_row_count_and_alt_turns_it_off() {
    let row = [along(Axis::X, 0.0, 50.0), along(Axis::X, 70.0, 120.0)];
    let below = Aabb::from_xywh(143.0, 500.0, 60.0, 40.0);
    let r = snap_move_spaced(below, &row, &row, &cfg());
    assert_eq!(r.rect, below);
    assert!(r.gaps.is_empty());

    let off = SnapConfig {
        enabled: false,
        ..cfg()
    };
    let r = snap_move_spaced(along(Axis::X, 143.0, 203.0), &row, &row, &off);
    assert_eq!(range(&r.rect, Axis::X), (143.0, 203.0));
    assert!(r.gaps.is_empty());
}

#[test]
fn a_nearer_edge_wins_over_the_gap() {
    let row = [along(Axis::X, 0.0, 50.0), along(Axis::X, 70.0, 120.0)];
    let mut targets = row.to_vec();
    targets.push(Aabb::from_xywh(144.0, 200.0, 10.0, 10.0));
    let r = snap_move_spaced(along(Axis::X, 143.0, 203.0), &targets, &row, &cfg());
    assert_eq!(range(&r.rect, Axis::X), (144.0, 204.0));
    assert!(r.gaps.is_empty());
}

#[test]
fn spacing_stays_quick_with_thousands_of_neighbours() {
    let row: Vec<Aabb> = (0..20_000)
        .map(|i| along(Axis::X, f64::from(i) * 70.0, f64::from(i) * 70.0 + 50.0))
        .collect();
    let start = Instant::now();
    for i in 0..20 {
        let lo = 70.0 * 20_000.0 + f64::from(i) * 0.1;
        let r = snap_move_spaced(along(Axis::X, lo, lo + 50.0), &row, &row, &cfg());
        assert_eq!(range(&r.rect, Axis::X).0, 70.0 * 20_000.0);
    }
    // Comparing every pair would take minutes.
    assert!(
        start.elapsed() < Duration::from_secs(5),
        "{:?}",
        start.elapsed()
    );
}
