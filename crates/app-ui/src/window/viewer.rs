//! Paged read-only inspection. No Document, undo history, mapping or full-file allocation is created.
use super::EditorWindow;
use crate::i18n::tr;
use app_io::{
    files::{self, FilePage, PAGE_BYTES},
    FileStamp, IoResult,
};
use std::{
    fmt::Write,
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

static PAGE_BUSY: AtomicBool = AtomicBool::new(false);
struct PageLease;
impl PageLease {
    fn acquire() -> Option<Self> {
        PAGE_BUSY.compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire).ok().map(|_| Self)
    }
}
impl Drop for PageLease {
    fn drop(&mut self) {
        PAGE_BUSY.store(false, Ordering::Release);
    }
}

pub(super) struct Viewer {
    path: PathBuf,
    page: Option<FilePage>,
    receive: Option<mpsc::Receiver<IoResult<Option<FilePage>>>>,
    follow: bool,
    tail_stamp: Option<FileStamp>,
    tail_loading: bool,
    next_follow: Instant,
    offset: String,
    hex: bool,
    display: String,
    error: Option<String>,
}

impl Viewer {
    fn new(path: PathBuf) -> Self {
        Self {
            path,
            page: None,
            receive: None,
            follow: false,
            tail_stamp: None,
            tail_loading: false,
            next_follow: Instant::now(),
            offset: "0".into(),
            hex: false,
            display: String::new(),
            error: None,
        }
    }

    fn request(&mut self, offset: u64, refresh: bool, ctx: &egui::Context) {
        self.request_read(offset, refresh, false, ctx);
    }

    fn request_read(&mut self, offset: u64, refresh: bool, tail: bool, ctx: &egui::Context) {
        if self.receive.is_some() {
            return;
        }
        let Some(lease) = PageLease::acquire() else {
            self.error = Some(tr("viewer.busy", "Another page is loading; press Refresh to retry.").into_owned());
            return;
        };
        let path = self.path.clone();
        let expected = if refresh { None } else { self.page.as_ref().map(|p| p.stamp) };
        let tail_stamp = self.tail_stamp;
        let ctx = ctx.clone();
        let (send, receive) = mpsc::sync_channel(1);
        match std::thread::Builder::new().name("drin-page".into()).spawn(move || {
            let result = if tail {
                files::read_tail_if_changed(&path, tail_stamp)
            } else {
                files::read_page(&path, offset, expected).map(Some)
            };
            drop(lease);
            let _ = send.send(result);
            ctx.request_repaint();
        }) {
            Ok(_) => {
                self.receive = Some(receive);
                self.tail_loading = tail;
                self.error = None;
            }
            Err(error) => self.error = Some(error.to_string()),
        }
    }

    fn poll(&mut self) {
        let Some(rx) = &self.receive else { return };
        let result = match rx.try_recv() {
            Ok(result) => result.map_err(|e| e.to_string()),
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => {
                Err(tr("viewer.reader_stopped", "Page reader stopped").into_owned())
            }
        };
        self.receive = None;
        match result {
            Ok(Some(page)) => {
                if self.tail_loading {
                    self.tail_stamp = Some(page.stamp);
                }
                self.offset = page.offset.to_string();
                self.page = Some(page);
                self.render();
            }
            Ok(None) => {}
            Err(error) => self.error = Some(error),
        }
    }

    fn tick_follow(&mut self, ctx: &egui::Context) {
        if !self.follow || self.receive.is_some() {
            return;
        }
        let now = Instant::now();
        let period = if ctx.input(|i| i.focused) { Duration::from_secs(1) } else { Duration::from_secs(4) };
        if now >= self.next_follow {
            self.next_follow = now + period;
            self.request_read(0, false, true, ctx);
        }
        ctx.request_repaint_after(self.next_follow.saturating_duration_since(now));
    }

