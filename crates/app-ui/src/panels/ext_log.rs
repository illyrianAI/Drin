//! Resizable bottom Extension Log panel: extension filter, level toggles, Follow end, Copy, Clear, Close.
//! Uses `ScrollArea::show_rows` and caps the number of rendered rows so long logs stay cheap.

#![cfg_attr(not(feature = "plugins"), allow(dead_code))]

#[cfg(feature = "plugins")]
use crate::theme;
use egui::Ui;
#[cfg(feature = "plugins")]
use egui::{vec2, Align2, Color32, CornerRadius, FontId, RichText};

/// Hard cap on rows rendered in the bottom log panel.
pub const MAX_RENDERED_ROWS: usize = 500;

/// Which log levels are currently shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LevelFilter {
    pub error: bool,
    pub warn: bool,
    pub info: bool,
    pub call: bool,
    pub host: bool,
}

impl Default for LevelFilter {
    fn default() -> Self {
        Self { error: true, warn: true, info: true, call: true, host: true }
    }
}

#[cfg(feature = "plugins")]
type LogCacheKey = (u64, (u64, u64), Option<String>, LevelFilter, String);

#[cfg(feature = "plugins")]
struct CachedLog {
    key: LogCacheKey,
    rows: Vec<LogRow>,
}

/// UI state of the bottom Extension Log panel.
pub struct ExtLogState {
    pub open: bool,
    /// `None` shows all extensions; `Some(id)` filters to one extension.
    pub filter_ext: Option<String>,
    pub filter_text: String,
    pub levels: LevelFilter,
    pub follow: bool,
    #[cfg(feature = "plugins")]
    cache: Option<CachedLog>,
}

impl Default for ExtLogState {
    fn default() -> Self {
        Self {
            open: false,
            filter_ext: None,
            filter_text: String::new(),
            levels: LevelFilter::default(),
            follow: true,
            #[cfg(feature = "plugins")]
            cache: None,
        }
    }
}

/// One row prepared for rendering in the bottom log panel.
#[cfg(feature = "plugins")]
#[derive(Debug, Clone)]
pub struct LogRow {
    pub at_ms: u64,
    pub kind: extensions::log::LineKind,
    pub ext_name: std::sync::Arc<str>,
    pub text: String,
}

/// Returns whether a log line kind passes the active level toggles.
#[cfg(feature = "plugins")]
pub fn keep_level(kind: extensions::log::LineKind, levels: LevelFilter) -> bool {
    use extensions::log::LineKind;
    use plugin_host::LogLevel;
    match kind {
        LineKind::Log(LogLevel::Error) => levels.error,
        LineKind::Log(LogLevel::Warn) => levels.warn,
        LineKind::Log(_) => levels.info,
        LineKind::Call => levels.call,
        LineKind::Host => levels.host,
    }
}

#[cfg(feature = "plugins")]
fn tag_and_color(
    kind: extensions::log::LineKind,
    p: theme::Palette,
    warn: Color32,
    err: Color32,
) -> (&'static str, Color32) {
    use extensions::log::LineKind;
    use plugin_host::LogLevel;
    match kind {
        LineKind::Log(LogLevel::Error) => ("error", err),
        LineKind::Log(LogLevel::Warn) => ("warn ", warn),
        LineKind::Log(level) => (level.label(), p.fg),
        LineKind::Call => ("call ", p.dim),
        LineKind::Host => ("host ", p.accent_text),
    }
}

