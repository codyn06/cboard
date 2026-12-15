//! The design side panels (#286, restyled for #315 on the #311 tokens): Pages and Layers on the
//! left, the inspector on the right. Plain DOM built in code (Leptos views here cost about 300 KB
//! of wasm): each panel is rebuilt when its signals change, and delegated listeners map
//! `data-act` / `data-key` back to [`crate::design`] ops sent through the shell's single write
//! path.

use crate::design::{delete_ops, field_ops, field_value, text_ops, Align, DesignScene, Shape};
use crate::icons::Icon;
use crate::model::DesignPage;
use crate::shell_web;
use crate::web::{create_page, send_design_ops, switch_page, window, Ui};
use leptos::prelude::*;
use wasm_bindgen::{closure::Closure, JsCast};
use web_sys::{Document, Element, HtmlElement, HtmlInputElement};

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
    b.set_attribute("type", "button").ok()?;
    b.set_attribute("data-act", act).ok()?;
    if !id.is_empty() {
        b.set_attribute("data-id", id).ok()?;
    }
    if !enabled {
        b.set_attribute("disabled", "").ok()?;
    }
    Some(b)
}

/// A small icon button with a tooltip and an accessible name.
fn icon_button(
    doc: &Document,
    act: &str,
    id: &str,
    icon: Icon,
    size: u8,
    name: &str,
    enabled: bool,
) -> Option<Element> {
    let b = button(doc, act, id, "", enabled)?;
    b.set_class_name("icon-btn");
    b.set_inner_html(&icon.svg(size));
    b.set_attribute("title", name).ok()?;
    b.set_attribute("aria-label", name).ok()?;
    Some(b)
}

fn icon_span(doc: &Document, icon: Icon, size: u8) -> Option<Element> {
    let s = el(doc, "span", "icon", "")?;
    s.set_attribute("aria-hidden", "true").ok()?;
    s.set_inner_html(&icon.svg(size));
    Some(s)
}

/// An inspector field: `label` beside (or, empty, without) the input for meta `key`.
fn input(
    doc: &Document,
    id: &str,
    key: &str,
    label: &str,
    value: &str,
    enabled: bool,
) -> Option<Element> {
    let wrap = el(doc, "label", "field", "")?;
    if !label.is_empty() {
        add(&wrap, &el(doc, "span", "", label)?)?;
    }
    let i: HtmlInputElement = doc.create_element("input").ok()?.dyn_into().ok()?;
    i.set_name(key);
    i.set_value(value);
    i.set_disabled(!enabled);
    i.set_attribute("data-id", id).ok()?;
    i.set_attribute("data-key", key).ok()?;
    i.set_attribute("aria-label", key).ok()?;
    i.set_attribute("spellcheck", "false").ok()?;
    add(&wrap, &i)?;
    Some(wrap)
}

fn section(doc: &Document, host: &Element, title: &str) -> Option<Element> {
    let s = el(doc, "div", "section", "")?;
    add(&s, &el(doc, "div", "section-title", title)?)?;
    add(host, &s)?;
    Some(s)
}

/// A colour field with a swatch. The value is untrusted meta: it goes through the CSSOM, which
/// ignores anything that is not a colour.
fn color(doc: &Document, id: &str, key: &str, value: &str, enabled: bool) -> Option<Element> {
    let row = el(doc, "div", "color", "")?;
    let sw: HtmlElement = el(doc, "span", "swatch", "")?.dyn_into().ok()?;
    let _ = sw.style().set_property("background", value);
    add(&row, &sw)?;
    add(&row, &input(doc, id, key, "", value, enabled)?)?;
    Some(row)
}

