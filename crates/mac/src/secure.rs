//! Состояние оконной сессии: заблокирован ли экран и кто держит безопасный ввод.
//!
//! Модуль нужен потому, что измеренный 2026-12-07 на мини факт ломает привычную диагностику:
//! пока экран заблокирован и `loginwindow` держит безопасный ввод, event tap видит `FlagsChanged`
//! (модификаторы доходят) и не видит `KeyDown`/`KeyUp` (обычные клавиши — ни одна, ни две). То есть
//! перехват молчит при выданном праве, и без отдельной строки в журнале человек не отличит это от
//! «программа не слушает». Та же причина делает бессмысленной перекодировку в поле пароля: наш
//! `Cmd+V` туда не дойдёт, а попытка его отправить — лишний шум в чужом вводе.
//!
//! Источник — словарь текущей сессии WindowServer (`CGSessionCopyCurrentDictionary`, публичная с
//! macOS 10.3). Те же поля видны в `ioreg -c IOHIDSystem` как `IOConsoleUsers`, но там нужен
//! IOKit и разбор массива словарей, а здесь — один вызов.

use std::ffi::c_void;

use core_foundation::base::{CFType, TCFType};
use core_foundation::boolean::CFBoolean;
use core_foundation::dictionary::{CFDictionary, CFDictionaryGetValue};
use core_foundation::number::CFNumber;
use core_foundation::string::CFString;

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    /// Словарь сессии вызывающего процесса; `NULL` — процесс не внутри GUI-сессии WindowServer
    /// (например, запущен из `launchd` без подключения к экрану). Ссылка на словарь создана для
    /// нас, поэтому её отдаёт `CFDictionary` при выходе из области видимости.
    fn CGSessionCopyCurrentDictionary() -> *const c_void;
}

/// Прочитанные поля словаря сессии. `None` — поля нет в словаре; это не «нет блокировки», а
/// «система ничего не сказала».
pub struct Session {
    /// `kCGSSessionOnConsoleKey` — сессия владеет консолью.
    pub on_console: Option<bool>,
    /// `CGSSessionScreenIsLocked` — экран заблокирован.
    pub screen_locked: Option<bool>,
    /// `kCGSSessionSecureInputPID` — процесс, включивший безопасный ввод.
    pub secure_input_pid: Option<u32>,
}

impl Session {
    /// Держит ли кто-то безопасный ввод. Нулевой pid — «никто»: система оставляет ключ на месте.
    fn holder(&self) -> Option<u32> {
        self.secure_input_pid.filter(|pid| *pid != 0)
    }

    /// Доходят ли до тапа обычные клавиши. Замерено на мини 2026-12-07: при заблокированном экране
    /// (держатель — `loginwindow`) впрыснутые `a` и `Left` не дали тапу ни одного события, а
    /// `Ctrl` дал нажатие и отпускание.
    pub fn hides_plain_keys(&self) -> bool {
        self.holder().is_some() || self.screen_locked == Some(true)
    }

    /// Строка журнала: что измерено и что из этого следует. Про неизвестное говорит прямо, потому
    /// что «не прочитано» и «не заблокирован» для человека значат разное.
    pub fn describe(&self) -> String {
        let screen = match self.screen_locked {
            Some(true) => "экран заблокирован",
            Some(false) => "экран разблокирован",
            None => "свойство блокировки экрана не прочитано",
        };
        let holder = match self.holder() {
            Some(pid) => format!("безопасный ввод держит pid {pid}"),
            None => "безопасный ввод никто не держит".to_string(),
        };
        let mut line = format!("secure: {screen}, {holder}");
        if self.on_console == Some(false) {
            line.push_str(", сессия не на консоли");
        }
        if self.hides_plain_keys() {
            line.push_str(" — обычные клавиши до тапа не дойдут, придут только модификаторы");
        }
        line
    }
}

