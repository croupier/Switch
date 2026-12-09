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
use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, GetKeyboardLayout, GetKeyboardLayoutList, INPUT, INPUT_0, INPUT_KEYBOARD,
    KEYBD_EVENT_FLAGS, KEYBDINPUT, KEYEVENTF_KEYUP, MAPVK_VK_TO_VSC, MapVirtualKeyW, SendInput,
    VIRTUAL_KEY,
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

/// Системный дефолт переключателя: левые Alt+Shift. Применяем только когда параметра в реестре нет
/// вовсе (значит, пользователь ничего не менял и у Windows есть свой дефолт). Для значения, которое
/// мы не сумели разобрать, запасная комбинация больше не берётся — см. [`toggle_for`].
pub const DEFAULT_CHORD: [u16; 2] = [VK_MENU, VK_SHIFT];

/// Разобрать значение параметра переключателя в набор нажатий.
///
/// Каждое внутреннее перечисление — одна клавиша комбо; порядок в списке = порядок прижатия
/// (отпускаем в обратном). Возвращаем `None` для значений, которых здесь нет: вызывающий обязан
/// сказать в журнале, что именно он сделал, вместо того чтобы молча нажать не то.
///
/// Значения «3» и «5» здесь сознательно НЕ разобраны: достоверного соответствия у нас нет, а
/// догадка стоила бы того, что человек с ненастроенным переключателем получил бы в приложение
/// правый Alt. Судьбу таких значений решает [`toggle_for`]. По той же причине в `describe` нет
/// имени для правого Alt: комбинация с ним сюда не попадает ниоткуда.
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
///
/// Пустой `chord` — это отказ, а не «нажимать ничего не надо»: [`switch_layout_with`] по нему
/// возвращает `note` и не трогает ввод. Признак намеренно не тип-перечисление, потому что `Toggle`
/// собирается из реестра и живёт только внутри модуля.
struct Toggle {
    chord: Vec<u16>,
    note: String,
}

/// Решение по одному значению параметра: что нажать и что сказать в журнале.
///
/// Чистая функция — ни реестра, ни ввода; [`toggle_chord`] зовёт её для каждого найденного значения.
///
/// Правило с 2026-12-09 (пункт 2.9 аудита): впрыскиваем только ту комбинацию, которую можем назвать.
/// Раньше любое незнакомое значение уходило в запасной Alt+Shift, и человек, выключивший
/// переключатель в панели Windows, получал модификаторы в своём окне: до приложения доходят и
/// Alt, и Shift, и вместо переключения раскладки, например, выделяется текст.
fn toggle_for(raw: &str, label: &str, name: &str) -> Toggle {
    let source = format!("{label}\\{name} = {raw}");
    match hotkey_codes(raw) {
        Some(chord) => Toggle {
            chord,
            note: source,
        },
        // «3» — единственный незнакомый вариант, смысл которого нам известен: в том же ключе
        // `Keyboard Layout\Toggle` он значит «переключатель выключен»
        // (gist.github.com/taina0407/2b81e6499bcef998e48723138b6cafa9, Windows 8.1:
        // «3 = Key Sequences disabled»). Источник о соседних параметрах `Language Hotkey` и
        // `Layout Hotkey`, поэтому формулировка журнала — «не назначен», а не «выключен».
        None if raw.trim() == "3" => Toggle {
            chord: Vec::new(),
            note: format!("{source} — переключатель не назначен, ничего не отправляем"),
        },
        // Всё остальное (в том числе «0», «5» и мусор) смысла не устанавливаем: не отправляем
        // ничего и говорим, что значение не распознано. Запасной Alt+Shift здесь был бы догадкой,
        // которая доходит до чужого окна.
        None => Toggle {
            chord: Vec::new(),
            note: format!("{source} (знакомо только 1/2/4 — ничего не отправляем)"),
        },
    }
}

