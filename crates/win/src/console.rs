//! Стандартные потоки ввода-вывода у GUI-процесса.
//!
//! Пререлиз требует, чтобы двойной клик по `switch.exe` не открывал НИКАКОГО окна. Для этого
//! бинарник собирается с `windows_subsystem = "windows"` (см. `crates/app/src/main.rs`), но у
//! такого процесса нет консоли, а значит и у `stdout`/`stderr` нет валидных ручек: первое же
//! `println!` вернуло бы ошибку записи, а макрос `println!` на ошибке паникует. Отдельная беда —
//! запуск из `switch.bat`: рекордер хоткеев читает `stdin` и печатает подсказки, и человек должен
//! видеть их в том же окне меню.
//!
//! Решение — [`prepare_stdio`], который вызывается самым первым делом в `main`:
//! * запущены из окна cmd (меню `switch.bat`) → цепляемся к консоли родителя, и вывод/ввод идут
//!   туда же, куда и у обычного консольного процесса;
//! * запущены двойным кликом → консоли нет ни у кого, направляем все три потока в `NUL`,
//!   чтобы журнальное зеркалирование `println!` никогда не паниковало;
//! * руки уже заняты (вывод в трубу: `for /f` в батнике, перехват `cargo test`) → ничего не
//!   трогаем, иначе сломался бы сбор текста.

use windows::Win32::Foundation::{
    GENERIC_READ, GENERIC_WRITE, HANDLE, HANDLE_FLAG_INHERIT, SetHandleInformation, WIN32_ERROR,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_CREATION_DISPOSITION, FILE_SHARE_MODE,
    FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_TYPE_CHAR, FILE_TYPE_DISK, FILE_TYPE_PIPE,
    FILE_TYPE_REMOTE, GetFileType, OPEN_EXISTING,
};
use windows::Win32::System::Console::{
    ATTACH_PARENT_PROCESS, AttachConsole, FlushConsoleInputBuffer, GetConsoleWindow, GetStdHandle,
    STD_ERROR_HANDLE, STD_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, SetStdHandle,
};
use windows::core::PCWSTR;

/// Общий режим разделяемого чтения/записи: консолями пользуются параллельно несколько
/// процессов, эксклюзивное открытие CONOUT$ было бы отказом.
const SHARE_READ_WRITE: FILE_SHARE_MODE = FILE_SHARE_MODE(FILE_SHARE_READ.0 | FILE_SHARE_WRITE.0);

/// Открыть служебное «устройство» консоли по имени (`CONOUT$`, `CONIN$` или `NUL`).
///
/// `CONOUT$` — экранный буфер той консоли, к которой процесс уже подключён; `CONIN$` — её же
/// ввод; `NUL` — чёрная дыра, запись в неё всегда успешна. Для CreateFileW это обычные файлы
/// спец-пространства \\.\, поэтому открываются тем же вызовом.
fn open_device(name: &str, write: bool) -> Option<HANDLE> {
    let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
    let access = if write {
        (GENERIC_READ | GENERIC_WRITE).0
    } else {
        GENERIC_READ.0
    };
    unsafe {
        CreateFileW(
            // PCWSTR — просто указатель на UTF-16 с завершающим нулём; вектор выше жив до
            // конца вызова.
            PCWSTR(wide.as_ptr()),
            access,
            SHARE_READ_WRITE,
            None,
            // OPEN_EXISTING: эти устройства либо уже есть, либо их не будет вовсе — создавать
            // нечего.
            FILE_CREATION_DISPOSITION(OPEN_EXISTING.0),
            FILE_ATTRIBUTE_NORMAL,
            // Шаблон не нужен; в windows 0.62 это Option, а не нулевая ручка.
            None,
        )
        .ok()
        // Windows возвращает INVALID_HANDLE_VALUE и без кода ошибки — нормализуем в None сами.
        .filter(|handle| !handle.is_invalid())
    }
}