fn render_left(
    host: &Element,
    pages: &[DesignPage],
    page: Option<&str>,
    scene: Option<&DesignScene>,
    sel: Option<&str>,
    editable: bool,
    frames_only: bool,
) -> Option<()> {
    let doc = window().document()?;
    host.set_text_content(None);
    let head = el(&doc, "div", "panel-head", "")?;
    add(&head, &el(&doc, "span", "section-title", "Pages")?)?;
    add(
        &head,
        &icon_button(&doc, "new-page", "", Icon::Plus, 16, "New page", editable)?,
    )?;
    add(host, &head)?;
    let list = el(&doc, "div", "page-list", "")?;
    for p in pages {
        let row = button(&doc, "page", &p.id, "", true)?;
        let active = page == Some(p.id.as_str());
        row.set_class_name(if active {
            "page-row active"
        } else {
            "page-row"
        });
        row.set_attribute("aria-current", if active { "page" } else { "false" })
            .ok()?;
        if editable {
            row.set_attribute("title", "Double-click to rename").ok()?;
        }
        add(&row, &icon_span(&doc, Icon::Page, 16)?)?;
        let name = if p.title.is_empty() {
            "Untitled"
        } else {
            &p.title
        };
        add(&row, &el(&doc, "span", "name", name)?)?;
        add(&list, &row)?;
    }
    add(host, &list)?;
    let head = el(&doc, "div", "panel-head", "")?;
    add(&head, &el(&doc, "span", "section-title", "Layers")?)?;
    let toggle = button(&doc, "frames-only", "", "Frames", true)?;
    toggle.set_class_name(if frames_only { "toggle on" } else { "toggle" });
    toggle
        .set_attribute("aria-pressed", if frames_only { "true" } else { "false" })
        .ok()?;
    toggle.set_attribute("title", "Show frames only").ok()?;
    add(&head, &toggle)?;
    head.set_class_name("panel-head layers-head");
    add(host, &head)?;
    let list = el(&doc, "div", "layers", "")?;
    add(host, &list)?;
    let scene = scene?;
    let rows: Vec<_> = scene
        .rows()
        .into_iter()
        .filter(|l| !frames_only || l.shape == Shape::Frame)
        .collect();
    if rows.is_empty() {
        let msg = if frames_only {
            "No frames on this page."
        } else {
            "No layers yet."
        };
        add(&list, &el(&doc, "div", "muted", msg)?)?;
    }
    for l in rows {
        let id = l.node.id.as_str();
        let mut class = String::from("layer");
        if sel == Some(id) {
            class.push_str(" sel");
        }
        if l.world.is_none() {
            class.push_str(" nobox");
        }
        let row = el(&doc, "div", &class, "")?;
        row.set_attribute("style", &format!("padding-left:{}px", 8 + l.depth * 16))
            .ok()?;
        let name = button(&doc, "select", id, "", true)?;
        name.set_class_name("name");
        add(&name, &icon_span(&doc, l.icon(), 16)?)?;
        add(&name, &el(&doc, "span", "", &l.name())?)?;
        add(&row, &name)?;
        let (up, down) = (
            scene.reorder_ops(id, true).is_some(),
            scene.reorder_ops(id, false).is_some(),
        );
        add(
            &row,
            &icon_button(
                &doc,
                "up",
                id,
                Icon::ChevronUp,
                14,
                "Bring forward",
                editable && up,
            )?,
        )?;
        add(
            &row,
            &icon_button(
                &doc,
                "down",
                id,
                Icon::ChevronDown,
                14,
                "Send backward",
                editable && down,
            )?,
        )?;
        add(&list, &row)?;
    }
    Some(())
}

fn render_inspector(
    host: &Element,
    scene: Option<&DesignScene>,
    sel: Option<&str>,
    editable: bool,
) -> Option<()> {
    let doc = window().document()?;
    host.set_text_content(None);
    let Some(layer) = sel.and_then(|id| scene?.get(id)) else {
        add(
            host,
            &el(
                &doc,
                "div",
                "insp-empty",
                "Select a layer to see its properties.",
            )?,
        )?;
        return Some(());
    };
    let scene = scene?;
    let id = layer.node.id.as_str();
    add(host, &el(&doc, "div", "insp-title", &layer.label())?)?;
    let pair = |host: &Element, a: (&str, &str), b: (&str, &str)| -> Option<()> {
        let row = el(&doc, "div", "pair", "")?;
        for (key, label) in [a, b] {
            add(
                &row,
                &input(&doc, id, key, label, &field_value(layer, key), editable)?,
            )?;
        }
        add(host, &row)
    };
    let s = section(&doc, host, "Position")?;
    pair(&s, ("x", "X"), ("y", "Y"))?;
    let s = section(&doc, host, "Size")?;
    pair(&s, ("w", "W"), ("h", "H"))?;
    let s = section(&doc, host, "Align")?;
    let row = el(&doc, "div", "align", "")?;
    for (a, key, icon, name) in Align::ALL {
        let b = icon_button(
            &doc,
            "align",
            id,
            icon,
            16,
            name,
            editable && scene.align_ops(id, a).is_some(),
        )?;
        b.set_attribute("data-align", key).ok()?;
        add(&row, &b)?;
    }
    add(&s, &row)?;
    for (key, title) in [("fill", "Fill"), ("stroke", "Stroke")] {
        let s = section(&doc, host, title)?;
        add(
            &s,
            &color(&doc, id, key, &field_value(layer, key), editable)?,
        )?;
    }
    let s = section(&doc, host, "Appearance")?;
    pair(&s, ("radius", "Radius"), ("opacity", "Opacity"))?;
    if layer.shape == Shape::Text {
        let s = section(&doc, host, "Text")?;
        let field = input(&doc, id, "text", "", &layer.node.text, editable)?;
        // The text edits diff against: what this field last sent, else the server's text.
        if let Some(i) = field.query_selector("input").ok().flatten() {
            let _ = i.set_attribute("data-base", &layer.node.text);
            let _ = i.set_attribute("data-server", &layer.node.text);
        }
        add(&s, &field)?;
    }
    let s = section(&doc, host, "Auto layout")?;
    add(&s, &el(&doc, "span", "phase-chip", "Planned")?)?;
    add(
        &s,
        &el(
            &doc,
            "div",
            "muted",
            "Ink on canvas and export are planned.",
        )?,
    )?;
    let del = button(&doc, "delete", id, "Delete", editable)?;
    del.set_class_name("danger");
    add(host, &del)?;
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
    if t.has_attribute("disabled") {
        return None;
    }
    let act = t.get_attribute("data-act")?;
    match act.as_str() {
        "new-page" => {
            create_page();
            return Some(());
        }
        "frames-only" => {
            ui.frames_only.update(|f| *f = !*f);
            return Some(());
        }
        _ => {}
    }
    let id = t.get_attribute("data-id")?;
    if act == "page" {
        switch_page(id);
        return Some(());
    }
    let scene = ui.scene.get_untracked()?;
    match act.as_str() {
        "select" => ui.selected.set(Some(id)),
        "up" | "down" => send_design_ops(scene.reorder_ops(&id, act == "up")?),
        "align" => {
            let a = Align::parse(&t.get_attribute("data-align")?)?;
            send_design_ops(scene.align_ops(&id, a)?);
        }
        "delete" => {
            ui.selected.set(None);
            send_design_ops(delete_ops(&id));
        }
        _ => {}
    }
    Some(())
}

