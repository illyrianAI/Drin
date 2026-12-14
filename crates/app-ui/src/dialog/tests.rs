use super::*;
use std::fs;

fn tree() -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    fs::create_dir(d.path().join("sub")).unwrap();
    fs::write(d.path().join("a.txt"), "a").unwrap();
    fs::write(d.path().join("b.md"), "b").unwrap();
    fs::write(d.path().join("sub/c.txt"), "c").unwrap();
    d
}

fn root(d: &tempfile::TempDir) -> PathBuf {
    canonicalize_dir(d.path().to_owned())
}

fn open(d: &tempfile::TempDir, mode: Mode) -> FileDialog {
    FileDialog::new(mode, "t", Some(d.path()), "")
}

#[test]
fn starts_in_the_given_folder_and_falls_back_when_it_is_missing() {
    let d = tree();
    assert_eq!(open(&d, Mode::OpenFiles).dir, root(&d));
    let fallback = FileDialog::new(Mode::OpenFiles, "t", Some(&d.path().join("nope")), "");
    assert!(fallback.dir.is_dir(), "falls back to the current directory");
}

#[test]
fn navigation_goes_into_folders_up_and_resolves_dot_dot() {
    let d = tree();
    let mut dlg = open(&d, Mode::OpenFiles);
    dlg.go_to(d.path().join("sub"));
    assert_eq!(dlg.dir, root(&d).join("sub"));
    assert_eq!(dlg.listing.entries.len(), 1);
    dlg.go_up();
    assert_eq!(dlg.dir, root(&d));
    dlg.go_to(d.path().join("sub/.."));
    assert_eq!(dlg.dir, root(&d), "`..` is resolved");
    let before = dlg.dir.clone();
    dlg.go_to(d.path().join("missing"));
    assert_eq!(dlg.dir, before, "an unreadable folder keeps the current one");
    assert!(dlg.message.as_deref().unwrap_or("").contains("Cannot open"));
}

#[test]
fn going_up_from_the_root_stays_at_the_root() {
    let root = fallback_root();
    let mut dlg = FileDialog::new(Mode::OpenFiles, "t", Some(&root), "");
    dlg.go_up();
    dlg.go_up();
    assert_eq!(dlg.dir, root);
}

#[test]
fn opening_needs_a_selection_and_returns_every_chosen_file() {
    let d = tree();
    let mut dlg = open(&d, Mode::OpenFiles);
    assert_eq!(dlg.confirm(), Outcome::Pending);
    assert!(dlg.message.is_some());
    let (a, b) = (root(&d).join("a.txt"), root(&d).join("b.md"));
    dlg.click_file(&a);
    dlg.click_file(&b);
    dlg.click_file(&a); // toggles off
    assert_eq!(dlg.confirm(), Outcome::Chosen(vec![b]));
}

#[test]
fn changing_folder_clears_the_selection() {
    let d = tree();
    let mut dlg = open(&d, Mode::OpenFiles);
    dlg.click_file(&root(&d).join("a.txt"));
    dlg.go_to(d.path().join("sub"));
    assert!(dlg.selected.is_empty());
}

#[test]
fn folder_mode_lists_only_folders_and_chooses_the_current_one() {
    let d = tree();
    let mut dlg = open(&d, Mode::Folder);
    assert!(dlg.listing.entries.iter().all(|e| e.is_dir));
    dlg.go_to(d.path().join("sub"));
    assert_eq!(dlg.confirm(), Outcome::Chosen(vec![root(&d).join("sub")]));
    dlg.click_file(&root(&d).join("a.txt"));
    assert!(dlg.selected.is_empty(), "files cannot be selected when choosing a folder");
}

#[test]
fn saving_validates_the_name_asks_before_replacing_and_never_leaves_the_folder() {
    let d = tree();
    let mut dlg = FileDialog::new(Mode::SaveFile, "t", Some(d.path()), "");
    assert_eq!(dlg.confirm(), Outcome::Pending, "empty name");
    for bad in ["../evil.txt", "a/b", "sub/../x"] {
        dlg.name = bad.into();
        assert_eq!(dlg.confirm(), Outcome::Pending, "{bad}");
        assert!(dlg.message.is_some());
    }
    dlg.name = "sub".into();
    assert_eq!(dlg.confirm(), Outcome::Pending, "a folder name cannot be a file");
    dlg.name = "new.txt".into();
    assert_eq!(dlg.confirm(), Outcome::Chosen(vec![root(&d).join("new.txt")]));
    dlg.name = "a.txt".into();
    assert_eq!(dlg.confirm(), Outcome::Pending, "existing file: ask first");
    assert_eq!(dlg.overwrite.as_ref().map(|(path, _)| path), Some(&root(&d).join("a.txt")));
    assert_eq!(dlg.confirm(), Outcome::Chosen(vec![root(&d).join("a.txt")]), "second confirm replaces");
}

