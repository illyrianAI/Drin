use super::*;
use serde_json::{json, Value};

fn base() -> Value {
    json!({
        "schema": 1, "id": "acme.base64", "version": "1.2.3", "name": "Base64", "api": 1,
        "permissions": ["document:read", "document:replace", "storage"],
        "contributes": {
            "commands": [{"id": "encode", "title": "Encode", "menu": "edit", "key": "Ctrl+Alt+B", "input": "selection"}],
            "formats": [{"id": "acme-ini", "name": "INI", "extensions": ["ini"], "format": true, "preview": "tree"}],
            "settings": [{"id": "wrap_at", "title": "Wrap", "type": "int", "default": 76, "min": 0, "max": 1000}]
        },
        "limits": {"memory_mib": 8}
    })
}

fn parse(v: &Value) -> Result<Manifest, ExtError> {
    Manifest::parse(v.to_string().as_bytes())
}

fn with(path: &[&str], value: Value) -> Value {
    let mut v = base();
    let mut at = &mut v;
    for key in &path[..path.len() - 1] {
        at = match key.parse::<usize>() {
            Ok(i) => &mut at[i],
            Err(_) => &mut at[*key],
        };
    }
    at[path[path.len() - 1]] = value;
    v
}

#[test]
fn a_full_manifest_parses_with_typed_fields() {
    let m = parse(&base()).unwrap();
    assert_eq!((m.publisher(), m.version_triple()), ("acme", (1, 2, 3)));
    assert!(m.has_permission("storage") && !m.has_permission("network"));
    let cmd = &m.contributes.commands[0];
    assert_eq!((cmd.menu, cmd.input), (MenuKind::Edit, InputKind::Selection));
    assert_eq!(m.contributes.formats[0].preview, PreviewKind::Tree);
    assert_eq!(m.limits.memory_mib, 8);
    let round_trip = Manifest::parse(serde_json::to_string(&m).unwrap().as_bytes()).unwrap();
    assert_eq!(round_trip, m);
}

#[test]
fn defaults_apply_to_optional_fields() {
    let m = parse(&json!({"schema":1,"id":"a.b","version":"0.0.1","name":"N","api":1})).unwrap();
    assert!(m.contributes.commands.is_empty() && m.permissions.is_empty() && m.description.is_empty());
    assert_eq!(m.limits.memory_mib, DEFAULT_MEMORY_MIB);
    let m = parse(&with(&["contributes", "commands", "0", "input"], json!("document"))).unwrap();
    assert_eq!(m.contributes.commands[0].input, InputKind::Document);
}

#[test]
fn capability_permissions_are_enforced_by_manifest() {
    assert!(parse(&with(&["permissions"], json!(["storage"]))).unwrap_err().to_string().contains("document:read"));
    assert!(parse(&with(&["permissions"], json!(["document:read"])))
        .unwrap_err()
        .to_string()
        .contains("document:replace"));
    let data_only = json!({
        "schema": 1, "id": "a.theme", "version": "1.0.0", "name": "T", "api": 1,
        "permissions": ["document:read"],
        "contributes": {"snippets": [{"prefix": "x", "title": "X", "body": "x"}]}
    });
    assert!(parse(&data_only).unwrap_err().to_string().contains("data-only"));
}

#[test]
fn every_rule_rejects_with_a_named_field() {
    let cases: Vec<(Value, &str)> = vec![
        (with(&["schema"], json!(2)), "schema"),
        (with(&["api"], json!(3)), "api 3"),
        (with(&["id"], json!("noperiod")), "publisher.name"),
        (with(&["id"], json!("Acme.x")), "publisher.name"),
        (with(&["id"], json!("a.b.c")), "publisher.name"),
        (with(&["version"], json!("1.2")), "MAJOR"),
        (with(&["version"], json!("1.2.3-beta")), "MAJOR"),
        (with(&["version"], json!("1.2.99999999999")), "MAJOR"),
        (with(&["name"], json!("")), "name"),
        (with(&["name"], json!("bad\nname")), "name"),
        (with(&["description"], json!("x".repeat(281))), "description"),
        (with(&["permissions"], json!(["network"])), "network"),
        (with(&["permissions"], json!(["storage", "storage"])), "twice"),
        (with(&["limits", "memory_mib"], json!(65)), "memory_mib"),
        (with(&["limits", "memory_mib"], json!(0)), "memory_mib"),
        (with(&["telemetry"], json!(true)), "unknown field"),
        (with(&["contributes", "commands", "0", "id"], json!("Bad Id")), "command"),
        (with(&["contributes", "commands", "0", "key"], json!("B")), "key"),
        (with(&["contributes", "commands", "0", "menu"], json!("file")), "unknown variant"),
        (with(&["contributes", "commands", "0", "onType"], json!(true)), "unknown field"),
        (with(&["contributes", "formats", "0", "extensions"], json!(["INI"])), "extensions"),
        (with(&["contributes", "formats", "0", "preview"], json!("video")), "unknown variant"),
        (with(&["contributes", "settings", "0", "default"], json!(5000)), "default"),
        (with(&["contributes", "settings", "0", "id"], json!("bad id")), "setting"),
    ];
    for (value, needle) in cases {
        let err = parse(&value).unwrap_err().to_string();
        assert!(err.contains(needle), "expected `{needle}` in `{err}`");
    }
}

