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
//! Почему комбинацию слушает не это окно: низкий хук клавиатуры (`WH_KEYBOARD_LL`), поставленный
//! процессом на Tauri, не вызывается вообще, и пока он стоит — цепочка низких хуков не отдаёт
//! события никому ниже. Замер 2026-12-06: инъекции проходят (`SendInput` rc=1), счётчик вызовов
//! нашей процедуры хука 0 при 13 независимых снимках, а слушатель-наблюдатель ниже по цепи глух всё
//! время, пока живо окно, и снова слышит клавиши после его убийства.
//!
//! Поэтому запись ведёт отдельный процесс без вебвью — `switch-record.exe` рядом с этим exe. Он
//! ставит хук (хуки вызываются в обратном порядке установки, значит рекордер съедает нажатия раньше
//! слушателя, и назначаемая комбинация не запускает перекодировку), пишет в свой `stdout` по строке
//! протокола на событие, а из своего `stdin` читает команду отмены. Окно эти строки только читает и
//! показывает. Пока запись не начата, процесса-рекордера нет вовсе: клавиши идут всем, как обычно.

use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use serde::Serialize;
use switch_core::config;
use switch_core::engine::RuleKind;
use switch_core::hotkey::Spec;
use switch_core::journal::Journal;
use switch_core::record;
use switch_core::record_ipc::{self, Event};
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
/// клавиатуру (ребёнок поднимается один), а `aborted` отличает «человек дописал комбинацию» от «мы
/// сами прервали запись» — во втором случае итог выбрасывается, даже если рекордер что-то успел
/// набрать.
#[derive(Default)]
struct Ui {
    recording: AtomicBool,
    aborted: AtomicBool,
    /// Почему запись прервана — текст того же вызова, что поставил `aborted`. Страница обязана
    /// показать причину: «запись прервана» без неё означает и «вы сами нажали Стоп», и «окно
    /// ушло с переднего плана», и «сработало сохранение», а чинить нужно именно причину.
    aborted_reason: Mutex<Option<String>>,
    /// Процесс-рекордер текущей записи. `None` — записи нет: ещё не начиналась или уже завершилась.
    ///
    /// Хранится именно здесь, а не только в нити читателя пайпа: отменить запись могут из другого
    /// места (потеря фокуса, «Стоп», «Сохранить», «Закрыть»), и всем им нужен один и тот же способ
    /// остановить ребёнка. `take()` из слота делает остановку одновладеющей — кто первый забрал,
    /// тот и убивает, второй увидит `None` и ничего не сделает повторно.
    recorder: Mutex<Option<Recorder>>,
    /// След окна настройки — см. [`open_journal`]. `None`, если файл не открылся: окно обязано
    /// работать и без журнала, человеку нечего пугать отказом записи в чужую папку.
    journal: Option<Arc<Journal>>,
}