#[test]
fn overwrite_confirmation_expires_if_the_target_changes_or_disappears() {
    let d = tree();
    let file = root(&d).join("a.txt");
    let mut dlg = FileDialog::new(Mode::SaveFile, "t", Some(d.path()), "a.txt");
    assert_eq!(dlg.confirm(), Outcome::Pending);
    fs::write(&file, "updated by someone else").unwrap();
    assert_eq!(dlg.confirm(), Outcome::Pending);
    assert!(dlg.message.is_some());
    assert_eq!(dlg.confirm(), Outcome::Chosen(vec![file.clone()]));
    assert_eq!(dlg.overwrite, Some((file.clone(), app_io::FileStamp::of(&file))));
    fs::remove_file(&file).unwrap();
    assert_eq!(dlg.confirm(), Outcome::Pending);
    assert!(dlg.overwrite.is_none());
}

#[test]
fn editing_the_name_cancels_a_pending_overwrite_and_clicking_a_file_copies_its_name() {
    let d = tree();
    let mut dlg = open(&d, Mode::SaveFile);
    dlg.name = "a.txt".into();
    let _ = dlg.confirm();
    assert!(dlg.overwrite.is_some());
    dlg.click_file(&root(&d).join("b.md"));
    assert_eq!((dlg.name.as_str(), dlg.overwrite.is_none()), ("b.md", true));
}

#[test]
fn the_path_field_enters_folders_selects_files_and_reports_missing_paths() {
    let d = tree();
    let mut dlg = open(&d, Mode::OpenFiles);
    dlg.path_text = "sub".into();
    dlg.submit_path_text();
    assert_eq!(dlg.dir, root(&d).join("sub"));
    dlg.path_text = root(&d).join("a.txt").display().to_string();
    dlg.submit_path_text();
    assert_eq!((dlg.dir.clone(), dlg.selected.clone()), (root(&d), vec![root(&d).join("a.txt")]));
    dlg.path_text = root(&d).join("ghost/none.txt").display().to_string();
    dlg.submit_path_text();
    assert!(dlg.message.as_deref().unwrap_or("").contains("does not exist"));
    let mut save = open(&d, Mode::SaveFile);
    save.path_text = root(&d).join("sub/fresh.txt").display().to_string();
    save.submit_path_text();
    assert_eq!((save.dir, save.name.as_str()), (root(&d).join("sub"), "fresh.txt"));
}

#[test]
fn hidden_files_appear_only_when_asked() {
    let d = tree();
    fs::write(d.path().join(".dot"), "").unwrap();
    let mut dlg = open(&d, Mode::OpenFiles);
    assert!(!dlg.listing.entries.iter().any(|e| e.name == ".dot"));
    dlg.set_show_hidden(true);
    assert!(dlg.listing.entries.iter().any(|e| e.name == ".dot"));
    dlg.set_show_hidden(false);
    assert!(!dlg.listing.entries.iter().any(|e| e.name == ".dot"));
}

#[test]
fn a_hundred_thousand_entry_folder_is_listed_capped_and_quickly() {
    let d = tempfile::tempdir().unwrap();
    for i in 0..20_000 {
        fs::write(d.path().join(format!("f{i}")), "").unwrap();
    }
    let start = std::time::Instant::now();
    let dlg = FileDialog::new(Mode::OpenFiles, "t", Some(d.path()), "");
    assert_eq!(dlg.listing.entries.len(), MAX_ENTRIES);
    assert!(dlg.listing.truncated && dlg.message.is_some());
    assert!(start.elapsed() < std::time::Duration::from_secs(10));
}

