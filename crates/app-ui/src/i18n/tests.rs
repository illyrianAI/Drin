use super::*;

struct ResetLocale;

impl Drop for ResetLocale {
    fn drop(&mut self) {
        set_active(None);
    }
}

#[test]
fn tables_are_sorted_unique_and_have_identical_keys() {
    let catalog: BTreeMap<String, String> =
        serde_json::from_str(include_str!("../../../../docs/extensions/locale-keys.json")).unwrap();
    let catalog_keys: Vec<&str> = catalog.keys().map(String::as_str).collect();
    let tables = [("sq", sq::STRINGS), ("de", de::STRINGS), ("fr", fr::STRINGS), ("es", es::STRINGS)];
    let keys: Vec<&str> = sq::STRINGS.iter().map(|&(k, _)| k).collect();
    assert_eq!(keys, catalog_keys, "sq keys do not match docs/extensions/locale-keys.json");
    for (name, table) in tables {
        for win in table.windows(2) {
            assert!(win[0].0 < win[1].0, "{name}: out-of-order or duplicate key {:?} vs {:?}", win[0].0, win[1].0);
        }
        let table_keys: Vec<&str> = table.iter().map(|&(k, _)| k).collect();
        assert_eq!(table_keys, keys, "{name} keys do not match sq");
        for &(k, v) in table {
            assert!(!v.is_empty(), "{name}: empty translation for {k}");
        }
    }
}

#[test]
fn builtin_switching_translates_and_english_returns_verbatim() {
    let _serial = perfkit::serial();
    let _reset = ResetLocale;

    set_active(None);
    assert!(is_english());
    assert_eq!(tr("menu.file", "File").as_ref(), "File");
    assert_eq!(command_label(Command::Save, "Save").as_ref(), "Save");

    for (code, expected_file, expected_save) in [
        ("sq", "Skedar", "Ruaj"),
        ("de", "Datei", "Speichern"),
        ("fr", "Fichier", "Enregistrer"),
        ("es", "Archivo", "Guardar"),
    ] {
        set_active(Some(code));
        assert!(!is_english());
        assert_eq!(active_key(), code);
        assert_eq!(tr("menu.file", "File").as_ref(), expected_file);
        assert_eq!(command_label(Command::Save, "Save").as_ref(), expected_save);
    }

    set_active(Some("en"));
    assert!(is_english());
    assert_eq!(active_key(), "en");
    assert_eq!(tr("menu.file", "File").as_ref(), "File");
}

#[test]
fn missing_or_unknown_locale_falls_back_cleanly_to_english() {
    let _serial = perfkit::serial();
    let _reset = ResetLocale;

    set_active(Some("no-such/locale"));
    assert!(is_english());
    assert_eq!(tr("menu.file", "File").as_ref(), "File");
}

struct ClearRuntime;

impl Drop for ClearRuntime {
    fn drop(&mut self) {
        crate::ext::set_runtime(None);
    }
}

#[cfg(feature = "plugins")]
#[test]
fn custom_dpx_locale_overrides_builtin_strings_and_falls_back() {
    let _serial = perfkit::serial();
    let _reset = ResetLocale;
    let dir = tempfile::tempdir().unwrap();
    let rt = extensions::Runtime::start(extensions::StartOptions {
        root: Some(dir.path().to_owned()),
        ..Default::default()
    });
    let manifest = r#"{"schema":1,"id":"acme.loc","version":"1.0.0","name":"LocExt","api":1,"contributes":{"locales":[{"id":"zz","name":"Testish","strings":{"menu.file":"Fajli","welcome.start":"Nis"}}]}}"#;
    let bytes = plugin_host::package::build(&plugin_host::package::EMPTY_MODULE, manifest.as_bytes()).unwrap();
    let info = extensions::inspect_bytes(bytes, &[], &extensions::policy::PolicyState::Absent).unwrap();
    rt.install(&info, false).unwrap();

    let _clear = ClearRuntime;
    crate::ext::set_runtime(Some(rt));

    let locales = crate::ext::locales();
    assert_eq!(locales.len(), 1);
    assert_eq!(locales[0].key, "acme.loc/zz");
    assert_eq!(display_name(Some("acme.loc/zz")), "Testish [LocExt]");

    set_active(Some("acme.loc/zz"));
    assert_eq!(active_key(), "acme.loc/zz");
    assert_eq!(tr("menu.file", "File").as_ref(), "Fajli");
    assert_eq!(tr("welcome.start", "Start").as_ref(), "Nis");
    assert_eq!(tr("menu.view", "View").as_ref(), "View");
}

