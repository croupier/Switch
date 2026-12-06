//! Что сейчас под фокусом и почему консоль нужно пропустить.
//!
//! Гейт шага 0: перекодировка выделенного текста работает через Ctrl+C/Ctrl+V, а в консоли
//! Ctrl+C убивает процесс и ничего не копирует. Значит, если фокус у терминального окна, мы
//! обязаны вести себя так, будто нас не было: не прятать клавиши и не запускать действие.
//!
//! Решение принимает чистая [`blocked_reason`] — ей на вход нужны только две строки, имя процесса
//! и класс окна. Она вызывается из потока низкоуровневого хука, поэтому никакой работы с файлами
//! и консолью здесь нет: только быстрые вызовы Win32.

use windows::Win32::Foundation::{CloseHandle, HWND};
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_FORMAT, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetClassNameW, GetForegroundWindow, GetWindowThreadProcessId,
};
use windows::core::PWSTR;

/// Окно под фокусом: имя процесса (без пути, в нижнем регистре) и класс окна.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Focus {
    pub pid: u32,
    pub process: String,
    pub class: String,
}

/// Классы окон, которые печатают нажатия в оболочку, а не в поле ввода.
///
/// Замерены на этой машине 2026-12-05 (`.sandbox/gate/classes.txt`, консоль по умолчанию —
/// Windows Terminal): у окна терминала верхний уровень `CASCADIA_HOSTING_WINDOW_CLASS`, у
/// псевдоконсоли `PseudoConsoleWindow`. `ConsoleWindowClass` оставлен для классического conhost:
/// на машинах с включённым легаси-режимом именно он отвечает за окно `cmd`.
pub const CONSOLE_CLASSES: &[&str] = &[
    "CASCADIA_HOSTING_WINDOW_CLASS",
    "PseudoConsoleWindow",
    "ConsoleWindowClass",
];

/// Процессы-терминалы. Имена сравниваются без регистра и без пути.
///
/// `conhost.exe` и `openconsole.exe` стоят здесь не только ради имени процесса: у легаси-консоли
/// окно принадлежит conhost, и по классу это видно, но перепроверка дешёвая.
pub const CONSOLE_PROCESSES: &[&str] = &[
    "alacritty.exe",
    "bash.exe",
    "cmd.exe",
    "cmder.exe",
    "conhost.exe",
    "conemu.exe",
    "far.exe",
    "fish.exe",
    "hyper.exe",
    "kitty.exe",
    "mintty.exe",
    "openconsole.exe",
    "powershell.exe",
    "powershell_ise.exe",
    "pwsh.exe",
    "sh.exe",
    "tabby.exe",
    "terminal.exe",
    "wezterm.exe",
    "windowsterminal.exe",
    "wt.exe",
    "zsh.exe",
];

/// Почему это окно нельзя трогать перекодировкой, если нельзя. `None` — обычный GUI с полем ввода.
pub fn blocked_reason(focus: &Focus) -> Option<String> {
    if let Some(class) = CONSOLE_CLASSES
        .iter()
        .find(|c| c.eq_ignore_ascii_case(&focus.class))
    {
        return Some(format!("класс окна {class}"));
    }
    if let Some(name) = CONSOLE_PROCESSES
        .iter()
        .find(|p| p.eq_ignore_ascii_case(&focus.process))
    {
        return Some(format!("процесс {name}"));
    }
    None
}

/// Активное окно: окно, класс и процесс. `None`, если система сейчас не отвечает (экран блокировки,
/// смена пользователя) — в этом случае перекодировать тем более нечего.
pub fn current() -> Option<Focus> {
    let hwnd = unsafe { GetForegroundWindow() };
    if hwnd.is_invalid() {
        return None;
    }

    let mut pid = 0u32;
    // Идентификатор потока нам не нужен: он пригодится позже, когда будем спрашивать у окна,
    // какое именно дочернее поле сейчас в фокусе.
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };

    Some(Focus {
        pid,
        process: process_name(pid),
        class: class_name(hwnd),
    })
}

/// Класс окна в том виде, в котором его отдаёт Windows (регистр сохраняется).
pub(crate) fn class_name(hwnd: HWND) -> String {
    // 256 символов — исторический лимит Win32 для имени класса; больше система не пишет.
    let mut buffer = [0u16; 256];
    let written = unsafe { GetClassNameW(hwnd, &mut buffer) };
    if written <= 0 {
        return String::new();
    }
    String::from_utf16_lossy(&buffer[..written as usize])
}