/// Наш ребёнок, слушающий клавиатуру: процесс плюс незанятая читателем ручка его `stdin`.
///
/// `stdout` в слоте не живёт: его целиком забирает нить [`pump_child`], и держать его здесь значит
/// спорить за пайп между двумя потоками ради пользы, которой нет — окно из пайпа только читает.
struct Recorder {
    child: Child,
    stdin: ChildStdin,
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
    /// Промежуточное событие записи. `None` для строк, которые окну показывать нечего (`ready`), и
    /// для финальных — у них своё сообщение, `DoneMsg`.
    fn new(event: &Event, tab: &'static str) -> Option<NoteMsg> {
        let (name, key) = match event {
            Event::Key(label) => ("key", Some(label.clone())),
            Event::Removed(label) => ("removed", Some(label.clone())),
            Event::Capped => ("capped", None),
            _ => return None,
        };
        Some(NoteMsg {
            tab,
            event: name,
            key,
            combo: None,
        })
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
    /// Финальная строка протокола → итог для страницы.
    ///
    /// Собственная причина прерывания всегда важнее того, что вернул рекордер: окно отменило запись
    /// по потере фокуса, и «запись прервана: окно потеряло фокус» объясняет человеку случившееся, а
    /// голодное «отменено» — нет.
    fn from_event(event: &Event, ui: &Ui, tab: &'static str) -> DoneMsg {
        let reason = ui.aborted_reason.lock().ok().and_then(|slot| slot.clone());
        if ui.aborted.load(Ordering::SeqCst) || reason.is_some() {
            return DoneMsg {
                tab,
                outcome: "aborted",
                combo: None,
                error: reason.or_else(|| Some("запись прервана окном".to_string())),
            };
        }
        match event {
            Event::Done(spec) => DoneMsg {
                tab,
                outcome: "done",
                combo: Some(spec.clone()),
                error: None,
            },
            Event::Cancel => DoneMsg {
                tab,
                outcome: "cancelled",
                combo: None,
                error: None,
            },
            Event::Timeout(diag) => DoneMsg {
                tab,
                outcome: "timeout",
                combo: None,
                error: Some(
                    diag.clone()
                        .unwrap_or_else(|| "нажатий не было".to_string()),
                ),
            },
            Event::Error(text) => DoneMsg {
                tab,
                outcome: "failed",
                combo: None,
                error: Some(text.clone()),
            },
            other => DoneMsg {
                tab,
                outcome: "failed",
                combo: None,
                error: Some(format!("рекордер прислал не финальную строку: {other:?}")),
            },
        }
    }
}

/// Финальная ли строка протокола? После неё читать пайп больше не зачем — процесс выходит.
fn is_final(event: &Event) -> bool {
    matches!(
        event,
        Event::Done(_) | Event::Cancel | Event::Timeout(_) | Event::Error(_)
    )
}

/// Ответ «можно ли вообще слушать клавиатуру из этого окна». Вне Windows окна настройки пока нет:
/// `switch-win` собирается только под Windows, и этап окон — Windows.
#[cfg(not(windows))]
fn start_impl(_app: &AppHandle, _ui: &Ui, _tab: Tab) -> Result<(), String> {
    Err("окно настройки умеет слушать клавиатуру пока только в Windows".to_string())
}

/// Сколько миллисекунд ребёнку держать перехват, если человек ничего не нажал.
///
/// Рекордер спрашивает себя сам, но значение выбирает окно: у него есть «Записать»/«Стоп» и оно же
/// отвечает за то, что клавиатура вернулась systemе. 30 с — запас на раздумья, и одновременно
/// потолок, после которого никто не обязан сидеть без ввода.
#[cfg(windows)]
const RECORDER_LIMIT_MS: u64 = 30_000;

/// Имя процесса-рекордера — рядом с этим exe (там же лежат `config.json` и `switch-ui.log`).
#[cfg(windows)]
const RECORDER_EXE: &str = "switch-record.exe";

/// Запуск записи: поднимаем `switch-record.exe` и читаем его `stdout` в отдельной нити.
///
/// Нить нужна, потому что чтение пайпа блокируется до конца записи, а поток Tauri должен
/// продолжать обслуживать окно.
#[cfg(windows)]
fn start_impl(app: &AppHandle, ui: &Ui, tab: Tab) -> Result<(), String> {
    // `swap` вместо проверки: два клика подряд могут прийти из разных потоков вебвью, и «проверил
    // потом поставил» подняло бы второго рекордера — а двое с `Consume` значит чья-то комбинация
    // ушла не туда.
    if ui.recording.swap(true, Ordering::SeqCst) {
        say(ui, "ui: record: уже идёт — второго рекордера не поднимаем");
        return Err("запись уже идёт".to_string());
    }
    ui.aborted.store(false, Ordering::SeqCst);
    if let Ok(mut slot) = ui.aborted_reason.lock() {
        *slot = None;
    }
    let label = tab.as_str();

    let mut child = match spawn_recorder(ui) {
        Ok(child) => child,
        Err(err) => {
            // Без процесса записи смысл кнопки «Записать» теряется, и сказать это надо сразу:
            // иначе человек жмёт, ничего не происходит, а вина лежит на «запись прервана».
            ui.recording.store(false, Ordering::SeqCst);
            say(ui, &format!("ui: record: {err}"));
            return Err(err);
        }
    };
    // Обе ручки забираем до того, как положить процесс в слот: нить читателя владеет `stdout`, а
    // слот — процессом и `stdin`.
    let Some(stdin) = child.stdin.take() else {
        ui.recording.store(false, Ordering::SeqCst);
        let _ = child.kill();
        return Err("рекордер запустился, но его stdin не стал пайпом".to_string());
    };
    let Some(stdout) = child.stdout.take() else {
        ui.recording.store(false, Ordering::SeqCst);
        let _ = child.kill();
        return Err("рекордер запустился, но его stdout не стал пайпом".to_string());
    };
    let pid = child.id();
    if let Ok(mut slot) = ui.recorder.lock() {
        *slot = Some(Recorder { child, stdin });
    }
    say(
        ui,
        &format!("ui: record: рекордер pid {pid} поднят (вкладка {label})"),
    );

    let handle = app.clone();
    std::thread::spawn(move || pump_child(&handle, label, stdout));
    Ok(())
}

/// Поднять процесс-рекордер с пайпами на `stdin`/`stdout`.
///
/// `stderr` в `null`: у рекордера там только зеркало журнала на ручном запуске из консоли, и
/// смешивать его с потоком протокола незачем.
#[cfg(windows)]
fn spawn_recorder(ui: &Ui) -> Result<Child, String> {
    let exe = std::env::current_exe().map_err(|err| format!("окно не знает путь к себе: {err}"))?;
    let path = exe
        .parent()
        .ok_or("не удалось найти папку рядом с switch-ui.exe")?
        .join(RECORDER_EXE);
    if !path.exists() {
        return Err(format!(
            "нет процесса записи: {}\nположите switch-record.exe рядом со switch-ui.exe",
            path.display()
        ));
    }
    say(
        ui,
        &format!(
            "ui: record: поднимаю {} (лимит {RECORDER_LIMIT_MS} мс)",
            path.display()
        ),
    );
    Command::new(&path)
        .arg("--limit")
        .arg(RECORDER_LIMIT_MS.to_string())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|err| format!("рекордер не запустился: {err}"))
}

