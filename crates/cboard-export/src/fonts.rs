//! The fonts of this computer: the ones the screen draws with, and the ones to fall back to for
//! the characters they lack. A font whose licence forbids embedding is never used.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex, OnceLock},
};
use usvg::fontdb::{Database, Family, Query, Weight, ID};

/// Families to try, in order, for a character the text font does not have.
const FALLBACKS: [&str; 20] = [
    // Windows
    "Segoe UI",
    "Segoe UI Emoji",
    "Segoe UI Symbol",
    "Microsoft YaHei",
    "Yu Gothic",
    "Malgun Gothic",
    "Nirmala UI",
    "Leelawadee UI",
    "Ebrima",
    // macOS
    "Apple Color Emoji",
    "PingFang SC",
    "Hiragino Sans",
    "Apple SD Gothic Neo",
    "Arial Unicode MS",
    // Linux
    "Noto Color Emoji",
    "Noto Sans CJK SC",
    "Noto Sans",
    "DejaVu Sans",
    "Noto Sans Symbols",
    "Noto Sans Symbols2",
];

pub fn database() -> Arc<Database> {
    static FONTS: OnceLock<Arc<Database>> = OnceLock::new();
    Arc::clone(FONTS.get_or_init(|| {
        let mut db = Database::new();
        db.load_system_fonts();
        Arc::new(db)
    }))
}

/// The family an installed font goes by, for the name the screen uses. It is written into an
/// attribute and a CSS list, so the characters that end either are dropped.
pub fn family(name: &str) -> String {
    let system = if cfg!(windows) {
        "Segoe UI"
    } else if cfg!(target_os = "macos") {
        "Helvetica Neue"
    } else {
        "IBM Plex Sans"
    };
    let name = if name.starts_with('.') { system } else { name };
    name.chars()
        .filter(|c| c.is_alphanumeric() || matches!(c, ' ' | '-' | '_'))
        .collect()
}

fn has_char(db: &Database, id: ID, c: char) -> bool {
    db.with_face_data(id, |data, index| {
        ttf_parser::Face::parse(data, index).is_ok_and(|face| face.glyph_index(c).is_some())
    })
    .unwrap_or(false)
}

/// Whether the font's licence bits allow it in a file. Asked for every piece of text, and every
/// answer reads the font file, so it is kept.
fn may_embed(db: &Database, id: ID) -> bool {
    static KNOWN: Mutex<Option<HashMap<ID, bool>>> = Mutex::new(None);
    let mut known = KNOWN.lock().unwrap_or_else(|e| e.into_inner());
    *known.get_or_insert_default().entry(id).or_insert_with(|| {
        db.with_face_data(id, |data, index| {
            ttf_parser::Face::parse(data, index)
                .is_ok_and(|face| face.permissions() != Some(ttf_parser::Permissions::Restricted))
        })
        .unwrap_or(false)
    })
}

/// Height above and depth below the baseline of the text font, in ems.
pub fn ascent_descent(db: &Database, family: &str) -> (f64, f64) {
    db.query(&Query {
        families: &[Family::Name(family), Family::SansSerif],
        ..Query::default()
    })
    .and_then(|id| {
        db.with_face_data(id, |data, index| {
            let face = ttf_parser::Face::parse(data, index).ok()?;
            let em = f64::from(face.units_per_em());
            Some((
                f64::from(face.ascender()) / em,
                -f64::from(face.descender()) / em,
            ))
        })?
    })
    .unwrap_or((0.95, 0.25))
}

