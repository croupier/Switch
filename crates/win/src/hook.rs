//! Низкоуровневая клавиатурная мышь Windows: `WH_KEYBOARD_LL`.
//!
//! `RegisterHotKey` не подходит: он не различает левый и правый модификаторы и не умеет
//! двойные нажатия, а события приходят только в оконную процедуру.

use std::sync::Mutex;

use switch_core::input::{BackendError, Consume, EventHandler, InputBackend, KeyEvent, now_ms};
use windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DispatchMessageW, GetMessageW, KBDLLHOOKSTRUCT, LLKHF_EXTENDED, LLKHF_INJECTED,
    LLKHF_UP, MSG, SetWindowsHookExW, TranslateMessage, UnhookWindowsHookEx, WH_KEYBOARD_LL,
};

use crate::vk;

const HC_ACTION: i32 = 0;

// Процедура хука обязана быть свободной функцией, поэтому обработчик лежит в статике.
// Это же ограничивает процесс одним экземпляром хука.
static HANDLER: Mutex<Option<EventHandler>> = Mutex::new(None);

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

unsafe fn pump_messages() -> Result<(), BackendError> {
    unsafe {
        let module = GetModuleHandleW(None).map_err(|e| BackendError::Listen(e.to_string()))?;
        let hook = SetWindowsHookExW(WH_KEYBOARD_LL, Some(hook_proc), Some(module.into()), 0)
            .map_err(|e| BackendError::Listen(e.to_string()))?;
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
    }
    Ok(())
}

/// Обработчик живёт в своём мьютексе, чтобы хук не держал блокировку статика во время
/// сопоставления правил.
fn dispatch(event: KeyEvent) -> Consume {
    let Ok(guard) = HANDLER.lock() else {
        return false;
    };
    let Some(handler) = guard.clone() else {
        return false;
    };
    drop(guard);
    handler
        .lock()
        .map(|mut on_event| on_event(event))
        .unwrap_or(false)
}

/// Возвращает `LRESULT(1)`, только когда обработчик попросил спрятать событие.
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
            if dispatch(event) {
                return LRESULT(1);
            }
        }
    }
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}
