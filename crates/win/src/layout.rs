//! Раскладка клавиатуры: переключение тем же способом, каким это настроено в самой Windows.
//!
//! Зачем отдельный модуль, а не вызов `ActivateKeyboardLayout` прямо в рабочем потоке: нам важно
//! не «поставить нужный HKL», а воспроизвести действие человека, который жмёт свою комбинацию
//! переключателя. Система при этом сама решает, какой язык следующий, что делать с раскладкой на
//! одно окно vs на весь поток ввода и куда поставить индикатор. Прямая активация обходила бы
//! настройки пользователя (у него `HKCU\Keyboard Layout\Toggle\Hotkey = 1`, то есть левые Alt+Shift)
//! и оставляла бы фокус на прежнем языке у других окон.
//!
//! Поэтому механизм один — эмуляция системного переключателя: читаем из реестра, какая комбинация
//! назначена, и отправляем её через `SendInput`. Ничего не кэшируем между вызовами: человек вправе
//! сменить переключатель в панели управления, и следующая попытка прочтёт новое значение.
//!
//! ⚠️ Ограничение, о котором обязан знать владелец проекта: этот модуль отправляет синтетические
//! нажатия модификаторов и переключателя Caps Lock (только их, и только по явной команде движка).
//! Живая проверка — исключительное право человека; автотесты здесь покрывают чистый разбор значения
//! реестра и никогда не
//! доходят до `SendInput`.

use std::thread::sleep;
use std::time::Duration;

use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_SZ, RegGetValueW};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyboardLayout, GetKeyboardLayoutList, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBD_EVENT_FLAGS,
    KEYBDINPUT, KEYEVENTF_KEYUP, MAPVK_VK_TO_VSC, MapVirtualKeyW, SendInput, VIRTUAL_KEY,
};
use windows::core::PCWSTR;
// Фокусное окно: раскладка принадлежит его потоку ввода, а не нашему.
use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};

/// Современное место, куда Windows пишет выбор пользователя: `HKCU\Keyboard Layout\Toggle`,
/// параметр `Hotkey` (REG_SZ "1"…"5"). Измерено на машине владельца проекта 2026-12-06: ключ есть,
/// `Hotkey = 1`, `Language Hotkey = 1`, имён с NUL внутри нет.
const TOGGLE_SUBKEY: &str = r"Keyboard Layout\Toggle";
const TOGGLE_VALUE: &str = "Hotkey";
/// Запасное место из справочника реестра: `HKCU\Control\Keyboard Layout`, а имя параметра содержит
/// NUL — «Toggle\0Hotkey». На машине проекта самого ключа нет, поэтому читаем его только если
/// современный параметр не найден.
const LEGACY_SUBKEY: &str = r"Control\Keyboard Layout";
const LEGACY_VALUE: &str = "Toggle\0Hotkey";

// VK-коды модификаторов. Держим их именованными константами, чтобы список комбинаций читался без
// справочника: 0x10 Shift, 0x11 Ctrl, 0x12 Alt, 0x14 Caps Lock.
const VK_SHIFT: u16 = 0x10;
const VK_CONTROL: u16 = 0x11;
const VK_MENU: u16 = 0x12;
const VK_CAPITAL: u16 = 0x14;

/// Системный дефолт переключателя: левые Alt+Shift. Применяем, когда параметр в реестре отсутствует
/// (значит, пользователь ничего не менял) или когда значение нам незнакомо.
pub const DEFAULT_CHORD: [u16; 2] = [VK_MENU, VK_SHIFT];

/// Разобрать значение параметра переключателя в набор нажатий.
///
/// Каждое внутреннее перечисление — одна клавиша комбо; порядок в списке = порядок прижатия
/// (отпускаем в обратном). Возвращаем `None` для неизвестных значений, чтобы вызывающий честно
/// написал в журнале про запасной вариант, а не молча переключал не тем.
///
/// Значения «3» и «5» здесь сознательно НЕ разобраны: достоверного соответствия у нас нет, а
/// догадка стоила бы того, что человек с ненастроенным переключателем получил бы в приложение
/// правый Alt. Такие значения уходят в запасной Alt+Shift и видны в журнале. По той же причине в
/// `describe` нет имени для правого Alt: комбинация с ним сюда не попадает ниоткуда.
fn hotkey_codes(raw: &str) -> Option<Vec<u16>> {
    let chord: &[u16] = match raw.trim() {
        // Left ALT + SHIFT
        "1" => &DEFAULT_CHORD[..],
        // LEFT CTRL + SHIFT
        "2" => &[VK_CONTROL, VK_SHIFT],
        // Caps Lock как переключатель языка
        "4" => &[VK_CAPITAL],
        _ => return None,
    };
    Some(chord.to_vec())
}

