//! Читаемый человеком JSON-конфиг: `hotkey`, `double_hotkey`, действия.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::engine::{Rule, RuleKind};
use crate::hotkey::{KeyId, NamedKey, Spec, SpecError};

pub const CONFIG_FILE_NAME: &str = "config.json";

/// Порог «долгого» нажатия Caps Lock по умолчанию, мс.
///
/// Откуда такое число: за порог берём не «ощущение человека», а физическое время, за которое
/// клавиша успевает отдать автоповтор. При стандартных настройках Windows (`KeyboardSpeed` 0 →
/// ~250 мс до первого повтора) короткий тап никогда не доживает до повтора, а осознанное
/// удержание — почти всегда. 400 мс стоят с запасом над этим окном и заметно меньше типичного
/// «подумал, держу» (600–800 мс), поэтому:
/// - тап по Caps (обычно 60–200 мс) уверенно считается переключением раскладки;
/// - намеренное включение Caps Lock удержанием остаётся собой.
///
/// Значение можно поменять в конфиге (`caps_hold_ms`) — это единственная цифра в этой фиче,
/// которую человек обязан иметь возможность подстроить под свою руку.
pub const DEFAULT_CAPS_HOLD_MS: u64 = 400;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Action {
    /// Исполняемый файл: абсолютный путь или имя рядом с конфигом/бинарником/в PATH.
    pub program: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    /// Основная комбинация, например `"ctrl+shift"` или `"lctrl+lshift"`.
    ///
    /// По ней идёт единое поведение: есть выделение — перекодировать его, нет — выделить и
    /// перекодировать последнее набранное слово.
    pub hotkey: String,
    /// Двойное подряд нажатие одной и той же клавиши, например `"shift"` или `"rctrl"`.
    /// Пустая строка — правило выключено.
    pub double_hotkey: String,
    pub double_press_window_ms: u64,
    /// Прятать срабатывание от приложений: скрытое нажатие и его отпускание не доходят до окон.
    /// Первое нажатие двойной комбинации не прячется — в момент него ещё неизвестно о втором.
    /// По умолчанию `true`: хоткей наш, и второй переключатель (Punto, системное переключение
    /// раскладок) не должен реагировать на то же нажатие. Прозрачность нужна только для
    /// отладки — её включают значением `false` или ключом запуска.
    pub consume_hotkey: bool,
    /// Игнорировать синтетический ввод, чтобы собственный SendInput не запускал правила.
    pub ignore_injected: bool,
    /// Файл журнала относительно конфига. Пустая строка — файл не вести вовсе: записи уходят только
    /// в консоль, а без консоли (запуск из трея) журнал не сохраняется никуда.
    pub log_file: String,
    /// Потолок одного файла журнала в байтах. Переполненный файл переезжает в `<имя>.1`, и журнал
    /// продолжается с нуля — на диске не больше двух таких файлов. `0` — не ограничивать (длительная
    /// отладка, съём мер). Подробности и замер — в модуле [`crate::journal`].
    pub log_max_bytes: u64,
    pub action: Action,
    /// Если задано — двойное нажатие запускает свою заглушку; иначе используется `action`.
    pub double_action: Option<Action>,
    /// Галочка трея «Менять раскладку по Caps»: одиночное нажатие Caps Lock переключает раскладку,
    /// долгое — включает Caps Lock как обычно. По умолчанию `false`: человек привык, что Caps Lock
    /// делает ровно то, что написано на клавише, и включаем мы это только по явному желанию.
    /// Как читается — см. [`Config::caps_switches_layout`].
    pub caps_switches_layout: bool,
    /// Порог между «нажали и отпустили» и «удержали» в миллисекундах. Всё, что короче, — одиночное
    /// нажатие (переключаем раскладку), длиннее — обычное включение Caps Lock. Значение по умолчанию
    /// [`DEFAULT_CAPS_HOLD_MS`] и почему именно столько — там же.
    pub caps_hold_ms: u64,
    /// Галочка трея «Менять раскладку при перекодировке». Выключена — конвейер перекодировки
    /// выделенного текста (и фолбэк «последнее слово») меняет раскладку не эмуляцией системного
    /// переключателя, а только подменяет символы в буфере. По умолчанию `true`: так программа
    /// ведёт себя ровно как Punto Switcher до того, как кто-нибудь полез в настройки.
    pub recode_switches_layout: bool,
    /// Галочка трея «Умная замена». Включена — конвейер перекодировки:
    ///
    /// 1. без выделения расширяет его тапами «выделить слово» до границы слова (пробела) или до
    ///    начала строки, а не берёт одно слово;
    /// 2. правит латинские куски только рядом с кириллицей, поэтому набранное правильно «моя»
    ///    остаётся «моя», а «k.,jdm» становится «любовь».
    ///
    /// По умолчанию `true`: без расширения второй хоткей поправляет одно слово, и человек, который
    /// печатает фразу целиком в чужой раскладке, видит «исправлена последняя буква». Выключенная
    /// галочка возвращает прежнее поведение Punto Switcher — один проход по выделению или слову.
    pub smart_replace: bool,
    /// Отметка «человек уже видел окно настройки». По ней поток трея решает, поднимать ли окно
    /// само при запуске (первый запуск после установки).
    ///
    /// Почему это поле, а не «файла конфига не было»: MSI кладёт `config.json` в пакет, поэтому при
    /// установке файл существует до первого запуска, и признак отсутствия отличает от обновления
    /// только удаление с последующей переустановкой. Поле же одинаково работает на Windows, macOS и
    /// Linux — ни один установщик ничего не решает.
    ///
    /// Пишет его сам слушатель сразу после удачного открытия окна; при отказе флаг остаётся
    /// `false`, чтобы попытка повторилась при следующем старте. По умолчанию `false`: в конфиге,
    /// написанном до этой отметки, окна настройки ещё не показывали.
    pub settings_seen: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            hotkey: "ctrl+shift".into(),
            double_hotkey: "shift".into(),
            double_press_window_ms: 350,
            consume_hotkey: true,
            ignore_injected: true,
            log_file: "switch.log".into(),
            log_max_bytes: crate::journal::DEFAULT_MAX_BYTES,
            action: Action {
                program: "stub.exe".into(),
                args: vec!["--log".into(), "stub.log".into()],
                env: BTreeMap::new(),
            },
            double_action: Some(Action {
                program: "stub.exe".into(),
                args: vec!["--log".into(), "stub.log".into()],
                env: BTreeMap::new(),
            }),
            // Обе галочки трея: переключение раскладки по Caps — только по явному желанию,
            // переключение внутри перекодировки — как у Punto Switcher, то есть включено.
            caps_switches_layout: false,
            caps_hold_ms: DEFAULT_CAPS_HOLD_MS,
            recode_switches_layout: true,
            smart_replace: true,
            // Окно настройки ещё ни разу не открывали: первый запуск обязан его показать.
            settings_seen: false,
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("не удалось прочитать {path}: {source}")]
    Read {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("не удалось записать {path}: {source}")]
    Write {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("битый JSON в {path}: {source}")]
    Parse {
        path: PathBuf,
        source: serde_json::Error,
    },
    #[error("не удалось сериализовать {path}: {source}")]
    Serialize {
        path: PathBuf,
        source: serde_json::Error,
    },
    #[error("поля {field} в конфиге нет: set_flag и set_hotkey пишут только поля схемы")]
    UnknownField { field: String },
    #[error("hotkey: {0}")]
    Hotkey(#[source] SpecError),
    #[error("double_hotkey: {0}")]
    DoubleHotkey(#[source] SpecError),
}

/// Конфиг вместе с каталогом для разрешения относительных путей.
pub struct LoadedConfig {
    pub path: PathBuf,
    pub dir: PathBuf,
    pub config: Config,
    pub created: bool,
    pub warnings: Vec<String>,
}

/// Порог «долгого» нажатия Caps: 0 мс — не рабочий порог, поэтому возвращаем значение по умолчанию.
///
/// Отдельная функция (а не выражение в двух местах) затем, чтобы движок и тесты рассуждали об одном
/// и том же правиле: «ноль означает стандартные 400 мс».
fn normalize_caps_hold_ms(raw: u64) -> u64 {
    if raw == 0 { DEFAULT_CAPS_HOLD_MS } else { raw }
}

/// Порядок поиска: явный путь → `config.json` рядом с бинарником → `./config.json`.
/// Если ничего не найдено, возвращается путь для создания файла по умолчанию.
pub fn locate(explicit: Option<&Path>) -> PathBuf {
    if let Some(p) = explicit {
        return p.to_path_buf();
    }
    let app = default_config_path();
    if app.exists() {
        return app;
    }
    let local = PathBuf::from(CONFIG_FILE_NAME);
    if local.exists() {
        return local;
    }
    app
}

/// Каталог приложения — папка, откуда запущен исполняемый файл.
///
/// Настройки лежат рядом с бинарником, а не в профиле пользователя: тогда вся конфигурация
/// переезжает с одной машины на другую вместе с папкой, а `--config` остаётся способом
/// указать другой файл. `Option` потому, что ОС не всегда может сообщить путь процесса
/// (например, если бинарник уже удалён во время работы) — тогда остаётся текущая папка.
pub fn config_dir() -> Option<PathBuf> {
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(PathBuf::from))
}

