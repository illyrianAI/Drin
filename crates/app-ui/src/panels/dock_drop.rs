//! Per-window drag-and-drop docking for workbench views (Primary, Secondary, Bottom, and 32 px edge hot-zones).
//! Pure geometry hit-testing + static foreground overlay using only `Palette` tokens (zero animations).

use crate::theme::Palette;
use app_io::settings::DockSlot;
use egui::{pos2, vec2, Align2, CornerRadius, CursorIcon, FontId, Id, LayerId, Order, Pos2, Rect, Stroke, StrokeKind};
use std::borrow::Cow;

/// Width/height (in egui points) of window-edge hot-zones for dragging into collapsed/closed docks.
pub(crate) const EDGE_ZONE_PX: f32 = 32.0;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ViewDragPayload {
    pub view_id: Cow<'static, str>,
    pub source: DockSlot,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DockAxis {
    Horizontal,
    Vertical,
}

#[derive(Debug, Clone)]
pub(crate) struct DockZone {
    pub slot: DockSlot,
    pub rect: Rect,
    pub strip_rect: Option<Rect>,
    pub axis: DockAxis,
    pub items: Vec<(Cow<'static, str>, Rect)>,
    pub is_edge: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct DockDropTarget {
    pub slot: DockSlot,
    pub insert_index: Option<usize>,
    pub highlight_rect: Rect,
    pub insertion_bar: Option<[Pos2; 2]>,
}

#[derive(Clone, Default)]
struct FrameZones {
    zones: Vec<DockZone>,
}

fn zones_id() -> Id {
    Id::unique("drin-dock-drop-zones")
}

fn overlay_id() -> Id {
    Id::unique("drin-dock-drop-overlay")
}

/// Clears per-frame dock drop zones at the start of `draw_panels`.
pub(crate) fn clear_zones(ctx: &egui::Context) {
    ctx.data_mut(|d| d.insert_temp(zones_id(), FrameZones::default()));
}

/// Registers a dock or edge drop zone for the current frame.
pub(crate) fn register_zone(ctx: &egui::Context, zone: DockZone) {
    if !zone.rect.is_positive() {
        return;
    }
    ctx.data_mut(|d| {
        let mut frame = d.get_temp::<FrameZones>(zones_id()).unwrap_or_default();
        frame.zones.push(zone);
        d.insert_temp(zones_id(), frame);
    });
}

/// Starts a workbench view drag when `resp.drag_started()`.
pub(crate) fn start_drag(ui: &egui::Ui, resp: &egui::Response, view_id: Cow<'static, str>, source: DockSlot) {
    if resp.drag_started() {
        egui::DragAndDrop::set_payload(ui.ctx(), ViewDragPayload { view_id, source });
    }
}

/// Returns whether a workbench view drag is currently active.
pub(crate) fn is_dragging(ctx: &egui::Context) -> bool {
    egui::DragAndDrop::payload::<ViewDragPayload>(ctx).is_some()
}

/// Resolves the drop target for `pos` against registered dock zones.
/// Prefers explicit dock strips (for reordering), then dock bodies, then 32 px window-edge hot-zones.
pub(crate) fn hit_test(zones: &[DockZone], pos: Pos2, rtl: bool) -> Option<DockDropTarget> {
    // 1. Check non-edge strips first for precise reorder insertion.
    for zone in zones.iter().filter(|z| !z.is_edge) {
        if let Some(strip) = zone.strip_rect {
            if strip.contains(pos) {
                let (index, bar) = insertion_in_strip(strip, zone.axis, &zone.items, pos, rtl);
                return Some(DockDropTarget {
                    slot: zone.slot,
                    insert_index: Some(index),
                    highlight_rect: zone.rect,
                    insertion_bar: Some(bar),
                });
            }
        }
    }
    // 2. Check non-edge dock bodies.
    for zone in zones.iter().filter(|z| !z.is_edge) {
        if zone.rect.contains(pos) {
            return Some(DockDropTarget {
                slot: zone.slot,
                insert_index: None,
                highlight_rect: zone.rect,
                insertion_bar: None,
            });
        }
    }
    // 3. Check 32 px window-edge hot-zones for collapsed/closed docks.
    for zone in zones.iter().filter(|z| z.is_edge) {
        if zone.rect.contains(pos) {
            return Some(DockDropTarget {
                slot: zone.slot,
                insert_index: None,
                highlight_rect: zone.rect,
                insertion_bar: None,
            });
        }
    }
    None
}

fn insertion_in_strip(
    strip: Rect,
    axis: DockAxis,
    items: &[(Cow<'static, str>, Rect)],
    pos: Pos2,
    rtl: bool,
) -> (usize, [Pos2; 2]) {
    match axis {
        DockAxis::Horizontal => {
            if rtl {
                if let Some((idx, (_, r))) = items.iter().enumerate().find(|(_, (_, r))| r.center().x < pos.x) {
                    let x = r.right();
                    return (idx, [pos2(x, strip.top() + 2.0), pos2(x, strip.bottom() - 2.0)]);
                }
                let x = items.last().map_or(strip.right(), |(_, r)| r.left());
                (items.len(), [pos2(x, strip.top() + 2.0), pos2(x, strip.bottom() - 2.0)])
            } else {
                if let Some((idx, (_, r))) = items.iter().enumerate().find(|(_, (_, r))| r.center().x > pos.x) {
                    let x = r.left();
                    return (idx, [pos2(x, strip.top() + 2.0), pos2(x, strip.bottom() - 2.0)]);
                }
                let x = items.last().map_or(strip.left(), |(_, r)| r.right());
                (items.len(), [pos2(x, strip.top() + 2.0), pos2(x, strip.bottom() - 2.0)])
            }
        }
        DockAxis::Vertical => {
            if let Some((idx, (_, r))) = items.iter().enumerate().find(|(_, (_, r))| r.center().y > pos.y) {
                let y = r.top();
                return (idx, [pos2(strip.left() + 4.0, y), pos2(strip.right() - 4.0, y)]);
            }
            let y = items.last().map_or(strip.top(), |(_, r)| r.bottom());
            (items.len(), [pos2(strip.left() + 4.0, y), pos2(strip.right() - 4.0, y)])
        }
    }
}

fn view_display_label(view_id: &str) -> Cow<'static, str> {
    if let Some((_, label)) = super::side::ALL_DOCK_VIEWS.iter().find(|(id, _)| *id == view_id) {
        return Cow::Borrowed(*label);
    }
    #[cfg(feature = "plugins")]
    if let Some(rest) = view_id.strip_prefix("ext:") {
        if let Some(v) = crate::ext::views().iter().find(|v| format!("{}/{}", v.ext_id, v.view_id) == rest) {
            return Cow::Owned(v.title.clone());
        }
    }
    Cow::Owned(view_id.to_owned())
}

/// Paints the static foreground dock-drop overlay and returns `Some((payload, target))` on pointer release.
/// Pressing `Esc` cancels the active drag cleanly.
pub(crate) fn finish_frame(ctx: &egui::Context, p: Palette) -> Option<(ViewDragPayload, DockDropTarget)> {
    let payload = egui::DragAndDrop::payload::<ViewDragPayload>(ctx)?;
    let payload = (*payload).clone();
    if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
        egui::DragAndDrop::clear_payload(ctx);
        return None;
    }
    ctx.set_cursor_icon(CursorIcon::Grabbing);
    let zones = ctx.data(|d| d.get_temp::<FrameZones>(zones_id())).unwrap_or_default().zones;
    let pos = ctx.pointer_hover_pos().or_else(|| ctx.input(|i| i.pointer.interact_pos()));
    let target = pos.and_then(|pt| hit_test(&zones, pt, crate::i18n::is_rtl()));

    let painter = ctx.layer_painter(LayerId::new(Order::Foreground, overlay_id()));
    if let Some(hit) = target {
        painter.rect_filled(hit.highlight_rect, CornerRadius::ZERO, p.accent.gamma_multiply(0.12));
        painter.rect_stroke(hit.highlight_rect, CornerRadius::ZERO, Stroke::new(1.0, p.accent), StrokeKind::Inside);
        if let Some(bar) = hit.insertion_bar {
            painter.line_segment(bar, Stroke::new(2.0, p.accent));
        }
    }
    if let Some(pt) = pos {
        let label = view_display_label(&payload.view_id);
        let font = FontId::proportional(11.5);
        let text_w = ctx.fonts_mut(|f| f.layout_no_wrap(label.as_ref().to_owned(), font.clone(), p.fg).size().x);
        let chip = Rect::from_min_size(pt + vec2(12.0, 12.0), vec2((text_w + 16.0).max(56.0), 22.0));
        painter.rect_filled(chip, CornerRadius::same(3), p.surface);
        painter.rect_stroke(chip, CornerRadius::same(3), Stroke::new(1.0, p.accent), StrokeKind::Inside);
        painter.text(chip.center(), Align2::CENTER_CENTER, label, font, p.fg);
    }

    if ctx.input(|i| i.pointer.primary_released()) {
        egui::DragAndDrop::take_payload::<ViewDragPayload>(ctx);
        return target.map(|hit| (payload, hit));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn horizontal_strip_hit_test_computes_ltr_and_rtl_insertion_indices() {
        let strip = Rect::from_min_size(pos2(0.0, 0.0), vec2(200.0, 28.0));
        let body = Rect::from_min_size(pos2(0.0, 0.0), vec2(200.0, 180.0));
        let zone = DockZone {
            slot: DockSlot::Bottom,
            rect: body,
            strip_rect: Some(strip),
            axis: DockAxis::Horizontal,
            items: vec![
                (Cow::Borrowed("problems"), Rect::from_min_size(pos2(0.0, 0.0), vec2(70.0, 28.0))),
                (Cow::Borrowed("output"), Rect::from_min_size(pos2(74.0, 0.0), vec2(60.0, 28.0))),
            ],
            is_edge: false,
        };
        let left_hit = hit_test(std::slice::from_ref(&zone), pos2(10.0, 14.0), false).unwrap();
        assert_eq!(left_hit.slot, DockSlot::Bottom);
        assert_eq!(left_hit.insert_index, Some(0));
        assert!(left_hit.insertion_bar.is_some());

        let mid_hit = hit_test(std::slice::from_ref(&zone), pos2(80.0, 14.0), false).unwrap();
        assert_eq!(mid_hit.insert_index, Some(1));

        let end_hit = hit_test(std::slice::from_ref(&zone), pos2(180.0, 14.0), false).unwrap();
        assert_eq!(end_hit.insert_index, Some(2));

        let rtl_zone = DockZone {
            items: vec![
                (Cow::Borrowed("problems"), Rect::from_min_size(pos2(130.0, 0.0), vec2(70.0, 28.0))),
                (Cow::Borrowed("output"), Rect::from_min_size(pos2(66.0, 0.0), vec2(60.0, 28.0))),
            ],
            ..zone
        };
        let rtl_first = hit_test(&[rtl_zone], pos2(190.0, 14.0), true).unwrap();
        assert_eq!(rtl_first.insert_index, Some(0));
    }

    #[test]
    fn vertical_rail_and_edge_hot_zones_resolve_with_priority() {
        let rail_rect = Rect::from_min_size(pos2(0.0, 30.0), vec2(44.0, 200.0));
        let rail = DockZone {
            slot: DockSlot::Primary,
            rect: rail_rect,
            strip_rect: Some(rail_rect),
            axis: DockAxis::Vertical,
            items: vec![
                (Cow::Borrowed("files"), Rect::from_min_size(pos2(0.0, 34.0), vec2(44.0, 40.0))),
                (Cow::Borrowed("search"), Rect::from_min_size(pos2(0.0, 74.0), vec2(44.0, 40.0))),
            ],
            is_edge: false,
        };
        let right_edge = DockZone {
            slot: DockSlot::Secondary,
            rect: Rect::from_min_size(pos2(768.0, 30.0), vec2(EDGE_ZONE_PX, 500.0)),
            strip_rect: None,
            axis: DockAxis::Horizontal,
            items: Vec::new(),
            is_edge: true,
        };
        let zones = vec![rail, right_edge];

        let rail_hit = hit_test(&zones, pos2(20.0, 80.0), false).unwrap();
        assert_eq!(rail_hit.slot, DockSlot::Primary);
        assert_eq!(rail_hit.insert_index, Some(1));
        assert!(rail_hit.insertion_bar.is_some());

        let edge_hit = hit_test(&zones, pos2(790.0, 200.0), false).unwrap();
        assert_eq!(edge_hit.slot, DockSlot::Secondary);
        assert_eq!(edge_hit.insert_index, None);
        assert!(edge_hit.insertion_bar.is_none());

        assert!(hit_test(&zones, pos2(400.0, 300.0), false).is_none());
    }
}