/// Прочитать строковый параметр REG_SZ. `None` — ключа или значения нет, тип другой, либо данные
/// не влезли в буфер.
fn read_string(subkey: &str, value_name: &str) -> Option<String> {
    let key: Vec<u16> = subkey.encode_utf16().chain(std::iter::once(0)).collect();
    // Legacy-имя содержит NUL в середине ("Toggle\0Hotkey"), поэтому кодируем его вручную: C-строка
    // оборвалась бы на "Toggle". Конечный NUL обязателен для обоих имён — без него `RegGetValueW`
    // читает мусор за концом вектора и отвечает «значения нет». Замер 2026-12-06 21:01: журнал писал
    // «параметра переключателя нет», хотя `HKCU\Keyboard Layout\Toggle\Hotkey = 1` там есть.
    let mut value: Vec<u16> = value_name.encode_utf16().collect();
    value.push(0);
    let mut buf = [0u16; 16];
    let mut size = std::mem::size_of_val(&buf) as u32;
    unsafe {
        // RegGetValueW сам открывает и закрывает ключ — меньше шансов оставить висячий HKEY.
        let status = RegGetValueW(
            HKEY_CURRENT_USER,
            PCWSTR(key.as_ptr()),
            PCWSTR(value.as_ptr()),
            RRF_RT_REG_SZ,
            None,
            Some(buf.as_mut_ptr() as *mut _),
            Some(&mut size),
        );
        if status.is_err() {
            return None;
        }
        // size возвращает длину в байтах вместе с завершающим NUL.
        let chars = (size as usize / 2).saturating_sub(1);
        String::from_utf16(&buf[..chars.min(buf.len())]).ok()
    }
}

/// Найденная настройка переключателя: чем нажимать и откуда это взялось.
///
/// `note` обязана попасть в журнал: по замеру 2026-12-06 на машине проекта параметр лежит в
/// современном ключе, а legacy-ключа `Control\Keyboard Layout` вообще нет. Если на другой машине
/// окажется иначе, человек увидит источник строкой журнала, а не последствиями неверной клавиши.
struct Toggle {
    chord: Vec<u16>,
    note: String,
}

/// Комбинация, которой система переключает раскладку на этой машине.
///
/// Отдельная функция ради тестируемости: разбор значения реестра не требует ни реестра, ни ввода.
fn toggle_chord() -> Toggle {
    for (subkey, name, label) in [
        (TOGGLE_SUBKEY, TOGGLE_VALUE, r"Keyboard Layout\Toggle"),
        (LEGACY_SUBKEY, LEGACY_VALUE, r"Control\Keyboard Layout"),
    ] {
        let Some(raw) = read_string(subkey, name) else {
            continue;
        };
        match hotkey_codes(&raw) {
            Some(chord) => {
                return Toggle {
                    chord,
                    note: format!("{label}\\{name} = {raw}"),
                };
            }
            None => {
                return Toggle {
                    chord: DEFAULT_CHORD.to_vec(),
                    note: format!(
                        "{label}\\{name} = {raw} (знакомо только 1/2/4 — берём Alt+Shift)"
                    ),
                };
            }
        }
    }
    Toggle {
        chord: DEFAULT_CHORD.to_vec(),
        note: String::from("параметра переключателя нет — берём Alt+Shift"),
    }
}

/// Сколько раскладок доступно системе. Нужно для честного отказа: при одном языке переключать
/// нечего, а модификаторы дойдут до приложения и, например, выделят текст.
fn layout_count() -> usize {
    unsafe {
        // Вызов без буфера возвращает количество раскладок; со слайсом вернул бы список.
        GetKeyboardLayoutList(None).max(0) as usize
    }
}