/// Отрезает UTF-8 BOM и говорит, был ли он. `serde_json` на `U+FEFF` падает с «expected value»,
/// а BOM в файл приносит редактор (Notepad, `Out-File -Encoding utf8` в PowerShell 5.1) — то есть
/// ломается то, что человек считает валидным JSON.
fn strip_bom(text: &str) -> (&str, bool) {
    match text.strip_prefix('\u{FEFF}') {
        Some(body) => (body, true),
        None => (text, false),
    }
}

/// Английское «stream did not contain valid UTF-8» заменить русским советом, если файл в UTF-16.
///
/// PowerShell 5.1 пишет `Out-File` и `Set-Content` именно в UTF-16 с меткой, и человек, сохранивший
/// так конфиг, не понимал, что делать (пункт 2 раздела 3 аудита 2026-12-08). Читаются только первые
/// два байта: метка бывает и little-endian, и big-endian, весь файл здесь не нужен.
fn utf16_hint(path: &Path, source: std::io::Error) -> std::io::Error {
    if source.kind() != std::io::ErrorKind::InvalidData {
        return source;
    }
    let Ok(mut file) = fs::File::open(path) else {
        return source;
    };
    let mut head = [0u8; 2];
    if std::io::Read::read_exact(&mut file, &mut head).is_ok()
        && (head == [0xff, 0xfe] || head == [0xfe, 0xff])
    {
        return std::io::Error::new(
            source.kind(),
            "файл в UTF-16: пересохраните в UTF-8 — PowerShell 5.1 пишет Out-File и Set-Content именно в UTF-16",
        );
    }
    source
}

/// Путь к журналу без создания конфиг-файла: имя читаем из файла, если он существует и
/// разбирается, иначе берём значение по умолчанию. Нужен оболочкам (`switch.bat`), которые
/// хотят показать человеку, где легают логи, до первого запуска программы.
pub fn log_path(explicit: Option<&Path>) -> PathBuf {
    let path = locate(explicit);
    let dir = path.parent().unwrap_or(Path::new(".")).to_path_buf();
    let name = fs::read_to_string(&path)
        .ok()
        .and_then(|raw| serde_json::from_str::<Config>(strip_bom(&raw).0).ok())
        .map(|cfg| cfg.log_file)
        .unwrap_or_else(|| Config::default().log_file);
    let log = PathBuf::from(&name);
    if log.is_absolute() {
        log
    } else {
        dir.join(log)
    }
}

pub fn default_config_path() -> PathBuf {
    match config_dir() {
        Some(dir) => dir.join(CONFIG_FILE_NAME),
        None => PathBuf::from(CONFIG_FILE_NAME),
    }
}

pub fn load(explicit: Option<&Path>) -> Result<LoadedConfig, ConfigError> {
    let path = locate(explicit);
    let created = match fs::read_to_string(&path) {
        Ok(_) => false,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            if let Some(dir) = path.parent() {
                fs::create_dir_all(dir).map_err(|source| ConfigError::Write {
                    path: dir.to_path_buf(),
                    source,
                })?;
            }
            let text = serde_json::to_string_pretty(&Config::default())
                .expect("default config is serializable");
            fs::write(&path, format!("{text}\n")).map_err(|source| ConfigError::Write {
                path: path.clone(),
                source,
            })?;
            true
        }
        Err(source) => {
            return Err(ConfigError::Read {
                path: path.clone(),
                source: utf16_hint(&path, source),
            });
        }
    };
    let text = fs::read_to_string(&path).map_err(|source| ConfigError::Read {
        path: path.clone(),
        source,
    })?;
    let (body, had_bom) = strip_bom(&text);
    let config: Config = serde_json::from_str(body).map_err(|source| ConfigError::Parse {
        path: path.clone(),
        source,
    })?;
    let dir = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    let mut warnings = config.validate();
    if had_bom {
        // Предупреждение, а не тихая работа: файл человек правит руками, и странный невидимый
        // символ на начале он должен увидеть хотя бы один раз. Строка попадает и в stderr, и в
        // журнал (`run` пишет все warnings), а следующая запись из окна настройки BOM снимает.
        warnings.insert(
            0,
            "config.json начинается с UTF-8 BOM: срезали перед разбором, файл не переписан".into(),
        );
    }
    Ok(LoadedConfig {
        path,
        dir,
        config,
        created,
        warnings,
    })
}

/// Меняет только одно поле: файл перечитывается как JSON, поэтому порядок ключей и
/// остальные настройки сохраняются.
///
/// Имя поля проверяется по схеме, как и у [`set_flag`]: [`RuleKind`] на одно значение шире схемы —
/// `CapsLayout` описывает галочку и порог, а не комбинацию, — а [`set_field`] принимает любое имя.
/// Замер до правки (2026-12-09): такая запись дописывала в файл ключ `caps_layout`, и следующее
/// чтение падало с «битый JSON … unknown field `caps_layout`» — один вызов делал конфиг
/// нечитаемым для самой программы (пункт 2.26 аудита 2026-12-08).
pub fn set_hotkey(path: &Path, kind: RuleKind, spec: &str) -> Result<(), ConfigError> {
    let field = kind.as_str();
    if !rule_fields().iter().any(|known| known == field) {
        return Err(ConfigError::UnknownField {
            field: field.to_string(),
        });
    }
    set_field(path, field, serde_json::Value::String(spec.to_string()))
}

