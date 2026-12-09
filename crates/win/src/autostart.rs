//! Автозапуск слушателя: одно строковое значение в `HKCU\...\CurrentVersion\Run`.
//!
//! Почему ключ реестра, а не задача Планировщика: значение видно в «Диспетчере задач →
//! Автозагрузка», человек снимает его сам без админских прав, и запуск и так без окна — `switch.exe`
//! собран GUI-подсистемой. Планировщик понадобился бы ради задержки старта, а слушателю достаточно
//! встать в лоток.
//!
//! Почему `HKCU`, а не `HKLM`: установка per-user (`%LOCALAPPDATA%\qexSwitcher`), и продукт не
//! просит админа ни при установке, ни при работе. Машинный ключ поднял бы UAC ровно ради галочки.
//!
//! Единственный владелец значения — сама программа (трей и `--autostart`). Установщик создаёт его
//! только по желанию человека и снимает при удалении: иначе клик в трее через неделю отменило бы
//! «восстановление» компонента MSI.

use std::path::Path;

use windows::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_FILE_NOT_FOUND, ERROR_MORE_DATA, ERROR_PATH_NOT_FOUND, WIN32_ERROR,
};
use windows::Win32::System::Environment::ExpandEnvironmentStringsW;
use windows::Win32::System::Registry::{
    HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_EXPAND_SZ, RRF_RT_REG_SZ, RegDeleteKeyValueW,
    RegGetValueW, RegSetKeyValueW,
};
use windows::core::PCWSTR;

/// Ключ, который проводник читает при входе в систему.
pub const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";

/// Имя значения: именно эту строку человек увидит в списке автозагрузки.
pub const VALUE_NAME: &str = "qexSwitcher";

/// Состояние автозапуска относительно конкретного бинарника.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum State {
    /// Значения нет — при входе программа не стартует.
    Off,
    /// Значение есть и указывает на этот же exe.
    On,
    /// Значение есть, но путь другой: портативную копию перенесли, либо автозапуск включала другая
    /// сборка из другой папки.
    Stale(String),
}

impl State {
    /// Зарегистрирован ли автозапуск ЛЮБОЙ: и наша запись, и устаревшая — это «при входе что-то
    /// стартует». Галочка трея и её клик смотрят именно сюда, иначе запись, оставшаяся от
    /// перенесённой папки, выглядела бы выключенной, а клик по «включённой» галочке добавлял бы
    /// вторую вместо того чтобы снять мёртвую.
    pub fn registered(&self) -> bool {
        !matches!(self, Self::Off)
    }
}

/// Строка для ключа `Run`: путь к exe в кавычках.
///
/// Кавычки нужны всегда, а не только при пробелах: путь может содержать пробелы (русский профиль,
/// «My Documents»), а проводник без кавычек обрезает команду на первом пробеле — слушатель не
/// поднимается вовсе, и человек решает, что автозапуск сломался.
pub fn value_for(exe: &Path) -> String {
    format!("\"{}\"", exe.display())
}

/// Что записано в `RUN_KEY` и совпадает ли это с `exe`.
pub fn state(exe: &Path) -> Result<State, String> {
    Ok(classify(read()?, exe))
}

fn classify(raw: Option<String>, exe: &Path) -> State {
    let Some(raw) = raw else { return State::Off };
    if paths_equal(
        &expand(raw.trim().trim_matches('"')),
        &exe.display().to_string(),
    ) {
        State::On
    } else {
        State::Stale(raw)
    }
}