/// Double-click on a page renames it.
fn on_dblclick(ui: Ui, ev: &web_sys::Event) -> Option<()> {
    let t = target_with(ev, "data-act")?;
    if t.get_attribute("data-act")? != "page" || !ui.editable.get_untracked() {
        return None;
    }
    let id = t.get_attribute("data-id")?;
    let page = ui
        .pages
        .with_untracked(|p| p.iter().find(|p| p.id == id).cloned())?;
    shell_web::open_rename_page(page);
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

/// Installs the delegated listeners on a panel once.
fn wire(el: &Element, ui: Ui) {
    let click = Closure::<dyn FnMut(web_sys::Event)>::new(move |ev: web_sys::Event| {
        on_click(ui, &ev);
    });
    let dbl = Closure::<dyn FnMut(web_sys::Event)>::new(move |ev: web_sys::Event| {
        on_dblclick(ui, &ev);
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
    let _ = el.add_event_listener_with_callback("click", click.as_ref().unchecked_ref());
    let _ = el.add_event_listener_with_callback("dblclick", dbl.as_ref().unchecked_ref());
    for name in ["keydown", "focusout"] {
        let _ = el.add_event_listener_with_callback(name, change.as_ref().unchecked_ref());
    }
    typing.forget();
    click.forget();
    dbl.forget();
    change.forget();
}

/// The left panel: Pages above Layers (design Frame 2).
#[component]
pub fn PagesPanel(ui: Ui) -> impl IntoView {
    let host = NodeRef::<leptos::html::Aside>::new();
    let listening = std::cell::Cell::new(false);
    Effect::new(move |_| {
        let (scene, sel, editable) = (ui.scene.get(), ui.selected.get(), ui.editable.get());
        let (page, frames_only) = (ui.page.get(), ui.frames_only.get());
        let Some(el) = host.get() else { return };
        if !listening.replace(true) {
            wire(&el, ui);
        }
        ui.pages.with(|pages| {
            render_left(
                &el,
                pages,
                page.as_deref(),
                scene.as_deref(),
                sel.as_deref(),
                editable,
                frames_only,
            )
        });
    });
    view! { <aside class="left-panel" aria-label="Pages and layers" node_ref=host></aside> }
}

/// The right panel: the selected node's properties.
#[component]
pub fn Inspector(ui: Ui) -> impl IntoView {
    let host = NodeRef::<leptos::html::Aside>::new();
    let listening = std::cell::Cell::new(false);
    Effect::new(move |_| {
        let (scene, sel, editable) = (ui.scene.get(), ui.selected.get(), ui.editable.get());
        let Some(el) = host.get() else { return };
        if !listening.replace(true) {
            wire(&el, ui);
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
        render_inspector(&el, scene.as_deref(), sel.as_deref(), editable);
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
    view! { <aside class="inspector" aria-label="Inspector" node_ref=host></aside> }
}
