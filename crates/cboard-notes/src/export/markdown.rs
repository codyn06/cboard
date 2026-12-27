//! Markdown (CommonMark with GitHub's strikethrough and task lists).
//!
//! Markdown has no underline, text colour, highlight, font, size, alignment or indent outside
//! lists: the text is kept and the look is left out.

use super::{blocks, encode_url, mime, runs, Label, Run};
use crate::notes::{Block, ListMarker, Page, Picture};
use base64::{engine::general_purpose::STANDARD, Engine as _};
use cboard_core::scene::RichBlockKind;

pub fn to_markdown(pages: &[Page], label: Label) -> String {
    let mut out = String::new();
    // The open list items: their depth and the column their text starts at.
    let mut nest: Vec<(u8, usize)> = Vec::new();
    // The data of the pictures, written after the text so that the text stays readable.
    let mut pictures: Vec<String> = Vec::new();
    // An empty paragraph was left out since the last block written.
    let mut gap = false;
    for (block, marker) in blocks(pages) {
        let list = marker != ListMarker::None;
        let after_item = !nest.is_empty();
        let text = if let Some(picture) = &block.picture {
            picture_block(picture, &mut pictures)
        } else if block.look.divider {
            "---".to_owned()
        } else if list {
            list_item(block, marker, &mut nest, label)
        } else {
            match plain_block(block, label) {
                Some(text) => text,
                None => {
                    gap = true;
                    continue;
                }
            }
        };
        if !out.is_empty() {
            out.push('\n');
            if !(list && after_item) {
                out.push('\n');
            } else if gap && marker == ListMarker::Number(1) && block.look.indent == 0 {
                // Without this a reader joins two numbered lists and counts on.
                out.push_str("\n<!-- -->\n\n");
            }
        }
        out.push_str(&text);
        gap = false;
        if !list {
            nest.clear();
        }
    }
    if !out.is_empty() {
        out.push('\n');
    }
    if !pictures.is_empty() {
        out.push('\n');
        for (i, data) in pictures.iter().enumerate() {
            out.push_str(&format!("[picture-{}]: {data}\n", i + 1));
        }
    }
    out
}

/// A picture and its caption; `pictures` takes the data it points at.
fn picture_block(picture: &Picture, pictures: &mut Vec<String>) -> String {
    let plain = |text: &str| {
        let mut out = String::new();
        escape(&text.replace(|c: char| c.is_control(), " "), &mut out);
        out
    };
    let alt = plain(&picture.alt);
    let mut out = match picture.data.as_deref().and_then(|d| Some((mime(d)?, d))) {
        Some((mime, data)) => {
            pictures.push(format!("data:{mime};base64,{}", STANDARD.encode(data)));
            format!("![{alt}][picture-{}]", pictures.len())
        }
        None => format!("*\\[Picture not available: {alt}\\]*"),
    };
    let caption = plain(&picture.caption);
    if !caption.trim().is_empty() {
        out.push_str(&format!("\n\n*{}*", caption.trim()));
    }
    out
}

fn list_item(
    block: &Block,
    marker: ListMarker,
    nest: &mut Vec<(u8, usize)>,
    label: Label,
) -> String {
    let (lead, task) = match marker {
        ListMarker::Number(n) => (format!("{n}. "), ""),
        ListMarker::Task { checked: true } => ("- ".to_owned(), "[x] "),
        ListMarker::Task { checked: false } => ("- ".to_owned(), "[ ] "),
        _ => ("- ".to_owned(), ""),
    };
    let depth = block.look.indent;
    while nest.last().is_some_and(|&(d, _)| d >= depth) {
        nest.pop();
    }
    // A depth with no parent above it counts as the next one: more spaces would make it code.
    let column = nest.last().map_or(0, |&(_, c)| c);
    let text_column = column + lead.len();
    nest.push((depth, text_column));
    let body = lines(&runs(block, label)).join(&format!("\\\n{}", " ".repeat(text_column)));
    format!("{}{lead}{task}{body}", " ".repeat(column))
        .trim_end_matches(' ')
        .to_owned()
}

