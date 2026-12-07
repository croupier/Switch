//! Раскладка на macOS: включённые источники ввода, переключение через TIS и состояние Caps Lock.
//!
//! Здесь нет аналога «отправить пользовательскую комбинацию» из `crates/win/src/layout.rs`, и вот
//! почему. На Windows переключатель раскладки — настройка системы (реестр
//! `Keyboard Layout\Toggle\Hotkey`), и надёжнее нажать ровно её, чем менять раскладку в обход чужих
//! настроек. На macOS таких настроек несколько и они перекрываются (Ctrl+Space, Caps Lock, выбор
//! источника в настройках клавиатуры), зато есть прямой API, и он измерен: `TISSelectInputSource`
//! вернул 0, и источник сменился даже из SSH-сессии при заблокированном экране (замер на мини
//! 2026-12-07). Синтетическая клавиша в тех же условиях не сделала ничего — ни с регистром, ни с
//! раскладкой, то есть способ «нажать как человек» без живого человека за клавиатурой невозможно
//! даже проверить.
//!
//! Второе отличие: раскладка на macOS — свойство сессии, а не потока ввода фокусного окна, поэтому
//! читаем её из TIS, а не через окно. Память системы о «своей» раскладке каждого приложения из
//! головы не проверяется вовсе — это пункт живой проверки Этапа 5.

use std::ffi::c_void;

use core_foundation::array::{CFArray, CFArrayRef};
use core_foundation::base::{CFType, TCFType};
use core_foundation::boolean::CFBoolean;
use core_foundation::string::{CFString, CFStringRef};

#[link(name = "Carbon", kind = "framework")]
unsafe extern "C" {
    /// Снимок списка источников. `properties = NULL` — без фильтра, `include_all_installed = 0` —
    /// только включённые. Возвращает массив по Create-правилу; элементы — `TISInputSourceRef`.
    fn TISCreateInputSourceList(properties: *const c_void, include_all_installed: u8) -> CFArrayRef;
    /// Текущий источник клавиатуры сессии (Create-правило).
    fn TISCopyCurrentKeyboardInputSource() -> *const c_void;
    /// Значение свойства источника. По заголовку возвращается `void *` по Get-правилу: отпускать
    /// нельзя, живёт ровно столько, сколько сам источник.
    fn TISGetInputSourceProperty(
        input_source: *const c_void,
        property_key: CFStringRef,
    ) -> *const c_void;
    fn TISSelectInputSource(input_source: *const c_void) -> i32;
    static kTISPropertyInputSourceCategory: CFStringRef;
    static kTISPropertyInputSourceID: CFStringRef;
    static kTISPropertyLocalizedName: CFStringRef;
    static kTISPropertyInputSourceIsEnabled: CFStringRef;
    static kTISPropertyInputSourceIsSelectCapable: CFStringRef;
    static kTISCategoryKeyboardInputSource: CFStringRef;
}

#[link(name = "IOKit", kind = "framework")]
unsafe extern "C" {
    fn IOHIDGetModifierLockState(
        connect: libc::mach_port_t,
        selector: i32,
        state: *mut bool,
    ) -> i32;
    fn IOHIDSetModifierLockState(connect: libc::mach_port_t, selector: i32, state: bool) -> i32;
    fn IOServiceMatching(name: *const libc::c_char) -> *const c_void;
    /// Словарь соответствия забирается вызовом (`CF_RELEASES_ARGUMENT` в заголовке).
    fn IOServiceGetMatchingService(
        main_port: libc::mach_port_t,
        matching: *const c_void,
    ) -> libc::mach_port_t;
    fn IOServiceOpen(
        service: libc::mach_port_t,
        owning_task: libc::mach_port_t,
        kind: u32,
        connect: *mut libc::mach_port_t,
    ) -> i32;
    fn IOServiceClose(connect: libc::mach_port_t) -> i32;
    fn IOObjectRelease(object: libc::mach_port_t) -> i32;
    static kIOMainPortDefault: libc::mach_port_t;
}

/// `kIOHIDParamConnectType` из `IOKit/Headers/hidsystem/IOHIDShared.h:232`.
const IO_HID_PARAM_CONNECT: u32 = 1;
/// `kIOHIDCapsLockState` из `IOKit/Headers/hidsystem/IOHIDParameter.h:330`.
const IO_HID_CAPS_LOCK: i32 = 1;

