//! Device-size presets for frames.

use super::{create_node_ops, CanvasTool, DesignScene};
use cboard_canvas::{Aabb, Point};
use cboard_core::scene::{SceneNodeKind, SceneOp};
use serde_json::json;

#[derive(Debug)]
pub struct DevicePreset {
    /// Stable part of the element ids in the preset lists.
    pub id: &'static str,
    pub name: &'static str,
    pub w: f64,
    pub h: f64,
}

pub const DEVICE_PRESETS: &[DevicePreset] = &[
    preset("phone", "iPhone 16", 393.0, 852.0),
    preset("phone-large", "iPhone 16 Pro Max", 440.0, 956.0),
    preset("phone-small", "iPhone SE", 375.0, 667.0),
    preset("android", "Android phone", 412.0, 915.0),
    preset("tablet-small", "iPad mini", 744.0, 1133.0),
    preset("tablet", "iPad Air 11\"", 820.0, 1180.0),
    preset("tablet-large", "iPad Pro 13\"", 1032.0, 1376.0),
    preset("laptop", "Laptop", 1280.0, 800.0),
    preset("desktop", "Desktop", 1440.0, 900.0),
    preset("full-hd", "Full HD", 1920.0, 1080.0),
];

const fn preset(id: &'static str, name: &'static str, w: f64, h: f64) -> DevicePreset {
    DevicePreset { id, name, w, h }
}

/// A frame named after `preset`, of its size, centred on `center` of the page.
pub fn preset_frame_ops(
    preset: &DevicePreset,
    page: &str,
    center: Point,
    client_id: &str,
) -> Vec<SceneOp> {
    let local = Aabb::from_xywh(
        center.x - preset.w / 2.0,
        center.y - preset.h / 2.0,
        preset.w,
        preset.h,
    );
    let mut ops = create_node_ops(CanvasTool::Frame, page, &local, client_id).unwrap_or_default();
    if let Some(SceneOp::Create { meta, .. }) = ops.first_mut() {
        meta.insert("title".to_owned(), json!(preset.name));
    }
    ops
}

impl DesignScene {
    /// The writes giving frame `id` the size `w` by `h` at the same place.
    pub fn frame_size_ops(&self, id: &str, w: f64, h: f64) -> Option<Vec<SceneOp>> {
        let layer = self
            .get(id)
            .filter(|l| l.kind == Some(SceneNodeKind::Frame) && !l.locked)?;
        let old = layer.local?;
        if !w.is_finite() || !h.is_finite() {
            return None;
        }
        self.geometry_ops_keeping_children(id, &Aabb::from_xywh(old.min.x, old.min.y, w, h))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene::SceneNode;
    use serde_json::Value;

    fn scene() -> DesignScene {
        let node = |id: &str, kind: &str, parent: &str, meta: Value| SceneNode {
            id: id.into(),
            kind: kind.into(),
            parent: Some(parent.into()),
            position: 0,
            title: String::new(),
            text: String::new(),
            meta,
        };
        DesignScene::from_nodes(
            "page",
            false,
            &[
                node(
                    "f",
                    "Frame",
                    "page",
                    json!({"x": 10.0, "y": 20.0, "w": 300.0, "h": 200.0}),
                ),
                node(
                    "r",
                    "VectorPath",
                    "f",
                    json!({"x": 5.0, "y": 5.0, "w": 10.0, "h": 10.0}),
                ),
            ],
        )
    }

    fn sets(ops: &[SceneOp]) -> Vec<(String, String, f64)> {
        ops.iter()
            .map(|op| match op {
                SceneOp::SetMeta { node, key, value } => {
                    (node.clone(), key.clone(), value.as_f64().unwrap())
                }
                other => panic!("unexpected {other:?}"),
            })
            .collect()
    }

    #[test]
    fn the_presets_cover_phones_tablets_and_desktops_with_distinct_ids() {
        let ids: std::collections::HashSet<_> = DEVICE_PRESETS.iter().map(|p| p.id).collect();
        assert_eq!(ids.len(), DEVICE_PRESETS.len());
        assert!(DEVICE_PRESETS.iter().any(|p| p.w < 500.0));
        assert!(DEVICE_PRESETS.iter().any(|p| p.w > 700.0 && p.w < 1100.0));
        assert!(DEVICE_PRESETS.iter().any(|p| p.w > 1200.0));
    }

    #[test]
    fn a_preset_makes_a_named_frame_of_its_size_around_the_point() {
        let preset = DevicePreset {
            id: "phone",
            name: "Phone",
            w: 400.0,
            h: 800.0,
        };
        let ops = preset_frame_ops(&preset, "page", Point::new(500.0, 600.0), "c1");
        let [SceneOp::Create {
            kind,
            parent,
            client_id,
            meta,
            ..
        }] = ops.as_slice()
        else {
            panic!("one create, got {ops:?}");
        };
        assert_eq!(kind.as_str(), "Frame");
        assert_eq!(parent.as_deref(), Some("page"));
        assert_eq!(client_id.as_deref(), Some("c1"));
        assert_eq!(
            Value::Object(meta.clone()),
            json!({"x": 300.0, "y": 200.0, "w": 400.0, "h": 800.0, "title": "Phone"})
        );
    }

    #[test]
    fn a_frame_takes_a_new_size_in_place_and_its_contents_stay() {
        let ops = scene().frame_size_ops("f", 200.0, 300.0).unwrap();
        assert_eq!(
            sets(&ops),
            [
                ("f".into(), "w".into(), 200.0),
                ("f".into(), "h".into(), 300.0)
            ]
        );
        assert!(scene().frame_size_ops("r", 200.0, 300.0).is_none());
        assert!(scene().frame_size_ops("f", f64::NAN, 300.0).is_none());
    }
}
