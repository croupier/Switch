//! Запуск программы-заглушки (и любых будущих действий) по срабатыванию правила.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::config::Action;
use crate::engine::Fire;

#[derive(Debug, thiserror::Error)]
pub enum ActionError {
    #[error("пустой program в конфиге")]
    EmptyProgram,
    #[error("не удалось запустить {path}: {source}")]
    Spawn {
        path: PathBuf,
        source: std::io::Error,
    },
}

pub struct ResolvedAction {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub cwd: PathBuf,
}

/// Относительные пути ищутся сначала рядом с конфигом, потом рядом с бинарником,
/// затем отдаются на разрешение PATH.
pub fn resolve(
    action: &Action,
    config_dir: &Path,
    exe_dir: &Path,
) -> Result<ResolvedAction, ActionError> {
    if action.program.trim().is_empty() {
        return Err(ActionError::EmptyProgram);
    }
    let given = PathBuf::from(&action.program);
    let program = if given.is_absolute() {
        given
    } else {
        [config_dir, exe_dir]
            .iter()
            .map(|dir| find(&given, dir))
            .find(|p| p.is_file())
            .unwrap_or(given)
    };
    Ok(ResolvedAction {
        program,
        args: action.args.clone(),
        cwd: config_dir.to_path_buf(),
    })
}

/// Ищем сначала ровно то имя, которое написано в конфиге, и только без расширения пробуем `.exe`.
///
/// Расширение добавлялось безусловно, поэтому `program = "run.bat"` в отсутствие `run.bat` рядом с
/// конфигом превращалось в `run.exe` — и если такой файл рядом с конфигом всё-таки лежал,
/// запускался он, а не тот файл, который просил человек (пункт 3 аудита 2026-12-06). Для `stub`
/// без расширения поведение прежнее.
fn find(given: &Path, dir: &Path) -> PathBuf {
    let exact = dir.join(given);
    if exact.is_file() || given.extension().is_some() {
        return exact;
    }
    exact.with_extension("exe")
}

/// Контекст срабатывания передаётся через переменные окружения, чтобы заглушке не нужен
/// был свой парсер аргументов.
pub fn describe(fire: &Fire) -> Vec<(String, String)> {
    let keys = fire
        .keys
        .iter()
        .map(|k| k.display())
        .collect::<Vec<_>>()
        .join("+");
    vec![
        ("QEX_RULE".into(), fire.kind.as_str().into()),
        ("QEX_SPEC".into(), fire.spec.clone()),
        ("QEX_KEYS".into(), keys),
        ("QEX_AT_MS".into(), fire.at_ms.to_string()),
    ]
}

