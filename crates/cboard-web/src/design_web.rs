//! The design side panel (#286): the layers list and the style inspector. Placeholder chrome built
//! with plain DOM calls (Leptos views here cost about 300 KB of wasm): the panel is rebuilt when
//! the scene, selection or edit rights change, and two delegated listeners (click, change) map
//! `data-act` / `data-key` back to [`crate::design`] ops sent through the shell's single write path.

use crate::design::{delete_ops, field_ops, field_value, text_ops, DesignScene, Shape, FIELDS};
use crate::web::{send_design_ops, window, Ui};
use leptos::prelude::*;
use wasm_bindgen::{closure::Closure, JsCast};
use web_sys::{Document, Element, HtmlInputElement};

fn el(doc: &Document, tag: &str, class: &str, text: &str) -> Option<Element> {
    let e = doc.create_element(tag).ok()?;
    if !class.is_empty() {
        e.set_class_name(class);
    }
    if !text.is_empty() {
        e.set_text_content(Some(text));
    }
    Some(e)
}

fn add(parent: &Element, child: &Element) -> Option<()> {
    parent.append_child(child).ok().map(|_| ())
}

fn button(doc: &Document, act: &str, id: &str, label: &str, enabled: bool) -> Option<Element> {
    let b = el(doc, "button", "", label)?;
    b.set_attribute("data-act", act).ok()?;
    b.set_attribute("data-id", id).ok()?;
    if !enabled {
        b.set_attribute("disabled", "").ok()?;
    }
    Some(b)
}

fn input(doc: &Document, id: &str, key: &str, value: &str, enabled: bool) -> Option<Element> {
    let label = el(doc, "label", "", "")?;
    add(&label, &el(doc, "span", "", key)?)?;
    let i: HtmlInputElement = doc.create_element("input").ok()?.dyn_into().ok()?;
    i.set_name(key);
    i.set_value(value);
    i.set_disabled(!enabled);
    i.set_attribute("data-id", id).ok()?;
    i.set_attribute("data-key", key).ok()?;
    add(&label, &i)?;
    Some(label)
}

fn render(
    host: &Element,
    scene: Option<&DesignScene>,
    sel: Option<&str>,
    editable: bool,
) -> Option<()> {
    let doc = window().document()?;
    host.set_text_content(None);
    add(host, &el(&doc, "div", "heading", "Layers")?)?;
    let list = el(&doc, "div", "layers", "")?;
    add(host, &list)?;
    let scene = scene?;
    for l in scene.rows() {
        let id = l.node.id.as_str();
        let mut class = String::from("layer");
        if sel == Some(id) {
            class.push_str(" sel");
        }
        if l.world.is_none() {
            class.push_str(" nobox");
        }
        let row = el(&doc, "div", &class, "")?;
        row.set_attribute("data-act", "select").ok()?;
        row.set_attribute("data-id", id).ok()?;
        row.set_attribute("style", &format!("padding-left:{}px", 8 + l.depth * 14))
            .ok()?;
        add(&row, &el(&doc, "span", "name", &l.label())?)?;
        let (up, down) = (
            scene.reorder_ops(id, true).is_some(),
            scene.reorder_ops(id, false).is_some(),
        );
        add(&row, &button(&doc, "up", id, "▲", editable && up)?)?;
        add(&row, &button(&doc, "down", id, "▼", editable && down)?)?;
        add(&list, &row)?;
    }
    let layer = scene.get(sel?)?;
    let id = layer.node.id.as_str();
    let insp = el(&doc, "div", "inspector", "")?;
    add(&insp, &el(&doc, "div", "title", &layer.label())?)?;
    for key in FIELDS {
        add(
            &insp,
            &input(&doc, id, key, &field_value(layer, key), editable)?,
        )?;
    }
    if layer.shape == Shape::Text {
        let field = input(&doc, id, "text", &layer.node.text, editable)?;
        // The text edits diff against: what this field last sent, else the server's text.
        if let Some(i) = field.query_selector("input").ok().flatten() {
            let _ = i.set_attribute("data-base", &layer.node.text);
            let _ = i.set_attribute("data-server", &layer.node.text);
        }
        add(&insp, &field)?;
    }
    let del = button(&doc, "delete", id, "Delete", editable)?;
    del.set_class_name("danger");
    add(&insp, &del)?;
    add(host, &insp)?;
    Some(())
}

/// The element (or ancestor) carrying `attr` under an event's target.
fn target_with(ev: &web_sys::Event, attr: &str) -> Option<Element> {
    ev.target()?
        .dyn_into::<Element>()
        .ok()?
        .closest(&format!("[{attr}]"))
        .ok()?
}

