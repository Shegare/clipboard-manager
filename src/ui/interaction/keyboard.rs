use slint::ComponentHandle;
use slint::language::KeyEvent;
use slint::platform::Key;

use crate::ui::{ClipboardWindow, FocusTarget, Interaction, SearchEdit};

#[derive(Debug, PartialEq)]
enum Action {
    Consume,
    Focus(FocusTarget),
    Resize(i32),
    TogglePinned,
    Navigate(i32),
    EditSearch(SearchEdit),
    TypeIntoSearch,
    Dismiss,
    Copy(bool),
    Delete,
    ConfirmDeletion(bool),
    CancelReorder,
}

pub(super) fn connect(window: &ClipboardWindow) {
    let handle = window.as_weak();
    window
        .global::<Interaction>()
        .on_key_pressed(move |event, target| {
            let Some(window) = handle.upgrade() else {
                return false;
            };
            let Some(action) = key_action(
                &event,
                target,
                window.get_show_divider(),
                window.get_history_drag().source >= 0,
            ) else {
                return false;
            };

            match action {
                Action::Consume => {}
                Action::Focus(target) => window.invoke_focus_target(target),
                Action::Resize(direction) => resize(&window, target, direction),
                Action::TogglePinned => window.invoke_toggle_pinned_filter(),
                Action::Navigate(direction) => {
                    if target == FocusTarget::Search {
                        window.invoke_focus_target(FocusTarget::History);
                    }
                    window.invoke_navigate(direction);
                }
                Action::EditSearch(edit) => window.invoke_edit_search(edit),
                Action::TypeIntoSearch => return window.invoke_type_into_search(event.text),
                Action::Dismiss => window.invoke_dismiss(),
                Action::Copy(paste) => window.invoke_copy_selection(paste),
                Action::Delete => window.invoke_delete_selection(),
                Action::ConfirmDeletion(confirmed) => window.invoke_finish_deletion(confirmed),
                Action::CancelReorder => window.invoke_cancel_reorder(),
            }
            true
        });
}

fn key_action(
    event: &KeyEvent,
    target: FocusTarget,
    show_divider: bool,
    reorder_active: bool,
) -> Option<Action> {
    let key = KeyInput::new(event);
    if target == FocusTarget::Deletion {
        return Some(deletion_action(&key));
    }
    if target == FocusTarget::History && reorder_active {
        return Some(reorder_action(&key));
    }

    common_action(&key, target, show_divider).or_else(|| match target {
        FocusTarget::History => navigation_action(&key).or_else(|| history_action(&key)),
        FocusTarget::Search => navigation_action(&key).or_else(|| search_action(&key)),
        FocusTarget::Width | FocusTarget::Height | FocusTarget::Divider => {
            resize_action(&key, target)
        }
        FocusTarget::Deletion => None,
    })
}

struct KeyInput<'a> {
    event: &'a KeyEvent,
    character: Option<char>,
}

impl<'a> KeyInput<'a> {
    fn new(event: &'a KeyEvent) -> Self {
        let mut characters = event.text.chars();
        let character = characters.next().filter(|_| characters.next().is_none());
        Self { event, character }
    }

    fn is(&self, key: Key) -> bool {
        self.character == Some(char::from(key))
    }

    fn plain(&self) -> bool {
        let modifiers = &self.event.modifiers;
        !modifiers.control && !modifiers.alt && !modifiers.meta
    }

    fn control_with(&self, letters: &str) -> bool {
        self.event.modifiers.control
            && self
                .character
                .is_some_and(|character| letters.contains(character))
    }

    fn once(&self, action: Action) -> Action {
        if self.event.repeat {
            Action::Consume
        } else {
            action
        }
    }
}

fn deletion_action(key: &KeyInput<'_>) -> Action {
    if key.is(Key::Escape) {
        key.once(Action::ConfirmDeletion(false))
    } else if key.is(Key::Return) {
        key.once(Action::ConfirmDeletion(true))
    } else {
        Action::Consume
    }
}

fn reorder_action(key: &KeyInput<'_>) -> Action {
    if key.is(Key::Escape) {
        Action::CancelReorder
    } else {
        Action::Consume
    }
}

fn common_action(key: &KeyInput<'_>, target: FocusTarget, show_divider: bool) -> Option<Action> {
    if key.plain() && key.is(Key::F6) {
        return Some(key.once(Action::Focus(next_focus(
            target,
            key.event.modifiers.shift,
            show_divider,
        ))));
    }
    if key.plain() && key.is(Key::Tab) {
        return Some(key.once(Action::TogglePinned));
    }
    if key.is(Key::Escape) {
        return Some(if target == FocusTarget::Search {
            Action::Dismiss
        } else {
            key.once(Action::Dismiss)
        });
    }
    if target != FocusTarget::Search && key.control_with("fFаА") {
        return Some(Action::Focus(FocusTarget::Search));
    }
    None
}

