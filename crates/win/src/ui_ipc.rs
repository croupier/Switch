//! Запрос к работающему окну настройки из второй копии `switch-ui.exe`.
//!
//! Зачем нужен. Окно одно на сессию, вторую копию не поднимает: мьютекс [`crate::instance`] не
//! отдаст имя. Но аргументы запуска при этом терялись молча — копия поднимала чужое окно по
//! заголовку и выходила, не разобрав `--tab` и `--record` (пункт 2.17 аудита 2026-12-08).
//! Достижимый случай: трей держит окно как ребёнка слушателя, а слушатель после «Сохранить»
//! перезапускает себя и слот забывает, поэтому пункт меню «двойной хоткей» поднимал окно,
//! остававшееся на одиночной вкладке.
//!
//! Почему message-only окно, а не событие Tauri. События (`emit`) живут внутри одного процесса,
//! вторая копия их не слышит. Именованное событие (`SetEvent`) глобально на сессию: его услышит
//! любой слушатель, и передать по нему ничего нельзя. Окно адресуется конкретно — класс
//! `QEX.Switch.settings.ui` в системе ровно у одного окна настройки. Те же соображения и те же
//! приёмы, что в [`crate::ipc`].
//!
//! Что передаётся. Только два бита и pid отправителя, в `wParam` и `lParam`. Указатель через
//! границу процесса не идёт намеренно: память отправителя может умереть раньше, чем получатель её
//! прочитает, а строку в `PostMessageW` пришлось бы аллоцировать в чужом процессе.
//!
//! Идентификатор сообщения берём через `RegisterWindowMessageW`, а не выдумываем `WM_APP+n`:
//! система выдаёт одно и то же число всем процессам, зарегистрировавшим одинаковую строку, поэтому
//! отправителю не нужно знать ничего о получателе.
//!
//! Приёмник живёт вместе с процессом окна и не остановкой наружу: окно настройки не перезапускает
//! себя, а выход процесса снимает окно вместе с нитью.

use std::sync::Arc;
use std::sync::Mutex;
use std::thread;

use switch_core::journal::Journal;

use windows::Win32::Foundation::{
    ERROR_CLASS_ALREADY_EXISTS, GetLastError, HWND, LPARAM, LRESULT, WPARAM,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, FindWindowExW, GetMessageW,
    GetWindowThreadProcessId, HWND_MESSAGE, MSG, PostMessageW, PostQuitMessage, RegisterClassW,
    RegisterWindowMessageW, WM_DESTROY, WNDCLASSW,
};
use windows::core::PCWSTR;

/// Класс окна настройки. Имя — единственное, чем нас находят в другой копии, поэтому менять его
/// можно только вместе со всеми собранными сборками.
const CLASS: &str = "QEX.Switch.settings.ui";

/// Строка для `RegisterWindowMessageW`. Префикс `QEX.` — чтобы не пересечься с чужими
/// зарегистрированными сообщениями.
const REQUEST: &str = "QEX.Switch.settings.request";

/// Биты `lParam`: какую вкладку показать и нужна ли запись.
const BIT_DOUBLE: isize = 1;
const BIT_RECORD: isize = 2;

/// Запрос к открытому окну настройки.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Request {
    /// Показать вкладку «двойной хоткей» вместо «одиночный хоткей».
    pub double: bool,
    /// Сразу начать запись комбинации, не дожидаясь клика по «Записать хоткей».
    pub record: bool,
    /// pid копии, приславшей запрос (`wParam`). Ноль означает, что стукнула не наша копия:
    /// зарегистрировать то же имя сообщения может любая программа.
    pub from: u32,
}

/// Разложить `wParam` и `lParam` в запрос. Отдельная функция нарочно: разбор бит — единственное
/// место, где можно перепутать вкладку с записью, и проверять его можно без окна и без Windows.
fn request_of(wparam: WPARAM, lparam: LPARAM) -> Request {
    Request {
        double: lparam.0 & BIT_DOUBLE != 0,
        record: lparam.0 & BIT_RECORD != 0,
        // `wParam` беззнаковый: отрицательного pid отправителя здесь быть не может (в отличие от
        // `lParam` в [`crate::ipc`], где он со знаком и потому требует `max(0)`).
        from: wparam.0 as u32,
    }
}

