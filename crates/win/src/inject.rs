//! Синтетический ввод через `SendInput` — нужен для самопроверки хука и для будущей
//! перекодировки набранного слова.

use switch_core::hotkey::PhysicalKey;
use switch_core::input::BackendError;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_KEYBOARD, KEYBD_EVENT_FLAGS, KEYBDINPUT, KEYEVENTF_EXTENDEDKEY,
    KEYEVENTF_KEYUP, MAPVK_VK_TO_VSC, MapVirtualKeyW, SendInput, VIRTUAL_KEY,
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
