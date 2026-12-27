use super::*;
use crate::notes::{Align, Block, BlockLook, DocFont, ListStyle, Page};
use cboard_core::notes::{spans_from_delta, Span};
use cboard_core::scene::{PageTemplate, RichBlockKind};
use serde_json::{json, Value};
use std::io::Read;

fn block(kind: RichBlockKind, text: &str) -> Block {
    rich(
        kind,
        if text.is_empty() {
            Vec::new()
        } else {
            vec![Span::plain(text)]
        },
    )
}

fn rich(kind: RichBlockKind, spans: Vec<Span>) -> Block {
    Block {
        id: "b".into(),
        kind,
        spans,
        pos: 0,
        level: 1,
        list: ListStyle::Bullet,
        checked: false,
        x: None,
        y: None,
        w: None,
        look: BlockLook::default(),
        picture: None,
    }
}

fn para(text: &str) -> Block {
    block(RichBlockKind::Paragraph, text)
}

fn heading(level: u8, text: &str) -> Block {
    Block {
        level,
        ..block(RichBlockKind::Heading, text)
    }
}

fn item(list: ListStyle, indent: u8, text: &str) -> Block {
    let mut b = Block {
        list,
        ..block(RichBlockKind::List, text)
    };
    b.look.indent = indent;
    b
}

fn divider() -> Block {
    let mut b = para("");
    b.look.divider = true;
    b
}

fn spans(delta: Value) -> Vec<Span> {
    spans_from_delta(&delta)
}

fn doc(blocks: Vec<Block>) -> Vec<Page> {
    vec![Page {
        id: "p".into(),
        template: PageTemplate::Doc,
        w: 816.0,
        h: 1056.0,
        blocks,
        layers: Vec::new(),
        strokes: Vec::new(),
        pdf: None,
    }]
}

fn label(target: &str) -> String {
    format!("Title of {target}")
}

fn md(blocks: Vec<Block>) -> String {
    to_markdown(&doc(blocks), &label)
}

// ---- File names ---------------------------------------------------------------------------

#[test]
fn a_title_becomes_a_name_every_system_accepts() {
    let name = |t: &str| file_name(t, "docx");
    assert_eq!(name("Q3 plan"), "Q3 plan.docx");
    assert_eq!(name("a/b\\c:d*e?f\"g<h>i|j"), "a b c d e f g h i j.docx");
    assert_eq!(name("  .hidden. . "), "hidden.docx");
    assert_eq!(name("tab\there\nline\u{0}\u{202e}"), "tab here line.docx");
    assert_eq!(name(""), "Untitled document.docx");
    assert_eq!(name("///"), "Untitled document.docx");
    assert_eq!(name("con"), "con_.docx");
    assert_eq!(name("LPT1.notes"), "LPT1_.notes.docx");
    assert_eq!(name("Console"), "Console.docx");
    assert_eq!(name("Ünïcode 😀 שלום"), "Ünïcode 😀 שלום.docx");
}

#[test]
fn a_long_title_is_cut_to_a_length_every_system_accepts() {
    for title in [
        "x".repeat(600),
        "😀".repeat(200),
        format!("{}. .", "a".repeat(199)),
    ] {
        let name = file_name(&title, "md");
        assert!(name.len() <= 204, "{} bytes", name.len());
        assert!(name.ends_with(".md") && !name.ends_with(" .md") && !name.ends_with("..md"));
    }
}

// ---- Markdown -----------------------------------------------------------------------------

#[test]
fn blocks_become_markdown_blocks() {
    let quote = block(RichBlockKind::Callout, "Said\nthen");
    let code = block(RichBlockKind::Code, "let a = `b`;\n```\n*x*");
    let math = block(RichBlockKind::Math, "a_1 + b");
    let out = md(vec![
        heading(1, "One"),
        heading(3, "Three #"),
        para("First\nsecond"),
        para(""),
        quote,
        divider(),
        code,
        math,
    ]);
    assert_eq!(
        out,
        "# One\n\n### Three \\#\n\nFirst\\\nsecond\n\n> Said\\\n> then\n\n---\n\n\
         ````\nlet a = `b`;\n```\n*x*\n````\n\n```math\na_1 + b\n```\n"
    );
}

