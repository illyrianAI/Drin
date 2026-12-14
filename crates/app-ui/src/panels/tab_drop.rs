//! Per-window tab-strip hit testing; all coordinates are local egui points.
#[derive(Clone)]
pub(crate) struct Zone {
    pub rect: egui::Rect,
    pub tabs: Vec<(u64, egui::Rect)>,
}

fn id() -> egui::Id {
    egui::Id::unique("drin-tab-drop-zone")
}

pub(crate) fn store(ctx: &egui::Context, zone: Zone) {
    if egui::DragAndDrop::payload::<u64>(ctx).is_some() {
        ctx.set_cursor_icon(egui::CursorIcon::Grabbing);
        if let Some(pos) = ctx.pointer_hover_pos().filter(|p| zone.rect.contains(*p)) {
            let rtl = crate::i18n::is_rtl();
            let x = if rtl {
                zone.tabs
                    .iter()
                    .find(|(_, r)| r.center().x < pos.x)
                    .map(|(_, r)| r.right())
                    .or_else(|| zone.tabs.last().map(|(_, r)| r.left()))
                    .unwrap_or(zone.rect.right())
            } else {
                zone.tabs
                    .iter()
                    .find(|(_, r)| r.center().x > pos.x)
                    .map(|(_, r)| r.left())
                    .or_else(|| zone.tabs.last().map(|(_, r)| r.right()))
                    .unwrap_or(zone.rect.left())
            };
            let color = ctx.global_style().visuals.selection.stroke.color;
            let painter = ctx.layer_painter(egui::LayerId::new(egui::Order::Foreground, id()));
            painter.line_segment(
                [egui::pos2(x, zone.rect.top() + 2.0), egui::pos2(x, zone.rect.bottom() - 2.0)],
                egui::Stroke::new(2.0, color),
            );
        }
    }
    ctx.data_mut(|d| d.insert_temp(id(), zone));
}

pub(crate) fn before(ctx: &egui::Context, pos: egui::Pos2) -> Option<Option<u64>> {
    let zone = ctx.data(|d| d.get_temp::<Zone>(id()))?;
    if !zone.rect.contains(pos) {
        return None;
    }
    let rtl = crate::i18n::is_rtl();
    Some(
        zone.tabs
            .iter()
            .find(|(_, rect)| if rtl { rect.center().x < pos.x } else { rect.center().x > pos.x })
            .map(|(uid, _)| *uid),
    )
}

#[cfg(test)]
pub(crate) fn strip_top(ctx: &egui::Context) -> Option<f32> {
    ctx.data(|d| d.get_temp::<Zone>(id())).map(|z| z.rect.top())
}

pub(crate) fn tab_rect(ctx: &egui::Context, uid: u64) -> Option<egui::Rect> {
    let zone = ctx.data(|d| d.get_temp::<Zone>(id()))?;
    zone.tabs.iter().find(|(id, _)| *id == uid).map(|(_, rect)| rect.intersect(zone.rect)).filter(|r| r.is_positive())
}
