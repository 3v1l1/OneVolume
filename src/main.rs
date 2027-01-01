mod app;
mod backend;
#[cfg(test)]
mod config;
mod diagnostics;
mod state;
mod ui;

fn main() {
    app::run();
}