#[test]
fn lists_nest_number_and_restart_as_on_screen() {
    use ListStyle::{Bullet, Numbered, Task};
    let mut done = item(Task, 0, "done");
    done.checked = true;
    let out = md(vec![
        item(Numbered, 0, "one"),
        item(Numbered, 1, "one a"),
        item(Bullet, 2, "dot"),
        item(Numbered, 0, "two"),
        para("break"),
        item(Numbered, 0, "again"),
        item(Bullet, 3, "skipped levels"),
        done,
        item(Task, 0, "open"),
    ]);
    assert_eq!(
        out,
        "1. one\n   1. one a\n      - dot\n2. two\n\nbreak\n\n1. again\n   - skipped levels\n\
         - [x] done\n- [ ] open\n"
    );
}

#[test]
fn numbered_lists_split_by_an_empty_line_stay_two_lists() {
    let out = md(vec![
        item(ListStyle::Numbered, 0, "a"),
        para(""),
        item(ListStyle::Numbered, 0, "b"),
    ]);
    let (kinds, _) = read_markdown(&out);
    assert_eq!(
        kinds.iter().filter(|k| *k == "List").count(),
        2,
        "{out:?} {kinds:?}"
    );
}

#[test]
fn styles_and_links_become_markdown_and_unsupported_ones_leave_plain_text() {
    let b = rich(
        RichBlockKind::Paragraph,
        spans(json!([
            {"insert": "bold ", "attributes": {"bold": true}},
            {"insert": "both", "attributes": {"bold": true, "italic": true}},
            {"insert": " "},
            {"insert": "gone", "attributes": {"strike": true}},
            {"insert": " "},
            {"insert": "a`b", "attributes": {"code": true}},
            {"insert": " "},
            {"insert": "site", "attributes": {"link": "https://e.com/a (b)"}},
            {"insert": " "},
            {"insert": "bad", "attributes": {"link": "javascript:alert(1)"}},
            {"insert": " "},
            {"insert": "red", "attributes": {"color": "#dc2626", "highlight": "#fef08a", "underline": true}},
        ])),
    );
    let mut centred = b.clone();
    centred.look = BlockLook {
        align: Align::Center,
        indent: 2,
        font: DocFont::Serif,
        size: Some(30),
        divider: false,
    };
    let want = "**bold *both*** ~~gone~~ ``a`b`` [site](https://e.com/a%20%28b%29) bad red\n";
    assert_eq!(md(vec![b]), want);
    assert_eq!(md(vec![centred]), want);
}

#[test]
fn cite_and_wikilink_tokens_become_their_titles() {
    let b = rich(
        RichBlockKind::Paragraph,
        spans(json!([
            {"insert": "see [[cite:ab"},
            {"insert": "c]] and [[wikilink:d]]."},
        ])),
    );
    assert_eq!(md(vec![b]), "see Title of abc and Title of d.\n");
}

/// Each character of the visible text with the styles it has, as a Markdown reader sees them.
type Seen = Vec<(char, [bool; 4], Option<String>)>;