/// То же, но для булева поля-галочки (`caps_switches_layout`, `recode_switches_layout`).
///
/// Отдельная функция вместо обобщения `set_hotkey` на произвольный тип значения: имя поля здесь —
/// строка, а не `RuleKind`, потому что галочек два и они не правила. Порядок ключей сохраняется по
/// той же причине, что и у записи хоткея, — человек читает свой конфиг глазами.
///
/// Имя проверяется по схеме ([`flag_fields`]): записать можно только булево поле, которое есть в
/// `Config`. Без этой проверки опечатка в одном вызове дописывала бы в конфиг ключ, которого схема
/// не знает, а `deny_unknown_fields` не даёт его прочитать — то есть один неудачный клик в трее
/// ломал бы запуск слушателя целиком.
pub fn set_flag(path: &Path, field: &str, value: bool) -> Result<(), ConfigError> {
    if !flag_fields().iter().any(|known| known == field) {
        return Err(ConfigError::UnknownField {
            field: field.to_string(),
        });
    }
    set_field(path, field, serde_json::Value::Bool(value))
}

/// Булевы поля схемы: единственное, что имеет право писать [`set_flag`].
///
/// Список выводится из сериализованного [`Config::default`], а не написан руками: руками
/// написанный список устаревает вместе с конфигом, и тогда галочка трея пишет поле, которого в
/// схеме уже нет. Сериализация не падает по построению — в схеме только данные.
fn flag_fields() -> Vec<String> {
    let default = serde_json::to_value(Config::default()).expect("схема Config сериализуется");
    default
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(_, value)| value.is_boolean())
        .map(|(key, _)| key.clone())
        .collect()
}

/// Строковые поля схемы: единственное, что имеет право писать [`set_hotkey`].
///
/// Выводится из сериализованного [`Config::default`] по той же причине, что и [`flag_fields`]:
/// руками написанный список устаревает вместе с конфигом. Фильтр по строковому значению, а не по
/// «любому ключу», поэтому под имя правила не может записаться поле-число или поле-объект.
fn rule_fields() -> Vec<String> {
    let default = serde_json::to_value(Config::default()).expect("схема Config сериализуется");
    default
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(_, value)| value.is_string())
        .map(|(key, _)| key.clone())
        .collect()
}

/// Записать одно поле `field` в значение `value`, сохранив всё остальное байт в байт по порядку.
///
/// Запись идёт через временный файл и переезд на место ([`write_atomically`]): читатель не видит
/// усечённый конфиг. Порядок ключей и остальные настройки сохраняются по той же причине, по
/// которой они сохраняются в [`set_flag`], — человек читает свой конфиг глазами.
fn set_field(path: &Path, field: &str, value: serde_json::Value) -> Result<(), ConfigError> {
    let read = |source: std::io::Error| ConfigError::Read {
        path: path.to_path_buf(),
        source,
    };
    let raw = fs::read_to_string(path).map_err(read)?;
    // BOM срезается и здесь: иначе окно настройки не смогло бы сохранить конфиг, который
    // слушатель уже прочитал. Перезапись ниже идёт без BOM — файл после сохранения чист.
    let mut parsed: serde_json::Value =
        serde_json::from_str(strip_bom(&raw).0).map_err(|source| ConfigError::Parse {
            path: path.to_path_buf(),
            source,
        })?;
    let Some(obj) = parsed.as_object_mut() else {
        let io = std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "в файле ожидался JSON-объект",
        );
        return Err(ConfigError::Parse {
            path: path.to_path_buf(),
            source: serde_json::Error::io(io),
        });
    };
    obj.insert(field.to_string(), value);
    let text = serde_json::to_string_pretty(&parsed).map_err(|source| ConfigError::Serialize {
        path: path.to_path_buf(),
        source,
    })?;
    write_atomically(path, &format!("{text}\n")).map_err(|source| ConfigError::Write {
        path: path.to_path_buf(),
        source,
    })
}

/// Сколько раз пробовать переезд временного файла на место конфига и с какой паузой.
///
/// Читателя может держать файл открытым в момент переезда: слушатель перечитывает конфиг по
/// сигналу `Reload`, а на Windows переименование поверх открытого файла отклоняется. Пять попыток
/// с паузой 20 мс — это до 80 мс ожидания в худшем случае; клик в трее или в окне настройки этой
/// задержки не заметит, зато отказ единичного читателя не превращается в ошибку записи.
const RENAME_TRIES: usize = 5;
const RENAME_PAUSE: Duration = Duration::from_millis(20);

/// Записать текст в файл, не оставляя читателя с усечённой копией (пункт 2.2 аудита).
///
/// `fs::write` обрезает файл перед записью: процесс, перечитывающий конфиг в этот момент, видит
/// пустой файл или его половину, а `deny_unknown_fields` превращает это в «битый JSON». Пишем в
/// соседний временный файл и переезжаем на место: читатель видит либо старый файл, либо новый, и
/// оба целыми.
fn write_atomically(path: &Path, text: &str) -> std::io::Result<()> {
    let tmp = temp_path_for(path);
    fs::write(&tmp, text)?;
    let mut last = match fs::rename(&tmp, path) {
        Ok(()) => return Ok(()),
        Err(err) => err,
    };
    for _ in 1..RENAME_TRIES {
        std::thread::sleep(RENAME_PAUSE);
        match fs::rename(&tmp, path) {
            Ok(()) => return Ok(()),
            Err(err) => last = err,
        }
    }
    // Временный файл не бросаем рядом с конфигом: установщик и человек читают эту папку глазами.
    let _ = fs::remove_file(&tmp);
    Err(last)
}

/// Временный файл рядом с конфигом: переименование в пределах одного тома, а pid в имени не
/// сталкивает два процесса, которые пишут конфиг одновременно (трей и окно настройки).
fn temp_path_for(path: &Path) -> PathBuf {
    let mut name = path
        .file_name()
        .map(|part| part.to_os_string())
        .unwrap_or_else(|| std::ffi::OsString::from(CONFIG_FILE_NAME));
    name.push(format!(".tmp{}", std::process::id()));
    path.parent()
        .map(PathBuf::from)
        .unwrap_or_default()
        .join(std::path::Path::new(&name))
}

