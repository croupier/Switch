//! Низкоуровневая клавиатурная мышь Windows: `WH_KEYBOARD_LL`.
//!
//! `RegisterHotKey` не подходит: он не различает левый и правый модификаторы и не умеет
//! двойные нажатия, а события приходят только в оконную процедуру.

use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use switch_core::input::{BackendError, Control, EventHandler, InputBackend, KeyEvent, now_ms};
use windows::Win32::Foundation::{GetLastError, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DispatchMessageW, GetMessageW, KBDLLHOOKSTRUCT, LLKHF_EXTENDED, LLKHF_INJECTED,
    LLKHF_UP, MSG, PostQuitMessage, PostThreadMessageW, SetWindowsHookExW, TranslateMessage,
    UnhookWindowsHookEx, WH_KEYBOARD_LL, WM_QUIT,
};

use crate::vk;

const HC_ACTION: i32 = 0;

// Процедура хука обязана быть свободной функцией, поэтому обработчик лежит в статике.
// Это же ограничивает процесс одним экземпляром хука.
static HANDLER: Mutex<Option<EventHandler>> = Mutex::new(None);

// Поток с циклом сообщений: PostQuitMessage работает только «из себя», поэтому для остановки
// из другого потока нужен идентификатор этого потока.
static HOOK_THREAD: AtomicU32 = AtomicU32::new(0);

// Счётчик вызовов процедуры хука: по нему видно, стоит ли хук в цепочке. Нужен, потому что
// «запись не работает» выглядит одинаково и когда хук не вызывают, и когда его вызывают, но
// события теряются дальше.
static CALLS: AtomicU64 = AtomicU64::new(0);

// Диагностика одной записи: цикл может отработать все две минуты молча, а может выйти в первую
// миллисекунду. По журналу эти два случая неотличимы — оба дают «событий не было», — поэтому
// держим причину выхода и границы жизни цикла.
//
// Причина: 0 — цикл ещё не завершался, 1 — `GetMessageW` вернул 0 (в очереди висит WM_QUIT),
// 2 — `GetMessageW` вернул отрицательный код (настоящая ошибка, код в `PUMP_ERR`),
// 3 — отказал `SetWindowsHookExW`.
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
    let id = HOOK_THREAD.load(Ordering::SeqCst);
    if id != 0 {
        unsafe {
            let _ = PostThreadMessageW(id, WM_QUIT, WPARAM(0), LPARAM(0));
        }
    }
}

/// Жив ли ещё цикл сообщений с хуком.
///
/// Нужно тому, кто просит остановку из другого потока: между `SetWindowsHookExW` и первым
/// `GetMessageW` очередь сообщений потока ещё не создана, и единственный `PostThreadMessageW`
/// уходит в пустоту — тогда запись не закончится никогда. Проверив флаг, зовущий может повторить
/// остановку.
pub fn is_listening() -> bool {
    HOOK_THREAD.load(Ordering::SeqCst) != 0
}

/// Сколько раз Windows вызвала процедуру хука с запуска процесса.
///
/// Диагноз по дельте вокруг одной записи: ноль — хук в цепочке не вызывают (значит, либо он не
/// встал по-настоящему, либо события до него не доходят), больше нуля — хук жив, и искать надо
/// дальше по журналу обработчика.
pub fn call_count() -> u64 {
    CALLS.load(Ordering::Relaxed)
}

/// Идентификатор потока, который зовёт функцию.
///
/// Нужен журналу записи: по нему видно, что хук ставит именно тот поток, который крутит цикл
/// сообщений, а не соседний.
pub fn current_thread_id() -> u32 {
    // SAFETY: вызов не читает и не пишет общую память.
    unsafe { GetCurrentThreadId() }
}

/// (причина выхода, код Windows, мгновение установки хука, мгновение выхода) — см. `PUMP_EXIT`.
pub fn pump_state() -> (u32, u32, u64, u64) {
    (
        PUMP_EXIT.load(Ordering::Relaxed),
        PUMP_ERR.load(Ordering::Relaxed),
        PUMP_FROM.load(Ordering::Relaxed),
        PUMP_TO.load(Ordering::Relaxed),
    )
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
    handler
        .lock()
        .map(|mut on_event| on_event(event))
        .unwrap_or(Control::Pass)
}

/// `LRESULT(1)` — когда событие решено спрятать; `Control::Stop` дополнительно завершает
/// цикл сообщений этого потока, и хук снимается.
unsafe extern "system" fn hook_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION {
        CALLS.fetch_add(1, Ordering::Relaxed);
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
