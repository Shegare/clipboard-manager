mod image;
mod keyboard;

use std::cell::Cell;
use std::rc::Rc;

use slint::{ComponentHandle, Model};

use super::{
    ClipboardWindow, FocusTarget, HistoryDrag, HistoryDrop, HistoryViewport, Interaction, Theme,
};

pub(super) fn connect(window: &ClipboardWindow) {
    keyboard::connect(window);
    image::connect(window);
    connect_panel_resize(window);
    connect_history_drag(window);
}

fn connect_panel_resize(window: &ClipboardWindow) {
    let interaction = window.global::<Interaction>();
    let origin = Rc::new(Cell::new(None));
    let press_origin = origin.clone();
    let press_window = window.as_weak();
    interaction.on_begin_panel_resize(move |x| {
        if let Some(window) = press_window.upgrade() {
            press_origin.set(Some((x, window.get_history_share())));
        }
    });

    let drag_window = window.as_weak();
    interaction.on_drag_panel(move |x, available_width| {
        if available_width > 0.0
            && let Some((press_x, press_share)) = origin.get()
            && let Some(window) = drag_window.upgrade()
        {
            set_history_share(&window, press_share + (x - press_x) / available_width);
        }
    });
}

fn set_history_share(window: &ClipboardWindow, share: f32) {
    window.set_history_share(share.clamp(
        window.get_min_history_share(),
        window.get_max_history_share(),
    ));
}

fn connect_history_drag(window: &ClipboardWindow) {
    let interaction = window.global::<Interaction>();
    let theme = window.global::<Theme>();
    let threshold = theme.get_drag_threshold();
    let edge = theme.get_drag_edge();
    let step = theme.get_drag_scroll_step();

    let press_window = window.as_weak();
    interaction.on_begin_history_drag(move |row| {
        if let Some(window) = press_window.upgrade()
            && let Ok(index) = usize::try_from(row)
            && index < window.get_entries().row_count()
        {
            window.set_history_drag(HistoryDrag {
                source: row,
                dragging: false,
            });
            window.invoke_focus_target(FocusTarget::History);
        }
    });

    let drag_window = window.as_weak();
    interaction.on_move_history_drag(move |dx, dy| {
        if let Some(window) = drag_window.upgrade() {
            let mut drag = window.get_history_drag();
            if drag.source >= 0 && !drag.dragging && dx.abs().max(dy.abs()) >= threshold {
                drag.dragging = true;
                window.set_history_drag(drag);
            }
        }
    });

    let release_window = window.as_weak();
    interaction.on_end_history_drag(move |gap| {
        if let Some(window) = release_window.upgrade() {
            let drag = window.get_history_drag();
            window.invoke_cancel_reorder();
            if drag.dragging && drag.source >= 0 && gap >= 0 {
                window.invoke_reorder_rows(drag.source, gap);
            }
        }
    });

    interaction.on_history_drop(move |viewport, x, y| history_drop(viewport, x, y, edge, step));
}

fn history_drop(viewport: HistoryViewport, x: f32, y: f32, edge: f32, step: f32) -> HistoryDrop {
    if viewport.item_height <= 0.0
        || !(-10.0..=viewport.width + 10.0).contains(&x)
        || !(-edge..=viewport.height + edge).contains(&y)
    {
        return HistoryDrop {
            gap: -1,
            autoscroll: false,
            scroll_y: viewport.content_y,
        };
    }

    let gap = ((y.clamp(0.0, viewport.height) - viewport.content_y) / viewport.item_height)
        .round()
        .clamp(0.0, viewport.row_count as f32) as i32;
    let scroll_step = if y < edge {
        step
    } else if y > viewport.height - edge {
        -step
    } else {
        0.0
    };

    HistoryDrop {
        gap,
        autoscroll: scroll_step != 0.0,
        scroll_y: (viewport.content_y + scroll_step)
            .clamp((viewport.height - viewport.content_height).min(0.0), 0.0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use slint::PhysicalSize;
    use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
    use slint::platform::{Key, Platform, WindowAdapter, WindowEvent};

    #[test]
    fn drop_target_tracks_autoscroll_edges_and_rejects_outside_drops() {
        let viewport = HistoryViewport {
            width: 200.0,
            height: 100.0,
            content_y: -80.0,
            content_height: 400.0,
            item_height: 20.0,
            row_count: 20,
        };
        let top = history_drop(viewport.clone(), 150.0, 1.0, 26.0, 8.0);
        assert_eq!((top.gap, top.autoscroll, top.scroll_y), (4, true, -72.0));

        let bottom = history_drop(viewport.clone(), 150.0, 104.0, 26.0, 8.0);
        assert_eq!(
            (bottom.gap, bottom.autoscroll, bottom.scroll_y),
            (9, true, -88.0)
        );

        let outside = history_drop(viewport, 211.0, 104.0, 26.0, 8.0);
        assert_eq!((outside.gap, outside.autoscroll), (-1, false));
    }

    #[test]
    fn window_routes_navigation_and_f6_to_the_resize_handles() {
        struct TestPlatform(Rc<MinimalSoftwareWindow>);
        impl Platform for TestPlatform {
            fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
                Ok(self.0.clone())
            }
        }

        let surface = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
        slint::platform::set_platform(Box::new(TestPlatform(surface.clone()))).unwrap();
        let window = ClipboardWindow::new().unwrap();
        window.set_window_max_width(1200);
        window.set_window_max_height(900);
        window.set_window_resize_step(24);
        window.set_initial_history_share(0.5);
        window.set_min_history_share(0.25);
        window.set_max_history_share(0.75);
        window.set_panel_resize_step(0.125);
        let theme = window.global::<Theme>();
        theme.set_toolbar_height(42.0);
        theme.set_resize_border_width(9.0);
        theme.set_resize_handle_length(40.0);
        theme.set_panel_gap(16.0);
        connect(&window);
        surface.set_size(PhysicalSize::new(720, 440));
        window.show().unwrap();
        surface.dispatch_event(WindowEvent::WindowActiveChanged(true));
        window.invoke_reset_view();

        let navigation = Rc::new(Cell::new(0));
        let observed_navigation = navigation.clone();
        window.on_navigate(move |direction| observed_navigation.set(direction));
        let resized = Rc::new(Cell::new(None));
        let observed_resize = resized.clone();
        window.on_resize_window(move |width, height| observed_resize.set(Some((width, height))));

        let press = |key: Key| {
            surface.dispatch_event(WindowEvent::KeyPressed { text: key.into() });
            surface.dispatch_event(WindowEvent::KeyReleased { text: key.into() });
        };
        press(Key::DownArrow);
        assert_eq!(navigation.get(), 1);
        press(Key::F6);
        press(Key::RightArrow);
        assert_eq!(resized.get(), Some((744, 440)));
        press(Key::F6);
        press(Key::DownArrow);
        assert_eq!(resized.get(), Some((720, 464)));
        press(Key::F6);
        press(Key::LeftArrow);
        assert_eq!(window.get_history_share(), 0.375);
    }
}
