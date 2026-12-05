//! Читаемый человеком JSON-конфиг: `hotkey`, `double_hotkey`, действия.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::engine::{Rule, RuleKind};
use crate::hotkey::{Spec, SpecError};

pub const CONFIG_FILE_NAME: &str = "config.json";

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
    pub hotkey: String,
    /// Комбинация для перекодировки последнего набранного слова: там, где выделения нет, действие
    /// само выделит слово правым аккордом `RCtrl+RShift+←` и пройдёт тот же конвейер.
    ///
    /// Пустая строка — действие выключено, остаётся только перекодировка выделения по `hotkey`.
    /// Ровно та же комбинация, что в `hotkey`, — не конфликт: правила склеиваются в одно
    /// (см. [`Config::rules`]), и одно нажатие делает «если есть выделение — его, иначе слово».
    pub word_hotkey: String,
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
    pub log_file: String,
    pub action: Action,
    /// Если задано — двойное нажатие запускает свою заглушку; иначе используется `action`.
    pub double_action: Option<Action>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            hotkey: "ctrl+shift".into(),
            word_hotkey: "ctrl+shift".into(),
            double_hotkey: "shift".into(),
            double_press_window_ms: 350,
            consume_hotkey: true,
            ignore_injected: true,
            log_file: "switch.log".into(),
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
    #[error("hotkey: {0}")]
    Hotkey(#[source] SpecError),
    #[error("word_hotkey: {0}")]
    WordHotkey(#[source] SpecError),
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

/// Путь к журналу без создания конфиг-файла: имя читаем из файла, если он существует и
/// разбирается, иначе берём значение по умолчанию. Нужен оболочкам (`switch.bat`), которые
/// хотят показать человеку, где легают логи, до первого запуска программы.
pub fn log_path(explicit: Option<&Path>) -> PathBuf {
    let path = locate(explicit);
    let dir = path.parent().unwrap_or(Path::new(".")).to_path_buf();
    let name = fs::read_to_string(&path)
        .ok()
        .and_then(|raw| serde_json::from_str::<Config>(&raw).ok())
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
                source,
            });
        }
    };
    let text = fs::read_to_string(&path).map_err(|source| ConfigError::Read {
        path: path.clone(),
        source,
    })?;
    let config: Config = serde_json::from_str(&text).map_err(|source| ConfigError::Parse {
        path: path.clone(),
        source,
    })?;
    let dir = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    let warnings = config.validate();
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
pub fn set_hotkey(path: &Path, kind: RuleKind, spec: &str) -> Result<(), ConfigError> {
    let read = |source: std::io::Error| ConfigError::Read {
        path: path.to_path_buf(),
        source,
    };
    let raw = fs::read_to_string(path).map_err(read)?;
    let mut value: serde_json::Value =
        serde_json::from_str(&raw).map_err(|source| ConfigError::Parse {
            path: path.to_path_buf(),
            source,
        })?;
    let Some(obj) = value.as_object_mut() else {
        let io = std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "в файле ожидался JSON-объект",
        );
        return Err(ConfigError::Parse {
            path: path.to_path_buf(),
            source: serde_json::Error::io(io),
        });
    };
    obj.insert(
        kind.as_str().to_string(),
        serde_json::Value::String(spec.to_string()),
    );
    let text = serde_json::to_string_pretty(&value).map_err(|source| ConfigError::Serialize {
        path: path.to_path_buf(),
        source,
    })?;
    fs::write(
        path,
        format!(
            "{text}
"
        ),
    )
    .map_err(|source| ConfigError::Write {
        path: path.to_path_buf(),
        source,
    })
}

