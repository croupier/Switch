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
//!
//! Почему клавиатуру слушает низкий хук, а не страница: вебвью получает события только когда
//! окно в фокусе и не видит часть комбинаций (`Win+…`, кнопки, которые уже съел слушатель).
//! `WH_KEYBOARD_LL` ставится этим процессом позже, чем у слушателя, а вызываются хуки в обратном
//! порядке установки — значит окно съедает нажатия первым, и назначаемая комбинация не запускает
//! действие. Пока запись не начата, хука нет вовсе: клавиши идут всем, как обычно.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use serde::Serialize;
use switch_core::config;
use switch_core::engine::RuleKind;
use switch_core::hotkey::Spec;
use switch_core::record::{self, Capture, Note};
use tauri::{AppHandle, Emitter, Manager, State};

/// Ключ запуска: какую вкладку открыть. Значения совпадают с идентификаторами вкладок в разметке,
/// чтобы пункт меню трея и аргумент программы не разъезжались.
const ARG_TAB: &str = "--tab";
const ARG_CONFIG: &str = "--config";
const TAB_SINGLE: &str = "hotkey";
const TAB_DOUBLE: &str = "double-hotkey";

/// Имена событий, которые Rust шлёт странице во время записи. Строки должны совпадать с `app.js`.
const EVENT_NOTE: &str = "record-note";
const EVENT_DONE: &str = "record-done";

