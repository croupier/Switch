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
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use serde::Serialize;
use switch_core::config;
use switch_core::engine::RuleKind;
use switch_core::hotkey::Spec;
use switch_core::journal::Journal;
use switch_core::record::{self, Capture, Note};
use tauri::{AppHandle, Emitter, Manager, State};

/// Ключ запуска: какую вкладку открыть. Значения совпадают с идентификаторами вкладок в разметке,
/// чтобы пункт меню трея и аргумент программы не разъезжались.
const ARG_TAB: &str = "--tab";
const ARG_CONFIG: &str = "--config";
/// Начать запись сразу при старте окна, не дожидаясь клика по «Записать».
const ARG_RECORD: &str = "--record";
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
static AUTO_RECORD: OnceLock<bool> = OnceLock::new();

/// Разбирает аргументы сам, без `clap`: их три, и все необязательные. Неизвестное значение
/// вкладки — не ошибка, а повод открыть первую: трей не должен из-за опечатки остаться без окна.
fn read_args() -> (Tab, Option<PathBuf>, bool) {
    let mut tab = Tab::Single;
    let mut path: Option<PathBuf> = None;
    let mut record = false;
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
            ARG_RECORD => record = true,
            _ => {}
        }
    }
    (tab, path, record)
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
    /// Нажать «Записать» самой странице сразу после загрузки (флаг `--record`).
    ///
    /// Делать это из Rust нельзя: хук, поставленный до готовности вебвью, оказывается ниже по
    /// цепочке, чем хуки содержимого страницы, и событий не получает вовсе. Замерено 2026-12-06:
    /// запись, начатая в `setup`, показала «идёт запись» и не увидела ни одной из четырёх посланных
    /// комбинаций. Через страницу запись стартует тем же путём, что и клик человека, — и наш хук
    /// остаётся самым свежим.
    auto_record: bool,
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
        auto_record: AUTO_RECORD.get().copied().unwrap_or(false),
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
    /// Почему запись прервана — текст того же вызова, что поставил `aborted`. Страница обязана
    /// показать причину: «запись прервана» без неё означает и «вы сами нажали Стоп», и «окно
    /// ушло с переднего плана», и «сработало сохранение», а чинить нужно именно причину.
    aborted_reason: std::sync::Mutex<Option<String>>,
    /// След окна настройки — см. [`open_journal`]. `None`, если файл не открылся: окно обязано
    /// работать и без журнала, человеку нечего пугать отказом записи в чужую папку.
    journal: Option<Arc<Journal>>,
}

/// Журнал окна: `switch-ui.log` рядом с исполняемым файлом — там же, где лежит `config.json`.
///
/// Зачем он нужен: окно живёт несколько секунд, а «запись прервана» — это итог, у которого есть
/// причины (потеря фокуса, кнопка «Стоп», сохранение, выход), и по одному кадру их не различить.
/// Без следа и мой прогон, и прогон человека оставляют только догадки.
///
/// Пишем рядом с exe, а не по полю `log_file` из конфига: конфиг может быть битым, и тогда окно
/// всё равно должно оставить, что оно видело.
fn open_journal() -> Option<Arc<Journal>> {
    let exe = std::env::current_exe().ok()?;
    let path = exe.parent()?.join("switch-ui.log");
    // `mirror = false`: у окна нет консоли, дублировать некуда.
    Journal::open(path, false).ok().map(Arc::new)
}

