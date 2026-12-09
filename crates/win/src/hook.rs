//! Низкоуровневая клавиатурная мышь Windows: `WH_KEYBOARD_LL`.
//!
//! `RegisterHotKey` не подходит: он не различает левый и правый модификаторы и не умеет
//! двойные нажатия, а события приходят только в оконную процедуру.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

use switch_core::input::{BackendError, Control, EventHandler, InputBackend, KeyEvent, now_ms};
use windows::Win32::Foundation::{GetLastError, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Memory::{QUOTA_LIMITS_HARDWS_MIN_ENABLE, SetProcessWorkingSetSizeEx};
use windows::Win32::System::Registry::{
    HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RRF_RT_REG_SZ, RegGetValueW,
};
use windows::Win32::System::Threading::{
    GetCurrentProcess, GetCurrentThread, GetCurrentThreadId, HIGH_PRIORITY_CLASS, SetPriorityClass,
    SetThreadPriority, THREAD_PRIORITY_HIGHEST,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DispatchMessageW, GetMessageW, KBDLLHOOKSTRUCT, LLKHF_EXTENDED, LLKHF_INJECTED,
    LLKHF_UP, MSG, PostQuitMessage, PostThreadMessageW, SetWindowsHookExW, TranslateMessage,
    UnhookWindowsHookEx, WH_KEYBOARD_LL, WM_QUIT,
};
use windows::core::PCWSTR;

use crate::vk;

const HC_ACTION: i32 = 0;

// Процедура хука обязана быть свободной функцией, поэтому обработчик лежит в статике.
// Это же ограничивает процесс одним экземпляром хука.
static HANDLER: Mutex<Option<EventHandler>> = Mutex::new(None);

// Поток с циклом сообщений: PostQuitMessage работает только «из себя», поэтому для остановки
// из другого потока нужен идентификатор этого потока.
static HOOK_THREAD: AtomicU32 = AtomicU32::new(0);

// Просьба выйти, поданная до того, как поток хука успел опубликовать свой идентификатор. Без неё
// `quit()` находит в `HOOK_THREAD` ноль, ничего не отправляет — и цикл сообщений садится в
// `GetMessageW` навсегда, унося с собой процесс, который его ждёт. Флаг снимается атомарно при
// входе в цикл; если `quit()` позвали при снятом хуке, следующий `listen` в этом процессе выйдет
// сразу — такого вызова нет: после `stop_listen()` процесс либо завершается, либо перезапускается
// копией себя.
static QUIT_REQUESTED: AtomicBool = AtomicBool::new(false);

// Диагностика одной записи: цикл может отработать все две минуты молча, а может выйти в первую
// миллисекунду. По журналу эти два случая неотличимы — оба дают «событий не было», — поэтому
// держим причину выхода и границы жизни цикла.
//
// Причина: 0 — цикл ещё не завершался, 1 — `GetMessageW` вернул 0 (в очереди висит WM_QUIT),
// 2 — `GetMessageW` вернул отрицательный код (настоящая ошибка, код в `PUMP_ERR`),
// 3 — отказал `SetWindowsHookExW`, 4 — просьба выйти пришла до входа в цикл (`QUIT_REQUESTED`).
static PUMP_EXIT: AtomicU32 = AtomicU32::new(0);
static PUMP_ERR: AtomicU32 = AtomicU32::new(0);
static PUMP_FROM: AtomicU64 = AtomicU64::new(0);
static PUMP_TO: AtomicU64 = AtomicU64::new(0);

#[derive(Default)]
pub struct KeyboardHook;

impl KeyboardHook {
    pub fn new() -> Self {
        Self
    }
}

impl InputBackend for KeyboardHook {
    fn listen(&mut self, on_event: EventHandler) -> Result<(), BackendError> {
        *HANDLER.lock().expect("handler lock poisoned") = Some(on_event);
        let result = unsafe { pump_messages() };
        if let Ok(mut guard) = HANDLER.lock() {
            *guard = None;
        }
        result
    }
}

/// Снимает хук, завершая `listen` в другом потоке. Безопасно звать и без активного хука.
pub fn quit() {
    // Флаг ставим раньше чтения идентификатора: пока поток хука не опубликовал свой id, отправлять
    // `WM_QUIT` некуда, и просьбу подхватит сам цикл на входе.
    QUIT_REQUESTED.store(true, Ordering::SeqCst);
    let id = HOOK_THREAD.load(Ordering::SeqCst);
    if id != 0 {
        unsafe {
            let _ = PostThreadMessageW(id, WM_QUIT, WPARAM(0), LPARAM(0));
        }
    }
}

/// Пол рабочего набора, ниже которого процессу не позволено опускаться, и потолок.
///
/// 12 МБ — по замеру стенда 2026-12-08: слушатель держит 13.13 МБ, то есть закрепляем ровно то, что
/// он и так использует, а не наращиваем запас. Потолок в 192 МБ на практике не наступает (полный
/// снимок буфера с HTML весит килобайты), но без него вызов считается неполным.
const WS_MIN: usize = 12 * 1024 * 1024;
const WS_MAX: usize = 192 * 1024 * 1024;

/// Поднять приоритет прослушивания: класс процесса, приоритет нити хука, запрет системе срезать
/// рабочий набор процесса. Возвращает строки для журнала: по одной на каждый вызов плюс строка про
/// лимит колбэка.
///
/// Зачем это нужно. На машине с дефицитом ОЗУ нить `listen` висит в `GetMessageW` часами (замер
/// стенда: 0 с CPU за 8.5 ч работы), балансировщик памяти срезает её рабочий набор, страницы кода
/// уходят в файл подкачки, и первое же нажатие превращается в серию жёстких фолатов. Колбэк
/// `WH_KEYBOARD_LL` обязан вернуть управление за `LowLevelHooksTimeout`, а по истечении этого
/// времени Windows **молча снимает хук**. Дальше выглядит как «программа перестала реагировать»:
/// иконка в трее живая, а клавиши до нас не доходят — ни хоткей, ни двойное нажатие, ни
/// переключение раскладки капсом, потому что всё это висит на одном хуке. Фактический лимит пишем
/// в журнал той же функцией: на стенде 2026-12-08 20:27 в HKCU лежит 3000 мс, тогда как без
/// параметра действует системные 300 мс — на машине с дефицитом ОЗУ эта разница и решает.
///
/// Вызываем с нити слушателя перед `listen`, иначе `SetThreadPriority` поднял бы приоритет той
/// нити, которая только запускает программу.
///
/// Про границу закрепления: `QUOTA_LIMITS_HARDWS_MIN_ENABLE` мешает системе убирать страницы
/// самой, по нехватке памяти. Прямой приказ сжать набор работает и поверх него — замер стенда
/// 2026-12-08: после `EmptyWorkingSet` рабочий набор упал с 13.13 МБ до 1.91 МБ при минимуме 12 МБ,
/// и слушатель выжил. То есть минимум закрывает ровно тот сценарий, который и ломался, — фоновое
/// сжатие, а не принудительную чистку.
///
/// Замечание о цене: закреплённый минимум — это 12 МБ, которые не отдадут другим при дефиците
/// памяти. Для перехвата клавиатуры это осознанный размен: без резидентного кода программа не делает
/// ничего, а 12 МБ на машине, где помещается браузер, — та же цена, что и одна лишняя вкладка.
pub fn raise_priority() -> Vec<String> {
    let mut notes = Vec::new();
    unsafe {
        let me = GetCurrentProcess();
        let done = |ok: windows::core::Result<()>| if ok.is_ok() { "да" } else { "нет" };
        let class = SetPriorityClass(me, HIGH_PRIORITY_CLASS);
        notes.push(format!(
            "класс процесса High: {} (ошибка {})",
            done(class),
            last_error()
        ));
        let thread = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST);
        notes.push(format!(
            "приоритет нити хука Highest: {} (ошибка {})",
            done(thread),
            last_error()
        ));
        let ws = SetProcessWorkingSetSizeEx(me, WS_MIN, WS_MAX, QUOTA_LIMITS_HARDWS_MIN_ENABLE);
        notes.push(format!(
            "рабочий набор закреплён от {} МБ до {} МБ: {} (ошибка {})",
            WS_MIN / (1024 * 1024),
            WS_MAX / (1024 * 1024),
            done(ws),
            last_error()
        ));
        notes.push(hooks_timeout_note());
    }
    notes
}