/// Заголовок окна — обязан совпадать с `app.windows[0].title` в `tauri.conf.json`: по нему второй
/// экземпляр ищет уже открытое окно, чтобы поднять его. Tauri заголовок берёт из конфига, поэтому
/// читаем мы, а не задаём.
const WINDOW_TITLE: &str = "qexSwitcher · запись хоткея";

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

    /// Какое поле конфига правит эта вкладка.
    fn kind(self) -> RuleKind {
        match self {
            Self::Single => RuleKind::Hotkey,
            Self::Double => RuleKind::DoubleHotkey,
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
                    tab = tab_of(&raw);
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

/// Строка вкладки (из аргумента или от страницы) → вкладка. Неизвестное значение трактуем как
/// первую вкладку — ровно как в аргументах командной строки.
fn tab_of(raw: &str) -> Tab {
    match raw {
        TAB_DOUBLE => Tab::Double,
        _ => Tab::Single,
    }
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

/// Снимок настроек для первого кадра окна и для кадра после сохранения. Обе вкладки приезжают
/// сразу: переключение вкладки не должно дёргать диск и не может показать устаревшее значение
/// второй вкладки.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct Snapshot {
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
fn explicit_path() -> Option<&'static Path> {
    CONFIG_PATH.get().and_then(|p| p.as_deref())
}

/// Прочитать конфиг и отдать окно всё нужное для кадра.
fn snapshot() -> Result<Snapshot, String> {
    let loaded = config::load(explicit_path()).map_err(|err| err.to_string())?;
    Ok(Snapshot {
        tab: TAB.get().copied().unwrap_or(Tab::Single).as_str(),
        path: loaded.path.display().to_string(),
        hotkey: field(&loaded.config.hotkey),
        double_hotkey: field(&loaded.config.double_hotkey),
        warnings: loaded.warnings,
    })
}

#[tauri::command]
fn read_state() -> Result<Snapshot, String> {
    snapshot()
}

/// Состояние записи в этом процессе.
///
/// Два флага, а не одно состояние: `recording` защищает от второй одновременной подписки на
/// клавиатуру (хук в процессе один), а `aborted` отличает «человек дописал комбинацию» от «мы
/// сами прервали запись» — во втором случае итог выбрасывается, даже если рекордер что-то успел
/// набрать.
#[derive(Default)]
struct Ui {
    recording: AtomicBool,
    aborted: AtomicBool,
}

/// Событие записи в том виде, как его понимает страница. `event` — короткое имя, чтобы в JS не
/// пришлось разбирать сериализованный Rust-enum.
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct NoteMsg {
    tab: &'static str,
    event: &'static str,
    key: Option<String>,
    combo: Option<String>,
}

impl NoteMsg {
    fn new(note: &Note, tab: &'static str) -> NoteMsg {
        let mut msg = NoteMsg {
            tab,
            event: "",
            key: None,
            combo: None,
        };
        match note {
            Note::Key(key) => {
                msg.event = "key";
                msg.key = Some(key.display());
            }
            Note::Removed(key) => {
                msg.event = "removed";
                msg.key = Some(key.display());
            }
            Note::Capped => msg.event = "capped",
            Note::Finished(spec) => {
                msg.event = "finished";
                msg.combo = Some(spec.clone());
            }
            Note::Cancelled => msg.event = "cancelled",
        }
        msg
    }
}

/// Итог записи для страницы.
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct DoneMsg {
    tab: &'static str,
    /// `done` | `cancelled` | `timeout` | `failed` | `aborted`.
    outcome: &'static str,
    combo: Option<String>,
    error: Option<String>,
}

impl DoneMsg {
    fn new(outcome: record::Recorded, aborted: bool, tab: &'static str) -> DoneMsg {
        if aborted {
            return DoneMsg {
                tab,
                outcome: "aborted",
                combo: None,
                error: None,
            };
        }
        match outcome {
            record::Recorded::Done(spec) => DoneMsg {
                tab,
                outcome: "done",
                combo: Some(spec),
                error: None,
            },
            record::Recorded::Cancelled => DoneMsg {
                tab,
                outcome: "cancelled",
                combo: None,
                error: None,
            },
            record::Recorded::TimedOut => DoneMsg {
                tab,
                outcome: "timeout",
                combo: None,
                error: None,
            },
            record::Recorded::Failed(err) => DoneMsg {
                tab,
                outcome: "failed",
                combo: None,
                error: Some(err),
            },
        }
    }
}

/// Ответ «можно ли вообще слушать клавиатуру из этого окна». Вне Windows окна настройки пока нет:
/// `switch-win` собирается только под Windows, и этап окон — Windows.
#[cfg(not(windows))]
fn start_impl(_app: &AppHandle, _ui: &Ui, _tab: Tab) -> Result<(), String> {
    Err("окно настройки умеет слушать клавиатуру пока только в Windows".to_string())
}

/// Запуск записи: отдельная нить, потому что `record::record` блокируется до конца записи, а
/// поток Tauri должен продолжать обслуживать окно.
#[cfg(windows)]
fn start_impl(app: &AppHandle, ui: &Ui, tab: Tab) -> Result<(), String> {
    // `swap` вместо проверки: два клика подряд могут прийти из разных потоков вебвью, и «проверил
    // потом поставил» пропустило бы второй хук. Второй — ошибка, хук в процессе один.
    if ui.recording.swap(true, Ordering::SeqCst) {
        return Err("запись уже идёт".to_string());
    }
    ui.aborted.store(false, Ordering::SeqCst);

    let handle = app.clone();
    let label = tab.as_str();
    std::thread::spawn(move || {
        let ui = handle.state::<Ui>();
        let mut backend = switch_win::hook::KeyboardHook::new();
        // `Capture::Consume`: нажатия записи не должны дойти ни до приложений (человек жмёт
        // Ctrl+Shift не для того, чтобы печатать), ни до слушателя (иначе назначаемая комбинация в
        // тот же момент запустила бы перекодировку).
        let outcome = record::record(&mut backend, stop_hook, Capture::Consume, &mut |note| {
            let _ = handle.emit(EVENT_NOTE, NoteMsg::new(&note, label));
        });
        let aborted = ui.aborted.load(Ordering::SeqCst);
        // Флаг снимаем до события: страница по «record-done» может сразу начать новую запись.
        ui.recording.store(false, Ordering::SeqCst);
        let _ = handle.emit(EVENT_DONE, DoneMsg::new(outcome, aborted, label));
    });
    Ok(())
}

/// Снять хук с потока, который его поставил. `fn()` без аргументов — то, что ждёт
/// `switch_core::record::record` в параметре `stop`.
#[cfg(windows)]
fn stop_hook() {
    switch_win::hook::quit();
}

#[cfg(windows)]
fn hook_is_up() -> bool {
    switch_win::hook::is_listening()
}

#[cfg(not(windows))]
fn stop_hook() {}

#[cfg(not(windows))]
fn hook_is_up() -> bool {
    false
}

/// Прервать запись: итог будет выброшен, хук снят.
///
/// Повтор нужен из-за гонки при старте: `HOOK_THREAD` выставляется сразу после `SetWindowsHookExW`,
/// а очередь сообщений потока появляется только с первым `GetMessageW`. Попадание в паузу значит,
/// что единственный сигнал остановки потерян и клавиатура останется перехваченной.
fn cancel_recording(app: &AppHandle) {
    // Флаги ставим внутри блока: `State` — только одалживание данных Tauri, и нам важно отпустить
    // его до сна в цикле повторов.
    {
        let ui = app.state::<Ui>();
        if !ui.recording.load(Ordering::SeqCst) {
            return;
        }
        ui.aborted.store(true, Ordering::SeqCst);
    }
    // Поток хука обычно просыпается с первого сигнала; 200 мс — потолок, после которого остаётся
    // положиться на общий таймаут рекордера.
    for _ in 0..10 {
        stop_hook();
        if !hook_is_up() {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Начать запись комбинации для вкладки `kind`.
#[tauri::command]
fn record_start(app: AppHandle, ui: State<'_, Ui>, kind: String) -> Result<(), String> {
    start_impl(&app, &ui, tab_of(&kind))
}

/// Остановить запись по кнопке («Стоп») — без сохранения того, что уже набрано.
#[tauri::command]
fn record_stop(app: AppHandle) -> Result<(), String> {
    cancel_recording(&app);
    Ok(())
}

/// Что вернул `save`: обновлённый снимок конфига и текст для строки состояния.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Saved {
    snapshot: Snapshot,
    /// Как применилось работающему слушателю (или почему не применилось).
    applied: String,
    /// Предупреждение по записи: одинокий модификатор, двойное из нескольких клавиш.
    advice: Option<String>,
}

/// Записать поле конфига и поднять слушателя на перечитывание.
///
/// Порядок такой же, как в консоли: сначала честная проверка строки, потом запись, потом сигнал.
/// Файл правит `switch_core::config::set_hotkey` — тот же код, что у `--set-hotkey`, поэтому
/// сохранённое окно и консоль сохраняют одинаково.
#[tauri::command]
fn save(app: AppHandle, ui: State<'_, Ui>, kind: String, spec: String) -> Result<Saved, String> {
    if ui.recording.swap(false, Ordering::SeqCst) {
        cancel_recording(&app);
        return Err("запись ещё идёт — отпустите клавиши".to_string());
    }
    let tab = tab_of(&kind);
    let parsed = Spec::parse(&spec).map_err(|err| format!("{err}"))?;
    let loaded = config::load(explicit_path()).map_err(|err| err.to_string())?;
    config::set_hotkey(&loaded.path, tab.kind(), &spec).map_err(|err| err.to_string())?;
    // Снимок перечитываем с диска: так окно показывает то, что действительно сохранилось, и
    // приводит предупреждения валидации (`hotkey` == `double_hotkey`), которые услышит слушатель.
    let snapshot = snapshot()?;
    Ok(Saved {
        snapshot,
        applied: notify_reload(&loaded.path),
        advice: advice(tab, &parsed),
    })
}

/// То же предупреждение, что печатает консольная запись: оно касается смысла правила, а не оболочки.
fn advice(tab: Tab, parsed: &Spec) -> Option<String> {
    if tab == Tab::Single {
        return record::hint(&parsed.display());
    }
    (parsed.tokens.len() > 1).then(|| {
        format!(
            "двойное нажатие из {} клавиш придётся два раза подряд удерживать синхронно — \
             надёжнее одна клавиша",
            parsed.tokens.len()
        )
    })
}

#[cfg(windows)]
fn notify_reload(_path: &Path) -> String {
    match switch_win::ipc::post(switch_win::ipc::Signal::Reload) {
        Ok(listener) => {
            format!("применено: слушатель (pid {listener}) перезапускается и перечитает конфиг")
        }
        Err(err) => format!("на лету не применилось: {err}"),
    }
}

#[cfg(not(windows))]
fn notify_reload(_path: &Path) -> String {
    "на лету не применилось: перезапустите switch вручную".to_string()
}

/// Закрыть окно по кнопке «Закрыть».
///
/// Выход делаем через `AppHandle::exit`, а не `window.close()`: окно у нас одно, и `exit` гарантирует,
/// что процесс завершится целиком, вместе с потоком хука клавиатуры. Хук при этом снимается явно:
/// иначе, если человек закрыл окно во время записи, перехват клавиатуры пережил бы процесс ровно
/// до выхода — а выходить он не обязан, потому что нить записи блокирована на том же хуке.
#[tauri::command]
fn quit(app: AppHandle) {
    cancel_recording(&app);
    app.exit(0);
}

fn main() {
    // Окно одно на сессию. Трей тоже бережёт слот ребёнка, но слушатель после «Сохранить»
    // перезапускает себя (сигнал Reload) и слот забывает: без охраны следующий клик поставил бы
    // второе окно со вторым рекордером, и человек не понял бы, какое окно что записало.
    //
    // `let` обязателен: `if let Err(..)` выбросил бы Guard вместе со временным значением, и имя
    // освободилось бы до создания окна.
    #[cfg(windows)]
    let _single = match switch_win::instance::acquire(switch_win::instance::SETTINGS) {
        Ok(guard) => guard,
        Err(_) => {
            // Отказ = «такое окно уже есть». Поднимаем его и выходим: держать процесс, который
            // вечно слушал бы клавиатуру, нельзя.
            switch_win::window::raise_by_title(WINDOW_TITLE);
            return;
        }
    };

    let (tab, path) = read_args();
    // `set` вернёт ошибку, если значение уже задано, — повториться здесь нечему, один процесс это
    // один запуск.
    let _ = TAB.set(tab);
    let _ = CONFIG_PATH.set(path);

    tauri::Builder::default()
        .manage(Ui::default())
        .invoke_handler(tauri::generate_handler![
            read_state,
            record_start,
            record_stop,
            save,
            quit
        ])
        // Потеря фокуса прерывает запись: пока стоит хук с `Consume`, клавиатура окна — это
        // клавиатура всей системы, и человек, переключившись в редактор, остался бы без ввода.
        .on_window_event(|window, event| {
            if matches!(event, tauri::WindowEvent::Focused(false)) {
                cancel_recording(&window.app_handle().clone());
            }
        })
        .run(tauri::generate_context!())
        .expect("switch-ui: окно настройки не запустилось");
}