/// Раскрыть `%ИМЯ%` так же, как это делает проводник при запуске.
///
/// `read_at` допускает и `REG_SZ`, и `REG_EXPAND_SZ`, а значение, написанное другим установщиком,
/// приходит с процентами: `%LOCALAPPDATA%\qexSwitcher\switch.exe` — та же копия, но сравнение строк
/// решение бы выдало «другой файл» (пункт 9 раздела 3 аудита 2026-12-08). Раскрытие нужно только
/// для сравнения: в `State::Stale` остаётся строка как в реестре, чтобы человек видел, что именно
/// лежит в ключе.
///
/// Не удалось раскрыть (нет имени, слишком длинный результат) — возвращаем строку как есть: тогда
/// запись просто не совпадёт с путём и будет показана устаревшей, что честнее догадки.
fn expand(raw: &str) -> String {
    let wide = to_wide(raw);
    // Первый вызов — только ради размера: буфера нет, и ответ приходит числом символов.
    let needed = unsafe { ExpandEnvironmentStringsW(PCWSTR(wide.as_ptr()), None) };
    if needed == 0 {
        return raw.to_string();
    }
    let mut buf = vec![0u16; needed as usize];
    let written = unsafe { ExpandEnvironmentStringsW(PCWSTR(wide.as_ptr()), Some(&mut buf)) };
    // `written` считает символы вместе с нулём; при нехватке места вызов возвращает нужный размер,
    // и строка тогда не целиком — такой ответ лучше отдать как есть, чем обрезанный путь.
    if written == 0 || written > needed {
        return raw.to_string();
    }
    String::from_utf16_lossy(&buf[..(written as usize).saturating_sub(1)])
}

/// Пути равны, если совпадают посимвольно без учёта регистра, а прямой слэш считается обратным.
///
/// Регистр и слэш терпимы, всё остальное — нет: в `Run` лежит ровно то, что записала программа из
/// `current_exe`, и «похожий, но другой путь» означает, что при входе поднимется не эта копия.
fn paths_equal(a: &str, b: &str) -> bool {
    let norm = |c: char| match c {
        '/' => '\\',
        other => other.to_ascii_lowercase(),
    };
    a.chars().map(norm).eq(b.chars().map(norm))
}

/// Прочитать `VALUE_NAME` из `RUN_KEY`. `None` — значения нет.
pub fn read() -> Result<Option<String>, String> {
    read_at(RUN_KEY)
}

/// Записать путь к `exe` в `RUN_KEY`.
pub fn write(exe: &Path) -> Result<(), String> {
    write_at(RUN_KEY, &value_for(exe))
}

/// Снять значение из `RUN_KEY`. `true` — оно было и удалено, `false` — его и так не было.
pub fn erase() -> Result<bool, String> {
    erase_at(RUN_KEY)
}

// Ключ отдельным аргументом нужен тесту round-trip: он ходит в черновой ключ, чтобы проверка
// автозапуска не переписывала настоящую запись автозагрузки человека.

fn read_at(key: &str) -> Result<Option<String>, String> {
    let (key_w, name_w) = (to_wide(key), to_wide(VALUE_NAME));
    let mut size: u32 = 0;
    // Первый вызов — только ради размера: буфера нет, и ожидаемый ответ на него ERROR_MORE_DATA.
    // REG_EXPAND_SZ добавлен к флагу, чтобы значение, написанное другим установщиком, не читалось
    // как ошибка типа.
    let flags = RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ;
    // SAFETY: указатели — на данные живых векторов, `size` — локальная переменная.
    let first = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            PCWSTR(key_w.as_ptr()),
            PCWSTR(name_w.as_ptr()),
            flags,
            None,
            None,
            Some(&mut size),
        )
    };
    if first == ERROR_FILE_NOT_FOUND {
        return Ok(None);
    }
    if first != WIN32_ERROR(0) && first != ERROR_MORE_DATA {
        return Err(win_err("RegGetValueW", first));
    }
    let mut buf = vec![0u16; (size as usize / 2).max(1)];
    let mut written = (buf.len() * 2) as u32;
    // SAFETY: буфер выделен под ровно `size` байт, размер передан в байтах.
    let second = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            PCWSTR(key_w.as_ptr()),
            PCWSTR(name_w.as_ptr()),
            flags,
            None,
            Some(buf.as_mut_ptr() as *mut core::ffi::c_void),
            Some(&mut written),
        )
    };
    if second == ERROR_FILE_NOT_FOUND {
        return Ok(None);
    }
    if second != WIN32_ERROR(0) {
        return Err(win_err("RegGetValueW", second));
    }
    let units = (written as usize / 2).min(buf.len());
    Ok(Some(
        String::from_utf16_lossy(&buf[..units])
            .trim_end_matches('\0')
            .to_string(),
    ))
}