#[test]
fn duplicate_ids_and_count_caps_are_refused() {
    let cmd = json!({"id": "x", "title": "X"});
    assert!(parse(&with(&["contributes", "commands"], json!([cmd, cmd]))).unwrap_err().to_string().contains("twice"));
    let many: Vec<Value> = (0..=MAX_COMMANDS).map(|i| json!({"id": format!("c{i}"), "title": "T"})).collect();
    assert!(parse(&with(&["contributes", "commands"], json!(many))).is_err());
    let f = json!({"id": "f", "name": "F"});
    assert!(parse(&with(&["contributes", "formats"], json!([f, f]))).is_err());
    let exts: Vec<String> = (0..=MAX_EXTENSIONS_PER_FORMAT).map(|i| format!("e{i}")).collect();
    assert!(parse(&with(&["contributes", "formats", "0", "extensions"], json!(exts))).is_err());
}

#[test]
fn garbage_and_hostile_documents_never_panic() {
    for bytes in [&b""[..], b"null", b"[]", b"{", &[0xff, 0xfe], br#"{"schema":1e400}"#] {
        assert!(Manifest::parse(bytes).is_err());
    }
    let deep = format!("{}{}", "[".repeat(10_000), "]".repeat(10_000));
    assert!(Manifest::parse(deep.as_bytes()).is_err());
}

#[test]
fn versions_parse_strictly() {
    assert_eq!(parse_version("0.0.0"), Some((0, 0, 0)));
    assert_eq!(parse_version("4294967295.1.2"), Some((u32::MAX, 1, 2)));
    for bad in ["", "1", "1.2", "1.2.3.4", "1..3", "-1.2.3", "1.2.x", " 1.2.3", "4294967296.0.0"] {
        assert_eq!(parse_version(bad), None, "{bad:?}");
    }
}

#[test]
fn providers_parse_and_are_checked() {
    let p = |v: Value| with(&["contributes", "providers"], v);
    let m = parse(&p(json!([{"id":"words","kind":"completion","title":"Words","extensions":["md"]},{"id":"count","kind":"status","title":"Count"}]))).unwrap();
    assert_eq!(m.contributes.providers[0].kind, ProviderKind::Completion);
    assert!(!m.contributes.is_declarative(), "providers need code");
    assert!(parse(&p(json!([{"id":"x","kind":"telepathy","title":"T"}]))).is_err());
    assert!(parse(&p(json!([{"id":"x","kind":"status","title":"T"},{"id":"x","kind":"outline","title":"U"}])))
        .unwrap_err()
        .to_string()
        .contains("twice"));
    assert!(parse(&p(json!([{"id":"Bad Id","kind":"status","title":"T"}]))).is_err());
}

#[test]
fn toolbar_actions_validate_icons_formats_and_per_extension_cap() {
    let ok = json!([
        {"id": "c1", "title": "One", "toolbar": {"icon": "minify", "formats": ["json"]}},
        {"id": "c2", "title": "Two", "toolbar": {"icon": "sort"}},
        {"id": "c3", "title": "Three", "toolbar": {"icon": "sparkle", "formats": ["markdown", "html"]}}
    ]);
    let m = parse(&with(&["contributes", "commands"], ok)).unwrap();
    let tb0 = m.contributes.commands[0].toolbar.as_ref().unwrap();
    assert_eq!(tb0.icon, ToolbarIcon::Minify);
    assert_eq!(tb0.formats, vec!["json"]);

    let too_many = json!([
        {"id": "c1", "title": "1", "toolbar": {"icon": "minify"}},
        {"id": "c2", "title": "2", "toolbar": {"icon": "sort"}},
        {"id": "c3", "title": "3", "toolbar": {"icon": "check"}},
        {"id": "c4", "title": "4", "toolbar": {"icon": "play"}}
    ]);
    let err = parse(&with(&["contributes", "commands"], too_many)).unwrap_err().to_string();
    assert!(err.contains("toolbar"), "{err}");

    assert!(parse(&with(&["contributes", "commands", "0", "toolbar"], json!({"icon": "rocket"}))).is_err());
    assert!(parse(&with(&["contributes", "commands", "0", "toolbar"], json!({"icon": "code", "formats": ["Bad Id"]})))
        .is_err());
}

