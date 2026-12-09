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
//! Почему комбинацию слушает сама страница, а не низкий хук клавиатуры: `WH_KEYBOARD_LL`,
//! поставленный процессом на Tauri, не вызывается вообще, и пока он стоит — цепочка низких хуков не
//! отдаёт события никому ниже. Замер 2026-12-06: инъекции проходят (`SendInput` rc=1), счётчик
//! вызовов нашей процедуры хука 0 при 13 независимых снимках, а слушатель-наблюдатель ниже по цепи
//! глух всё время, пока живо окно, и снова слышит клавиши после его убийства. Из-за этого и был
//! отдельный процесс-рекордер — пока не выяснилось, что страница видит те же нажатия сама, без
//! хука, без пайпа и без синтетики.
//!
//! Поэтому комбинацию слушает сама страница: `keydown`/`keyup` дают `KeyboardEvent.code` — имя
//! ФИЗИЧЕСКОЙ клавиши, не зависящее ни от раскладки, ни от Caps Lock, с указанием стороны у
//! модификаторов. Страница собирает набор, Rust переводит его в нашу строку (`codes_to_spec` →
//! `switch_core::hotkey::Spec::from_web_codes`), «Сохранить» пишет конфиг и поднимает слушателя
//! сигналом перечитывания. Никакого второго процесса для записи больше не нужно.
//!
//! Почему окно притупляет слушателя по фокусу, а не на всё время своей жизни: страница не может
//! перехватывать клавиатуру, и пока слушатель жив, любое срабатывание запускает впрыски
//! (Ctrl+C, Ctrl+V, стрелки) в фокусное окно — в это самое окно записи. Замер 2026-12-06 по
//! журналу: окно открыто в 18:59:51, в 19:01:40 `fired: rule=double_hotkey` и две попытки
//! `Ctrl+C` поверх набираемой комбинации, а `recode: выделения нет` в конце. Хуже того, на время
//! такого прохода в системе остаются логически зажатыми Ctrl и Shift, и Alt+Tab вместе с кликами по
//! иконкам ведут себя неправильно. Поэтому: фокус у окна — слушатель замирает, фокус ушёл — снова
//! работает.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use serde::Serialize;
use switch_core::config;
use switch_core::engine::RuleKind;
use switch_core::hotkey::{Spec, SpecError};
use switch_core::journal::Journal;
use switch_core::record;
use tauri::{AppHandle, Manager, State};

/// Ключ запуска: какую вкладку открыть. Значения совпадают с идентификаторами вкладок в разметке,
/// чтобы пункт меню трея и аргумент программы не разъезжались.
const ARG_TAB: &str = "--tab";
const ARG_CONFIG: &str = "--config";
/// Начать запись сразу при старте окна, не дожидаясь клика по «Записать хоткей».
const ARG_RECORD: &str = "--record";
const TAB_SINGLE: &str = "hotkey";
const TAB_DOUBLE: &str = "double-hotkey";

/// Заголовок окна — обязан совпадать с `app.windows[0].title` в `tauri.conf.json`: по нему второй
/// экземпляр ищет уже открытое окно, чтобы поднять его. Tauri заголовок берёт из конфига, поэтому
/// читаем мы, а не задаём. Строка общая с треем (`switch_win::window::SETTINGS_TITLE`): он поднимает
/// это же окно по пункту меню.
const WINDOW_TITLE: &str = switch_win::window::SETTINGS_TITLE;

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
    /// Нажать «Записать хоткей» самой странице сразу после загрузки (флаг `--record`).
    ///
    /// Решение за страницей, а не за Rust: слушатели вешаются на `document`, и раньше них окно не
    /// получает клавиши в принципе. Тот же путь, что и клик человека по «Записать хоткей».
    auto_record: bool,
    /// Замечания `Config::validate`: например, что одиночный и двойной хоткеи совпадают.
    warnings: Vec<String>,
    /// Галочки трея, продублированные в окне: три поля конфига и автозапуск из реестра.
    flags: Flags,
}

/// Состояние галочек для кадра окна.
///
/// Три поля живут в `config.json`, автозапуск — в `HKCU\...\CurrentVersion\Run`, поэтому источник у
/// них разные и читать их надо раздельно: конфиг уже прочитан снимком, реестр опрашивается отдельно.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct Flags {
    caps_switches_layout: bool,
    recode_switches_layout: bool,
    smart_replace: bool,
    /// `None` — галку рисовать нечем: сборка не Windows либо реестр не ответил. Причина лежит в
    /// `autostart_note`, и страница показывает её вместо молчаливого скрытия.
    autostart: Option<bool>,
    autostart_note: Option<String>,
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

