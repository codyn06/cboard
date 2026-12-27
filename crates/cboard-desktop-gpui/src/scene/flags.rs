//! Hidden and locked layers on the canvas. The rule itself is [`cboard_canvas::flags`].

use super::{DesignScene, Layer};
use cboard_canvas::flags::{is_set, HIDDEN, LOCKED};
use cboard_canvas::Point;
use cboard_core::component::is_virtual;
use cboard_core::scene::SceneOp;
use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Flag {
    Hidden,
    Locked,
}

impl Flag {
    pub fn key(self) -> &'static str {
        match self {
            Self::Hidden => HIDDEN,
            Self::Locked => LOCKED,
        }
    }
}

impl DesignScene {
    /// Whether the canvas may select and change `id`: it is here, not hidden and not locked.
    pub fn is_pickable(&self, id: &str) -> bool {
        !is_virtual(id) && self.get(id).is_some_and(|l| !l.hidden && !l.locked)
    }

    /// The selected layers that dragging, nudging and the Delete key act on.
    pub fn pickable(&self, ids: &[String]) -> Vec<String> {
        ids.iter()
            .filter(|id| self.is_pickable(id))
            .cloned()
            .collect()
    }

    /// The selected layers that may be regrouped: hidden ones stay included.
    pub fn unlocked(&self, ids: &[String]) -> Vec<String> {
        ids.iter()
            .filter(|id| !is_virtual(id) && self.get(id).is_some_and(|l| !l.locked))
            .cloned()
            .collect()
    }

    /// The topmost layer a press at `p` can take: a locked layer lets it through.
    pub fn pick_at(&self, p: Point) -> Option<&Layer> {
        self.hits_at(p).find(|l| !l.locked)
    }

    /// Sets `flag` on the selected layers, or takes it off when all of them have it.
    pub fn flag_ops(&self, ids: &[String], flag: Flag) -> Vec<SceneOp> {
        let key = flag.key();
        let layers: Vec<&Layer> = self
            .effective_roots(ids)
            .iter()
            .filter_map(|id| self.get(id))
            .collect();
        let on = !layers.iter().all(|l| is_set(&l.node.meta, key));
        layers
            .into_iter()
            .filter(|l| is_set(&l.node.meta, key) != on)
            .map(|l| SceneOp::SetMeta {
                node: l.node.id.clone(),
                key: key.to_owned(),
                // Inside a copy, "off" overrides a layer its main hides.
                value: if on || is_virtual(&l.node.id) {
                    Value::Bool(on)
                } else {
                    Value::Null
                },
            })
            .collect()
    }
}

#[cfg(test)]
mod tests;
