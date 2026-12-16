use std::sync::mpsc::{self, Sender};
use std::thread;

use ksni::blocking::TrayMethods;
use ksni::menu::StandardItem;
use ksni::{MenuItem, ToolTip, Tray};

use crate::ipc::Command;

pub fn start(dispatch: impl Fn(Command) + Send + 'static) -> Option<Sender<()>> {
    let (lifetime, stopped) = mpsc::channel();
    let worker = thread::Builder::new()
        .name("clipboard-tray".into())
        .spawn(move || {
            let tray = ClipboardTray { dispatch };
            match tray.assume_sni_available(true).spawn() {
                Ok(handle) => {
                    let _ = stopped.recv();
                    handle.shutdown().wait();
                }
                Err(error) => eprintln!("clipboard-manager: Failed to register tray icon: {error}"),
            }
        });
    match worker {
        Ok(_) => Some(lifetime),
        Err(error) => {
            eprintln!("clipboard-manager: Failed to start tray worker: {error}");
            None
        }
    }
}

struct ClipboardTray<F> {
    dispatch: F,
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
        vec![
            StandardItem {
                label: "Открыть".into(),
                activate: Box::new(|tray: &mut Self| (tray.dispatch)(Command::Show)),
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
    use super::*;

    #[test]
    fn tray_activation_and_menu_dispatch_window_commands() {
        let (commands, received) = mpsc::channel();
        let mut tray = ClipboardTray {
            dispatch: move |command| commands.send(command).unwrap(),
        };

        tray.activate(0, 0);
        let mut menu = tray.menu().into_iter();
        for label in ["Открыть", "Выход"] {
            let Some(MenuItem::Standard(item)) = menu.next() else {
                panic!("Missing tray menu item: {label}");
            };
            assert_eq!(item.label, label);
            (item.activate)(&mut tray);
        }
        assert!(menu.next().is_none());
        assert_eq!(
            received.try_iter().collect::<Vec<_>>(),
            [Command::Show, Command::Show, Command::Quit]
        );
    }
}