#[test]
fn the_dialog_draws_headlessly_in_every_mode_and_escape_cancels() {
    use egui::{Context, Event, Modifiers, Pos2, RawInput, Rect, Vec2};
    let d = tree();
    for mode in [Mode::OpenFiles, Mode::SaveFile, Mode::Folder] {
        let mut dlg = FileDialog::new(mode, "t", Some(d.path()), "x.txt");
        let ctx = Context::default();
        let frame = |ctx: &Context, dlg: &mut FileDialog, events: Vec<Event>| {
            let input = RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 700.0))),
                events,
                focused: true,
                ..Default::default()
            };
            let mut outcome = Outcome::Pending;
            let mut out = ctx.run_ui(input, |ui| outcome = show(ui.ctx(), dlg));
            out.textures_delta.clear();
            outcome
        };
        assert_eq!(frame(&ctx, &mut dlg, vec![]), Outcome::Pending);
        let esc = Event::Key {
            key: egui::Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        };
        let mut last = Outcome::Pending;
        for _ in 0..3 {
            last = frame(&ctx, &mut dlg, vec![esc.clone()]);
            if last != Outcome::Pending {
                break;
            }
        }
        assert_eq!(last, Outcome::Cancelled, "{mode:?}");
    }
}

#[test]
fn filter_and_keyboard_navigation_select_and_open_entries() {
    let dir = tempfile::tempdir().unwrap();
    let sub = dir.path().join("alpha");
    std::fs::create_dir(&sub).unwrap();
    let target = sub.join("notes.md");
    std::fs::write(&target, "hi").unwrap();
    std::fs::write(dir.path().join("readme.txt"), "hi").unwrap();

    let mut d = FileDialog::new(Mode::OpenFiles, "Open", Some(dir.path()), "");
    assert_eq!(d.visible_indices().len(), 2);
    d.filter = "alp".into();
    assert_eq!(d.visible_indices().len(), 1);
    d.step_focus(1);
    assert_eq!(d.focused_row, Some(0));
    assert_eq!(d.activate_focused(), Outcome::Pending);
    assert_eq!(d.dir, canonicalize_dir(sub));
    assert!(d.filter.is_empty());
    d.step_focus(1);
    assert_eq!(d.activate_focused(), Outcome::Chosen(vec![canonicalize_dir(target)]));
}

#[test]
fn go_to_clears_overwrite_and_submit_path_text_canonicalizes_and_gates_errors() {
    let d = tree();
    let mut save = open(&d, Mode::SaveFile);
    save.name = "a.txt".into();
    assert_eq!(save.confirm(), Outcome::Pending);
    assert!(save.overwrite.is_some());
    save.go_to(d.path().join("sub"));
    assert!(save.overwrite.is_none(), "navigating away must clear pending overwrite confirmation");

    let mut open_dlg = open(&d, Mode::OpenFiles);
    open_dlg.path_text = "sub/../a.txt".into();
    open_dlg.submit_path_text();
    assert_eq!(open_dlg.selected, vec![root(&d).join("a.txt")]);

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let locked = d.path().join("locked");
        fs::create_dir(&locked).unwrap();
        let inside = locked.join("secret.txt");
        fs::write(&inside, "x").unwrap();
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o111)).unwrap();
        let prev_sel = open_dlg.selected.clone();
        open_dlg.path_text = inside.display().to_string();
        open_dlg.submit_path_text();
        assert_eq!(open_dlg.selected, prev_sel, "failed parent read must not update selection");
        assert!(open_dlg.message.as_deref().unwrap_or("").contains("Cannot open"));
        let _ = fs::set_permissions(&locked, fs::Permissions::from_mode(0o755));
    }
}

#[cfg(unix)]
#[test]
fn saving_over_dangling_symlink_requires_overwrite_confirmation() {
    let d = tree();
    let link = d.path().join("dangling.txt");
    std::os::unix::fs::symlink(d.path().join("nonexistent-target.txt"), &link).unwrap();
    let mut dlg = FileDialog::new(Mode::SaveFile, "t", Some(d.path()), "dangling.txt");
    assert_eq!(dlg.confirm(), Outcome::Pending);
    assert_eq!(dlg.overwrite, Some((root(&d).join("dangling.txt"), None)));
}

