//! Сообщение-окно, которое становится владельцем содержимого буфера обмена, плюс поиск уже
//! открытого окна по заголовку.
//!
//! `OpenClipboard` принимает окно; после `EmptyClipboard` именно оно считается владельцем данных,
//! которым мы распорядились. Если передать `NULL`, Windows «привязывает буфер к текущей задаче»,
//! и окно для служебных сообщений (`WM_DESTROYCLIPBOARD`, `WM_RENDERALLFORMATS`) отсутствует.
//! Практический эффект мы поймали тестами 2026-12-05: запись проходила без ошибки, а следующее
//! чтение того же процесса отдавало пустое перечисление форматов — то есть снимок буфера оказывался
//! пустым при полном-то содержимом. С реальным окном-владельцем такой гонки нет.
//!
//! Окно создаётся на каждый поток, который трогает буфер, и живёт до выхода потока: вместе с ним
//! система освободит и данные, которые мы в буфер положили. Сообщения мы не разбираем и цикл
//! сообщений этого окна не крутим — содержимое мы отдаём сразу, отложенная отрисовка нам не нужна,
//! а очередь сообщений у окна без pumping просто растёт до выхода процесса.

use std::iter::once;
use std::sync::OnceLock;

use windows::Win32::Foundation::{GetLastError, HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, CreateWindowExW, DefWindowProcW, FindWindowW, GA_ROOT, GetAncestor,
    GetForegroundWindow, GetWindowThreadProcessId, HWND_MESSAGE, RegisterClassW, SW_RESTORE,
    SetForegroundWindow, ShowWindow, WINDOW_STYLE, WNDCLASSW,
};
use windows::core::PCWSTR;

/// «Имя класса уже занято» — единственный отказ регистрации, при котором окно всё равно создастся:
/// класс в процессе есть, просто зарегистрирован не этим вызовом.
const CLASS_ALREADY_EXISTS: u32 = 1410;

/// Имя класса и заголовок: оба видны только в инспекторе окон, но должны быть узнаваемы.
const CLASS_NAME: &str = "QEX.Switch.ClipboardOwner";
const WINDOW_TITLE: &str = "QEX Switch clipboard owner";

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(once(0)).collect()
}

/// Всё, что нужно окну-владельцу: система обрабатывает сообщения сама, своих мы не заводим.
unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // SAFETY: вызов из кода Windows, контракт WNDPROC соблюдён — возвращаем то, что скажет система.
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

/// Окно-владелец буфера обмена **этого потока**, либо причина отказа.
///
/// Хранить окно на весь процесс нельзя, и вот почему: `OpenClipboard` требует, чтобы окно
/// принадлежало вызывающему потоку. Проверено на этой машине (2026-12-05): окно, созданное в одном
/// потоке и переданное в другом, даёт `ERROR_INVALID_WINDOW_HANDLE (0x80070578)` — буфер не
/// открывается вовсе. Поэтому окно локальное для потока, а класс окна общий: регистрация класса
/// процессу не мешает.
///
/// Отказ больше не превращается в `NULL`-владельца. С `NULL` Windows некому считать владельцем, и
/// запись проходит без ошибки, а следующее чтение того же процесса отдаёт пустое перечисление
/// форматов — то есть содержимое теряется молча. Честный отказ с причиной в журнале лучше тихой
/// порчи буфера (пункт 2.13 аудита 2026-12-08).
pub fn owner() -> Result<HWND, String> {
    thread_local! {
        // None — окно ещё не пытались создать; Some(_) — пытались, и результат за нами на этот поток.
        static OWNER: std::cell::RefCell<Option<Result<HWND, String>>> = const {
            std::cell::RefCell::new(None)
        };
    }
    OWNER.with(|slot| {
        let mut slot = slot.borrow_mut();
        if slot.is_none() {
            *slot = Some(create());
        }
        slot.as_ref().unwrap().clone()
    })
}