/// Обработчик запросов. Как и в [`crate::ipc`], оконная процедура обязана быть свободной функцией,
/// поэтому замыкание лежит в статике: ставит его [`spawn`], вызывает — та же нить, что крутит цикл
/// сообщений.
type Handler = Arc<dyn Fn(Request) + Send + Sync + 'static>;

static HANDLER: Mutex<Option<Handler>> = Mutex::new(None);

/// Id сообщения. Держим, чтобы в процедуре не звать `RegisterWindowMessageW` на каждое сообщение.
static MESSAGE_ID: Mutex<Option<u32>> = Mutex::new(None);

/// Нить приёмника. Храним, чтобы повторный [`spawn`] не оставил в процессе два окна одного класса:
/// отправитель тогда нашёл бы первое попавшееся.
static WORKER: Mutex<Option<thread::JoinHandle<()>>> = Mutex::new(None);

/// Id сообщения в этом процессе. `None` — система отказала в регистрации имени: ноль здесь не
/// «ещё один id», а `WM_NULL`, и `PostMessageW` такое сообщение принимает и молча выбрасывает.
fn request_id() -> Option<u32> {
    let wide: Vec<u16> = REQUEST.encode_utf16().chain(std::iter::once(0)).collect();
    // SAFETY: буфер живёт до конца вызова, строка ASCII-совместима и оканчивается нулём.
    let id = unsafe { RegisterWindowMessageW(PCWSTR(wide.as_ptr())) };
    (id != 0).then_some(id)
}

/// Запустить приёмник запросов. Вызывать один раз на процесс.
///
/// Журнал необязателен: окно обязано работать и без него, но тогда отказ приёмника человеку не
/// увидеть — он просто не получит смену вкладки.
pub fn spawn(on_request: impl Fn(Request) + Send + Sync + 'static, journal: Option<Arc<Journal>>) {
    if WORKER.lock().expect("worker lock poisoned").is_some() {
        // Повторный spawn в том же процессе: окно класса уже одно, а второе `CreateWindowExW`
        // дало бы второе окно того же класса — отправитель нашёл бы первое попавшееся.
        return;
    }
    *HANDLER.lock().expect("handler lock poisoned") = Some(Arc::new(on_request));
    let worker = thread::Builder::new()
        .name("switch-ui-ipc".into())
        .spawn(move || run(journal.as_ref()));
    match worker {
        Ok(handle) => *WORKER.lock().expect("worker lock poisoned") = Some(handle),
        // Нить не поднялась — значит вторая копия не сможет передать запрос, и человек увидит
        // старое поведение: окно поднимется, а вкладка останется прежней. Причина уже в журнале
        // вызывающего, дублировать её здесь нечем.
        Err(_) => *HANDLER.lock().expect("handler lock poisoned") = None,
    }
}

/// Строка в журнал, если журнал открылся.
fn line(journal: Option<&Arc<Journal>>, msg: &str) {
    if let Some(journal) = journal {
        journal.line(msg);
    }
}