/// Draws the bottom extension log panel. Returns `true` if the user closed it.
#[cfg(feature = "plugins")]
pub fn show(ui: &mut Ui, state: &mut ExtLogState) -> bool {
    let Some((runtime, runtime_key)) = crate::ext::bound_runtime() else {
        ui.label(RichText::new("Extensions are not available.").color(theme::palette(ui).dim));
        return false;
    };
    let catalog = runtime.catalog();
    let views = catalog.as_slice();
    if let Some(id) = state.filter_ext.as_deref() {
        if !views.iter().any(|v| v.id == id) {
            state.filter_ext = None;
        }
    }

    let p = theme::palette(ui);
    let mut closed = false;
    let mut copy_clicked = false;
    let wide = ui.available_width() >= 620.0;
    let mut filter_ext = state.filter_ext.clone();
    let mut levels = state.levels;
    let mut filter_text = state.filter_text.clone();
    let draw_filters =
        |ui: &mut Ui, filter_ext: &mut Option<String>, levels: &mut LevelFilter, filter_text: &mut String| {
            ui.label(RichText::new(crate::i18n::tr("ext_log.title", "EXTENSION LOG")).size(12.0).strong().color(p.dim));
            let all_label = crate::i18n::tr("ext_log.all", "All extensions");
            let selected_label = filter_ext
                .as_deref()
                .and_then(|id| views.iter().find(|v| v.id == id).map(|v| v.name.as_str()))
                .unwrap_or(all_label.as_ref());
            egui::ComboBox::from_id_salt("ext-log-filter").selected_text(selected_label).show_ui(ui, |ui| {
                if ui.selectable_label(filter_ext.is_none(), all_label.as_ref()).clicked() {
                    *filter_ext = None;
                }
                for v in views {
                    if ui.selectable_label(filter_ext.as_deref() == Some(v.id.as_str()), &v.name).clicked() {
                        *filter_ext = Some(v.id.clone());
                    }
                }
            });
            for (label, flag) in [
                ("error", &mut levels.error),
                ("warn", &mut levels.warn),
                ("info", &mut levels.info),
                ("call", &mut levels.call),
                ("host", &mut levels.host),
            ] {
                ui.toggle_value(flag, label);
            }
            ui.add(egui::TextEdit::singleline(filter_text).hint_text("Filter log…").desired_width(130.0));
        };
    let mut follow = state.follow;
    if wide {
        ui.horizontal(|ui| {
            draw_filters(ui, &mut filter_ext, &mut levels, &mut filter_text);
            ui.with_layout(crate::i18n::opposite_horizontal(egui::Align::Center), |ui| {
                if ui.small_button(crate::i18n::tr("find.close", "Close")).clicked() {
                    closed = true;
                }
                if ui.small_button(crate::i18n::tr("settings.clear", "Clear")).clicked() {
                    runtime.clear_log(filter_ext.as_deref());
                }
                if ui.small_button(crate::i18n::tr("ext_log.copy", "Copy")).clicked() {
                    copy_clicked = true;
                }
                ui.toggle_value(&mut follow, crate::i18n::tr("ext_log.follow", "Follow end"));
            });
        });
    } else {
        ui.horizontal_wrapped(|ui| {
            draw_filters(ui, &mut filter_ext, &mut levels, &mut filter_text);
        });
        ui.horizontal_wrapped(|ui| {
            ui.toggle_value(&mut follow, crate::i18n::tr("ext_log.follow", "Follow end"));
            if ui.small_button(crate::i18n::tr("ext_log.copy", "Copy")).clicked() {
                copy_clicked = true;
            }
            if ui.small_button(crate::i18n::tr("settings.clear", "Clear")).clicked() {
                runtime.clear_log(filter_ext.as_deref());
            }
            if ui.small_button(crate::i18n::tr("find.close", "Close")).clicked() {
                closed = true;
            }
        });
    }
    ui.separator();

    let needle = filter_text.trim().to_lowercase();
    let key = (runtime.log_version(), runtime_key, filter_ext.clone(), levels, needle.clone());
    let need_rebuild = state.cache.as_ref().is_none_or(|c| c.key != key);
    if need_rebuild {
        let rows = collect_rows(&runtime, views, filter_ext.as_deref(), levels, &needle);
        state.cache = Some(CachedLog { key, rows });
    }
    state.filter_ext = filter_ext;
    state.filter_text = filter_text;
    state.levels = levels;
    state.follow = follow;
    if closed {
        state.open = false;
    }
    if let Some(cached) = state.cache.as_ref() {
        if copy_clicked {
            ui.ctx().copy_text(format_for_copy(&cached.rows));
        }
        draw_rows(ui, &cached.rows, state.follow);
    }
    if closed {
        state.cache = None;
    }
    closed
}

#[cfg(not(feature = "plugins"))]
pub fn show(ui: &mut Ui, state: &mut ExtLogState) -> bool {
    ui.label(crate::i18n::tr("ext_log.no_plugins", "This build of Drin does not include extensions."));
    state.open = false;
    true
}

