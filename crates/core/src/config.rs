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
    pub log_file: String,
    pub action: Action,
    /// Если задано — двойное нажатие запускает свою заглушку; иначе используется `action`.
    pub double_action: Option<Action>,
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
        Ok(rules)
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
        warnings
    }

    pub fn action_for(&self, kind: RuleKind) -> &Action {
        match kind {
            RuleKind::Hotkey => &self.action,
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
}