/// Включённый и выбираемый источник ввода. `name` может совпадать с `id` (замер на мини: у
/// `com.apple.PressAndHold` имя — тот же идентификатор), поэтому в журнал пишем оба.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Source {
    pub id: String,
    pub name: String,
    /// Выбран ли именно он прямо сейчас.
    pub current: bool,
}

impl Source {
    /// Строка для журнала: имя для человека, идентификатор — для сверки с `defaults read
    /// com.apple.HIToolbox`.
    pub fn label(&self) -> String {
        if self.name == self.id {
            self.id.clone()
        } else {
            format!("{} ({})", self.name, self.id)
        }
    }
}

/// Источник с удержанной на нём ссылкой: выбор нужен не идентификатором, а самим объектом из
/// списка, который к моменту переключения уже освобождён.
struct Entry {
    info: Source,
    handle: CFType,
}

/// Идентификатор текущего источника клавиатуры; `None` — система ничего не ответила.
pub fn current_id() -> Option<String> {
    // SAFETY: функция без аргументов, ссылка создана для нас — отдаём её обёртке `CFType`.
    let raw = unsafe { TISCopyCurrentKeyboardInputSource() };
    if raw.is_null() {
        return None;
    }
    let current = unsafe { CFType::wrap_under_create_rule(raw) };
    text(&current, unsafe { kTISPropertyInputSourceID })
}

/// Включённые и выбираемые источники клавиатуры по порядку TIS, с пометкой текущего.
///
/// Пустой список — не «раскладка одна», а «система не ответила»: процесс может быть вне GUI-сессии.
/// Различие важно для журнала, поэтому его различает вызывающий ([`switch_layout`]).
pub fn keyboard_sources() -> Vec<Source> {
    entries().into_iter().map(|entry| entry.info).collect()
}

/// Те же источники, но с живыми ссылками для [`select`].
fn entries() -> Vec<Entry> {
    let current = current_id();
    // SAFETY: оба аргумента тривиальны (NULL-фильтр, «только включённые»), массив создан для нас.
    let raw = unsafe { TISCreateInputSourceList(std::ptr::null(), 0) };
    if raw.is_null() {
        return Vec::new();
    }
    let list = unsafe { CFArray::<CFType>::wrap_under_create_rule(raw) };
    // Категория сравнивается значением константы, а не строкой из заголовка: литерал придумывать
    // незачем, когда система отдаёт её сама.
    let keyboard =
        unsafe { CFString::wrap_under_get_rule(kTISCategoryKeyboardInputSource) }.to_string();
    let mut out = Vec::new();
    for src in list.iter() {
        let Some(category) = text(&src, unsafe { kTISPropertyInputSourceCategory }) else {
            continue;
        };
        if category != keyboard {
            continue;
        }
        // Без фильтра в списке висят палитры: замер на мини 2026-12-07 дал 4 источника, из них два —
        // «Emoji & Symbols» и Press and Hold, и выбор палитры возвращает 0, раскладку не меняя. Для
        // переключателя они только создают ложную пару «было/стало».
        if flag(&src, unsafe { kTISPropertyInputSourceIsEnabled }) != Some(true) {
            continue;
        }
        if flag(&src, unsafe { kTISPropertyInputSourceIsSelectCapable }) != Some(true) {
            continue;
        }
        let Some(id) = text(&src, unsafe { kTISPropertyInputSourceID }) else {
            continue;
        };
        let name =
            text(&src, unsafe { kTISPropertyLocalizedName }).unwrap_or_else(|| id.clone());
        // SAFETY: элемент принадлежит массиву и заимствован по Get-правилу — увеличиваем счётчик
        // сами, чтобы источник дожил до момента выбора.
        let handle = unsafe { CFType::wrap_under_get_rule(src.as_CFTypeRef()) };
        out.push(Entry {
            info: Source {
                current: current.as_deref() == Some(id.as_str()),
                id,
                name,
            },
            handle,
        });
    }
    out
}