/// Поставить окно и крутить его цикл сообщений до конца процесса.
fn run(journal: Option<&Arc<Journal>>) {
    let Some(id) = request_id() else {
        line(
            journal,
            &format!(
                "ui-ipc: система отказала в регистрации сообщения {REQUEST} — запросы к открытому \
                 окну не дойдут, вкладка останется прежней"
            ),
        );
        return;
    };
    *MESSAGE_ID.lock().expect("message id lock poisoned") = Some(id);

    let Ok(module) = (unsafe { GetModuleHandleW(None) }) else {
        forget_id();
        return;
    };
    let wide: Vec<u16> = CLASS.encode_utf16().chain(std::iter::once(0)).collect();
    let class = WNDCLASSW {
        lpfnWndProc: Some(wnd_proc),
        hInstance: module.into(),
        lpszClassName: PCWSTR(wide.as_ptr()),
        ..Default::default()
    };
    // Нулевой код — класс уже зарегистрирован этим процессом: повторный spawn. Окно всё равно
    // нужно создать, поэтому отличаем «уже есть» от настоящей ошибки по последнему коду.
    if unsafe { RegisterClassW(&class) } == 0
        && unsafe { GetLastError() } != ERROR_CLASS_ALREADY_EXISTS
    {
        forget_id();
        return;
    }

    // HWND_MESSAGE — окно без родителя: невидимое, без пункта в панели и без алт-таба, живёт
    // только для перекидывания сообщений.
    let Ok(hwnd) = (unsafe {
        CreateWindowExW(
            Default::default(),
            PCWSTR(wide.as_ptr()),
            PCWSTR(wide.as_ptr()),
            Default::default(),
            0,
            0,
            0,
            0,
            Some(HWND_MESSAGE),
            None,
            Some(module.into()),
            None,
        )
    }) else {
        forget_id();
        return;
    };

    let mut msg = MSG::default();
    // Ноль — WM_QUIT. Отрицательный код — отказ `GetMessageW`, то есть приёмник оглох сам по себе:
    // раньше оба случая выходили из цикла одинаково, и глухой приёмник не отличался от спокойного
    // «никто не стучал».
    let pump_error = loop {
        let got = unsafe { GetMessageW(&mut msg, None, 0, 0) };
        if got.0 > 0 {
            unsafe { DispatchMessageW(&msg) };
            continue;
        }
        break if got.0 == 0 {
            0
        } else {
            // Код ошибки читаем сразу: следующий вызов Windows его перетирает.
            unsafe { GetLastError().0 }
        };
    };
    unsafe {
        let _ = DestroyWindow(hwnd);
    }
    forget_id();
    if pump_error != 0 {
        line(
            journal,
            &format!(
                "ui-ipc: цикл сообщений приёмника оборвался с ошибкой Windows {pump_error} — \
                 запросы к открытому окну больше не дойдут"
            ),
        );
    }
}

/// Снять id: мёртвая пара «id → запрос» в статике выглядела бы как живой приёмник для любого, кто
/// успеет её прочесть.
fn forget_id() {
    *MESSAGE_ID.lock().expect("message id lock poisoned") = None;
}

/// Номер сообщения — наш запрос? Пустая таблица означает, что приёмник ещё не поднялся или уже
/// оглох: тогда обработчик звать нечего, даже если номер совпал бы случайным образом.
fn is_request(msg: u32, known: Option<u32>) -> bool {
    known.is_some_and(|id| msg == id)
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let known = MESSAGE_ID.lock().ok().and_then(|guard| *guard);
    if is_request(msg, known) {
        let handler = HANDLER.lock().map(|g| g.clone()).ok().flatten();
        if let Some(handler) = handler {
            // Паника в обработчике не должна раскручиваться сквозь границу `extern "system"`: за
            // ней контракт Windows без раскрутки. Контроль на старом коде: тест роняет процесс —
            // «thread caused non-unwinding panic», 0xC0000409. О самой панике пишет хук процесса;
            // приёмник остаётся живым и принимает следующие запросы.
            let request = request_of(wparam, lparam);
            let _ =
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || handler(request)));
        }
        return LRESULT(0);
    }
    if msg == WM_DESTROY {
        unsafe { PostQuitMessage(0) };
        return LRESULT(0);
    }
    // SAFETY: всё остальное отдаём стандартной процедуре — иначе окно не получит WM_QUIT.
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