/// Строка в журнал окна, если журнал открылся.
fn say(ui: &Ui, msg: &str) {
    if let Some(journal) = &ui.journal {
        journal.line(msg);
    }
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
    fn new(
        outcome: record::Recorded,
        aborted: bool,
        tab: &'static str,
        reason: Option<String>,
        calls: u64,
    ) -> DoneMsg {
        if aborted {
            return DoneMsg {
                tab,
                outcome: "aborted",
                combo: None,
                // Причина из `cancel_recording`: без неё страница обязана была бы показывать
                // одно слово на четыре разных случая.
                error: reason,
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
                // Ноль вызовов хука за две минуты — это не «человек ничего не нажимал», а «нам не
                // отдали клавиатуру». Без этой разницы оба случая выглядят одной строкой, и искать
                // причину приходится вслепую.
                error: (calls == 0).then(|| {
                    "слушатель клавиатуры не получил ни одного нажатия — попробуйте записать ещё раз"
                        .to_string()
                }),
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
        say(ui, "ui: record: уже идёт — второй хук не ставим");
        return Err("запись уже идёт".to_string());
    }
    ui.aborted.store(false, Ordering::SeqCst);
    if let Ok(mut slot) = ui.aborted_reason.lock() {
        *slot = None;
    }

    let handle = app.clone();
    let label = tab.as_str();
    std::thread::spawn(move || {
        let ui = handle.state::<Ui>();
        let journal = ui.journal.clone();
        // Логируем и шлём событием из одного места: иначе расхождение между журналом и кадром
        // пришлось бы искать вслепую.
        let say = |msg: String| {
            if let Some(journal) = &journal {
                journal.line(&msg);
            }
        };
        // Идентификатор потока в первой же строке: из журнала должно быть видно, что хук ставит и
        // крутит цикл именно этот поток, а сигнал остановки уходит туда же.
        say(format!(
            "ui: record: поток {} слушает клавиши (вкладка {label})",
            switch_win::hook::current_thread_id()
        ));
        let mut backend = switch_win::hook::KeyboardHook::new();
        // Счётчик вызовов хук-процедуры — единственный способ отличить «событий не было» от
        // «события были, но до рекордера не дошли». Без него оба случая выглядят как пустой журнал.
        let calls_before = switch_win::hook::call_count();
        // `Capture::Consume`: нажатия записи не должны дойти ни до приложений (человек жмёт
        // Ctrl+Shift не для того, чтобы печатать), ни до слушателя (иначе назначаемая комбинация в
        // тот же момент запустила бы перекодировку).
        let outcome = record::record(&mut backend, stop_hook, Capture::Consume, &mut |note| {
            say(note_line(&note));
            let _ = handle.emit(EVENT_NOTE, NoteMsg::new(&note, label));
        });
        let aborted = ui.aborted.load(Ordering::SeqCst);
        let calls = switch_win::hook::call_count().saturating_sub(calls_before);
        // «Хук вызван 0 раз» сам по себе не отвечает на вопрос, почему: цикл сообщений мог умереть
        // сразу, а мог молча отработать весь таймаут. Границы его жизни это разделяют.
        let (exit, err, from, to) = switch_win::hook::pump_state();
        let why = match exit {
            0 => "цикл не завершался",
            1 => "WM_QUIT",
            2 => "ошибка GetMessageW",
            3 => "хук не установлен",
            _ => "неизвестно",
        };
        say(format!(
            "ui: record: итог {outcome:?} (aborted={aborted}), хук вызван {calls} раз, цикл жил {} мс, выход: {why}{}",
            to.saturating_sub(from),
            if err == 0 {
                String::new()
            } else {
                format!(", GetLastError {err}")
            }
        ));
        // Флаг снимаем до события: страница по «record-done» может сразу начать новую запись.
        ui.recording.store(false, Ordering::SeqCst);
        let reason = ui.aborted_reason.lock().ok().and_then(|slot| slot.clone());
        if let Some(reason) = &reason {
            say(format!("ui: record: причина прерывания: {reason}"));
        }
        let _ = handle.emit(
            EVENT_DONE,
            DoneMsg::new(outcome, aborted, label, reason, calls),
        );
    });
    Ok(())
}

/// Строка журнала про событие записи: по ней видно, какие клавиши реально дошли до хука, и где
/// набор свернули.
fn note_line(note: &Note) -> String {
    match note {
        Note::Key(key) => format!("ui: record: +{}", key.display()),
        Note::Removed(key) => format!("ui: record: -{} (Backspace)", key.display()),
        Note::Capped => "ui: record: лимит клавиш, лишние игнорируем".to_string(),
        Note::Finished(spec) => format!("ui: record: набрано {spec}"),
        Note::Cancelled => "ui: record: отмена (Esc или Backspace на пустом)".to_string(),
    }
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

/// Наше ли окно сейчас под передним планом и что там вообще — `(наше, описание)`.
///
/// `WindowEvent::Focused(false)` приходит не только когда человек ушёл в другое приложение: у
/// WebView2 содержимое живёт в дочернем окне, и активация может уйти на него. Сверять
/// идентификатор процесса для этого нельзя — дочернее окно создаёт процесс `msedgewebview2.exe`, —
/// поэтому приводим окно переднего плана к верхнему уровню и сравниваем с нашим.
///
/// Замерено 2026-12-06: ложная потеря фокуса снимала хук через 0.5–1.1 с после «Записать», и
/// комбинация, набранная секундой позже, уже никого не находила. Человек видел «запись прервана»,
/// не трогая мыши.
#[cfg(windows)]
fn foreground(window: &tauri::Window) -> (bool, String) {
    let note = switch_win::window::foreground_note();
    let ours = window
        .hwnd()
        .map(switch_win::window::foreground_within)
        .unwrap_or(false);
    (ours, note)
}

/// Вне Windows окна настройки нет, а вместе с ним нет и записи, которую надо беречь.
#[cfg(not(windows))]
fn foreground(_window: &tauri::Window) -> (bool, String) {
    (true, "не-Windows: запись не ведётся".to_string())
}

/// Прервать запись: итог будет выброшен, хук снят.
///
/// Повтор нужен из-за гонки при старте: `HOOK_THREAD` выставляется сразу после `SetWindowsHookExW`,
/// а очередь сообщений потока появляется только с первым `GetMessageW`. Попадание в паузу значит,
/// что единственный сигнал остановки потерян и клавиатура останется перехваченной.
///
/// `reason` пишется в журнал: «запись прервана» для человека означает одно и то же, а причины
/// бывают разные, и чинить надо причину.
fn cancel_recording(app: &AppHandle, reason: &str) {
    // Флаги ставим внутри блока: `State` — только одалживание данных Tauri, и нам важно отпустить
    // его до сна в цикле повторов.
    {
        let ui = app.state::<Ui>();
        if !ui.recording.load(Ordering::SeqCst) {
            return;
        }
        say(&ui, &format!("ui: record: прерываем ({reason})"));
        ui.aborted.store(true, Ordering::SeqCst);
        if let Ok(mut slot) = ui.aborted_reason.lock() {
            *slot = Some(reason.to_string());
        }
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
    say(&ui, &format!("ui: record_start: вкладка {kind}"));
    start_impl(&app, &ui, tab_of(&kind))
}

/// Остановить запись по кнопке («Стоп») — без сохранения того, что уже набрано.
#[tauri::command]
fn record_stop(app: AppHandle) -> Result<(), String> {
    cancel_recording(&app, "кнопка «Стоп»");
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
    say(&ui, &format!("ui: save: вкладка {kind}, строка «{spec}»"));
    if ui.recording.swap(false, Ordering::SeqCst) {
        cancel_recording(&app, "сохранение до конца записи");
        return Err("запись ещё идёт — отпустите клавиши".to_string());
    }
    let tab = tab_of(&kind);
    let parsed = Spec::parse(&spec).map_err(|err| format!("{err}"))?;
    let loaded = config::load(explicit_path()).map_err(|err| err.to_string())?;
    config::set_hotkey(&loaded.path, tab.kind(), &spec).map_err(|err| err.to_string())?;
    // Снимок перечитываем с диска: так окно показывает то, что действительно сохранилось, и
    // приводит предупреждения валидации (`hotkey` == `double_hotkey`), которые услышит слушатель.
    let snapshot = snapshot()?;
    let applied = notify_reload(&loaded.path);
    say(
        &ui,
        &format!("ui: save: записано в {} → {applied}", loaded.path.display()),
    );
    Ok(Saved {
        snapshot,
        applied,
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
    say(&app.state::<Ui>(), "ui: quit: выход по кнопке «Закрыть»");
    cancel_recording(&app, "выход");
    app.exit(0);
}

fn main() {
    let journal = open_journal();
    // `tell` — журнал до того, как состояние Tauri создано: жалоба на отказ от второго экземпляра
    // обязана быть записана до выхода процесса, а `state::<Ui>()` тогда ещё не существует.
    let tell = |msg: &str| {
        if let Some(journal) = &journal {
            journal.line(msg);
        }
    };
    tell(&format!(
        "ui: старт: pid {}, exe {}",
        std::process::id(),
        std::env::current_exe()
            .map(|p| p.display().to_string())
            .unwrap_or_default()
    ));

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
            tell("ui: второй экземпляр: поднимаю открытое окно и выхожу");
            switch_win::window::raise_by_title(WINDOW_TITLE);
            return;
        }
    };
    let (tab, path, record) = read_args();
    tell(&format!(
        "ui: вкладка {}, конфиг {}, запись при старте: {record}",
        tab.as_str(),
        path.as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "рядом с exe".to_string())
    ));
    // `set` вернёт ошибку, если значение уже задано, — повториться здесь нечему, один процесс это
    // один запуск.
    let _ = TAB.set(tab);
    let _ = CONFIG_PATH.set(path);
    let _ = AUTO_RECORD.set(record);

    tauri::Builder::default()
        .manage(Ui {
            journal,
            ..Ui::default()
        })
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
                let app = window.app_handle().clone();
                let (ours, what) = foreground(window);
                // Пишем и когда записи нет: без этой строки «запись прервана» не отличить от
                // «запись не начиналась».
                say(
                    &app.state::<Ui>(),
                    &format!("ui: focus: окно деактивировано, под передним планом {what}"),
                );
                if ours {
                    // Активация ушла на окно содержимого: человек никуда не уходил, хук не трогаем.
                    return;
                }
                cancel_recording(&app, "окно потеряло фокус");
            }
        })
        .run(tauri::generate_context!())
        .expect("switch-ui: окно настройки не запустилось");
}
