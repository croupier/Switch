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

fn find(given: &Path, dir: &Path) -> PathBuf {
    let exact = dir.join(given);
    if exact.is_file() {
        exact
    } else {
        exact.with_extension("exe")
    }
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