/// Текущая сессия процесса; `None` — словарь не получен (не GUI-сессия).
pub fn current() -> Option<Session> {
    // SAFETY: функция без аргументов возвращает либо `NULL`, либо словарь, созданный для нас.
    let raw = unsafe { CGSessionCopyCurrentDictionary() };
    if raw.is_null() {
        return None;
    }
    // SAFETY: владение ссылкой на созданный для нас словарь переходит к обёртке.
    let dict = unsafe { CFDictionary::<CFString, CFType>::wrap_under_create_rule(raw as _) };
    Some(Session {
        on_console: boolean(&dict, "kCGSSessionOnConsoleKey"),
        screen_locked: boolean(&dict, "CGSSessionScreenIsLocked"),
        secure_input_pid: number(&dict, "kCGSSessionSecureInputPID")
            .and_then(|value| u32::try_from(value).ok()),
    })
}

/// Готовая строка журнала для слушателя: и про прочитанный словарь, и про отсутствие GUI-сессии.
pub fn journal_line() -> String {
    current()
        .map(|session| session.describe())
        .unwrap_or_else(|| "secure: словарь сессии не прочитан: процесс вне GUI-сессии".to_string())
}

fn boolean(dict: &CFDictionary<CFString, CFType>, key: &str) -> Option<bool> {
    value(dict, key).and_then(|value| value.downcast::<CFBoolean>().map(bool::from))
}

fn number(dict: &CFDictionary<CFString, CFType>, key: &str) -> Option<i64> {
    value(dict, key).and_then(|value| value.downcast::<CFNumber>().and_then(|n| n.to_i64()))
}

/// Значение ключа словаря. `CFDictionary::find` для этого не годится: `ToVoid` в
/// `core-foundation` 0.10 объявлен только для `CFType`, а ключи здесь — `CFString`.
fn value(dict: &CFDictionary<CFString, CFType>, key: &str) -> Option<CFType> {
    let name = CFString::new(key);
    // SAFETY: словарь жив до конца функции, указатель на ключ ему принадлежит; значение
    // возвращается заимствованным из словаря, поэтому ссылка только увеличивается.
    let raw = unsafe {
        CFDictionaryGetValue(
            dict.as_CFTypeRef() as _,
            name.as_concrete_TypeRef() as *const c_void,
        )
    };
    (!raw.is_null()).then(|| unsafe { CFType::wrap_under_get_rule(raw) })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session(locked: Option<bool>, pid: Option<u32>) -> Session {
        Session {
            on_console: Some(true),
            screen_locked: locked,
            secure_input_pid: pid,
        }
    }

    /// Главный смысл модуля: молчание перехвата объяснено до того, как человек начнёт подозревать
    /// программу.
    #[test]
    fn secure_input_hides_plain_keys() {
        assert!(session(Some(true), Some(183)).hides_plain_keys());
        // Разблокированный экран, но поле пароля в приложении: держатель другой процесс.
        assert!(session(Some(false), Some(777)).hides_plain_keys());
        assert!(session(None, Some(777)).hides_plain_keys());
        assert!(!session(Some(false), None).hides_plain_keys());
        assert!(!session(Some(false), Some(0)).hides_plain_keys());
        assert!(!session(None, None).hides_plain_keys());
    }

    #[test]
    fn description_names_the_holder_and_the_consequence() {
        let line = session(Some(true), Some(183)).describe();
        assert!(line.starts_with("secure: "), "{line}");
        assert!(line.contains("экран заблокирован"), "{line}");
        assert!(line.contains("pid 183"), "{line}");
        assert!(line.contains("не дойдут"), "{line}");
    }

    /// Отсутствие поля — не утверждение «всё чисто»: строка обязана это различать.
    #[test]
    fn description_keeps_unknown_state_unknown() {
        let line = session(None, None).describe();
        assert!(line.contains("не прочитано"), "{line}");
        assert!(!line.contains("не дойдут"), "{line}");
    }
}