/// Путь к слушателю, а не к себе: автозапуск поднимает `switch.exe`, а окно — `switch-ui.exe` из той
/// же папки. Записать в `Run` собственный путь означало бы открывать окно настройки при каждом входе.
#[cfg(windows)]
fn listener_exe() -> Result<PathBuf, String> {
    let here = std::env::current_exe().map_err(|err| format!("не узнать путь к себе: {err}"))?;
    Ok(here.with_file_name("switch.exe"))
}

/// Галочки для кадра: три поля из уже прочитанного конфига и автозапуск из реестра.
///
/// Отказ реестра не роняет снимок: хоткеи человек править сможет, а про автозапуск окно честно
/// скажет, что не знает его состояния. Молча нарисовать «выключено» опаснее — так же рассуждает трей.
fn flags(loaded: &config::LoadedConfig) -> Flags {
    let mut out = Flags {
        caps_switches_layout: loaded.config.caps_switches_layout,
        recode_switches_layout: loaded.config.recode_switches_layout,
        smart_replace: loaded.config.smart_replace,
        autostart: None,
        autostart_note: None,
    };
    #[cfg(windows)]
    {
        use switch_win::autostart;
        match listener_exe().and_then(|exe| autostart::state(&exe).map(|st| st.registered())) {
            Ok(on) => out.autostart = Some(on),
            Err(err) => out.autostart_note = Some(format!("автозапуск не проверить: {err}")),
        }
    }
    #[cfg(not(windows))]
    {
        out.autostart_note = Some("автозапуск поддерживает только сборка Windows".to_string());
    }
    out
}

/// Прочитать конфиг и отдать окно всё нужное для кадра.
fn snapshot() -> Result<Snapshot, String> {
    let loaded = config::load(explicit_path()).map_err(|err| err.to_string())?;
    let flags = flags(&loaded);
    Ok(Snapshot {
        tab: TAB.get().copied().unwrap_or(Tab::Single).as_str(),
        path: loaded.path.display().to_string(),
        hotkey: field(&loaded.config.hotkey),
        double_hotkey: field(&loaded.config.double_hotkey),
        auto_record: AUTO_RECORD.get().copied().unwrap_or(false),
        warnings: loaded.warnings,
        flags,
    })
}

#[tauri::command]
fn read_state() -> Result<Snapshot, String> {
    snapshot()
}

/// Строка комбо из событий страницы: `["ShiftLeft", "ShiftRight"]` → `LShift+RShift`.
///
/// Перевод живёт в ядре ([`Spec::from_web_codes`]), а не в `app.js`: имя клавиши должно совпасть с
/// тем, что потом читает слушатель, и оно уже покрыто тестами там же, где разбирается конфиг
/// командной строки. Ошибку страница показывает как есть — она формулирует «клавишу не поддерживаем»,
/// «слишком длинно», «повтор».
#[tauri::command]
fn codes_to_spec(codes: Vec<String>) -> Result<String, SpecFailure> {
    Spec::from_web_codes(&codes)
        .map(|spec| spec.display())
        .map_err(|err| SpecFailure {
            message: err.to_string(),
            code: culprit_code(&err),
        })
}

/// Отказ ядра вместе с именем клавиши-виновника.
///
/// Странице мало текста: она обязана снять из набора именно ту клавишу, из-за которой ядро
/// отказало. Раньше `app.js` угадывал её позицией (`pressed.pop()`) и переспрашивал после каждого
/// отказа: при «слишком длинной» комбинации виновника нет вовсе, пятая клавиша снималась — и набор
/// сохранялся четвёркой, тогда как текст отказа говорил обратное (пункт 2.19 аудита 2026-12-08).
#[derive(Debug, Serialize)]
struct SpecFailure {
    message: String,
    /// `event.code` клавиши, на которой ядро остановилось. `None` — когда виновник не одна
    /// клавиша: комбинация пустая или длиннее [`switch_core::hotkey::MAX_TOKENS`].
    code: Option<String>,
}

/// Клавиша, из-за которой сборка комбинации не получилась.
///
/// [`SpecError::SideOnNonModifier`] сюда не попадает: он возникает только при разборе готовой
/// строки (`Spec::parse`), а из событий страницы сторона модификатора уже зашита в `code`.
fn culprit_code(err: &SpecError) -> Option<String> {
    match err {
        SpecError::Unknown { name } | SpecError::Duplicate(name) => Some(name.clone()),
        SpecError::Overlap { b, .. } => Some(b.clone()),
        SpecError::Empty | SpecError::TooLong(_) | SpecError::SideOnNonModifier(_) => None,
    }
}

/// Сырое событие клавиатуры страницы — одной строкой в журнал окна.
///
/// Нужен след, а не ещё одна ветка логики: по кадру окна «клавишу не принесли» и «принесли, но
/// отбросили» неотличимы, а именно этим расходится пара «два Shift» (в итоге одна клавиша) и
/// «LCtrl+LShift» (две). Здесь видно, что реально приносит WebView2: `code`, `key` и флаг
/// автоповтора.
#[tauri::command]
fn key_trace(ui: tauri::State<'_, Ui>, kind: String, code: String, key: String, repeat: bool) {
    let flag = if repeat { "да" } else { "нет" };
    say(
        &ui,
        &format!("key: {kind} code={code} key={key} repeat={flag}"),
    );
}