#[cfg(feature = "plugins")]
fn collect_rows(
    runtime: &extensions::Runtime,
    views: &[extensions::ExtensionView],
    filter_ext: Option<&str>,
    levels: LevelFilter,
    needle: &str,
) -> Vec<LogRow> {
    let mut out = RecentRows::default();
    for v in views {
        if filter_ext.is_some_and(|target| v.id != target) {
            continue;
        }
        let name: std::sync::Arc<str> = v.name.as_str().into();
        let text_filter = if needle.is_empty() || name.to_lowercase().contains(needle) { "" } else { needle };
        runtime.visit_log(&v.id, |line| {
            if keep_level(line.kind, levels) {
                out.push(line, &name, text_filter);
            }
        });
    }
    out.rows.into_values().collect()
}

// Keep sequence numbers across rings for stable ordering when timestamps tie.
#[cfg(feature = "plugins")]
#[derive(Default)]
struct RecentRows {
    sequence: usize,
    rows: std::collections::BTreeMap<(u64, usize), LogRow>,
}

#[cfg(feature = "plugins")]
impl RecentRows {
    fn push(&mut self, line: &extensions::LogLine, name: &std::sync::Arc<str>, needle: &str) {
        self.sequence += 1;
        let key = (line.at_ms, self.sequence);
        if self.rows.len() == MAX_RENDERED_ROWS && self.rows.first_key_value().is_some_and(|(old, _)| *old >= key) {
            return;
        }
        if !needle.is_empty() && !line.text.to_lowercase().contains(needle) {
            return;
        }
        if self.rows.len() == MAX_RENDERED_ROWS {
            self.rows.pop_first();
        }
        self.rows.insert(
            key,
            LogRow { at_ms: line.at_ms, kind: line.kind, ext_name: name.clone(), text: line.text.clone() },
        );
    }
}

#[cfg(feature = "plugins")]
fn format_for_copy(rows: &[LogRow]) -> String {
    let mut out = String::new();
    for r in rows {
        let (tag, _) = tag_and_color(r.kind, theme::DARK, theme::DARK.warn(), theme::DARK.danger());
        let ts = extensions::log::format_time(r.at_ms);
        out.push_str(&format!("{ts}  {tag}  {}  {}\n", r.ext_name, r.text));
    }
    out
}

#[cfg(feature = "plugins")]
fn draw_rows(ui: &mut Ui, rows: &[LogRow], follow: bool) {
    use extensions::log::LineKind;
    use plugin_host::LogLevel;
    let p = theme::palette(ui);
    let (warn, err) = (p.warn(), p.danger());
    let row_h = 20.0;
    egui::Frame::new().fill(p.bg).inner_margin(egui::Margin::symmetric(4, 2)).show(ui, |ui| {
        if rows.is_empty() {
            ui.label(RichText::new("(no log entries)").monospace().small().color(p.faint));
            return;
        }
        egui::ScrollArea::both()
            .id_salt("ext-log-scroll")
            .stick_to_bottom(follow)
            .auto_shrink([false, false])
            .show_rows(ui, row_h, rows.len(), |ui, range| {
                let mono = FontId::monospace(12.0);
                for row in &rows[range] {
                    let min_row_w = 276.0 + (row.text.len() as f32 * 7.4).clamp(240.0, 1200.0);
                    let (rect, resp) =
                        ui.allocate_exact_size(vec2(ui.available_width().max(min_row_w), row_h), egui::Sense::hover());
                    let is_err = matches!(row.kind, LineKind::Log(LogLevel::Error));
                    if is_err {
                        ui.painter().rect_filled(rect, CornerRadius::ZERO, err.gamma_multiply(0.14));
                    }
                    let (tag, tag_color) = tag_and_color(row.kind, p, warn, err);
                    let msg_color = if is_err {
                        err
                    } else if matches!(row.kind, LineKind::Call) {
                        p.dim
                    } else {
                        p.fg
                    };
                    let y = rect.center().y;
                    let painter = ui.painter();
                    let ts = extensions::log::format_time(row.at_ms);
                    painter.text(egui::pos2(rect.left() + 8.0, y), Align2::LEFT_CENTER, ts, mono.clone(), p.faint);
                    painter.text(egui::pos2(rect.left() + 98.0, y), Align2::LEFT_CENTER, tag, mono.clone(), tag_color);
                    // Clip extension name to 120px column so it never overlaps the message column.
                    let ext_clip = egui::Rect::from_min_max(
                        egui::pos2(rect.left() + 146.0, rect.top()),
                        egui::pos2((rect.left() + 266.0).min(rect.right()), rect.bottom()),
                    );
                    ui.painter_at(ext_clip).text(
                        egui::pos2(ext_clip.left(), y),
                        Align2::LEFT_CENTER,
                        &row.ext_name,
                        mono.clone(),
                        p.dim,
                    );
                    let msg_clip = egui::Rect::from_min_max(
                        egui::pos2((rect.left() + 276.0).min(rect.right()), rect.top()),
                        rect.max,
                    );
                    ui.painter_at(msg_clip).text(
                        egui::pos2(msg_clip.left(), y),
                        Align2::LEFT_CENTER,
                        &row.text,
                        mono.clone(),
                        msg_color,
                    );
                    resp.on_hover_text(&row.text);
                }
            });
    });
}

