#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    cboard_desktop_gpui::desktop::run();
}
