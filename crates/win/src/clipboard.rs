//! Буфер обмена Win32: чтение и запись `CF_UNICODETEXT`, перечень остальных форматов.
//!
//! Работаем через глобальную память (`GlobalAlloc`) — это единственный формат, который понимают
//! все приложения. Открыть буфер удаётся не всегда: его может держать другое приложение, поэтому
//! `open` ходит несколько раз с короткой паузой, а `CloseClipboard` вызывается на любом выходе.
//!
//! Что важно знать про эти Win32-вызовы (для читателя, который Rust знает слабее, чем Windows API):
//!
//! * Вызовы помечены `unsafe`: мы передаём сырые указатели и блоки памяти, границы — на нас.
//!   В редакторе 2024 года этого мало — тело `unsafe fn` тоже требует явного блока `unsafe`,
//!   поэтому он есть в каждом помощнике ниже.
//! * Блок, переданный в [`SetClipboardData`], после вызова принадлежит системе: освобождать его
//!   нельзя, иначе двойное освобождение.
//! * [`GetClipboardData`] возвращает готовый блок системы: его только читают
//!   ([`GlobalLock`] → срез → [`GlobalUnlock`]), не меняют и не освобождают.

use std::thread::sleep;
use std::time::Duration;

use windows::Win32::Foundation::{HANDLE, HGLOBAL};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, EnumClipboardFormats, GetClipboardData,
    GetClipboardFormatNameW, OpenClipboard, SetClipboardData,
};
use windows::Win32::System::Memory::{
    GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
};
use windows::core::{Error as WinError, Result as WinResult};

use switch_core::clipboard::{Clipboard, Peek};
use switch_core::input::BackendError;

/// Старый 8-битный текст. Для нас это тоже текст, поэтому в «чужие форматы» не попадает.
const CF_TEXT: u32 = 1;
const CF_OEMTEXT: u32 = 7;
/// Юникод-текст: то, что читает и пишет почти любое GUI-приложение.
const CF_UNICODETEXT: u32 = 13;
/// Локаль текстовых форматов — служебный спутник текста, а не отдельное содержимое.
const CF_LOCALE: u32 = 16;
/// «Ничего не выбрано»: встречается в списках при формально пустом буфере.
const CF_NULL: u32 = 0;
/// Формат считаем текстовым, если мы умеем его прочесть или он сопровождает текст.
fn is_text_format(id: u32) -> bool {
    matches!(
        id,
        CF_TEXT | CF_OEMTEXT | CF_UNICODETEXT | CF_LOCALE | CF_NULL
    )
}

/// Буфер обмена текущего пользователя. `tries`/`pause` — сколько ждать освобождения буфера,
/// `wait_rounds` — сколько раз опросить его в ожидании ответа на Ctrl+C.
#[derive(Debug, Clone, Copy)]
pub struct WinClipboard {
    tries: u32,
    pause: Duration,
    wait_rounds: u32,
}

impl Default for WinClipboard {
    fn default() -> Self {
        Self {
            tries: 8,
            pause: Duration::from_millis(15),
            wait_rounds: 16,
        }
    }
}

impl WinClipboard {
    pub fn new() -> Self {
        Self::default()
    }

    /// Открыть буфер с повторами: конкурент (проводник, браузер) держит его доли секунды.
    fn open(&self) -> Result<(), BackendError> {
        let mut last = WinError::empty();
        for _ in 0..self.tries.max(1) {
            // SAFETY: None — окно-владелец не нужно, только читаем/пишем чужой буфер.
            match unsafe { OpenClipboard(None) } {
                Ok(()) => return Ok(()),
                Err(err) => last = err,
            }
            sleep(self.pause);
        }
        Err(BackendError::Clipboard(format!(
            "буфер занят ({} попыток по {} мс): {last}",
            self.tries,
            self.pause.as_millis()
        )))
    }

    fn close(&self) {
        // Ошибка закрытия нам не мешает: либо мы его не держали, либо уже закрыли.
        // SAFETY: парный вызов к успешно открытому буферу.
        let _ = unsafe { CloseClipboard() };
    }

    /// Прочитать `CF_UNICODETEXT`. Вызывать только с открытым буфером.
    unsafe fn read_text() -> Option<String> {
        // SAFETY: буфер открыт этим же потоком.
        unsafe {
            let handle = GetClipboardData(CF_UNICODETEXT).ok()?;
            if handle.0.is_null() {
                return None;
            }
            let block = HGLOBAL(handle.0);
            let raw = GlobalLock(block) as *const u16;
            if raw.is_null() {
                let _ = GlobalUnlock(block);
                return None;
            }
            // Размер блока включает завершающий ноль, но он отрезается ниже.
            let units = GlobalSize(block) / size_of::<u16>();
            let text = String::from_utf16_lossy(std::slice::from_raw_parts(raw, units))
                .trim_end_matches('\0')
                .to_string();
            let _ = GlobalUnlock(block);
            (!text.is_empty()).then_some(text)
        }
    }