#[cfg(test)]
mod tests {
    #[cfg(feature = "plugins")]
    use super::*;
    #[cfg(feature = "plugins")]
    use extensions::log::LineKind;
    #[cfg(feature = "plugins")]
    use plugin_host::LogLevel;

    #[cfg(feature = "plugins")]
    #[test]
    fn bounded_selection_matches_full_stable_sort_after_unicode_search() {
        let mut recent = RecentRows::default();
        let mut reference = Vec::new();
        for ring in 0..32 {
            let name = std::sync::Arc::from(format!("extension {ring}"));
            for index in 0..100 {
                let at_ms = (ring * 3 + index) % 17;
                let text = if index % 3 == 0 { format!("Ä {ring}/{index}") } else { "other".into() };
                let line = extensions::LogLine { at_ms, kind: LineKind::Host, text };
                recent.push(&line, &name, "ä");
                assert!(recent.rows.len() <= MAX_RENDERED_ROWS);
                if line.text.to_lowercase().contains('ä') {
                    reference.push((at_ms, line.text));
                }
            }
        }
        reference.sort_by_key(|row| row.0);
        let actual: Vec<_> = recent.rows.into_values().map(|row| (row.at_ms, row.text)).collect();
        assert_eq!(actual, reference[reference.len() - MAX_RENDERED_ROWS..]);
    }

    #[cfg(feature = "plugins")]
    #[test]
    fn level_filter_matches_each_kind_independently() {
        let mut f = LevelFilter { error: false, warn: false, info: false, call: false, host: false };
        assert!(!keep_level(LineKind::Log(LogLevel::Error), f));
        assert!(!keep_level(LineKind::Log(LogLevel::Warn), f));
        assert!(!keep_level(LineKind::Log(LogLevel::Info), f));
        assert!(!keep_level(LineKind::Call, f));
        assert!(!keep_level(LineKind::Host, f));

        f.error = true;
        assert!(keep_level(LineKind::Log(LogLevel::Error), f));
        assert!(!keep_level(LineKind::Log(LogLevel::Warn), f));
        f.warn = true;
        f.info = true;
        f.call = true;
        f.host = true;
        assert!(keep_level(LineKind::Log(LogLevel::Warn), f));
        assert!(keep_level(LineKind::Log(LogLevel::Info), f));
        assert!(keep_level(LineKind::Call, f));
        assert!(keep_level(LineKind::Host, f));
    }