/// Ручка стандартного потока `which` задана и указывает на настоящий файл/трубу.
///
/// Только такой поток оставлен «как есть»: это перенаправление (`for /f` в батнике, `-Redirect...`
/// у PowerShell, захват вывода у cargo test), и подмена его сбила бы сбор текста.
///
/// Консольная ручка (тип `CHAR`) не годится: cmd передаёт ребёнку значение своего экранного
/// буфера, но GUI-процесс к той консоли не подключён, и запись в чужую консольную руку либо
/// гибнет молча, либо падает. Замер 2026-12-05: без подмены `switch --print-config` из-под cmd
/// возвращал код 0, а вывод исчезал целиком.
fn redirected(which: STD_HANDLE) -> bool {
    unsafe {
        GetStdHandle(which)
            .map(|handle| {
                if handle.is_invalid() || handle.0.is_null() {
                    return false;
                }
                matches!(
                    GetFileType(handle),
                    FILE_TYPE_DISK | FILE_TYPE_PIPE | FILE_TYPE_REMOTE
                )
            })
            // GetStdHandle обязан вернуть и ошибку только в случае некорректного идентификатора —
            // трактуем как «ручки нет».
            .unwrap_or(false)
    }
}

/// Итог последнего [`prepare_stdio`]: прицепились ли к консоли и сколько ручек подменили.
/// Нужен диагностике, потому что у `CONOUT$` и `NUL` тот же тип `CHAR`, что у унаследованной
/// консольной руки, и по одному `GetFileType` не понять, была ли подмена.
static PREPARED: std::sync::OnceLock<(bool, u8)> = std::sync::OnceLock::new();

/// Подготовить стандартные потоки под GUI-подсистему. Идемпотентен, паниковать не обязан:
/// худший исход — отсутствие вывода, а не падение слушателя.
pub fn prepare_stdio() {
    let _ = PREPARED.get_or_init(|| unsafe {
        // Уже консольный процесс (`cargo run` в терминале): ручки живые, ничего делать не нужно.
        if !GetConsoleWindow().0.is_null() {
            return (true, 0);
        }
        // Прицепиться к консоли родителя можно, только пока у процесса своей нет; отказ
        // (двойной клик, запуск планировщиком без окна) означает «консоли в природе нет».
        let attached = AttachConsole(ATTACH_PARENT_PROCESS).is_ok();
        let mut replaced = 0u8;
        for which in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
            if redirected(which) {
                continue;
            }
            // Порядок подмены: сначала настоящее устройство консоли (если прицепились), поверх —
            // NUL как страховка, чтобы `println!` гарантированно не паниковал.
            let console_device = if attached {
                if which == STD_INPUT_HANDLE {
                    open_device("CONIN$", false)
                } else {
                    open_device("CONOUT$", true)
                }
            } else {
                None
            };
            let replacement = console_device.or_else(|| open_device("NUL", true));
            // SetStdHandle не закрывает переданную ручку — она живёт до конца процесса, как и
            // положено стандартному потоку. Если даже NUL открыть не удалось, оставляем как было:
            // молчаливый отказ лучше паники в слушателе.
            if let Some(handle) = replacement
                && SetStdHandle(which, handle).is_ok()
            {
                replaced += 1;
            }
        }
        // Обнулить код ошибки, который могли оставить неудачные Attach/Create: следующий
        // Win32-вызов в другом модуле (GetLastError в instance.rs) не должен прочитать его как
        // свой отказ.
        windows::Win32::Foundation::SetLastError(WIN32_ERROR(0));
        (attached, replaced)
    });
}

/// Снять признак наследования со стандартных ручек ЭТОГО процесса.
///
/// Зачем это нужно перед отсоединённым запуском: `CreateProcessW` с `STARTF_USESTDHANDLES` обязан
/// ставить `bInheritHandles = TRUE`, а тогда ребёнок наследует ВСЕ наследуемые ручки родителя —
/// включая трубу, в которую оболочка собирает наш вывод (`& switch.exe … | Out-String`, лог
/// msiexec). Вечный слушатель держал бы её открытой, и вызывающий не дождался бы конца вывода.
/// Замер 2026-12-08 21:39 и 21:42: `--start-listener` поднимал слушателя, но и захват вывода, и
/// `Start-Process -Wait` не возвращались, пока слушатель жил.
///
/// Меняется только флаг в нашей таблице ручек: сами ручки живы, вывод этого процесса не страдает.
pub fn uninherit_std_handles() {
    for which in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
        // SAFETY: GetStdHandle только читает ручку потока; SetHandleInformation меняет её флаг
        // наследования и ничего не закрывает. Невалидную ручку (GUI без консоли) пропускаем.
        unsafe {
            let Ok(handle) = GetStdHandle(which) else {
                continue;
            };
            if handle.is_invalid() || handle.0.is_null() {
                continue;
            }
            let _ = SetHandleInformation(
                handle,
                HANDLE_FLAG_INHERIT.0,
                windows::Win32::Foundation::HANDLE_FLAGS(0),
            );
        }
    }
}