impl Config {
    /// Правила для движка: `hotkey` (одинарное нажатие) и `double_hotkey` (два подряд).
    ///
    /// Оба правила заводятся всегда, когда поля заполнены, и движок следит за ними параллельно:
    /// `Engine::on_key` перебирает все правила на каждое нажатие, а у двойного свой слот
    /// взведения. Одна и та же комбинация в обоих полях на двойное нажатие даст два
    /// срабатывания — об этом предупреждает [`Config::validate`].
    pub fn rules(&self) -> Result<Vec<Rule>, ConfigError> {
        // Пустое поле — правило выключено; сообщение об ошибке несёт имя поля, чтобы человек
        // понял, какой ключ конфига починить.
        let parse =
            |raw: &str, wrap: fn(SpecError) -> ConfigError| -> Result<Option<Spec>, ConfigError> {
                if raw.trim().is_empty() {
                    Ok(None)
                } else {
                    Spec::parse(raw).map(Some).map_err(wrap)
                }
            };
        let mut rules = Vec::new();
        if let Some(spec) = parse(&self.hotkey, ConfigError::Hotkey)? {
            rules.push(Rule {
                kind: RuleKind::Hotkey,
                spec,
                press_count: 1,
                window_ms: 0,
                consume: self.consume_hotkey,
            });
        }
        if let Some(spec) = parse(&self.double_hotkey, ConfigError::DoubleHotkey)? {
            rules.push(Rule {
                kind: RuleKind::DoubleHotkey,
                spec,
                press_count: 2,
                window_ms: self.double_press_window_ms,
                consume: self.consume_hotkey,
            });
        }
        // Третье правило — галочка «Менять раскладку по Caps». Оно синтетическое: в JSON нет поля
        // `caps_layout`, его роль играют два флага выше. Порог долгого нажатия передаётся движку
        // отдельно (см. [`Config::caps_switch`] и `Engine::with_caps`), а здесь нужен сам факт:
        //
        // 1) `Engine::on_key` помнит клавиши серии в `held` и по ним решает, остались ли руки
        //    пустыми. Caps Lock без этого правила считалась бы обычным модификатором, и тап
        //    «Caps, потом Ctrl+Shift» не сработал бы никогда: к моменту отпускания Shift в руках
        //    всё ещё висел бы Caps.
        // 2) Вид правила попадает в журнал (`fired: rule=caps_layout`) и в выбор действия
        //    (рабочий поток берёт `double_action` для двойного правила и ничего не берёт для
        //    Caps — см. `prepare` и `deliver` в crates/app/src/main.rs), поэтому у переключателя
        //    есть собственная идентифицируемая сущность, а не скрытая ветка внутри Shift.
        //
        // `consume: false` принципиально: прятать нажатие мы начинаем только когда УЖЕ решили, что
        // это короткий тап, — решение принимается на отпускании по порогу, см. модуль `engine`.
        if self.caps_switches_layout {
            rules.push(Rule {
                kind: RuleKind::CapsLayout,
                spec: Spec::parse("caps").expect("капслок парсится всегда"),
                press_count: 1,
                window_ms: 0,
                consume: false,
            });
        }
        Ok(rules)
    }

    /// Галочка «Менять раскладку по Caps» в том виде, в котором её читает движок.
    ///
    /// Порог нормализуется здесь, а не в движке: у движка нет права выдумывать значения, а у нас
    /// есть — 0 мс означало бы «любое нажатие долгое», то есть галочка работала бы как выключенная,
    /// молча и необъяснимо. Поэтому ноль (и снятый конфиг со старым файлом) превращается в значение
    /// по умолчанию, а человек дополнительно видит предупреждение от [`Config::validate`].
    pub fn caps_switch(&self) -> Option<u64> {
        self.caps_switches_layout
            .then(|| normalize_caps_hold_ms(self.caps_hold_ms))
    }

    /// Пересечение правил: двойное нажатие `shift` и комбинация `ctrl+shift` срабатывают
    /// по одному и тому же нажатию Shift, поэтому пользователю стоит знать о конфликте.
    pub fn validate(&self) -> Vec<String> {
        let mut warnings = Vec::new();
        let main = (!self.hotkey.trim().is_empty())
            .then(|| Spec::parse(&self.hotkey).ok())
            .flatten();
        let double = (!self.double_hotkey.trim().is_empty())
            .then(|| Spec::parse(&self.double_hotkey).ok())
            .flatten();
        // Двойное нажатие той же клавиши, что стоит в одинарной комбинации, засчитывается и как
        // одинарное: движок следит за правилами параллельно, и перекодировок будет две.
        if let (Some(main), Some(double)) = (&main, &double)
            && double.tokens.iter().any(|t| main.tokens.contains(t))
        {
            warnings.push(format!(
                "правила hotkey={} и double_hotkey={} используют общие клавиши: двойное нажатие \
                 посчитается и одинарным; у double_hotkey клавиша, не входящая в hotkey, надёжнее",
                main.display(),
                double.display()
            ));
        }
        if self.hotkey.trim().is_empty() && self.double_hotkey.trim().is_empty() {
            warnings.push(
                "ни hotkey, ни double_hotkey не заданы — приложение будет только писать лог".into(),
            );
        }
        if self.double_press_window_ms == 0 && !self.double_hotkey.trim().is_empty() {
            warnings.push("double_press_window_ms = 0: двойное нажатие невозможно".into());
        }
        // Caps как переключатель раскладки и системный переключатель по той же клавише — это два
        // хозяина одного нажатия. Проверка честная, но дешёвая: сравниваем строку поля, потому что
        // реестр человек правит сам и мы его не читаем (см. комментарий к Config::caps_hold_ms).
        if self.caps_switches_layout {
            let in_spec = |raw: &str| match Spec::parse(raw) {
                Ok(spec) => spec
                    .tokens
                    .iter()
                    .any(|t| t.id == KeyId::Named(NamedKey::CapsLock)),
                Err(_) => false,
            };
            if in_spec(&self.hotkey) || in_spec(&self.double_hotkey) {
                warnings.push(
                    "caps_switches_layout включён, и CapsLock стоит в одном из хоткеев: у \
                     одиночного правила решение принимается на отпускании, поэтому короткое \
                     нажатие Caps может переключить раскладку дважды — лучше убрать CapsLock из \
                     комбинации или выключить галочку"
                        .to_string(),
                );
            }
        }
        if self.caps_switches_layout && self.caps_hold_ms == 0 {
            warnings.push(format!(
                "caps_hold_ms = 0: берём порог по умолчанию {DEFAULT_CAPS_HOLD_MS} мс"
            ));
        }
        // Правило из одной Caps Lock не срабатывает никогда: в движке Caps — переключатель, а не
        // член аккорда, и ветка `key == CAPS_KEY` продолжает цикл раньше, чем одиночное правило
        // успевает выставить `complete`. Парсер такую строку принимает (имя `caps` существует),
        // поэтому молчание выглядит как сломанный хоткей. Предупреждаем при чтении конфига.
        for (field, raw) in [
            ("hotkey", &self.hotkey),
            ("double_hotkey", &self.double_hotkey),
        ] {
            if let Ok(spec) = Spec::parse(raw)
                && spec.tokens.len() == 1
                && spec.tokens[0].id == KeyId::Named(NamedKey::CapsLock)
            {
                warnings.push(format!(
                    "{field} = «{}»: одиночная Caps Lock правилом не станет — эту клавишу движок \
                     отдаёт переключателю раскладки; добавьте вторую клавишу (например \
                     LShift+Caps) или уберите Caps из правила",
                    spec.display()
                ));
            }
        }
        warnings
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    // Нужны только проверке правила, собранного галочкой: в самом конфиге клавиши не фигурируют.
    use crate::hotkey::{PhysicalKey, Side};

    /// Временный файл с уникальным именем: тесты не должны мешать друг другу и пользователю.
    fn temp_config(text: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!(
            "qex-switch-test-{}-{}.json",
            std::process::id(),
            uuid_like()
        ));
        fs::write(&path, text).expect("write temp config");
        path
    }

    fn uuid_like() -> u64 {
        use std::hash::{Hash, Hasher};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        (std::time::SystemTime::now(), std::thread::current().id()).hash(&mut hasher);
        hasher.finish()
    }

    #[test]
    fn default_config_sits_next_to_the_executable() {
        // приватный тест: метка в конце строки
        // Конфиг по умолчанию ищется в папке приложения, а не в профиле пользователя.
        // `current_exe` под тестом — файл тестового раннера, у него тоже есть своя папка.
        let exe = std::env::current_exe().expect("exe path is known under the test runner");
        assert_eq!(
            default_config_path(),
            exe.parent()
                .expect("the executable lives in a directory")
                .join(CONFIG_FILE_NAME)
        );
        assert!(config_dir().is_some());
    }

