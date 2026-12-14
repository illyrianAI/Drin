//! Breaks an IME feedback loop. egui-winit re-sends the IME cursor area whenever the previous frame had events, and
//! some input methods (X11) answer with an empty `Preedit`, which is an event again: a window that does nothing then
//! renders at the full frame rate forever. An empty preedit while no composition is active carries no information,
//! so it is dropped; one that ends a real composition is kept.

use egui::{Event, ImeEvent};

/// Removes no-op empty preedits from `events`; `composing` tracks whether a composition is in progress.
pub fn drop_idle_preedits(events: &mut Vec<Event>, composing: &mut bool) {
    events.retain(|e| match e {
        Event::Ime(ImeEvent::Preedit { text, .. }) if text.is_empty() => std::mem::take(composing),
        Event::Ime(ImeEvent::Preedit { .. }) => {
            *composing = true;
            true
        }
        Event::Ime(ImeEvent::Commit(_)) => {
            *composing = false;
            true
        }
        _ => true,
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pre(t: &str) -> Event {
        Event::Ime(ImeEvent::Preedit { text: t.into(), active_range_chars: None })
    }

    #[test]
    fn empty_preedits_without_a_composition_are_dropped() {
        let mut composing = false;
        let mut events = vec![pre(""), pre(""), Event::Text("a".into())];
        drop_idle_preedits(&mut events, &mut composing);
        assert_eq!(events, vec![Event::Text("a".into())]);
        assert!(!composing);
    }

    #[test]
    fn a_composition_and_its_ending_are_kept() {
        let mut composing = false;
        let mut events = vec![pre("か"), pre(""), pre("")];
        drop_idle_preedits(&mut events, &mut composing);
        assert_eq!(
            events,
            vec![pre("か"), pre("")],
            "the clearing preedit ends the composition, the repeat is dropped"
        );
        let mut events = vec![pre("x"), Event::Ime(ImeEvent::Commit("x".into())), pre("")];
        drop_idle_preedits(&mut events, &mut composing);
        assert_eq!(events.len(), 2, "after a commit an empty preedit is idle again");
        assert!(!composing);
    }

    #[test]
    #[allow(deprecated)]
    fn enabled_disabled_and_focus_loss_preserve_composition_invariants() {
        // Enabled/Disabled pass through without starting a composition, so trailing empty preedits stay dropped.
        let mut composing = false;
        let mut events = vec![Event::Ime(ImeEvent::Enabled), pre(""), Event::Ime(ImeEvent::Disabled), pre("")];
        drop_idle_preedits(&mut events, &mut composing);
        assert_eq!(events, vec![Event::Ime(ImeEvent::Enabled), Event::Ime(ImeEvent::Disabled)]);
        assert!(!composing);

        // Active multi-step composition followed by focus loss and cancel delivers the cancel once, then drops repeats.
        let mut events = vec![
            Event::Ime(ImeEvent::Preedit { text: "k".into(), active_range_chars: Some(0..1) }),
            Event::Ime(ImeEvent::Preedit { text: "か".into(), active_range_chars: Some(0..1) }),
            Event::WindowFocused(false),
            Event::Ime(ImeEvent::Disabled),
            pre(""),
            pre(""),
        ];
        drop_idle_preedits(&mut events, &mut composing);
        assert_eq!(
            events,
            vec![
                Event::Ime(ImeEvent::Preedit { text: "k".into(), active_range_chars: Some(0..1) }),
                Event::Ime(ImeEvent::Preedit { text: "か".into(), active_range_chars: Some(0..1) }),
                Event::WindowFocused(false),
                Event::Ime(ImeEvent::Disabled),
                pre(""),
            ]
        );
        assert!(!composing);

        // Next frame receiving only an empty preedit while idle drops it completely.
        let mut idle = vec![pre("")];
        drop_idle_preedits(&mut idle, &mut composing);
        assert!(idle.is_empty());
        assert!(!composing);

        // DeleteSurrounding passes through without affecting composition state.
        let del = Event::Ime(ImeEvent::DeleteSurrounding { before_chars: 1, after_chars: 0 });
        let mut events = vec![del.clone(), pre("")];
        drop_idle_preedits(&mut events, &mut composing);
        assert_eq!(events, vec![del]);
        assert!(!composing);
    }
}