fn create() -> Result<HWND, String> {
    register_class()?;
    let class = wide(CLASS_NAME);
    let title = wide(WINDOW_TITLE);
    // SAFETY: модуль текущего процесса; строки UTF-16 с завершающим нулём живут до конца вызова.
    let module = unsafe { GetModuleHandleW(None) }
        .map_err(|err| format!("GetModuleHandleW отказался: {err}"))?;
    // SAFETY: класс зарегистрирован, HWND_MESSAGE делает окно служебным (не видно ни в одном
    // списке окон), геометрия для такого окна не значащая.
    let hwnd = unsafe {
        CreateWindowExW(
            Default::default(),
            PCWSTR(class.as_ptr()),
            PCWSTR(title.as_ptr()),
            WINDOW_STYLE(0),
            0,
            0,
            0,
            0,
            Some(HWND_MESSAGE),
            None,
            Some(HINSTANCE(module.0)),
            None,
        )
    };
    match hwnd {
        Ok(hwnd) => Ok(hwnd),
        Err(err) => {
            // SAFETY: код Win32 читаем сразу за отказом и в том же потоке.
            let code = unsafe { GetLastError().0 };
            Err(format!(
                "CreateWindowExW для класса {CLASS_NAME} отказался: {err} (Windows {code})"
            ))
        }
    }
}

/// Класс окна регистрируем один раз на процесс: повторный `RegisterClassW` с тем же именем
/// возвращает 0 («имя уже занято»), и окно перестало бы создаваться на втором потоке.
///
/// Причина отказа возвращается текстом, а не `false`: раньше отказ — и «имя занято», и настоящая
/// ошибка Windows — выглядел одинаково, и буфер тихо уходил на `NULL`-владельца.
fn register_class() -> Result<(), String> {
    static REGISTERED: OnceLock<Result<(), String>> = OnceLock::new();
    REGISTERED
        .get_or_init(|| {
            let class = wide(CLASS_NAME);
            // SAFETY: модуль — это мы сами.
            let Ok(module) = (unsafe { GetModuleHandleW(None) }) else {
                return Err(
                    "GetModuleHandleW отказался — класс окна не зарегистрирован".to_string(),
                );
            };
            let template = WNDCLASSW {
                lpfnWndProc: Some(wnd_proc),
                hInstance: HINSTANCE(module.0),
                lpszClassName: PCWSTR(class.as_ptr()),
                ..Default::default()
            };
            // SAFETY: структура заполнена по полям.
            let atom = unsafe { RegisterClassW(&template) };
            if atom != 0 {
                return Ok(());
            }
            // SAFETY: код Win32 читаем сразу за отказом и в том же потоке.
            let code = unsafe { GetLastError().0 };
            if code == CLASS_ALREADY_EXISTS {
                // Имя в процессе уже занято — значит класс зарегистрирован, и окно создастся.
                // Свои сообщения мы всё равно не разбираем (см. [`wnd_proc`]), поэтому чужая
                // процедура здесь не мешает.
                return Ok(());
            }
            Err(format!(
                "RegisterClassW для {CLASS_NAME} отказался (Windows {code})"
            ))
        })
        .clone()
}

/// Заголовок окна настройки. По нему [`raise_by_title`] находит открытое окно, а названо окно в
/// `crates/ui/tauri.conf.json` — Tauri читает заголовок оттуда, поэтому совпадение здесь на нашей
/// совести. Нужна общая константа: поднимают окно и второй экземпляр самого окна, и трей, а
/// расхождение строк превратилось бы в молчаливый отказ по клику.
pub const SETTINGS_TITLE: &str = "qexSwitcher · запись хоткея";

