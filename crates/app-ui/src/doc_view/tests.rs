//! Headless UI and end-to-end tests for native Office, Spreadsheet, and PDF document views,
//! safe CPU image rendering, non-destructive incremental PDF saves, and explicit Convert/Export.

use super::image_cache;
use crate::{
    actions::Action,
    builtins,
    commands::Command,
    shared::Shared,
    tab::{SaveOutcome, Tab},
    theme,
    window::EditorWindow,
};
use app_io::Settings;
use doc_codecs::{
    pdf_doc::{PdfOverlay, PdfPage},
    rich::{RichBlock, RichDoc, RichImage, RichRun, TextAlign},
    xlsx_workbook::{Sheet, Workbook},
    NativeDocument,
};
use egui::{epaint::Shape, Context, Pos2, RawInput, Rect, Vec2};

struct CodecGuard;
impl Drop for CodecGuard {
    fn drop(&mut self) {
        doc_codecs::set_enabled(false, false);
        formats::registry::set_disabled([]);
    }
}

fn collect_texts(shape: &Shape, out: &mut Vec<String>) {
    match shape {
        Shape::Text(t) => out.push(t.galley.text().to_owned()),
        Shape::Vec(v) => v.iter().for_each(|s| collect_texts(s, out)),
        _ => {}
    }
}

fn window_spec() -> app_shell::WindowSpec {
    app_shell::WindowSpec { title: "Drin Test".into(), app_id: "drin".into(), size: [1024.0, 720.0], position: None }
}

fn tiny_png() -> Vec<u8> {
    // 2x2 RGBA test pattern
    let mut encoder_buf = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut encoder_buf, 2, 2);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().unwrap();
        writer.write_image_data(&[45, 212, 191, 255, 255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255]).unwrap();
    }
    encoder_buf
}

fn tiny_jpeg() -> Vec<u8> {
    vec![
        0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10, 0x4A, 0x46, 0x49, 0x46, 0x00, 0x01, 0x01, 0x01, 0x00, 0x48, 0x00, 0x48,
        0x00, 0x00, 0xFF, 0xDB, 0x00, 0x43, 0x00, 0x08, 0x06, 0x06, 0x07, 0x06, 0x05, 0x08, 0x07, 0x07, 0x07, 0x09,
        0x09, 0x08, 0x0A, 0x0C, 0x14, 0x0D, 0x0C, 0x0B, 0x0B, 0x0C, 0x19, 0x12, 0x13, 0x0F, 0x14, 0x1D, 0x1A, 0x1F,
        0x1E, 0x1D, 0x1A, 0x1C, 0x1C, 0x20, 0x24, 0x2E, 0x27, 0x20, 0x22, 0x2C, 0x23, 0x1C, 0x1C, 0x28, 0x37, 0x29,
        0x2C, 0x30, 0x31, 0x34, 0x34, 0x34, 0x1F, 0x27, 0x39, 0x3D, 0x38, 0x32, 0x3C, 0x2E, 0x33, 0x34, 0x32, 0xFF,
        0xC0, 0x00, 0x0B, 0x08, 0x00, 0x01, 0x00, 0x01, 0x01, 0x01, 0x11, 0x00, 0xFF, 0xC4, 0x00, 0x14, 0x00, 0x01,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x08, 0xFF, 0xC4,
        0x00, 0x14, 0x10, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0xFF, 0xDA, 0x00, 0x08, 0x01, 0x01, 0x00, 0x00, 0x3F, 0x00, 0x7F, 0x00, 0xFF, 0xD9,
    ]
}

fn drive_frames(ctx: &Context, win: &mut EditorWindow, sh: &mut Shared, count: usize) -> Vec<String> {
    let mut texts = Vec::new();
    for _ in 0..count {
        let mut out = ctx.run_ui(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1024.0, 720.0))),
                focused: true,
                ..Default::default()
            },
            |ui| win.ui(ui, sh),
        );
        texts.clear();
        for clipped in &out.shapes {
            collect_texts(&clipped.shape, &mut texts);
        }
        out.textures_delta.clear();
    }
    texts
}