/// Строка журнала про событие из пайпа: по ней видно, какие клавиши реально дошли до хука
/// рекордера, и где набор свернули.
fn event_line(event: &Event) -> String {
    match event {
        Event::Ready { pid } => format!("ui: record: рекордер слушает (pid {pid})"),
        Event::Key(label) => format!("ui: record: +{label}"),
        Event::Removed(label) => format!("ui: record: -{label} (Backspace)"),
        Event::Capped => "ui: record: лимит клавиш, лишние игнорируем".to_string(),
        Event::Done(spec) => format!("ui: record: набрано {spec}"),
        Event::Cancel => "ui: record: отмена (Esc или Backspace на пустом)".to_string(),
        Event::Timeout(diag) => format!(
            "ui: record: нажатий не было{}",
            diag.as_ref().map(|t| format!(": {t}")).unwrap_or_default()
        ),
        Event::Error(text) => format!("ui: record: ошибка рекордера: {text}"),
    }
}

/// Читать `stdout` рекордера до конца и превращать строки протокола в события страницы.
///
/// Отдельная нить, потому что чтение блокируется: `read_line` спит до следующей строки, а их может
/// не быть несколько секунд (человек думает над комбинацией).
#[cfg(windows)]
fn pump_child(app: &AppHandle, label: &'static str, stdout: ChildStdout) {
    let ui = app.state::<Ui>();
    let mut reader = std::io::BufReader::new(stdout);
    let mut final_event: Option<Event> = None;
    // Буфер на один вызов: `read_line` дописывает в существующую строку, и новый `String` на каждую
    // строку протокола был бы лишней аллокацией в цикле.
    let mut line = String::new();
    loop {
        line.clear();
        match reader.read_line(&mut line) {
            // EOF: рекордер закрыл пайп, то есть умер или сам завершился.
            Ok(0) => break,
            Ok(_) => {
                let raw = line.trim_end_matches(['\r', '\n']);
                match Event::decode(raw) {
                    None => say(&ui, &format!("ui: record: строка не из протокола: {raw:?}")),
                    Some(event) => {
                        say(&ui, &event_line(&event));
                        if is_final(&event) {
                            final_event = Some(event);
                            break;
                        }
                        if let Some(msg) = NoteMsg::new(&event, label) {
                            let _ = app.emit(EVENT_NOTE, msg);
                        }
                    }
                }
            }
            // Ошибка чтения — это обрыв пайпа (или убийство ребёнка снаружи), а не «человек молчит».
            Err(err) => {
                say(&ui, &format!("ui: record: чтение пайпа оборвалось: {err}"));
                break;
            }
        }
    }
    reap(&ui);
    // Флаг снимаем до события: страница по «record-done» может сразу начать новую запись.
    ui.recording.store(false, Ordering::SeqCst);
    let done = match final_event {
        Some(event) => DoneMsg::from_event(&event, &ui, label),
        None => DoneMsg {
            tab: label,
            outcome: "failed",
            combo: None,
            // Рекордер закрыл пайп, ничего не сообщив: без этой строки окно осталось бы с
            // горящим индикатором и без объяснения.
            error: Some(
                ui.aborted_reason
                    .lock()
                    .ok()
                    .and_then(|slot| slot.clone())
                    .map(|reason| format!("рекордер закрыт без итога ({reason})"))
                    .unwrap_or_else(|| {
                        "рекордер закрылся без итога — смотрите switch-record.log рядом с окном"
                            .to_string()
                    }),
            ),
        },
    };
    let _ = app.emit(EVENT_DONE, done);
}