/// Поднять уже открытое окно с таким заголовком: `true` — окно найдено.
///
/// Нужен второму экземпляру окна настройки: мьютекс занят, нового окна не будет, и единственный
/// вежливый исход — показать существующее, иначе клик по меню выглядит молчаливым отказом. Нужен
/// и трею: по требованию человека 2026-12-06 повторный пункт меню не должен ничего объяснять
/// всплывашкой, он должен просто вернуть открытое окно на передний план.
///
/// Ограничение, о котором стоит знать: Windows разрешает передать передний план только процессу,
/// который сам сейчас на переднем плане или получил на это право. Поэтому окно может не выйти из-за
/// чужого — тогда остаётся `SW_RESTORE` (из свёрнутого оно выходит всегда) и поиск по Alt+Tab.
pub fn raise_by_title(title: &str) -> bool {
    let title = wide(title);
    // SAFETY: строка UTF-16 с завершающим нулём живёт до конца вызова; пустой указатель класса
    // означает «искать по любому классу» — это документированное поведение FindWindowW, которое она
    // отдаёт ошибкой, когда окна нет.
    let Ok(hwnd) = (unsafe { FindWindowW(PCWSTR::null(), PCWSTR(title.as_ptr())) }) else {
        return false;
    };
    // SAFETY: hwnd получен от системы для существующего верхнеуровневого окна нашего пользователя.
    unsafe {
        let _ = ShowWindow(hwnd, SW_RESTORE);
        SetForegroundWindow(hwnd).as_bool()
    }
}

/// Разрешить процессу `pid` показать своё окно на переднем плане: `true` — разрешение выдано.
///
/// Нужен тому, кто запускает окно из фона (трей слушателя): без разрешения Windows вправе оставить
/// новое окно под другими, и человек не увидит ни окна, ни отказа — только молчание по клику.
/// Разрешение выдаётся конкретному идентификатору процесса и действует до следующей смены
/// переднего плана, поэтому зовём его сразу после запуска ребёнка, до создания им окна.
pub fn allow_foreground(pid: u32) -> bool {
    // SAFETY: pid — идентификатор только что запущенного нами процесса; вызов ничего не читает из
    // чужой памяти, а передаёт право.
    unsafe { AllowSetForegroundWindow(pid).is_ok() }
}

/// Под передним планом окно `hwnd` или что-то внутри него?
///
/// Нужно окну настройки, чтобы отличать настоящую потерю фокуса от служебной. Дело в том, что
/// содержимое вебвью живёт в дочернем окне, созданном процессом `msedgewebview2.exe`: когда
/// активация уходит на него, верхнеуровневое окно формально неактивно, а человек по-прежнему
/// работает с нашим окном. Сверять идентификатор процесса нельзя — у дочернего окна он чужой, —
/// поэтому приводим окно переднего плана к его верхнему уровню и сравниваем с нашим.
///
/// `false` и когда переднего плана нет вовсе (экран блокировки, смена пользователя): в таком
/// состоянии перехват клавиатуры держать нельзя, и пусть зовущий прервёт запись.
pub fn foreground_within(hwnd: HWND) -> bool {
    // SAFETY: обе функции только читают состояние системы; указатели не сохраняем.
    unsafe {
        let fg = GetForegroundWindow();
        if fg.is_invalid() {
            return false;
        }
        let root = GetAncestor(fg, GA_ROOT);
        !root.is_invalid() && root == hwnd
    }
}

/// Что сейчас под передним планом: идентификатор процесса, имя и класс окна — для журнала. Пустая
/// строка, если система не отвечает.
pub fn foreground_note() -> String {
    // SAFETY: `GetForegroundWindow` не требует входных данных.
    let fg = unsafe { GetForegroundWindow() };
    if fg.is_invalid() {
        return "переднего плана нет".to_string();
    }
    let mut pid = 0u32;
    // SAFETY: идентификатор процесса Windows пишет в выделенную нами переменную.
    unsafe { GetWindowThreadProcessId(fg, Some(&mut pid)) };
    let name = crate::focus::process_name(pid);
    let class = crate::focus::class_name(fg);
    format!("pid {pid}, {name}, {class}")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Окно-владелец обязано создаваться: без него буфер уходит на `NULL`-владельца, а это тихая
    /// потеря записанных данных. Заодно проверяем, что повторный вызов отдаёт то же окно, а
    /// повторная регистрация класса не отваливается.
    #[test]
    fn the_owner_window_is_created_and_stays_the_same() {
        let first = owner().expect("окно-владелец не создалось");
        let second = owner().expect("повторный вызов отказал");
        assert_eq!(first, second, "окно на поток меняется от вызова к вызову");
        assert!(
            register_class().is_ok(),
            "повторная регистрация класса должна быть без отказа"
        );
    }
}