    #[cfg(feature = "plugins")]
    #[test]
    fn follow_end_defaults_on_and_rows_render_in_dark_and_light() {
        let _serial = perfkit::serial();
        let state = ExtLogState::default();
        assert!(state.follow);
        let sample = vec![
            LogRow {
                at_ms: 33_242_118,
                kind: LineKind::Host,
                ext_name: "Task Lists".into(),
                text: "loaded 1.0.0".into(),
            },
            LogRow {
                at_ms: 33_245_402,
                kind: LineKind::Call,
                ext_name: "Task Lists".into(),
                text: "format todo: 0.4 ms".into(),
            },
            LogRow {
                at_ms: 33_249_772,
                kind: LineKind::Log(LogLevel::Warn),
                ext_name: "Task Lists".into(),
                text: "line 14: outside heading".into(),
            },
            LogRow {
                at_ms: 33_331_090,
                kind: LineKind::Log(LogLevel::Error),
                ext_name: "INI pilot".into(),
                text: "out of fuel; disabled".into(),
            },
        ];
        for (dark, name) in [(true, "ext-log-dark"), (false, "ext-log-light")] {
            let ctx = egui::Context::default();
            let settings = app_io::Settings { dark_mode: dark, ..Default::default() };
            theme::apply(&ctx, &settings);
            let size = vec2(900.0, 260.0);
            #[cfg(feature = "dev-tools")]
            let mut renderer = softrender::EguiSoftwareRender::new(softrender::ColorFieldOrder::Rgba);
            for step in 0..3 {
                let input = egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
                    focused: true,
                    time: Some(step as f64 * 0.25),
                    ..Default::default()
                };
                let mut out = ctx.run_ui(input, |ui| {
                    egui::CentralPanel::default().show(ui, |ui| draw_rows(ui, &sample, state.follow));
                });
                #[cfg(feature = "dev-tools")]
                {
                    let (w, h) = (size.x as usize, size.y as usize);
                    let mut pixels = vec![[0u8; 4]; w * h];
                    let prims = ctx.tessellate(std::mem::take(&mut out.shapes), out.pixels_per_point);
                    let mut buffer = softrender::BufferMutRef::new(&mut pixels, w, h);
                    renderer.render(&mut buffer, &prims, &out.textures_delta, out.pixels_per_point);
                    if step == 2 {
                        if let Some(dir) = std::env::var_os("DRIN_TEST_PNG") {
                            let path = std::path::Path::new(&dir).join(format!("{name}.png"));
                            let file = std::fs::File::create(path).unwrap();
                            let mut enc = png::Encoder::new(std::io::BufWriter::new(file), w as u32, h as u32);
                            enc.set_color(png::ColorType::Rgba);
                            enc.set_depth(png::BitDepth::Eight);
                            let data: Vec<u8> = pixels.iter().flatten().copied().collect();
                            enc.write_header().unwrap().write_image_data(&data).unwrap();
                        }
                    }
                }
                #[cfg(not(feature = "dev-tools"))]
                let _ = name;
                out.textures_delta.clear();
            }
        }
    }

    #[cfg(feature = "plugins")]
    #[test]
    fn ext_log_caches_rows_across_unchanged_frames_and_invalidates_on_version_or_filter() {
        struct ClearRuntime;
        impl Drop for ClearRuntime {
            fn drop(&mut self) {
                crate::ext::set_runtime(None);
            }
        }
        let _serial = perfkit::serial();
        let _clear = ClearRuntime;
        let dir = tempfile::tempdir().unwrap();
        let rt = extensions::Runtime::start(extensions::StartOptions {
            root: Some(dir.path().to_owned()),
            ..Default::default()
        });
        let manifest = plugin_host::testkit::manifest("acme.logtest", "1.0.0");
        let script = plugin_host::testkit::Script::new()
            .reply(plugin_host::testkit::KIND_COMMAND, plugin_host::testkit::Reply::ok(r#"{"action":"none"}"#));
        let bytes = plugin_host::package::build(&script.wasm(), manifest.as_bytes()).unwrap();
        let info = extensions::inspect_bytes(bytes, &[], &extensions::policy::PolicyState::Absent).unwrap();
        rt.install(&info, false).unwrap();
        let handle = rt.commands()[0].handle;
        let _ = rt.run_command(handle, "");
        crate::ext::set_runtime(Some(rt.clone()));

        let ctx = egui::Context::default();
        let mut state = ExtLogState { open: true, ..Default::default() };
        let frame = |state: &mut ExtLogState| {
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(800.0, 260.0))),
                    ..Default::default()
                },
                |ui| {
                    egui::CentralPanel::default().show(ui, |ui| {
                        let _ = show(ui, state);
                    });
                },
            );
            out.textures_delta.clear();
        };

        frame(&mut state);
        let first_key = state.cache.as_ref().expect("cache populated").key.clone();
        let first_rows = state.cache.as_ref().unwrap().rows.len();
        assert!(first_rows > 0);

        // Mutating sentinel in cached rows proves unchanged frames reuse the cache without rebuilding.
        state.cache.as_mut().unwrap().rows.clear();
        frame(&mut state);
        assert!(state.cache.as_ref().unwrap().rows.is_empty(), "unchanged frame must reuse cached rows");
        assert_eq!(state.cache.as_ref().unwrap().key, first_key);

        // Changing a filter invalidates the cache and rebuilds.
        state.levels.host = false;
        frame(&mut state);
        assert_ne!(state.cache.as_ref().unwrap().key, first_key);

        // Clearing runtime log bumps log_version() and invalidates the cache.
        let before_clear = state.cache.as_ref().unwrap().key.0;
        rt.clear_log(None);
        frame(&mut state);
        let after_clear = state.cache.as_ref().unwrap().key.0;
        assert!(after_clear > before_clear);
        assert!(state.cache.as_ref().unwrap().rows.is_empty());
    }
}