/// Забрать процесс рекордера из слота и дождаться его выхода.
#[cfg(windows)]
fn reap(ui: &Ui) {
    let Some(mut recorder) = take_recorder(ui) else {
        // Слот уже забрал тот, кто отменял запись, — он и дожидается процесс.
        return;
    };
    for _ in 0..50 {
        match recorder.child.try_wait() {
            Ok(Some(status)) => {
                say(ui, &format!("ui: record: рекордер завершился: {status}"));
                return;
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(20)),
            Err(err) => {
                say(
                    ui,
                    &format!("ui: record: не удалось дождаться рекордера: {err}"),
                );
                return;
            }
        }
    }
    say(
        ui,
        "ui: record: рекордер жив спустя 1 с после закрытия пайпа — убиваем",
    );
    let _ = recorder.child.kill();
    let _ = recorder.child.wait();
}

/// Остановить запись, инициированную окном, и не оставить перехвата клавиатуры после себя.
///
/// Порядок вежливый и затем жёсткий, и оба шага обязательны: строка `cancel` плюс закрытый `stdin`
/// дают рекордеру самому снять хук и написать итог (это нормально ~4 мс), а `kill` — гарантия на
/// случай, если процесс завис. Пока ребёнок жив, жив и его низкий хук, то есть у человека нет
/// клавиатуры; полагаться на то, что он «сам когда-нибудь выйдет», нельзя.
#[cfg(windows)]
fn stop_recorder(ui: &Ui) {
    let Some(mut recorder) = take_recorder(ui) else {
        say(
            ui,
            "ui: record: рекордера в слоте уже нет — останавливать нечего",
        );
        return;
    };
    let _ = writeln!(recorder.stdin, "{}", record_ipc::CMD_CANCEL);
    let _ = recorder.stdin.flush();
    // Закрытие пайпа — вторая половина того же сигнала: если команда не прочитана (поток разорван),
    // рекордер увидит `EOF` и выйдет сам.
    drop(recorder.stdin);
    for _ in 0..25 {
        if matches!(recorder.child.try_wait(), Ok(Some(_))) {
            say(ui, "ui: record: рекордер вышел по отмене");
            return;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    say(
        ui,
        "ui: record: рекордер не вышел за 500 мс — убиваем процесс",
    );
    let _ = recorder.child.kill();
    let _ = recorder.child.wait();
}

/// Забрать слот рекордера, отдав `None`, если записи нет.
///
/// Замок может быть и отравлен (нит reader паникует с ним в руках) — это не повод оставлять процесс
/// без хозяина: считаем, что слота нет, и дальше решает сторож самого рекордера.
fn take_recorder(ui: &Ui) -> Option<Recorder> {
    ui.recorder.lock().ok().and_then(|mut slot| slot.take())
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

/// Прервать запись: итог будет выброшен, рекордер остановлен.
///
/// Занимается этим [`stop_recorder`] — то есть процесс ребёнка, а не наш поток: хук держит он, и
/// только выход процесса снимает перехват гарантированно.
///
/// `reason` пишется в журнал: «запись прервана» для человека означает одно и то же, а причины
/// бывают разные, и чинить надо причину.
fn cancel_recording(app: &AppHandle, reason: &str) {
    let ui = app.state::<Ui>();
    // Занятость смотрим и по флагу, и по слоту. По одному флагу нельзя: `save` снимает его сам,
    // прежде чем позвать отмену, и тогда окно отпустила бы ребёнка с живым хуком.
    let busy = ui.recording.load(Ordering::SeqCst)
        || ui
            .recorder
            .lock()
            .map(|slot| slot.is_some())
            .unwrap_or(false);
    if !busy {
        return;
    }
    say(&ui, &format!("ui: record: прерываем ({reason})"));
    ui.aborted.store(true, Ordering::SeqCst);
    if let Ok(mut slot) = ui.aborted_reason.lock() {
        *slot = Some(reason.to_string());
    }
    #[cfg(windows)]
    stop_recorder(&ui);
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
