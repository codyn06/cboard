//! A frame's column guides, kept in its meta next to the grid's: `columns_shown`, `column_count`,
//! `column_margin` and `column_gutter` (world px).

use super::DesignScene;
use cboard_canvas::columns::{Columns, MAX_COLUMNS};
use cboard_canvas::flags::is_set;
use cboard_canvas::Aabb;
use serde_json::Value;

pub const COLUMNS_SHOWN: &str = "columns_shown";
pub const COLUMN_COUNT: &str = "column_count";
pub const COLUMN_MARGIN: &str = "column_margin";
pub const COLUMN_GUTTER: &str = "column_gutter";
pub const DEFAULT_COLUMNS: u32 = 12;
pub const DEFAULT_COLUMN_SPACE: f64 = 16.0;
pub const MAX_COLUMN_SPACE: f64 = 10_000.0;
/// Columns drawn narrower than this on screen are noise, as grid cells are.
const MIN_COLUMN_PX: f64 = 4.0;

pub fn columns_shown(meta: &Value) -> bool {
    is_set(meta, COLUMNS_SHOWN)
}

pub fn column_count(meta: &Value) -> u32 {
    meta.get(COLUMN_COUNT)
        .and_then(Value::as_f64)
        .filter(|v| *v >= 1.0)
        .map_or(DEFAULT_COLUMNS, |v| v.min(f64::from(MAX_COLUMNS)) as u32)
}

/// The margin or gutter under `key`.
pub fn column_space(meta: &Value, key: &str) -> f64 {
    meta.get(key)
        .and_then(Value::as_f64)
        .filter(|v| *v >= 0.0)
        .map_or(DEFAULT_COLUMN_SPACE, |v| v.min(MAX_COLUMN_SPACE))
}

/// The columns to show in a frame with this box, while they are on and readable at `zoom`.
pub fn frame_columns(meta: &Value, frame: &Aabb, zoom: f64) -> Option<Columns> {
    if !columns_shown(meta) {
        return None;
    }
    Columns::fit(
        frame.min.x,
        frame.width(),
        column_count(meta),
        column_space(meta, COLUMN_MARGIN),
        column_space(meta, COLUMN_GUTTER),
    )
    .filter(|c| c.width * zoom >= MIN_COLUMN_PX)
}

impl DesignScene {
    /// The columns a layer in `parent` snaps to: those of the nearest frame, while drawn.
    pub fn columns_inside(&self, parent: Option<&str>, zoom: f64) -> Option<Columns> {
        let frame = self.frame_around(parent?).filter(|f| !f.hidden)?;
        frame_columns(&frame.node.meta, &frame.world?, zoom)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn what_an_agent_writes_is_checked_before_use() {
        for off in [json!({}), json!({"columns_shown": 1}), json!([])] {
            assert!(!columns_shown(&off), "{off}");
        }
        for (given, used) in [
            (json!(3), 3),
            (json!(2.9), 2),
            (json!(1e300), 64),
            (json!(0), 12),
            (json!(-4), 12),
            (json!("4"), 12),
        ] {
            assert_eq!(
                column_count(&json!({ "column_count": given })),
                used,
                "{given}"
            );
        }
        for (given, used) in [
            (json!(0), 0.0),
            (json!(1e300), 10_000.0),
            (json!(-1), 16.0),
            (json!("8"), 16.0),
        ] {
            let meta = json!({ "column_gutter": given });
            assert_eq!(column_space(&meta, COLUMN_GUTTER), used, "{given}");
        }
        let frame = Aabb::from_xywh(0.0, 0.0, 400.0, 100.0);
        let wide = json!({"columns_shown": true, "column_margin": 300});
        assert_eq!(frame_columns(&wide, &frame, 1.0), None);
        let on = json!({"columns_shown": true});
        assert_eq!(frame_columns(&on, &frame, 1.0).map(|c| c.count), Some(12));
        assert_eq!(frame_columns(&on, &frame, 0.1), None);
    }
}