/// A block that is not a list item; `None` for one with no text.
fn plain_block(block: &Block, label: Label) -> Option<String> {
    let runs = runs(block, label);
    let raw: String = runs.iter().map(|r| r.text.as_str()).collect();
    if raw.trim().is_empty() {
        return None;
    }
    Some(match block.kind {
        RichBlockKind::Code => fenced(&raw, ""),
        RichBlockKind::Math => fenced(&raw, "math"),
        RichBlockKind::Heading => {
            let mut one_line = runs;
            for run in &mut one_line {
                run.text = run.text.replace('\n', " ");
            }
            let mut text = lines(&one_line).join(" ");
            // A closing `#` would be dropped.
            if text.ends_with('#') && !text.ends_with("\\#") {
                text.insert(text.len() - 1, '\\');
            }
            format!(
                "{} {text}",
                "#".repeat(usize::from(block.level.clamp(1, 3)))
            )
        }
        RichBlockKind::Callout => format!("> {}", lines(&runs).join("\\\n> ")),
        RichBlockKind::Paragraph | RichBlockKind::List => lines(&runs).join("\\\n"),
    })
}

fn fenced(text: &str, info: &str) -> String {
    let fence = "`".repeat(longest_backticks(text).max(2) + 1);
    format!("{fence}{info}\n{text}\n{fence}")
}

fn longest_backticks(text: &str) -> usize {
    text.split(|c| c != '`').map(str::len).max().unwrap_or(0)
}

/// The lines of a block, each with its styles written out. No style runs over a line break.
fn lines(runs: &[Run]) -> Vec<String> {
    let mut lines: Vec<Vec<Run>> = vec![Vec::new()];
    for run in runs {
        for (i, part) in run.text.split('\n').enumerate() {
            if i > 0 {
                lines.push(Vec::new());
            }
            if part.is_empty() {
                continue;
            }
            // What Markdown cannot show must not split a run.
            let mut style = run.style.clone();
            (style.underline, style.color, style.highlight) = (false, None, None);
            let line = lines.last_mut().expect("never empty");
            match line.last_mut() {
                Some(last) if last.style == style => last.text.push_str(part),
                _ => line.push(Run {
                    text: part.to_owned(),
                    style,
                }),
            }
        }
    }
    while lines.len() > 1 && lines.last().is_some_and(Vec::is_empty) {
        lines.pop();
    }
    lines
        .iter()
        .map(|line| {
            let mut out = String::new();
            wrap(line, 0, None, None, &mut out);
            start_of_line(out)
        })
        .collect()
}

/// The styles that wrap other text, outermost first. Code is the innermost and holds raw text.
const WRAPPERS: usize = 4;

fn wrapper(run: &Run, level: usize) -> Option<&str> {
    let on = |yes: bool, mark| yes.then_some(mark);
    match level {
        0 => run.style.href.as_deref(),
        1 => on(run.style.strike, "~~"),
        2 => on(run.style.bold, "**"),
        _ => on(run.style.italic, "*"),
    }
}