pub fn run(action: &Action, fire: &Fire, resolved: &ResolvedAction) -> Result<String, ActionError> {
    let mut cmd = Command::new(&resolved.program);
    cmd.args(&resolved.args)
        .current_dir(&resolved.cwd)
        .envs(&action.env)
        .envs(describe(fire))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let child = cmd.spawn().map_err(|source| ActionError::Spawn {
        path: resolved.program.clone(),
        source,
    })?;
    Ok(format!("pid={}", child.id()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::RuleKind;
    use std::fs;

    /// Уникальный каталог с файлами: действия ищутся сначала рядом с конфигом, потом рядом с
    /// бинарником, поэтому проверке нужны два разных места.
    fn dir_with(tag: &str, names: &[&str]) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "qex-action-{}-{}-{tag}",
            std::process::id(),
            uuid_like()
        ));
        fs::create_dir_all(&dir).expect("временный каталог");
        for name in names {
            fs::write(dir.join(name), b"").expect("временный файл");
        }
        dir
    }

    fn uuid_like() -> u64 {
        use std::hash::{Hash, Hasher};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        (std::time::SystemTime::now(), std::thread::current().id()).hash(&mut hasher);
        hasher.finish()
    }

    fn action(program: &str) -> Action {
        Action {
            program: program.into(),
            args: vec!["x".into()],
            env: Default::default(),
        }
    }

    #[test]
    fn an_extensionless_program_finds_the_exe_next_to_the_config() {
        // В конфиге пишут «stub» без расширения — так выглядит поставка, и это единственный
        // случай, где додумывание `.exe` нужно.
        let cfg = dir_with("cfg", &["stub.exe"]);
        let exe = dir_with("exe", &[]);
        let got = resolve(&action("stub"), &cfg, &exe).expect("resolve");
        assert_eq!(got.program, cfg.join("stub.exe"), "{:?}", got.program);
        assert_eq!(got.cwd, cfg, "действие запускается из каталога конфига");
        assert_eq!(
            got.args,
            vec!["x".to_string()],
            "аргументы передаются как есть"
        );
        fs::remove_dir_all(&cfg).ok();
        fs::remove_dir_all(&exe).ok();
    }

    #[test]
    fn a_program_with_an_extension_is_not_rewritten_into_another_file() {
        // Пункт 3 аудита 2026-12-06: `run.bat` лежит рядом с бинарником, а рядом с конфигом —
        // `run.exe`. Старый порядок искал сначала конфиг и добавлял `.exe` к любому имени, поэтому
        // запускался `run.exe`, то есть не тот файл, который просил человек.
        let cfg = dir_with("both-cfg", &["run.exe"]);
        let exe = dir_with("both-exe", &["run.bat"]);
        let got = resolve(&action("run.bat"), &cfg, &exe).expect("resolve");
        assert_eq!(got.program, exe.join("run.bat"), "{:?}", got.program);
        fs::remove_dir_all(&cfg).ok();
        fs::remove_dir_all(&exe).ok();
    }

    #[test]
    fn an_absent_program_is_left_as_written() {
        // Если нигде ничего не найдено, путь отдаётся как написан: разрешение за нами, но
        // выдуманный `.exe` в тексте ошибки отвёл бы человека не туда.
        let cfg = dir_with("empty-cfg", &[]);
        let exe = dir_with("empty-exe", &[]);
        let got = resolve(&action("нет-такого"), &cfg, &exe).expect("resolve");
        assert_eq!(
            got.program,
            PathBuf::from("нет-такого"),
            "ничего не найдено — отдаём имя как написано, без додуманного `.exe`"
        );
        fs::remove_dir_all(&cfg).ok();
        fs::remove_dir_all(&exe).ok();
    }

    #[test]
    fn a_blank_program_is_refused_before_any_search() {
        let cfg = dir_with("blank-cfg", &["stub.exe"]);
        let err = resolve(&action("   "), &cfg, &cfg)
            .err()
            .expect("пробелы — не программа");
        assert!(matches!(err, ActionError::EmptyProgram), "{err}");
        fs::remove_dir_all(&cfg).ok();
    }

    #[test]
    fn describe_carries_the_firing_context() {
        // Заглушка читает срабатывание из переменных окружения: имена — часть договора, менять их
        // молча нельзя.
        use crate::hotkey::{KeyId, PhysicalKey, Side};
        let fire = Fire {
            kind: RuleKind::DoubleHotkey,
            spec: "ctrl+shift".into(),
            keys: vec![
                PhysicalKey::new(KeyId::Ctrl, Side::Left),
                PhysicalKey::new(KeyId::Shift, Side::Right),
            ],
            at_ms: 1234,
        };
        assert_eq!(
            describe(&fire),
            vec![
                ("QEX_RULE".to_string(), "double_hotkey".to_string()),
                ("QEX_SPEC".to_string(), "ctrl+shift".to_string()),
                ("QEX_KEYS".to_string(), "LCtrl+RShift".to_string()),
                ("QEX_AT_MS".to_string(), "1234".to_string()),
            ]
        );
    }

    #[test]
    fn a_spawn_failure_names_the_program() {
        // `run` вызывается на каждом срабатывании: в журнале обязано быть, ЧТО не удалось запустить.
        let cfg = dir_with("spawn-cfg", &[]);
        let resolved = ResolvedAction {
            program: cfg.join("такого-нет.exe"),
            args: vec![],
            cwd: cfg.clone(),
        };
        let fire = Fire {
            kind: RuleKind::Hotkey,
            spec: "ctrl".into(),
            keys: vec![],
            at_ms: 0,
        };
        let err = match run(&action("x"), &fire, &resolved) {
            Ok(ok) => panic!("такого файла нет, запуск обязан отказать: {ok}"),
            Err(err) => err,
        };
        assert!(format!("{err}").contains("такого-нет.exe"), "{err}");
        fs::remove_dir_all(&cfg).ok();
    }
}