    fn render(&mut self) {
        self.display.clear();
        let Some(page) = &self.page else { return };
        if self.hex {
            let _ = writeln!(self.display, "offset    00 01 02 03 04 05 06 07  08 09 0a 0b 0c 0d 0e 0f  text");
            for (line, bytes) in page.bytes.chunks(16).enumerate() {
                let _ = write!(self.display, "{:08x}  ", page.offset + line as u64 * 16);
                for i in 0..16 {
                    if i == 8 {
                        self.display.push(' ');
                    }
                    if let Some(byte) = bytes.get(i) {
                        let _ = write!(self.display, "{byte:02x} ");
                    } else {
                        self.display.push_str("   ");
                    }
                }
                self.display.push(' ');
                for &b in bytes {
                    let ch = if (0x20..=0x7e).contains(&b) { b as char } else { '.' };
                    self.display.push(ch);
                }
                self.display.push('\n');
            }
        } else {
            self.display.push_str(&String::from_utf8_lossy(&page.bytes));
        }
    }
}

impl EditorWindow {
    pub(super) fn open_viewer(&mut self, path: PathBuf) {
        let Some(ctx) = &self.open_jobs.context else { return };
        if self.viewer.is_some() {
            self.toast(tr("viewer.close_first", "Close the current read-only viewer first."));
            return;
        }
        let mut viewer = Viewer::new(path);
        viewer.request(0, true, ctx);
        self.viewer = Some(viewer);
        self.page = Some(super::Page::Viewer);
    }

    #[cfg(test)]
    pub(crate) fn viewer_request_page_for_test(&mut self, offset: u64, ctx: &egui::Context) {
        if let Some(viewer) = &mut self.viewer {
            viewer.request(offset, false, ctx);
        }
    }

    #[cfg(test)]
    pub(crate) fn viewer_state_for_test(&self) -> Option<(bool, Option<u64>, &str)> {
        self.viewer.as_ref().map(|v| (v.receive.is_some(), v.page.as_ref().map(|p| p.offset), v.display.as_str()))
    }

    /// Receives pages and follows the end of a growing file; runs every frame so a background viewer keeps up.
    pub(super) fn tick_viewer(&mut self, ctx: &egui::Context) {
        if let Some(viewer) = &mut self.viewer {
            viewer.poll();
            if self.page == Some(super::Page::Viewer) {
                viewer.tick_follow(ctx);
            }
        }
    }

    /// Whether the viewer is the page shown in the editor area.
    pub(super) fn viewer_showing(&self) -> bool {
        self.viewer.is_some() && self.page == Some(super::Page::Viewer)
    }

