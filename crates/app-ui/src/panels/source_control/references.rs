//! Branch and tag browser with filter, collapsible groups, and explicit commit targets for creation.

use crate::{i18n::tr, panels::modal, theme};
use egui::{pos2, vec2, Align2, CornerRadius, FontId, Margin, Rect, RichText, Role, Sense, Stroke, Ui, WidgetInfo};
use git_companion::{Operation, Reference, ReferenceKind, References, RepositoryKey};

const ROW_HEIGHT: f32 = 24.0;

pub(super) enum Event {
    Operation(Operation, Option<String>),
    PickWorktree { repository: RepositoryKey, branch: String, id: String },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Group {
    Local = 0,
    Remote = 1,
    Tags = 2,
}

impl Group {
    const ALL: [Self; 3] = [Self::Local, Self::Remote, Self::Tags];

    fn title(self) -> std::borrow::Cow<'static, str> {
        match self {
            Self::Local => tr("scm.refs_local", "Local"),
            Self::Remote => tr("scm.refs_remote", "Remote"),
            Self::Tags => tr("scm.refs_tags", "Tags"),
        }
    }

    fn matches(self, kind: ReferenceKind) -> bool {
        match self {
            Self::Local => kind == ReferenceKind::Branch,
            Self::Remote => kind == ReferenceKind::RemoteTracking,
            Self::Tags => kind == ReferenceKind::Tag,
        }
    }
}

enum ListRow<'a> {
    Header(Group, usize),
    Item(&'a Reference),
}

pub(super) struct Form {
    name: String,
    filter: String,
    kind: ReferenceKind,
    target: Option<(String, String)>,
    pending_delete: Option<(ReferenceKind, String, String)>,
    collapsed: [bool; 3],
}

impl Default for Form {
    fn default() -> Self {
        Self {
            name: String::new(),
            filter: String::new(),
            kind: ReferenceKind::Branch,
            target: None,
            pending_delete: None,
            collapsed: [false; 3],
        }
    }
}

impl Form {
    pub(super) fn created(&mut self) {
        self.name.clear();
    }

    pub(super) fn show(&mut self, ui: &mut Ui, refs: &References, enabled: bool) -> Option<Event> {
        let p = theme::palette(ui);
        let mut operation = self.create(ui, refs, enabled).map(|op| Event::Operation(op, None));
        if let Some(delete) = self.confirm_delete(ui, enabled) {
            operation = Some(Event::Operation(delete, None));
        }

        ui.add_space(2.0);
        ui.add(
            egui::TextEdit::singleline(&mut self.filter)
                .hint_text(tr("scm.refs_filter", "Filter branches and tags…"))
                .char_limit(240)
                .desired_width(f32::INFINITY),
        );
        ui.add_space(4.0);

        if refs.truncated {
            ui.label(
                RichText::new(tr("scm.refs_truncated", "Only the first 4096 references are shown."))
                    .small()
                    .color(p.warn()),
            );
        }
        if refs.items.is_empty() {
            ui.add_space(12.0);
            ui.vertical_centered(|ui| {
                ui.label(RichText::new(tr("scm.no_refs", "No branches or tags yet.")).color(p.dim));
            });
            return operation;
        }

        let needle = self.filter.trim().to_ascii_lowercase();
        let mut rows: Vec<ListRow<'_>> = Vec::new();
        for group in Group::ALL {
            let matching: Vec<&Reference> = refs
                .items
                .iter()
                .filter(|r| {
                    group.matches(r.kind) && (needle.is_empty() || r.name.to_ascii_lowercase().contains(&needle))
                })
                .collect();
            if matching.is_empty() {
                continue;
            }
            rows.push(ListRow::Header(group, matching.len()));
            if !self.collapsed[group as usize] {
                rows.extend(matching.into_iter().map(ListRow::Item));
            }
        }

        if rows.is_empty() {
            ui.add_space(12.0);
            ui.vertical_centered(|ui| {
                ui.label(RichText::new(tr("scm.no_matching_refs", "No matching references.")).color(p.dim));
            });
            return operation;
        }

        let mut toggle_group = None;
        egui::ScrollArea::vertical().id_salt("scm-refs").auto_shrink(false).show_rows(
            ui,
            ROW_HEIGHT,
            rows.len(),
            |ui, range| {
                ui.spacing_mut().item_spacing.y = 0.0;
                for (row_idx, row) in (range.start..).zip(&rows[range]) {
                    ui.push_id(row_idx, |ui| match *row {
                        ListRow::Header(group, count) => {
                            if group_header(ui, group, count, !self.collapsed[group as usize], p) {
                                toggle_group = Some(group as usize);
                            }
                        }
                        ListRow::Item(reference) => {
                            if let Some(ev) = self.ref_row(ui, refs, reference, enabled, p) {
                                operation = Some(ev);
                            }
                        }
                    });
                }
            },
        );
        if let Some(idx) = toggle_group {
            self.collapsed[idx] = !self.collapsed[idx];
        }
        operation
    }

