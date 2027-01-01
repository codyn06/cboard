//! The column guides of a frame (#420): equal columns between two margins.

/// A frame never has more.
pub const MAX_COLUMNS: u32 = 64;

/// Where the columns stand along x, in world px.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Columns {
    /// The left edge of the first column.
    pub left: f64,
    pub width: f64,
    pub gutter: f64,
    pub count: u32,
}

impl Columns {
    /// `count` columns stretched across a frame at `x` that is `w` wide; `None` when the margins
    /// and gutters leave them no room.
    pub fn fit(x: f64, w: f64, count: u32, margin: f64, gutter: f64) -> Option<Self> {
        let count = count.clamp(1, MAX_COLUMNS);
        let (margin, gutter) = (margin.max(0.0), gutter.max(0.0));
        let width = (w - 2.0 * margin - f64::from(count - 1) * gutter) / f64::from(count);
        let left = x + margin;
        (left.is_finite() && width.is_finite() && width > 0.0).then_some(Self {
            left,
            width,
            gutter,
            count,
        })
    }

    /// The left and right edge of each column.
    pub fn bands(self) -> impl Iterator<Item = (f64, f64)> {
        (0..self.count).map(move |i| {
            let from = self.left + f64::from(i) * (self.width + self.gutter);
            (from, from + self.width)
        })
    }

    /// The smallest shift within `reach` that puts one of `edges` on a column edge.
    pub fn shift(self, edges: &[f64], reach: f64) -> Option<f64> {
        self.bands()
            .flat_map(|(from, to)| [from, to])
            .flat_map(|line| edges.iter().map(move |edge| line - edge))
            .filter(|d| d.abs() <= reach)
            .min_by(|a, b| a.abs().total_cmp(&b.abs()).then(a.total_cmp(b)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn columns_stretch_between_the_margins() {
        let c = Columns::fit(100.0, 340.0, 3, 20.0, 15.0).unwrap();
        assert_eq!(
            c.bands().collect::<Vec<_>>(),
            [(120.0, 210.0), (225.0, 315.0), (330.0, 420.0)]
        );
    }

    #[test]
    fn what_leaves_no_room_gives_no_columns() {
        for (count, margin, gutter) in [(3, 200.0, 0.0), (3, 0.0, 1e300), (64, 1e300, 1e300)] {
            assert_eq!(Columns::fit(0.0, 340.0, count, margin, gutter), None);
        }
        assert_eq!(Columns::fit(0.0, -5.0, 3, 0.0, 0.0), None);
        assert_eq!(Columns::fit(f64::NAN, 340.0, 3, 0.0, 0.0), None);
        let many = Columns::fit(0.0, 6400.0, u32::MAX, -3.0, -3.0).unwrap();
        assert_eq!((many.count, many.width), (MAX_COLUMNS, 100.0));
        assert_eq!(Columns::fit(0.0, 10.0, 0, 0.0, 0.0).unwrap().count, 1);
    }

    #[test]
    fn the_nearest_edge_in_reach_wins() {
        let c = Columns::fit(0.0, 340.0, 3, 20.0, 15.0).unwrap();
        // The left edge is 3 off a column, the right one 2 off.
        assert_eq!(c.shift(&[123.0, 208.0], 6.0), Some(2.0));
        assert_eq!(c.shift(&[113.0], 6.0), Some(-3.0));
        assert_eq!(c.shift(&[160.0], 6.0), None);
    }
}
