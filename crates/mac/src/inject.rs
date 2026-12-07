//! Отправка нажатий: `CGEventPost` вместо `SendInput`.
//!
//! Аккорды («что нажать для копирования») выбирает `crates/app`, здесь только механизм: создать
//! событие с кодом клавиши, пометить его как своё и отправить в сессионный поток.

use std::thread::sleep;
use std::time::{Duration, Instant};

use core_graphics::event::{CGEvent, CGEventTapLocation, EventField};
use core_graphics::event_source::{CGEventSource, CGEventSourceStateID};

use switch_core::hotkey::PhysicalKey;
use switch_core::input::BackendError;

use crate::keycode::{self, Code};

/// Метка нашего синтетического ввода в пользовательском числовом поле события.
///
/// Отличить свою инъекцию от нажатия руками нужно сразу после `Cmd+V` и после аккорда выделения:
/// иначе собственный `Cmd+C` будет выглядеть как новое срабатывание хоткея. На Windows для этого
/// есть системный бит `LLKHF_INJECTED`; в event tap такого бита нет ни у кого, поэтому помечаем
/// свои события сами, а чужую синтетику (`osascript`, скрипты автоматизации) этим способом
/// отличить нельзя — см. `ignore_injected` в конфиге.
pub const MARK: i64 = 0x5145_584a;

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    /// Состояние клавиши по коду — аналог `GetAsyncKeyState` со старшим битом 0x8000. В
    /// `core-graphics` 0.25 этой функции нет, а без неё нечем проверить, что человек отпустил
    /// клавиши хоткея до нашей инъекции.
    fn CGEventSourceKeyState(state_id: CGEventSourceStateID, key: Code) -> bool;
}

fn source() -> Result<CGEventSource, BackendError> {
    // Состояние берём «сессионное», а не HID: нам важно то же, что видит фокусное приложение.
    CGEventSource::new(CGEventSourceStateID::CombinedSessionState)
        .map_err(|_| BackendError::Inject("не удалось создать источник событий".into()))
}

/// Послать нажатие (`down = true`) или отпускание (`down = false`) каждой клавиши.
pub fn send_keys(keys: &[PhysicalKey], down: bool) -> Result<(), BackendError> {
    let source = source()?;
    for key in keys {
        let code = keycode::encode(*key)
            .ok_or_else(|| BackendError::UnknownKey(key.display()))?;
        let event = CGEvent::new_keyboard_event(source.clone(), code, down)
            .map_err(|_| BackendError::Inject(format!("не удалось создать событие {key}")))?;
        event.set_integer_value_field(EventField::EVENT_SOURCE_USER_DATA, MARK);
        // Session, а не HID: событие должно войти туда же, куда смотрит наш тап и куда смотрят
        // приложения. Через HID-уровень оно обошло бы системные обработчики.
        event.post(CGEventTapLocation::Session);
    }
    Ok(())
}

/// Клавиши из `keys`, которые система считает нажатыми прямо сейчас.
///
/// Наш собственный впрыск в этом состоянии НЕ появляется: замер 2026-12-07 на мини (режим
/// `switch-mac-probe inject`) — сразу после key-down правого Shift `held_keys` вернул пусто на всех
/// трёх срезах (0, 10 и 100 мс), хотя тот же впрыск наблюдатель `--spy-keys` увидел в оба
/// направления («RShift вниз синт.», «RShift вверх синт.», 4 события за прогон). То есть событие в
/// сессию входит, а состояние клавиши по коду его не отражает. Для конвейера это значит, что
/// `wait_for_release` ждёт именно руку человека, а не нашу инъекцию, и зациклиться на ней не может.
///
/// Что видит эта функция для нажатия, которое наш тап спрятал (`Control::Consume`), headless
/// проверить нельзя: при заблокированном экране физических клавиш нет. На Windows спрятанное хуком
/// нажатие в таком состоянии не появлялось — живой прогон на macOS обязан это сверить, потому что от
/// ответа зависит, что значит «дождаться отпускания» под `consume`.
pub fn held_keys(keys: &[PhysicalKey]) -> Vec<PhysicalKey> {
    keys.iter()
        .filter_map(|key| {
            let code = keycode::encode(*key)?;
            // SAFETY: функция только читает состояние ввода, ничего не меняя.
            let down =
                unsafe { CGEventSourceKeyState(CGEventSourceStateID::CombinedSessionState, code) };
            down.then_some(*key)
        })
        .collect()
}

/// Дождаться, пока человек отпустит клавиши `keys`.
///
/// Возвращает те, что остались нажатыми по истечении `timeout`; пусто — отпустили всё. Вызывающий
/// обязан погасить их через [`force_release`], иначе они отравят последующую инъекцию: приложение
/// прочитает наш `Cmd+C` как `Cmd+Shift+C`, и копирования не будет.
pub fn wait_for_release(keys: &[PhysicalKey], timeout: Duration) -> Vec<PhysicalKey> {
    let deadline = Instant::now() + timeout;
    loop {
        let held = held_keys(keys);
        if held.is_empty() || Instant::now() >= deadline {
            return held;
        }
        sleep(Duration::from_millis(10));
    }
}

/// Отпустить клавиши, которые человек всё ещё держит: послать им синтетический key-up.
///
/// Возвращает имена реально отпущенных клавиш — для журнала. Побочный эффект тот же, что на
/// Windows: когда палец наконец уйдёт, приложение получит отпускание уже отжатой клавиши.
pub fn force_release(keys: &[PhysicalKey]) -> Result<Vec<String>, BackendError> {
    let held = held_keys(keys);
    if held.is_empty() {
        return Ok(Vec::new());
    }
    send_keys(&held, false)?;
    Ok(held.iter().map(|key| key.display()).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use switch_core::hotkey::{KeyId, Side};

    /// Без метки своя инъекция вернулась бы в тап как нажатие руками, и `ignore_injected`
    /// перестал бы работать. Число выбрано так, чтобы не совпасть ни с одной осмысленной меткой.
    #[test]
    fn injection_marker_fits_the_event_field() {
        assert!(MARK > 0 && MARK < i32::MAX as i64, "MARK = {MARK:#x}");
    }

    /// Аккорды, которые просит `crates/app`, обязаны целиком маппиться на коды macOS: иначе
    /// перекодировка упадёт на середине на полпути к буферу.
    #[test]
    fn app_accords_are_encodable() {
        let cmd = PhysicalKey::new(KeyId::Win, Side::Any);
        let c = PhysicalKey::new(KeyId::Char('C'), Side::Any);
        let v = PhysicalKey::new(KeyId::Char('V'), Side::Any);
        let ralt = PhysicalKey::new(KeyId::Alt, Side::Right);
        let rshift = PhysicalKey::new(KeyId::Shift, Side::Right);
        let left = PhysicalKey::new(
            KeyId::Named(switch_core::hotkey::NamedKey::Left),
            Side::Any,
        );
        for chord in [
            vec![cmd, c],
            vec![cmd, v],
            vec![ralt, rshift, left],
        ] {
            for key in chord {
                assert!(keycode::encode(key).is_some(), "{key} не имеет кода");
            }
        }
    }
}