    fn ref_row(
        &mut self,
        ui: &mut Ui,
        refs: &References,
        reference: &Reference,
        enabled: bool,
        p: theme::Palette,
    ) -> Option<Event> {
        let mut event = None;
        let is_head = reference.kind == ReferenceKind::Branch && Some(reference.id.as_str()) == refs.head.as_deref();
        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), ROW_HEIGHT), Sense::hover());
        let hovered = ui.rect_contains_pointer(rect);
        let painter = ui.painter_at(rect);

        if is_head {
            painter.rect_filled(rect, 3.0, if hovered { p.row_active() } else { p.accent.gamma_multiply(0.10) });
            painter.rect_filled(Rect::from_min_size(rect.min, vec2(2.0, rect.height())), 0.0, p.accent);
        } else if hovered {
            painter.rect_filled(rect, 3.0, p.row);
        }

        // Compute hover-only inline action buttons from right to left.
        let can_switch = enabled && reference.branch_name.is_some();
        let can_merge = enabled && reference.kind == ReferenceKind::Branch && !is_head;
        let can_delete = enabled && reference.name_is_exact && reference.kind != ReferenceKind::RemoteTracking;

        let mut right_edge = rect.right() - 4.0;
        let mut action_rects = Vec::new();
        if hovered {
            if can_delete {
                let lbl = tr("scm.delete_short", "Delete");
                let w = measure_chip(ui, lbl.as_ref());
                let r = Rect::from_center_size(pos2(right_edge - w * 0.5, rect.center().y), vec2(w, 18.0));
                right_edge = r.left() - 3.0;
                action_rects.push((0u8, lbl, r));
            }
            if can_merge {
                let lbl = tr("scm.merge", "Merge");
                let w = measure_chip(ui, lbl.as_ref());
                let r = Rect::from_center_size(pos2(right_edge - w * 0.5, rect.center().y), vec2(w, 18.0));
                right_edge = r.left() - 3.0;
                action_rects.push((1u8, lbl, r));
            }
            if can_switch {
                let lbl = tr("scm.switch", "Switch");
                let w = measure_chip(ui, lbl.as_ref());
                let r = Rect::from_center_size(pos2(right_edge - w * 0.5, rect.center().y), vec2(w, 18.0));
                right_edge = r.left() - 3.0;
                action_rects.push((2u8, lbl, r));
            }
        }

        // Paint leading branch/tag icon.
        let ic = pos2(rect.left() + 12.0, rect.center().y);
        let icon_color = if is_head { p.accent } else { p.dim };
        match reference.kind {
            ReferenceKind::Tag => {
                let s = Stroke::new(1.15, icon_color);
                painter.add(egui::Shape::closed_line(
                    vec![
                        ic + vec2(-4.0, -3.0),
                        ic + vec2(0.5, -3.0),
                        ic + vec2(4.0, 0.5),
                        ic + vec2(0.5, 4.0),
                        ic + vec2(-4.0, 4.0),
                    ],
                    s,
                ));
                painter.circle_filled(ic + vec2(-1.8, -0.5), 1.0, icon_color);
            }
            ReferenceKind::Branch | ReferenceKind::RemoteTracking => {
                let s = Stroke::new(1.15, icon_color);
                painter.line_segment([ic + vec2(-2.0, -4.0), ic + vec2(-2.0, 4.0)], s);
                painter.line(vec![ic + vec2(-2.0, 1.0), ic + vec2(2.5, -1.5), ic + vec2(2.5, -3.5)], s);
                painter.circle_filled(ic + vec2(-2.0, -4.0), 1.4, icon_color);
                painter.circle_filled(ic + vec2(-2.0, 4.0), 1.4, icon_color);
                painter.circle_filled(ic + vec2(2.5, -3.5), 1.4, icon_color);
            }
        }

        // Name label.
        let name_left = rect.left() + 23.0;
        let name_rect = Rect::from_min_max(rect.min, pos2(right_edge.max(name_left), rect.bottom()));
        let mut job = egui::text::LayoutJob::default();
        job.wrap.max_width = (name_rect.right() - name_left - 2.0).max(0.0);
        job.wrap.max_rows = 1;
        job.append(
            &reference.name,
            0.0,
            egui::TextFormat::simple(FontId::proportional(12.5), if is_head { p.accent_text } else { p.fg }),
        );
        let galley = painter.layout_job(job);
        ui.painter_at(name_rect).galley(pos2(name_left, rect.center().y - galley.size().y * 0.5), galley, p.fg);

        let row_resp = ui.interact(
            name_rect,
            ui.scope_id().with("ref-row"),
            if enabled { Sense::click() } else { Sense::hover() },
        );
        let kind_label = match reference.kind {
            ReferenceKind::Branch => tr("scm.branch", "Branch"),
            ReferenceKind::Tag => tr("scm.tag", "Tag"),
            ReferenceKind::RemoteTracking => tr("scm.remote_tracking", "Remote-tracking branch"),
        };
        let full_label = format!("{kind_label} · {}", reference.name);
        let row_resp = row_resp.on_hover_text(format!("{full_label}\n{}", reference.id));
        if row_resp.clicked() {
            event = Some(Event::Operation(Operation::ShowCommit { id: reference.id.clone() }, Some(full_label)));
        }
        row_resp.context_menu(|ui| {
            if ui.button(tr("scm.use_target", "Use as base")).clicked() {
                self.target = Some((reference.id.clone(), reference.name.clone()));
                ui.close();
            }
            if enabled && reference.name_is_exact && reference.kind != ReferenceKind::RemoteTracking {
                if reference.kind == ReferenceKind::Branch
                    && ui.button(tr("scm.create_worktree", "Create linked worktree")).clicked()
                {
                    event = Some(Event::PickWorktree {
                        repository: refs.repository.clone(),
                        branch: reference.name.clone(),
                        id: reference.id.clone(),
                    });
                    ui.close();
                }
                if ui.button(tr("scm.delete_reference", "Delete reference")).clicked() {
                    self.pending_delete = Some((reference.kind, reference.name.clone(), reference.id.clone()));
                    ui.close();
                }
            }
        });

        // Paint & interact hover-only inline chips.
        for (action_id, lbl, chip_rect) in action_rects {
            let resp = ui.interact(chip_rect, ui.scope_id().with(("ref-act", action_id)), Sense::click());
            let is_del = action_id == 0;
            let fill = if resp.hovered() {
                if is_del {
                    p.danger().gamma_multiply(0.20)
                } else {
                    p.chrome()
                }
            } else {
                p.surface
            };
            let border = if is_del && resp.hovered() { p.danger() } else { p.line_strong() };
            let fg = if is_del { p.danger() } else { p.fg };
            let cp = ui.painter_at(chip_rect);
            cp.rect_filled(chip_rect, CornerRadius::same(3), fill);
            cp.rect_stroke(chip_rect, CornerRadius::same(3), Stroke::new(1.0, border), egui::StrokeKind::Inside);
            cp.text(chip_rect.center(), Align2::CENTER_CENTER, lbl.as_ref(), FontId::proportional(10.5), fg);
            if resp.clicked() {
                match action_id {
                    0 => {
                        self.pending_delete = Some((reference.kind, reference.name.clone(), reference.id.clone()));
                    }
                    1 => {
                        event = Some(Event::Operation(
                            Operation::StartMerge { id: reference.id.clone() },
                            Some(reference.name.clone()),
                        ));
                    }
                    2 => {
                        if let Some(branch) = &reference.branch_name {
                            event = Some(Event::Operation(
                                Operation::SwitchBranch { branch: branch.clone(), target: reference.id.clone() },
                                None,
                            ));
                        }
                    }
                    _ => {}
                }
            }
        }

        event
    }

    fn confirm_delete(&mut self, ui: &mut Ui, enabled: bool) -> Option<Operation> {
        let (kind, name, _) = self.pending_delete.as_ref()?;
        let p = theme::palette(ui);
        let (delete, cancel) = egui::Frame::new()
            .fill(p.danger().gamma_multiply(0.10))
            .stroke(Stroke::new(1.0, p.danger()))
            .corner_radius(CornerRadius::same(3))
            .inner_margin(Margin::symmetric(8, 6))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new(match kind {
                            ReferenceKind::Branch => tr("scm.delete_branch_question", "Delete this local branch?"),
                            _ => tr("scm.delete_tag_question", "Delete this local tag?"),
                        })
                        .small()
                        .color(p.fg),
                    );
                    ui.label(RichText::new(name).monospace().strong().small().color(p.danger()));
                });
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    let delete = ui
                        .add_enabled_ui(enabled, |ui| {
                            modal::destructive(ui, &tr("scm.delete_reference", "Delete reference"))
                        })
                        .inner;
                    let cancel = modal::plain(ui, &tr("scm.delete_cancel", "Cancel"));
                    (delete, cancel)
                })
                .inner
            })
            .inner;
        ui.add_space(4.0);
        if delete {
            let (kind, name, expected) = self.pending_delete.take()?;
            return Some(Operation::DeleteReference { kind, name, expected });
        }
        if cancel {
            self.pending_delete = None;
        }
        None
    }

    fn create(&mut self, ui: &mut Ui, refs: &References, enabled: bool) -> Option<Operation> {
        let mut operation = None;
        egui::CollapsingHeader::new(tr("scm.create_ref", "Create branch or tag")).show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.selectable_value(&mut self.kind, ReferenceKind::Branch, tr("scm.branch", "Branch"));
                ui.selectable_value(&mut self.kind, ReferenceKind::Tag, tr("scm.tag", "Tag"));
            });
            ui.label(tr("scm.ref_name", "Reference name"));
            ui.add(egui::TextEdit::singleline(&mut self.name).char_limit(240).desired_width(f32::INFINITY));
            let current = tr("scm.current_commit", "Current commit");
            let label = self.target.as_ref().map_or_else(|| current.to_string(), |(_, label)| label.clone());
            ui.horizontal(|ui| {
                ui.weak(&label);
                if self.target.is_some() && ui.small_button(current.as_ref()).clicked() {
                    self.target = None;
                }
            });
            let target = self.target.as_ref().map(|(id, _)| id).or(refs.head.as_ref());
            let can_create = enabled && !self.name.trim().is_empty() && target.is_some();
            if ui.add_enabled(can_create, egui::Button::new(tr("scm.create", "Create"))).clicked() {
                if let Some(target) = target {
                    operation = Some(Operation::CreateReference {
                        kind: self.kind,
                        name: self.name.trim().to_owned(),
                        target: target.clone(),
                    });
                }
            }
        });
        operation
    }
}