#[test]
fn office_docx_with_embedded_png_opens_natively_without_markdown_extension_and_caches_cpu_textures() {
    let _serial = perfkit::serial();
    let _guard = CodecGuard;

    let mut settings = Settings::default();
    settings.set_builtin_enabled("drin.markdown", false);
    settings.set_builtin_enabled("drin.office", true);
    builtins::sync_registry(&settings);

    let png = tiny_png();
    let mut rich = RichDoc::default();
    rich.add_media("img-1".into(), "image/png".into(), png.clone()).unwrap();
    rich.blocks.push(RichBlock::Heading {
        level: 1,
        align: TextAlign::Left,
        runs: vec![RichRun::plain("Native Office Heading")],
    });
    rich.blocks.push(RichBlock::Image(RichImage {
        media_id: "img-1".into(),
        alt: "Logo".into(),
        width_pt: Some(200),
        height_pt: Some(120),
        align: TextAlign::Center,
    }));
    let docx_bytes = doc_codecs::docx_rich::encode_rich_fresh(&rich).expect("encode docx");

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("proposal.docx");
    std::fs::write(&path, &docx_bytes).unwrap();

    let ctx = Context::default();
    theme::apply(&ctx, &settings);
    let mut win = EditorWindow::new(1, true, window_spec());
    let mut spawn = Vec::new();
    let mut sh = Shared {
        settings: &mut settings,
        spawn: &mut spawn,
        quitting: false,
        request_quit: false,
        dirty_paths: &[],
        other_document_bytes: 0,
    };

    let tab = Tab::open(&path, 1).expect("open docx");
    assert!(tab.native_doc.is_some(), "DOCX must open natively even with drin.markdown disabled");
    let uid = tab.uid;
    win.tabs = vec![tab];
    win.active = 0;

    let texts = drive_frames(&ctx, &mut win, &mut sh, 2);
    assert!(texts.iter().any(|t| t.contains("Native Office Heading")), "Office view must render heading: {texts:?}");
    assert!(texts.iter().any(|t| t.contains("Word Document")), "status bar must show native Word Document label");
    assert!(!texts.iter().any(|t| t.contains("# Native Office Heading")), "must NOT show raw Markdown syntax");
    assert_eq!(image_cache::cached_count(&ctx, uid), 1, "embedded PNG must decode into CPU RGBA texture");
    assert!(ctx.loaders().image.lock().is_empty(), "must NEVER install egui file/URI image loaders");

    // Test native Undo / Redo + Save preserving embedded image
    {
        let native = win.tab_mut().native_doc.as_mut().unwrap();
        native.snapshot_undo();
        if let NativeDocument::Office(ref mut doc) = native.doc {
            doc.blocks
                .push(RichBlock::Paragraph { align: TextAlign::Left, runs: vec![RichRun::plain("Second Paragraph")] });
        }
        native.mark_edited();
        assert!(native.can_undo());
        assert!(!native.can_redo());
    }
    win.tab_mut().undo();
    assert!(win.tab().native_doc.as_ref().unwrap().can_redo());
    win.tab_mut().redo();
    assert_eq!(win.tab_mut().save(false), SaveOutcome::Saved);

    let saved = std::fs::read(&path).unwrap();
    let redecoded = doc_codecs::docx_rich::decode_rich(&saved).unwrap();
    assert_eq!(redecoded.media.len(), 1);
    assert_eq!(redecoded.media[0].bytes.as_slice(), png);
    assert!(redecoded.to_plain_text().contains("Second Paragraph"));

    // Memory cleanup drops cached GPU/CPU texture entries cleanly
    super::release_cached(&ctx, uid);
    assert_eq!(image_cache::cached_count(&ctx, uid), 0);
}

