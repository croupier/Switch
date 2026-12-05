//! Программа-заглушка: проверяет, что хоткей действительно доходит до действия.
//!
//! Контекст срабатывания приходит в переменных окружения (`QEX_RULE`, `QEX_SPEC`,
//! `QEX_KEYS`, `QEX_AT_MS`), которые подставляет switch-app.

use std::env;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::PathBuf;

fn main() {
    let mut args = env::args().skip(1);
    let mut log: Option<PathBuf> = None;
    let mut popup = false;
    let mut note = String::new();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--log" => log = args.next().map(PathBuf::from),
            "--popup" => popup = true,
            "--note" => note = args.next().unwrap_or_default(),
            "--help" | "-h" => {
                eprintln!("stub [--log <файл>] [--popup] [--note <текст>]");
                return;
            }
            other => note.push_str(other),
        }
    }

    let line = format!(
        "{}  stub pid={} rule={} spec={} keys={} note={}",
        switch_core::journal::stamp(),
        std::process::id(),
        env_or("QEX_RULE", "?"),
        env_or("QEX_SPEC", "?"),
        env_or("QEX_KEYS", "?"),
        note,
    );

    if let Some(path) = log {
        match OpenOptions::new()
            .create(true)
            .append(true)
            .truncate(false)
            .open(&path)
        {
            Ok(mut file) => {
                let _ = writeln!(file, "{line}");
            }
            Err(err) => eprintln!("{line}  (не удалось открыть {}: {err})", path.display()),
        }
    }
    println!("{line}");

    if popup {
        show_popup(&line);
    }
}

fn env_or(key: &str, fallback: &str) -> String {
    env::var(key).unwrap_or_else(|_| fallback.to_string())
}

#[cfg(windows)]
fn show_popup(text: &str) {
    use windows::Win32::UI::WindowsAndMessaging::{
        MB_OK, MB_SETFOREGROUND, MB_TOPMOST, MessageBoxW,
    };
    use windows::core::PCWSTR;

    let wide = to_wide(text);
    let caption = to_wide("QEX Switch: hotkey worked");
    unsafe {
        let _ = MessageBoxW(
            None,
            PCWSTR(wide.as_ptr()),
            PCWSTR(caption.as_ptr()),
            MB_OK | MB_TOPMOST | MB_SETFOREGROUND,
        );
    }
}

#[cfg(not(windows))]
fn show_popup(text: &str) {
    eprintln!("popup: {text}");
}

#[cfg(windows)]
fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}