/// Раскладка фокусного окна — пишем её в журнал до и после, чтобы по логу было видно, сработало ли
/// переключение.
///
/// Спрашиваем именно чужое окно, а не себя: `GetKeyboardLayout(0)` отдаёт раскладку потока, который
/// его вызвал, а раскладка — свойство потока ввода. У нашего рабочего потока она стоит на месте, даже
/// когда переключатель дошёл до редактора, и живая проверка 2026-12-06 21:01 показывала ложное
/// «04190419 → 04190419 (без изменений)».
fn current_layout() -> u32 {
    unsafe {
        // Окна может не быть (нет фокуса, экран заблокирован) — тогда `GetWindowThreadProcessId`
        // вернёт 0, и остаёмся на своём потоке: журнал честнее покажет отсутствие окна, чем ошибку.
        let focus_thread = GetWindowThreadProcessId(GetForegroundWindow(), None);
        GetKeyboardLayout(if focus_thread == 0 { 0 } else { focus_thread }).0 as usize as u32
    }
}

/// Переключить раскладку так, как это сделал бы человек своей комбинацией.
///
/// Возвращает готовую строку для журнала: либо «что отправили и что получилось», либо причину, по
/// которой мы ничего не отправили. Ошибку не возвращаем принципиально — переключение раскладки не
/// критично для перекодировки текста, и молчать при его отказе честнее, чем ронять весь конвейер.
pub fn switch_layout() -> String {
    switch_layout_with(&toggle_chord())
}

/// Реакция на короткий тап по Caps Lock: переключить раскладку системной комбинацией.
///
/// Гасить включившийся toggle больше нечем и незачем: нажатие «вниз» прячет хук
/// (`CapsPress::Switch` в `crates/core/src/engine.rs`), а Windows переворачивает toggle именно по
/// нажатию. Прежняя схема «отдать нажатие, потом отменить» измерялась в живую и не работала:
/// журнал 2026-12-06 (22:16–22:18) на каждом тапе печатал «гасим toggle: был включён, стало
/// включён», то есть решение строилось на устаревшем чтении состояния (см. [`latch_caps`]).
///
/// Отдельный случай — переключателем в Windows назначена сама Caps (`Toggle\Hotkey = 4`). Штатное
/// переключение происходит по нажатию, которое мы как раз спрятали, поэтому тапаем Caps сами:
/// система сменит раскладку и включит toggle — ровно как без нас.
pub fn switch_by_caps_tap() -> String {
    let toggle = toggle_chord();
    if toggle.chord.as_slice() == [VK_CAPITAL] {
        return format!(
            "{}: переключателем назначена сама Caps — жмём её синтетически ({})",
            toggle.note,
            tap_caps()
        );
    }
    switch_layout_with(&toggle)
}

/// Включить Caps Lock по долгому нажатию: человек Caps нажимал, но нажатие спрятал хук, поэтому
/// система toggle не перевернула. Делаем это сами — тем же тапом, что и в случае `Hotkey = 4`.
///
/// Состояние переключателя после тапа НЕ читаем и в журнал не пишем: `GetKeyState(VK_CAPITAL)`
/// отвечает состоянием очереди ВЫЗЫВАЮЩЕГО потока, а наш рабочий поток клавишных сообщений не
/// разбирает, поэтому значение приходит с запаздыванием на один-два события. Замерено зондом
/// (`SendInput` принимает тап, флаг KEYEVENTF_EXTENDEDKEY на результат не влияет): печатать такую
/// пару «был/стал» — значит уверять человека в том, чего мы не знаем.
pub fn latch_caps() -> String {
    format!("долгое нажатие Caps: включаем toggle сами ({})", tap_caps())
}

/// Один тап по Caps: вниз и вверх. Возвращает, сколько из двух событий принял `SendInput`.
fn tap_caps() -> String {
    let sent = press_chord(&[VK_CAPITAL]);
    format!("SendInput принял {sent} из 2")
}