    #[test]
    fn set_hotkey_touches_only_its_field() {
        let path = temp_config(
            r#"{
  "hotkey": "ctrl+shift",
  "double_hotkey": "shift",
  "double_press_window_ms": 400,
  "consume_hotkey": true,
  "ignore_injected": false,
  "log_file": "custom.log",
  "log_max_bytes": 1048576,
  "action": { "program": "a.exe", "args": ["x"], "env": {} },
  "double_action": null,
  "caps_switches_layout": false,
  "caps_hold_ms": 400,
  "recode_switches_layout": true
}
"#,
        );
        set_hotkey(&path, RuleKind::DoubleHotkey, "RShift").expect("set_hotkey");
        let raw = fs::read_to_string(&path).expect("read back");
        let value: serde_json::Value = serde_json::from_str(&raw).expect("still json");

        // Только одно поле изменилось...
        assert_eq!(value["double_hotkey"], serde_json::json!("RShift"));
        // ...а остальные остались и по значению, и по порядку ключей (preserve_order).
        let keys: Vec<&String> = value.as_object().unwrap().keys().collect();
        assert_eq!(
            keys,
            vec![
                "hotkey",
                "double_hotkey",
                "double_press_window_ms",
                "consume_hotkey",
                "ignore_injected",
                "log_file",
                "log_max_bytes",
                "action",
                "double_action",
                "caps_switches_layout",
                "caps_hold_ms",
                "recode_switches_layout"
            ]
        );
        assert_eq!(value["hotkey"], serde_json::json!("ctrl+shift"));
        assert_eq!(value["double_press_window_ms"], serde_json::json!(400));
        assert_eq!(value["consume_hotkey"], serde_json::json!(true));
        assert_eq!(value["log_file"], serde_json::json!("custom.log"));
        assert_eq!(value["action"]["program"], serde_json::json!("a.exe"));
        assert!(
            raw.ends_with("}\n"),
            "файл обязан заканчиваться переводом строки"
        );