#[cfg(feature = "plugins")]
#[test]
fn bundled_locale_packages_pass_install_and_cover_every_catalog_glyph() {
    let _serial = perfkit::serial();
    let _reset = ResetLocale;
    let _clear = ClearRuntime;
    let dir = tempfile::tempdir().unwrap();
    let rt = extensions::Runtime::start(extensions::StartOptions {
        root: Some(dir.path().to_owned()),
        ..Default::default()
    });
    crate::ext::set_runtime(Some(rt.clone()));
    let catalog: BTreeMap<String, String> =
        serde_json::from_str(include_str!("../../../../docs/extensions/locale-keys.json")).unwrap();
    for (manifest, font_bytes, id, title) in [
        (
            include_bytes!("../../../../examples/extensions/locale-zh-hans/extension.json").as_slice(),
            include_bytes!("../../../../examples/extensions/locale-zh-hans/ui.otf").as_slice(),
            "drin.locale-zh-hans/zh-hans",
            "\u{8bbe}\u{7f6e}",
        ),
        (
            include_bytes!("../../../../examples/extensions/locale-ja/extension.json").as_slice(),
            include_bytes!("../../../../examples/extensions/locale-ja/ui.otf").as_slice(),
            "drin.locale-ja/ja",
            "\u{8a2d}\u{5b9a}",
        ),
        (
            include_bytes!("../../../../examples/extensions/locale-ar/extension.json").as_slice(),
            include_bytes!("../../../../examples/extensions/locale-ar/ui.ttf").as_slice(),
            "drin.locale-ar/ar",
            "\u{627}\u{644}\u{625}\u{639}\u{62f}\u{627}\u{62f}\u{627}\u{62a}",
        ),
    ] {
        use plugin_host::package::{build_with_font, EMPTY_MODULE};
        let corrupted = build_with_font(&EMPTY_MODULE, manifest, Some(&font_bytes[1..])).unwrap();
        assert!(extensions::inspect_bytes(corrupted, &[], &extensions::policy::PolicyState::Absent).is_err());
        let bytes = build_with_font(&EMPTY_MODULE, manifest, Some(font_bytes)).unwrap();
        let info = extensions::inspect_bytes(bytes, &[], &extensions::policy::PolicyState::Absent).unwrap();
        let strings = &info.manifest.contributes.locales[0].strings;
        assert!(strings.keys().eq(catalog.keys()));
        rt.install(&info, false).unwrap();
        set_active(Some(id));
        assert_eq!(tr("settings.title", "Settings"), title);
        assert_eq!(is_rtl(), id == "drin.locale-ar/ar");
        for ctx in [egui::Context::default(), egui::Context::default()] {
            let mut frame = ctx.run_ui(egui::RawInput::default(), |ui| crate::theme::install_fonts(ui.ctx()));
            frame.textures_delta.clear();
            let mut frame = ctx.run_ui(egui::RawInput::default(), |ui| {
                let font = egui::FontId::proportional(14.0);
                if is_rtl() {
                    let mixed = "\u{645}\u{631}\u{62d}\u{628}\u{627} 123 Drin (42)";
                    let galley =
                        ui.fonts_mut(|fonts| fonts.layout_no_wrap(mixed.into(), font.clone(), egui::Color32::WHITE));
                    let glyphs = &galley.rows[0].glyphs;
                    assert_eq!(glyphs.len(), mixed.chars().count());
                    assert!(glyphs[..5].windows(2).all(|pair| pair[0].pos.x > pair[1].pos.x));
                    assert!(glyphs[6..9].windows(2).all(|pair| pair[0].pos.x < pair[1].pos.x));
                    assert!(glyphs[10..14].windows(2).all(|pair| pair[0].pos.x < pair[1].pos.x));
                }
                for string in strings.values() {
                    assert!(ui.fonts_mut(|fonts| fonts.has_glyphs(&font, string)), "{id}: {string}");
                }
            });
            frame.textures_delta.clear();
            if is_rtl() {
                check_mirrored_settings(&ctx);
            }
        }
        rt.set_enabled(&info.manifest.id, false).unwrap();
        set_active(Some(id));
        assert_eq!(tr("settings.title", "Settings"), "Settings");
        assert!(font().is_none());
        assert!(!is_rtl());
    }
}

#[cfg(feature = "plugins")]
fn check_mirrored_settings(ctx: &egui::Context) {
    use crate::window::settings::{show_page, SettingsState};
    use egui::{epaint::Shape, pos2, vec2, RawInput, Rect};

    let mut settings = app_io::Settings::default();
    let mut state = SettingsState::default();
    let mut actions = crate::actions::Actions::new();
    let mut output = ctx.run_ui(
        RawInput { screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1100.0, 700.0))), ..Default::default() },
        |ui| show_page(ui, &mut state, &mut settings, &mut actions, &Default::default()),
    );
    output.textures_delta.clear();
    let positions = |key| {
        let localized = tr(key, "");
        output
            .shapes
            .iter()
            .filter_map(|clipped| match &clipped.shape {
                Shape::Text(text) if text.galley.text() == localized => Some(text.pos),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    let search = positions("settings.search_placeholder")[0];
    let nav = positions("settings.sec.editor")[0];
    let body = positions("settings.opt.theme.title")[0];
    let font = positions("settings.opt.font_size.title")[0];
    assert!(nav.x > body.x);
    assert!(search.y < nav.y && font.y < 640.0);
}
