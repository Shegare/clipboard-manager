mod clipboard;
mod history;
mod ui;

fn main() -> Result<(), slint::PlatformError> {
    ui::run()
}
