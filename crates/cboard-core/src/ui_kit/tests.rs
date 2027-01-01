use super::*;
use std::collections::HashSet;

#[test]
fn every_item_is_correct_at_its_own_size() {
    assert!((12..=16).contains(&KIT.len()));
    let mut names = HashSet::new();
    for item in KIT {
        assert!(
            names.insert(item.key) && names.insert(item.name),
            "{}",
            item.name
        );
        assert!(!item.parts.is_empty(), "{}", item.name);
        for p in item.parts {
            let inside = p.x >= 0.0 && p.y >= 0.0 && p.x + p.w <= item.w && p.y + p.h <= item.h;
            // Text boxes are a line high with a little room; a row may use all of it.
            let near = p.words().is_some() && p.y + p.h <= item.h + 2.0 && p.x + p.w <= item.w;
            assert!(inside || near, "{}: {}", item.name, p.name);
            assert!(p.kind().allowed_under(Some(SceneNodeKind::ComponentMaster)));
        }
    }
}

#[test]
fn items_are_found_by_key_or_name_and_make_a_root_main() {
    for named in ["primary-button", "kit:primary-button", "Primary Button"] {
        assert_eq!(
            find(named).map(|k| k.key),
            Some("primary-button"),
            "{named}"
        );
    }
    assert!(find("nope").is_none());
    let ops = find("badge").unwrap().main_ops("m");
    assert_eq!(ops.len(), 3);
    assert!(matches!(
        &ops[0],
        SceneOp::Create { kind: SceneNodeKind::ComponentMaster, parent: None, meta, .. }
            if meta["kit"] == "badge"
    ));
}