#[test]
fn codecs_validate_permissions_extensions_and_non_declarative() {
    let mut v = base();
    v["permissions"] = json!(["document:read", "document:replace"]);
    v["contributes"] = json!({
        "codecs": [
            {"id": "docx", "name": "Word Document", "extensions": ["docx"], "decode": true, "encode": true}
        ]
    });
    let m = parse(&v).unwrap();
    assert!(!m.contributes.is_declarative(), "codecs need code");
    assert_eq!(m.contributes.codecs[0].text_format, "markdown");

    // Encode without document:replace is rejected.
    let mut no_replace = v.clone();
    no_replace["permissions"] = json!(["document:read"]);
    assert!(parse(&no_replace).is_err());

    // Neither decode nor encode is rejected.
    let mut neither = v.clone();
    neither["contributes"]["codecs"][0]["decode"] = json!(false);
    neither["contributes"]["codecs"][0]["encode"] = json!(false);
    assert!(parse(&neither).is_err());

    // Shadowing a built-in format extension (json) is rejected.
    let mut shadow = v.clone();
    shadow["contributes"]["codecs"][0]["extensions"] = json!(["json"]);
    assert!(parse(&shadow).is_err());
}

#[test]
fn views_validate_ids_titles_slots_icons_permissions_and_cap() {
    let mut v = base();
    v["permissions"] = json!(["document:read"]);
    v["contributes"] = json!({
        "views": [
            {"id": "todo-list", "title": "TODOs"},
            {"id": "ast-tree", "title": "AST", "default_slot": "secondary", "icon": "tree"},
            {"id": "metrics", "title": "Metrics", "default_slot": "bottom", "icon": "table"}
        ]
    });
    let m = parse(&v).unwrap();
    assert!(!m.contributes.is_declarative(), "views need code");
    assert_eq!(m.contributes.views.len(), 3);
    assert_eq!(m.contributes.views[0].default_slot, ViewSlot::Primary);
    assert_eq!(m.contributes.views[0].icon, ViewIcon::List);
    assert_eq!(m.contributes.views[1].default_slot, ViewSlot::Secondary);
    assert_eq!(m.contributes.views[1].icon, ViewIcon::Tree);
    assert_eq!(m.contributes.views[2].default_slot, ViewSlot::Bottom);
    assert_eq!(m.contributes.views[2].icon, ViewIcon::Table);

    // Requires document:read permission.
    let mut no_perm = v.clone();
    no_perm["permissions"] = json!([]);
    assert!(parse(&no_perm).unwrap_err().to_string().contains("document:read"));

    // Duplicate view id rejected.
    let mut dup = v.clone();
    dup["contributes"]["views"] = json!([
        {"id": "dup", "title": "One"},
        {"id": "dup", "title": "Two"}
    ]);
    assert!(parse(&dup).unwrap_err().to_string().contains("twice"));

    // Cap at MAX_VIEWS_PER_EXT (4) enforced.
    let too_many: Vec<Value> = (0..=MAX_VIEWS_PER_EXT).map(|i| json!({"id": format!("v{i}"), "title": "V"})).collect();
    let mut over = v.clone();
    over["contributes"]["views"] = json!(too_many);
    assert!(parse(&over).unwrap_err().to_string().contains("views"));

    // Invalid id / title / slot / icon rejected.
    for bad in [
        json!([{"id": "Bad_Id", "title": "Ok"}]),
        json!([{"id": "ok", "title": ""}]),
        json!([{"id": "ok", "title": "Ok", "default_slot": "floating"}]),
        json!([{"id": "ok", "title": "Ok", "icon": "rocket"}]),
    ] {
        let mut b = v.clone();
        b["contributes"]["views"] = bad.clone();
        assert!(parse(&b).is_err(), "{bad}");
    }
}

#[test]
fn command_context_menu_slots_validate_and_deduplicate() {
    let ok = json!([
        {"id": "c1", "title": "One", "context_menu": ["editor", "tab"]},
        {"id": "c2", "title": "Two", "context_menu": ["explorer"]}
    ]);
    let m = parse(&with(&["contributes", "commands"], ok)).unwrap();
    assert_eq!(m.contributes.commands[0].context_menu, vec![ContextMenuSlot::Editor, ContextMenuSlot::Tab]);
    assert_eq!(m.contributes.commands[1].context_menu, vec![ContextMenuSlot::Explorer]);

    // Duplicate slot rejected.
    let dup = json!([{"id": "c1", "title": "One", "context_menu": ["editor", "editor"]}]);
    assert!(parse(&with(&["contributes", "commands"], dup)).unwrap_err().to_string().contains("context_menu"));

    // Unknown slot rejected.
    let bad = json!([{"id": "c1", "title": "One", "context_menu": ["status-bar"]}]);
    assert!(parse(&with(&["contributes", "commands"], bad)).is_err());
}