    /// Названия форматов, которые текстовыми не являются. Вызывать только с открытым буфером.
    unsafe fn extra_formats() -> Vec<String> {
        let mut names = Vec::new();
        // SAFETY: перебор форматов разрешён на открытом буфере; 0 — конец списка или ошибка.
        unsafe {
            let mut id = EnumClipboardFormats(0);
            while id != 0 {
                if !is_text_format(id) {
                    let mut buffer = [0u16; 256];
                    let len = GetClipboardFormatNameW(id, &mut buffer);
                    if len > 0 {
                        names.push(String::from_utf16_lossy(&buffer[..len as usize]));
                    } else {
                        // Зарегистрированные форматы (Picture/tiff) получают имя, встроенные — нет.
                        names.push(format!("формат #{id}"));
                    }
                }
                id = EnumClipboardFormats(id);
            }
        }
        names
    }

    /// Заменить содержимое буфера на текст. Вызывать только с открытым буфером.
    unsafe fn replace_text(text: &str) -> WinResult<()> {
        // SAFETY: буфер открыт; блок аллоцируем под UTF-16 с завершающим нулём.
        unsafe {
            EmptyClipboard()?;
            let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
            let block = GlobalAlloc(GMEM_MOVEABLE, wide.len() * size_of::<u16>())?;
            let dst = GlobalLock(block) as *mut u16;
            if dst.is_null() {
                let _ = GlobalUnlock(block);
                return Err(WinError::from_thread());
            }
            std::ptr::copy_nonoverlapping(wide.as_ptr(), dst, wide.len());
            let _ = GlobalUnlock(block);
            // После успешного вызова память принадлежит буферу обмена — не освобождаем.
            SetClipboardData(CF_UNICODETEXT, Some(HANDLE(block.0)))?;
            Ok(())
        }
    }
}

impl Clipboard for WinClipboard {
    fn peek(&mut self) -> Result<Peek, BackendError> {
        self.open()?;
        // SAFETY: буфер только что открыт этим потоком.
        let (text, extra) = unsafe { (Self::read_text(), Self::extra_formats()) };
        self.close();
        Ok(Peek { text, extra })
    }

    fn set_text(&mut self, text: &str) -> Result<(), BackendError> {
        self.open()?;
        // SAFETY: буфер открыт этим потоком.
        let result = unsafe { Self::replace_text(text) };
        self.close();
        result.map_err(|err| BackendError::Clipboard(format!("запись текста не удалась: {err}")))
    }

    fn clear(&mut self) -> Result<(), BackendError> {
        self.open()?;
        // SAFETY: буфер открыт этим потоком.
        let result = unsafe { EmptyClipboard() };
        self.close();
        result.map_err(|err| BackendError::Clipboard(format!("очистка буфера не удалась: {err}")))
    }

    /// Ctrl+C асинхронен: приложение отвечает на него не в той же миллисекунде, поэтому буфер
    /// опрашиваем циклом, а не одним чтением.
    fn wait_change(&mut self, before: &Option<String>) -> Result<Option<String>, BackendError> {
        for round in 0..self.wait_rounds {
            let now = self.peek()?;
            if now.text != *before {
                return Ok(now.text);
            }
            if round + 1 < self.wait_rounds {
                sleep(Duration::from_millis(25));
            }
        }
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::{WinClipboard, is_text_format};
    use switch_core::clipboard::Clipboard;

    #[test]
    fn text_format_ids_are_recognised() {
        // 13 — юникод, 1 и 7 — ANSI/OEM, 16 — локаль, 0 — пустота. Всё это «текст», не картинка.
        assert!(is_text_format(13));
        assert!(is_text_format(1));
        assert!(is_text_format(7));
        assert!(is_text_format(16));
        assert!(is_text_format(0));
        // 15 — CF_HDROP (файлы из проводника), 2 — BITMAP: их мы не восстанавливаем.
        assert!(!is_text_format(15)); // CF_HDROP — файлы из проводника
        assert!(!is_text_format(2));
        assert!(!is_text_format(49726));
    }

    #[test]
    fn peek_does_not_change_the_clipboard() {
        // Буфер может быть пуст или занят другим приложением — peek обязан просто не паниковать.
        let mut cb = WinClipboard::new();
        let first = cb.peek().expect("peek не должен падать");
        let second = cb.peek().expect("повторный peek такой же");
        assert_eq!(first, second);
    }

    /// Отдельный прогон: `cargo test -p switch-win -- --ignored`.
    /// Трогает настоящий буфер обмена этой машины, поэтому в обычном прогоне не участвует.
    #[test]
    #[ignore = "перезаписывает буфер обмена этой машины"]
    fn round_trip_returns_our_text() {
        let mut cb = WinClipboard::new();
        let backup = cb.peek().unwrap().text;
        let probe = "проверка буфера ghbdtn";
        cb.set_text(probe).unwrap();
        assert_eq!(cb.peek().unwrap().text.as_deref(), Some(probe));
        match &backup {
            Some(text) => cb.set_text(text).unwrap(),
            None => cb.clear().unwrap(),
        }
        assert_eq!(cb.peek().unwrap().text, backup);
    }
}