/// Временная диагностика (пререлиз, 2026-12-05): что видит процесс после [`prepare_stdio`].
/// Флаг `--stdio-probe` в `main` печатает этот текст в консоль.
///
/// Только чтение: память [`PREPARED`] не занимается. Раньше здесь стоял `get_or_init`, и вызов
/// диагностики раньше подготовки тихо отменял её саму — `prepare_stdio` после такого вызова
/// выходил бы из `get_or_init` с чужим `(false, 0)` (пункт 11 раздела 3 аудита 2026-12-08).
pub fn probe() -> String {
    let console = unsafe { GetConsoleWindow() };
    let (attached, replaced) = PREPARED.get().copied().unwrap_or((false, 0));
    let mut out = format!(
        "console={} attached={attached} replaced={replaced} ",
        !console.0.is_null()
    );
    for (name, which) in [
        ("in", STD_INPUT_HANDLE),
        ("out", STD_OUTPUT_HANDLE),
        ("err", STD_ERROR_HANDLE),
    ] {
        let text = match unsafe { GetStdHandle(which) } {
            Ok(handle) if handle.is_invalid() => "INVALID".to_string(),
            Ok(handle) if handle.0.is_null() => "NULL".to_string(),
            Ok(handle) => format!(
                "{:#x}/type={}",
                handle.0 as usize,
                unsafe { GetFileType(handle) }.0
            ),
            Err(err) => format!("err({err})"),
        };
        out.push_str(&format!("{name}={text} "));
    }
    out
}

/// Сбросить буфер ввода консоли, чтобы `pause` в конце команды записи действительно ждал.
///
/// Окно записи открывается поверх текущего приложения и получает фокус, поэтому клавиши аккорда
/// уходят не только нашему хуку, но и во входной буфер консоли. Дочитав его, `pause` возвращается
/// мгновенно, и окно закрывается раньше, чем человек успел увидеть итог («применено» /
/// «отменено, файл не изменён»). Очистка буфера оставляет `pause` ожидание настоящего нажатия.
pub fn flush_input() {
    unsafe {
        let Ok(handle) = GetStdHandle(STD_INPUT_HANDLE) else {
            return;
        };
        // Ручка `NUL` (запуск без консоли) имеет тот же тип CHAR, но чистить там нечего: отказ
        // молча игнорируем — подсказки к этому моменту уже напечатаны.
        if handle.is_invalid() || !matches!(GetFileType(handle), FILE_TYPE_CHAR) {
            return;
        }
        let _ = FlushConsoleInputBuffer(handle);
        // Снять код ошибки возможного отказа: следующий Win32-вызов в другом модуле не должен
        // прочитать его как свой.
        windows::Win32::Foundation::SetLastError(WIN32_ERROR(0));
    }
}

#[cfg(test)]
mod tests {
    use super::prepare_stdio;
    use windows::Win32::System::Console::{GetStdHandle, STD_OUTPUT_HANDLE};

    #[test]
    fn prepare_stdio_leaves_test_harness_pipes_alone() {
        // Тесты cargo идут через захваченную трубу: вызов обязан пройти молча и не сломать
        // стандартные потоки, иначе остальные тесты перестанут печатать отчёт.
        prepare_stdio();
        prepare_stdio();
        let out = unsafe { GetStdHandle(STD_OUTPUT_HANDLE) }.expect("ручка stdout на месте");
        assert!(!out.is_invalid(), "stdout подменён на служебное устройство");
    }
}