/// Строка журнала об одной попытке переключения — чистая функция, без Win32.
///
/// Разбор вынесен отдельно намеренно: сам ход трогает живую систему (реестр, `SendInput`, фокусное
/// окно), а такие вещи, как «ни одного события не приняли», хочется проверять тестами, а не
/// нажатиями.
///
/// `wanted` — сколько событий обязан принять `SendInput` (нажатие и отпускание каждой клавиши),
/// `sent` — сколько принял. Это пункт 2.3 аудита 2026-12-06: возврат `press_chord` раньше
/// игнорировался, и журнал писал правдоподобную строку даже когда система не взяла ни одного
/// события. Для сравнения: `crates/win/src/inject.rs:43-49` превращает недосыл в ошибку.
fn layout_note(toggle: &Toggle, wanted: u32, sent: u32, before: u32, after: u32) -> String {
    let chord = describe(&toggle.chord);
    if sent == 0 {
        return format!(
            "{} → {chord} : SendInput не принял ни одного события (0 из {wanted}) — раскладку не меняли",
            toggle.note
        );
    }
    format!(
        "{} → {chord} : раскладка {:08X} → {:08X}{}{}",
        toggle.note,
        before,
        after,
        if before == after {
            " (без изменений)"
        } else {
            ""
        },
        // Частичный приём — это половина нажатой комбинации: модификатор дошёл, а вторая клавиша
        // нет. Такое молча проходит как «без изменений», и без отдельной цифры в журнале его не
        // отличить от честного «переключатель дошёл, но раскладка та же».
        if sent == wanted {
            String::new()
        } else {
            format!(", принято {sent} из {wanted}")
        },
    )
}

/// То же, что [`switch_layout`], но с уже известной комбинацией: тап по Caps читает реестр один раз
/// и тут же проверяет, не является ли переключателем сама Caps.
fn switch_layout_with(toggle: &Toggle) -> String {
    if layout_count() < 2 {
        return String::from("раскладка одна — переключать нечего");
    }
    let before = current_layout();
    // Каждой клавише соответствуют два события: вниз и вверх.
    let wanted = toggle.chord.len() as u32 * 2;
    let sent = press_chord(&toggle.chord);
    // Система обрабатывает переключение асинхронно (через ту же цепочку хуков), поэтому состояние
    // читаем после короткой паузы — иначе журнал показал бы старую раскладку даже при успехе.
    sleep(Duration::from_millis(30));
    layout_note(toggle, wanted, sent, before, current_layout())
}

/// Человекочитаемое имя комбинации для журнала («Alt+Shift»).
fn describe(chord: &[u16]) -> String {
    chord
        .iter()
        .map(|&vk| match vk {
            VK_SHIFT => "Shift",
            VK_CONTROL => "Ctrl",
            VK_MENU => "Alt",
            VK_CAPITAL => "CapsLock",
            _ => "?",
        })
        .collect::<Vec<_>>()
        .join("+")
}

/// Нажать набор клавиш вместе и отпустить в обратном порядке — ровно как делает рука.
/// Возвращает число событий, принятых `SendInput` (обе пачки вместе): по нему видно, что инъекция
/// вообще состоялась.
fn press_chord(keys: &[u16]) -> u32 {
    let down = send(keys, true);
    sleep(Duration::from_millis(20));
    let mut reversed: Vec<u16> = keys.to_vec();
    reversed.reverse();
    let up = send(&reversed, false);
    down + up
}