/// Комбинация, которой система переключает раскладку на этой машине.
///
/// Отдельная функция ради тестируемости: разбор значения реестра не требует ни реестра, ни ввода.
fn toggle_chord() -> Toggle {
    for (subkey, name, label) in [
        (TOGGLE_SUBKEY, TOGGLE_VALUE, r"Keyboard Layout\Toggle"),
        (LEGACY_SUBKEY, LEGACY_VALUE, r"Control\Keyboard Layout"),
    ] {
        if let Some(raw) = read_string(subkey, name) {
            return toggle_for(&raw, label, name);
        }
    }
    // Параметра нет вовсе — это не «значение не распознано», а дефолт самой Windows.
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
/// включён», то есть решение строилось на устаревшем чтении состояния. Чтение [`caps_state`] через
/// присоединение очереди фокусного окна позднее оказалось надёжным, но отдавать нажатие и гасить его
/// задним числом всё равно нельзя: приложения видят нажатие раньше, чем мы узнаем состояние.
///
/// Отдельный случай — переключателем в Windows назначена сама Caps (`Toggle\Hotkey = 4`). Штатное
/// переключение происходит по нажатию, которое мы как раз спрятали, поэтому тапаем Caps сами:
/// система сменит раскладку и включит toggle — ровно как без нас.
pub fn switch_by_caps_tap() -> String {
    let toggle = toggle_chord();
    if toggle.chord.as_slice() == [VK_CAPITAL] {
        return format!(
            "{}: переключателем назначена сама Caps — жмём её синтетически (SendInput принял {} из 2)",
            toggle.note,
            tap_caps()
        );
    }
    switch_layout_with(&toggle)
}

/// Долгое нажатие Caps: перевернуть toggle синтетическим тапом и ЧЕСТНО сказать, вышел ли он.
///
/// Тап нужен именно от нас, потому что нажатие человек делал, но хук его спрятал.
///
/// Состояние ДО и ПОСЛЕ читаем ([`caps_state`]) и пишем результат в журнал: до 2026-12-08 строка
/// была «включаем toggle сами (SendInput принял 2 из 2)», и по замеру того вечера она врала — на
/// стенде с Punto Switcher четыре тапа подряд (23:22:14, 23:22:17, 23:22:30, 23:27:49) были приняты
/// системой, а переключатель остался включённым, потому что чужой глобальный хук съел синтетическую
/// Caps. `SendInput` отвечает только за то, что события ушли в очередь ввода.
pub fn latch_caps() -> String {
    let before = caps_state();
    let sent = tap_caps();
    latch_note(before, wait_caps(before), sent)
}

/// Состояние переключателя Caps Lock: `Some(true)` — включён, `None` — не прочитано.
///
/// `GetKeyState(VK_CAPITAL)` отвечает состоянием очереди ВЫЗЫВАЮЩЕГО потока, а наш рабочий поток
/// клавишных сообщений не разбирает — без присоединения значение отстаёт на событие. Поэтому
/// временно присоединяем очередь фокусного окна, ровно как для раскладки в [`current_layout`].
/// Замер 2026-12-08 23:29 (PowerShell, тот же приём): состояние `включён` удерживалось сквозь три
/// тапа при живом Punto Switcher и перевернулось на `выключен` за один тап сразу после его снятия,
/// то есть чтение показывает реальность, а не нашу очередь.
///
/// `None` — окна фокуса нет (экран заблокирован, UAC-стол) либо присоединение очереди отклонено.
fn caps_state() -> Option<bool> {
    unsafe {
        let focus = GetForegroundWindow();
        if focus.is_invalid() {
            return None;
        }
        let target = GetWindowThreadProcessId(focus, None);
        if target == 0 {
            return None;
        }
        // Отсоединяем обязательно: присоединённая чужая очередь меняет поведение ввода нашего
        // потока, а держим мы её ровно на время одного чтения.
        if !AttachThreadInput(GetCurrentThreadId(), target, true).as_bool() {
            return None;
        }
        let toggled = GetKeyState(VK_CAPITAL as i32) & 1 == 1;
        let _ = AttachThreadInput(GetCurrentThreadId(), target, false);
        Some(toggled)
    }
}

/// Сколько раз перечитать toggle, ожидая, пока тап дойдёт до системы (цепочка хуков асинхронна).
const CAPS_READ_TRIES: u32 = 8;
const CAPS_READ_STEP_MS: u64 = 20;

/// Дождаться переворота toggle после тапа. Возвращает последнее прочитанное состояние.
///
/// Повторную инъекцию сознательно НЕ делаем: чужой хук, съевший первый тап, съест и второй, а если
/// первый просто опоздал, второй вернул бы состояние назад. Худшее время ожидания — 160 мс, и
/// только при неудаче; при успехе цикл выходит на первом же чтении.
fn wait_caps(before: Option<bool>) -> Option<bool> {
    let mut last = caps_state();
    for _ in 0..CAPS_READ_TRIES {
        if last != before {
            return last;
        }
        sleep(Duration::from_millis(CAPS_READ_STEP_MS));
        last = caps_state();
    }
    last
}

/// Строка журнала об одном долгом нажатии Caps — чистая функция, без Win32.
fn latch_note(before: Option<bool>, after: Option<bool>, sent: u32) -> String {
    fn name(state: bool) -> &'static str {
        if state {
            "включён"
        } else {
            "выключен"
        }
    }
    if sent == 0 {
        return String::from(
            "долгое нажатие Caps: SendInput не принял ни одного события (0 из 2) — toggle не тронут",
        );
    }
    match (before, after) {
        (Some(b), Some(a)) if b != a => format!(
            "долгое нажатие Caps: toggle переключён: было {}, стало {} (принято {sent} из 2)",
            name(b),
            name(a)
        ),
        (Some(_), Some(a)) => format!(
            "долгое нажатие Caps: toggle НЕ перевернулся — остался {} (принято {sent} из 2); \
             синтетическое событие съел чужой глобальный хук (Punto Switcher, агент безопасности)",
            name(a),
        ),
        _ => format!(
            "долгое нажатие Caps: тап отправлен (принято {sent} из 2), состояние toggle прочитать \
             не удалось — нет фокусного окна или чужая очередь ввода недоступна"
        ),
    }
}