/// Переключить раскладку на следующий по списку источник — ближайший аналог пользовательской
/// комбинации на Windows, где `Alt+Shift` тоже ходит по включённым раскладкам.
///
/// Строка для журнала, а не `Result`: смена раскладки не критична для перекодировки, и причину
/// отказа написать проще, чем ронять из-за неё конвейер.
pub fn switch_layout() -> String {
    let sources = entries();
    if sources.is_empty() {
        return String::from(
            "источники ввода не перечислены — переключать нечем (нет текущей сессии)",
        );
    }
    if sources.len() < 2 {
        return format!(
            "раскладка одна ({}) — переключать нечего",
            sources[0].info.label()
        );
    }
    let Some((from, to)) = next_pair(&sources) else {
        let ids = sources
            .iter()
            .map(|s| s.info.label())
            .collect::<Vec<_>>()
            .join(", ");
        return format!("текущий источник не найден среди включённых [{ids}] — не переключаем");
    };
    let status = select(&to.handle);
    switch_note(&from.info, &to.info, current_id().as_deref(), status)
}

/// Реакция на короткий тап по Caps Lock: сменить раскладку.
///
/// На Windows для этого жмётся пользовательская комбинация, здесь — выбор источника. Сам тап мы
/// прячем, а система на macOS переключает раскладку по Caps тоже сама (замер на мини: у
/// `com.apple.keylayout.RussianWin` `DoesCapsLockSwitch = Yes`, `IsCapsLockSwitchAllowed = Yes`), то
/// есть без нашего шага человек получил бы молчание вместо смены языка.
pub fn switch_by_caps_tap() -> String {
    switch_layout()
}

/// Долгое нажатие Caps: включить регистр прямым вызовом HID.
///
/// Синтетический тап по Caps Lock для этого не годится принципиально: короткое нажатие система
/// трактует как переключение раскладки (см. [`switch_by_caps_tap`]), а не регистра, и порог удержания
/// — настройка системы, нам неизвестная. `IOHIDSetModifierLockState` — единственный найденный в SDK
/// способ задать состояние, а не имитировать палец: объявлен в
/// `IOKit/Headers/hidsystem/IOHIDLib.h:128` и экспортируется `IOKit`.
///
/// Замер 2026-12-07 на мини при заблокированном экране: вызов вернул 0, чтение после него дало
/// `state = OFF`, `CGEventSourceFlagsState` — без флага альфа-сдвига; синтетические тап и удержание
/// 700 мс не изменили ни то, ни другое. Значит, в такой сессии не проверен ни один способ, а отказ
/// прямого вызова виден по строке журнала — это пункт живой проверки.
pub fn latch_caps() -> String {
    let was = caps_state();
    match set_caps_lock(true) {
        Err(err) => format!("долгое нажатие Caps: включить не удалось ({err})"),
        // Состояние «после» читается именно после вызова: иначе строка сравнивала бы два одних и
        // тех же чтения.
        Ok(()) => latch_note(was, caps_state()),
    }
}

/// Включён ли Caps Lock. `None` — состояние не прочитано (нет подключения к `IOHIDSystem` или
/// функция отказала); это не «выключен».
pub fn caps_state() -> Option<bool> {
    let connect = open_hid_system()?;
    let mut state = false;
    // SAFETY: указатель на локальную `bool` жив до конца вызова.
    let status = unsafe { IOHIDGetModifierLockState(connect.handle, IO_HID_CAPS_LOCK, &mut state) };
    drop(connect);
    (status == 0).then_some(state)
}

fn set_caps_lock(on: bool) -> Result<(), String> {
    let connect = open_hid_system().ok_or("нет подключения к IOHIDSystem")?;
    // SAFETY: аргументы — целые числа и `bool`.
    let status = unsafe { IOHIDSetModifierLockState(connect.handle, IO_HID_CAPS_LOCK, on) };
    drop(connect);
    if status == 0 {
        Ok(())
    } else {
        Err(format!("IOHIDSetModifierLockState вернул {status}"))
    }
}

/// Подключение к типу `IOHIDSystem` для чтения и записи состояний блокировок: `IOServiceClose` для
/// подключения, `IOObjectRelease` для сервиса.
struct HidConnect {
    handle: libc::mach_port_t,
    service: libc::mach_port_t,
}

impl Drop for HidConnect {
    fn drop(&mut self) {
        // SAFETY: дескрипторы выданы этим же подключением и больше нигде не живут.
        unsafe {
            IOServiceClose(self.handle);
            IOObjectRelease(self.service);
        }
    }
}

