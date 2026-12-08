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
    if paths_equal(raw.trim().trim_matches('"'), &exe.display().to_string()) {
        State::On
    } else {
        State::Stale(raw)
    }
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
    use windows::Win32::System::Registry::RegDeleteKeyW;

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

    /// Прогон по-настоящему: `cargo test -p switch-win -- --ignored`.
    ///
    /// Черновой ключ вместо `CurrentVersion\Run` — чтобы проверка не трогала автозапуск человека.
    #[test]
    #[ignore = "пишет в реестр этой машины (черновой ключ)"]
    fn round_trip_writes_reads_and_erases() {
        let key = r"Software\QEX\autostart-probe";
        let value = value_for(Path::new(r"C:\Program Files\qexSwitcher\switch.exe"));
        assert_eq!(read_at(key).expect("пустой ключ читается"), None);
        write_at(key, &value).expect("запись в черновой ключ");
        assert_eq!(
            read_at(key).expect("чтение после записи"),
            Some(value.clone())
        );
        assert!(erase_at(key).expect("удаление существующего значения"));
        assert!(!erase_at(key).expect("удаление отсутствующего значения — не ошибка"));
        erase_key(key);
    }

    /// Снять и сам черновой ключ: `erase_at` удаляет значение, а подключ оставляет пустой.
    fn erase_key(key: &str) {
        let w = to_wide(key);
        // SAFETY: указатель на данные живого вектора; больше этот ключ никто не держит.
        let _ = unsafe { RegDeleteKeyW(HKEY_CURRENT_USER, PCWSTR(w.as_ptr())) };
    }
}