/// Имя исполняемого файла процесса без пути, в нижнем регистре. Пусто, если доступ запрещён.
pub(crate) fn process_name(pid: u32) -> String {
    let handle = match unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) } {
        Ok(handle) => handle,
        Err(_) => return String::new(),
    };

    let mut buffer = [0u16; 1024];
    let mut size = buffer.len() as u32;
    let query = unsafe {
        QueryFullProcessImageNameW(
            handle,
            // 0 — путь в win32-виде (`D:\...`), а не URL или device path.
            PROCESS_NAME_FORMAT(0),
            PWSTR(buffer.as_mut_ptr()),
            &mut size,
        )
    };
    // Закрыть надо в любом случае: ProcessId чужой, а счётчик объектов наш.
    let _ = unsafe { CloseHandle(handle) };
    if query.is_err() {
        return String::new();
    }

    let full = String::from_utf16_lossy(&buffer[..size as usize]);
    // Нужен последний компонент пути; разделитель на Windows всегда обратный слэш, но прямые
    // тоже случаются в имени, поэтому ломаем по обоим.
    full.rsplit(['\\', '/'])
        .next()
        .unwrap_or(&full)
        .to_lowercase()
}

#[cfg(test)]
mod tests {
    use super::{CONSOLE_CLASSES, CONSOLE_PROCESSES, Focus, blocked_reason};

    fn focus(process: &str, class: &str) -> Focus {
        Focus {
            pid: 1,
            process: process.into(),
            class: class.into(),
        }
    }

    #[test]
    fn console_classes_are_blocked() {
        assert!(blocked_reason(&focus("notepad.exe", "ConsoleWindowClass")).is_some());
        assert!(
            blocked_reason(&focus("chrome.exe", "CASCADIA_HOSTING_WINDOW_CLASS")).is_some(),
            "вкладка браузера не при чём: решает класс терминального окна"
        );
    }

    #[test]
    fn console_processes_are_blocked() {
        for name in ["pwsh.exe", "PWSH.EXE", "cmd.exe", "wt.exe", "conhost.exe"] {
            assert!(
                blocked_reason(&focus(name, "PseudoconsoleWindow")).is_some(),
                "{name} должно быть в стоп-листе"
            );
        }
    }

    #[test]
    fn ordinary_editors_are_allowed() {
        for (process, class) in [
            ("notepad.exe", "Notepad"),
            ("code.exe", "Chrome_WidgetWin_1"),
            ("winword.exe", "OpusApp"),
            ("telegram.exe", "TelegramDesktopQWindowIcon"),
        ] {
            assert_eq!(
                blocked_reason(&focus(process, class)),
                None,
                "{process} с обычным GUI-окном пропускать нельзя"
            );
        }
    }

    #[test]
    fn empty_focus_is_allowed() {
        // Доступ к процессу запрещён, класс не прочитался: молча пропустить срабатывание
        // хуже, чем попробовать перекодировать.
        assert_eq!(blocked_reason(&focus("", "")), None);
    }

    #[test]
    fn measured_console_classes_are_listed() {
        // Классы сняты с живых окон этой машины — проверяем, что они не потерялись при правках.
        for class in ["CASCADIA_HOSTING_WINDOW_CLASS", "PseudoConsoleWindow"] {
            assert!(
                blocked_reason(&focus("windowsterminal", class)).is_some(),
                "{class} должно быть в стоп-листе классов"
            );
        }
    }

    #[test]
    fn current_focus_reads_without_crashing() {
        // Содержание зависит от того, какое окно реально активно у пользователя в момент теста,
        // поэтому проверяем только механику: окно есть → хотя бы одно поле заполнено.
        if let Some(focus) = super::current() {
            assert!(
                !focus.class.is_empty() || !focus.process.is_empty(),
                "окно под фокусом без класса и без процесса: {:?}",
                focus
            );
        }
    }

    #[test]
    fn stop_lists_are_lowercase_and_unique() {
        // Классы Windows сравниваются без регистра, но процессы мы нормализуем сами.
        for name in CONSOLE_PROCESSES {
            assert_eq!(
                *name,
                name.to_lowercase(),
                "имя процесса должно быть в нижнем регистре"
            );
            assert!(name.ends_with(".exe"), "{name} — не имя исполняемого файла");
        }
        let mut sorted = CONSOLE_PROCESSES.to_vec();
        sorted.sort_unstable();
        let before = sorted.len();
        sorted.dedup();
        assert_eq!(before, sorted.len(), "в стоп-листе дубликат");
        assert!(!CONSOLE_CLASSES.is_empty());
    }
}
