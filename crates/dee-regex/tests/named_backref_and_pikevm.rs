use dee_regex::ast::{Expr, Flags};
use dee_regex::nfa::compile;
use dee_regex::parser::parse_regex;
use dee_regex::pikevm::{find_all, find_all_with, UNMATCHED_SLOT};
use dee_regex::{analyze_json, check_json, match_json};

#[test]
fn named_backref_resolves_python_and_angle_groups_to_actual_group_index() {
    let parsed = parse_regex(r"(a)(?P<target>b)(c)(?P=target)", Flags::default()).unwrap();
    assert_eq!(parsed.num_groups, 3);
    assert!(parsed.has_backref);
    assert_eq!(parsed.group_names, vec![(2, String::from("target"))]);

    let Expr::Seq(items) = &parsed.root.kind else {
        panic!("expected root sequence, got {:?}", parsed.root.kind);
    };
    assert_eq!(items.len(), 4);
    assert_eq!(items[3].kind, Expr::Backref(2));

    let graph = analyze_json(r"(a)(?P<target>b)(c)(?P=target)", "");
    assert!(graph.contains("\"ok\":true"));
    assert!(graph.contains("\"has_backref\":true"));
    assert!(graph.contains("\"label\":\"\\\\2\""));
    assert!(!graph.contains("\"label\":\"\\\\1\""));
}

#[test]
fn named_backref_supports_angle_groups_and_k_escape_and_nested_indices() {
    let parsed = parse_regex(
        r"(?<first>x)(?:noncap)(?<second>y)(?P=second)\k<first>\k<second>",
        Flags::default(),
    )
    .unwrap();
    assert_eq!(parsed.num_groups, 2);
    assert!(parsed.has_backref);

    let Expr::Seq(items) = &parsed.root.kind else {
        panic!("expected root sequence");
    };
    assert_eq!(items[3].kind, Expr::Backref(2));
    assert_eq!(items[4].kind, Expr::Backref(1));
    assert_eq!(items[5].kind, Expr::Backref(2));

    let nested = parse_regex(
        r"(?P<outer>a(?P<inner>b))(?P=inner)(?P=outer)",
        Flags::default(),
    )
    .unwrap();
    let Expr::Seq(n_items) = &nested.root.kind else {
        panic!("expected root sequence");
    };
    assert_eq!(n_items[1].kind, Expr::Backref(2));
    assert_eq!(n_items[2].kind, Expr::Backref(1));
}

#[test]
fn named_backref_rejects_unknown_and_forward_group_names() {
    let err1 = parse_regex(r"(?P<known>a)(?P=unknown)", Flags::default()).unwrap_err();
    assert_eq!(err1.message, "unknown group name");

    let err2 = parse_regex(r"(?P=later)(?P<later>a)", Flags::default()).unwrap_err();
    assert_eq!(err2.message, "unknown group name");

    let err3 = parse_regex(r"(?<known>a)\k<missing>", Flags::default()).unwrap_err();
    assert_eq!(err3.message, "unknown group name");

    let err4 = parse_regex(r"\kfoo", Flags::default()).unwrap_err();
    assert_eq!(err4.message, "expected '<' after \\k");

    let json = check_json(r"(?P<ok>a)(?P=nope)", "");
    assert!(json.contains("\"ok\":false"));
    assert!(json.contains("\"code\":\"PARSE_ERROR\""));
}

#[test]
fn named_group_rejects_duplicate_names() {
    let err1 = parse_regex(r"(?P<dup>a)(?P<dup>b)", Flags::default()).unwrap_err();
    assert_eq!(err1.message, "duplicate group name");
    assert_eq!(err1.pos, 14);

    let err2 = parse_regex(r"(?<dup>a)(?<dup>b)\k<dup>", Flags::default()).unwrap_err();
    assert_eq!(err2.message, "duplicate group name");
    assert_eq!(err2.pos, 12);

    let json = check_json(r"(?<dup>a)(?<dup>b)\k<dup>", "");
    assert!(json.contains("\"ok\":false"));
    assert!(json.contains("\"code\":\"PARSE_ERROR\""));
    assert!(json.contains("duplicate group name"));
}

#[test]
fn pikevm_usize_slots_and_unmatched_sentinels_roundtrip() {
    let parsed = parse_regex(r"(?<word>[a-z]+)(?:-(\d+))?", Flags::default()).unwrap();
    let prog = compile(&parsed).unwrap();
    let text = "alpha-42 beta";

    let mut raw_slots: Vec<Vec<usize>> = Vec::new();
    let (count, _, _, _, _) = find_all_with(&prog, text, 10, |_s, _e, slots| {
        raw_slots.push(slots.to_vec());
    });
    assert_eq!(count, 2);
    assert_eq!(raw_slots[0], vec![0, 8, 0, 5, 6, 8]);
    assert_eq!(
        raw_slots[1],
        vec![9, 13, 9, 13, UNMATCHED_SLOT, UNMATCHED_SLOT]
    );

    let out = find_all(&prog, text, 10);
    assert_eq!(out.matches.len(), 2);
    assert_eq!(out.matches[0].groups, vec![(0, 8), (0, 5), (6, 8)]);
    assert_eq!(out.matches[1].groups, vec![(9, 13), (9, 13), (-1, -1)]);

    let mj = match_json(r"(?<word>[a-z]+)(?:-(\d+))?", "", text);
    assert!(mj.contains("\"ok\":true"));
    assert!(mj.contains("\"matched\":false,\"start\":-1,\"end\":-1"));
}