/// Один тап по Caps: вниз и вверх. Возвращает, сколько из двух событий принял `SendInput`.
fn tap_caps() -> u32 {
    press_chord(&[VK_CAPITAL])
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
    // Пустая комбинация — отказ: ни одного события мы не отправляли, поэтому и строки о раскладке
    // до и после быть не может. См. [`Toggle`].
    if toggle.chord.is_empty() {
        return toggle.note.clone();
    }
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
        // этом и отказаться от инъекции. «3» и «5» отвергаем намеренно — см. докстринг функции.
        assert_eq!(hotkey_codes(" 1 "), Some(vec![VK_MENU, VK_SHIFT]));
        assert_eq!(hotkey_codes("3"), None);
        assert_eq!(hotkey_codes("5"), None);
        assert_eq!(hotkey_codes("9"), None);
        assert_eq!(hotkey_codes(""), None);
        assert_eq!(hotkey_codes("alt"), None);
    }

    #[test]
    fn an_unrecognised_toggle_value_no_longer_borrows_the_default_chord() {
        // Пункт 2.9 аудита 2026-12-08. Контроль на старом коде: обе строки ниже содержали бы
        // «берём Alt+Shift», и `chord` был бы непустым — то есть модификаторы ушли бы в окно человека
        // с выключенным переключателем.
        for raw in ["0", "3", "5", "9", "alt", ""] {
            let toggle = toggle_for(raw, r"Keyboard Layout\Toggle", "Hotkey");
            assert!(
                toggle.chord.is_empty(),
                "значение {raw:?} не должно давать комбинацию: {:?}",
                toggle.chord
            );
            assert!(
                toggle.note.contains("ничего не отправляем"),
                "{raw}: {}",
                toggle.note
            );
        }
        // Смысл значения «3» известен («переключатель выключен»), поэтому журнал говорит точнее.
        let disabled = toggle_for("3", r"Keyboard Layout\Toggle", "Hotkey");
        assert!(disabled.note.contains("не назначен"), "{}", disabled.note);
        // Источник значения обязан остаться в журнале: по нему человек найдёт свой переключатель.
        assert!(
            disabled
                .note
                .starts_with(r"Keyboard Layout\Toggle\Hotkey = 3"),
            "{}",
            disabled.note
        );
    }

    #[test]
    fn a_recognised_toggle_value_still_gives_its_chord() {
        // Регрессия на отказ: разбор найденных комбинаций не должен пострадать от нового правила.
        for (raw, chord) in [
            ("1", vec![VK_MENU, VK_SHIFT]),
            ("2", vec![VK_CONTROL, VK_SHIFT]),
            ("4", vec![VK_CAPITAL]),
        ] {
            let toggle = toggle_for(raw, r"Keyboard Layout\Toggle", "Hotkey");
            assert_eq!(toggle.chord, chord, "{raw}");
            assert!(
                !toggle.note.contains("ничего не отправляем"),
                "{raw}: {}",
                toggle.note
            );
        }
        // Пробел вокруг значения не меняет решения.
        assert_eq!(
            toggle_for(" 2 ", r"Keyboard Layout\Toggle", "Hotkey").chord,
            vec![VK_CONTROL, VK_SHIFT]
        );
    }

    #[test]
    fn switch_layout_with_an_unassigned_toggle_sends_nothing() {
        // Отказ обязан доходить до журнала готовой строкой и не трогать ввод: здесь нет ни
        // `SendInput`, ни чтения реестра — иначе тест бил бы по живой системе.
        let toggle = toggle_for("3", r"Keyboard Layout\Toggle", "Hotkey");
        let line = switch_layout_with(&toggle);
        assert_eq!(line, toggle.note);
        assert!(line.contains("ничего не отправляем"), "{line}");
        assert!(
            !line.contains("раскладка"),
            "событий не было, значит и раскладки не меняли: {line}"
        );
        // То же через точку входа тапа по Caps: пустая комбинация не совпадает с `[VK_CAPITAL]`.
        let by_caps = switch_layout_with(&toggle_for("0", r"Keyboard Layout\Toggle", "Hotkey"));
        assert!(by_caps.contains("ничего не отправляем"), "{by_caps}");
    }

    #[test]
    fn reading_the_registry_never_panics() {
        // Вызов безопасен на любой машине: либо строка, либо None. Тест проверяет именно отсутствие
        // паники — содержимое реестра предсказать нельзя, а бить по живому пути он не должен.
        let _ = read_string(TOGGLE_SUBKEY, TOGGLE_VALUE);
        let _ = read_string(LEGACY_SUBKEY, LEGACY_VALUE);
    }

    #[test]
    fn a_toggle_is_either_a_named_chord_or_an_explicit_refusal() {
        // При любом содержимом реестра решение обязано быть либо непустой и подписанной комбинацией,
        // либо явным отказом с подписью: пустая комбинация без подписи означала бы молчание в
        // журнале, непустая при выключенном переключателе — SendInput в чужое окно.
        let toggle = toggle_chord();
        assert!(!toggle.note.is_empty());
        if toggle.chord.is_empty() {
            assert!(
                toggle.note.contains("ничего не отправляем"),
                "{}",
                toggle.note
            );
        } else {
            assert!(!describe(&toggle.chord).contains('?'), "{}", toggle.note);
        }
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

    #[test]
    fn a_flipped_caps_toggle_is_reported_as_both_states() {
        // Успех: журнал обязан назвать и было, и стало — по нему человек понимает, туда ли
        // переключилось.
        assert_eq!(
            latch_note(Some(true), Some(false), 2),
            "долгое нажатие Caps: toggle переключён: было включён, стало выключен (принято 2 из 2)"
        );
        assert!(
            latch_note(Some(false), Some(true), 2).contains("было выключен, стало включён"),
            "{}",
            latch_note(Some(false), Some(true), 2)
        );
    }

    #[test]
    fn an_eaten_caps_tap_blames_the_foreign_hook_instead_of_claiming_success() {
        // Замер 2026-12-08 23:22–23:27: четыре тапа подряд приняты (`sent = 2`), состояние не
        // перевернулось — Punto Switcher съедал синтетическую Caps. Прежняя строка утверждала, что
        // мы «включаем toggle сами», и человек оставался с зажатым регистром.
        let line = latch_note(Some(true), Some(true), 2);
        assert!(line.contains("НЕ перевернулся"), "{line}");
        assert!(line.contains("остался включён"), "{line}");
        assert!(line.contains("чужой глобальный хук"), "{line}");
        assert!(
            !line.contains("переключён:"),
            "не смектировать успех: {line}"
        );
    }

    #[test]
    fn an_unreadable_caps_state_never_claims_a_result() {
        // Нет фокусного окна (UAC, заблокированный экран) — читаем None, и обещать переворот право
        // не на чем. То же, если состояние прочиталось только после тапа.
        let before = latch_note(None, None, 2);
        assert!(before.contains("не удалось"), "{before}");
        assert!(!before.contains("переключён"), "{before}");
        assert!(!latch_note(None, Some(true), 2).contains("переключён"));
        assert!(latch_note(Some(false), None, 2).contains("не удалось"));
    }

    #[test]
    fn a_rejected_caps_tap_says_the_toggle_was_not_touched() {
        // Ноль принятых событий — отдельная ветка: состояние читать бессмысленно, система нас не
        // послушала ещё на SendInput.
        let line = latch_note(Some(false), Some(false), 0);
        assert!(line.contains("не принял ни одного события"), "{line}");
        assert!(line.contains("toggle не тронут"), "{line}");
    }

    #[test]
    fn reading_the_caps_state_never_panics() {
        // Вызов из тестового потока без присоединённой очереди обязан вернуть Some или None, но не
        // упасть: рабочий поток зовёт его на каждом долгом нажатии Caps.
        let _ = caps_state();
    }

    /// Зонд для ручной проверки: печатает строку журнала так, как её выдал бы рабочий поток.
    ///
    /// Запускаем отдельно (`cargo test -p switch-win -- --ignored`), потому что она трогает живую
    /// систему — реально переворачивает переключатель Caps Lock на машине, где запущена.
    #[test]
    #[ignore = "переворачивает живой Caps Lock"]
    fn caps_journal_line_probe() {
        println!("до: {:?}", caps_state());
        println!("{}", latch_caps());
        println!("после: {:?}", caps_state());
    }
}
