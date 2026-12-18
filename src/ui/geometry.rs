use slint::{ComponentHandle, LogicalSize};
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::{wl_compositor, wl_registry, wl_surface};
use wayland_client::{Connection, Dispatch, QueueHandle, delegate_noop};
use wayland_protocols::xdg::shell::client::{xdg_surface, xdg_toplevel, xdg_wm_base};

use super::ClipboardWindow;
use crate::clipboard::paste::APP_ID;

#[derive(Default)]
struct WorkArea {
    width: i32,
    height: i32,
}

impl WorkArea {
    fn query() -> Option<Self> {
        let connection = Connection::connect_to_env().ok()?;
        let (globals, mut queue) = registry_queue_init(&connection).ok()?;
        let handle = queue.handle();
        let compositor: wl_compositor::WlCompositor = globals.bind(&handle, 1..=1, ()).ok()?;
        let shell: xdg_wm_base::XdgWmBase = globals.bind(&handle, 4..=4, ()).ok()?;
        // Ask for the same initial bounds as the real window without mapping a surface.
        let surface = compositor.create_surface(&handle, ());
        let xdg_surface = shell.get_xdg_surface(&surface, &handle, ());
        let toplevel = xdg_surface.get_toplevel(&handle, ());
        toplevel.set_app_id(APP_ID.into());
        surface.commit();
        let mut area = Self::default();
        queue.roundtrip(&mut area).ok()?;
        if area.width == 0 && area.height == 0 {
            queue.roundtrip(&mut area).ok()?;
        }
        toplevel.destroy();
        xdg_surface.destroy();
        surface.destroy();
        shell.destroy();
        Some(area)
    }

    fn limits(bounds: i32, minimum: i32, maximum: i32) -> (i32, i32) {
        let maximum = if maximum == 0 { i32::MAX } else { maximum };
        let maximum = if bounds > 0 {
            maximum.min(bounds)
        } else {
            maximum
        };
        (minimum.min(maximum), maximum)
    }
}

delegate_noop!(WorkArea: ignore wl_compositor::WlCompositor);
delegate_noop!(WorkArea: ignore wl_surface::WlSurface);

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for WorkArea {
    fn event(
        _: &mut Self,
        _: &wl_registry::WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<xdg_wm_base::XdgWmBase, ()> for WorkArea {
    fn event(
        _: &mut Self,
        shell: &xdg_wm_base::XdgWmBase,
        event: xdg_wm_base::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_wm_base::Event::Ping { serial } = event {
            shell.pong(serial);
        }
    }
}

impl Dispatch<xdg_surface::XdgSurface, ()> for WorkArea {
    fn event(
        _: &mut Self,
        surface: &xdg_surface::XdgSurface,
        event: xdg_surface::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_surface::Event::Configure { serial } = event {
            surface.ack_configure(serial);
        }
    }
}

impl Dispatch<xdg_toplevel::XdgToplevel, ()> for WorkArea {
    fn event(
        state: &mut Self,
        _: &xdg_toplevel::XdgToplevel,
        event: xdg_toplevel::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_toplevel::Event::ConfigureBounds { width, height } = event {
            *state = Self { width, height };
        }
    }
}

pub(super) fn reset(window: &ClipboardWindow) {
    let area = WorkArea::query().unwrap_or_default();
    let (min_width, max_width) = WorkArea::limits(
        area.width,
        window.get_configured_min_width(),
        window.get_configured_max_width(),
    );
    let (min_height, max_height) = WorkArea::limits(
        area.height,
        window.get_configured_min_height(),
        window.get_configured_max_height(),
    );
    window.set_window_min_width(min_width);
    window.set_window_max_width(max_width);
    window.set_window_min_height(min_height);
    window.set_window_max_height(max_height);
    resize(
        window,
        window.get_initial_width(),
        window.get_initial_height(),
    );
}

pub(super) fn resize(window: &ClipboardWindow, width: i32, height: i32) {
    let width = width.clamp(window.get_window_min_width(), window.get_window_max_width());
    let height = height.clamp(
        window.get_window_min_height(),
        window.get_window_max_height(),
    );
    window
        .window()
        .set_size(LogicalSize::new(width as f32, height as f32));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounds_limit_window_without_exceeding_small_work_areas() {
        assert_eq!(WorkArea::limits(1080, 310, 720), (310, 720));
        assert_eq!(WorkArea::limits(640, 310, 720), (310, 640));
        assert_eq!(WorkArea::limits(280, 310, 720), (280, 280));
        assert_eq!(WorkArea::limits(325, 350, 0), (325, 325));
        assert_eq!(WorkArea::limits(0, 310, 720), (310, 720));
    }
}