#[test]
fn xlsx_opens_natively_edits_cell_and_saves_xlsx_cleanly() {
    let _serial = perfkit::serial();
    let _guard = CodecGuard;

    let mut settings = Settings::default();
    settings.set_builtin_enabled("drin.office", true);
    builtins::sync_registry(&settings);

    let mut wb = Workbook::default();
    let mut s = Sheet::empty("Budget", "xl/worksheets/sheet1.xml");
    s.set_cell(0, 0, "Item");
    s.set_cell(0, 1, "Cost");
    s.set_cell(1, 0, "Server");
    s.set_cell(1, 1, "420");
    wb.sheets.push(s);
    let xlsx_bytes = doc_codecs::xlsx_workbook::encode_workbook_fresh(&wb).unwrap();

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("budget.xlsx");
    std::fs::write(&path, &xlsx_bytes).unwrap();

    let ctx = Context::default();
    theme::apply(&ctx, &settings);
    let mut win = EditorWindow::new(1, true, window_spec());
    let mut spawn = Vec::new();
    let mut sh = Shared {
        settings: &mut settings,
        spawn: &mut spawn,
        quitting: false,
        request_quit: false,
        dirty_paths: &[],
        other_document_bytes: 0,
    };

    let tab = Tab::open(&path, 1).expect("open xlsx");
    assert!(matches!(tab.native_doc.as_ref().map(|n| &n.doc), Some(NativeDocument::Workbook(_))));
    win.tabs = vec![tab];
    win.active = 0;

    let texts = drive_frames(&ctx, &mut win, &mut sh, 2);
    assert!(texts.iter().any(|t| t.contains("Budget")), "spreadsheet view must render sheet tab: {texts:?}");
    assert!(texts.iter().any(|t| t.contains("Server")), "spreadsheet grid must render cell contents");

    if let Some(native) = win.tab_mut().native_doc.as_mut() {
        native.snapshot_undo();
        if let NativeDocument::Workbook(ref mut book) = native.doc {
            book.sheets[0].set_cell(1, 1, "550");
        }
        native.mark_edited();
    }
    assert_eq!(win.tab_mut().save(false), SaveOutcome::Saved);
    let saved = std::fs::read(&path).unwrap();
    let redecoded = doc_codecs::xlsx_workbook::decode_workbook(&saved).unwrap();
    assert_eq!(redecoded.sheets[0].cell(1, 1).map(|c| c.display.as_str()), Some("550"));
}

#[test]
fn pdf_saves_incrementally_as_pdf_while_convert_to_markdown_leaves_pdf_tab_intact() {
    let _serial = perfkit::serial();
    let _guard = CodecGuard;

    let mut settings = Settings::default();
    settings.set_builtin_enabled("drin.pdf", true);
    settings.set_builtin_enabled("drin.markdown", true);
    builtins::sync_registry(&settings);

    let mut rich = RichDoc::default();
    rich.add_media("jpg-1".into(), "image/jpeg".into(), tiny_jpeg()).unwrap();
    rich.blocks.push(RichBlock::Heading {
        level: 1,
        align: TextAlign::Left,
        runs: vec![RichRun::plain("Invoice 2026")],
    });
    rich.blocks.push(RichBlock::Image(RichImage {
        media_id: "jpg-1".into(),
        alt: "Stamp".into(),
        width_pt: Some(80),
        height_pt: Some(60),
        align: TextAlign::Left,
    }));
    let orig_pdf = doc_codecs::pdf_writer::encode_rich(&rich).expect("build pdf");

    let dir = tempfile::tempdir().unwrap();
    let pdf_path = dir.path().join("invoice.pdf");
    std::fs::write(&pdf_path, &orig_pdf).unwrap();

    let ctx = Context::default();
    theme::apply(&ctx, &settings);
    let mut win = EditorWindow::new(1, true, window_spec());
    let mut spawn = Vec::new();
    let mut sh = Shared {
        settings: &mut settings,
        spawn: &mut spawn,
        quitting: false,
        request_quit: false,
        dirty_paths: &[],
        other_document_bytes: 0,
    };

    let tab = Tab::open(&pdf_path, 1).expect("open pdf");
    let uid = tab.uid;
    assert!(matches!(tab.native_doc.as_ref().map(|n| &n.doc), Some(NativeDocument::Pdf(_))));
    win.tabs = vec![tab];
    win.active = 0;

    let texts = drive_frames(&ctx, &mut win, &mut sh, 2);
    assert!(texts.iter().any(|t| t.contains("Invoice 2026")), "visual PDF canvas must render text: {texts:?}");
    assert!(texts.iter().any(|t| t.contains("Page 1 / 1")), "PDF toolbar/status must show page counter");
    assert_eq!(image_cache::cached_count(&ctx, uid), 1, "PDF JPEG must decode into CPU RGBA texture");
    assert!(ctx.loaders().image.lock().is_empty(), "zero egui file/URI image loaders");

    // Non-destructive annotation + blank page + Save PDF as PDF!
    if let Some(native) = win.tab_mut().native_doc.as_mut() {
        native.snapshot_undo();
        if let NativeDocument::Pdf(ref mut pdf) = native.doc {
            pdf.pages[0].overlays.push(PdfOverlay::TextNote {
                x: 72.0,
                y: 400.0,
                font_size: 12.0,
                color: [10, 20, 120],
                text: "Approved".into(),
            });
            pdf.pages.push(PdfPage::blank(612.0, 792.0));
            pdf.pages_modified = true;
        }
        native.mark_edited();
    }
    assert!(win.tab().is_dirty());
    assert_eq!(win.tab_mut().save(false), SaveOutcome::Saved);
    assert!(!win.tab().is_dirty());

    let saved_pdf = std::fs::read(&pdf_path).unwrap();
    assert!(saved_pdf.starts_with(&orig_pdf), "Save on PDF must preserve original PDF bytes incrementally!");
    let reparsed = doc_codecs::pdf_doc::decode_pdf_document(&saved_pdf).unwrap();
    assert_eq!(reparsed.pages.len(), 2);
    assert!(reparsed.to_markdown().contains("Approved"));

    // Explicit Convert to Markdown Tab creates a second tab without touching the PDF tab
    win.debug_run(Command::ConvertToMarkdownTab, &mut sh);
    assert_eq!(win.tabs.len(), 2);
    assert!(win.tabs[0].native_doc.is_some(), "original PDF tab must remain untouched");
    assert_eq!(win.tabs[0].path(), Some(pdf_path.as_path()));
    assert!(win.tabs[1].native_doc.is_none());
    assert!(win.tabs[1].text().contains("Invoice 2026"));

    super::forget_tab(&ctx, uid);
    assert_eq!(image_cache::cached_count(&ctx, uid), 0);
}

