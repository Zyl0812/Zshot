//! Zshot: a screenshot tool that waits in the tray.

#![windows_subsystem = "windows"]

mod app;
mod capture;
mod cli;
mod config;
mod editor;
mod error;
mod geom;
mod hotkey;
mod image;
mod net;
mod ocr;
mod overlay;
mod perf;
mod pin;
mod platform;
mod png_codec;
mod render;
mod settings;
mod simd;
mod text_field;
mod translate;
mod ui;
mod update;
mod worker;

fn main() {
    platform::set_dpi_aware();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let code = if args.is_empty() {
        app::run()
    } else {
        platform::attach_console();
        cli::run(&args)
    };
    std::process::exit(code.into());
}
