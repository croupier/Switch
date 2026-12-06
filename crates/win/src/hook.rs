//! Низкоуровневая клавиатурная мышь Windows: `WH_KEYBOARD_LL`.
//!
//! `RegisterHotKey` не подходит: он не различает левый и правый модификаторы и не умеет
//! двойные нажатия, а события приходят только в оконную процедуру.

use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, Ordering};

use switch_core::input::{BackendError, Control, EventHandler, InputBackend, KeyEvent, now_ms};
use windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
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

unsafe fn pump_messages() -> Result<(), BackendError> {
    unsafe {
        let module = GetModuleHandleW(None).map_err(|e| BackendError::Listen(e.to_string()))?;
        let hook = SetWindowsHookExW(WH_KEYBOARD_LL, Some(hook_proc), Some(module.into()), 0)
            .map_err(|e| BackendError::Listen(e.to_string()))?;
        HOOK_THREAD.store(GetCurrentThreadId(), Ordering::SeqCst);
        let mut msg = MSG::default();
        loop {
            let got = GetMessageW(&mut msg, None, 0, 0);
            if got.0 <= 0 {
                break;
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        let _ = UnhookWindowsHookEx(hook);
        HOOK_THREAD.store(0, Ordering::SeqCst);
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