#[test]
fn save_as_refuses_writing_raw_text_to_disabled_binary_extension_and_banner_enable_reloads_natively() {
    let _serial = perfkit::serial();
    let _guard = CodecGuard;

    let mut settings = Settings::default();
    settings.set_builtin_enabled("drin.pdf", false);
    settings.set_builtin_enabled("drin.office", false);
    builtins::sync_registry(&settings);

    let dir = tempfile::tempdir().unwrap();
    let blocked_pdf = dir.path().join("nope.pdf");
    let mut txt = Tab::untitled(1);
    txt.replace_text("# Not a PDF\n");
    match txt.save_as(blocked_pdf.clone()) {
        SaveOutcome::Failed(msg) => assert!(msg.contains("disabled"), "unexpected error: {msg}"),
        other => panic!("expected Failed when saving raw text to disabled .pdf, got {other:?}"),
    }
    assert!(!blocked_pdf.exists(), "must never write raw text into .pdf when codec is disabled");

    // Open a real PDF while drin.pdf is disabled, then enable drin.pdf via Action -> reloads into NativeDocument::Pdf!
    let pdf_bytes = doc_codecs::pdf_writer::encode("# Reload Me\n\nBody.\n").unwrap();
    let real_pdf = dir.path().join("reload.pdf");
    std::fs::write(&real_pdf, &pdf_bytes).unwrap();

    let mut win = EditorWindow::new(1, true, window_spec());
    let tab = Tab::open(&real_pdf, 1).unwrap();
    assert!(tab.native_doc.is_none());
    win.tabs = vec![tab];
    win.active = 0;

    let mut spawn = Vec::new();
    let mut sh = Shared {
        settings: &mut settings,
        spawn: &mut spawn,
        quitting: false,
        request_quit: false,
        dirty_paths: &[],
        other_document_bytes: 0,
    };
    win.apply_actions_for_test(vec![Action::SetBuiltinEnabled("drin.pdf".into(), true)], &mut sh);
    assert!(
        matches!(win.tab().native_doc.as_ref().map(|n| &n.doc), Some(NativeDocument::Pdf(_))),
        "enabling drin.pdf must reload clean PDF tab into NativeDocument::Pdf"
    );
}

