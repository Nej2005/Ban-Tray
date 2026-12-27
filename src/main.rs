#![windows_subsystem = "windows"]
mod canvas;
mod providers;
mod signin;
mod startup;
mod theme;
mod ui;
mod view;

fn main() {
    ui::run();
}