/// Одно SendInput со всеми клавишами вниз (или вверх). Функция приватна и вызывается только из
/// `press_chord`, поэтому живую систему из тестов достать нельзя.
fn send(keys: &[u16], down: bool) -> u32 {
    let mut inputs = Vec::with_capacity(keys.len());
    for vk in keys {
        let mut flags = KEYBD_EVENT_FLAGS(0);
        if !down {
            flags |= KEYEVENTF_KEYUP;
        }
        inputs.push(INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: VIRTUAL_KEY(*vk),
                    // Скан-код обязателен: часть приложений (и сама цепочка хуков) смотрит на него.
                    wScan: unsafe { MapVirtualKeyW(*vk as u32, MAPVK_VK_TO_VSC) } as u16,
                    dwFlags: flags,
                    time: 0,
                    // 0 — как во всём остальном коде (`inject.rs`): наш хук отличает синтетику по
                    // флагу `LLKHF_INJECTED`, а не по подписи в `dwExtraInfo` (см. `hook.rs`).
                    // Маркер здесь ничего бы не дал, но создал бы ложное ощущение адресности.
                    dwExtraInfo: 0,
                },
            },
        });
    }
    // KEYEVENTF_EXTENDEDKEY для Caps не ставим: у неё скан-код 3A без префикса E0, то есть она НЕ
    // расширенная. Замерено зондом 2026-12-06: тап переворачивает toggle и с этим флагом, и без него,
    // так что прежняя строка «Капс — расширенная клавиша» была просто неверным утверждением.
    unsafe { SendInput(&inputs, size_of::<INPUT>() as i32) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_toggle_values_map_to_modifier_chords() {
        // Соответствия берутся из панели «Язык и регион»: 1 = Alt+Shift, 2 = Ctrl+Shift, 4 = Caps.
        assert_eq!(hotkey_codes("1"), Some(vec![VK_MENU, VK_SHIFT]));
        assert_eq!(hotkey_codes("2"), Some(vec![VK_CONTROL, VK_SHIFT]));
        assert_eq!(hotkey_codes("4"), Some(vec![VK_CAPITAL]));
    }

    #[test]
    fn whitespace_and_unknown_values_are_rejected() {
        // Пробелы допустимы (реестр иногда хранит "1 "), мусор — нет: вызывающий должен узнать об
        // этом и взять системный дефолт. «3» и «5» отвергаем намеренно — см. докстринг функции.
        assert_eq!(hotkey_codes(" 1 "), Some(vec![VK_MENU, VK_SHIFT]));
        assert_eq!(hotkey_codes("3"), None);
        assert_eq!(hotkey_codes("5"), None);
        assert_eq!(hotkey_codes("9"), None);
        assert_eq!(hotkey_codes(""), None);
        assert_eq!(hotkey_codes("alt"), None);
    }

    #[test]
    fn reading_the_registry_never_panics() {
        // Вызов безопасен на любой машине: либо строка, либо None. Тест проверяет именно отсутствие
        // паники — содержимое реестра предсказать нельзя, а бить по живому пути он не должен.
        let _ = read_string(TOGGLE_SUBKEY, TOGGLE_VALUE);
        let _ = read_string(LEGACY_SUBKEY, LEGACY_VALUE);
    }

    #[test]
    fn toggle_choice_is_always_usable() {
        // Комбинация обязана быть непустой и подписанной при любом содержимом реестра: пустой
        // список означал бы «SendInput с нулём записей», а пустая подпись — молчание в журнале.
        let toggle = toggle_chord();
        assert!(!toggle.chord.is_empty());
        assert!(!toggle.note.is_empty());
        assert!(!describe(&toggle.chord).contains('?'));
    }

    #[test]
    fn names_of_parsed_chords_are_the_ones_the_journal_prints() {
        assert_eq!(describe(&[VK_MENU, VK_SHIFT]), "Alt+Shift");
        assert_eq!(describe(&[VK_CONTROL, VK_SHIFT]), "Ctrl+Shift");
        assert_eq!(describe(&[VK_CAPITAL]), "CapsLock");
    }

    #[test]
    fn a_rejected_injection_is_reported_as_no_attempt() {
        // Пункт 2.3: ноль принятых событий — это не «переключатель не сработал», это «нас не
        // послушали». Разница для человека: во втором случае модификаторы даже не дошли до окна.
        let toggle = Toggle {
            chord: vec![VK_CONTROL, VK_SHIFT],
            note: "по реестру: Ctrl+Shift".into(),
        };
        let line = layout_note(&toggle, 4, 0, 0x0409_0409, 0x0409_0409);
        assert!(
            line.contains("не принял ни одного события (0 из 4)"),
            "{line}"
        );
        assert!(line.contains("раскладку не меняли"), "{line}");
        assert!(
            !line.contains("раскладка 0409"),
            "настоящий отказ, а не «без изменений»"
        );
    }

    #[test]
    fn a_partial_injection_shows_the_accepted_count() {
        let toggle = Toggle {
            chord: vec![VK_MENU, VK_SHIFT],
            note: "по реестру: Alt+Shift".into(),
        };
        // Принято меньше половины: дошёл, например, только Alt.
        let partial = layout_note(&toggle, 4, 3, 0x0419_0419, 0x0419_0419);
        assert!(
            partial.contains("(без изменений), принято 3 из 4"),
            "{partial}"
        );
        // Все события на месте, но раскладка та же — это другой случай, и цифры в нём нет.
        let full = layout_note(&toggle, 4, 4, 0x0419_0419, 0x0409_0409);
        assert_eq!(
            full,
            "по реестру: Alt+Shift → Alt+Shift : раскладка 04190419 → 04090409"
        );
    }
}
