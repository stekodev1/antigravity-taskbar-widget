#![cfg_attr(not(test), windows_subsystem = "windows")]

mod app;
mod config;
mod usage;
mod win32_utils;

use app::RunOptions;
use usage::MockScenario;
use win32_utils::wide;
use windows::Win32::UI::WindowsAndMessaging::{MB_ICONINFORMATION, MB_OK, MessageBoxW};
use windows::core::PCWSTR;

fn show_message(title: &str, text: &str) {
    let wide_title = wide(title);
    let wide_text = wide(text);
    unsafe {
        let _ = MessageBoxW(
            None,
            PCWSTR::from_raw(wide_text.as_ptr()),
            PCWSTR::from_raw(wide_title.as_ptr()),
            MB_OK | MB_ICONINFORMATION,
        );
    }
}

fn parse_args() -> (RunOptions, bool) {
    let mut mock = false;
    let mut mock_scenario = MockScenario::Mixed;
    let mut help = false;
    let mut args = std::env::args().skip(1);

    while let Some(arg) = args.next() {
        if arg == "--mock" {
            mock = true;
        } else if arg == "--mock-scenario" {
            if let Some(value) = args.next() {
                mock = true;
                mock_scenario = MockScenario::parse(&value);
            }
        } else if let Some(value) = arg.strip_prefix("--mock-scenario=") {
            mock = true;
            mock_scenario = MockScenario::parse(value);
        } else if arg == "--help" || arg == "-h" || arg == "/?" {
            help = true;
        }
    }

    (
        RunOptions {
            mock,
            mock_scenario,
        },
        help,
    )
}

fn main() {
    let (options, help) = parse_args();
    if help {
        show_message(
            "Antigravity Taskbar Usage",
            "Usage:\n  AntigravityTaskbarUsage.exe [--mock] [--mock-scenario mixed|normal|warning|critical]\n\nLeft-click toggles Gemini / Claude & GPT. Middle-click or double-click refreshes. Right-click opens settings.",
        );
        return;
    }

    if let Err(error) = app::run(options) {
        show_message("Antigravity Taskbar Usage", &error);
    }
}