/// Послать запрос работающему окну настройки. Успех — pid получателя. Ошибку возвращаем текстом:
/// вызывающий обязан написать в журнал, почему вкладка не дошла, иначе потеря выглядит как
/// «человек сам щёлкнул не туда».
pub fn post(double: bool, record: bool) -> Result<u32, String> {
    // Отказ регистрации проверяем первым: нулевой id — это `WM_NULL`, `PostMessageW` такое
    // принимает молча, и вызывающий напечатал бы «передано», хотя окно не получило ничего.
    let id = request_id().ok_or_else(|| {
        format!("система отказала в регистрации сообщения {REQUEST} — запрос не отправлен")
    })?;
    let wide: Vec<u16> = CLASS.encode_utf16().chain(std::iter::once(0)).collect();
    // SAFETY: строка UTF-16 с нулём на конце, указатель жив до конца вызова.
    let Ok(hwnd) = (unsafe { FindWindowExW(None, None, PCWSTR(wide.as_ptr()), PCWSTR::null()) })
    else {
        return Err(format!(
            "окно настройки не найдено по классу {CLASS}: значит его нет (или оно запущено из \
             другой учётной записи)"
        ));
    };
    let mut pid = 0u32;
    // SAFETY: читаем pid владельца найденного окна по указателю на локальную переменную.
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    let mut bits = 0isize;
    if double {
        bits |= BIT_DOUBLE;
    }
    if record {
        bits |= BIT_RECORD;
    }
    let from = std::process::id() as usize;
    // SAFETY: PostMessageW только кладёт сообщение в очередь чужого потока.
    unsafe { PostMessageW(Some(hwnd), id, WPARAM(from), LPARAM(bits)) }
        .map_err(|e| format!("PostMessageW: {e}"))?;
    Ok(pid)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Имя сообщения регистрируется и даёт ненулевой id. Ноль означал бы отказ системы, а
    /// `PostMessageW` такое сообщение принимает и молча выбрасывает.
    #[test]
    fn the_request_gets_a_non_zero_id() {
        assert!(
            request_id().is_some(),
            "система обязана выдать id сообщения"
        );
    }

    /// Биты разбираются по отдельности: перепутать вкладку с записью — значит показать человеку
    /// не то поле, которое он просил из трея.
    #[test]
    fn the_two_bits_do_not_confuse_tab_with_recording() {
        let neither = request_of(WPARAM(0), LPARAM(0));
        assert_eq!(
            neither,
            Request {
                double: false,
                record: false,
                from: 0
            }
        );
        assert!(request_of(WPARAM(0), LPARAM(BIT_DOUBLE)).double);
        assert!(!request_of(WPARAM(0), LPARAM(BIT_DOUBLE)).record);
        assert!(request_of(WPARAM(0), LPARAM(BIT_RECORD)).record);
        assert!(!request_of(WPARAM(0), LPARAM(BIT_RECORD)).double);
        let both = request_of(WPARAM(7), LPARAM(BIT_DOUBLE | BIT_RECORD));
        assert_eq!(
            both,
            Request {
                double: true,
                record: true,
                from: 7
            }
        );
    }

    /// Паника в обработчике не уносит приёмник: за границей `extern "system"` раскрутки нет.
    /// После паники следующий запрос должен дойти.
    #[test]
    fn a_panicking_handler_leaves_the_receiver_working() {
        let id = request_id().expect("система дала id");
        *MESSAGE_ID.lock().expect("message id lock poisoned") = Some(id);
        let seen = Arc::new(Mutex::new(Vec::new()));
        let recorder = Arc::clone(&seen);
        *HANDLER.lock().expect("handler lock poisoned") = Some(Arc::new(move |request| {
            if request.double {
                panic!("обработчик паникует")
            }
            recorder.lock().expect("recorder poisoned").push(request);
        }));
        // SAFETY: окно приёмнику не нужно — процедура разбирает только номер сообщения и биты,
        // HWND она при этом не читает.
        let null_hwnd = HWND(std::ptr::null_mut());
        let first = unsafe { wnd_proc(null_hwnd, id, WPARAM(11), LPARAM(BIT_DOUBLE | BIT_RECORD)) };
        let second = unsafe { wnd_proc(null_hwnd, id, WPARAM(12), LPARAM(BIT_RECORD)) };
        *HANDLER.lock().expect("handler lock poisoned") = None;
        forget_id();
        assert_eq!(first.0, 0, "запрос не был принят как обработанный");
        assert_eq!(second.0, 0, "запрос после паники не был принят");
        assert_eq!(
            *seen.lock().expect("recorder poisoned"),
            vec![Request {
                double: false,
                record: true,
                from: 12
            }],
            "после паники обработчик должен получать следующие запросы"
        );
    }

    /// Без зарегистрированного id обработчик не зовётся вовсе: иначе чужое сообщение с случайным
    /// номером получило бы наш запрос как свой.
    #[test]
    fn without_an_id_nothing_is_handed_over() {
        let id = request_id().expect("система дала id");
        assert!(
            !is_request(id, None),
            "мёртвый приёмник не принимает запросы"
        );
        assert!(is_request(id, Some(id)), "свой номер — запрос");
        assert!(!is_request(id + 1, Some(id)), "чужой номер — не запрос");
    }
}