/// Сколько миллисекунд Windows даёт колбэку `WH_KEYBOARD_LL`. Пишем в журнал рядом с приоритетом:
/// на слабой машине именно это число решает, через сколько промедления хук снимут молча. Параметр
/// встречается и REG_DWORD, и REG_SZ, поэтому пробуем оба типа; если параметра нет, отвечаем про
/// системные 300 мс.
fn hooks_timeout_note() -> String {
    const KEY: &str = r"Control Panel\Desktop";
    const VALUE: &str = "LowLevelHooksTimeout";
    let key: Vec<u16> = KEY.encode_utf16().chain(std::iter::once(0)).collect();
    let name: Vec<u16> = VALUE.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        let mut ms: u32 = 0;
        let mut size = std::mem::size_of::<u32>() as u32;
        let status = RegGetValueW(
            HKEY_CURRENT_USER,
            PCWSTR(key.as_ptr()),
            PCWSTR(name.as_ptr()),
            RRF_RT_REG_DWORD,
            None,
            Some(&mut ms as *mut u32 as *mut _),
            Some(&mut size),
        );
        if status.is_ok() {
            return format!("лимит колбэка хука: HKCU\\{KEY}\\{VALUE} = {ms} мс");
        }
        let mut buf = [0u16; 16];
        let mut size = std::mem::size_of_val(&buf) as u32;
        let status = RegGetValueW(
            HKEY_CURRENT_USER,
            PCWSTR(key.as_ptr()),
            PCWSTR(name.as_ptr()),
            RRF_RT_REG_SZ,
            None,
            Some(buf.as_mut_ptr() as *mut _),
            Some(&mut size),
        );
        if status.is_ok() {
            // size — длина в байтах вместе с завершающим NUL.
            let chars = (size as usize / 2).saturating_sub(1);
            let raw = String::from_utf16_lossy(&buf[..chars.min(buf.len())]);
            return format!("лимит колбэка хука: HKCU\\{KEY}\\{VALUE} = {raw} мс (строкой)");
        }
        format!("лимит колбэка хука: HKCU\\{KEY}\\{VALUE} не задан → действуют системные 300 мс")
    }
}

