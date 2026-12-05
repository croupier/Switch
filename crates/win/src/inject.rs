//! Синтетический ввод через `SendInput` — нужен для самопроверки хука и для перекодировки
//! выделенного текста.

use std::thread::sleep;
use std::time::{Duration, Instant};

use switch_core::hotkey::PhysicalKey;
use switch_core::input::BackendError;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBD_EVENT_FLAGS, KEYBDINPUT,
    KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, MAPVK_VK_TO_VSC, MapVirtualKeyW, SendInput,
    VIRTUAL_KEY,
};

use crate::vk;

pub fn send_keys(keys: &[PhysicalKey], down: bool) -> Result<(), BackendError> {
    let mut inputs = Vec::with_capacity(keys.len());
    for key in keys {
        let (vk_code, extended) =
            vk::encode(*key).ok_or_else(|| BackendError::UnknownKey(key.display()))?;
        let scan = unsafe { MapVirtualKeyW(vk_code, MAPVK_VK_TO_VSC) } as u16;
        let mut flags = KEYBD_EVENT_FLAGS::default();
        if extended {
            flags |= KEYEVENTF_EXTENDEDKEY;
        }
        if !down {
            flags |= KEYEVENTF_KEYUP;
        }
        inputs.push(INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: VIRTUAL_KEY(vk_code as u16),
                    wScan: scan,
                    dwFlags: flags,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        });
    }
    let sent = unsafe { SendInput(&inputs, size_of::<INPUT>() as i32) };
    if sent as usize != inputs.len() {
        return Err(BackendError::Inject(format!(
            "SendInput принял {sent} из {}",
            inputs.len()
        )));
    }
    Ok(())
}

/// Дождаться физического отпускания клавиш, которыми сработал хоткей.
///
/// Нужно перед синтетическим Ctrl+C: в момент срабатывания модификаторы ещё под пальцем, и окно
/// прочитало бы `Ctrl+Shift+C` (меню) вместо `Ctrl+C`. Проверяем именно коды сработавших клавиш,
/// поэтому правый Ctrl из хоткея `LCtrl+RCtrl` ждём отдельно от левого.
///
/// Возвращает имена клавиш, которые остались нажатыми по истечении `timeout`; пусто — всё отпустили.
pub fn wait_for_release(keys: &[PhysicalKey], timeout: Duration) -> Vec<String> {
    let codes: Vec<(String, u32)> = keys
        .iter()
        .filter_map(|key| vk::encode(*key).map(|(code, _)| (key.display(), code)))
        .collect();
    let deadline = Instant::now() + timeout;
    loop {
        let held: Vec<String> = codes
            .iter()
            // SAFETY: GetAsyncKeyState только читает состояние, ничего не меняя.
            // Старший бит (0x8000) — клавиша удерживается в момент вызова.
            .filter(|(_, code)| (unsafe { GetAsyncKeyState(*code as i32) } as u16) & 0x8000 != 0)
            .map(|(name, _)| name.clone())
            .collect();
        if held.is_empty() || Instant::now() >= deadline {
            return held;
        }
        sleep(Duration::from_millis(10));
    }
}