fn read_markdown(text: &str) -> (Vec<String>, Seen) {
    use ::markdown::mdast::Node;
    fn walk(
        n: &Node,
        style: [bool; 4],
        link: Option<&str>,
        kinds: &mut Vec<String>,
        out: &mut Seen,
    ) {
        let push = |out: &mut Seen, text: &str, style| {
            out.extend(text.chars().map(|c| (c, style, link.map(str::to_owned))));
        };
        let mut style = style;
        let mut link = link.map(str::to_owned);
        match n {
            Node::Text(t) => push(out, &t.value, style),
            Node::InlineCode(t) => {
                style[3] = true;
                push(out, &t.value, style);
            }
            Node::Break(_) => push(out, "\n", [false; 4]),
            // An inline HTML fallback for emphasis is read as the style it stands for.
            Node::Html(h) => kinds.push(format!("html:{}", h.value)),
            Node::Strong(_) => style[0] = true,
            Node::Emphasis(_) => style[1] = true,
            Node::Delete(_) => style[2] = true,
            Node::Link(l) => link = Some(l.url.clone()),
            Node::Root(_) | Node::Paragraph(_) => {}
            other => kinds.push(
                format!("{other:?}")
                    .split([' ', '(', '{'])
                    .next()
                    .unwrap()
                    .to_owned(),
            ),
        }
        let mut html = [0usize; 3];
        for child in n.children().into_iter().flatten() {
            if let Node::Html(h) = child {
                match h.value.as_str() {
                    "<strong>" => html[0] += 1,
                    "</strong>" => html[0] -= 1,
                    "<em>" => html[1] += 1,
                    "</em>" => html[1] -= 1,
                    "<del>" => html[2] += 1,
                    "</del>" => html[2] -= 1,
                    // Only separates two lists.
                    "<!-- -->" => {}
                    other => panic!("unexpected HTML {other}"),
                }
                continue;
            }
            let mut inner = style;
            for i in 0..3 {
                inner[i] |= html[i] > 0;
            }
            walk(child, inner, link.as_deref(), kinds, out);
        }
    }
    let tree = ::markdown::to_mdast(text, &::markdown::ParseOptions::gfm()).unwrap();
    let (mut kinds, mut seen) = (Vec::new(), Vec::new());
    walk(&tree, [false; 4], None, &mut kinds, &mut seen);
    (kinds, seen)
}

#[test]
fn plain_text_with_markdown_characters_stays_plain() {
    let hostile = [
        "*a* _b_ **c** `d` ~~e~~ [f](g) ![h](i) <j> &amp; \\k |l|",
        "# not a heading",
        "> not a quote",
        "- not a bullet",
        "+ plus",
        "1. not a number",
        "1) nor this",
        "=== not an underline",
        "---",
        "```",
        "~~~",
        "    not code",
        "\tnor this",
        "[x]: reference",
        "[ ] not a task",
        "😀 שלום مرحبا *",
        "a\n# b\n- c\n2. d\n===\n---\n    e",
        "a | b\n--|--\n1 | 2",
    ];
    for text in hostile {
        for kind in [RichBlockKind::Paragraph, RichBlockKind::Heading] {
            let out = md(vec![block(kind, text)]);
            let (kinds, seen) = read_markdown(&out);
            let want: &[&str] = if kind == RichBlockKind::Heading {
                &["Heading"]
            } else {
                &[]
            };
            assert_eq!(kinds, want, "{text:?} became {out:?}");
            let shown: String = seen.iter().map(|(c, ..)| *c).collect();
            let expected = if kind == RichBlockKind::Heading {
                text.replace('\n', " ")
            } else {
                text.to_owned()
            };
            assert_eq!(shown, expected, "{out:?}");
            assert!(
                seen.iter().all(|(_, s, l)| *s == [false; 4] && l.is_none()),
                "{out:?}"
            );
        }
        let out = md(vec![item(ListStyle::Bullet, 0, text)]);
        let (kinds, seen) = read_markdown(&out);
        assert_eq!(kinds, ["List", "ListItem"], "{text:?} became {out:?}");
        let shown: String = seen.iter().map(|(c, ..)| *c).collect();
        assert_eq!(shown, text, "{out:?}");
    }
}