/// Writes `runs` from wrapper `level` inwards. `before` and `after` are the characters of the
/// text around them.
fn wrap(runs: &[Run], level: usize, before: Option<char>, after: Option<char>, out: &mut String) {
    if level == WRAPPERS {
        for run in runs {
            if run.style.code {
                code_span(&run.text, out);
            } else {
                escape(&run.text, out);
            }
        }
        return;
    }
    let mut from = 0;
    while from < runs.len() {
        let mark = wrapper(&runs[from], level);
        let to = from
            + runs[from..]
                .iter()
                .take_while(|r| wrapper(r, level) == mark)
                .count();
        let group = &runs[from..to];
        let prev = if from == 0 {
            before
        } else {
            runs[from - 1].text.chars().last()
        };
        let next = runs.get(to).map_or(after, |r| r.text.chars().next());
        from = to;
        let Some(mark) = mark else {
            wrap(group, level + 1, prev, next, out);
            continue;
        };
        let mut inner = String::new();
        // Inside a delimiter the neighbour is punctuation.
        wrap(group, level + 1, Some('*'), Some('*'), &mut inner);
        // A delimiter next to a space opens or closes nothing, so spaces go outside.
        let core = inner.trim_matches(' ');
        if core.is_empty() {
            out.push_str(&inner);
            continue;
        }
        let lead = &inner[..inner.len() - inner.trim_start_matches(' ').len()];
        let trail = &inner[lead.len() + core.len()..];
        out.push_str(lead);
        if level == 0 {
            // `!` before a link would make it an image.
            if out.ends_with('!') {
                out.insert(out.len() - 1, '\\');
            }
            let url = encode_url(mark, " ()<>\\");
            out.push_str(&format!("[{core}]({url})"));
        } else {
            let text = || group.iter().flat_map(|r| r.text.chars());
            let first = text().find(|c| *c != ' ');
            let last = text().rfind(|c| *c != ' ');
            // A delimiter against punctuation works only if no letter is on its other side.
            let other = |c: char| {
                matches!(c, '`' | '<' | '>' | '[' | ')')
                    || matches!(c, '*' | '~') && !mark.contains(c)
            };
            let letter = |c: Option<char>| c.is_some_and(char::is_alphanumeric);
            let opens =
                !lead.is_empty() || !letter(prev) || letter(first) && !core.starts_with(other);
            let closes =
                !trail.is_empty() || !letter(next) || letter(last) && !core.ends_with(other);
            // Two delimiters side by side read as one.
            let touching = lead.is_empty() && ends_in_delimiter(out);
            if opens && closes && !touching {
                out.push_str(&format!("{mark}{core}{mark}"));
            } else {
                let tag = match mark {
                    "~~" => "del",
                    "**" => "strong",
                    _ => "em",
                };
                out.push_str(&format!("<{tag}>{core}</{tag}>"));
            }
        }
        out.push_str(trail);
    }
}

fn ends_in_delimiter(out: &str) -> bool {
    let Some(rest) = out.strip_suffix(['*', '~']) else {
        return false;
    };
    // An escaped `\*` is text.
    (rest.len() - rest.trim_end_matches('\\').len()) % 2 == 0
}

fn code_span(text: &str, out: &mut String) {
    let fence = "`".repeat(longest_backticks(text) + 1);
    let spaced = text.starts_with(' ') && text.ends_with(' ') && !text.trim().is_empty();
    let pad = if spaced || text.starts_with('`') || text.ends_with('`') {
        " "
    } else {
        ""
    };
    out.push_str(&format!("{fence}{pad}{text}{pad}{fence}"));
}

fn escape(text: &str, out: &mut String) {
    for c in text.chars() {
        if matches!(
            c,
            '\\' | '`' | '*' | '_' | '[' | ']' | '<' | '>' | '~' | '&' | '|'
        ) {
            out.push('\\');
        }
        out.push(c);
    }
}

/// Keeps a line of text from reading as a heading, list, rule or indented code.
fn start_of_line(line: String) -> String {
    let mut chars = line.chars();
    match chars.next() {
        // Leading blanks are dropped or make a code block: the first is written as a reference.
        Some(' ') => format!("&#32;{}", chars.as_str()),
        Some('\t') => format!("&#9;{}", chars.as_str()),
        Some('#' | '-' | '+' | '=') => format!("\\{line}"),
        _ => {
            let digits = line.len() - line.trim_start_matches(|c: char| c.is_ascii_digit()).len();
            let mut line = line;
            if digits > 0 && line[digits..].starts_with(['.', ')']) {
                line.insert(digits, '\\');
            }
            line
        }
    }
}