/// Код последней ошибки, если вызов упал: `GetLastError` имеет смысл читать только сразу за
/// отказом, и читать его надо внутри `unsafe`-блока вызывающего.
#[allow(unsafe_op_in_unsafe_fn)]
unsafe fn last_error() -> u32 {
    unsafe { GetLastError().0 }
}

unsafe fn pump_messages() -> Result<(), BackendError> {
    unsafe {
        PUMP_EXIT.store(0, Ordering::SeqCst);
        PUMP_ERR.store(0, Ordering::SeqCst);
        let mut msg = MSG::default();
        let module = GetModuleHandleW(None).map_err(|e| BackendError::Listen(e.to_string()))?;
        let Ok(hook) = SetWindowsHookExW(WH_KEYBOARD_LL, Some(hook_proc), Some(module.into()), 0)
        else {
            PUMP_EXIT.store(3, Ordering::SeqCst);
            PUMP_ERR.store(GetLastError().0, Ordering::SeqCst);
            return Err(BackendError::Listen(
                "SetWindowsHookExW(WH_KEYBOARD_LL) отказался".to_string(),
            ));
        };
        HOOK_THREAD.store(GetCurrentThreadId(), Ordering::SeqCst);
        PUMP_FROM.store(now_ms(), Ordering::SeqCst);
        // Просьба выйти могла прийти до публикации идентификатора: тогда `quit()` нашёл в статике
        // ноль, отправить WM_QUIT было некуда, и цикл сел бы в `GetMessageW` навсегда. Снимаем флаг
        // атомарно: если просьба уже здесь — выходим сами, если придёт после этой точки — она дойдёт
        // до очереди как WM_QUIT.
        if QUIT_REQUESTED.swap(false, Ordering::SeqCst) {
            PUMP_EXIT.store(4, Ordering::SeqCst);
        } else {
            loop {
                let got = GetMessageW(&mut msg, None, 0, 0);
                if got.0 == 0 {
                    // Отрицательный код — это ошибка, а не «конец работы»; раньше оба случая выходили
                    // из цикла молча и возвращали Ok, поэтому сорванный хук выглядел как спокойный
                    // итог «никто не нажимал».
                    PUMP_EXIT.store(1, Ordering::SeqCst);
                    break;
                }
                if got.0 < 0 {
                    PUMP_EXIT.store(2, Ordering::SeqCst);
                    PUMP_ERR.store(GetLastError().0, Ordering::SeqCst);
                    break;
                }
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        PUMP_TO.store(now_ms(), Ordering::SeqCst);
        let _ = UnhookWindowsHookEx(hook);
        HOOK_THREAD.store(0, Ordering::SeqCst);
    }
    // Код 2 — отказ `GetMessageW`. Раньше он, как и штатный WM_QUIT, возвращал `Ok(())`, и сорванный
    // хук выглядел для вызывающего спокойным «никто не нажимал»: процесс выходил с кодом 0, в
    // журнале ни строки, а человек остаётся с иконкой в трее, которая ничего не перехватывает.
    let exit = PUMP_EXIT.load(Ordering::SeqCst);
    if exit == 2 {
        return Err(BackendError::Listen(format!(
            "цикл сообщений хука оборвался: GetMessageW с ошибкой Windows {}",
            PUMP_ERR.load(Ordering::SeqCst)
        )));
    }
    Ok(())
}

/// Обработчик живёт в своём мьютексе, чтобы хук не держал блокировку статика во время
/// сопоставления правил.
fn dispatch(event: KeyEvent) -> Control {
    let Ok(guard) = HANDLER.lock() else {
        return Control::Pass;
    };
    let Some(handler) = guard.clone() else {
        return Control::Pass;
    };
    drop(guard);
    // Паника в обработчике отравила мьютекс. Без восстановления хук глох насовсем: каждое
    // следующее событие получало спокойный `Control::Pass`, и вызывающий видел «никто не нажимал»
    // вместо падающей перекодировки — тот же ложный успех, ради которого панику здесь ловят
    // (пункт 2.14 аудита). Контроль на старом коде: тест падает на 1 вместо 2.
    let mut on_event = match handler.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    on_event(event)
}

/// `LRESULT(1)` — когда событие решено спрятать; `Control::Stop` дополнительно завершает
/// цикл сообщений этого потока, и хук снимается.
unsafe extern "system" fn hook_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    // Паника в обработчике не должна раскручиваться сквозь границу `extern "system"`: за ней
    // контракт Windows без раскрутки, и уход паники означал бы abort — процесс без дописанного
    // журнала и с открытым буфером обмена (пункт 2.14 аудита 2026-12-08). Контроль на старом
    // коде: тест не падает ассертом, а роняет процесс — «thread caused non-unwinding panic»,
    // код выхода 0xC0000409. О самой панике пишет хук процесса (`install_panic_hook` в
    // приложении), здесь только не даём ей унести процесс: клавиша уходит дальше по цепочке,
    // чужой Ctrl+C остаётся чужим.
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe {
        hook_body(code, wparam, lparam)
    }));
    outcome.unwrap_or_else(|_| unsafe { CallNextHookEx(None, code, wparam, lparam) })
}