#[test]
fn native_export_menu_tracks_enabled_builtin_commands() {
    let _serial = perfkit::serial();
    let ctx = Context::default();
    let mut settings = Settings::default();
    theme::apply(&ctx, &settings);
    let commands = [Command::ExportPdf, Command::ExportDocx, Command::ExportMarkdown, Command::ConvertToMarkdownTab];
    for (pdf, office) in [(false, false), (true, false), (false, true), (true, true)] {
        settings.set_builtin_enabled("drin.pdf", pdf);
        settings.set_builtin_enabled("drin.office", office);
        let mut toolbar = super::NativeToolbar { settings: &settings, events: Vec::new() };
        let mut out = ctx.run_ui(RawInput::default(), |ui| toolbar.export_items(ui, &commands));
        out.textures_delta.clear();
        let mut texts = Vec::new();
        for shape in &out.shapes {
            collect_texts(&shape.shape, &mut texts);
        }
        for cmd in commands {
            let info = crate::commands::ALL.iter().find(|item| item.command == cmd).unwrap();
            let label = crate::i18n::command_label(cmd, info.label);
            let expected = match cmd {
                Command::ExportPdf => pdf,
                Command::ExportDocx => office,
                _ => true,
            };
            assert_eq!(texts.iter().any(|text| text == label.as_ref()), expected, "{cmd:?}: {texts:?}");
        }
    }
}

fn illustrated_pdf(pages: usize) -> Vec<u8> {
    let mut rich = RichDoc::default();
    rich.add_media("jpg-1".into(), "image/jpeg".into(), tiny_jpeg()).unwrap();
    if pages > 1 {
        rich.add_media("last".into(), "image/jpeg".into(), tiny_jpeg()).unwrap();
    }
    for page in 0..pages {
        if page > 0 {
            rich.blocks.push(RichBlock::PageBreak);
        }
        rich.blocks.push(RichBlock::Heading {
            level: 1,
            align: TextAlign::Left,
            runs: vec![RichRun::plain("Lazy Render Check")],
        });
        rich.blocks.push(RichBlock::Image(RichImage {
            media_id: if page > 0 && page + 1 == pages { "last" } else { "jpg-1" }.into(),
            alt: "Scan".into(),
            width_pt: Some(120),
            height_pt: Some(90),
            align: TextAlign::Left,
        }));
    }
    doc_codecs::pdf_writer::encode_rich(&rich).unwrap()
}

fn pdf_fixture(dir: &tempfile::TempDir, variable: &str, pages: usize) -> std::path::PathBuf {
    if let Some(path) = std::env::var_os(variable) {
        return path.into();
    }
    let path = dir.path().join("illustrated.pdf");
    std::fs::write(&path, illustrated_pdf(pages)).unwrap();
    path
}