#[test]
fn any_mix_of_styled_runs_reads_back_with_the_same_styles() {
    const TEXTS: [&str; 7] = ["a", " b ", "(c)", "*", "d.", "_", "!"];
    const MARKS: [&[&str]; 9] = [
        &[],
        &["bold"],
        &["italic"],
        &["strike"],
        &["code"],
        &["bold", "italic"],
        &["italic", "strike"],
        &["link"],
        &["link", "bold"],
    ];
    let mut choices = Vec::new();
    for t in TEXTS {
        for m in MARKS {
            let value = |k: &str| {
                if k == "link" {
                    json!("https://e.com/x")
                } else {
                    json!(true)
                }
            };
            let marks = m.iter().map(|k| ((*k).to_owned(), value(k))).collect();
            choices.push(Span {
                text: t.into(),
                marks,
            });
        }
    }
    let check = |runs: Vec<Span>| {
        let out = md(vec![rich(RichBlockKind::Paragraph, runs.clone())]);
        let (_, seen) = read_markdown(&out);
        let mut want: Seen = runs
            .iter()
            .flat_map(|s| {
                let style = ["bold", "italic", "strike", "code"].map(|k| s.marks.contains_key(k));
                let link = s
                    .marks
                    .get("link")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                s.text.chars().map(move |c| (c, style, link.clone()))
            })
            .collect();
        // A reader drops the spaces that end a paragraph, and styles on spaces do not show.
        let tidy = |v: &mut Seen| {
            while v.first().is_some_and(|(c, ..)| *c == ' ') {
                v.remove(0);
            }
            while v.last().is_some_and(|(c, ..)| *c == ' ') {
                v.pop();
            }
            for (c, s, l) in v.iter_mut() {
                if *c == ' ' {
                    *s = [false; 4];
                    *l = None;
                }
            }
        };
        let mut seen = seen;
        tidy(&mut seen);
        tidy(&mut want);
        assert_eq!(seen, want, "{runs:?} became {out:?}");
    };
    for a in &choices {
        for b in &choices {
            check(vec![a.clone(), b.clone()]);
            for c in choices.iter().step_by(13) {
                check(vec![a.clone(), b.clone(), c.clone()]);
            }
        }
    }
}

// ---- Word ---------------------------------------------------------------------------------

struct Docx(std::collections::BTreeMap<String, String>);

impl Docx {
    /// Unzips the file and checks that every part is well-formed XML and every link resolves.
    fn open(blocks: Vec<Block>) -> Docx {
        let bytes = to_docx(&doc(blocks), &label).unwrap();
        let mut zip = zip::ZipArchive::new(std::io::Cursor::new(bytes)).expect("a zip file");
        let mut parts = std::collections::BTreeMap::new();
        for i in 0..zip.len() {
            let mut file = zip.by_index(i).unwrap();
            let mut text = String::new();
            let name = file.name().unwrap().into_owned();
            file.read_to_string(&mut text).unwrap();
            let parsed = roxmltree::Document::parse(&text);
            assert!(parsed.is_ok(), "{name}: {parsed:?}");
            parts.insert(name, text);
        }
        let docx = Docx(parts);
        let types = docx.xml("[Content_Types].xml");
        for name in docx
            .0
            .keys()
            .filter(|n| n.starts_with("word/") && !n.contains("_rels"))
        {
            assert!(
                types
                    .descendants()
                    .any(|n| n.attribute("PartName") == Some(&format!("/{name}"))),
                "no content type for {name}"
            );
        }
        for (rels, base) in [
            ("_rels/.rels", ""),
            ("word/_rels/document.xml.rels", "word/"),
        ] {
            for r in docx
                .xml(rels)
                .descendants()
                .filter(|n| n.has_tag_name_local("Relationship"))
            {
                if r.attribute("TargetMode") != Some("External") {
                    let target = format!("{base}{}", r.attribute("Target").unwrap());
                    assert!(docx.0.contains_key(&target), "missing {target}");
                }
            }
        }
        let ids: Vec<String> = docx
            .xml("word/_rels/document.xml.rels")
            .descendants()
            .filter_map(|n| n.attribute("Id").map(str::to_owned))
            .collect();
        for n in docx.xml("word/document.xml").descendants() {
            for a in n.attributes().filter(|a| a.name() == "id") {
                assert!(
                    ids.iter().any(|i| i == a.value()),
                    "no relationship {}",
                    a.value()
                );
            }
        }
        docx
    }