    /// Draws the viewer as the page of its tab. Returns true when it was closed.
    pub(super) fn draw_viewer_page(&mut self, ui: &mut egui::Ui) -> bool {
        let ctx = ui.ctx().clone();
        let ctx = &ctx;
        let Some(viewer) = &mut self.viewer else { return false };
        let mut close = false;
        let p = crate::theme::palette(ui);
        egui::Frame::new().inner_margin(egui::Margin::same(12)).show(ui, |ui| {
            let offset = viewer.page.as_ref().map_or(0, |pg| pg.offset);
            let total = viewer.page.as_ref().map_or(0, |pg| pg.stamp.len);
            let loaded = viewer.page.is_some();
            // One toolbar row: the badge, paging, go to, display options and refresh.
            ui.horizontal_wrapped(|ui| {
                egui::Frame::new()
                    .fill(p.accent_text.gamma_multiply(0.15))
                    .corner_radius(3)
                    .inner_margin(egui::Margin::symmetric(8, 2))
                    .show(ui, |ui| {
                        ui.label(egui::RichText::new(tr("viewer.read_only", "Read-only")).strong().color(p.accent_text))
                    });
                ui.label(egui::RichText::new(viewer.path.display().to_string()).monospace().small().color(p.dim));
            });
            ui.horizontal_wrapped(|ui| {
                ui.add_enabled_ui(viewer.receive.is_none() && !viewer.follow, |ui| {
                    if ui.add_enabled(loaded && offset > 0, egui::Button::new(tr("viewer.previous", "Previous"))).clicked()
                    {
                        viewer.request(offset.saturating_sub(PAGE_BYTES as u64), false, ctx);
                    }
                    let more = loaded && offset.saturating_add(PAGE_BYTES as u64) < total;
                    if ui.add_enabled(more, egui::Button::new(tr("viewer.next", "Next"))).clicked() {
                        viewer.request(offset.saturating_add(PAGE_BYTES as u64), false, ctx);
                    }
                    if ui.add_enabled(loaded, egui::Button::new(tr("viewer.end", "End"))).clicked() {
                        viewer.request(total.saturating_sub(1), false, ctx);
                    }
                    ui.label(tr("viewer.go_to_byte", "Go to byte"));
                    let offset_resp = ui.add(
                        egui::TextEdit::singleline(&mut viewer.offset).desired_width(110.0).char_limit(20),
                    );
                    let enter_submitted = offset_resp.lost_focus()
                        && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Enter));
                    if enter_submitted || ui.button(tr("viewer.go", "Go")).clicked() {
                        match viewer.offset.trim().parse() {
                            Ok(at) => viewer.request(at, false, ctx),
                            Err(_) => {
                                viewer.error =
                                    Some(tr("viewer.invalid_offset", "Enter a nonnegative byte offset").into_owned());
                            }
                        }
                    }
                    if ui.button(tr("viewer.refresh", "Refresh")).clicked() {
                        viewer.request(offset, true, ctx);
                    }
                });
                ui.separator();
                if ui.toggle_value(&mut viewer.hex, tr("viewer.hex_bytes", "Hex bytes")).changed() {
                    viewer.render();
                }
                if ui.toggle_value(&mut viewer.follow, tr("viewer.follow_end", "Follow end (live log)")).changed() {
                    viewer.tail_stamp = None;
                    viewer.next_follow = Instant::now();
                    ctx.request_repaint();
                }
            });
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    egui::RichText::new(tr(
                        "viewer.help",
                        "No edits are written. Pages are 8 KiB; byte offsets are zero-based.",
                    ))
                    .small()
                    .color(p.dim),
                );
                if let Some(page) = &viewer.page {
                    let range_text = tr("viewer.byte_range", "Bytes {start}–{end} of {total} (end exclusive)")
                        .replace("{start}", &page.offset.to_string())
                        .replace("{end}", &(page.offset + page.bytes.len() as u64).to_string())
                        .replace("{total}", &total.to_string());
                    ui.label(egui::RichText::new(range_text).small().monospace().color(p.dim));
                }
                if viewer.receive.is_some() {
                    ui.label(egui::RichText::new(tr("viewer.reading_page", "Reading page…")).small().color(p.dim));
                }
                if !viewer.hex {
                    ui.label(
                        egui::RichText::new(tr("viewer.utf8_note", "UTF-8 display only; invalid bytes and split code points display as \u{FFFD}. Use hex for exact bytes."))
                            .small()
                            .color(p.faint),
                    );
                }
            });
            if let Some(error) = &viewer.error {
                ui.label(egui::RichText::new(error).color(ui.visuals().error_fg_color));
            }
            egui::Frame::new().stroke(egui::Stroke::new(1.0, p.line)).corner_radius(3).inner_margin(egui::Margin::same(8)).show(
                ui,
                |ui| {
                    ui.set_width(ui.available_width());
                    egui::ScrollArea::both()
                        .stick_to_bottom(viewer.follow)
                        .max_height((ui.available_height() - 48.0).max(80.0))
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            ui.add(
                                egui::Label::new(egui::RichText::new(&viewer.display).monospace())
                                    .selectable(true)
                                    .extend(),
                            );
                        });
                },
            );
            ui.with_layout(crate::i18n::opposite_horizontal(egui::Align::Center), |ui| {
                if crate::panels::modal::plain(ui, &tr("viewer.close", "Close viewer")) {
                    close = true;
                }
            });
        });
        if close {
            self.viewer = None;
            if self.page == Some(super::Page::Viewer) {
                self.page = None;
            }
            memtrim::after_work(256 * 1024);
        }
        close
    }

    /// Title of the viewer's tab.
    pub(super) fn viewer_title(&self) -> Option<String> {
        self.viewer.as_ref().map(|v| {
            v.path.file_name().map_or_else(|| v.path.display().to_string(), |n| n.to_string_lossy().into_owned())
        })
    }
}

#[cfg(test)]
#[path = "viewer_tests.rs"]
mod tests;