#[test]
fn scroll_to_focused_is_one_shot_and_click_file_clears_message() {
    use egui::{Context, Pos2, RawInput, Rect, Vec2};
    let d = tree();
    let mut dlg = FileDialog::new(Mode::OpenFiles, "Open", Some(d.path()), "");
    assert_eq!(dlg.confirm(), Outcome::Pending);
    assert!(dlg.message.is_some());
    dlg.click_file(&root(&d).join("a.txt"));
    assert!(dlg.message.is_none(), "clicking a file clears stale error message");

    assert!(!dlg.scroll_to_focused);
    dlg.step_focus(1);
    assert_eq!(dlg.focused_row, Some(0));
    assert!(dlg.scroll_to_focused, "step_focus sets the one-shot scroll flag");

    let ctx = Context::default();
    let input = RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 700.0))),
        focused: true,
        ..Default::default()
    };
    let mut out = ctx.run_ui(input, |ui| {
        let _ = show(ui.ctx(), &mut dlg);
    });
    out.textures_delta.clear();
    assert!(!dlg.scroll_to_focused, "show clears scroll_to_focused so wheel scrolling is never snapped back");
    assert_eq!(dlg.focused_row, Some(0));
}

#[test]
fn path_bar_enter_does_not_leak_into_list_activation() {
    use egui::{Context, Event, Key, Modifiers, PointerButton, Pos2, RawInput, Rect, Vec2};
    let d = tree();
    let mut dlg = FileDialog::new(Mode::OpenFiles, "Open", Some(d.path()), "");
    dlg.just_opened = false;
    dlg.editing_path = true;
    // Focus row 1 ("a.txt", after "sub/").
    dlg.focused_row = Some(1);
    let ctx = Context::default();
    let mut path_pos = Pos2::ZERO;
    let run = |events: Vec<Event>, dlg: &mut FileDialog, path_pos: &mut Pos2| -> Outcome {
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 700.0))),
            focused: true,
            events,
            ..Default::default()
        };
        let mut outcome = Outcome::Pending;
        let mut out = ctx.run_ui(input, |ui| outcome = show(ui.ctx(), dlg));
        for clipped in &out.shapes {
            if let egui::epaint::Shape::Text(t) = &clipped.shape {
                if t.galley.text() == dlg.path_text {
                    *path_pos = t.pos + Vec2::new(10.0, 6.0);
                }
            }
        }
        out.textures_delta.clear();
        outcome
    };
    // Measure path bar TextEdit position (2 frames for Modal).
    run(vec![], &mut dlg, &mut path_pos);
    run(vec![], &mut dlg, &mut path_pos);
    assert_ne!(path_pos, Pos2::ZERO, "found path bar text");
    // Click path bar to focus it.
    let target = path_pos;
    run(
        vec![
            Event::PointerMoved(target),
            Event::PointerButton {
                pos: target,
                button: PointerButton::Primary,
                pressed: true,
                modifiers: Modifiers::NONE,
            },
            Event::PointerButton {
                pos: target,
                button: PointerButton::Primary,
                pressed: false,
                modifiers: Modifiers::NONE,
            },
        ],
        &mut dlg,
        &mut path_pos,
    );
    // Point path_text to "sub" and press Enter.
    dlg.path_text = d.path().join("sub").display().to_string();
    let outcome = run(
        vec![Event::Key {
            key: Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        }],
        &mut dlg,
        &mut path_pos,
    );
    assert_eq!(outcome, Outcome::Pending, "Enter in path bar must not activate focused list item");
    // Wait for async navigation to finish and verify it navigated to `sub`.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while dlg.is_loading() && std::time::Instant::now() < deadline {
        dlg.poll();
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    assert_eq!(dlg.dir, root(&d).join("sub"));
}

#[test]
fn android_320dp_viewport_keeps_non_zero_list_height_and_renders_entries() {
    use egui::{Context, Pos2, RawInput, Rect, Vec2};
    for height in [240.0, 320.0, 382.0] {
        let (compact, scroll_outer, list_height) = view::compact_layout(Vec2::new(360.0, height), true);
        assert!(compact, "height={height}");
        assert!(scroll_outer, "height={height} must wrap compact dialog in outer ScrollArea");
        assert!(list_height >= 120.0, "height={height} must keep non-zero list height, got {list_height}");
    }
    let d = tree();
    let mut dlg = FileDialog::new(Mode::OpenFiles, "Open", Some(d.path()), "");
    let ctx = Context::default();
    let mut texts = Vec::new();
    for _ in 0..2 {
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(360.0, 320.0))),
            focused: true,
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |ui| {
            let _ = show(ui.ctx(), &mut dlg);
        });
        texts.clear();
        fn collect(shape: &egui::epaint::Shape, out: &mut Vec<String>) {
            match shape {
                egui::epaint::Shape::Text(t) => out.push(t.galley.text().to_owned()),
                egui::epaint::Shape::Vec(v) => v.iter().for_each(|s| collect(s, out)),
                _ => {}
            }
        }
        out.shapes.iter().for_each(|s| collect(&s.shape, &mut texts));
        out.textures_delta.clear();
    }
    assert!(texts.iter().any(|t| t == "sub/" || t == "a.txt"), "entries should render at 320dp height: {texts:?}");
}