    fn xml(&self, part: &str) -> roxmltree::Document<'_> {
        roxmltree::Document::parse(&self.0[part]).unwrap()
    }

    /// Each body paragraph: its text and a short description of its own and its runs' properties.
    fn paragraphs(&self) -> Vec<Para> {
        let xml = self.xml("word/document.xml");
        xml.descendants()
            .filter(|n| n.has_tag_name_local("p"))
            .map(|p| {
                let props = |n: roxmltree::Node| -> Vec<String> {
                    n.descendants()
                        .filter(|c| c.is_element() && c != &n)
                        .map(|c| {
                            let attrs: Vec<String> = c
                                .attributes()
                                .map(|a| format!("{}={}", a.name(), a.value()))
                                .collect();
                            format!("{} {}", c.tag_name().name(), attrs.join(" "))
                                .trim()
                                .to_owned()
                        })
                        .collect()
                };
                let child = |n: roxmltree::Node<'_, '_>, name: &str| {
                    n.children()
                        .find(|c| c.has_tag_name_local(name))
                        .map(&props)
                        .unwrap_or_default()
                };
                let runs = p
                    .descendants()
                    .filter(|n| n.has_tag_name_local("r"))
                    .map(|r| {
                        let text = r
                            .children()
                            .map(|c| match c.tag_name().name() {
                                "t" => c.text().unwrap_or("").to_owned(),
                                "br" => "\n".to_owned(),
                                "tab" => "\t".to_owned(),
                                _ => String::new(),
                            })
                            .collect::<String>();
                        (text, child(r, "rPr"))
                    })
                    .collect();
                Para {
                    props: child(p, "pPr"),
                    runs,
                }
            })
            .collect()
    }
}

trait LocalName {
    fn has_tag_name_local(&self, name: &str) -> bool;
}

impl LocalName for roxmltree::Node<'_, '_> {
    fn has_tag_name_local(&self, name: &str) -> bool {
        self.is_element() && self.tag_name().name() == name
    }
}

#[derive(Debug)]
struct Para {
    props: Vec<String>,
    runs: Vec<(String, Vec<String>)>,
}

impl Para {
    fn text(&self) -> String {
        self.runs.iter().map(|(t, _)| t.as_str()).collect()
    }

    fn has(&self, prop: &str) -> bool {
        self.props.iter().any(|p| p == prop)
    }

    fn num(&self) -> (String, String) {
        let get = |key: &str| {
            self.props
                .iter()
                .find_map(|p| p.strip_prefix(key))
                .unwrap_or_else(|| panic!("no {key} in {:?}", self.props))
                .to_owned()
        };
        (get("numId val="), get("ilvl val="))
    }
}

#[test]
fn an_empty_document_is_still_a_complete_word_file() {
    for blocks in [Vec::new(), vec![para("")]] {
        let docx = Docx::open(blocks);
        for part in [
            "[Content_Types].xml",
            "_rels/.rels",
            "word/document.xml",
            "word/styles.xml",
            "word/numbering.xml",
            "word/_rels/document.xml.rels",
        ] {
            assert!(docx.0.contains_key(part), "{part}");
        }
        assert_eq!(docx.paragraphs().len(), 1);
    }
    assert_eq!(md(Vec::new()), "");
}

#[test]
fn headings_quotes_code_dividers_and_looks_are_word_formatting() {
    let mut styled = para("styled");
    styled.look = BlockLook {
        align: Align::Justify,
        indent: 2,
        font: DocFont::Serif,
        size: Some(18),
        divider: false,
    };
    let docx = Docx::open(vec![
        heading(1, "H1"),
        heading(2, "H2"),
        heading(3, "H3"),
        block(RichBlockKind::Callout, "quote"),
        block(RichBlockKind::Code, "a\n\tb"),
        divider(),
        styled,
    ]);
    let p = docx.paragraphs();
    for (i, style) in ["Heading1", "Heading2", "Heading3", "Quote", "Code"]
        .iter()
        .enumerate()
    {
        assert!(p[i].has(&format!("pStyle val={style}")), "{:?}", p[i].props);
        assert!(docx.0["word/styles.xml"].contains(&format!("w:styleId=\"{style}\"")));
    }
    assert_eq!(p[4].text(), "a\n\tb");
    assert!(
        p[5].props.iter().any(|p| p.starts_with("bottom ")),
        "{:?}",
        p[5].props
    );
    assert!(
        p[6].has("jc val=both") && p[6].has("ind left=1440"),
        "{:?}",
        p[6].props
    );
    let run = &p[6].runs[0].1;
    assert!(run.contains(&"sz val=36".to_owned()), "{run:?}");
    assert!(
        run.iter().any(|r| r.starts_with("rFonts ascii=Georgia")),
        "{run:?}"
    );
}

