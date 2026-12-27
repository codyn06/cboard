//! Click-through links between layers and frames. A link is the layer meta `link_to`.
//!
//! A *screen* is a shown frame with no frame around it (a group around it is fine). Only screens
//! can be linked to and presented. A frame inside a copy of a component is not one.

use super::{DesignScene, Layer, Shape};
use cboard_canvas::{Aabb, Camera, Point, MAX_ZOOM};
use cboard_core::{component::is_virtual, scene::SceneOp};
use serde_json::Value;
use std::collections::BTreeSet;

pub const LINK_TO: &str = "link_to";

/// Most arrows the canvas draws at once.
pub const MAX_ARROWS: usize = 40;
const MAX_HISTORY: usize = 200;
const SCREEN_PAD: f64 = 24.0;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Link {
    To(String),
    Broken,
}

/// A link of the selection, as the canvas draws it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Arrow {
    pub from: String,
    pub link: Link,
}

/// The screens shown so far, and where in them the viewer is.
#[derive(Debug, Clone)]
pub struct History {
    shown: Vec<String>,
    at: usize,
}

impl History {
    pub fn new(start: String) -> Self {
        Self {
            shown: vec![start],
            at: 0,
        }
    }

    pub fn current(&self) -> &str {
        &self.shown[self.at]
    }

    /// The current place, counted from 1, and how many there are.
    pub fn position(&self) -> (usize, usize) {
        (self.at + 1, self.shown.len())
    }

    /// Goes to `screen`, dropping what was ahead. The screen already shown stays as it is.
    pub fn open(&mut self, screen: &str) {
        if screen == self.current() {
            return;
        }
        self.shown.truncate(self.at + 1);
        self.shown.push(screen.to_owned());
        if self.shown.len() > MAX_HISTORY {
            self.shown.remove(0);
        }
        self.at = self.shown.len() - 1;
    }

    pub fn back(&mut self) {
        self.at = self.at.saturating_sub(1);
    }

    pub fn forward(&mut self) {
        self.at = (self.at + 1).min(self.shown.len() - 1);
    }

    pub fn first(&mut self) {
        self.at = 0;
    }

    /// Drops the screens `exists` denies; the viewer falls back to the one before. False when
    /// none is left.
    pub fn retain(&mut self, exists: impl Fn(&str) -> bool) -> bool {
        let mut kept: Vec<String> = Vec::new();
        let mut at = 0;
        for (i, screen) in std::mem::take(&mut self.shown).into_iter().enumerate() {
            if exists(&screen) && kept.last() != Some(&screen) {
                kept.push(screen);
            }
            if i == self.at {
                at = kept.len().saturating_sub(1);
            }
        }
        self.shown = kept;
        self.at = at;
        !self.shown.is_empty()
    }
}

impl DesignScene {
    pub fn screens(&self) -> Vec<&Layer> {
        self.layers()
            .iter()
            .filter(|l| self.is_screen(&l.node.id))
            .collect()
    }

    pub fn is_screen(&self, id: &str) -> bool {
        let frame = |id: &str| self.get(id).is_some_and(|l| l.shape == Shape::Frame);
        frame(id)
            && !is_virtual(id)
            && self.get(id).is_some_and(|l| !l.hidden)
            && !self.ancestors(id).iter().any(|a| frame(a))
    }

    /// The screen `id` is or is in.
    pub fn screen_of(&self, id: &str) -> Option<&str> {
        std::iter::once(id.to_owned())
            .chain(self.ancestors(id))
            .find(|id| self.is_screen(id))
            .and_then(|id| self.get(&id))
            .map(|l| l.node.id.as_str())
    }

    /// Where presenting starts: the screen of the selection, else the first of the page.
    pub fn start_screen(&self, selected: &[String]) -> Option<String> {
        selected
            .iter()
            .find_map(|id| self.screen_of(id))
            .or_else(|| self.screens().first().map(|l| l.node.id.as_str()))
            .map(str::to_owned)
    }

    pub fn link_of(&self, layer: &Layer) -> Option<Link> {
        let value = layer.node.meta.get(LINK_TO).filter(|v| !v.is_null())?;
        Some(match value.as_str().filter(|id| self.is_screen(id)) {
            Some(id) => Link::To(id.to_owned()),
            None => Link::Broken,
        })
    }

    /// The layer `id` and everything inside it, in paint order.
    pub fn subtree(&self, id: &str) -> &[Layer] {
        let Some(start) = self.layer_index(id) else {
            return &[];
        };
        let layers = self.layers();
        let depth = layers[start].depth;
        let inside = layers[start + 1..]
            .iter()
            .take_while(|l| l.depth > depth)
            .count();
        &layers[start..=start + inside]
    }

    /// The link a click at `p` uses while `screen` is shown: that of the topmost layer there that
    /// has one, itself or through a group around it, else that of the screen.
    pub fn link_at(&self, screen: &str, p: Point) -> Option<Link> {
        let shown = self.get(screen)?;
        if !shown.world.is_some_and(|w| w.contains(p)) {
            return None;
        }
        self.hits_at(p)
            .find_map(|hit| {
                let mut chain = vec![hit.node.id.clone()];
                chain.extend(self.ancestors(&hit.node.id));
                let inside = chain.iter().position(|id| id == screen)?;
                chain[..inside]
                    .iter()
                    .find_map(|id| self.link_of(self.get(id)?))
            })
            .or_else(|| self.link_of(shown))
    }

    /// The boxes of the layers of `screen` whose link works.
    pub fn linked_boxes(&self, screen: &str) -> Vec<Aabb> {
        self.subtree(screen)
            .iter()
            .filter(|l| !l.hidden && matches!(self.link_of(l), Some(Link::To(_))))
            .filter_map(|l| l.world)
            .collect()
    }

    /// The links of the selected layers and of everything inside them.
    pub fn arrows(&self, selected: &[String]) -> Vec<Arrow> {
        let covered: BTreeSet<usize> = selected
            .iter()
            .filter_map(|id| Some((self.layer_index(id)?, self.subtree(id).len())))
            .flat_map(|(start, len)| start..start + len)
            .collect();
        covered
            .into_iter()
            .map(|i| &self.layers()[i])
            .filter(|l| !l.hidden)
            .filter_map(|l| {
                Some(Arrow {
                    from: l.node.id.clone(),
                    link: self.link_of(l)?,
                })
            })
            .take(MAX_ARROWS)
            .collect()
    }

    /// Links `id` to the screen `target`, or removes its link. Empty when nothing would change.
    pub fn link_ops(&self, id: &str, target: Option<&str>) -> Vec<SceneOp> {
        let Some(layer) = self.get(id) else {
            return Vec::new();
        };
        let old = layer.node.meta.get(LINK_TO).filter(|v| !v.is_null());
        let value = match target {
            Some(t) if self.is_screen(t) => Value::from(t),
            Some(_) => return Vec::new(),
            None => Value::Null,
        };
        if old.unwrap_or(&Value::Null) == &value {
            return Vec::new();
        }
        vec![SceneOp::SetMeta {
            node: id.to_owned(),
            key: LINK_TO.to_owned(),
            value,
        }]
    }
}

/// Shows all of `screen`, centred, as large as the area allows.
pub fn screen_camera(screen: Aabb, view_w: f64, view_h: f64) -> Camera {
    super::fit_camera_with_max_zoom(Some(screen), view_w, view_h, SCREEN_PAD, MAX_ZOOM)
}

#[cfg(test)]
mod tests;
