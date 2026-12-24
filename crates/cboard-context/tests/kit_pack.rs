//! `cboard pack`.

use cboard_context::kit::pack::{parse_pack_args, PackFormat};

#[test]
fn parses_a_target_budget_and_format() {
    let argv = ["src/a.rs", "--budget", "900", "--format", "json"].map(String::from);
    let args = parse_pack_args(&argv).unwrap();
    assert_eq!(args.target, "src/a.rs");
    assert_eq!(args.budget, Some(900));
    assert_eq!(args.format, PackFormat::Json);
}
