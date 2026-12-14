use crate::{policy::PolicyState, ExtError, Runtime, StartOptions};
use plugin_host::package;

pub(crate) const DATA_ONLY: &str = r##"{"schema":1,"id":"acme.decl","version":"1.0.0","name":"Decl","api":1,
"contributes":{
 "themes":[{"id":"paper","name":"Paper","dark":false,"colors":{"bg":"#fdf6e3","surface":"#ffffff","row":"#eee8d5",
   "line":"#e0dccc","fg":"#2a2a2a","dim":"#5c6166","faint":"#7a7f85","accent":"#2aa198","accent_text":"#00655e"}}],
 "languages":[{"id":"tql","name":"TQL","extensions":["tql"],"line_comment":"--",
   "grammar":[{"kind":"comment","match":"--.*$"},{"kind":"keyword","words":["select","from"]}]}],
 "snippets":[{"prefix":"sel","title":"Select all","body":"select * from $0","extensions":["tql"]},
   {"prefix":"hi","title":"Hello","body":"hello"}],
 "locales":[{"id":"zz","name":"Testish","strings":{"menu.file":"Fajli","welcome.start":"Fillo"}}],
 "keybindings":[{"command":"format-doc","key":"Ctrl+Alt+L"}]}}"##;

fn runtime(root: &std::path::Path) -> Runtime {
    Runtime::start(StartOptions { root: Some(root.to_owned()), ..StartOptions::default() })
}

#[test]
fn data_only_packages_register_tables_and_languages_and_unregister_cleanly() {
    let _serial = perfkit::serial();
    let dir = tempfile::tempdir().unwrap();
    let rt = runtime(dir.path());
    let bytes = package::build(&package::EMPTY_MODULE, DATA_ONLY.as_bytes()).unwrap();
    let info = crate::inspect_bytes(bytes, &[], &PolicyState::Absent).unwrap();
    assert!(info.imports.is_empty());
    rt.install(&info, false).unwrap();
    assert_eq!(rt.themes()[0].key, "acme.decl/paper");
    let snippets = rt.snippets();
    assert_eq!(snippets.len(), 2);
    assert!(
        snippets[0].applies_to(Some("TQL")) && !snippets[0].applies_to(Some("rs")) && !snippets[0].applies_to(None)
    );
    assert!(snippets[1].applies_to(None));
    assert_eq!(rt.keybindings()[0].command, "format-doc");
    assert_eq!(rt.locales().len(), 1);
    assert_eq!(rt.locales()[0].key, "acme.decl/zz");
    assert_eq!(rt.locales()[0].strings.get("menu.file").map(String::as_str), Some("Fajli"));
    let lang = formats_core::languages::by_extension("tql").unwrap();
    assert_eq!(lang.line_comment.as_deref(), Some("--"));
    let spans = formats_core::syntax::highlight_grammar("grammar:acme.decl/tql", "select x from t -- note");
    assert_eq!(spans.len(), 3, "{spans:?}");
    let view = &rt.views()[0];
    assert!(view.data_only && view.declarative.iter().any(|l| l == "Language: TQL (.tql), syntax colours"));
    let handle = snippets[0].handle;
    rt.set_enabled("acme.decl", false).unwrap();
    assert!(
        rt.themes().is_empty()
            && rt.snippets().is_empty()
            && rt.locales().is_empty()
            && formats_core::languages::by_extension("tql").is_none()
    );
    rt.set_enabled("acme.decl", true).unwrap();
    assert_eq!(rt.snippets()[0].handle, handle + 2, "re-registered snippets get fresh handles");
    assert_eq!(rt.locales().len(), 1);
    rt.uninstall("acme.decl").unwrap();
    assert!(
        rt.keybindings().is_empty()
            && rt.locales().is_empty()
            && formats_core::languages::by_extension("tql").is_none()
    );
}

#[test]
fn a_declarative_package_must_carry_no_code_and_must_contribute_something() {
    let module = plugin_host::testkit::Script::new().wasm();
    let with_code = package::build(&module, DATA_ONLY.as_bytes()).unwrap();
    let err = crate::inspect_bytes(with_code, &[], &PolicyState::Absent).unwrap_err();
    assert!(matches!(&err, ExtError::Manifest(m) if m.contains("--data-only")), "{err}");
    let nothing = r#"{"schema":1,"id":"acme.none","version":"1.0.0","name":"None","api":1}"#;
    let empty = package::build(&package::EMPTY_MODULE, nothing.as_bytes()).unwrap();
    assert!(crate::inspect_bytes(empty, &[], &PolicyState::Absent)
        .unwrap_err()
        .to_string()
        .contains("contributes nothing"));
}

#[test]
fn contributed_views_and_context_menu_commands_are_indexed_and_cleaned_up() {
    use crate::manifest::{ContextMenuSlot, ViewIcon, ViewSlot};
    let _serial = perfkit::serial();
    let dir = tempfile::tempdir().unwrap();
    let rt = runtime(dir.path());
    let manifest = r#"{
        "schema":1,"id":"acme.views","version":"1.0.0","name":"Views","api":1,
        "permissions":["document:read"],
        "contributes":{
            "commands":[
                {"id":"inspect","title":"Inspect","context_menu":["editor","tab"]},
                {"id":"scan","title":"Scan Folder","context_menu":["explorer"]}
            ],
            "views":[
                {"id":"todo-panel","title":"TODOs","default_slot":"secondary","icon":"check"},
                {"id":"summary","title":"Summary"}
            ]
        }
    }"#;
    let module = plugin_host::testkit::Script::new().wasm();
    let bytes = package::build(&module, manifest.as_bytes()).unwrap();
    let info = crate::inspect_bytes(bytes, &[], &PolicyState::Absent).unwrap();
    rt.install(&info, false).unwrap();

    let views = rt.contributed_views();
    assert_eq!(views.len(), 2);
    assert_eq!(views[0].ext_id, "acme.views");
    assert_eq!(views[0].view_id, "todo-panel");
    assert_eq!(views[0].title, "TODOs");
    assert_eq!(views[0].default_slot, ViewSlot::Secondary);
    assert_eq!(views[0].icon, ViewIcon::Check);
    assert_eq!(views[1].view_id, "summary");
    assert_eq!(views[1].default_slot, ViewSlot::Primary);
    assert_eq!(views[1].icon, ViewIcon::List);

    let editor_cmds = rt.context_menu_commands(ContextMenuSlot::Editor);
    assert_eq!(editor_cmds.len(), 1);
    assert_eq!(editor_cmds[0].command_id, "inspect");
    assert_eq!(rt.context_menu_commands(ContextMenuSlot::Tab).len(), 1);
    let explorer_cmds = rt.context_menu_commands(ContextMenuSlot::Explorer);
    assert_eq!(explorer_cmds.len(), 1);
    assert_eq!(explorer_cmds[0].command_id, "scan");
    assert_eq!(rt.all_context_menu_commands().len(), 3);

    rt.set_enabled("acme.views", false).unwrap();
    assert!(rt.contributed_views().is_empty());
    assert!(rt.all_context_menu_commands().is_empty());
}
