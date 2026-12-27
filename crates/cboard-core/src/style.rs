//! Named colour and text styles (#410), shared by the server and the app. A style is a design
//! token of the `default` mode. A layer keeps its plain values and, beside each, a link
//! `{"name", "value"}`; the link counts only while the plain value still equals `value`, so a
//! writer that knows nothing of styles detaches a layer by setting the value.

use crate::scene::SceneError;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;

pub const MAX_STYLES: usize = 200;
/// Unicode scalar values.
pub const MAX_STYLE_NAME: usize = 64;

/// Style values by name.
pub type Styles = BTreeMap<String, Value>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StyleKind {
    Color,
    /// An object with `font_size`, the one text property the canvas draws besides the colour.
    Text,
}

/// What on a layer a style is applied to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum StyleSlot {
    Fill,
    Stroke,
    Text,
}

impl StyleSlot {
    pub const ALL: [StyleSlot; 3] = [Self::Fill, Self::Stroke, Self::Text];

    /// The meta key holding the plain value.
    pub fn plain_key(self) -> &'static str {
        match self {
            Self::Fill => "fill",
            Self::Stroke => "stroke",
            Self::Text => "font_size",
        }
    }

    pub fn link_key(self) -> &'static str {
        match self {
            Self::Fill => "fill_style",
            Self::Stroke => "stroke_style",
            Self::Text => "text_style",
        }
    }

    pub fn kind(self) -> StyleKind {
        match self {
            Self::Text => StyleKind::Text,
            Self::Fill | Self::Stroke => StyleKind::Color,
        }
    }
}

fn invalid(reason: impl Into<String>) -> SceneError {
    SceneError::InvalidStyle(reason.into())
}

/// The trimmed name.
pub fn check_name(name: &str) -> Result<String, SceneError> {
    let name = name.trim();
    if name.is_empty() {
        return Err(invalid("give the style a name"));
    }
    if name.chars().count() > MAX_STYLE_NAME {
        return Err(invalid(format!(
            "a style name has at most {MAX_STYLE_NAME} characters"
        )));
    }
    if name.chars().any(char::is_control) {
        return Err(invalid("a style name has no control characters"));
    }
    Ok(name.to_owned())
}

fn valid_color(value: &str) -> bool {
    matches!(value.len(), 7 | 9)
        && value.starts_with('#')
        && value[1..].bytes().all(|b| b.is_ascii_hexdigit())
}

pub fn check_value(value: &Value) -> Result<StyleKind, SceneError> {
    match value {
        Value::String(s) if valid_color(s) => Ok(StyleKind::Color),
        Value::Object(o)
            if o.len() == 1
                && o.get("font_size")
                    .and_then(Value::as_f64)
                    .is_some_and(|s| (6.0..=256.0).contains(&s)) =>
        {
            Ok(StyleKind::Text)
        }
        _ => Err(invalid(
            "expected a #rrggbb or #rrggbbaa colour, or {\"font_size\": 6 to 256}",
        )),
    }
}

/// What a layer stores in the slot's plain key for a style value.
pub fn plain_value(slot: StyleSlot, style: &Value) -> Option<Value> {
    match slot.kind() {
        StyleKind::Color => style.is_string().then(|| style.clone()),
        StyleKind::Text => style.get("font_size").filter(|v| v.is_number()).cloned(),
    }
}

pub fn link_json(name: &str, value: &Value) -> Value {
    json!({"name": name, "value": value})
}

/// Numbers compare by value: 20 and 20.0 are the same size.
fn same(a: &Value, b: &Value) -> bool {
    match (a.as_f64(), b.as_f64()) {
        (Some(x), Some(y)) => x == y,
        _ => a == b,
    }
}

/// Whether `link` was made to this very value of a style.
pub fn linked_to(link: &Value, slot: StyleSlot, style: &Value) -> bool {
    let plain = |v| plain_value(slot, v);
    matches!(
        (link.get("value").and_then(plain), plain(style)),
        (Some(a), Some(b)) if same(&a, &b)
    )
}

/// The name in a link that still holds: the plain value equals the linked one.
pub fn live_link(meta: &Map<String, Value>, slot: StyleSlot) -> Option<&str> {
    let link = meta.get(slot.link_key())?;
    let name = link.get("name")?.as_str()?;
    let linked = plain_value(slot, link.get("value")?)?;
    same(meta.get(slot.plain_key())?, &linked).then_some(name)
}

/// [`live_link`] to a style that exists and suits the slot.
pub fn linked_style<'a>(
    meta: &'a Map<String, Value>,
    slot: StyleSlot,
    styles: &Styles,
) -> Option<&'a str> {
    live_link(meta, slot).filter(|n| {
        styles
            .get(*n)
            .is_some_and(|v| plain_value(slot, v).is_some())
    })
}

