#![windows_subsystem = "windows"]
//! Диагностический прогон: тот же хук и тот же поток, что в окне настройки, но без Tauri.
//!
//! Нужен, чтобы отличить «низкий хук не работает в GUI-подсистеме» от «его душит рантайм
//! WebView2». Собирается отдельно: `cargo build --release -p switch-ui --example hook-probe`.
//! Запуск: `target\release\examples\hook-probe.exe 20000` — 20 с пишет все события в
//! `.sandbox\hook-probe.log`, ничего не прячет.

use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use switch_core::input::{Control, EventHandler, InputBackend};
use switch_core::journal::Journal;

fn main() {
    let ms: u64 = std::env::args()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(20_000);
    let journal = Journal::open(
        std::path::PathBuf::from(r"D:\___Dev\QEX\Switch\.sandbox\hook-probe.log"),
        false,
    )
    .expect("журнал пробы не открыт");
    journal.line(&format!(
        "probe: старт pid {}, лимит {ms} мс",
        std::process::id()
    ));

    let (tx, rx) = mpsc::channel::<switch_core::input::KeyEvent>();
    let handler: EventHandler = std::sync::Arc::new(std::sync::Mutex::new(move |ev| {
        let _ = tx.send(ev);
        Control::Pass
    }));

    let journal_thread = Journal::open(
        std::path::PathBuf::from(r"D:\___Dev\QEX\Switch\.sandbox\hook-probe.log"),
        false,
    )
    .expect("журнал пробы не открыт");

    thread::scope(|scope| {
        scope.spawn(move || {
            let mut backend = switch_win::hook::KeyboardHook::new();
            journal_thread.line("probe: listen вызван");
            let result = backend.listen(handler);
            journal_thread.line(&format!("probe: listen вернулся: {result:?}"));
        });
        let started = Instant::now();
        let mut seen = 0u32;
        while started.elapsed() < Duration::from_millis(ms) {
            if let Ok(ev) = rx.recv_timeout(Duration::from_millis(200)) {
                seen += 1;
                journal.line(&format!(
                    "probe: {} {}{}",
                    ev.key.display(),
                    if ev.down { "вниз" } else { "вверх" },
                    if ev.injected { " синт." } else { "" }
                ));
            }
        }
        journal.line(&format!("probe: событий {seen}, снимаем хук"));
        switch_win::hook::quit();
        thread::sleep(Duration::from_millis(300));
        switch_win::hook::quit();
    });
}
