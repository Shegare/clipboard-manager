use std::sync::mpsc::Receiver;
use std::thread;

use ksni::blocking::TrayMethods;
use ksni::menu::StandardItem;
use ksni::{MenuItem, ToolTip, Tray};

use crate::ipc::Command;

pub fn start(
    window_visible: bool,
    visibility_changes: Receiver<bool>,
    dispatch: impl Fn(Command) + Send + 'static,
) {
    if let Err(error) = thread::Builder::new()
        .name("clipboard-tray".into())
        .spawn(move || {
            let tray = ClipboardTray {
                dispatch,
                window_visible,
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
}

impl<F: Fn(Command) + Send + 'static> Tray for ClipboardTray<F> {
    fn id(&self) -> String {
        env!("CARGO_PKG_NAME").into()
    }

    fn title(&self) -> String {
        "Менеджер буфера обмена".into()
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

    fn activate(&mut self, _x: i32, _y: i32) {
        (self.dispatch)(Command::Show);
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        let visibility_label = if self.window_visible {
            "Скрыть"
        } else {
            "Показать"
        };
        vec![
            StandardItem {
                label: visibility_label.into(),
                activate: Box::new(|tray: &mut Self| (tray.dispatch)(Command::Toggle)),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: "Выход".into(),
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
    }
}