#[test]
fn text_styles_colours_and_links_are_run_properties_and_relationships() {
    let b = rich(
        RichBlockKind::Paragraph,
        spans(json!([
            {"insert": "all", "attributes": {
                "bold": true, "italic": true, "underline": true, "strike": true,
                "color": "#dc2626", "highlight": "#fef08a"}},
            {"insert": "code", "attributes": {"code": true}},
            {"insert": "one", "attributes": {"link": "https://e.com/?a=1&b=\"<2>\""}},
            {"insert": "two", "attributes": {"link": "https://e.com/?a=1&b=\"<2>\"", "bold": true}},
            {"insert": "bad", "attributes": {"link": "file:///etc", "color": "red"}},
        ])),
    );
    let docx = Docx::open(vec![b]);
    let p = &docx.paragraphs()[0];
    assert_eq!(p.text(), "allcodeonetwobad");
    for want in [
        "b",
        "i",
        "u val=single",
        "strike",
        "color val=DC2626",
        "shd val=clear color=auto fill=FEF08A",
    ] {
        assert!(
            p.runs[0].1.iter().any(|r| r == want),
            "{want}: {:?}",
            p.runs[0].1
        );
    }
    assert!(p.runs[1].1.contains(&"rStyle val=InlineCode".to_owned()));
    assert!(p.runs[2].1.contains(&"rStyle val=Hyperlink".to_owned()));
    assert!(p.runs[4].1.is_empty(), "{:?}", p.runs[4].1);

    let xml = docx.xml("word/document.xml");
    let links: Vec<_> = xml
        .descendants()
        .filter(|n| n.has_tag_name_local("hyperlink"))
        .collect();
    assert_eq!(links.len(), 1, "one link over both of its runs");
    let rels = docx.xml("word/_rels/document.xml.rels");
    let targets: Vec<_> = rels
        .descendants()
        .filter(|n| n.attribute("TargetMode") == Some("External"))
        .map(|n| n.attribute("Target").unwrap())
        .collect();
    assert_eq!(targets, ["https://e.com/?a=1&b=%22%3C2%3E%22"]);
}

/// The words of a one-link paragraph and the link targets written for it.
fn linked(address: &str) -> (String, Vec<String>) {
    let docx = Docx::open(vec![rich(
        RichBlockKind::Paragraph,
        spans(json!([{"insert": "words", "attributes": {"link": address}}])),
    )]);
    let text = docx.paragraphs()[0].text();
    let rels = docx.xml("word/_rels/document.xml.rels");
    let targets = rels
        .descendants()
        .filter(|n| n.attribute("TargetMode") == Some("External"))
        .map(|n| n.attribute("Target").unwrap().to_owned())
        .collect();
    (text, targets)
}

#[test]
fn a_link_that_is_not_a_uri_is_written_as_plain_text() {
    for bad in [
        "http://[",
        "http://a/%zz",
        "http://a/100%",
        "https://[::1/x",
        "http://a:port/",
        "http://a/#one#two",
    ] {
        assert_eq!(linked(bad), ("words".to_owned(), vec![]), "{bad}");
    }
}

#[test]
fn a_valid_address_stays_as_it_is() {
    for good in [
        "http://[::1]:8080/a?q=1#frag",
        "https://e.com/a%20b%C3%A9",
        "https://bücher.example/straße?q=ü#ö",
        "mailto:a@e.com?subject=Hi",
    ] {
        assert_eq!(linked(good).1, [good]);
    }
    // Brackets after the host are common in query strings; escaped, the link still works.
    assert_eq!(
        linked("https://e.com/?a[0]=1").1,
        ["https://e.com/?a%5B0%5D=1"]
    );
}