        let loaded = load(Some(&path)).expect("reload");
        assert_eq!(loaded.config.double_hotkey, "RShift");
        fs::remove_file(&path).ok();
    }

    #[test]
    fn set_hotkey_rejects_broken_file() {
        let path = temp_config("{ это не json");
        let err = set_hotkey(&path, RuleKind::Hotkey, "LCtrl+Shift").unwrap_err();
        assert!(matches!(err, ConfigError::Parse { .. }), "{err}");
        // Файл не должен быть испорчен попыткой записи.
        assert_eq!(fs::read_to_string(&path).unwrap(), "{ это не json");
        fs::remove_file(&path).ok();
    }

    #[test]
    fn single_and_double_are_two_parallel_rules() {
        // Оба правила заводятся всегда, когда поля заполнены: движок перебирает их на каждое
        // нажатие, и взведение двойного не мешает одинарному.
        let config = Config {
            hotkey: "lshift+rshift".into(),
            double_hotkey: "rctrl".into(),
            double_press_window_ms: 400,
            ..Default::default()
        };
        let rules = config.rules().expect("rules");
        let kinds: Vec<&str> = rules.iter().map(|r| r.kind.as_str()).collect();
        assert_eq!(kinds, vec!["hotkey", "double_hotkey"]);
        assert_eq!(rules[0].press_count, 1);
        assert_eq!(rules[1].press_count, 2);
        assert_eq!(rules[1].window_ms, 400);
        assert!(config.validate().is_empty(), "{:?}", config.validate());
    }

    #[test]
    fn only_the_single_hotkey_is_enough() {
        let config = Config {
            hotkey: "lctrl+rctrl".into(),
            double_hotkey: "".into(),
            ..Default::default()
        };
        let kinds: Vec<&str> = config
            .rules()
            .expect("rules")
            .iter()
            .map(|r| r.kind.as_str())
            .collect();
        assert_eq!(kinds, vec!["hotkey"]);
        assert!(config.validate().is_empty(), "{:?}", config.validate());
    }

    #[test]
    fn only_the_double_hotkey_is_enough() {
        let config = Config {
            hotkey: "".into(),
            double_hotkey: "rctrl".into(),
            ..Default::default()
        };
        let kinds: Vec<&str> = config
            .rules()
            .expect("rules")
            .iter()
            .map(|r| r.kind.as_str())
            .collect();
        assert_eq!(kinds, vec!["double_hotkey"]);
        assert!(config.validate().is_empty(), "{:?}", config.validate());
    }

    #[test]
    fn shared_keys_warn_that_a_double_press_counts_twice() {
        let config = Config {
            hotkey: "ctrl+shift".into(),
            double_hotkey: "shift".into(),
            ..Default::default()
        };
        let warnings = config.validate();
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(
            warnings[0].starts_with("правила hotkey="),
            "{}",
            warnings[0]
        );
    }

    #[test]
    fn empty_everything_warns_about_a_quiet_start() {
        let config = Config {
            hotkey: "".into(),
            double_hotkey: "".into(),
            ..Default::default()
        };
        assert!(config.rules().expect("rules").is_empty());
        let warnings = config.validate();
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(warnings[0].contains("double_hotkey"), "{}", warnings[0]);
    }

    #[test]
    fn default_config_starts_with_both_rules() {
        // Свежий конфиг должен быть полезным сразу: одна точка входа делает «выделение, иначе
        // слово», и двойное нажатие заведено отдельным правилом.
        let config = Config::default();
        let kinds: Vec<&str> = config
            .rules()
            .expect("rules")
            .iter()
            .map(|r| r.kind.as_str())
            .collect();
        assert_eq!(kinds, vec!["hotkey", "double_hotkey"]);
    }

    #[test]
    fn stale_word_hotkey_is_reported_by_name() {
        // Поле `word_hotkey` удалено, а `Config` закрыт от неизвестных ключей: старый файл обязан
        // дать ошибку, в которой имя поля названо, — иначе человек будет править не то.
        let path = temp_config(
            r#"{
  "hotkey": "lshift+rshift",
  "word_hotkey": "lshift+rshift",
  "double_hotkey": ""
}
"#,
        );
        let err = match load(Some(&path)) {
            Ok(_) => panic!("старый конфиг с word_hotkey не должен читаться"),
            Err(e) => e,
        };
        assert!(format!("{err}").contains("word_hotkey"), "{err}");
        fs::remove_file(&path).ok();
    }

    #[test]
    fn new_tray_flags_have_expected_defaults() {
        // Порядок галочек при первом запуске — часть обещания пользователю: Caps по умолчанию не
        // трогает раскладку, перекодировка — трогает. Тест держит обе величины, потому что их легко
        // перепутать местами при добавлении поля.
        let config = Config::default();
        assert!(!config.caps_switches_layout, "Caps — выключен по умолчанию");
        assert!(
            config.recode_switches_layout,
            "переключение раскладки при перекодировке — включено по умолчанию"
        );
        assert_eq!(config.caps_hold_ms, DEFAULT_CAPS_HOLD_MS);
        // Выключенный Caps движок не интересует вовсе: `None`, а не `Some(порог)`.
        assert_eq!(config.caps_switch(), None);
    }

    #[test]
    fn written_default_config_roundtrips_and_is_clean() {
        // Свежесозданный файл обязан читаться обратно без предупреждений: иначе человек получит
        // «предупреждение» о настройках, которые сам не выбирал.
        let path = std::env::temp_dir().join(format!(
            "qex-switch-default-{}-{}.json",
            std::process::id(),
            uuid_like()
        ));
        let text = serde_json::to_string_pretty(&Config::default()).expect("serializable");
        fs::write(&path, format!("{text}\n")).expect("write");
        let loaded = load(Some(&path)).expect("load default file");
        // Единственное предупреждение в конфиге по умолчанию — известное пересечение ctrl+shift и
        // shift (оно описано в README и остаётся намеренным). Про новые галочки молчание.
        assert_eq!(loaded.warnings.len(), 1, "{:?}", loaded.warnings);
        assert!(
            loaded.warnings[0].starts_with("правила hotkey="),
            "{:?}",
            loaded.warnings
        );
        let value: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(value["caps_switches_layout"], serde_json::json!(false));
        assert_eq!(value["recode_switches_layout"], serde_json::json!(true));
        assert_eq!(value["caps_hold_ms"], serde_json::json!(400));
        // Свежий конфиг помечен «окна ещё не видели»: по этому признаку первый запуск его покажет.
        assert_eq!(value["settings_seen"], serde_json::json!(false));
        fs::remove_file(&path).ok();
    }

    #[test]
    fn missing_new_fields_read_as_defaults_not_as_errors() {
        // Файл, написанную до этой фичи версию программы, обязаны читаться: `#[serde(default)]` на
        // структуре даёт недостающим полям значения по умолчанию, и человек не теряет конфиг.
        let path = temp_config(
            r#"{
  "hotkey": "lshift+rshift",
  "double_hotkey": "rctrl",
  "consume_hotkey": true,
  "action": { "program": "stub.exe" }
}
"#,
        );
        let loaded = load(Some(&path)).expect("старый конфиг читается");
        assert!(!loaded.config.caps_switches_layout);
        assert!(loaded.config.recode_switches_layout);
        assert_eq!(loaded.config.caps_hold_ms, DEFAULT_CAPS_HOLD_MS);
        // Конфиг до отметки первого запуска: окно настройки человек ещё не видел, и первый запуск
        // его покажет. Это ожидаемое поведение, а не потеря настроек.
        assert!(!loaded.config.settings_seen);
        fs::remove_file(&path).ok();
    }

    #[test]
    fn set_flag_writes_a_bool_and_keeps_the_rest() {
        let path = temp_config(
            r#"{
  "hotkey": "lshift+rshift",
  "double_hotkey": "",
  "caps_switches_layout": false,
  "caps_hold_ms": 700,
  "recode_switches_layout": true
}
"#,
        );
        set_flag(&path, "caps_switches_layout", true).expect("set_flag");
        set_flag(&path, "recode_switches_layout", false).expect("set_flag");
        let raw = fs::read_to_string(&path).expect("read back");
        let value: serde_json::Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(value["caps_switches_layout"], serde_json::json!(true));
        assert_eq!(value["recode_switches_layout"], serde_json::json!(false));
        // Соседние поля не съехали ни значением, ни порядком.
        assert_eq!(value["caps_hold_ms"], serde_json::json!(700));
        assert_eq!(value["hotkey"], serde_json::json!("lshift+rshift"));
        let keys: Vec<&String> = value.as_object().unwrap().keys().collect();
        assert_eq!(
            keys,
            vec![
                "hotkey",
                "double_hotkey",
                "caps_switches_layout",
                "caps_hold_ms",
                "recode_switches_layout"
            ]
        );
        assert!(raw.ends_with("}\n"), "файл обязан кончаться переводом");
        let loaded = load(Some(&path)).expect("перечитывается");
        assert!(loaded.config.caps_switches_layout);
        assert!(!loaded.config.recode_switches_layout);
        fs::remove_file(&path).ok();
    }

    #[test]
    fn settings_seen_flag_survives_a_rewrite() {
        // Первый запуск: трей открыл окно и ставит отметку. После записи файл обязан читаться,
        // отметка — остаться `true`, а порядок ключей — не съехать: по нему человек читает свой
        // конфиг глазами (тот же критерий, что у `set_flag_writes_a_bool_and_keeps_the_rest`).
        let path = temp_config(
            r#"{
  "hotkey": "lctrl+lshift",
  "double_hotkey": "rctrl",
  "settings_seen": false
}
"#,
        );
        set_flag(&path, "settings_seen", true).expect("set_flag");
        let loaded = load(Some(&path)).expect("перечитывается");
        assert!(loaded.config.settings_seen);
        let raw = fs::read_to_string(&path).expect("read back");
        let value: serde_json::Value = serde_json::from_str(&raw).unwrap();
        let keys: Vec<&String> = value.as_object().unwrap().keys().collect();
        assert_eq!(keys, vec!["hotkey", "double_hotkey", "settings_seen"]);
        fs::remove_file(&path).ok();
    }

    #[test]
    fn set_flag_rejects_broken_file_without_touching_it() {
        let path = temp_config("{ это не json");
        let err = set_flag(&path, "caps_switches_layout", true).unwrap_err();
        assert!(matches!(err, ConfigError::Parse { .. }), "{err}");
        assert_eq!(fs::read_to_string(&path).unwrap(), "{ это не json");
        fs::remove_file(&path).ok();
    }

    #[test]
    fn set_flag_refuses_a_field_the_schema_does_not_have() {
        // Пункт 2.3 аудита: вместе с `deny_unknown_fields` запись постороннего ключа делала бы
        // конфиг нечитаемым для самой программы. Отказ обязан приходить до обращения к файлу.
        let path = temp_config(
            r#"{
  "hotkey": "lctrl+lshift",
  "caps_switches_layout": false
}
"#,
        );
        let before = fs::read_to_string(&path).unwrap();
        let err = set_flag(&path, "caps_switches_layout_typo", true).unwrap_err();
        assert!(matches!(err, ConfigError::UnknownField { .. }), "{err}");
        assert_eq!(fs::read_to_string(&path).unwrap(), before, "файл не тронут");
        fs::remove_file(&path).ok();
    }

    #[test]
    fn every_boolean_field_of_the_schema_is_writable() {
        // Обратная сторона той же проверки: список выводится из схемы, поэтому новое булево поле
        // в `Config` сразу получает право на запись, а старый список имён обогнать схему не может.
        let default = serde_json::to_value(Config::default()).unwrap();
        let bools: Vec<String> = default
            .as_object()
            .unwrap()
            .iter()
            .filter(|(_, value)| value.is_boolean())
            .map(|(key, _)| key.clone())
            .collect();
        assert!(
            bools.len() >= 5,
            "булевых полей в схеме слишком мало: {bools:?}"
        );
        assert!(flag_fields().iter().all(|field| bools.contains(field)));
        for field in &bools {
            let path = temp_config(&serde_json::to_string_pretty(&Config::default()).unwrap());
            set_flag(&path, field, !default[field].as_bool().unwrap())
                .unwrap_or_else(|err| panic!("поле {field} обязано записываться: {err}"));
            let value: serde_json::Value =
                serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
            assert_eq!(
                value[field].as_bool(),
                Some(!default[field].as_bool().unwrap())
            );
            load(Some(&path))
                .unwrap_or_else(|err| panic!("поле {field} делает конфиг нечитаемым: {err}"));
            fs::remove_file(&path).ok();
        }
    }

    #[test]
    fn set_hotkey_refuses_a_kind_the_schema_does_not_have() {
        // Пункт 2.26 аудита: `RuleKind` на одно значение шире схемы — `CapsLayout` описывает галочку
        // и порог, а не комбинацию. Замер до правки (2026-12-09, проба вне репозитория):
        // `set_hotkey` с этим видом возвращал `Ok(())`, дописывал в файл ключ `caps_layout`, и
        // следующее чтение падало с «битый JSON … unknown field `caps_layout`» — один вызов делал
        // конфиг нечитаемым для самой программы. Отказ обязан приходить до обращения к файлу, как у
        // [`set_flag`] (пункт 2.3).
        let path = temp_config(&serde_json::to_string_pretty(&Config::default()).unwrap());
        let before = fs::read_to_string(&path).unwrap();
        let err = set_hotkey(&path, RuleKind::CapsLayout, "LCtrl").unwrap_err();
        assert!(matches!(err, ConfigError::UnknownField { .. }), "{err}");
        assert!(err.to_string().contains("caps_layout"), "{err}");
        assert_eq!(fs::read_to_string(&path).unwrap(), before, "файл не тронут");
        load(Some(&path)).expect("конфиг остаётся читаемым");
        fs::remove_file(&path).ok();
    }

    #[test]
    fn every_rule_field_of_the_schema_is_writable() {
        // Обратная сторона той же проверки: виды правила, у которых имя есть в схеме строковым
        // полем, записываются, и записанное правило остаётся читаемым.
        for (kind, field) in [
            (RuleKind::Hotkey, "hotkey"),
            (RuleKind::DoubleHotkey, "double_hotkey"),
        ] {
            let path = temp_config(&serde_json::to_string_pretty(&Config::default()).unwrap());
            set_hotkey(&path, kind, "LCtrl+RShift")
                .unwrap_or_else(|err| panic!("поле {field} обязано записываться: {err}"));
            let loaded = load(Some(&path))
                .unwrap_or_else(|err| panic!("записанное правило делает конфиг нечитаемым: {err}"));
            let written = if kind == RuleKind::Hotkey {
                loaded.config.hotkey
            } else {
                loaded.config.double_hotkey
            };
            assert_eq!(written, "LCtrl+RShift", "поле {field} записано не тем");
            fs::remove_file(&path).ok();
        }
    }

    #[test]
    fn write_atomically_cleans_up_when_the_move_is_refused() {
        // На место каталога переименование не уходит ни на Windows, ни на Unix — это
        // детерминированный отказ переезда. Временный файл обязан быть убран, каталог — остаться.
        let dir = std::env::temp_dir().join(format!(
            "qex-switch-test-{}-{}",
            std::process::id(),
            uuid_like()
        ));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join(CONFIG_FILE_NAME);
        fs::create_dir(&path).unwrap();
        assert!(
            write_atomically(&path, "{}\n").is_err(),
            "переезд на каталог обязан отказать"
        );
        let leftovers: Vec<String> = fs::read_dir(&dir)
            .unwrap()
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            leftovers,
            vec![CONFIG_FILE_NAME.to_string()],
            "временный файл остался рядом: {leftovers:?}"
        );
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_parallel_reader_never_sees_a_truncated_config() {
        // Пункт 2.2 аудита: `fs::write` обрезает файл перед записью, и слушатель, перечитывающий
        // конфиг по сигналу `Reload`, ловил пустой файл или его половину — а `deny_unknown_fields`
        // превращает это в «битый JSON». Читаем в другом потоке, пока пишем: каждое удачное
        // чтение обязано разбираться как JSON.
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
        use std::sync::{Arc, Mutex};

        let path = temp_config(&serde_json::to_string_pretty(&Config::default()).unwrap());
        let stop = Arc::new(AtomicBool::new(false));
        let reads = Arc::new(AtomicUsize::new(0));
        let broken = Arc::new(Mutex::new(Vec::new()));

        let reader = {
            let (stop, reads, broken, path) =
                (stop.clone(), reads.clone(), broken.clone(), path.clone());
            std::thread::spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    // Отказ доступа (файл занят в момент переезда) — не усечённое содержимое:
                    // молчим и читаем дальше.
                    if let Ok(raw) = fs::read_to_string(&path) {
                        reads.fetch_add(1, Ordering::Relaxed);
                        if serde_json::from_str::<serde_json::Value>(&raw).is_err() {
                            broken.lock().unwrap().push(raw.len());
                        }
                    }
                }
            })
        };

        for i in 0..300 {
            set_flag(&path, "caps_switches_layout", i % 2 == 0)
                .unwrap_or_else(|err| panic!("запись {i}: {err}"));
        }
        stop.store(true, Ordering::Relaxed);
        reader.join().expect("читатель не паниковал");

        assert!(
            reads.load(Ordering::Relaxed) > 0,
            "читатель вообще ничего не прочитал — тест ничего не проверяет"
        );
        let broken = broken.lock().unwrap();
        assert!(
            broken.is_empty(),
            "читатель видел нечитаемый конфиг {} раз, длины: {broken:?}",
            broken.len()
        );
        drop(broken);
        let tmp = temp_path_for(&path);
        assert!(!tmp.exists(), "временный файл остался: {}", tmp.display());
        load(Some(&path)).expect("конфиг читается после 300 записей");
        fs::remove_file(&path).ok();
    }

    #[test]
    fn caps_flag_adds_a_single_rule_for_the_engine() {
        // Галочка превращается в правило с видом CapsLayout — иначе движок не узнает, что тап
        // Caps Lock вообще имеет право на срабатывание, и не выведет его в журнал.
        let on = Config {
            hotkey: "lshift+rshift".into(),
            double_hotkey: "".into(),
            caps_switches_layout: true,
            ..Default::default()
        };
        let rules = on.rules().expect("правила собираются");
        let caps = rules
            .iter()
            .find(|r| r.kind == RuleKind::CapsLayout)
            .expect("правило Caps присутствует");
        assert_eq!(caps.press_count, 1, "переключатель — одиночное нажатие");
        assert!(!caps.consume, "скрытие решает движок по порогу, не конфиг");
        assert!(
            caps.spec.accepts(PhysicalKey::new(
                KeyId::Named(NamedKey::CapsLock),
                Side::Any,
            )),
            "группа правила обязана принимать сам Caps Lock"
        );

        // Выключенная галочка не добавляет ничего: поведение движка остаётся прежним.
        let off = Config {
            caps_switches_layout: false,
            ..on.clone()
        };
        assert!(
            !off.rules()
                .unwrap()
                .iter()
                .any(|r| r.kind == RuleKind::CapsLayout)
        );
    }

    #[test]
    fn caps_threshold_zero_falls_back_to_the_default() {
        // 0 мс — не порог: при нём любое нажатие считалось бы «долгим», и галочка молча перестала
        // бы работать. Вместо этого берём стандартное значение и предупреждаем в validate.
        let off = Config {
            caps_switches_layout: false,
            caps_hold_ms: 0,
            ..Default::default()
        };
        assert_eq!(
            off.caps_switch(),
            None,
            "выключенный Caps не порога не имеет"
        );
        assert!(
            !off.validate().iter().any(|w| w.contains("caps_hold_ms")),
            "выключенная галочка не должна предупреждать про ноль: {:?}",
            off.validate()
        );

        let zero = Config {
            caps_switches_layout: true,
            caps_hold_ms: 0,
            ..Default::default()
        };
        assert_eq!(zero.caps_switch(), Some(DEFAULT_CAPS_HOLD_MS));
        let warnings = zero.validate();
        assert!(
            warnings.iter().any(|w| w.contains("caps_hold_ms")),
            "{warnings:?}"
        );

        let custom = Config {
            caps_switches_layout: true,
            caps_hold_ms: 250,
            ..Default::default()
        };
        assert_eq!(
            custom.caps_switch(),
            Some(250),
            "ненулевой порог передаётся как есть"
        );
        assert!(
            !custom.validate().iter().any(|w| w.contains("caps")),
            "{:?}",
            custom.validate()
        );
    }

    #[test]
    fn caps_inside_a_hotkey_warns_about_double_switching() {
        // CapsLock в хоткее и та же клавиша как переключатель — два хозяина одного нажатия.
        let in_single = Config {
            hotkey: "caps+ctrl".into(),
            double_hotkey: "".into(),
            caps_switches_layout: true,
            ..Default::default()
        };
        let warnings = in_single.validate();
        assert!(
            warnings.iter().any(|w| w.contains("CapsLock")),
            "{warnings:?}"
        );

        // Тот же Caps в двойном правиле — та же причина.
        let in_double = Config {
            hotkey: "lshift+rshift".into(),
            double_hotkey: "caps".into(),
            caps_switches_layout: true,
            ..Default::default()
        };
        assert!(
            in_double.validate().iter().any(|w| w.contains("CapsLock")),
            "{:?}",
            in_double.validate()
        );

        // Выключенная галочка предупреждать не вправе: пользователь её не включал.
        let quiet = Config {
            hotkey: "caps+ctrl".into(),
            double_hotkey: "".into(),
            caps_switches_layout: false,
            ..Default::default()
        };
        assert!(quiet.validate().is_empty(), "{:?}", quiet.validate());
    }

    #[test]
    fn a_lone_caps_rule_warns_that_it_can_never_fire() {
        // «caps» парсер принимает, а движок отдаёт эту клавишу переключателю раскладки: правило из
        // одной Caps не срабатывает никогда — и при включённой галочке, и при выключенной.
        let single = Config {
            hotkey: "caps".into(),
            double_hotkey: "".into(),
            ..Default::default()
        };
        assert!(
            single
                .validate()
                .iter()
                .any(|w| w.contains("одиночная Caps Lock")),
            "{:?}",
            single.validate()
        );

        let double = Config {
            hotkey: "".into(),
            double_hotkey: "caps".into(),
            ..Default::default()
        };
        assert!(
            double
                .validate()
                .iter()
                .any(|w| w.contains("одиночная Caps Lock")),
            "{:?}",
            double.validate()
        );

        // Caps в паре со второй клавишей — обычное правило, предупреждать не за что.
        let pair = Config {
            hotkey: "caps+lctrl".into(),
            double_hotkey: "".into(),
            ..Default::default()
        };
        assert!(
            !pair
                .validate()
                .iter()
                .any(|w| w.contains("одиночная Caps Lock")),
            "{:?}",
            pair.validate()
        );
    }

    #[test]
    fn load_creates_a_missing_file_and_reports_it_once() {
        // Пункт 5 аудита 2026-12-06: `created = true` — единственная ветка, где программа пишет на
        // диск без явной команды человека, и именно на неё опирается `--init`. Каталог в проверке
        // заведомо несуществующий: `load` обязан создать и его, а не только файл.
        let dir = std::env::temp_dir().join(format!(
            "qex-switch-init-{}-{}",
            std::process::id(),
            uuid_like()
        ));
        let path = dir.join("config.json");
        let first = load(Some(&path)).expect("создание конфига не должно падать");
        assert!(
            first.created,
            "первый запуск обязан сказать, что файл создан"
        );
        assert_eq!(
            first.dir, dir,
            "относительные пути действий разрешаются от каталога конфига"
        );
        assert!(path.is_file(), "файл должен остаться на диске");
        // Второй запуск читает то, что создал первый: иначе «значения по умолчанию» в памяти
        // разошлись бы с файлом, и человек правил бы не то, что видит.
        let second = load(Some(&path)).expect("повторный запуск читает созданный файл");
        assert!(!second.created, "второй запуск ничего не создаёт");
        assert_eq!(second.config, first.config, "файл = значения по умолчанию");
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_utf8_bom_is_stripped_and_reported() {
        // Пункт 7 очереди плана релиза: BOM в файл приносит редактор, а слушатель на нём умирал
        // с кодом 1, не успев открыть журнал, — ни перекодировки, ни причины.
        let body = r#"{
  "hotkey": "ctrl+shift",
  "log_file": "custom.log"
}"#;
        let path = temp_config(&format!("\u{FEFF}{body}"));
        let loaded = load(Some(&path)).expect("BOM не должен ломать разбор");
        assert_eq!(
            loaded.config.hotkey, "ctrl+shift",
            "значения читаются обычные"
        );
        assert!(
            loaded.warnings.iter().any(|w| w.contains("BOM")),
            "о невидимом символе обязана сказать строка: {:?}",
            loaded.warnings
        );
        // Путь журнала читается с того же файла: иначе «журнала нет» наложилось бы на «конфига нет».
        assert_eq!(
            log_path(Some(&path)).file_name(),
            Some(std::ffi::OsStr::new("custom.log"))
        );
        // Сохранение из окна настройки на BOM-файле проходит и снимает BOM: запись идёт чистым JSON.
        set_hotkey(&path, RuleKind::DoubleHotkey, "RShift").expect("запись на файле с BOM");
        let raw = fs::read_to_string(&path).expect("read back");
        assert!(
            !raw.starts_with('\u{FEFF}'),
            "после записи BOM должен исчезнуть"
        );
        assert!(raw.contains("\"double_hotkey\": \"RShift\""), "{raw}");
        fs::remove_file(&path).ok();
    }

    #[test]
    fn a_utf16_config_gets_a_plain_instruction_instead_of_rusts_english() {
        // Пункт 2 раздела 3 аудита 2026-12-08: `Out-File` и `Set-Content` в PowerShell 5.1 пишут
        // UTF-16 с меткой, и человек получал «stream did not contain valid UTF-8» без совета.
        let body = r#"{"hotkey": "ctrl+shift"}"#;
        let mut raw = vec![0xffu8, 0xfe];
        for unit in body.encode_utf16() {
            raw.extend_from_slice(&unit.to_le_bytes());
        }
        let target = std::env::temp_dir().join(format!(
            "qex-switch-test-{}-{}.json",
            std::process::id(),
            uuid_like()
        ));
        fs::write(&target, &raw).expect("запись UTF-16");
        let Err(error) = load(Some(&target)) else {
            panic!("UTF-16 разбирать нельзя");
        };
        let text = error.to_string();
        assert!(
            text.contains("UTF-16") && text.contains("UTF-8"),
            "в отказе должен быть и диагноз, и что делать: {text}"
        );
        fs::remove_file(&target).ok();
    }

    #[test]
    fn a_directory_instead_of_a_file_is_an_error_not_a_rewrite() {
        // `fs::read_to_string` на каталоге даёт не `NotFound`, поэтому ветка создания не
        // срабатывает и путь остаётся объяснённым отказом. Проверка держит этот порядок: молча
        // перезаписать каталог конфигом — худший из возможных исходов.
        let dir = std::env::temp_dir().join(format!(
            "qex-switch-dir-{}-{}",
            std::process::id(),
            uuid_like()
        ));
        fs::create_dir_all(&dir).expect("temp dir");
        let err = load(Some(&dir))
            .err()
            .expect("каталог вместо файла — ошибка");
        assert!(format!("{err}").contains("qex-switch-dir"), "{err}");
        assert!(dir.is_dir(), "каталог обязан остаться на месте");
        fs::remove_dir_all(&dir).ok();
    }
}
