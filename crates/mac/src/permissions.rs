//! Право «Расширенные возможности» (Accessibility) — условие, при котором существует event tap.
//!
//! Без него `CGEventTapCreate` возвращает нулевой порт, и это единственный случай в слушателе,
//! где программа бесполезна молча: нажатия не приходят ни при каких настройках конфига. Поэтому
//! проверка вынесена отдельно и вызывается и при отказе тапа (чтобы в журнале была причина), и
//! из пробника.

use std::ffi::c_void;

use core_foundation::base::TCFType;
use core_foundation::boolean::CFBoolean;
use core_foundation::dictionary::CFDictionary;
use core_foundation::string::{CFString, CFStringRef};

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXIsProcessTrusted() -> bool;
    fn AXIsProcessTrustedWithOptions(options: *const c_void) -> bool;
    /// Ключ опции «попросить пользователя прямо сейчас». Это строковая константа системной
    /// библиотеки, а не функция и не наше имя: выдумывать её нельзя, берём из `HIServices`.
    static kAXTrustedCheckOptionPrompt: CFStringRef;
}

/// Выдано ли право процессу сейчас. Ответ привязан к подписи и пути бинарника, поэтому после
/// пересборки ad-hoc-подписанной копии право приходится проверять заново.
pub fn trusted() -> bool {
    // SAFETY: вызов только читает состояние TCC, аргументов у него нет.
    unsafe { AXIsProcessTrusted() }
}

/// Спросить право так, чтобы система показала окно с переходом в настройки.
///
/// Возвращает состояние **после** запроса: окно не блокирует процесс, и пока человек не дошёл до
/// переключателя, право остаётся невыданным. Повторный запрос система молча пропускает, поэтому
/// слушатель зовёт это один раз на входе в ожидание права (`wait_for_keyboard_access` в
/// `crates/app/src/main.rs`), а не каждый тик опроса.
pub fn request() -> bool {
    // SAFETY: константа живёт в системной библиотеке всегда, увеличивать счётчик ссылок на неё
    // не нужно — `wrap_under_get_rule` ровно это и предполагает.
    let key = unsafe { CFString::wrap_under_get_rule(kAXTrustedCheckOptionPrompt) };
    let options =
        CFDictionary::<CFString, CFBoolean>::from_CFType_pairs(&[(key, CFBoolean::true_value())]);
    // SAFETY: словарь создан здесь и жив до конца выражения; указатель только читается.
    unsafe { AXIsProcessTrustedWithOptions(options.as_concrete_TypeRef() as *const c_void) }
}
