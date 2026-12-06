#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

//! Окно настройки хоткея — `switch-ui.exe`.
//!
//! Почему это отдельный бинарник, а не режим `switch.exe`: слушатель работает фоном весь день, и
//! WebView2 ему не нужен — он стоит от 100 МБ памяти и тянет за собой процесс-потомок
//! (`msedgewebview2.exe`). Отдельное окно поднимается только на время настройки и закрывается,
//! когда человек нажал «Сохранить» или «Закрыть».
//!
//! Как окно находит тот же конфиг, что и слушатель: `switch_core::config::locate` ищет
//! `config.json` рядом с исполняемым файлом, а `switch-ui.exe` лежит в той же папке, что и
//! `switch.exe`. Ключ `--config` передаётся из трея тем же способом, что и у консоли: если человек
//! запускал слушатель с другим файлом, окно должно править его, а не соседний по умолчанию.
//!
//! Вкладок ровно две, и логика у них одна и та же: показать текущее значение, дать записать
//! новое, сохранить в своё поле (`hotkey` или `double_hotkey`) и предупредить слушателя сигналом
//! перечитывания. Отличается только поле конфига и подсказка под индикатором.

use std::path::PathBuf;
use std::sync::OnceLock;

use serde::Serialize;
use switch_core::config;
use switch_core::hotkey::Spec;

/// Ключ запуска: какую вкладку открыть. Значения совпадают с идентификаторами вкладок в разметке,
/// чтобы пункт меню трея и аргумент программы не разъезжались.
const ARG_TAB: &str = "--tab";
const ARG_CONFIG: &str = "--config";
const TAB_SINGLE: &str = "hotkey";
const TAB_DOUBLE: &str = "double-hotkey";

/// Вкладка, которую просит открыть трей.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tab {
    Single,
    Double,
}

impl Tab {
    /// Идентификатор вкладки для вебвью (совпадает со значением `data-tab` в разметке).
    fn as_str(self) -> &'static str {
        match self {
            Self::Single => TAB_SINGLE,
            Self::Double => TAB_DOUBLE,
        }
    }
}

/// Значение ключа запуска живёт в `OnceLock`: команды Tauri вызываются из потока вебвью, где
/// `std::env::args()` читать поздно и дорого, а состояние нужно только читать.
static TAB: OnceLock<Tab> = OnceLock::new();
static CONFIG_PATH: OnceLock<Option<PathBuf>> = OnceLock::new();

/// Разбирает аргументы сам, без `clap`: их два, и оба необязательные. Неизвестное значение
/// вкладки — не ошибка, а повод открыть первую: трей не должен из-за опечатки остаться без окна.
fn read_args() -> (Tab, Option<PathBuf>) {
    let mut tab = Tab::Single;
    let mut path: Option<PathBuf> = None;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        let mut value = || args.next();
        match arg.as_str() {
            ARG_TAB => {
                if let Some(raw) = value() {
                    match raw.as_str() {
                        TAB_SINGLE => tab = Tab::Single,
                        TAB_DOUBLE => tab = Tab::Double,
                        _ => {}
                    }
                }
            }
            ARG_CONFIG => {
                if let Some(raw) = value() {
                    path = Some(PathBuf::from(raw));
                }
            }
            _ => {}
        }
    }
    (tab, path)
}

/// Одно поле хоткея в том виде, как его показывает окно: что записано в файле и как это readable
/// для человека.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct Field {
    /// Строка из конфига, как она лежит в файле.
    stored: String,
    /// Каноническая форма (`LCtrl+RShift`) — её и печатаем в «сейчас установлено».
    display: String,
    /// `false` — поле не разбирается нашим парсером; тогда в `display` осталась строка из файла,
    /// и окно обязано сказать об этом честно, а не показывать мусор как валидный хоткей.
    parses: bool,
    empty: bool,
}

/// Снимок настроек для первого кадра окна. Обе вкладки приезжают сразу: переключение вкладки не
/// должно дёргать диск и не может показать устаревшее значение второй вкладки.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct State {
    tab: &'static str,
    /// Полный путь к файлу — его показывает подсказка, чтобы человек понимал, что именно менять.
    path: String,
    hotkey: Field,
    double_hotkey: Field,
    /// Замечания `Config::validate`: например, что одиночный и двойной хоткеи совпадают.
    warnings: Vec<String>,
}

/// Строка конфига → то, что видно человеку. Парсим не молча: окно должно отличать «пусто» от
/// «записано, но не читается».
fn field(raw: &str) -> Field {
    let raw = raw.trim();
    if raw.is_empty() {
        return Field {
            stored: String::new(),
            display: String::new(),
            parses: true,
            empty: true,
        };
    }
    match Spec::parse(raw) {
        Ok(spec) => Field {
            stored: raw.to_string(),
            display: spec.display(),
            parses: true,
            empty: false,
        },
        Err(_) => Field {
            stored: raw.to_string(),
            display: raw.to_string(),
            parses: false,
            empty: false,
        },
    }
}

/// Путь к конфигу из аргументов; `None` означает «как у слушателя» — рядом с бинарником.
///
/// `&'static` получается потому, что значение лежит в `OnceLock` со временем жизни программы:
/// `get` отдаёт ссылку на неё, а не на локальную переменную.
fn explicit_path() -> Option<&'static std::path::Path> {
    CONFIG_PATH.get().and_then(|p| p.as_deref())
}

/// Прочитать конфиг и отдать окно всё нужное для первого кадра.
#[tauri::command]
fn read_state() -> Result<State, String> {
    let loaded = config::load(explicit_path()).map_err(|err| err.to_string())?;
    Ok(State {
        tab: TAB.get().copied().unwrap_or(Tab::Single).as_str(),
        path: loaded.path.display().to_string(),
        hotkey: field(&loaded.config.hotkey),
        double_hotkey: field(&loaded.config.double_hotkey),
        warnings: loaded.warnings,
    })
}

/// Закрыть окно по кнопке «Закрыть».
///
/// Выход делаем через `AppHandle::exit`, а не `window.close()`: окно у нас одно, и `exit` гарантирует,
/// что процесс завершится целиком, вместе с потоком хука клавиатуры (он появится следующим шагом).
#[tauri::command]
fn quit(app: tauri::AppHandle) {
    app.exit(0);
}

fn main() {
    let (tab, path) = read_args();
    // `set` вернёт ошибку, если значение уже задано, — повториться здесь нечему, один процесс это
    // один запуск.
    let _ = TAB.set(tab);
    let _ = CONFIG_PATH.set(path);

    tauri::Builder::default()
        .invoke_handler(tauri::generate_handler![read_state, quit])
        .run(tauri::generate_context!())
        .expect("switch-ui: окно настройки не запустилось");
}