#[test]
fn each_numbered_list_restarts_and_nesting_keeps_its_level() {
    use ListStyle::{Bullet, Numbered, Task};
    let mut done = item(Task, 0, "done");
    done.checked = true;
    let docx = Docx::open(vec![
        item(Numbered, 0, "1"),
        item(Numbered, 1, "1a"),
        item(Numbered, 0, "2"),
        item(Numbered, 1, "2a, restarted"),
        para("break"),
        item(Numbered, 0, "1 again"),
        item(Bullet, 8, "deep"),
        done,
        item(Task, 0, "open"),
    ]);
    let p = docx.paragraphs();
    let (first, nested, second_nested, again) = (p[0].num(), p[1].num(), p[3].num(), p[5].num());
    assert_eq!(p[2].num(), first, "the outer list carries on");
    assert_eq!((nested.1.as_str(), second_nested.1.as_str()), ("1", "1"));
    let ids = [&first.0, &nested.0, &second_nested.0, &again.0];
    assert_eq!(
        ids.iter().collect::<std::collections::BTreeSet<_>>().len(),
        4,
        "{ids:?}"
    );
    assert_eq!(p[6].num().1, "8");

    let numbering = docx.xml("word/numbering.xml");
    let w = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
    // The number format and first-level text of a numId at a level.
    let level = |num: &(String, String)| {
        let n = numbering
            .descendants()
            .find(|n| n.has_tag_name_local("num") && n.attribute((w, "numId")) == Some(&num.0))
            .unwrap_or_else(|| panic!("no num {}", num.0));
        let abs = n
            .children()
            .find(|c| c.has_tag_name_local("abstractNumId"))
            .and_then(|c| c.attribute((w, "val")))
            .unwrap();
        let lvl = numbering
            .descendants()
            .find(|n| {
                n.has_tag_name_local("abstractNum")
                    && n.attribute((w, "abstractNumId")) == Some(abs)
            })
            .unwrap()
            .children()
            .find(|c| c.attribute((w, "ilvl")) == Some(&num.1))
            .unwrap();
        let val = |name: &str| {
            lvl.children()
                .find(|c| c.has_tag_name_local(name))
                .and_then(|c| c.attribute((w, "val")))
                .unwrap()
                .to_owned()
        };
        (abs.to_owned(), val("numFmt"), val("lvlText"))
    };
    assert_eq!(level(&first).1, "decimal");
    assert_eq!(level(&nested).1, "lowerLetter");
    assert_eq!(level(&nested).2, "%2.");
    assert_eq!(level(&p[6].num()).1, "bullet");
    assert_eq!(level(&p[7].num()).2, "\u{2611}");
    assert_eq!(level(&p[8].num()).2, "\u{2610}");
    // A list of its own counter: none of the numbered lists share one.
    let abstracts: std::collections::BTreeSet<_> = [&first, &nested, &second_nested, &again]
        .iter()
        .map(|n| level(n).0)
        .collect();
    assert_eq!(abstracts.len(), 4);
}

#[test]
fn special_characters_emoji_and_right_to_left_text_survive() {
    let text = "<a & \"b\" 'c'> ]]> 😀👨‍👩‍👧 \u{1}\u{fffe}\r  two  spaces ";
    let docx = Docx::open(vec![para(text), para("שלום world"), para("مرحبا")]);
    let p = docx.paragraphs();
    assert_eq!(p[0].text(), "<a & \"b\" 'c'> ]]> 😀👨‍👩‍👧   two  spaces ");
    assert_eq!(p[1].text(), "שלום world");
    for rtl in &p[1..] {
        assert!(rtl.has("bidi"), "{:?}", rtl.props);
        assert!(rtl.runs[0].1.contains(&"rtl".to_owned()), "{:?}", rtl.runs);
    }
    assert!(!p[0].has("bidi"));
}

#[test]
fn a_very_long_document_keeps_every_block_in_order() {
    let blocks: Vec<Block> = (0..5000)
        .map(|i| {
            item(
                ListStyle::Numbered,
                0,
                &format!("item {i} {}", "long ".repeat(50)),
            )
        })
        .chain([para(&"x".repeat(200_000))])
        .collect();
    let docx = Docx::open(blocks.clone());
    let p = docx.paragraphs();
    assert_eq!(p.len(), 5001);
    assert!(p[4999].text().starts_with("item 4999 "));
    assert_eq!(p[5000].text().len(), 200_000);
    let out = md(blocks);
    assert!(out.contains("\n5000. item 4999 "));
}

