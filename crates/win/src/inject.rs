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
    let inputs = build(keys, down)?;
    let sent = raw(&inputs);
    if sent == inputs.len() {
        return Ok(());
    }
    // Пункт 2.10 аудита 2026-12-08: `SendInput` берёт события по порядку и отвечает только числом,
    // поэтому «какие именно» принять не узнать. Неполный приём — это половина нажатой комбинации:
    // система остаётся с зажатым модификатором, и приложение читает наш `Ctrl+C` как `Ctrl+Shift+C`
    // (меню), а не как копирование. Прежний код только возвращал ошибку, оставляя принятые key-down
    // висеть в системе.
    //
    // Догасаем вторым `SendInput` именно отпускание всего списка, и в обе стороны намеренно:
    //   • принятая часть нажатия обязана быть погашена, иначе залипание остаётся;
    //   • если не приняли сами key-up, клавиша осталась зажатой, и повтор её отпускает.
    // Key-up для клавиши, которой не было, приложению — пустое место: оно игнорирует отпускание без
    // нажатия. Повторно не зовём: второй отказ значит, что систему не берут даже отпускания, и
    // гнать дальше нечем — человек увидит число в этой строке журнала.
    let fix = build(keys, false)?;
    let fixed = raw(&fix);
    Err(BackendError::Inject(format!(
        "SendInput принял {sent} из {} — догасили {fixed} из {}",
        inputs.len(),
        fix.len()
    )))
}

/// Собрать пачку `INPUT`: по одному событию на клавишу, вниз или вверх.
fn build(keys: &[PhysicalKey], down: bool) -> Result<Vec<INPUT>, BackendError> {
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
    Ok(inputs)
}

/// Один `SendInput`. Возвращает число принятых событий: меньше длины пачки — значит часть отброшена.
fn raw(inputs: &[INPUT]) -> usize {
    // SAFETY: пачка описана по полям, указатель на неё жив до конца вызова.
    unsafe { SendInput(inputs, size_of::<INPUT>() as i32) as usize }
}

/// Дождаться физического отпускания клавиш, которыми сработал хоткей.
///
/// Нужно перед синтетическим Ctrl+C: в момент срабатывания модификаторы ещё под пальцем, и окно
/// прочитало бы `Ctrl+Shift+C` (меню) вместо `Ctrl+C`. Проверяем именно коды сработавших клавиш,
/// поэтому правый Ctrl из хоткея `LCtrl+RCtrl` ждём отдельно от левого.
///
/// Возвращает клавиши, которые остались нажатыми по истечении `timeout`; пусто — всё отпустили.
/// Вызывающий обязан погасить их через [`force_release`], иначе они отравят последующие инъекции.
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

/// Клавиши из `keys`, которые система считает удержанными прямо сейчас.
///
/// `GetAsyncKeyState` читает состояние всего ввода, а не одного окна, и старший бит (0x8000)
/// означает «нажата в момент вызова». Сюда попадают только те клавиши, чьё нажатие дошло до
/// системы: спрятанное нашим хуком (см. `Control::Consume`) здесь не видится, и это правильно —
/// гасить нужно ровно то, что отравило бы синтетический Ctrl+C.
fn held_keys(keys: &[PhysicalKey]) -> Vec<PhysicalKey> {
    keys.iter()
        .filter_map(|key| {
            let (code, _) = vk::encode(*key)?;
            // SAFETY: GetAsyncKeyState только читает состояние, ничего не меняя.
            let held = (unsafe { GetAsyncKeyState(code as i32) } as u16) & 0x8000 != 0;
            held.then_some(*key)
        })
        .collect()
}

/// Отпустить клавиши, которые человек всё ещё держит: послать им синтетический key-up.
///
/// Без этого шага конвейер стартовал бы с зажатым модификатором, и приложение прочитало бы наш
/// `Ctrl+C` как `Ctrl+Shift+C` — копирования нет, в журнале «выделения нет». Проверено по
/// `target/release/switch.log` от 2026-12-05: из пяти срабатываний с «по таймауту ещё удержаны:
/// LShift» удачных ноль, среди отпущенных вовремя — шесть из семи.
///
/// Побочный эффект: когда палец наконец отпустит клавишу, приложение получит key-up уже отжатой
/// клавиши. Окна трактуют такое как ничего не происходящее, а вот наше ядро увидит настоящее
/// (не синтетическое) отпускание и просто уберёт клавишу из списка удерживаемых.
///
/// Возвращает имена реально отпущенных клавиш — для журнала.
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
    use switch_core::hotkey::{KeyId, PhysicalKey, Side};

    #[test]
    fn a_key_the_system_has_no_code_for_is_refused_before_injection() {
        // Проверка кода стоит до первого `SendInput` (пункт 2.10 аудита 2026-12-08): иначе часть
        // комбинации ушла бы в систему, а ошибка пришла бы уже после инъекции.
        let bad = PhysicalKey::new(KeyId::Char('.'), Side::Any);
        assert!(vk::encode(bad).is_none());
        assert!(send_keys(&[bad], true).is_err());
    }

    #[test]
    fn the_release_batch_carries_the_keyup_flag() {
        // Отпускание отличается от нажатия одним флагом; перепутать их — значит оставить клавишу
        // зажатой. Пачка строится без системы, поэтому проверка безопасна.
        let keys = [PhysicalKey::new(KeyId::Char('A'), Side::Left)];
        let down = build(&keys, true).expect("код есть");
        let up = build(&keys, false).expect("код есть");
        assert_eq!(down.len(), 1);
        assert_eq!(up.len(), 1);
        assert!(!unsafe { down[0].Anonymous.ki.dwFlags }.contains(KEYEVENTF_KEYUP));
        assert!(unsafe { up[0].Anonymous.ki.dwFlags }.contains(KEYEVENTF_KEYUP));
    }

    #[test]
    fn an_empty_list_is_not_a_failure() {
        // `SendInput` с нулём записей отвечает нулём: «принято 0 из 0» — успех, а не отказ.
        assert!(send_keys(&[], true).is_ok());
        assert!(send_keys(&[], false).is_ok());
    }
}