fn write_at(key: &str, value: &str) -> Result<(), String> {
    let (key_w, name_w) = (to_wide(key), to_wide(VALUE_NAME));
    let data = to_wide(value);
    // SAFETY: `data` живёт до конца вызова, длина передана в байтах, REG_SZ — тот же тип, который
    // читает `read_at`.
    let code = unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            PCWSTR(key_w.as_ptr()),
            PCWSTR(name_w.as_ptr()),
            REG_SZ.0,
            Some(data.as_ptr() as *const core::ffi::c_void),
            (data.len() * 2) as u32,
        )
    };
    if code != WIN32_ERROR(0) {
        return Err(win_err("RegSetKeyValueW", code));
    }
    Ok(())
}

fn erase_at(key: &str) -> Result<bool, String> {
    let (key_w, name_w) = (to_wide(key), to_wide(VALUE_NAME));
    // SAFETY: указатели на данные живых векторов, читать функцию больше нечего.
    let code = unsafe {
        RegDeleteKeyValueW(
            HKEY_CURRENT_USER,
            PCWSTR(key_w.as_ptr()),
            PCWSTR(name_w.as_ptr()),
        )
    };
    if code == WIN32_ERROR(0) {
        Ok(true)
    } else if code == ERROR_FILE_NOT_FOUND {
        Ok(false)
    } else {
        Err(win_err("RegDeleteKeyValueW", code))
    }
}

/// Причина отказа человеческими словами: журнал читает человек, а справочник кодов Win32 — никто.
fn win_err(api: &str, code: WIN32_ERROR) -> String {
    let reason = if code == ERROR_FILE_NOT_FOUND {
        "значения нет"
    } else if code == ERROR_PATH_NOT_FOUND {
        "ключа нет"
    } else if code == ERROR_ACCESS_DENIED {
        "нет права записи в реестр"
    } else if code == ERROR_MORE_DATA {
        "значение не влезло в буфер"
    } else {
        "ошибка реестра"
    };
    format!("{api}: {reason} (код {})", code.0)
}

