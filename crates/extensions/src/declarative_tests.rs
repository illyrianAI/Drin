use super::*;

fn theme() -> ThemeDecl {
    let colors = [
        ("bg", "#fdf6e3"),
        ("surface", "#ffffff"),
        ("row", "#eee8d5"),
        ("line", "#e0dccc"),
        ("fg", "#2a2a2a"),
        ("dim", "#5c6166"),
        ("faint", "#7a7f85"),
        ("accent", "#2aa198"),
        ("accent_text", "#00655e"),
    ];
    ThemeDecl {
        id: "paper".into(),
        name: "Paper".into(),
        dark: false,
        colors: colors.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect(),
        syntax: [("comment".to_owned(), "#6b6b6b".to_owned())].into(),
    }
}

#[test]
fn colours_and_contrast() {
    assert_eq!(rgb("#ff0080"), Some([255, 0, 128]));
    for bad in ["ff0080", "#ff00", "#gg0000", "#ff00801"] {
        assert_eq!(rgb(bad), None, "{bad}");
    }
    assert!((contrast([0, 0, 0], [255, 255, 255]) - 21.0).abs() < 0.01);
    assert!((contrast([10, 10, 10], [10, 10, 10]) - 1.0).abs() < 0.01);
}

#[test]
fn themes_need_every_colour_valid_hex_and_readable_text() {
    assert!(check_theme(&theme()).is_ok());
    let mut t = theme();
    t.colors.remove("dim");
    assert!(check_theme(&t).unwrap_err().contains("must define `dim`"));
    let mut t = theme();
    t.colors.insert("glow".into(), "#000000".into());
    assert!(check_theme(&t).unwrap_err().contains("unknown colour"));
    let mut t = theme();
    t.colors.insert("fg".into(), "#f0eada".into());
    assert!(check_theme(&t).unwrap_err().contains("contrast"), "near-invisible text is refused");
    let mut t = theme();
    t.colors.insert("faint".into(), "#f0eada".into());
    assert!(check_theme(&t).unwrap_err().contains("faint"), "near-invisible faint text is refused");
    let mut t = theme();
    t.syntax.insert("sparkle".into(), "#000000".into());
    assert!(check_theme(&t).is_err());
    let mut t = theme();
    t.syntax.insert("string".into(), "#fdf6e4".into());
    assert!(check_theme(&t).unwrap_err().contains("unreadable"));
    let mut t = theme();
    t.id = "Bad Id".into();
    assert!(check_theme(&t).is_err());
}

fn language() -> LanguageDecl {
    LanguageDecl {
        id: "python".into(),
        name: "Python".into(),
        extensions: vec!["py".into(), "pyi".into()],
        line_comment: Some("#".into()),
        grammar: Some(vec![RuleDecl {
            kind: "comment".into(),
            pattern: Some("#.*$".into()),
            begin: None,
            end: None,
            words: None,
            case_insensitive: false,
        }]),
    }
}

#[test]
fn languages_check_extensions_comment_and_grammar() {
    assert!(check_language(&language()).is_ok());
    assert!(language().compile_grammar().unwrap().is_some());
    let mut l = language();
    l.extensions.clear();
    assert!(check_language(&l).is_err());
    let mut l = language();
    l.line_comment = Some("# ".into());
    assert!(check_language(&l).is_err());
    let mut l = language();
    l.grammar = Some(vec![RuleDecl {
        kind: "comment".into(),
        pattern: Some("(".into()),
        begin: None,
        end: None,
        words: None,
        case_insensitive: false,
    }]);
    assert!(check_language(&l).unwrap_err().contains("grammar"));
    let mut l = language();
    l.grammar = None;
    assert!(check_language(&l).is_ok() && l.compile_grammar().unwrap().is_none());
}

#[test]
fn snippets_and_keybindings_are_bounded() {
    let s = SnippetDecl {
        prefix: "fn".into(),
        title: "Function".into(),
        body: "fn ${1:name}() {\n\t$0\n}".into(),
        extensions: vec!["rs".into()],
    };
    assert!(check_snippet(&s).is_ok());
    for bad in [
        SnippetDecl { prefix: "has space".into(), ..s.clone() },
        SnippetDecl { body: String::new(), ..s.clone() },
        SnippetDecl { body: "x".repeat(MAX_SNIPPET_BODY + 1), ..s.clone() },
        SnippetDecl { body: "bell\u{7}".into(), ..s.clone() },
        SnippetDecl { extensions: vec!["RS".into()], ..s.clone() },
    ] {
        assert!(check_snippet(&bad).is_err(), "{bad:?}");
    }
    assert!(check_keybinding(&KeybindingDecl {
        command: "format.document".into(),
        key: "Ctrl+Alt+L".into(),
        extensions: vec!["sql".into()],
    })
    .is_ok());
    assert!(check_keybinding(&KeybindingDecl {
        command: "format.document".into(),
        key: "Ctrl+Alt+L".into(),
        extensions: vec!["BAD".into()],
    })
    .is_err());
    assert!(check_keybinding(&KeybindingDecl {
        command: "Format Document".into(),
        key: "Ctrl+Alt+L".into(),
        extensions: vec![],
    })
    .is_err());
    assert!(check_keybinding(&KeybindingDecl {
        command: "format.document".into(),
        key: "L".into(),
        extensions: vec![],
    })
    .is_err());
}

#[test]
fn locales_validate_ids_names_keys_and_value_bounds() {
    let map = |pairs: &[(&str, &str)]| -> std::sync::Arc<BTreeMap<String, String>> {
        std::sync::Arc::new(pairs.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect())
    };
    let valid = LocaleDecl {
        language_tag: None,
        direction: LocaleDirection::default(),
        font: None,
        id: "it".into(),
        name: "Italiano".into(),
        strings: map(&[("menu.file", "File"), ("cmd.save", "Salva")]),
    };
    assert!(check_locale(&valid).is_ok());
    for bad in [
        LocaleDecl { id: "IT_IT".into(), ..valid.clone() },
        LocaleDecl { strings: std::sync::Arc::new(BTreeMap::new()), ..valid.clone() },
        LocaleDecl { strings: map(&[("bad key", "x")]), ..valid.clone() },
        LocaleDecl { strings: map(&[("ok.key", "")]), ..valid.clone() },
        LocaleDecl { strings: map(&[("ok.key", "line\nbreak")]), ..valid.clone() },
    ] {
        assert!(check_locale(&bad).is_err(), "{bad:?}");
    }
    assert_eq!(MAX_LOCALE_STRINGS, 4096);
    let large_locale = LocaleDecl {
        strings: std::sync::Arc::new((0..2048).map(|i| (format!("key.{i}"), "val".into())).collect()),
        ..valid
    };
    assert!(check_locale(&large_locale).is_ok());

    let rule_json = r#"{"kind":"keyword","words":["select","from"],"case_insensitive":true}"#;
    let parsed: RuleDecl = serde_json::from_str(rule_json).unwrap();
    assert!(parsed.case_insensitive);
    assert!(parsed.spec().case_insensitive);
}