unsafe fn hook_body(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION {
        let kb = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
        if let Some(key) = vk::decode(kb.vkCode, kb.flags.contains(LLKHF_EXTENDED)) {
            let event = KeyEvent {
                key,
                down: !kb.flags.contains(LLKHF_UP),
                injected: kb.flags.contains(LLKHF_INJECTED),
                at_ms: now_ms(),
            };
            match dispatch(event) {
                Control::Pass => {}
                Control::Consume => return LRESULT(1),
                Control::Stop => {
                    unsafe { PostQuitMessage(0) };
                    return LRESULT(1);
                }
            }
        }
    }
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::mpsc;
    use std::time::Duration;
    use windows::Win32::UI::WindowsAndMessaging::KBDLLHOOKSTRUCT_FLAGS;

    /// Очередь на тесты хука: они делят статик `HANDLER`. `listen` записывает в него свой
    /// обработчик, а на выходе стирает, поэтому без очереди тест паникующего обработчика ловит
    /// `None` вместо своего и молча получает «клавиша ушла дальше». Замерено 2026-12-09: 3 прогона
    /// из 6 с `left: 1` вместо 2. Блокировка переживает панику соседа через `into_inner`.
    static TEST_TURN: Mutex<()> = Mutex::new(());

    fn take_turn() -> std::sync::MutexGuard<'static, ()> {
        TEST_TURN
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Просьба выйти, поданная до старта прослушивания, не должна теряться: иначе поток с циклом
    /// сообщений садится в `GetMessageW` навсегда, а вызывающий везёт его вместе с процессом.
    #[test]
    fn a_quit_before_the_loop_starts_ends_listen_at_once() {
        let _turn = take_turn();
        quit();
        let (tx, rx) = mpsc::channel();
        let listener = std::thread::spawn(move || {
            let handler: EventHandler = Arc::new(Mutex::new(|_: KeyEvent| Control::Pass));
            let mut hook = KeyboardHook::new();
            let _ = tx.send(hook.listen(handler).is_ok());
        });
        let ok = rx
            .recv_timeout(Duration::from_secs(10))
            .expect("listen не завершился после просьбы выйти");
        assert!(ok, "listen вернул ошибку вместо раннего выхода");
        listener.join().expect("поток слушателя паниковал");
        assert_eq!(HOOK_THREAD.load(Ordering::SeqCst), 0);
        assert_eq!(PUMP_EXIT.load(Ordering::SeqCst), 4);
    }

    /// Паника в обработчике не должна уносить процесс: за границей `extern "system"` раскрутки
    /// нет, и уход паники означал бы abort с недописанным журналом (пункт 2.14 аудита). Заодно
    /// проверяем две вещи: клавиша после паники уходит дальше по цепочке, а следующее событие
    /// снова доходит до обработчика — отравленный мьютекс раньше глушил хук насовсем.
    #[test]
    fn a_panicking_handler_lets_the_key_go_onward() {
        let _turn = take_turn();
        let seen = Arc::new(AtomicU32::new(0));
        let counter = Arc::clone(&seen);
        *HANDLER.lock().expect("handler lock poisoned") = Some(Arc::new(Mutex::new(move |_| {
            counter.fetch_add(1, Ordering::SeqCst);
            panic!("обработчик паникует")
        })));
        let kb = KBDLLHOOKSTRUCT {
            vkCode: 0x41,
            scanCode: 0,
            flags: KBDLLHOOKSTRUCT_FLAGS(0),
            time: 0,
            dwExtraInfo: 0,
        };
        let ptr = LPARAM(std::ptr::addr_of!(kb) as isize);
        // SAFETY: структура живёт до конца всех вызовов, а процедура читает по указателю только
        // описание клавиши.
        let first = unsafe { hook_proc(HC_ACTION, WPARAM(0), ptr) };
        let second = unsafe { hook_proc(HC_ACTION, WPARAM(0), ptr) };
        let onward = unsafe { CallNextHookEx(None, HC_ACTION, WPARAM(0), ptr) };
        *HANDLER
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
        assert_eq!(
            seen.load(Ordering::SeqCst),
            2,
            "после паники обработчик должен получать и следующее событие"
        );
        assert_eq!(
            first.0, onward.0,
            "после паники клавиша должна уйти дальше по цепочке"
        );
        assert_eq!(second.0, onward.0, "и следующее событие тоже");
    }
}
