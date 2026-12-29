//! The Lucide icons of the canvas. The canvas, the exports and agents' pictures draw the same
//! elements: [`group`] is the only place they are turned into SVG.

mod data;

/// The licence of the drawings, shown in the app.
pub const NOTICE: &str = include_str!("../../../THIRD_PARTY_NOTICES.md");
/// Line width in the 24 x 24 box of an icon, when a layer says nothing.
pub const STROKE_WIDTH: f32 = 2.0;

/// Its name, as `data.rs` writes it.
pub fn find(name: &str) -> Option<&'static str> {
    entry(name).map(|i| i.0)
}

fn entry(name: &str) -> Option<&'static (&'static str, &'static str, &'static str)> {
    let at = data::DATA.binary_search_by_key(&name, |i| i.0).ok()?;
    data::DATA.get(at)
}

/// The names whose name or search words hold `wanted`, those named so first.
pub fn search(wanted: &str) -> Vec<&'static str> {
    let wanted = wanted.trim().to_lowercase().replace(' ', "-");
    let words = wanted.replace('-', " ");
    let named = data::DATA.iter().filter(|i| i.0.contains(&wanted));
    let tagged = data::DATA
        .iter()
        .filter(|i| !i.0.contains(&wanted) && i.1.contains(&words));
    named.chain(tagged).map(|i| i.0).collect()
}

/// The SVG group that draws `name` with its 24 x 24 box scaled to `side` at `x`, `y`: lines of
/// `width` box units in `paint`, with round ends.
pub(crate) fn group(
    out: &mut String,
    name: &str,
    (x, y, side): (f64, f64, f64),
    width: f64,
    paint: &str,
) {
    let Some(icon) = entry(name) else { return };
    let scale = side / 24.0;
    out.push_str(&format!(
        r#"<g transform="translate({x} {y}) scale({scale})" fill="none"{paint} stroke-width="{width}" stroke-linecap="round" stroke-linejoin="round">{}</g>"#,
        icon.2
    ));
}

/// An SVG of the icon alone, `side` pixels wide, in black: the mask the canvas tints.
pub fn mask(name: &str, side: u32, width: f32) -> Option<String> {
    find(name)?;
    let mut out = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="{side}" height="{side}" viewBox="0 0 {side} {side}">"#
    );
    group(
        &mut out,
        name,
        (0.0, 0.0, f64::from(side)),
        f64::from(width),
        r##" stroke="#000000""##,
    );
    out.push_str("</svg>");
    Some(out)
}

#[cfg(test)]
mod tests;
