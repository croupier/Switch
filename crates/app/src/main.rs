//! switch: слушает горячие клавиши и запускает действие по срабатыванию.

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use switch_core::action::{self, ActionError, ResolvedAction};
use switch_core::config::{self, Action as ActionConfig, Config, LoadedConfig};
use switch_core::engine::{Engine, Fire, RuleKind};
use switch_core::hotkey::{PhysicalKey, Side, Spec, Token};
use switch_core::input::{BackendError, EventHandler, InputBackend, KeyEvent};
use switch_core::journal::Journal;

struct Options {
    config: Option<PathBuf>,
    send: Option<String>,
    selftest: Option<String>,
    count: u8,
    gap_ms: u64,
    hold_ms: u64,
    linger_ms: u64,
    help: bool,
    print_config: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            config: None,
            send: None,
            selftest: None,
            count: 1,
            gap_ms: 120,
            hold_ms: 40,
            linger_ms: 700,
            help: false,
            print_config: false,
        }
    }
}

pub fn main() -> ExitCode {
    let opts = match parse_args(std::env::args().skip(1)) {
        Ok(opts) => opts,
        Err(err) => {
            eprintln!("switch: {err}\n\n{}", usage());
            return ExitCode::FAILURE;
        }
    };
    if opts.help {
        print!("{}", usage());
        return ExitCode::SUCCESS;
    }
    if opts.print_config {
        println!("{}", config::locate(opts.config.as_deref()).display());
        return ExitCode::SUCCESS;
    }
    let loaded = match config::load(opts.config.as_deref()) {
        Ok(loaded) => loaded,
        Err(err) => {
            eprintln!("switch: {err}");
            return ExitCode::FAILURE;
        }
    };
    let journal = match Journal::open(resolve(&loaded.dir, &loaded.config.log_file), true) {
        Ok(journal) => Arc::new(journal),
        Err(err) => {
            eprintln!("switch: не удалось открыть журнал: {err}");
            return ExitCode::FAILURE;
        }
    };
    if let Err(err) = run(&loaded, &journal, &opts) {
        journal.line(&format!("error: {err}"));
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

fn run(loaded: &LoadedConfig, journal: &Arc<Journal>, opts: &Options) -> Result<(), String> {
    journal.line(&format!(
        "start: config={}{}",
        loaded.path.display(),
        if loaded.created {
            " (создан файл по умолчанию)"
        } else {
            ""
        }
    ));
    for warning in &loaded.warnings {
        journal.line(&format!("warning: {warning}"));
    }
    if journal.file_failed() {
        eprintln!("switch: журнал пишется только в консоль (файл недоступен)");
    }

    let rules = loaded.config.rules().map_err(|e| e.to_string())?;
    if rules.is_empty() {
        return Err("нет ни одного правила: задайте hotkey или double_hotkey в конфиге".into());
    }
    for rule in &rules {
        journal.line(&format!(
            "rule {}: {} count={}{}",
            rule.kind.as_str(),
            rule.spec,
            rule.press_count,
            if rule.press_count == 2 {
                format!(" window={}ms", rule.window_ms)
            } else {
                String::new()
            }
        ));
    }

    let mut backend = match make_backend() {
        Ok(backend) => backend,
        Err(err) => return Err(err.to_string()),
    };

    let actions = match prepare_actions(&loaded.config, &loaded.dir) {
        Ok(actions) => Arc::new(actions),
        Err(err) => return Err(err.to_string()),
    };
    for prepared in [&actions.hotkey, &actions.double] {
        journal.line(&format!(
            "action: {} {}",
            prepared.resolved.program.display(),
            prepared.action.args.join(" ")
        ));
    }

    // --send только отправляет комбинацию: её должен поймать другой запущенный switch.
    if let Some(spec_raw) = &opts.send
        && opts.selftest.is_none()
    {
        let spec = Spec::parse(spec_raw).map_err(|e| e.to_string())?;
        return start_injector(Arc::clone(journal), spec, opts, false)
            .join()
            .map_err(|_| "отправка прервана".into());
    }
    if let Some(spec_raw) = &opts.selftest {
        let spec = Spec::parse(spec_raw).map_err(|e| e.to_string())?;
        start_injector(Arc::clone(journal), spec, opts, true);
    }

    let (tx, rx) = mpsc::channel::<Fire>();
    let engine = Arc::new(std::sync::Mutex::new(Engine::new(
        rules,
        loaded.config.ignore_injected,
    )));
    let handler: EventHandler = Arc::new(std::sync::Mutex::new(move |ev: KeyEvent| -> bool {
        let mut guard = match engine.lock() {
            Ok(guard) => guard,
            Err(_) => return false,
        };
        let out = guard.on_key(ev);
        drop(guard);
        for fire in out.fires {
            let _ = tx.send(fire);
        }
        out.consume
    }));

    journal.line("listen: ожидание клавиш (Ctrl+C останавливает)");
    let worker_journal = Arc::clone(journal);
    let worker_actions = Arc::clone(&actions);
    let worker = thread::spawn(move || {
        while let Ok(fire) = rx.recv() {
            deliver(&worker_journal, &worker_actions, fire);
        }
    });
    let result = backend.listen(handler);
    let _ = worker.join();
    result.map_err(|e| e.to_string())
}

struct Prepared {
    action: ActionConfig,
    resolved: ResolvedAction,
}

struct Actions {
    hotkey: Prepared,
    double: Prepared,
}

impl Actions {
    fn for_kind(&self, kind: RuleKind) -> &Prepared {
        match kind {
            RuleKind::Hotkey => &self.hotkey,
            RuleKind::DoubleHotkey => &self.double,
        }
    }
}

fn deliver(journal: &Journal, actions: &Actions, fire: Fire) {
    let keys = fire
        .keys
        .iter()
        .map(|k| k.display())
        .collect::<Vec<_>>()
        .join("+");
    journal.line(&format!(
        "fired: rule={} spec={} keys={}",
        fire.kind.as_str(),
        fire.spec,
        keys
    ));
    let prepared = actions.for_kind(fire.kind);
    match action::run(&prepared.action, &fire, &prepared.resolved) {
        Ok(status) => journal.line(&format!(
            "action: {} -> {status}",
            prepared.resolved.program.display()
        )),
        Err(err) => journal.line(&format!("action error: {err}")),
    }
}

fn prepare_actions(config: &Config, dir: &Path) -> Result<Actions, ActionError> {
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(PathBuf::from))
        .unwrap_or_default();
    let prepare = |action: &ActionConfig| -> Result<Prepared, ActionError> {
        Ok(Prepared {
            action: action.clone(),
            resolved: action::resolve(action, dir, &exe_dir)?,
        })
    };
    let hotkey = prepare(&config.action)?;
    let double = prepare(config.double_action.as_ref().unwrap_or(&config.action))?;
    Ok(Actions { hotkey, double })
}

fn make_backend() -> Result<Box<dyn InputBackend>, BackendError> {
    #[cfg(windows)]
    {
        Ok(Box::new(switch_win::WindowsBackend::new()))
    }
    #[cfg(not(windows))]
    {
        Err(BackendError::Unsupported)
    }
}

fn make_injector() -> Option<Box<dyn InputBackend>> {
    #[cfg(windows)]
    {
        Some(Box::new(switch_win::WindowsBackend::new()))
    }
    #[cfg(not(windows))]
    {
        None
    }
}

fn start_injector(
    journal: Arc<Journal>,
    spec: Spec,
    opts: &Options,
    exit_when_done: bool,
) -> thread::JoinHandle<()> {
    let keys = concretize(&spec);
    let Some(mut backend) = make_injector() else {
        journal.line("error: отправка клавиш на этой платформе недоступна");
        return thread::spawn(|| {});
    };
    let (count, gap, hold, linger) = (opts.count.max(1), opts.gap_ms, opts.hold_ms, opts.linger_ms);
    thread::spawn(move || {
        thread::sleep(Duration::from_millis(500));
        for i in 0..count {
            if i > 0 {
                thread::sleep(Duration::from_millis(gap));
            }
            if let Err(err) = tap(backend.as_mut(), &keys, hold) {
                journal.line(&format!("error: не удалось отправить {spec}: {err}"));
                break;
            }
        }
        if exit_when_done {
            thread::sleep(Duration::from_millis(linger));
            std::process::exit(0);
        }
    })
}

/// Нажатие замкнутых клавиш: вниз в порядке комбинации, вверх в обратном.
fn tap(
    backend: &mut dyn InputBackend,
    keys: &[PhysicalKey],
    hold_ms: u64,
) -> Result<(), BackendError> {
    backend.inject(keys, true)?;
    thread::sleep(Duration::from_millis(hold_ms));
    let mut reversed = keys.to_vec();
    reversed.reverse();
    backend.inject(&reversed, false)
}

/// Для SendInput нужна конкретная физическая клавиша, а `ctrl` в конфиге допускает обе.
fn concretize(spec: &Spec) -> Vec<PhysicalKey> {
    spec.tokens.iter().map(concretize_token).collect()
}

fn concretize_token(token: &Token) -> PhysicalKey {
    let side = match token.side {
        Side::Any if token.id.is_modifier() => Side::Left,
        other => other,
    };
    PhysicalKey { id: token.id, side }
}

fn resolve(base: &Path, path: &str) -> PathBuf {
    let p = PathBuf::from(path);
    if p.is_absolute() { p } else { base.join(p) }
}

fn parse_args(mut args: impl Iterator<Item = String>) -> Result<Options, String> {
    let mut opts = Options::default();
    while let Some(arg) = args.next() {
        let mut value = |name: &str| -> Result<String, String> {
            args.next()
                .ok_or_else(|| format!("{name} требует значение"))
        };
        let number = |name: &str, raw: String| -> Result<u64, String> {
            raw.parse()
                .map_err(|_| format!("{name}: нужно целое число"))
        };
        match arg.as_str() {
            "--config" => opts.config = Some(PathBuf::from(value("--config")?)),
            "--send" => opts.send = Some(value("--send")?),
            "--selftest" => opts.selftest = Some(value("--selftest")?),
            "--count" => opts.count = number("--count", value("--count")?)? as u8,
            "--gap-ms" => opts.gap_ms = number("--gap-ms", value("--gap-ms")?)?,
            "--hold-ms" => opts.hold_ms = number("--hold-ms", value("--hold-ms")?)?,
            "--linger-ms" => opts.linger_ms = number("--linger-ms", value("--linger-ms")?)?,
            "--print-config" => opts.print_config = true,
            "--help" | "-h" => opts.help = true,
            other => return Err(format!("неизвестный аргумент {other:?}")),
        }
    }
    Ok(opts)
}

fn usage() -> &'static str {
    "\
switch — переключатель раскладки, этап 1 (горячие клавиши)

Использование:
  switch [--config <файл>]                 слушать клавиши
  switch --send \"ctrl+shift\" [--count 2]     отправить комбинацию в систему (проверка)
  switch --selftest \"rctrl\" --count 2        слушать и сразу отправить самому себе
  switch --print-config                    показать путь к конфигу

Клавиши в конфиге: ctrl/shift/alt/win с префиксом l или r (lctrl, rshift), буквы, цифры,
f1-f24, num0-num9, space, enter, numenter, tab, esc, стрелки и прочая пунктуация.
Без префикса — любая сторона.

Конфиг (JSON, см. --print-config):
  hotkey                 одинарная комбинация, например \"ctrl+shift\"
  double_hotkey          двойное подряд нажатие одной клавиши, например \"shift\"
  double_press_window_ms окно между двумя нажатиями
  consume_hotkey         прятать нажатие от приложений
  ignore_injected        игнорировать синтетический ввод
  action / double_action program + args + env, запускается по срабатыванию
"
}