/// UTF-16 с завершающим нулём: реестр принимает только такой вид.
fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use windows::Win32::System::Registry::{
        HKEY, KEY_READ, REG_VALUE_TYPE, RegCloseKey, RegDeleteKeyW, RegOpenKeyExW, RegQueryValueExW,
    };

    #[test]
    fn value_is_always_quoted() {
        assert_eq!(
            value_for(Path::new(r"C:\Users\a b\qexSwitcher\switch.exe")),
            r#""C:\Users\a b\qexSwitcher\switch.exe""#
        );
    }

    #[test]
    fn states_of_recorded_value() {
        let exe = PathBuf::from(r"C:\Apps\switch.exe");
        assert_eq!(classify(None, &exe), State::Off);
        assert_eq!(
            classify(Some(value_for(&exe)), &exe),
            State::On,
            "наша же запись с кавычками"
        );
        assert_eq!(
            classify(Some(value_for(&exe).to_uppercase()), &exe),
            State::On,
            "регистр пути не меняет смысл"
        );
        assert_eq!(
            classify(Some("\"D:\\Old\\switch.exe\"".into()), &exe),
            State::Stale("\"D:\\Old\\switch.exe\"".into()),
            "перенесённая папка — устаревшая запись, а не выключенный автозапуск"
        );
    }

    /// Значение `Run`, написанное другим установщиком, приходит с `%ИМЕНЕМ%`: сравнивать его с путём
    /// к exe надо после раскрытия, иначе та же копия выглядит «другим файлом» (пункт 9 раздела 3
    /// аудита 2026-12-08). `%SystemRoot%` есть у любого процесса Windows, поэтому тест не трогает
    /// окружение и не зависит от порядка прогонов.
    #[test]
    fn a_value_with_percent_signs_is_compared_after_expansion() {
        let root = std::env::var("SystemRoot").expect("SystemRoot есть у любого процесса Windows");
        let exe = PathBuf::from(format!(r"{root}\qexSwitcher\switch.exe"));
        assert_eq!(
            classify(
                Some("\"%SystemRoot%\\qexSwitcher\\switch.exe\"".to_string()),
                &exe
            ),
            State::On,
            "та же копия под именем из реестра"
        );
        assert_eq!(
            classify(Some(r"%SystemRoot%\Old\switch.exe".to_string()), &exe),
            State::Stale(r"%SystemRoot%\Old\switch.exe".to_string()),
            "чужой путь остаётся устаревшим, и в тексте — строка как в реестре"
        );
        assert_eq!(
            expand(r"%SystemRoot%\qexSwitcher"),
            format!(r"{root}\qexSwitcher"),
            "раскрытие даёт тот же путь, что и окружение"
        );
        assert_eq!(
            expand(r"%NAMED_SUCH_VAR_NET%"),
            "%NAMED_SUCH_VAR_NET%",
            "раскрыть нечего — строка остаётся как есть"
        );
    }

    #[test]
    fn registered_means_something_starts_at_logon() {
        assert!(
            !State::Off.registered(),
            "без значения в реестре галочка выключена"
        );
        assert!(
            State::On.registered(),
            "наша запись — включённый автозапуск"
        );
        assert!(
            State::Stale("\"D:\\Old\\switch.exe\"".into()).registered(),
            "мёртвый путь всё равно запись в реестре: галочка показана, клик её снимает"
        );
    }

    /// Прогон по-настоящему: черновой ключ `HKCU\Software\QEX\autostart-probe`, который тест снимает
    /// сам — и при успехе, и при панике. Поэтому проверка стоит в обычном наборе, а не за
    /// `#[ignore]` (пункт §6 аудита 2026-12-08: «очистка ключа на пути паники»).
    #[test]
    fn round_trip_writes_reads_and_erases() {
        let key = r"Software\QEX\autostart-probe";
        let _probe = ProbeKey(key);
        let value = value_for(Path::new(r"C:\Program Files\qexSwitcher\switch.exe"));
        // Старт с зачистки: тест обязан проходить и после чужого аварийного завершения.
        erase_key(key);
        assert_eq!(read_at(key).expect("пустой ключ читается"), None);
        write_at(key, &value).expect("запись в черновой ключ");
        assert_eq!(
            read_at(key).expect("чтение после записи"),
            Some(value.clone())
        );
        assert_eq!(
            value_type_at(key).expect("тип значения читается"),
            REG_SZ,
            "write_at обещает REG_SZ: REG_EXPAND_SZ развернул бы %…% в пути автозапуска"
        );
        assert!(erase_at(key).expect("удаление существующего значения"));
        assert!(!erase_at(key).expect("удаление отсутствующего значения — не ошибка"));
    }

    /// Снять черновой ключ при любом выходе из теста, включая панику: без него аварийный прогон
    /// оставлял бы ключ, и следующий запуск упал бы на первом `assert_eq` с пустым ключом.
    struct ProbeKey<'a>(&'a str);

    impl Drop for ProbeKey<'_> {
        fn drop(&mut self) {
            erase_key(self.0);
        }
    }

    /// Тип записанного значения — прямо из реестра, а не по коду ошибки чтения: `read_at` допускает
    /// и `REG_SZ`, и `REG_EXPAND_SZ`, поэтому подмену типа она не заметит.
    fn value_type_at(key: &str) -> Result<REG_VALUE_TYPE, String> {
        let (key_w, name_w) = (to_wide(key), to_wide(VALUE_NAME));
        let mut opened = HKEY::default();
        // SAFETY: указатели — на данные живых векторов, `opened` — локальная переменная.
        let code = unsafe {
            RegOpenKeyExW(
                HKEY_CURRENT_USER,
                PCWSTR(key_w.as_ptr()),
                None,
                KEY_READ,
                &mut opened,
            )
        };
        if code != WIN32_ERROR(0) {
            return Err(win_err("RegOpenKeyExW", code));
        }
        let mut found = REG_VALUE_TYPE::default();
        // SAFETY: ключ открыт этим потоком; буфер типа — локальная переменная, данные не просим.
        let code = unsafe {
            RegQueryValueExW(
                opened,
                PCWSTR(name_w.as_ptr()),
                None,
                Some(&mut found),
                None,
                None,
            )
        };
        // SAFETY: дескриптор открыт этим же потоком и больше не нужен.
        let _ = unsafe { RegCloseKey(opened) };
        if code != WIN32_ERROR(0) {
            return Err(win_err("RegQueryValueExW", code));
        }
        Ok(found)
    }

    /// Снять и сам черновой ключ: `erase_at` удаляет значение, а подключ оставляет пустой.
    fn erase_key(key: &str) {
        let w = to_wide(key);
        // SAFETY: указатель на данные живого вектора; больше этот ключ никто не держит.
        let _ = unsafe { RegDeleteKeyW(HKEY_CURRENT_USER, PCWSTR(w.as_ptr())) };
    }
}