#[test]
fn single_select_and_extension_filter_for_install_extension() {
    let d = tree();
    let dpx = d.path().join("theme.dpx");
    fs::write(&dpx, "dpx").unwrap();
    let mut dlg = FileDialog::new(Mode::OpenFiles, "Install extension", Some(d.path()), "")
        .with_single_select()
        .with_extension_filter("dpx")
        .with_confirm_label("Install");
    let names =
        |d: &FileDialog| d.visible_indices().into_iter().map(|i| d.listing.entries[i].name.clone()).collect::<Vec<_>>();
    assert_eq!(names(&dlg), vec!["sub", "theme.dpx"]);
    dlg.extension_filter_active = false;
    assert_eq!(names(&dlg), vec!["sub", "a.txt", "b.md", "theme.dpx"]);
    dlg.click_file(&root(&d).join("a.txt"));
    dlg.click_file(&root(&d).join("theme.dpx"));
    assert_eq!(dlg.selected, vec![root(&d).join("theme.dpx")]);
}

#[test]
fn desktop_column_headers_align_above_list_without_gap_across_all_modes() {
    use egui::{Context, Pos2, RawInput, Rect, Vec2};
    fn collect(shape: &egui::epaint::Shape, out: &mut Vec<(String, Rect)>) {
        match shape {
            egui::epaint::Shape::Text(t) => {
                out.push((t.galley.text().to_owned(), Rect::from_min_size(t.pos, t.galley.size())))
            }
            egui::epaint::Shape::Vec(v) => v.iter().for_each(|s| collect(s, out)),
            _ => {}
        }
    }
    let d = tree();
    let empty_dir = d.path().join("empty");
    fs::create_dir(&empty_dir).unwrap();
    let dpx = d.path().join("pack.dpx");
    fs::write(&dpx, "x").unwrap();

    let render = |dlg: &mut FileDialog| {
        let ctx = Context::default();
        let mut texts = Vec::new();
        for _ in 0..2 {
            let input = RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 700.0))),
                focused: true,
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| {
                let _ = show(ui.ctx(), dlg);
            });
            texts.clear();
            out.shapes.iter().for_each(|s| collect(&s.shape, &mut texts));
            out.textures_delta.clear();
        }
        texts
    };

    let mut open_dlg = FileDialog::new(Mode::OpenFiles, "Open files", Some(d.path()), "");
    let open_texts = render(&mut open_dlg);
    let open_title = open_texts.iter().find(|(t, _)| t == "Open files").expect("title").1;
    let name_hdr = open_texts.iter().find(|(t, _)| t == "Name").expect("Name header").1;
    let size_hdr = open_texts.iter().find(|(t, _)| t == "Size").expect("Size header").1;
    let mod_hdr = open_texts.iter().find(|(t, _)| t == "Modified (UTC)").expect("Modified header").1;
    let first_row = open_texts.iter().find(|(t, _)| t == "empty/").expect("empty/ row 0").1;
    assert!(
        name_hdr.min.y - open_title.max.y < 115.0,
        "Name header should not have a giant blank gap above it: title={open_title:?}, name={name_hdr:?}"
    );
    assert!(first_row.min.y - name_hdr.max.y < 20.0, "empty/={first_row:?}, name={name_hdr:?}");
    assert!(mod_hdr.max.x <= 880.0, "Modified header must fit inside modal: {mod_hdr:?}");
    assert!(name_hdr.max.x < size_hdr.min.x && size_hdr.max.x < mod_hdr.min.x);

    let mut folder_dlg = FileDialog::new(Mode::Folder, "Open folder", Some(&empty_dir), "");
    let folder_texts = render(&mut folder_dlg);
    let f_title = folder_texts.iter().find(|(t, _)| t == "Open folder").expect("Folder title").1;
    let f_name_hdr = folder_texts.iter().find(|(t, _)| t == "Name").expect("Folder Name header").1;
    assert!(
        f_name_hdr.min.y - f_title.max.y < 115.0,
        "Folder Name header must sit above list without gap: title={f_title:?}, name={f_name_hdr:?}"
    );
    assert!(!folder_texts.iter().any(|(t, _)| t == "Size"), "Size column should be hidden in Folder mode");
    assert!(folder_texts.iter().any(|(t, _)| t == "No subfolders here."));

    let mut save_dlg = FileDialog::new(Mode::SaveFile, "Save as", Some(d.path()), "draft.txt");
    let save_texts = render(&mut save_dlg);
    let s_title = save_texts.iter().find(|(t, _)| t == "Save as").expect("Save title").1;
    let col_names: Vec<_> = save_texts.iter().filter(|(t, _)| t == "Name").collect();
    assert!(
        col_names.iter().any(|(_, r)| r.min.y - s_title.max.y < 115.0),
        "Save column header missing below nav bar: title={s_title:?}, cols={col_names:?}"
    );
    assert!(save_texts.iter().any(|(t, _)| t == "Save"));

    let mut ext_dlg = FileDialog::new(Mode::OpenFiles, "Install extension", Some(d.path()), "")
        .with_single_select()
        .with_extension_filter("dpx")
        .with_confirm_label("Install");
    let ext_texts = render(&mut ext_dlg);
    assert!(ext_texts.iter().any(|(t, _)| t == "Install"));
    assert!(ext_texts.iter().any(|(t, _)| t == ".dpx only"));
    assert!(ext_texts.iter().any(|(t, _)| t == "pack.dpx"));
}