impl Config {
    /// Правила для движка в порядке `hotkey`, `word_hotkey`, `double_hotkey`.
    ///
    /// `hotkey` и `word_hotkey` с одним и тем же набором клавиш дают ОДНО правило вида
    /// `word_hotkey`: движок перебирает все правила и на одно нажатие отдаёт столько
    /// срабатываний, сколько совпало, а два срабатывания означали бы две перекодировки подряд.
    /// Разные комбинации остаются двумя независимыми целями — по `hotkey` только выделение,
    /// по `word_hotkey` «выделение, иначе последнее слово».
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
        let main = parse(&self.hotkey, ConfigError::Hotkey)?;
        let word = parse(&self.word_hotkey, ConfigError::WordHotkey)?;

        let mut rules = Vec::new();
        let merged = match (&main, &word) {
            (Some(main), Some(word)) => main.same_tokens(word),
            _ => false,
        };
        // Правило от `hotkey`: при совпадении оно сразу получает вид `word_hotkey` — поведение
        // «сначала выделение, иначе слово» включает и прошлое действие, отдельная цель не нужна.
        if let Some(spec) = &main {
            rules.push(Rule {
                kind: if merged {
                    RuleKind::WordHotkey
                } else {
                    RuleKind::Hotkey
                },
                spec: spec.clone(),
                press_count: 1,
                window_ms: 0,
                consume: self.consume_hotkey,
            });
        }
        if let Some(spec) = &word
            && !merged
        {
            rules.push(Rule {
                kind: RuleKind::WordHotkey,
                spec: spec.clone(),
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
        Ok(rules)
    }

    /// Пересечение правил: двойное нажатие `shift` и комбинация `ctrl+shift` срабатывают
    /// по одному и тому же нажатию Shift, поэтому пользователю стоит знать о конфликте.
    pub fn validate(&self) -> Vec<String> {
        let mut warnings = Vec::new();
        let main = (!self.hotkey.trim().is_empty())
            .then(|| Spec::parse(&self.hotkey).ok())
            .flatten();
        let word = (!self.word_hotkey.trim().is_empty())
            .then(|| Spec::parse(&self.word_hotkey).ok())
            .flatten();
        let double = (!self.double_hotkey.trim().is_empty())
            .then(|| Spec::parse(&self.double_hotkey).ok())
            .flatten();
        // Двойное нажатие той же клавиши, что стоит в одинарной комбинации, срабатывает вместе с
        // ней: предупреждаем для каждой одинарной цели.
        let merged = match (&main, &word) {
            (Some(main), Some(word)) => main.same_tokens(word),
            _ => false,
        };
        let mut singles: Vec<(&str, &Spec)> = Vec::new();
        if let Some(spec) = main.as_ref() {
            singles.push(("hotkey", spec));
        }
        // Склеенное с hotkey правило уже предупреждено под именем `hotkey`: то же самое вторым
        // голосом пользователю не нужно.
        if let Some(spec) = word.as_ref()
            && !merged
        {
            singles.push(("word_hotkey", spec));
        }
        for (name, single) in singles {
            let Some(double) = double.as_ref() else {
                continue;
            };
            if double.tokens.iter().any(|t| single.tokens.contains(t)) {
                warnings.push(format!(
                    "правила {name}={} и double_hotkey={} используют общие клавиши: двойное нажатие может \
                     считаться вместе с одинарным; у double_hotkey клавиша, не входящая в {name}, надёжнее",
                    single.display(),
                    double.display()
                ));
            }
        }
        if let (Some(main), Some(word)) = (&main, &word) {
            if main.same_tokens(word) {
                // Совпадение намеренное: правила склеиваются, отдельного предупреждения нет.
            } else {
                // Стороны в предупреждениях различаем по смыслу: `Ctrl+Shift` и `LCtrl+LShift` —
                // разные записи, но левое нажатие подходит обеим, и перекодировка прошла бы дважды.
                let ids = |spec: &Spec| {
                    let mut keys: Vec<_> = spec.tokens.iter().map(|t| t.id).collect();
                    keys.sort();
                    keys
                };
                if ids(main) == ids(word) {
                    warnings.push(format!(
                        "правила hotkey={} и word_hotkey={} различаются только сторонами клавиш: \
                         движок считает их разными комбинациями, но одно нажатие подходит обеим — \
                         надёжнее записать одинаково",
                        main.display(),
                        word.display()
                    ));
                } else if main.contains_tokens(word) || word.contains_tokens(main) {
                    warnings.push(format!(
                        "правило hotkey={} целиком входит в word_hotkey={} (или наоборот): удержание \
                         лишних клавиш запустит обе перекодировки подряд",
                        main.display(),
                        word.display()
                    ));
                }
            }
        }
        if self.hotkey.trim().is_empty()
            && self.word_hotkey.trim().is_empty()
            && self.double_hotkey.trim().is_empty()
        {
            warnings.push(
                "ни hotkey, ни word_hotkey, ни double_hotkey не заданы — приложение будет только писать лог"
                    .into(),
            );
        }
        if self.double_press_window_ms == 0 && !self.double_hotkey.trim().is_empty() {
            warnings.push("double_press_window_ms = 0: двойное нажатие невозможно".into());
        }
        warnings
    }

    pub fn action_for(&self, kind: RuleKind) -> &Action {
        match kind {
            // Действие у перекодировки выделения и перекодировки слова одно: разница только в том,
            // разрешено ли ядру выделять слово самим (см. RuleKind::WordHotkey в приложении).
            RuleKind::Hotkey | RuleKind::WordHotkey => &self.action,
            RuleKind::DoubleHotkey => self.double_action.as_ref().unwrap_or(&self.action),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
  "action": { "program": "a.exe", "args": ["x"], "env": {} },
  "double_action": null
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
                "action",
                "double_action"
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
    fn same_word_hotkey_becomes_a_single_rule() {
        // Движок отдаёт по одному срабатыванию на каждое совпавшее правило, поэтому одинаковые
        // комбинации обязаны склеиться: иначе перекодировка прошла бы дважды за одно нажатие.
        let config = Config {
            hotkey: "lshift+rshift".into(),
            word_hotkey: "RShift+LShift".into(),
            double_hotkey: "".into(),
            ..Default::default()
        };
        let rules = config.rules().expect("rules");
        let kinds: Vec<&str> = rules.iter().map(|r| r.kind.as_str()).collect();
        assert_eq!(kinds, vec!["word_hotkey"]);
        // После склейки остаётся одна запись — из `hotkey`, в том порядке, в котором её написал
        // человек; вид при этом «слово», потому что поведение включает оба действия.
        assert_eq!(rules[0].spec.display(), "LShift+RShift");
        assert!(
            config.validate().is_empty(),
            "совпадение — ожидаемая настройка, не ошибка: {:?}",
            config.validate()
        );
    }

    #[test]
    fn empty_word_hotkey_keeps_the_previous_behaviour() {
        let config = Config {
            hotkey: "lctrl+rctrl".into(),
            word_hotkey: "".into(),
            double_hotkey: "shift".into(),
            ..Default::default()
        };
        let kinds: Vec<&str> = config
            .rules()
            .expect("rules")
            .iter()
            .map(|r| r.kind.as_str())
            .collect();
        assert_eq!(kinds, vec!["hotkey", "double_hotkey"]);
    }

    #[test]
    fn different_word_hotkey_is_its_own_rule() {
        let config = Config {
            hotkey: "lshift+rshift".into(),
            word_hotkey: "lctrl+rctrl".into(),
            double_hotkey: "".into(),
            ..Default::default()
        };
        let rules = config.rules().expect("rules");
        let kinds: Vec<&str> = rules.iter().map(|r| r.kind.as_str()).collect();
        assert_eq!(kinds, vec!["hotkey", "word_hotkey"]);
        // Разные комбинации не требуют предупреждений.
        assert!(config.validate().is_empty(), "{:?}", config.validate());
    }

    #[test]
    fn merged_pair_warns_about_double_overlap_once() {
        // Совпавшие правила — одна цель, и предупреждение про double_hotkey тоже одно.
        let config = Config {
            hotkey: "ctrl+shift".into(),
            word_hotkey: "ctrl+shift".into(),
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
    fn word_hotkey_works_without_the_main_hotkey() {
        // Пользователь вправе оставить только перекодировку слова: `hotkey` пустой, и правило
        // всё равно строится — под своим видом.
        let config = Config {
            hotkey: "".into(),
            word_hotkey: "lctrl+rctrl".into(),
            double_hotkey: "".into(),
            ..Default::default()
        };
        let kinds: Vec<&str> = config
            .rules()
            .expect("rules")
            .iter()
            .map(|r| r.kind.as_str())
            .collect();
        assert_eq!(kinds, vec!["word_hotkey"]);
        assert!(config.validate().is_empty(), "{:?}", config.validate());
    }

    #[test]
    fn ambiguous_word_hotkey_pairs_warn() {
        // Различаются только сторонами: левое нажатие подходит обеим комбинациям.
        let sides = Config {
            hotkey: "ctrl+shift".into(),
            word_hotkey: "lctrl+lshift".into(),
            double_hotkey: "".into(),
            ..Default::default()
        };
        assert_eq!(sides.rules().expect("rules").len(), 2);
        let warnings = sides.validate();
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(warnings[0].contains("только сторонами"), "{}", warnings[0]);

        // Одна комбинация целиком внутри другой.
        let nested = Config {
            hotkey: "ctrl+shift".into(),
            word_hotkey: "ctrl+shift+left".into(),
            double_hotkey: "".into(),
            ..Default::default()
        };
        let warnings = nested.validate();
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(warnings[0].contains("входит"), "{}", warnings[0]);
    }

    #[test]
    fn empty_everything_warns_about_a_quiet_start() {
        let config = Config {
            hotkey: "".into(),
            word_hotkey: "".into(),
            double_hotkey: "".into(),
            ..Default::default()
        };
        assert!(config.rules().expect("rules").is_empty());
        let warnings = config.validate();
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(warnings[0].contains("word_hotkey"), "{}", warnings[0]);
    }

    #[test]
    fn default_config_offers_word_recoding_on_the_main_hotkey() {
        // Свежий конфиг должен быть полезным сразу: точка входа по умолчанию одна, и она делает
        // «выделение, иначе слово».
        let config = Config::default();
        let kinds: Vec<&str> = config
            .rules()
            .expect("rules")
            .iter()
            .map(|r| r.kind.as_str())
            .collect();
        assert_eq!(kinds, vec!["word_hotkey", "double_hotkey"]);
    }

    #[test]
    fn set_word_hotkey_writes_the_new_field() {
        // Старый файл без нового поля читается (serde default), а запись добавляет поле в конец,
        // не трогая порядок существующих ключей.
        let path = temp_config(
            r#"{
  "hotkey": "lshift+rshift",
  "double_hotkey": "shift",
  "consume_hotkey": true
}
"#,
        );
        set_hotkey(&path, RuleKind::WordHotkey, "lctrl+rctrl").expect("set_hotkey");
        let raw = fs::read_to_string(&path).expect("read back");
        let value: serde_json::Value = serde_json::from_str(&raw).expect("still json");
        let keys: Vec<&String> = value.as_object().unwrap().keys().collect();
        assert_eq!(
            keys,
            vec!["hotkey", "double_hotkey", "consume_hotkey", "word_hotkey"]
        );
        assert_eq!(value["word_hotkey"], serde_json::json!("lctrl+rctrl"));
        assert!(
            raw.ends_with("}\n"),
            "файл обязан заканчиваться переводом строки"
        );
        let loaded = load(Some(&path)).expect("reload");
        assert_eq!(loaded.config.word_hotkey, "lctrl+rctrl");
        fs::remove_file(&path).ok();
    }
}
