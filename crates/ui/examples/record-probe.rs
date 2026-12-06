#![windows_subsystem = "windows"]
//! Диагностический прогон: настоящий конвейер записи (`record::record` со `Capture::Consume`), но
//! без Tauri и WebView2. Нужен, чтобы отличить «запись глуха из-за рантайма окна настройки» от
//! «запись глуха сама по себе». Запуск: `target\release\examples\record-probe.exe 15000`.
//!
//! Собран как пример, чтобы не тащить диагностику в релизный бинарник:
//! `cargo build --release -p switch-ui --example record-probe`.

use std::time::Duration;

use switch_core::journal::Journal;
use switch_core::record::{Capture, Note, record};

fn main() {
    let ms: u64 = std::env::args()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(15_000);
    let journal = Journal::open(
        std::path::PathBuf::from(r"D:\___Dev\QEX\Switch\.sandbox\record-probe.log"),
        false,
    )
    .expect("журнал пробы не открыт");
    journal.line(&format!(
        "recprobe: старт pid {}, ждём нажатий {ms} мс",
        std::process::id()
    ));

    // Сторож: без него проба висит до общего таймаута рекордера (120 с), удерживая перехват всей
    // клавиатуры — если человек ничего не нажал.
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(ms));
        switch_win::hook::quit();
    });

    let outcome = record(
        &mut switch_win::hook::KeyboardHook::new(),
        switch_win::hook::quit,
        Capture::Consume,
        &mut |note: Note| journal.line(&format!("recprobe: {note:?}")),
    );
    let calls = switch_win::hook::call_count();
    let (exit, err, from, to) = switch_win::hook::pump_state();
    journal.line(&format!(
        "recprobe: итог {outcome:?}, хук вызван {calls} раз, цикл жил {} мс, выход {exit} (ошибка {err})",
        to.saturating_sub(from)
    ));
}