/// The font selection of one rendering. Fallbacks are remembered per character: the search reads
/// font files.
pub fn resolver() -> usvg::FontResolver<'static> {
    let chosen: Mutex<HashMap<(char, bool), Option<ID>>> = Mutex::default();
    let select = usvg::FontResolver::default_font_selector();
    usvg::FontResolver {
        select_font: Box::new(move |font, db| {
            let id = select(font, db).filter(|&id| may_embed(db, id));
            id.or_else(|| {
                db.query(&Query {
                    families: &[Family::SansSerif],
                    weight: Weight(font.weight()),
                    ..Query::default()
                })
            })
        }),
        select_fallback: Box::new(move |c, used, db| {
            let bold = used
                .first()
                .and_then(|&id| db.face(id))
                .is_some_and(|f| f.weight.0 >= 600);
            let usable = |id: ID| !used.contains(&id) && has_char(db, id, c) && may_embed(db, id);
            let mut chosen = chosen.lock().unwrap_or_else(|e| e.into_inner());
            match chosen.get(&(c, bold)) {
                Some(&Some(id)) if !used.contains(&id) => return Some(id),
                Some(None) => return None,
                _ => {}
            }
            let weight = if bold { Weight::BOLD } else { Weight::NORMAL };
            let found = FALLBACKS
                .iter()
                .filter_map(|name| {
                    db.query(&Query {
                        families: &[Family::Name(name)],
                        weight,
                        ..Query::default()
                    })
                })
                .find(|&id| usable(id))
                .or_else(|| db.faces().map(|f| f.id).find(|&id| usable(id)));
            chosen.insert((c, bold), found);
            found
        }),
    }
}

/// Whether `c` belongs to the character before it, so the two are drawn by one font.
fn joins(before: Option<char>, c: char) -> bool {
    matches!(c,
        '\u{200d}' | '\u{fe00}'..='\u{fe0f}' | '\u{20e3}' | '\u{1f3fb}'..='\u{1f3ff}'
        | '\u{e0020}'..='\u{e007f}' | '\u{300}'..='\u{36f}')
        || before == Some('\u{200d}')
}

/// Which installed font draws what. The text engine falls back one character at a time and gives
/// up on a whole line when an emoji of several code points changes its glyph count, so a line is
/// split here and each run is named its own font.
pub struct Coverage {
    db: Arc<Database>,
    /// The text font, then [`FALLBACKS`] that are installed.
    fonts: Vec<(String, ID)>,
    known: Mutex<HashMap<char, usize>>,
}

impl Coverage {
    pub fn new(family: &str) -> Self {
        let db = database();
        let fonts = std::iter::once(family)
            .chain(FALLBACKS)
            .enumerate()
            .filter_map(|(i, name)| {
                let fallbacks: &[Family] = if i == 0 {
                    &[Family::Name(name), Family::SansSerif]
                } else {
                    &[Family::Name(name)]
                };
                let id = db.query(&Query {
                    families: fallbacks,
                    ..Query::default()
                })?;
                may_embed(&db, id).then(|| (name.to_owned(), id))
            })
            .collect();
        Self {
            db,
            fonts,
            known: Mutex::default(),
        }
    }

    /// The first font that has `c`; the text font when none has.
    fn font_of(&self, c: char) -> usize {
        if c.is_ascii() {
            return 0;
        }
        *self
            .known
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry(c)
            .or_insert_with(|| {
                self.fonts
                    .iter()
                    .position(|f| has_char(&self.db, f.1, c))
                    .unwrap_or(0)
            })
    }

    /// `line` cut where the font changes, each part with the family that draws it.
    pub fn runs<'a>(&'a self, line: &'a str) -> Vec<(&'a str, &'a str)> {
        let text_font = self.fonts.first().map_or("sans-serif", |f| f.0.as_str());
        if line.is_ascii() {
            return vec![(text_font, line)];
        }
        let mut cuts: Vec<(usize, usize)> = Vec::new();
        let mut before = None;
        for (i, c) in line.char_indices() {
            let joined = joins(before, c);
            before = Some(c);
            // A space takes the font of the run it follows.
            if joined || (c == ' ' && !cuts.is_empty()) {
                continue;
            }
            let font = self.font_of(c);
            if cuts.last().is_none_or(|l| l.1 != font) {
                cuts.push((i, font));
            }
        }
        cuts.iter()
            .enumerate()
            .map(|(n, &(from, font))| {
                let to = cuts.get(n + 1).map_or(line.len(), |next| next.0);
                let name = self.fonts.get(font).map_or(text_font, |f| f.0.as_str());
                (name, &line[from..to])
            })
            .collect()
    }
}