fn picture(size: Option<(u32, u32)>, alt: &str, caption: &str, data: Option<&[u8]>) -> Block {
    let mut b = para("");
    b.picture = Some(Box::new(crate::notes::Picture {
        asset: Some("a".repeat(64)),
        size,
        alt: alt.into(),
        caption: caption.into(),
        data: data.map(|d| std::sync::Arc::new(d.to_vec())),
    }));
    b
}

const PNG: &[u8] = b"\x89PNG\r\n\x1a\nrest";
const JPEG: &[u8] = &[0xff, 0xd8, 0xff, 0xe0, 1, 2];

#[test]
fn pictures_are_data_links_in_markdown_with_the_data_at_the_end() {
    let text = md(vec![
        para("Before"),
        picture(Some((4, 2)), "A [cat] *here*", "Tom_1", Some(PNG)),
        picture(Some((4, 2)), "", "", Some(JPEG)),
        picture(None, "Gone", "", None),
        para("After"),
    ]);
    assert_eq!(
        text,
        "Before\n\n![A \\[cat\\] \\*here\\*][picture-1]\n\n*Tom\\_1*\n\n![][picture-2]\n\n\
         *\\[Picture not available: Gone\\]*\n\nAfter\n\n\
         [picture-1]: data:image/png;base64,iVBORw0KGgpyZXN0\n\
         [picture-2]: data:image/jpeg;base64,/9j/4AEC\n"
    );
    // A reader takes them as two images.
    let tree = ::markdown::to_mdast(&text, &::markdown::ParseOptions::gfm()).unwrap();
    let seen = format!("{tree:?}");
    assert_eq!(seen.matches("ImageReference").count(), 2, "{seen}");
}

#[test]
fn pictures_are_embedded_in_the_word_file_in_proportion_and_within_the_page() {
    let mut narrow = picture(Some((2000, 1000)), "Wide & <tall>", "A caption", Some(PNG));
    narrow.look.indent = 2;
    let bytes = to_docx(
        &doc(vec![
            picture(Some((100, 50)), "Small", "", Some(JPEG)),
            narrow,
            picture(Some((10, 4000)), "Tall", "", Some(PNG)),
            picture(None, "Gone", "", None),
        ]),
        &label,
    )
    .unwrap();
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
    let mut part = |name: &str| {
        let mut out = Vec::new();
        zip.by_name(name).unwrap().read_to_end(&mut out).unwrap();
        out
    };
    assert_eq!(part("word/media/image1.jpeg"), JPEG);
    assert_eq!(part("word/media/image2.png"), PNG);
    let types = String::from_utf8(part("[Content_Types].xml")).unwrap();
    assert!(types.contains(r#"Extension="png" ContentType="image/png""#));
    assert!(types.contains(r#"Extension="jpeg" ContentType="image/jpeg""#));
    let rels = String::from_utf8(part("word/_rels/document.xml.rels")).unwrap();
    assert!(rels.contains(r#"Id="rIdPic1""#) && rels.contains(r#"Target="media/image1.jpeg""#));
    let document = String::from_utf8(part("word/document.xml")).unwrap();
    let xml = roxmltree::Document::parse(&document).unwrap();
    let all = |tag: &str, attr: &str| -> Vec<String> {
        xml.descendants()
            .filter(|n| n.tag_name().name() == tag)
            .filter_map(|n| {
                n.attributes()
                    .find(|a| a.name() == attr)
                    .map(|a| a.value().to_owned())
            })
            .collect()
    };
    // 9525 EMU to a pixel; the text area is 6.5 by 9 inches, less the indent.
    assert_eq!(all("extent", "cx"), ["952500", "5029200", "20574"]);
    assert_eq!(all("extent", "cy"), ["476250", "2514600", "8229600"]);
    assert_eq!(all("docPr", "descr"), ["Small", "Wide & <tall>", "Tall"]);
    assert_eq!(all("blip", "embed"), ["rIdPic1", "rIdPic2", "rIdPic3"]);
    let words: String = xml
        .descendants()
        .filter(|n| n.tag_name().name() == "t")
        .filter_map(|n| n.text())
        .collect::<Vec<_>>()
        .join("|");
    assert_eq!(words, "A caption|[Picture not available: Gone]");
}