// `libc` помечает `mach_task_self` устаревшим в пользу крейта `mach2`; ради одного чтения порта
// системного процесса второй зависимости в workspace не заводим.
#[allow(deprecated)]
fn open_hid_system() -> Option<HidConnect> {
    // SAFETY: `c"IOHIDSystem"` — статическая строка с завершающим нулём; словарь создан для нас и
    // сразу отдаётся вызову, который его забирает.
    let matching = unsafe { IOServiceMatching(c"IOHIDSystem".as_ptr()) };
    if matching.is_null() {
        return None;
    }
    // SAFETY: `kIOMainPortDefault` — экспорт `IOKit`, в заголовке названный синонимом NULL.
    let main_port = unsafe { kIOMainPortDefault };
    // SAFETY: словарь принадлежит нам до этого вызова.
    let service = unsafe { IOServiceGetMatchingService(main_port, matching) };
    if service == 0 {
        return None;
    }
    let mut handle = 0;
    // SAFETY: указатель на локальную переменную; `mach_task_self()` — порт нашего процесса.
    let status = unsafe {
        IOServiceOpen(
            service,
            libc::mach_task_self(),
            IO_HID_PARAM_CONNECT,
            &mut handle,
        )
    };
    if status != 0 {
        // SAFETY: сервис получен выше и больше нигде не живёт.
        unsafe { IOObjectRelease(service) };
        return None;
    }
    Some(HidConnect { handle, service })
}

/// Источник, который нужно выбрать, и текущий. `None` — текущего нет в списке.
///
/// Отдельный случай — источники есть, но ни один не помечен текущим: так отвечает система, например,
/// когда раскладку сменило другое приложение между нашим чтением и выбором. Угадывать позицию не
/// будем: лучше честная строка отказа.
fn next_pair(sources: &[Entry]) -> Option<(&Entry, &Entry)> {
    let index = sources.iter().position(|s| s.info.current)?;
    let next = (index + 1) % sources.len();
    Some((&sources[index], &sources[next]))
}

/// Строка журнала про переключение: что выбрали, что система отдаёт после, и чем она ответила.
fn switch_note(from: &Source, to: &Source, after: Option<&str>, status: i32) -> String {
    let mut line = format!(
        "{} → {} : раскладка {} → {}",
        from.label(),
        to.label(),
        from.id,
        to.id
    );
    if status != 0 {
        line.push_str(&format!(" (TISSelectInputSource вернул {status})"));
    }
    match after {
        Some(id) if id == to.id => {}
        Some(id) => line.push_str(&format!(" — после выбора читаем {id}")),
        None => line.push_str(" — после выбора источник не читается"),
    }
    line
}

/// Строка журнала про включение регистра: разница прочитанных состояний. Отказ вызова описывает
/// сам [`latch_caps`] — там есть текст ошибки.
fn latch_note(was: Option<bool>, now: Option<bool>) -> String {
    match (was, now) {
        (_, None) => {
            String::from("долгое нажатие Caps: вызов принят, состояние прочитать не удалось")
        }
        (Some(true), Some(true)) => String::from("долгое нажатие Caps: регистр был включён и остался"),
        (Some(false), Some(true)) => String::from("долгое нажатие Caps: регистр включён"),
        (Some(true), Some(false)) => String::from("долгое нажатие Caps: вызов принят, регистр сбросился"),
        (None, Some(true)) => String::from("долгое нажатие Caps: регистр включён (до вызова не читался)"),
        (None, Some(false)) => {
            String::from("долгое нажатие Caps: вызов принят, регистр выключен (до вызова не читался)")
        }
        (Some(false), Some(false)) => {
            String::from("долгое нажатие Caps: вызов принят, регистр не переключился")
        }
    }
}

fn text(src: &CFType, key: CFStringRef) -> Option<String> {
    property(src, key).and_then(|value| value.downcast::<CFString>().map(|s| s.to_string()))
}

fn flag(src: &CFType, key: CFStringRef) -> Option<bool> {
    property(src, key)
        .and_then(|value| value.downcast::<CFBoolean>().map(bool::from))
}