fn navigation_action(key: &KeyInput<'_>) -> Option<Action> {
    if key.is(Key::UpArrow) || key.control_with("kKлЛ") {
        Some(Action::Navigate(-1))
    } else if key.is(Key::DownArrow) || key.control_with("jJоО") {
        Some(Action::Navigate(1))
    } else {
        None
    }
}

fn history_action(key: &KeyInput<'_>) -> Option<Action> {
    if key.control_with("cCсС") {
        Some(key.once(Action::Copy(false)))
    } else if key.is(Key::Return) {
        Some(key.once(Action::Copy(true)))
    } else if key.is(Key::Delete) {
        Some(key.once(Action::Delete))
    } else if key.plain() {
        Some(Action::TypeIntoSearch)
    } else {
        None
    }
}

fn search_action(key: &KeyInput<'_>) -> Option<Action> {
    if key.control_with("cCсС") {
        Some(key.once(Action::EditSearch(SearchEdit::Copy)))
    } else if key.control_with("фФ") {
        Some(Action::EditSearch(SearchEdit::SelectAll))
    } else if key.control_with("мМ") {
        Some(Action::EditSearch(SearchEdit::Paste))
    } else if key.control_with("чЧ") {
        Some(Action::EditSearch(SearchEdit::Cut))
    } else {
        None
    }
}

fn resize_action(key: &KeyInput<'_>, target: FocusTarget) -> Option<Action> {
    if !key.plain() {
        return None;
    }
    let (decrease, increase) = if target == FocusTarget::Height {
        (Key::UpArrow, Key::DownArrow)
    } else {
        (Key::LeftArrow, Key::RightArrow)
    };
    if key.is(decrease) {
        Some(Action::Resize(-1))
    } else if key.is(increase) {
        Some(Action::Resize(1))
    } else {
        None
    }
}

fn next_focus(target: FocusTarget, reverse: bool, show_divider: bool) -> FocusTarget {
    use FocusTarget::*;
    match (reverse, target) {
        (false, Width) => Height,
        (false, Height) if show_divider => Divider,
        (false, Height | Divider) => Search,
        (false, _) => Width,
        (true, Width) => Search,
        (true, Height) => Width,
        (true, Divider) => Height,
        (true, _) if show_divider => Divider,
        (true, _) => Height,
    }
}

fn resize(window: &ClipboardWindow, target: FocusTarget, direction: i32) {
    if target == FocusTarget::Divider {
        super::set_history_share(
            window,
            window.get_history_share() + direction as f32 * window.get_panel_resize_step(),
        );
        return;
    }

    let mut width = window.get_view_width().round() as i32;
    let mut height = window.get_view_height().round() as i32;
    let delta = window.get_window_resize_step() * direction;
    if target == FocusTarget::Width {
        width += delta;
    } else {
        height += delta;
    }
    window.invoke_resize_window(width, height);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shortcuts_distinguish_search_history_and_modal_input() {
        let mut event = KeyEvent::default();
        event.text = "С".into();
        event.modifiers.control = true;
        assert_eq!(
            key_action(&event, FocusTarget::History, true, false),
            Some(Action::Copy(false))
        );
        assert_eq!(
            key_action(&event, FocusTarget::Search, true, false),
            Some(Action::EditSearch(SearchEdit::Copy))
        );
        assert_eq!(
            key_action(&event, FocusTarget::History, true, true),
            Some(Action::Consume)
        );

        event.text = Key::Escape.into();
        assert_eq!(
            key_action(&event, FocusTarget::History, true, true),
            Some(Action::CancelReorder)
        );
        assert_eq!(
            key_action(&event, FocusTarget::Deletion, true, false),
            Some(Action::ConfirmDeletion(false))
        );
        event.repeat = true;
        assert_eq!(
            key_action(&event, FocusTarget::Deletion, true, false),
            Some(Action::Consume)
        );
    }

    #[test]
    fn focus_cycle_skips_the_hidden_divider_in_both_directions() {
        assert_eq!(
            next_focus(FocusTarget::Height, false, false),
            FocusTarget::Search
        );
        assert_eq!(
            next_focus(FocusTarget::Search, true, false),
            FocusTarget::Height
        );
        assert_eq!(
            next_focus(FocusTarget::Height, false, true),
            FocusTarget::Divider
        );
        assert_eq!(
            next_focus(FocusTarget::Search, true, true),
            FocusTarget::Divider
        );
    }
}