/// The meta keys (plain values and links) a layer's live links change, to show the current styles.
pub fn resolve(meta: &Map<String, Value>, styles: &Styles) -> Vec<(&'static str, Value)> {
    let mut out = Vec::new();
    for slot in StyleSlot::ALL {
        let Some(name) = linked_style(meta, slot, styles) else {
            continue;
        };
        let style = &styles[name];
        let Some(value) = plain_value(slot, style) else {
            continue;
        };
        if meta.get(slot.plain_key()).is_some_and(|v| !same(v, &value)) {
            out.push((slot.plain_key(), value));
            out.push((slot.link_key(), link_json(name, style)));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn meta(v: Value) -> Map<String, Value> {
        v.as_object().cloned().unwrap()
    }

    #[test]
    fn a_name_is_trimmed_short_and_printable() {
        assert_eq!(check_name("  Brand blue ").unwrap(), "Brand blue");
        assert_eq!(check_name(&"é".repeat(64)).unwrap().chars().count(), 64);
        for bad in ["", "   ", "a\nb", "a\u{7}", &"x".repeat(65)] {
            assert_eq!(
                check_name(bad).unwrap_err().code(),
                "INVALID_STYLE",
                "{bad:?}"
            );
        }
    }

    #[test]
    fn a_value_is_a_hex_colour_or_a_font_size() {
        for ok in [json!("#1a2B3c"), json!("#1a2b3c80")] {
            assert_eq!(check_value(&ok).unwrap(), StyleKind::Color, "{ok}");
        }
        assert_eq!(
            check_value(&json!({"font_size": 24})).unwrap(),
            StyleKind::Text
        );
        for bad in [
            json!("red"),
            json!("#fff"),
            json!("#12345g"),
            json!(12),
            Value::Null,
            json!({}),
            json!({"font_size": 5}),
            json!({"font_size": 300}),
            json!({"font_size": "24"}),
            json!({"font_size": 24, "weight": 700}),
            json!({"$alias": "other"}),
        ] {
            assert_eq!(
                check_value(&bad).unwrap_err().code(),
                "INVALID_STYLE",
                "{bad}"
            );
        }
    }

    #[test]
    fn a_link_holds_only_while_the_plain_value_is_the_linked_one() {
        let m = meta(
            json!({"fill": "#111111", "fill_style": link_json("a", &json!("#111111")),
            "font_size": 20.0, "text_style": link_json("t", &json!({"font_size": 20}))}),
        );
        assert_eq!(live_link(&m, StyleSlot::Fill), Some("a"));
        assert_eq!(live_link(&m, StyleSlot::Text), Some("t"));
        assert_eq!(live_link(&m, StyleSlot::Stroke), None);
        let mut other = m.clone();
        other.insert("fill".into(), json!("#222222"));
        other.remove("font_size");
        assert_eq!(live_link(&other, StyleSlot::Fill), None);
        assert_eq!(live_link(&other, StyleSlot::Text), None);
        for junk in [json!(1), json!({"name": "a"}), json!({"value": "#111111"})] {
            let m = meta(json!({"fill": "#111111", "fill_style": junk}));
            assert_eq!(live_link(&m, StyleSlot::Fill), None);
        }
    }

    #[test]
    fn a_live_link_shows_the_current_style_and_nothing_else_changes() {
        let styles = Styles::from([
            ("a".to_owned(), json!("#222222")),
            ("t".to_owned(), json!({"font_size": 32})),
        ]);
        let m = meta(
            json!({"fill": "#111111", "fill_style": link_json("a", &json!("#111111")),
            "stroke": "#111111", "stroke_style": link_json("gone", &json!("#111111")),
            "font_size": 20, "text_style": link_json("t", &json!({"font_size": 20}))}),
        );
        assert_eq!(linked_style(&m, StyleSlot::Fill, &styles), Some("a"));
        assert_eq!(linked_style(&m, StyleSlot::Stroke, &styles), None);
        assert_eq!(
            resolve(&m, &styles),
            vec![
                ("fill", json!("#222222")),
                ("fill_style", link_json("a", &json!("#222222"))),
                ("font_size", json!(32)),
                ("text_style", link_json("t", &json!({"font_size": 32}))),
            ]
        );
        // A colour link to a text style is ignored.
        let m = meta(json!({"fill": "#111111", "fill_style": link_json("t", &json!("#111111"))}));
        assert!(resolve(&m, &styles).is_empty());
    }
}