/// Значение свойства источника. Обёртка нужна, потому что `core-foundation` не знает тип
/// `TISInputSourceRef`: свойства читаются сырым вызовом, а результат возвращается заимствованным.
fn property(src: &CFType, key: CFStringRef) -> Option<CFType> {
    // SAFETY: источник жив дольше своего `CFType`, ключ — константа системной библиотеки.
    let raw = unsafe { TISGetInputSourceProperty(src.as_CFTypeRef(), key) };
    (!raw.is_null()).then(|| unsafe { CFType::wrap_under_get_rule(raw) })
}

/// Выбор источника по его `TISInputSourceRef`. Возвращает `OSStatus` (`0` = принято).
fn select(source: &CFType) -> i32 {
    // SAFETY: указатель принадлежит `source`, который жив до конца списка.
    unsafe { TISSelectInputSource(source.as_CFTypeRef()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn source(id: &str, name: &str, current: bool) -> Source {
        Source {
            id: id.into(),
            name: name.into(),
            current,
        }
    }

    /// Источник без обращения к системе: тестам нужен только порядок списка.
    fn entry(info: Source) -> Entry {
        Entry {
            info,
            handle: CFString::new("тест").into_CFType(),
        }
    }

    /// Порядок переключения — по списку TIS с переходом через конец: ровно как `Alt+Shift` на
    /// Windows ходит по включённым раскладкам.
    #[test]
    fn next_pair_walks_the_list_in_order() {
        let list = [
            entry(source("a", "ABC", true)),
            entry(source("b", "Russian – PC", false)),
            entry(source("c", "German", false)),
        ];
        let (from, to) = next_pair(&list).expect("текущий есть в списке");
        assert_eq!(from.info.id, "a");
        assert_eq!(to.info.id, "b");
        let last = [entry(source("a", "ABC", false)), entry(source("b", "RU", true))];
        let (_, to) = next_pair(&last).expect("текущий есть в списке");
        assert_eq!(to.info.id, "a", "после последней раскладки идёт первая");
    }

    /// Если текущий источник не в списке, выдумывать позицию нельзя: лучше отказ.
    #[test]
    fn next_pair_refuses_when_current_is_absent() {
        let list = [entry(source("a", "ABC", false)), entry(source("b", "RU", false))];
        assert!(next_pair(&list).is_none());
    }

    #[test]
    fn label_hides_a_duplicated_id() {
        assert_eq!(
            source("com.apple.PressAndHold", "com.apple.PressAndHold", false).label(),
            "com.apple.PressAndHold"
        );
        assert_eq!(
            source("com.apple.keylayout.RussianWin", "Russian – PC", false).label(),
            "Russian – PC (com.apple.keylayout.RussianWin)"
        );
    }

    /// Главная честность строки: если после выбора система отдаёт прежний идентификатор, в журнале
    /// это сказано, а не спрятано под «переключили».
    #[test]
    fn switch_note_reports_a_silent_no_change() {
        let from = source("a", "ABC", true);
        let to = source("b", "RU", false);
        let line = switch_note(&from, &to, Some("a"), 0);
        assert!(line.starts_with("ABC (a) → RU (b) : раскладка a → b"), "{line}");
        assert!(line.contains("после выбора читаем a"), "{line}");
        let line = switch_note(&from, &to, Some("b"), 0);
        assert!(!line.contains("после выбора"), "{line}");
        let line = switch_note(&from, &to, None, -50);
        assert!(line.contains("TISSelectInputSource вернул -50"), "{line}");
        assert!(line.contains("не читается"), "{line}");
    }

    /// «Было/стало» в журнале значат разное: не переключился — это отказ системы, а не наша ошибка.
    #[test]
    fn latch_note_reads_the_difference_between_the_two_states() {
        let line = latch_note(Some(false), Some(false));
        assert!(line.contains("не переключился"), "{line}");
        let line = latch_note(Some(false), Some(true));
        assert!(line.contains("регистр включён"), "{line}");
        // Прочитать «до» нечем, а «после» — включён: утверждать разницу нельзя, и строка это говорит.
        let line = latch_note(None, Some(true));
        assert!(line.contains("не читался"), "{line}");
        let line = latch_note(Some(true), None);
        assert!(line.contains("прочитать не удалось"), "{line}");
        let line = latch_note(Some(true), Some(true));
        assert!(line.contains("и остался"), "{line}");
    }
}