/// Состояние окна настройки.
///
/// Только журнал: нажатия слушает сама страница, и Rust больше не держит ни флага записи,
/// ни ребёнка-рекордера. Окно отвечает за конфиг и за сигнал слушателю — всё остальное делает
/// `app.js`.
#[derive(Default)]
struct Ui {
    /// След окна настройки — см. [`open_journal`]. `None`, если файл не открылся: окно обязано
    /// работать и без журнала, человеку нечего пугать отказом записи в чужую папку.
    journal: Option<Arc<Journal>>,
}

/// Что страница получает событием `ui:settings-request`: вкладка и просьба начать запись.
///
/// Пришёл он из второй копии `switch-ui.exe`, которая не подняла своё окно, а передала просьбу
/// работающему (пункт 2.17 аудита 2026-12-08). Имена полей — те же, что у аргументов запуска
/// (`--tab double-hotkey`, `--record`), чтобы страница не заводила третью систему названий.
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct UiRequest {
    double: bool,
    record: bool,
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

/// Что вернул `save`: обновлённый снимок конфига и текст для строки состояния.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Saved {
    snapshot: Snapshot,
    /// Как применилось работающему слушателю (или почему не применилось).
    applied: String,
    /// Предупреждение по записи: правило только из модификаторов, двойное из нескольких клавиш.
    advice: Option<String>,
}

