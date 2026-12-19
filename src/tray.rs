use std::sync::mpsc::Receiver;
use std::thread;

use ksni::blocking::TrayMethods;
use ksni::menu::StandardItem;
use ksni::{MenuItem, ToolTip, Tray};

use crate::ipc::Command;
use crate::locale::Locale;

pub fn start(
    window_visible: bool,
    visibility_changes: Receiver<bool>,
    locale: Locale,
    dispatch: impl Fn(Command) + Send + 'static,
) {
    if let Err(error) = thread::Builder::new()
        .name("clipboard-tray".into())
        .spawn(move || {
            let tray = ClipboardTray {
                dispatch,
                window_visible,
                locale,
            };
            let handle = match tray.assume_sni_available(true).spawn() {
                Ok(handle) => handle,
                Err(error) => {
                    eprintln!("clipboard-manager: Failed to register tray icon: {error}");
                    return;
                }
            };
            for visible in visibility_changes {
                if handle
                    .update(|tray| tray.window_visible = visible)
                    .is_none()
                {
                    return;
                }
            }
            handle.shutdown().wait();
        })
    {
        eprintln!("clipboard-manager: Failed to start tray worker: {error}");
    }
}

struct ClipboardTray<F> {
    dispatch: F,
    window_visible: bool,
    locale: Locale,
}

impl<F: Fn(Command) + Send + 'static> Tray for ClipboardTray<F> {
    fn id(&self) -> String {
        env!("CARGO_PKG_NAME").into()
    }

    fn activate(&mut self, _x: i32, _y: i32) {
        (self.dispatch)(Command::Show);
    }

    fn title(&self) -> String {
        self.locale.get_string("app-title")
    }

    fn icon_name(&self) -> String {
        "edit-paste".into()
    }

    fn tool_tip(&self) -> ToolTip {
        ToolTip {
            title: self.title(),
            ..Default::default()
        }
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        let visibility_key = if self.window_visible {
            "tray-hide"
        } else {
            "tray-show"
        };
        vec![
            StandardItem {
                label: self.locale.get_string(visibility_key),
                activate: Box::new(|tray: &mut Self| (tray.dispatch)(Command::Toggle)),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: self.locale.get_string("tray-quit"),
                activate: Box::new(|tray: &mut Self| (tray.dispatch)(Command::Quit)),
                ..Default::default()
            }
            .into(),
        ]
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use super::*;

    #[test]
    fn tray_activation_and_menu_dispatch_window_commands() {
        let (commands, received) = mpsc::channel();
        let mut tray = ClipboardTray {
            dispatch: move |command| commands.send(command).unwrap(),
            window_visible: false,
            locale: Locale::Russian,
        };

        tray.activate(0, 0);
        for (visible, visibility_label) in [(false, "Показать"), (true, "Скрыть")] {
            tray.window_visible = visible;
            let menu = tray.menu();
            let labels = [visibility_label, "Выход"];
            assert_eq!(menu.len(), labels.len());
            for (item, label) in menu.into_iter().zip(labels) {
                let MenuItem::Standard(item) = item else {
                    panic!("Missing tray menu item: {label}");
                };
                assert_eq!(item.label, label);
                (item.activate)(&mut tray);
            }
        }
        assert_eq!(
            received.try_iter().collect::<Vec<_>>(),
            [
                Command::Show,
                Command::Toggle,
                Command::Quit,
                Command::Toggle,
                Command::Quit
            ]
        );

        tray.locale = Locale::English;
        assert_eq!(tray.title(), "Clipboard Manager");
        for (visible, visibility_label) in [(false, "Show"), (true, "Hide")] {
            tray.window_visible = visible;
            let labels = tray.menu().into_iter().map(|item| match item {
                MenuItem::Standard(item) => item.label,
                _ => panic!("Expected a standard tray menu item"),
            });
            assert!(labels.eq([visibility_label, "Quit"]));
        }
    }
}