fn measure_chip(ui: &Ui, label: &str) -> f32 {
    ui.painter().layout_no_wrap(label.to_owned(), FontId::proportional(10.5), ui.visuals().text_color()).size().x + 10.0
}

fn group_header(ui: &mut Ui, group: Group, count: usize, expanded: bool, p: theme::Palette) -> bool {
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), ROW_HEIGHT), Sense::click());
    let title = group.title();
    response.widget_info(|| WidgetInfo::labeled(Role::Button, true, title.as_ref()));
    let painter = ui.painter_at(rect);
    if response.hovered() {
        painter.rect_filled(rect, 3.0, p.row);
    }
    let c = pos2(rect.left() + 10.0, rect.center().y);
    let stroke = Stroke::new(1.3, p.dim);
    if expanded {
        painter.line(vec![c + vec2(-3.0, -1.5), c + vec2(0.0, 1.5), c + vec2(3.0, -1.5)], stroke);
    } else {
        painter.line(vec![c + vec2(-1.5, -3.0), c + vec2(1.5, 0.0), c + vec2(-1.5, 3.0)], stroke);
    }
    painter.text(rect.left_center() + vec2(20.0, 0.0), Align2::LEFT_CENTER, title, FontId::proportional(11.5), p.fg);

    let count_galley = painter.layout_no_wrap(count.to_string(), FontId::monospace(10.5), p.dim);
    let pill_w = (count_galley.size().x + 10.0).max(18.0);
    let pill = Rect::from_center_size(pos2(rect.right() - pill_w * 0.5 - 4.0, rect.center().y), vec2(pill_w, 16.0));
    painter.rect_filled(pill, CornerRadius::same(8), p.row);
    painter.rect_stroke(pill, CornerRadius::same(8), Stroke::new(1.0, p.line), egui::StrokeKind::Inside);
    painter.galley(pill.center() - count_galley.size() * 0.5, count_galley, p.dim);
    response.clicked()
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{epaint::Shape, Context, Event, Modifiers, PointerButton, Pos2, RawInput, Rect, Vec2};

    fn text_center(shape: &Shape, text: &str) -> Option<Pos2> {
        match shape {
            Shape::Text(label) if label.galley.text() == text => Some(label.pos + label.galley.size() * 0.5),
            Shape::Vec(shapes) => shapes.iter().find_map(|shape| text_center(shape, text)),
            _ => None,
        }
    }

    #[test]
    fn delete_confirmation_keeps_the_selected_object_id() {
        let _serial = perfkit::serial();
        let expected = "a".repeat(40);
        let mut form =
            Form { pending_delete: Some((ReferenceKind::Tag, "v1".into(), expected.clone())), ..Form::default() };
        let ctx = Context::default();
        let mut frame = |events, time| {
            let mut operation = None;
            let mut out = ctx.run_ui(
                RawInput {
                    time: Some(time),
                    events,
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(600., 400.))),
                    ..RawInput::default()
                },
                |ui| {
                    egui::CentralPanel::default().show(ui, |ui| operation = form.confirm_delete(ui, true));
                },
            );
            out.textures_delta.clear();
            let button = out.shapes.iter().find_map(|shape| text_center(&shape.shape, "Delete reference"));
            (button, operation)
        };
        let (button, operation) = frame(Vec::new(), 0.0);
        assert!(operation.is_none());
        let pos = button.unwrap();
        let click =
            |pressed| Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
        let (_, operation) = frame(vec![Event::PointerMoved(pos), click(true), click(false)], 0.25);
        let Some(Operation::DeleteReference { kind, name, expected: selected }) = operation else {
            panic!("expected a confirmed local reference deletion");
        };
        assert_eq!((kind, name, selected), (ReferenceKind::Tag, "v1".into(), expected));
        assert!(form.pending_delete.is_none());
    }

    #[test]
    fn creates_a_tag_from_the_visible_selected_reference() {
        let _serial = perfkit::serial();
        let base = "a".repeat(40);
        let refs = References {
            repository: serde_json::from_str(r#"{"worktree":[1,2],"git_dir":[1,3],"common_dir":[1,3]}"#).unwrap(),
            worktree_root: "/repo".into(),
            items: vec![git_companion::Reference {
                name: "topic".into(),
                branch_name: Some("topic".into()),
                name_is_exact: true,
                id: base.clone(),
                kind: ReferenceKind::Branch,
            }],
            head: Some("b".repeat(40)),
            truncated: false,
        };
        let ctx = Context::default();
        let mut time = 0.0;
        let mut form = Form { name: "v1.0".into(), kind: ReferenceKind::Tag, ..Form::default() };
        let mut frame = |events: Vec<Event>, wanted: &str| {
            time += 0.25;
            let mut operation = None;
            let mut out = ctx.run_ui(
                RawInput {
                    time: Some(time),
                    events,
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(600., 400.))),
                    ..RawInput::default()
                },
                |ui| {
                    egui::CentralPanel::default().show(ui, |ui| operation = form.show(ui, &refs, true));
                },
            );
            out.textures_delta.clear();
            let point = out.shapes.iter().find_map(|shape| text_center(&shape.shape, wanted));
            (point, operation)
        };
        let click = |pos, button| {
            vec![
                Event::PointerMoved(pos),
                Event::PointerButton { pos, button, pressed: true, modifiers: Modifiers::NONE },
                Event::PointerButton { pos, button, pressed: false, modifiers: Modifiers::NONE },
            ]
        };
        let row = frame(vec![], "topic").0.unwrap();
        // Context menu popup is an Area: sized on the opening frame, painted on the next.
        let select = frame(click(row, PointerButton::Secondary), "Use as base")
            .0
            .or_else(|| frame(vec![], "Use as base").0)
            .expect("Use as base missing even after second frame");
        let open = frame(click(select, PointerButton::Primary), "Create branch or tag").0.unwrap();
        frame(click(open, PointerButton::Primary), "");
        let create = frame(vec![], "Create").0.unwrap();
        let Some(super::Event::Operation(Operation::CreateReference { kind, name, target }, None)) =
            frame(click(create, PointerButton::Primary), "").1
        else {
            panic!("expected an explicit reference creation");
        };
        assert_eq!(kind, ReferenceKind::Tag);
        assert_eq!(name, "v1.0");
        assert_eq!(target, base);
    }

    #[test]
    fn starts_merge_for_a_non_head_local_branch() {
        let _serial = perfkit::serial();
        let target = "a".repeat(40);
        let refs = References {
            repository: serde_json::from_str(r#"{"worktree":[1,2],"git_dir":[1,3],"common_dir":[1,3]}"#).unwrap(),
            worktree_root: "/repo".into(),
            items: vec![git_companion::Reference {
                name: "topic".into(),
                branch_name: Some("topic".into()),
                name_is_exact: true,
                id: target.clone(),
                kind: ReferenceKind::Branch,
            }],
            head: Some("b".repeat(40)),
            truncated: false,
        };
        let ctx = Context::default();
        let mut form = Form::default();
        let mut out = ctx.run_ui(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(600., 400.))),
                ..RawInput::default()
            },
            |ui| {
                egui::CentralPanel::default().show(ui, |ui| form.show(ui, &refs, true));
            },
        );
        out.textures_delta.clear();
        let row = out.shapes.iter().find_map(|shape| text_center(&shape.shape, "topic")).unwrap();
        // Hover the row so inline hover actions appear.
        let mut out = ctx.run_ui(
            RawInput {
                events: vec![Event::PointerMoved(row)],
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(600., 400.))),
                ..RawInput::default()
            },
            |ui| {
                egui::CentralPanel::default().show(ui, |ui| form.show(ui, &refs, true));
            },
        );
        out.textures_delta.clear();
        let point = out.shapes.iter().find_map(|shape| text_center(&shape.shape, "Merge")).unwrap();
        let click = |pressed| Event::PointerButton {
            pos: point,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        let mut operation = None;
        let mut out = ctx.run_ui(
            RawInput {
                events: vec![Event::PointerMoved(point), click(true), click(false)],
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(600., 400.))),
                ..RawInput::default()
            },
            |ui| {
                egui::CentralPanel::default().show(ui, |ui| operation = form.show(ui, &refs, true));
            },
        );
        out.textures_delta.clear();
        assert!(
            matches!(operation, Some(super::Event::Operation(Operation::StartMerge { id }, Some(label))) if id == target && label == "topic")
        );
    }
}