fn on_click(ui: Ui, ev: &web_sys::Event) -> Option<()> {
    let t = target_with(ev, "data-act")?;
    let (act, id) = (t.get_attribute("data-act")?, t.get_attribute("data-id")?);
    let scene = ui.scene.get_untracked()?;
    match act.as_str() {
        "select" => ui.selected.set(Some(id)),
        "up" | "down" => send_design_ops(scene.reorder_ops(&id, act == "up")?),
        "delete" => {
            ui.selected.set(None);
            send_design_ops(delete_ops(&id));
        }
        _ => {}
    }
    Some(())
}

fn on_change(ui: Ui, ev: &web_sys::Event) -> Option<()> {
    let input: HtmlInputElement = ev.target()?.dyn_into().ok()?;
    // Commit only typed text: a rebuild restores it in code, which resets the browser's own
    // `change` baseline, so commits come from Enter and focus-out on marked fields instead.
    if !input.has_attribute("data-dirty") {
        return None;
    }
    let _ = input.remove_attribute("data-dirty");
    let (id, key) = (
        input.get_attribute("data-id")?,
        input.get_attribute("data-key")?,
    );
    let scene = ui.scene.get_untracked()?;
    let layer = scene.get(&id)?;
    if key == "text" {
        // Two quick commits must not both diff against the text of the last refetch.
        let base = input
            .get_attribute("data-base")
            .unwrap_or_else(|| layer.node.text.clone());
        let value = input.value();
        send_design_ops(text_ops(&id, &base, &value)?);
        let _ = input.set_attribute("data-base", &value);
        return Some(());
    }
    match field_ops(layer, &key, &input.value()) {
        Some(ops) => send_design_ops(ops),
        // Not valid for this field: send nothing, show the stored value again.
        None => input.set_value(&field_value(layer, &key)),
    }
    Some(())
}

#[component]
pub fn DesignPanel(ui: Ui) -> impl IntoView {
    let host = NodeRef::<leptos::html::Aside>::new();
    let listening = std::cell::Cell::new(false);
    Effect::new(move |_| {
        let (scene, sel, editable) = (ui.scene.get(), ui.selected.get(), ui.editable.get());
        let Some(el) = host.get() else { return };
        if !listening.replace(true) {
            let click = Closure::<dyn FnMut(web_sys::Event)>::new(move |ev: web_sys::Event| {
                on_click(ui, &ev);
            });
            let change = Closure::<dyn FnMut(web_sys::Event)>::new(move |ev: web_sys::Event| {
                let enter = ev
                    .dyn_ref::<web_sys::KeyboardEvent>()
                    .is_none_or(|k| k.key() == "Enter");
                if enter {
                    on_change(ui, &ev);
                }
            });
            // Marks a field as being typed in, so a rebuild keeps the uncommitted text.
            let typing = Closure::<dyn FnMut(web_sys::Event)>::new(|ev: web_sys::Event| {
                if let Some(e) = ev.target().and_then(|t| t.dyn_into::<Element>().ok()) {
                    let _ = e.set_attribute("data-dirty", "");
                }
            });
            let _ = el.add_event_listener_with_callback("input", typing.as_ref().unchecked_ref());
            typing.forget();
            let _ = el.add_event_listener_with_callback("click", click.as_ref().unchecked_ref());
            for name in ["keydown", "focusout"] {
                let _ = el.add_event_listener_with_callback(name, change.as_ref().unchecked_ref());
            }
            click.forget();
            change.forget();
        }
        // A rebuild (after any refetch) must not drop the field being typed in: keep its focus,
        // typed value and caret when the same node's field is rebuilt.
        let focused = window()
            .document()
            .and_then(|d| d.active_element())
            .filter(|a| el.contains(Some(a)))
            .and_then(|a| a.dyn_into::<HtmlInputElement>().ok());
        let keep = focused.and_then(|i| {
            Some((
                i.get_attribute("data-id")?,
                i.get_attribute("data-key")?,
                // Only text not yet committed (the commit clears the mark).
                i.has_attribute("data-dirty").then(|| i.value()),
                i.selection_start().ok().flatten(),
                // A sent text edit the server has not shown yet stays the diff base.
                i.get_attribute("data-server")
                    .zip(i.get_attribute("data-base")),
            ))
        });
        render(&el, scene.as_deref(), sel.as_deref(), editable);
        if let Some((id, key, value, caret, base)) = keep {
            let again = el
                .query_selector(&format!("input[data-id=\"{id}\"][data-key=\"{key}\"]"))
                .ok()
                .flatten()
                .and_then(|e| e.dyn_into::<HtmlInputElement>().ok());
            if let Some(i) = again {
                if let Some(v) = value {
                    i.set_value(&v);
                    let _ = i.set_attribute("data-dirty", "");
                }
                if let Some((server, b)) = base {
                    if i.get_attribute("data-server").as_deref() == Some(server.as_str()) {
                        let _ = i.set_attribute("data-base", &b);
                    }
                }
                let _ = i.focus();
                let _ = i.set_selection_start(caret);
            }
        }
    });
    view! { <aside class="design-panel" node_ref=host></aside> }
}