/// Записать поле конфига и поднять слушателя на перечитывание.
///
/// Порядок такой же, как в консоли: сначала честная проверка строки, потом запись, потом сигнал.
/// Файл правит `switch_core::config::set_hotkey` — тот же код, что у `--set-hotkey`, поэтому
/// сохранённое окно и консоль сохраняют одинаково.
#[tauri::command]
fn save(ui: State<'_, Ui>, kind: String, spec: String) -> Result<Saved, String> {
    say(&ui, &format!("ui: save: вкладка {kind}, строка «{spec}»"));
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

/// Поля конфига, которые окно вправе править галочкой. Список белый, а не «любое имя»: `set_flag`
/// в ядре принимает любое поле (пункт 2.3 аудита 2026-12-08), и опечатка в странице записала бы
/// конфиг, который слушатель больше не прочитает.
const FLAG_FIELDS: [&str; 3] = [
    "caps_switches_layout",
    "recode_switches_layout",
    "smart_replace",
];

/// Клик по галке поля конфига: записать и разбудить слушателя, как это делает трей.
///
/// Отдельной кнопки «Сохранить» у галочек нет: они применяются сразу, а «Сохранить» относится к
/// набираемой комбинации. Иначе человек, закрывший окно после клика по галке, потерял бы настройку.
#[tauri::command]
fn set_flag(ui: State<'_, Ui>, name: String, value: bool) -> Result<Saved, String> {
    if !FLAG_FIELDS.contains(&name.as_str()) {
        return Err(format!("неизвестная галка: {name}"));
    }
    say(&ui, &format!("ui: set_flag: {name} = {value}"));
    let loaded = config::load(explicit_path()).map_err(|err| err.to_string())?;
    config::set_flag(&loaded.path, &name, value).map_err(|err| err.to_string())?;
    let snapshot = snapshot()?;
    let applied = notify_reload(&loaded.path);
    say(
        &ui,
        &format!(
            "ui: set_flag: {name} записано в {} → {applied}",
            loaded.path.display()
        ),
    );
    Ok(Saved {
        snapshot,
        applied,
        advice: None,
    })
}

/// Клик по галке автозапуска: правит `HKCU\...\CurrentVersion\Run`, а не конфиг.
///
/// Слушателя не будим: автозапуск описывает следующий вход в систему и в работающем движке не
/// меняет ничего — тот же довод, что у трея. Направление решаем по факту в реестре: устаревшая
/// запись (путь другой копии) показана включённой, и клик по ней обязан снять мёртвое значение,
/// а не добавить второе.
#[tauri::command]
fn set_autostart(ui: State<'_, Ui>, on: bool) -> Result<Saved, String> {
    say(&ui, &format!("ui: set_autostart: {on}"));
    #[cfg(windows)]
    {
        use switch_win::autostart::{self, State as RunState};
        let exe = listener_exe()?;
        let before = autostart::state(&exe)?;
        if on {
            if matches!(before, RunState::Stale(_)) {
                autostart::erase()?;
            }
            autostart::write(&exe)?;
        } else {
            autostart::erase()?;
        }
        let snapshot = snapshot()?;
        let applied = if on {
            format!("автозапуск включён: {}", autostart::value_for(&exe))
        } else {
            "автозапуск выключен: запись снята".to_string()
        };
        say(&ui, &format!("ui: set_autostart: {applied}"));
        Ok(Saved {
            snapshot,
            applied,
            advice: None,
        })
    }
    #[cfg(not(windows))]
    {
        let _ = &ui;
        Err("автозапуск поддерживает только сборка Windows".to_string())
    }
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

/// Выдержка перед «окно отпустило фокус». Столько же, сколько WebView2 шумит ложной деактивацией:
/// активация уходит на дочернее окно содержимого и возвращается за доли секунды, а набор
/// обрывался через 0.5–1.1 с (замер 2026-12-06). Без выдержки проснувшийся на мгновение слушатель
/// успевал бы запустить перекодировку прямо под набираемой комбинацией.
const BLUR_SETTLE_MS: u64 = 250;

/// Поколение события фокуса. Отложенный «разбудить слушателя» сравнивает своё поколение с
/// текущим: если за выдержку окно вернули себе, разбуживать нечего.
static FOCUS_GEN: AtomicU64 = AtomicU64::new(0);

/// Что окно уже передало слушателю: `true` — пауза стоит. Нужно, чтобы не слать одно и то же при
/// каждом шуме WebView2: слушатель повторный сигнал молча проигнорирует, но строку в журнал
///пишет, а лишние строки потом приходится читать человеку.
static PAUSE_SENT: AtomicBool = AtomicBool::new(false);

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

/// Исход передачи состояния паузы слушателю.
#[cfg(windows)]
enum PauseOutcome {
    /// Слушатель получил сигнал; в круглых скобках — его pid.
    Sent(u32),
    /// Передавать было нечего: [`PAUSE_SENT`] уже совпадал с запрошенным состоянием.
    Unchanged,
    /// Слушатель не ответил: его нет (перезапуск после «Сохранить») или окно не зарегистрировано.
    Failed(String),
}

/// Передать слушателю «замри» (`on = true`) или «живи» (`on = false`).
///
/// Флаг [`PAUSE_SENT`] при отказе откатывается: он описывает состояние СЛУШАТЕЛЯ, а мы его не
/// изменили. Без отката следующее «в окно» промолчало бы (`was == on`), и запущенный позже
/// слушатель так и остался бы живым под набираемой комбинацией.
#[cfg(windows)]
fn post_pause_state(on: bool) -> PauseOutcome {
    let was = PAUSE_SENT.swap(on, Ordering::SeqCst);
    if was == on {
        return PauseOutcome::Unchanged;
    }
    let signal = if on {
        switch_win::ipc::Signal::Pause
    } else {
        switch_win::ipc::Signal::Resume
    };
    match switch_win::ipc::post(signal) {
        Ok(listener) => PauseOutcome::Sent(listener),
        Err(err) => {
            PAUSE_SENT.store(was, Ordering::SeqCst);
            PauseOutcome::Failed(err)
        }
    }
}

/// Сказать слушателю «замри» (окно в фокусе) или «живи» (фокус ушёл) и записать исход в журнал.
///
/// `Pause` уходит сразу, `Resume` при уходе из окна — с повтором, см. [`resume_with_retry`].
///
/// Смена вкладки, «Сохранить» и перезапуск слушателя паузы не касаются: `Reload` передаёт её новой
/// копии вместе с нашим pid.
#[cfg(windows)]
fn send_pause(ui: &Ui, on: bool) {
    let signal = if on { "Pause" } else { "Resume" };
    let verb = if on {
        "перекодировка замерла"
    } else {
        "перекодировка снова работает"
    };
    match post_pause_state(on) {
        PauseOutcome::Sent(listener) => say(
            ui,
            &format!("ui: ipc: {signal} слушателю (pid {listener}) — {verb}"),
        ),
        // Слушателя нет — значит настраиваемся до запуска программы или после её выключения.
        // Окно от этого не сломается, но в журнале должно быть видно, почему пауза не встала.
        PauseOutcome::Failed(err) => say(ui, &format!("ui: ipc: {signal} не прошёл — {err}")),
        PauseOutcome::Unchanged => {}
    }
}

/// Не-Windows: сигналам ещё некуда идти, окно живёт само по себе.
#[cfg(not(windows))]
fn send_pause(_ui: &Ui, _on: bool) {}

/// Пауза между попытками «разбуди слушателя» и их предел.
///
/// Пункт 2.18 аудита 2026-12-08: после «Сохранить» слушатель перезапускается, и пока новый процесс
/// не поднял своё окно, `PostMessageW` отваливается. Одна попытка теряла сигнал молча: новую копию
/// она подняла притуплённой (`Reload` передаёт ей `--pause` с нашим pid), а снять паузу было некому,
/// кроме закрытия окна, — перекодировка оставалась мёртвой при открытом, но уже не активном окне.
///
/// Замер 2026-12-09 на стенде: от `--signal reload` до первой строки журнала нового слушателя
/// 147/161/150 мс (три прогона), то есть на практике хватает первой-второй попытки. Предел
/// [`RESUME_TRIES`] × [`RESUME_RETRY_MS`] = 6 с взят с запасом на холодный старт и проверку
/// защитника: дольше слушатель не поднимается, и слать сигнал в пустоту бессмысленно.
#[cfg(windows)]
const RESUME_TRIES: u32 = 12;
#[cfg(windows)]
const RESUME_RETRY_MS: u64 = 500;

/// Разбудить слушателя с повтором: пока новая копия поднимается после «Сохранить», сигнал
/// отваливается.
///
/// Повтор обрывается, если фокус вернулось окну ([`FOCUS_GEN`]) — тогда «замри» уже ушло и будить
/// нечего. В журнал пишем первую неудачу и исход последней попытки: двенадцать одинаковых строк о
/// поднимающемся слушателе читались бы как поломка, а не как ожидание.
#[cfg(windows)]
fn resume_with_retry(app: &AppHandle, epoch: u64) {
    for attempt in 1..=RESUME_TRIES {
        if FOCUS_GEN.load(Ordering::SeqCst) != epoch {
            return;
        }
        match post_pause_state(false) {
            // Слушатель уже разбужен (или паузы перед ним не было) — повторять нечего.
            PauseOutcome::Unchanged => return,
            PauseOutcome::Sent(listener) => {
                let tried = if attempt == 1 {
                    String::new()
                } else {
                    format!(" (попытка {attempt} из {RESUME_TRIES})")
                };
                say(
                    &app.state::<Ui>(),
                    &format!(
                        "ui: ipc: Resume слушателю (pid {listener}) — перекодировка снова работает{tried}"
                    ),
                );
                return;
            }
            PauseOutcome::Failed(err) if attempt == 1 => say(
                &app.state::<Ui>(),
                &format!("ui: ipc: Resume не прошёл — {err}"),
            ),
            PauseOutcome::Failed(err) if attempt == RESUME_TRIES => say(
                &app.state::<Ui>(),
                &format!(
                    "ui: ipc: Resume не прошёл за {RESUME_TRIES} попыток через {RESUME_RETRY_MS} мс — \
                     {err}; слушатель остался притуплённым, паузу снимет закрытие окна"
                ),
            ),
            PauseOutcome::Failed(_) => {}
        }
        if attempt < RESUME_TRIES {
            std::thread::sleep(Duration::from_millis(RESUME_RETRY_MS));
        }
    }
}

/// Не-Windows: будить некого, окно живёт само по себе.
#[cfg(not(windows))]
fn resume_with_retry(_app: &AppHandle, _epoch: u64) {}

/// Окно получило фокус или отдало его.
fn on_focus(app: &AppHandle, focused: bool) {
    let epoch = FOCUS_GEN.fetch_add(1, Ordering::SeqCst) + 1;
    if focused {
        send_pause(&app.state::<Ui>(), true);
        return;
    }
    let app = app.clone();
    // Нить на 250 мс вместо таймера внутри очереди окна: очередь занята webview, и держать в ней
    // «подожди и проверь» — значит провоцировать тот самый ложный blur на себе.
    let _ = std::thread::Builder::new()
        .name("ui-blur-settle".into())
        .spawn(move || {
            std::thread::sleep(Duration::from_millis(BLUR_SETTLE_MS));
            if FOCUS_GEN.load(Ordering::SeqCst) != epoch {
                // Фокус вернулся — Pause уже ушёл, будить слушателя не надо.
                return;
            }
            resume_with_retry(&app, epoch);
        });
}

/// Закрыть окно по кнопке «Закрыть».
///
/// Выход делаем через `AppHandle::exit`, а не `window.close()`: окно у нас одно, и `exit` гарантирует,
/// что процесс завершится целиком. Перехвата клавиатуры за окном нет — слушать нажатия стал сама
/// webview, — поэтому при выходе снимать нечего.
#[tauri::command]
fn quit(app: AppHandle) {
    say(&app.state::<Ui>(), "ui: quit: выход по кнопке «Закрыть»");
    // Будим слушателя здесь, а не только по `Destroyed`: `AppHandle::exit` обязан гарантировать,
    // что процесс умрёт целиком, а событие уничтожения окна при этом не обещано.
    send_pause(&app.state::<Ui>(), false);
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

    // Аргументы читаем ДО охраны: отказ второй копии — не повод потерять `--tab` и `--record`
    // (пункт 2.17 аудита 2026-12-08).
    let (tab, path, record) = read_args();
    tell(&format!(
        "ui: вкладка {}, конфиг {}, запись при старте: {record}",
        tab.as_str(),
        path.as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "рядом с exe".to_string())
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
            // Отказ = «такое окно уже есть». Передаём ему вкладку и просьбу начать запись,
            // поднимаем окно и выходим: держать процесс, который вечно слушал бы клавиатуру,
            // нельзя. Без передачи запрос человек получал бы поднятое окно на прежней вкладке и
            // не понимал, почему пункт меню «двойной хоткей» не сработал.
            tell(&format!(
                "ui: второй экземпляр: передаю открытому окну вкладку {} и запись {record}",
                tab.as_str()
            ));
            match switch_win::ui_ipc::post(tab == Tab::Double, record) {
                Ok(pid) => tell(&format!("ui: запрос принят окном настройки (pid {pid})")),
                Err(err) => tell(&format!("ui: запрос окну не дошёл — {err}")),
            }
            switch_win::window::raise_by_title(WINDOW_TITLE);
            return;
        }
    };
    // `set` вернёт ошибку, если значение уже задано, — повториться здесь нечему, один процесс это
    // один запуск.
    let _ = TAB.set(tab);
    let _ = CONFIG_PATH.set(path);
    let _ = AUTO_RECORD.set(record);

    // Журнал нужен и приёмнику запросов: без него отказ приёмника человеку не увидеть.
    #[cfg(windows)]
    let ui_journal = journal.clone();

    tauri::Builder::default()
        .manage(Ui { journal })
        .invoke_handler(tauri::generate_handler![
            read_state,
            codes_to_spec,
            key_trace,
            save,
            set_flag,
            set_autostart,
            quit
        ])
        .setup(|app| {
            // Вторая копия `switch-ui.exe` (пункт меню трея, ручной запуск) не поднимает второе
            // окно, а передаёт запрос работающему этому: принимаем его своей нитью сообщений и
            // пересылаем странице событием (пункт 2.17 аудита 2026-12-08). Событие, а не `eval`:
            // вкладку и запись выбирает сама страница, и чужой код в разметку не внедряем.
            #[cfg(windows)]
            {
                use tauri::Emitter;
                let handle = app.handle().clone();
                switch_win::ui_ipc::spawn(
                    move |request| {
                        let _ = handle.emit(
                            "ui:settings-request",
                            UiRequest {
                                double: request.double,
                                record: request.record,
                            },
                        );
                    },
                    ui_journal,
                );
            }
            // Окно создаётся видимым и, как правило, сразу получает активацию — но гарантировать
            // это нельзя (трей просит систему пустить его в передний план, а система может и
            // отказать). Поэтому спрашиваем реальное состояние: `Focused(true` придёт позже, если
            // активация задержится.
            if app
                .get_webview_window("main")
                .is_some_and(|window| window.is_focused().unwrap_or(false))
            {
                send_pause(&app.state::<Ui>(), true);
            }
            Ok(())
        })
        // Фокус окна = «человек сейчас набирает комбинацию». Пока он в окне — слушатель замирает,
        // ушёл из окна — работает как обычно.
        .on_window_event(|window, event| {
            let app = window.app_handle().clone();
            match event {
                tauri::WindowEvent::Focused(focused) => on_focus(&app, *focused),
                // Окно закрыли (крестик, Alt+F4, «Закрыть») — паузу снимаем сразу, не дожидаясь
                // выдержки: фокуса у нас уже точно нет.
                tauri::WindowEvent::Destroyed => send_pause(&app.state::<Ui>(), false),
                _ => {}
            }
        })
        .run(tauri::generate_context!())
        .expect("switch-ui: окно настройки не запустилось");
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    /// Отказ обязан называть клавишу, на которой ядро остановилось: страница снимает из набора
    /// именно её. Раньше `app.js` снимал клавишу вслепую и при отказе без виновника терял валидную
    /// (пункт 2.19 аудита 2026-12-08).
    #[test]
    fn a_rejection_names_the_key_that_caused_it() {
        // «NumpadDivide» ядро не знает вовсе — такой клавиши в таблице `web_code` нет, и это
        // достижимый случай: человек может нажать «/» на цифровой клавиатуре.
        let case = codes_to_spec(vec!["ControlLeft".into(), "NumpadDivide".into()])
            .expect_err("ядро такой клавиши не знает");
        assert_eq!(case.code.as_deref(), Some("NumpadDivide"));
        assert!(case.message.contains("NumpadDivide"), "{}", case.message);
    }

    /// Повтор одной и той же клавиши — отказ с именем клавиши, а не безымянный.
    #[test]
    fn a_duplicate_is_named_too() {
        let case = codes_to_spec(vec!["KeyA".into(), "KeyA".into()]).expect_err("клавиша дважды");
        assert_eq!(case.code.as_deref(), Some("KeyA"));
        assert!(case.message.contains("дважды"), "{}", case.message);
    }

    /// Пересечение сторон называют вторую клавишу — ту, которую страница и должна снять.
    #[test]
    fn an_overlap_names_the_second_key() {
        let err = SpecError::Overlap {
            a: "LShift".into(),
            b: "rshift".into(),
            short: "Shift".into(),
        };
        assert_eq!(culprit_code(&err).as_deref(), Some("rshift"));
    }

    /// У отказа без единственного виновника имени клавиши нет — страница при этом набор не
    /// трогает и переспрос не запускает (иначе тот же ответ завернулся бы в цикл).
    #[test]
    fn a_rejection_without_one_culprit_names_no_key() {
        assert_eq!(culprit_code(&SpecError::Empty), None);
        assert_eq!(culprit_code(&SpecError::TooLong(5)), None);
        assert_eq!(
            culprit_code(&SpecError::SideOnNonModifier("Delete".into())),
            None
        );
    }

    /// Лимит клавиш записан в двух местах: константа ядра и число на странице записи. Разойдутся —
    /// страница даст человеку набрать комбинацию, которую ядро отвергнет уже после записи (пункт 10
    /// §6 аудита 2026-12-08). Число берётся из файла, а не из памяти: иначе тест проверял бы сам
    /// себя.
    #[test]
    fn the_page_limit_matches_the_core_limit() {
        let page = include_str!("../web/app.js");
        const MARKER: &str = "const MAX_KEYS = ";
        let start = page
            .find(MARKER)
            .expect("в странице записи нет константы MAX_KEYS");
        let rest = &page[start + MARKER.len()..];
        let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
        assert!(
            !digits.is_empty(),
            "MAX_KEYS записан не числом: {}",
            rest.chars().take(20).collect::<String>()
        );
        assert_eq!(
            digits.parse::<usize>().expect("MAX_KEYS — число"),
            switch_core::hotkey::MAX_TOKENS
        );
    }

    /// Неизвестная вкладка — не ошибка, а повод открыть первую: трей не должен из-за опечатки
    /// остаться без окна.
    #[test]
    fn an_unknown_tab_opens_the_first_one() {
        assert_eq!(tab_of(TAB_DOUBLE), Tab::Double);
        assert_eq!(tab_of(TAB_SINGLE), Tab::Single);
        assert_eq!(tab_of(""), Tab::Single);
        assert_eq!(tab_of("hotkey-2"), Tab::Single);
    }

    /// Пустое поле и нераспознанное — разные случаи: окно обязано их различать, а не показывать
    /// мусор из файла как валидный хоткей.
    #[test]
    fn a_field_tells_empty_from_unparsable() {
        let empty = field("   ");
        assert!(empty.empty && empty.parses, "пусто — это пустое поле");
        assert!(empty.stored.is_empty() && empty.display.is_empty());

        let trimmed = field("  LCtrl+RShift  ");
        assert!(trimmed.parses && !trimmed.empty);
        assert_eq!(
            trimmed.stored, "LCtrl+RShift",
            "пробелы вокруг значения сняты"
        );
        assert_eq!(trimmed.display, "LCtrl+RShift");

        let lower = field("lctrl+rshift");
        assert_eq!(lower.stored, "lctrl+rshift");
        assert_eq!(lower.display, "LCtrl+RShift", "человеку показываем канон");

        let junk = field("hf,jnftn");
        assert!(!junk.parses && !junk.empty);
        assert_eq!(junk.display, junk.stored, "нераспознанное отдаём как есть");
    }

    /// Подсказка зависит от вкладки: на одиночной говорит про смысл модификатора, на двойной — про
    /// число клавиш. Пара взята с буквой: у пары из двух модификаторов `record::hint` тоже даёт
    /// своё предупреждение, и проверять здесь его формулировку не наше дело.
    #[test]
    fn advice_depends_on_the_tab() {
        let lone = Spec::parse("LCtrl").expect("одинокий модификатор разбирается");
        assert!(advice(Tab::Single, &lone).is_some());
        assert_eq!(
            advice(Tab::Double, &lone),
            None,
            "одна клавиша — предупреждать не о чем"
        );

        let pair = Spec::parse("LCtrl+A").expect("пара с буквой разбирается");
        assert_eq!(advice(Tab::Single, &pair), None);
        let note = advice(Tab::Double, &pair).expect("две клавиши — предупреждаем");
        assert!(note.contains('2'), "{}", note);
    }

    /// Галки берутся из конфига, автозапуск — из реестра отдельным чтением: отказ реестра не
    /// роняет снимок, но и молча нарисовать «выключено» нельзя.
    #[test]
    fn flags_read_the_checkboxes_from_the_config() {
        let loaded = config::LoadedConfig {
            path: PathBuf::from("config.json"),
            dir: PathBuf::new(),
            config: config::Config {
                caps_switches_layout: true,
                recode_switches_layout: false,
                smart_replace: true,
                ..Default::default()
            },
            created: false,
            warnings: Vec::new(),
        };
        let flags = flags(&loaded);
        assert!(flags.caps_switches_layout);
        assert!(!flags.recode_switches_layout);
        assert!(flags.smart_replace);
        assert!(
            flags.autostart.is_some() || flags.autostart_note.is_some(),
            "про автозапуск окно либо знает состояние, либо говорит, что не знает"
        );
    }

    /// Граница «несуществующий путь»: отказ обязан быть назван, иначе человек видит «не сохранилось»
    /// без ответа, где искать причину. Родитель — файл, а не каталог, поэтому `config::load` не может
    /// ни прочитать, ни создать файл и возвращает `ConfigError::Write`.
    ///
    /// Путь ставится через тот же `OnceLock`, из которого его читает `explicit_path`: у `snapshot()` нет
    /// аргументов, а в тестовом процессе аргументов командной строки нет вовсе. Ставится он здесь один
    /// раз за прогон — другие тесты `explicit_path()` не читают.
    #[test]
    fn snapshot_names_a_path_that_cannot_be_written() {
        let dir = temp_dir("snapshot-bad-path");
        let blocker = dir.join("blocker");
        fs::write(&blocker, "").expect("записать файл-препятствие");

        CONFIG_PATH
            .set(Some(blocker.join("config.json")))
            .expect("путь к конфигу ставится в тестовом процессе один раз");

        let err = snapshot().expect_err("путь не читается и не создаётся");
        assert!(
            err.contains("записать"),
            "отказ обязан называть действие: {err}"
        );
        assert!(
            err.contains("blocker"),
            "отказ обязан называть место, где не вышло: {err}"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    /// Граница «неизвестный вид правила»: вкладка обязана писать поле, которое есть в схеме. `set_field`
    /// принимает любое имя, а `Config` идёт с `deny_unknown_fields`, поэтому ключ вне схемы сломал бы не
    /// только сохранение, но и последующий запуск слушателя.
    #[test]
    fn a_tab_writes_a_field_the_schema_knows() {
        let dir = temp_dir("tab-fields");
        for raw in [TAB_SINGLE, TAB_DOUBLE, "", "hotkey-2"] {
            let tab = tab_of(raw);
            let path = dir.join(format!("cfg-{}.json", tab.as_str()));
            let _ = fs::remove_file(&path);
            config::load(Some(&path)).expect("первое чтение создаёт конфиг по умолчанию");
            config::set_hotkey(&path, tab.kind(), "LCtrl").unwrap_or_else(|err| {
                panic!(
                    "вкладка «{raw}» обязана уметь записать {}: {err}",
                    tab.kind().as_str()
                )
            });

            let loaded = config::load(Some(&path)).unwrap_or_else(|err| {
                panic!("конфиг, записанный вкладкой «{raw}», обязан читаться: {err}")
            });
            let written = if tab == Tab::Single {
                loaded.config.hotkey
            } else {
                loaded.config.double_hotkey
            };
            assert_eq!(written, "LCtrl", "вкладка «{raw}» записала не то поле");
        }
        let _ = fs::remove_dir_all(&dir);
    }

    /// Граница «лишний пробел»: строка уходит в конфиг как есть, а слушатель читает её через
    /// `Spec::parse`, который пробелы снимает. Значит окно и слушатель говорят об одном значении, даже
    /// если пробелы в конфиге человек поставил руками.
    #[test]
    fn a_padded_rule_written_by_the_window_is_read_back_by_the_listener() {
        let dir = temp_dir("padded-rule");
        let path = dir.join("config.json");
        let _ = fs::remove_file(&path);
        config::load(Some(&path)).expect("первое чтение создаёт конфиг по умолчанию");
        config::set_hotkey(&path, RuleKind::Hotkey, "  LCtrl+RShift  ")
            .expect("записать комбинацию с пробелами");

        let loaded = config::load(Some(&path)).expect("конфиг читается");
        assert_eq!(
            loaded.config.hotkey, "  LCtrl+RShift  ",
            "записываем так, как прислали: канонизация — на чтении"
        );
        let spec =
            Spec::parse(&loaded.config.hotkey).expect("слушатель разбирает то, что записало окно");
        assert_eq!(spec.display(), "LCtrl+RShift");
        assert_eq!(field(&loaded.config.hotkey).display, "LCtrl+RShift");

        let _ = fs::remove_dir_all(&dir);
    }

    /// Временный каталог с уникальным именем: тесты не должны мешать друг другу и пользователю.
    fn temp_dir(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "qex-switch-ui-{label}-{}-{}",
            std::process::id(),
            unique_tail()
        ));
        fs::create_dir_all(&dir).expect("создать временный каталог");
        dir
    }

    fn unique_tail() -> u64 {
        use std::hash::{Hash, Hasher};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        (std::time::SystemTime::now(), std::thread::current().id()).hash(&mut hasher);
        hasher.finish()
    }
}
