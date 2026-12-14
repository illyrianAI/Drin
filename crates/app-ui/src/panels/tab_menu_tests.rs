use super::*;
use egui::{Context, Event, Modifiers, PointerButton, Pos2, RawInput, Rect, Shape, Vec2};

fn frame(ctx: &Context, tab: &Tab, events: Vec<Event>, actions: &mut Actions) -> Vec<egui::epaint::ClippedShape> {
    let mut output = ctx.run_ui(
        RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(700.0, 700.0))),
            events,
            ..Default::default()
        },
        |ui| show(ui, 0, 1, 0, tab, &[(9, "Other Drin window".into())], actions),
    );
    output.textures_delta.clear();
    output.shapes
}

fn text_rect(shapes: &[egui::epaint::ClippedShape], text: &str) -> Rect {
    fn find(shape: &Shape, text: &str) -> Option<Rect> {
        match shape {
            Shape::Text(t) if t.galley.job.text == text => Some(Rect::from_min_size(t.pos, t.galley.size())),
            Shape::Vec(v) => v.iter().find_map(|s| find(s, text)),
            _ => None,
        }
    }
    shapes.iter().find_map(|s| find(&s.shape, text)).unwrap_or_else(|| panic!("missing menu item {text}"))
}

fn click(ctx: &Context, tab: &Tab, rect: Rect, actions: &mut Actions) {
    let pos = rect.center();
    let button =
        |pressed| Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
    frame(ctx, tab, vec![Event::PointerMoved(pos), button(true)], actions);
    frame(ctx, tab, vec![button(false)], actions);
}

#[test]
fn move_to_new_window_dispatches_the_document_uid() {
    let _serial = perfkit::serial();
    crate::i18n::set_active(None);
    let ctx = Context::default();
    crate::theme::install_fonts(&ctx);
    let tab = Tab::untitled(1);
    let mut actions = Vec::new();
    let shapes = frame(&ctx, &tab, vec![], &mut actions);
    click(&ctx, &tab, text_rect(&shapes, "Move to New Window"), &mut actions);
    assert!(actions.contains(&Action::TransferTab { uid: tab.uid, target: None }));
}

#[test]
fn move_to_existing_window_dispatches_the_window_key() {
    let _serial = perfkit::serial();
    crate::i18n::set_active(None);
    let ctx = Context::default();
    crate::theme::install_fonts(&ctx);
    let tab = Tab::untitled(1);
    let mut actions = Vec::new();
    let shapes = frame(&ctx, &tab, vec![], &mut actions);
    click(&ctx, &tab, text_rect(&shapes, "Move to Window"), &mut actions);
    frame(&ctx, &tab, vec![], &mut actions);
    let shapes = frame(&ctx, &tab, vec![], &mut actions);
    click(&ctx, &tab, text_rect(&shapes, "Other Drin window"), &mut actions);
    assert!(actions.contains(&Action::TransferTab { uid: tab.uid, target: Some(9) }));
}