#[test]
fn lazy_pdf_loads_current_page_and_decodes_background_image_then_settles_idle() {
    let _serial = perfkit::serial();
    let _guard = CodecGuard;

    let mut settings = Settings::default();
    settings.set_builtin_enabled("drin.pdf", true);
    builtins::sync_registry(&settings);

    let pdf_bytes = illustrated_pdf(1);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("lazy_ui.pdf");
    std::fs::write(&path, &pdf_bytes).unwrap();

    let file = std::fs::File::open(&path).unwrap();
    let lazy_doc = doc_codecs::pdf_lazy::open_lazy_file(file, pdf_bytes.len() as u64, usize::MAX).unwrap();
    assert!(lazy_doc.is_lazy());
    assert!(!lazy_doc.pages[0].loaded);

    let ctx = Context::default();
    theme::apply(&ctx, &settings);
    let mut win = EditorWindow::new(1, true, window_spec());
    let mut tab = Tab::untitled(1);
    tab.doc.path = Some(path.clone());
    tab.native_doc = Some(super::NativeDocState::new(NativeDocument::Pdf(lazy_doc)));
    let uid = tab.uid;
    win.tabs = vec![tab];
    win.active = 0;

    let mut spawn = Vec::new();
    let mut sh = Shared {
        settings: &mut settings,
        spawn: &mut spawn,
        quitting: false,
        request_quit: false,
        dirty_paths: &[],
        other_document_bytes: 0,
    };

    let mut texts = drive_frames(&ctx, &mut win, &mut sh, 2);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while image_cache::cached_count(&ctx, uid) == 0 && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(5));
        texts = drive_frames(&ctx, &mut win, &mut sh, 1);
    }
    assert!(texts.iter().any(|t| t.contains("Lazy Render Check")), "lazy page text missing: {texts:?}");
    assert_eq!(image_cache::cached_count(&ctx, uid), 1, "background LazyPdfImage must install texture");

    // Quiet frames must stop requesting immediate repaints (delay > 100 ms; only 2 s file poll remains).
    let mut repaint_delay = std::time::Duration::ZERO;
    for _ in 0..3 {
        let mut out = ctx.run_ui(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1024.0, 720.0))),
                focused: true,
                ..Default::default()
            },
            |ui| win.ui(ui, &mut sh),
        );
        out.textures_delta.clear();
        repaint_delay =
            out.viewport_output.get(&egui::ViewportId::ROOT).map_or(std::time::Duration::MAX, |v| v.repaint_delay);
    }
    assert!(
        repaint_delay > std::time::Duration::from_millis(100),
        "PDF view must settle idle once background image completes (repaint_delay={repaint_delay:?})"
    );

    // Background search on lazy PDF must complete off the UI thread, jump to match, and settle idle.
    if let Some(st) = win.tabs[0].native_doc.as_mut() {
        st.pdf.search_query = "lazy render".to_owned();
    }
    let search_deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    let mut saw_match = false;
    while std::time::Instant::now() < search_deadline {
        let drawn = drive_frames(&ctx, &mut win, &mut sh, 1);
        if drawn.iter().any(|t| t == "1/1") {
            saw_match = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert!(saw_match, "background search on lazy PDF must install 1/1 match indicator");

    // Resetting the font atlas (as UI zoom does) must invalidate cached PDF galleys cleanly.
    theme::reset_font_atlas(&ctx);
    let after_atlas = drive_frames(&ctx, &mut win, &mut sh, 2);
    assert!(after_atlas.iter().any(|t| t.contains("Lazy Render Check")));
    assert!(after_atlas.iter().any(|t| t == "Read-only"), "streamed file PDF must display Read-only indicator");

    super::release_cached(&ctx, uid);
    assert_eq!(image_cache::cached_count(&ctx, uid), 0);
}

/// Optional headless visual verification for any local PDF:
/// `DRIN_TEST_PDF=/path/to/file.pdf DRIN_TEST_PAGE=11 DRIN_TEST_PNG=/tmp/out cargo test -p app-ui --features dev-tools render_pdf_from_env -- --ignored --nocapture`
#[test]
#[ignore]
fn render_pdf_from_env() {
    let _serial = perfkit::serial();
    let _guard = CodecGuard;
    let dir = tempfile::tempdir().unwrap();
    let pdf_path = pdf_fixture(&dir, "DRIN_TEST_PDF", 1);
    let page_1based: usize = std::env::var("DRIN_TEST_PAGE").ok().and_then(|s| s.parse().ok()).unwrap_or(1);

    let mut settings = Settings::default();
    settings.set_builtin_enabled("drin.pdf", true);
    builtins::sync_registry(&settings);

    let t0 = std::time::Instant::now();
    let mut tab = Tab::open(&pdf_path, 1).expect("open PDF via Tab::open");
    let open_ms = t0.elapsed().as_secs_f64() * 1000.0;
    let uid = tab.uid;
    let admission = tab.admission_bytes();
    let (pages, is_lazy) = match tab.native_doc.as_mut() {
        Some(st) => {
            if let NativeDocument::Pdf(pdf) = &mut st.doc {
                let target = page_1based.saturating_sub(1).min(pdf.pages.len().saturating_sub(1));
                st.pdf.set_page(target, pdf.pages.len());
                (pdf.pages.len(), pdf.is_lazy())
            } else {
                panic!("not a PDF");
            }
        }
        None => panic!("no native_doc"),
    };
    eprintln!("PDF_BENCH pages={} lazy={} open_ms={:.2} admission_kib={}", pages, is_lazy, open_ms, admission / 1024);

    let ctx = Context::default();
    theme::apply(&ctx, &settings);
    let mut win = EditorWindow::new(1, true, window_spec());
    win.tabs = vec![tab];
    win.active = 0;

    let mut spawn = Vec::new();
    let mut sh = Shared {
        settings: &mut settings,
        spawn: &mut spawn,
        quitting: false,
        request_quit: false,
        dirty_paths: &[],
        other_document_bytes: 0,
    };

    let size = Vec2::new(1280.0, 820.0);
    #[cfg(feature = "dev-tools")]
    let mut renderer = softrender::EguiSoftwareRender::new(softrender::ColorFieldOrder::Rgba);
    #[cfg(feature = "dev-tools")]
    let mut last_out: Option<(usize, usize, Vec<[u8; 4]>)> = None;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    let mut settled = false;
    for frame in 0..400 {
        let mut out = ctx.run_ui(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
                focused: true,
                max_texture_side: Some(app_shell::MAX_TEXTURE_SIDE),
                ..Default::default()
            },
            |ui| win.ui(ui, &mut sh),
        );
        let mut drawn_texts = Vec::new();
        for s in &out.shapes {
            collect_texts(&s.shape, &mut drawn_texts);
        }
        let painted_loading = drawn_texts.iter().any(|t| t == "Loading page...");
        #[cfg(feature = "dev-tools")]
        {
            let (w, h) = (size.x as usize, size.y as usize);
            let mut pixels = vec![[0u8; 4]; w * h];
            let prims = ctx.tessellate(std::mem::take(&mut out.shapes), out.pixels_per_point);
            let mut buffer = softrender::BufferMutRef::new(&mut pixels, w, h);
            renderer.render(&mut buffer, &prims, &out.textures_delta, out.pixels_per_point);
            last_out = Some((w, h, pixels));
        }
        let repaint_delay =
            out.viewport_output.get(&egui::ViewportId::ROOT).map_or(std::time::Duration::MAX, |v| v.repaint_delay);
        out.textures_delta.clear();
        let still_loading = win.tab().native_doc.as_ref().is_some_and(|st| match &st.doc {
            NativeDocument::Pdf(pdf) => pdf.pages[st.pdf.current_page].ops.iter().any(|op| match op {
                doc_codecs::pdf_doc::PdfDrawOp::Image { image_id, .. } => image_cache::is_pending(&ctx, uid, image_id),
                _ => false,
            }),
            _ => false,
        });
        if frame >= 3 && !painted_loading && !still_loading && repaint_delay > std::time::Duration::from_millis(100) {
            eprintln!(
                "PDF_RENDER settled_frame={} cached_textures={} repaint_delay_ms={} total_ms={:.2}",
                frame,
                image_cache::cached_count(&ctx, uid),
                repaint_delay.as_millis(),
                t0.elapsed().as_secs_f64() * 1000.0
            );
            settled = true;
            break;
        }
        if std::time::Instant::now() >= deadline {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    }

    assert!(settled, "PDF failed to settle before the frame or time limit");
    #[cfg(feature = "dev-tools")]
    if let (Some(dir), Some((w, h, pixels))) = (std::env::var_os("DRIN_TEST_PNG"), last_out) {
        let stem = pdf_path.file_stem().and_then(|s| s.to_str()).unwrap_or("pdf");
        let out_path = std::path::Path::new(&dir).join(format!("{stem}_p{page_1based}.png"));
        let file = std::fs::File::create(&out_path).unwrap();
        let mut enc = png::Encoder::new(std::io::BufWriter::new(file), w as u32, h as u32);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        let flat: Vec<u8> = pixels.iter().flatten().copied().collect();
        enc.write_header().unwrap().write_image_data(&flat).unwrap();
        eprintln!("PDF_PNG saved");
    }
    super::release_cached(&ctx, uid);
}

/// Override the generated fixture with DRIN_TEST_SCRUB_PDF for a private, image-based
/// PDF with at least 30 pages. The test never prints the source path.
#[test]
#[ignore = "30-page PDF search, texture and idle stress test"]
fn stress_user_pdfs_from_env() {
    use std::sync::atomic::AtomicBool;
    let _serial = perfkit::serial();
    let _guard = CodecGuard;
    let dir = tempfile::tempdir().unwrap();
    let path = pdf_fixture(&dir, "DRIN_TEST_SCRUB_PDF", 30);
    let mut settings = Settings::default();
    settings.set_builtin_enabled("drin.pdf", true);
    builtins::sync_registry(&settings);

    {
        let query = "render check";
        let t_open = std::time::Instant::now();
        let tab = Tab::open(&path, 1).expect("open PDF");
        let open_ms = t_open.elapsed().as_secs_f64() * 1000.0;
        let NativeDocument::Pdf(pdf) = &tab.native_doc.as_ref().unwrap().doc else { panic!("not pdf") };
        assert!(pdf.pages.len() >= 30);
        let snap = pdf.search_snapshot();
        let cancel = AtomicBool::new(false);
        let t_s1 = std::time::Instant::now();
        let hits1 = snap.search(query, &cancel).unwrap();
        let cold_ms = t_s1.elapsed().as_secs_f64() * 1000.0;
        let t_s2 = std::time::Instant::now();
        let hits2 = snap.search(query, &cancel).unwrap();
        let warm_ms = t_s2.elapsed().as_secs_f64() * 1000.0;
        assert_eq!(hits1, hits2);
        if std::env::var_os("DRIN_TEST_SCRUB_PDF").is_none() {
            assert_eq!(hits1.len(), 30);
        }
        eprintln!(
            "PDF_SEARCH pages={} open_ms={:.2} cold_search_ms={:.2} warm_search_ms={:.2} hits={}",
            pdf.pages.len(),
            open_ms,
            cold_ms,
            warm_ms,
            hits1.len()
        );
    }

    // Open a fresh tab to keep the search cache out of the page-scrubbing test.
    let tab = Tab::open(&path, 1).expect("open illustrated PDF");
    let uid = tab.uid;
    let ctx = Context::default();
    theme::apply(&ctx, &settings);
    let mut win = EditorWindow::new(1, true, window_spec());
    win.tabs = vec![tab];
    win.active = 0;
    let mut spawn = Vec::new();
    let mut sh = Shared {
        settings: &mut settings,
        spawn: &mut spawn,
        quitting: false,
        request_quit: false,
        dirty_paths: &[],
        other_document_bytes: 0,
    };
    let t_scrub = std::time::Instant::now();
    for pg in 0..30usize {
        if let Some(st) = win.tabs[0].native_doc.as_mut() {
            if let NativeDocument::Pdf(pdf) = &st.doc {
                st.pdf.set_page(pg, pdf.pages.len());
            }
        }
        let _ = drive_frames(&ctx, &mut win, &mut sh, 2);
        assert!(
            image_cache::cached_count(&ctx, uid) <= 4,
            "texture cache must stay strictly bounded during 30-page scrub"
        );
    }
    let scrub_ms = t_scrub.elapsed().as_secs_f64() * 1000.0;
    // Now settle on page 30 (index 29) and wait for its texture to decode cleanly.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    loop {
        assert!(std::time::Instant::now() < deadline, "page 30 failed to settle");
        let mut out = ctx.run_ui(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 820.0))),
                focused: true,
                max_texture_side: Some(app_shell::MAX_TEXTURE_SIDE),
                ..Default::default()
            },
            |ui| win.ui(ui, &mut sh),
        );
        let delay =
            out.viewport_output.get(&egui::ViewportId::ROOT).map_or(std::time::Duration::MAX, |v| v.repaint_delay);
        out.textures_delta.clear();
        let st = win.tab().native_doc.as_ref().unwrap();
        assert_eq!(st.pdf.current_page, 29);
        let NativeDocument::Pdf(pdf) = &st.doc else { panic!("expected PDF") };
        let mut ready = false;
        let mut pending = false;
        for op in pdf.pages[29].ops.iter() {
            if let doc_codecs::pdf_doc::PdfDrawOp::Image { image_id, .. } = op {
                ready |= image_cache::is_decoded(&ctx, uid, image_id);
                pending |= image_cache::is_pending(&ctx, uid, image_id);
            }
        }
        if ready && !pending && delay > std::time::Duration::from_millis(100) {
            eprintln!(
                "PDF_SCRUB pages=30 scrub_ms={:.2} settle_total_ms={:.2} cached_textures={} repaint_delay_ms={}",
                scrub_ms,
                t_scrub.elapsed().as_secs_f64() * 1000.0,
                image_cache::cached_count(&ctx, uid),
                delay.as_millis()
            );
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert!(image_cache::cached_count(&ctx, uid) <= 3, "expected a bounded set of page textures");
    super::release_cached(&ctx, uid);
}