#[test]
fn nav_bar_controls_share_exact_row_alignment_and_clicking_breadcrumb_navigates() {
    use egui::{epaint::Shape, Context, Event, Modifiers, PointerButton, Pos2, RawInput, Rect, Vec2};
    fn collect(shape: &Shape, texts: &mut Vec<(String, Rect)>, rects: &mut Vec<Rect>) {
        match shape {
            Shape::Text(t) => texts.push((t.galley.text().to_owned(), Rect::from_min_size(t.pos, t.galley.size()))),
            Shape::Rect(r) if r.rect.height() >= 27.0 && r.rect.height() <= 29.0 => rects.push(r.rect),
            Shape::Vec(v) => v.iter().for_each(|s| collect(s, texts, rects)),
            _ => {}
        }
    }
    let d = tree();
    let sub = d.path().join("sub");
    let parent_name = root(&d).file_name().unwrap().to_string_lossy().into_owned();
    let mut dlg = FileDialog::new(Mode::OpenFiles, "Open files", Some(&sub), "");
    let ctx = Context::default();
    let run = |events: Vec<Event>, dlg: &mut FileDialog| {
        let mut texts = Vec::new();
        let mut rects = Vec::new();
        let mut out = ctx.run_ui(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 700.0))),
                focused: true,
                events,
                ..Default::default()
            },
            |ui| {
                let _ = show(ui.ctx(), dlg);
            },
        );
        out.shapes.iter().for_each(|s| collect(&s.shape, &mut texts, &mut rects));
        out.textures_delta.clear();
        (texts, rects)
    };
    let _ = run(vec![], &mut dlg);
    let (texts, rects) = run(vec![], &mut dlg);
    assert!(rects.len() >= 3, "expected up, path, and filter 28px boxes: {rects:?}");
    let first_top = rects[0].min.y;
    let first_bot = rects[0].max.y;
    for r in &rects[..3] {
        assert!((r.min.y - first_top).abs() < 0.5, "top mismatch: {rects:?}");
        assert!((r.max.y - first_bot).abs() < 0.5, "bottom mismatch: {rects:?}");
    }
    assert_eq!(
        texts.iter().filter(|(t, _)| t == &parent_name).count(),
        1,
        "parent dir should appear once in breadcrumbs: {texts:?}"
    );
    let parent_pos = texts.iter().find(|(t, _)| t == &parent_name).unwrap().1.center();
    let _ = run(
        vec![
            Event::PointerMoved(parent_pos),
            Event::PointerButton {
                pos: parent_pos,
                button: PointerButton::Primary,
                pressed: true,
                modifiers: Modifiers::NONE,
            },
            Event::PointerButton {
                pos: parent_pos,
                button: PointerButton::Primary,
                pressed: false,
                modifiers: Modifiers::NONE,
            },
        ],
        &mut dlg,
    );
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while dlg.is_loading() && std::time::Instant::now() < deadline {
        dlg.poll();
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    assert_eq!(dlg.dir, root(&d), "clicking breadcrumb must navigate to parent dir");
    assert!(!dlg.editing_path, "navigating via breadcrumb must not enter edit mode");
}
