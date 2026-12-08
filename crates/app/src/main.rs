//! switch: слушает горячие клавиши и запускает действие по срабатыванию.

// Пререлиз Windows: двойной клик не должен открывать окно консоли вообще. С этим атрибутом
// бинарник помечен как GUI-процесс, а потоки ему подготавливает `prepare_stdio` (см. первый вызов
// в main): из-под `switch.bat` — родительская консоль, двойным кликом — `NUL`.
#![cfg_attr(windows, windows_subsystem = "windows")]

// Модуль записи комбинации переехал в ядро (`switch_core::record`): такие же события нужны и
// окну настройки на Tauri. Здесь остаётся только то, как эти события выглядят в консоли.
use switch_core::record::{self, Capture, Note};
// Иконка в системном лотке: тумблер перекодировки и выход из программы. Нужна только Windows —
// на macOS и Linux свой лоток, свои библиотеки и свой этап.
#[cfg(windows)]
mod tray;
// Тот же тумблер на macOS — отдельный модуль, а не `cfg`-ветка внутри `tray`: на Windows трей живёт
// на своей нити (главный занят циклом сообщений хука), на macOS наоборот главный поток отдаётся
// циклу AppKit, а перехват уезжает на рабочую нить. Разные каркасы при одинаковых пунктах меню.
#[cfg(target_os = "macos")]
mod tray_macos;

use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
// `Ordering` нужен всем платформам (флаг «перекодировка в работе»), `AtomicBool` — ему же и флагу
// перезапуска, а `AtomicU32` только pid'у окна настройки, за которым следит сторож паузы.
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(any(windows, target_os = "macos"))]
use std::sync::atomic::AtomicU32;
use std::sync::mpsc;
use std::thread;
use std::time::Duration;
// Нужен ожиданию права «Расширенные возможности» (macOS) и `--settings`, где по времени ждут
// ребёнка-окно.
use std::time::Instant;

// Платформенный слой целиком. `switch_win` и `switch_mac` намеренно дают одинаковые модули `ipc`,
// `instance`, `process`, `inject` и одинаковую `stop_listen()`, поэтому различие ОС видно только в
// этих двух строках и вокруг того, что действительно специфично: консоль, трей, буфер обмена,
// переключатель раскладки.
#[cfg(windows)]
use switch_win as platform;
#[cfg(target_os = "macos")]
use switch_mac as platform;

use switch_core::action::{self, ActionError, ResolvedAction};
// Конвейер перекодировки живёт в ядре (`recode_selection`), а `Clipboard`/`Hotkeys` — это договорённость,
// которую ниже реализуют этот модуль (нажатия) и `switch_win::clipboard` (буфер).
use switch_core::clipboard::{
    Backup, BufferKind, Clipboard, Hotkeys, Outcome as RecodeOutcome, Peek, recode_selection,
};
use switch_core::config::{self, Action as ActionConfig, Config, LoadedConfig};
use switch_core::engine::{Engine, Fire, RuleKind};
use switch_core::hotkey::{KeyId, MAX_TOKENS, NamedKey, PhysicalKey, Side, Spec, Token};
// `Control` — ответ обработчика на каждое событие: пропустить клавишу, спрятать её от
// приложений или завершить подписку. Раньше обработчик возвращал `bool` («спрятать?»), и для
// записи хоткея этого не хватало: поток нужно уметь останавливать по времени, а не по клавише.
use switch_core::input::{BackendError, Control, EventHandler, InputBackend, KeyEvent, now_ms};
use switch_core::journal::Journal;

/// Флаг «слушатель получил сигнал `Reload`»: процесс выходит, а [`restart_self`] поднимает на его
/// место новую копию — она перечитывает конфиг с нуля. Перезапуск вместо точечной пересборки
/// состояния выбран намеренно: конфигурируемого в слушателе пять мест (правила, `ignore_injected`,
/// действия, журнал, состояние трея), и перечень «что применить» расходилась бы с конфигом при
/// каждом новом поле.
#[cfg(any(windows, target_os = "macos"))]
static RESTART: AtomicBool = AtomicBool::new(false);

/// Pid окна настройки, из-за которого перекодировка сейчас притуплена. Ноль — паузы нет.
/// По нему сторож понимает, за кем следить, а `restart_self` — что паузу надо передать новой
/// копии, а не проспать её в момент перезапуска.
#[cfg(any(windows, target_os = "macos"))]
static MUTED_PID: AtomicU32 = AtomicU32::new(0);

/// Имя бинарника окна настройки в той же папке, что и слушатель. На Windows это `switch-ui.exe`
/// рядом с `switch.exe`, на macOS — файл `Contents/MacOS/switch-ui` внутри бандла.
#[cfg(windows)]
const UI_EXE: &str = "switch-ui.exe";
#[cfg(not(windows))]
const UI_EXE: &str = "switch-ui";

/// Значение [`MUTED_PID`] для паузы из `--signal pause`: следить не за кем, такую паузу снимает
/// только `--signal resume` или перезапуск. Реального процесса с таким pid в системе нет.
#[cfg(any(windows, target_os = "macos"))]
const MUTE_FOREVER: u32 = u32::MAX;

/// Нить-сторож паузы — ровно одна на процесс (см. [`spawn_watchdog`]).
#[cfg(any(windows, target_os = "macos"))]
static WATCHDOG: std::sync::Mutex<Option<std::thread::JoinHandle<()>>> =
    std::sync::Mutex::new(None);

/// Перекодировка сейчас в работе. Ставит её поток хука перед отправкой задачи, снимает рабочий
/// поток по окончании (см. [`DeliverGuard`]).
///
/// Пока флаг поднят, обработчик хука ведёт себя так, будто нас нет: нажатия идут в окно, движок их
/// не получает — ни срабатываний, ни вооружения серий. Вмешательство человека в собственный текст
/// во время прохода — его дело, а не наша.
///
/// Смысл флага — одна перекодировка за раз: очередь канала не ограничена, а один проход спит
/// (ожидание отпускания клавиш до 1500 мс плюс `settle_ms`). Без него серия из четырёх быстрых
/// нажатий исполнялась примерно семь секунд, и последнее перекодирование человек видел уже после
/// того, как набрал следующий текст.
static DELIVERING: AtomicBool = AtomicBool::new(false);

struct Options {
    config: Option<PathBuf>,
    send: Option<String>,
    selftest: Option<String>,
    /// Какое поле конфига записать интерактивно: `hotkey` или `double_hotkey`.
    record: Option<RuleKind>,
    /// Наблюдать клавиатуру, ничего не пряча: проверка, доходят ли нажатия до приложений.
    spy: bool,
    /// Сколько миллисекунд наблюдать в режиме `--spy-keys` (0 — до Ctrl+C).
    spy_ms: u64,
    /// Спрятать срабатывание от приложений поверх конфига: полезно, когда в файле стоит
    /// `consume_hotkey: false`, а проверить перехват нужно без правки настроек.
    consume: bool,
    /// Сигнал работающему слушателю: `reload`, `takeover`, `pause` или `resume`. Отдельный режим —
    /// сам ничего не слушает и не пишет конфиг, только стучится в чужое окно.
    signal: Option<String>,
    /// Внутренний флаг перезапуска: pid окна настройки, из-за которого предыдущий экземпляр ушёл
    /// в паузу. Новой копии нужно родиться уже притупленной, иначе между «вышел старый» и
    /// «поднялся новый» перекодировка проснётся прямо под набираемой комбинацией.
    pause: Option<u32>,
    count: u8,
    gap_ms: u64,
    hold_ms: u64,
    linger_ms: u64,
    /// Сколько ждать между Ctrl+V и возвратом снимка буфера: приложение читает буфер не в
    /// тот же момент, что получило нажатие, и ранняя перезапись вставила бы старое содержимое.
    settle_ms: u64,
    help: bool,
    print_config: bool, // напечатать путь к конфигу и выйти
    print_log: bool,    // напечатать путь к журналу и выйти
    init: bool,         // создать конфиг по умолчанию и напечатать путь к нему
    /// Поднять окно настройки и выйти. На macOS это единственный штатный способ его открыть,
    /// пока нет иконки в строке состояния (Этап 6.2).
    settings: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            config: None,
            send: None,
            selftest: None,
            record: None,
            signal: None,
            pause: None,
            spy: false,
            spy_ms: 0,
            consume: false,
            count: 1,
            gap_ms: 120,
            hold_ms: 40,
            linger_ms: 700,
            settle_ms: 150,
            help: false,
            print_config: false,
            print_log: false,
            init: false,
            settings: false,
        }
    }
}

pub fn main() -> ExitCode {
    // До первого же вывода: у GUI-процесса стандартные ручки невалидны, а `println!` на ошибке
    // паникует. Функция решает и запуск из меню (`switch.bat`), и запуск двойным кликом.
    #[cfg(windows)]
    switch_win::console::prepare_stdio();
    // Временная диагностика пререлиза (2026-12-05): пишет, что реально видно в стандартных
    // потоках после prepare_stdio, и в консоль, и в файл — файл гарантированно доживает до нас
    // при любом способе запуска.
    if std::env::args().any(|a| a == "--stdio-probe") {
        #[cfg(windows)]
        {
            let line = switch_win::console::probe();
            println!("stdio: {line}");
            let _ = std::fs::write(".sandbox/probe-last.txt", format!("{line}\n"));
        }
        return ExitCode::SUCCESS;
    }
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
    // --print-log: только путь к журналу, без создания файла. Оболочкам (switch.bat) нужно
    // показать человеку, где читать лог, не запуская слушателя.
    if opts.print_log {
        println!("{}", config::log_path(opts.config.as_deref()).display());
        return ExitCode::SUCCESS;
    }
    // --signal reload|takeover: постучаться в окно работающего слушателя и выйти. Режиму
    // записи комбинации он нужен автоматически, человеку — как способ применить конфиг, не трогая
    // иконку в трее.
    if let Some(name) = &opts.signal {
        return match send_signal(name) {
            Ok(text) => {
                println!("{text}");
                ExitCode::SUCCESS
            }
            Err(err) => {
                eprintln!("switch: {err}");
                ExitCode::FAILURE
            }
        };
    }
    // --init: готовит файл со значениями по умолчанию и печатает путь к нему. Один запуск,
    // который можно вставить в скрипт: после него конфиг точно существует.
    if opts.init {
        let loaded = match config::load(opts.config.as_deref()) {
            Ok(loaded) => loaded,
            Err(err) => {
                eprintln!("switch: {err}");
                return ExitCode::FAILURE;
            }
        };
        // Путь — единственная строка stdout, чтобы скрипт забрал его без разбора. Всё остальное
        // (создан файл или уже был, предупреждения) уходит в stderr и человеку, и в лог тоже.
        eprintln!(
            "{}",
            if loaded.created {
                "конфиг создан значениями по умолчанию"
            } else {
                "конфиг уже был"
            }
        );
        for warning in &loaded.warnings {
            eprintln!("предупреждение: {warning}");
        }
        println!("{}", loaded.path.display());
        return ExitCode::SUCCESS;
    }
    // --settings: поднять окно настройки и выйти. Нужно прежде всего для macOS: иконки в строке
    // состояния там ещё нет, и другого штатного способа открыть окно нет.
    if opts.settings {
        return open_settings(&opts);
    }
    let loaded = match config::load(opts.config.as_deref()) {
        Ok(loaded) => loaded,
        Err(err) => {
            eprintln!("switch: {err}");
            return ExitCode::FAILURE;
        }
    };
    // Журнал: пустой `log_file` — человек выключил файл, строки живут только в консоли (и в трее,
    // пока окно открыто). Непустой — открываем с потолком из конфига, чтобы файл не разрастался
    // бесконечно: слушатель стоит в лотке месяцами.
    let journal = if loaded.config.log_file.trim().is_empty() {
        Arc::new(Journal::console_only(true))
    } else {
        match Journal::with_max(
            resolve(&loaded.dir, &loaded.config.log_file),
            true,
            loaded.config.log_max_bytes,
        ) {
            Ok(journal) => Arc::new(journal),
            Err(err) => {
                eprintln!("switch: не удалось открыть журнал: {err}");
                return ExitCode::FAILURE;
            }
        }
    };
    let result = run(&loaded, &journal, &opts);
    // Сигнал Reload: конфиг на диске уже перезаписан нашей же утилитой, а текущий процесс держит
    // старые правила. Применяем его новым экземпляром: этот выходит, освобождая имя слушателя, и
    // поднимает копию себя с теми же аргументами командной строки.
    #[cfg(any(windows, target_os = "macos"))]
    if RESTART.load(Ordering::SeqCst) {
        restart_self(&journal);
    } else {
        // Выход без перезапуска — это вытеснение новым экземпляром или пункт меню «Выход». Свою
        // иконку и приёмник сигналов снимаем здесь: `restart_self` делает это сам, а иначе в
        // лотке повисла бы мёртвая иконка, и человек принял бы её за работающую программу.
        platform::ipc::shutdown();
        #[cfg(windows)]
        tray::quit();
    }
    if let Err(err) = result {
        journal.line(&format!("error: {err}"));
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

/// Снимает приёмник сигналов раньше, чем процесс отпустит замок экземпляра.
///
/// На macOS приёмник — это файл `switch.sock` в каталоге программы, и снимает его нить приёмника при
/// выходе. Если замок отпущен до этого момента, новый экземпляр успевает занять имя и поднять СВОЙ
/// сокет, а уходящий старый стирает уже чужой файл: слушатель жив, но сигналы до него не доходят
/// (`--signal reload` → «слушатель не принимает: No such file or directory»). Замерено 2026-12-07 на
/// мини прогоном `/tmp/takeover-test.sh`.
///
/// На Windows такой гонки нет: окно сообщения-приёмника принадлежит процессу, и новый экземпляр
/// регистрирует своё независимо, поэтому guard стоит только под macOS.
#[cfg(target_os = "macos")]
struct SignalsGuard;

#[cfg(target_os = "macos")]
impl Drop for SignalsGuard {
    fn drop(&mut self) {
        platform::ipc::shutdown();
    }
}

/// Поднять новую копию себя и выйти. Возвращается всегда: процессу пора умирать в любом случае,
/// а отказ фиксируется в журнале и в stderr.
///
/// Порядок важен: сначала снимаем свой приёмник сигналов и иконку, только потом стартуем ребёнка.
/// Иначе новый экземпляр нашёл бы уходящий процесс (на Windows `FindWindowExW` берёт первое окно
/// класса, на macOS сокет лежит в каталоге программы), а человек увидел бы в лотке мёртвую иконку
/// поверх живой.
///
/// Аргументы передаём те же, с которыми запускали нас: `--config`, `--consume`, `--hold-ms` — всё,
/// чем человек воспользовался. Конфиг при этом читается заново, поэтому запись хоткея через
/// `--set-hotkey` применяется именно новым процессом.
#[cfg(any(windows, target_os = "macos"))]
fn restart_self(journal: &Journal) {
    // Нас запустили как слушателя, поэтому окон и иконки может и не быть (например, в --selftest
    // их не ставят). Обе функции молча проходят по пустому слоту.
    platform::ipc::shutdown();
    #[cfg(windows)]
    tray::quit();
    // Мьютекс экземпляра освобождается вместе с возвратом из run(), то есть до этого места.
    let exe = match std::env::current_exe() {
        Ok(exe) => exe,
        Err(err) => {
            journal.line(&format!(
                "restart error: не удалось узнать свой путь: {err}"
            ));
            eprintln!(
                "switch: конфиг применён не будет — слушатель вышел, новый не поднялся: {err}"
            );
            return;
        }
    };
    // Собираем аргументы сами: служебный `--pause` из нашей же строки выбрасываем и добавляем
    // актуальный pid окна. Иначе после второго сохранения подряд ребёнок унаследовал бы pid
    // уже мёртвого окна и сторож снял бы паузу, не дождавшись человека.
    let mut args: Vec<std::ffi::OsString> = Vec::new();
    let mut raw = std::env::args_os().skip(1);
    while let Some(arg) = raw.next() {
        if arg.to_string_lossy().eq_ignore_ascii_case("--pause") {
            // Вместе с ключом выбрасываем и его значение.
            raw.next();
            continue;
        }
        args.push(arg);
    }
    let muted = MUTED_PID.load(Ordering::SeqCst);
    if muted != 0 {
        args.push("--pause".into());
        args.push(muted.to_string().into());
    }
    match spawn_detached(&exe, &args) {
        Ok(child) => journal.line(&format!(
            "restart: конфиг перечитает новый экземпляр (pid {})",
            child.id()
        )),
        Err(err) => {
            journal.line(&format!("restart error: {}: {err}", exe.display()));
            eprintln!(
                "switch: слушатель вышел, а новый поднять не удалось ({err}) — {HOW_TO_RESTART}"
            );
        }
    }
}

#[cfg(windows)]
const HOW_TO_RESTART: &str = "запустите switch.bat или switch.exe вручную";

#[cfg(target_os = "macos")]
const HOW_TO_RESTART: &str = "запустите switch вручную";

/// Запустить копию себя так, чтобы она не унаследовала наши терминал и консольные ручки.
#[cfg(windows)]
fn spawn_detached(exe: &Path, args: &[std::ffi::OsString]) -> io::Result<std::process::Child> {
    use std::os::windows::process::CommandExt;
    use std::process::Stdio;

    // DETACHED_PROCESS: ребёнку не достаётся наша консоль (мы могли быть запущены из switch.bat,
    // и окно меню должно закрыться, когда закрылись мы). CREATE_NEW_PROCESS_GROUP: свой набор
    // сигналов, Ctrl+C в окне не убивает новый слушатель.
    //
    // Значение исправлено 2026-12-06: 0x10 — это CREATE_NEW_CONSOLE, а DETACHED_PROCESS = 0x08.
    // Ошибка была безобидна только потому, что GUI-ребёнок с CREATE_NEW_CONSOLE консоли всё равно
    // не получает (замер `--stdio-probe`), но задумано именно отсоединение.
    const DETACHED_PROCESS: u32 = 0x0000_0008;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
    std::process::Command::new(exe)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP)
        .spawn()
}

/// `setsid` в ребёнке нужен, чтобы перезапуск пережил закрытие терминала: без своей сессии новый
/// слушатель остаётся в группе процессов нашего терминала, и его смерть при `exit` из окна — это
/// SIGHUP, а не штатный выход.
#[cfg(target_os = "macos")]
fn spawn_detached(exe: &Path, args: &[std::ffi::OsString]) -> io::Result<std::process::Child> {
    use std::os::unix::process::CommandExt;
    use std::process::Stdio;

    let mut cmd = std::process::Command::new(exe);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    // SAFETY: между fork и exec один вызов libc, он не берет мьютексов аллокатора.
    unsafe {
        cmd.pre_exec(|| {
            if libc::setsid() == -1 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    cmd.spawn()
}

/// Занять имя «боевого» слушателя, вытеснив работающую копию программы.
///
/// Зачем, а не просто «второй выходит»: человек обновил exe или конфиг и запускает его повторно.
/// Прежний экземпляр держит мьютекс, поэтому новый отказывается слушать, а в лотке остаётся иконка
/// процесса со СТАРЫМИ правилами. Со стороны это выглядит так, будто программа проигнорировала
/// новую сборку, — и есть она, старая.
///
/// Порядок попыток сознательный: сначала штатная просьба (`ipc::Signal::Takeover`), и только по
/// истечении ожидания — `process::terminate`. Вежливый путь дописывает журнал и снимает иконку,
/// грубый оставляет мёртвую иконку до наведения курсора.
///
/// Принудительно снимаем только тот pid, которому писали: проверяем владельца замка ещё раз. Иначе
/// при двух одновременных запусках проигравший убил бы победителя, уже держащий замок.
#[cfg(any(windows, target_os = "macos"))]
fn acquire_listener(journal: &Journal) -> Result<platform::instance::Guard, String> {
    // Пауза между попытками занять имя и сколько их всего. 50 мс × 40 = две секунды на вежливый
    // выход: за это время поток хука успевает получить WM_QUIT, дописать журнал и освободить ручку.
    const STEP: Duration = Duration::from_millis(50);
    const POLITE_TRIES: u32 = 40;
    // Ещё секунда после TerminateProcess: система снимает процесс, но мьютекс освобождается не
    // мгновенно, а гонять цикл без паузы смысла нет.
    const FORCE_TRIES: u32 = 20;

    match platform::instance::acquire(platform::instance::LISTENER) {
        Ok(guard) => return Ok(guard),
        Err(reason) => {
            journal.line(&format!("takeover: {reason} — вытесняю работающий экземпляр"));
        }
    }

    // Замок занят, значит хозяин жив: свободный `flock` ядро снимает и при `kill -9`, и при панике.
    // Но приёмника может и не быть — процесс ждёт право «Расширенные возможности», а сокет приёмника
    // поднимается вместе с движком, то есть после этого ожидания. Стучаться некуда, и отказ «второй
    // экземпляр не запущен, и вытеснить некого» выглядел бы как поломка при исправно работающей
    // первой копии. Тогда сразу к снятию: путь тот же, что у не ответившего за 2 с экземпляра.
    let (pid, asked) = match platform::ipc::post(platform::ipc::Signal::Takeover) {
        Ok(owner) => (owner, true),
        Err(err) => {
            let owner = platform::ipc::owner()
                .ok_or_else(|| format!("второй экземпляр не запущен, и вытеснить некого: {err}"))?;
            journal.line(&format!(
                "takeover: приёмник pid {owner} недоступен ({err}) — просить выход не у кого, \
                 снимаю без запроса"
            ));
            (owner, false)
        }
    };
    if asked {
        journal.line(&format!("takeover: прошу pid {pid} освободить имя слушателя"));
        for _ in 0..POLITE_TRIES {
            thread::sleep(STEP);
            if let Ok(guard) = platform::instance::acquire(platform::instance::LISTENER) {
                journal.line(&format!("takeover: pid {pid} вышел штатно, слушаю я"));
                return Ok(guard);
            }
        }
    }

    if platform::ipc::owner() != Some(pid) {
        return Err(format!(
            "мьютекс слушателя занят не pid {pid} — вытеснять силой не буду, чтобы не снять \
             победившую копию"
        ));
    }
    if asked {
        journal.line(&format!(
            "takeover: pid {pid} не вышел за {} мс — снимаю принудительно",
            STEP.as_millis() as u64 * POLITE_TRIES as u64
        ));
    } else {
        journal.line(&format!("takeover: pid {pid} глух к сигналам — снимаю принудительно"));
    }
    platform::process::terminate(pid)?;

    for _ in 0..FORCE_TRIES {
        thread::sleep(STEP);
        if let Ok(guard) = platform::instance::acquire(platform::instance::LISTENER) {
            journal.line(&format!("takeover: pid {pid} снят, имя свободно"));
            return Ok(guard);
        }
    }
    Err(format!("мьютекс слушателя так и не освободился (pid {pid})"))
}

/// Сколько жить сторожу паузы между проверками. Секунду: проверка живости процесса раз в секунду —
/// не нагрузка, а задержка, которую человек не заметит (окно закрыли, а перекодировка вернулась с
/// опозданием на шаг).
#[cfg(any(windows, target_os = "macos"))]
const WATCHDOG_STEP_MS: u64 = 1000;

/// Притупить перекодировку по просьбе окна настройки — или разбудить обратно.
///
/// Окно зовёт это само: при старте (мы открыты и в фокусе), при возврате фокуса и при уходе из
/// фокуса. Пока мы притуплены, движок ведёт себя как на паузе из трея — клавиши идут приложениям,
/// действие не запускается, — и в окно записи не прилетают наши же Ctrl+C/Ctrl+V/стрелки.
///
/// `pid` — отправитель сигнала: окно настройки либо [`MUTE_FOREVER`], если паузу попросил
/// `--signal pause` и больше следить не за кем. При `on = false` не важен.
#[cfg(any(windows, target_os = "macos"))]
fn set_muted(engine: &Arc<std::sync::Mutex<Engine>>, journal: &Arc<Journal>, on: bool, pid: u32) {
    let sticky = pid == MUTE_FOREVER;
    let mut guard = match engine.lock() {
        Ok(guard) => guard,
        Err(_) => return,
    };
    if guard.is_muted() == on {
        drop(guard);
        if on {
            // Уже пауза — но pid обязан обновиться. Старое окно могли убить, его сторож уснул на
            // WATCHDOG_STEP_MS, а новое окно уже прислало свой Pause. Выйти молча в этот момент
            // значит оставить сторожа следить за мёртвым pid: он решит, что окно скончалось, и
            // снимет паузу под живым окном записи. Дальше наши Ctrl+C/Ctrl+V прилетают в окно, и
            // человек видит «запись не работает».
            MUTED_PID.store(pid, Ordering::SeqCst);
            if !sticky {
                spawn_watchdog(engine, journal);
            }
        }
        return;
    }
    guard.set_muted(on);
    drop(guard);
    MUTED_PID.store(if on { pid } else { 0 }, Ordering::SeqCst);
    if on {
        if sticky {
            journal.line(
                "ipc: пауза по команде — перекодировка спит, пока не придёт resume или перезапуск",
            );
            // Сторож не нужен: проситель из CLI умирает сразу, и слежение за ним сняло бы паузу за
            // WATCHDOG_STEP_MS — ровно то, что делал `--signal pause` до сигнала `Mute`.
            return;
        }
        journal.line(&format!(
            "ipc: pid {pid} просит паузу — перекодировка замирает, клавиши идут \
             приложениям"
        ));
        spawn_watchdog(engine, journal);
    } else {
        journal.line("ipc: проситель паузы снял её сам — перекодировка снова работает");
    }
}

/// Следить, жив ли процесс, который просил паузу, и снять паузу самим, если его убили.
///
/// Без этой страховки `taskkill` окна настройки (или его вылет) оставил бы человека с программой,
/// которая «ничего не делает», — а по журналу это выглядит как сломанный хоткей. Нить одна на
/// процесс: фокус окно ловит и теряет десятки раз за сеанс, и заводить на каждый случай по потоку
/// незачем.
#[cfg(any(windows, target_os = "macos"))]
fn spawn_watchdog(engine: &Arc<std::sync::Mutex<Engine>>, journal: &Arc<Journal>) {
    let mut slot = match WATCHDOG.lock() {
        Ok(slot) => slot,
        Err(_) => return,
    };
    if slot.as_ref().is_some_and(|handle| !handle.is_finished()) {
        // Сторож уже крутится: он сам смотрит в MUTED_PID и успеет на новый pid.
        return;
    }
    let engine_watch = Arc::clone(engine);
    let journal_watch = Arc::clone(journal);
    let started = thread::Builder::new()
        .name("switch-pause-watch".into())
        .spawn(move || {
            loop {
                thread::sleep(Duration::from_millis(WATCHDOG_STEP_MS));
                // Pid читаем на каждом шаге: за время сна окно могли закрыть (MUTED_PID = 0) или
                // открыть другое окно с другим pid.
                let watched = MUTED_PID.load(Ordering::SeqCst);
                if watched == 0 {
                    break;
                }
                if watched == MUTE_FOREVER {
                    // Пауза из `--signal pause`: просителя нет по замыслу, и будить перекодировку
                    // «потому что pid мёртв» — значит снимать её тайком. Нить держим: за это время
                    // может открыться окно записи, и его pid придёт сюда же через `MUTED_PID`.
                    // Если бы тут был `break`, окно, пришедшее в тот же шаг опроса, застало бы
                    // уже уснувшего сторожа — и убитое окно оставило бы программу на паузе.
                    continue;
                }
                if platform::process::alive(watched) {
                    continue;
                }
                journal_watch.line(&format!(
                    "ipc: проситель паузы (pid {watched}) мёртв — снимаю паузу сам, Resume не \
                     придёт"
                ));
                set_muted(&engine_watch, &journal_watch, false, 0);
                break;
            }
        });
    match started {
        Ok(handle) => *slot = Some(handle),
        Err(err) => {
            // Без сторожа пауза держится ровно до Resume из окна. Честнее сказать это сразу,
            // чем потом объяснять «программа молчит».
            journal.line(&format!(
                "ipc: сторож паузы не поднялся ({err}) — если окно настройки умрёт, паузу придётся \
                 снимать вручную перезапуском"
            ));
        }
    }
}

/// Поднять приёмник сигналов работающему слушателю.
///
/// Сюда стучатся: `--signal` из скрипта, окно настройки (пауза на время записи) и второй экземпляр
/// программы, который хочет вытеснить этот. Режим записи комбинации после сохранения конфига
/// отправляет Reload именно сюда.
#[cfg(any(windows, target_os = "macos"))]
fn spawn_signals(journal: &Arc<Journal>, engine: &Arc<std::sync::Mutex<Engine>>) {
    let journal = Arc::clone(journal);
    // Отдельная ручка на журнал: поток приёмника сам пишет в неё, когда глохнет, — иначе его
    // смерть неотличима от «никто не стучал».
    let journal_ipc = Arc::clone(&journal);
    let engine_ipc = Arc::clone(engine);
    platform::ipc::spawn(
        move |signal, from| {
            journal.line(&format!("ipc: пришёл сигнал {signal:?} от pid {from}"));
            match signal {
                // Применяем перезапуском: точечно пересобирать пять мест состояния надёжнее
                // выглядит только пока этих мест пять, а не пятнадцать.
                platform::ipc::Signal::Reload => {
                    RESTART.store(true, Ordering::SeqCst);
                    journal.line("ipc: выхожу, новый экземпляр перечитает конфиг");
                    // Тот же путь, что у пункта меню «Выход»: поток хука получает WM_QUIT, а на
                    // macOS — стоп ранлупа; backend.listen() возвращается, и run() отпускает замок
                    // экземпляра.
                    platform::stop_listen();
                }
                // Нас вытесняет новая копия программы: выходим без перезапуска — ребёнок уже на
                // подходе, и второй `restart_self` устроил бы гонку за мьютекс вместо очереди.
                platform::ipc::Signal::Takeover => {
                    journal.line("ipc: вытеснение — выхожу, слушать остаётся новый экземпляр");
                    platform::stop_listen();
                }
                // Окно настройки в фокусе — притупляемся. Pid 0 означает, что стукнула чужая
                // программа (на Windows резолвит любое окно с этим именем сообщения, на macOS —
                // любой процесс того же пользователя), а без живого pid не за кем следить: такую
                // паузу не снимет ни Resume, ни сторож.
                platform::ipc::Signal::Pause => {
                    if from == 0 {
                        journal.line("ipc: pause без pid — чужой сигнал, паузу не ставим");
                    } else {
                        set_muted(&engine_ipc, &journal, true, from);
                    }
                }
                // Команда человека: притупиться без привязки к жизни просителя. Pid здесь не нужен
                // — следить не за кем, паузу снимает только `resume` или перезапуск.
                platform::ipc::Signal::Mute => set_muted(&engine_ipc, &journal, true, MUTE_FOREVER),
                platform::ipc::Signal::Resume => set_muted(&engine_ipc, &journal, false, 0),
            }
        },
        journal_ipc,
    );
}

/// Расшифровать имя сигнала из командной строки и послать его слушателю.
///
/// Ошибку возвращаем текстом: режим `--signal` вызывается из скрипта, и человеку нужно видеть,
/// почему конфиг не применился — слушатель не запущен, имя не угадано, окно не нашлось.
#[cfg(any(windows, target_os = "macos"))]
fn send_signal(name: &str) -> Result<String, String> {
    let signal = match name.to_ascii_lowercase().as_str() {
        "reload" => platform::ipc::Signal::Reload,
        "takeover" => platform::ipc::Signal::Takeover,
        // Человек говорит «pause», а окно настройки говорит `Pause` и ждёт, что за его жизнью
        // проследят. Поэтому CLI-пауза — это `Mute`: у команды проситель умирает сразу.
        "pause" | "mute" => platform::ipc::Signal::Mute,
        "resume" => platform::ipc::Signal::Resume,
        other => {
            return Err(format!(
                "--signal: ждали reload, takeover, pause (mute) или resume, получено {other:?}"
            ));
        }
    };
    platform::ipc::post(signal)
        .map(|listener| format!("сигнал {name} отправлен слушателю (pid {listener})"))
}

#[cfg(not(any(windows, target_os = "macos")))]
fn send_signal(name: &str) -> Result<String, String> {
    let _ = name;
    Err("сигналы работающему слушателю пока умеют отправлять только Windows и macOS".into())
}

/// Поднять окно настройки и выйти, не начиная слушать.
///
/// Аргументы те же, что передаёт трей на Windows: путь конфига, чтобы окно правило ровно тот файл,
/// который читает этот слушатель, а не соседний по умолчанию. Само окно бережёт замок `SETTINGS`,
/// поэтому повторный `--settings` не создаёт второе окно. Слушатель не обязан быть запущен: после
/// сохранения окно пошлёт сигнал, а если слушателя нет — честно об этом скажет.
fn open_settings(opts: &Options) -> ExitCode {
    let path = config::locate(opts.config.as_deref());
    let own = match std::env::current_exe() {
        Ok(own) => own,
        Err(err) => {
            eprintln!("switch: свой путь не определить: {err}");
            return ExitCode::FAILURE;
        }
    };
    let Some(dir) = own.parent() else {
        eprintln!("switch: у своего пути нет папки: {}", own.display());
        return ExitCode::FAILURE;
    };
    let ui = dir.join(UI_EXE);
    if !ui.exists() {
        eprintln!(
            "switch: окно настройки не найдено: {} — его кладут в ту же папку, что и слушателя",
            ui.display()
        );
        return ExitCode::FAILURE;
    }
    let mut child = match std::process::Command::new(&ui).arg("--config").arg(&path).spawn() {
        Ok(child) => child,
        Err(err) => {
            eprintln!("switch: окно не поднялось: {err}");
            return ExitCode::FAILURE;
        }
    };
    // Ребёнок может выйти через миллисекунду: замок окна занят живым экземпляром, и второй
    // процесс отказывается, не показавшись. Сказать в этот момент «поднято» — соврать, поэтому
    // смотрим на исход ребёнка, а не только на удачный spawn.
    let deadline = Instant::now() + Duration::from_millis(SETTINGS_LOOKBACK_MS);
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let (msg, ok) = settings_outcome(status.code());
                if ok {
                    println!("{msg}, конфиг {}", path.display());
                    return ExitCode::SUCCESS;
                }
                eprintln!("{msg}");
                return ExitCode::FAILURE;
            }
            Ok(None) => {
                if Instant::now() >= deadline {
                    println!(
                        "окно настройки поднято (pid {}), конфиг {}",
                        child.id(),
                        path.display()
                    );
                    return ExitCode::SUCCESS;
                }
            }
            Err(err) => {
                eprintln!("switch: состояние окна не проверить: {err}");
                return ExitCode::FAILURE;
            }
        }
        thread::sleep(Duration::from_millis(50));
    }
}

/// Окно настройки отвечает этим кодом, когда отказывается быть вторым экземпляром. Совпадает с
/// `SETTINGS_ALREADY_OPEN` в `crates/ui/src/main.rs`: там этот код ставят, здесь читают.
const SETTINGS_ALREADY_OPEN: i32 = 3;
/// Сколько секунд ждём ребёнка: отказ приходит через миллисекунду после старта, а стартует он
/// дольше, поэтому «жив по прошествии» значит «окно открылось».
const SETTINGS_LOOKBACK_MS: u64 = 1_500;

/// Что ответить по коду завершения окна: текст и считать ли это успехом.
fn settings_outcome(code: Option<i32>) -> (String, bool) {
    match code {
        Some(SETTINGS_ALREADY_OPEN) => (
            "окно настройки уже открыто — новое не поднимали".to_string(),
            true,
        ),
        other => (
            format!(
                "switch: окно настройки вышло сразу (код {other:?}) — детали в switch-ui.log рядом с config.json"
            ),
            false,
        ),
    }
}

/// Сказать работающему слушателю, что конфиг перезаписан, и вернуть человеку, что из этого вышло.
///
/// Текст, а не `Result`: запись в файл уже состоялась, и отсутствие слушателя её не отменяет —
/// человек просто узнаёт, что применять придётся запуском.
#[cfg(any(windows, target_os = "macos"))]
fn notify_reload(journal: &Journal) -> String {
    match platform::ipc::post(platform::ipc::Signal::Reload) {
        Ok(listener) => {
            journal.line(&format!(
                "config: reload отправлен слушателю (pid {listener}) — он выйдет и поднимется заново"
            ));
            "применено: работающий слушатель перезапускается и перечитает конфиг".to_string()
        }
        Err(err) => {
            journal.line(&format!("config: reload не прошёл — {err}"));
            format!("на лету не применилось: {err}")
        }
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
fn notify_reload(journal: &Journal) -> String {
    journal.line("config: сигналы работающему слушателю поддерживают только Windows и macOS");
    "на лету не применилось: перезапустите switch вручную".to_string()
}

/// Ждать права «Расширенные возможности», пока оно не появится.
///
/// Без ожидания автозапуск на macOS бесполезен: при отсутствии права `listen` возвращает ошибку,
/// `run()` выходит, а launchd с `KeepAlive = false` (самоперезапуск слушателя идёт через
/// [`restart_self`], и живой надзиратель устроил бы гонку за замок экземпляра) больше ничего не
/// поднимает. Человек ставит галку в Настройках — а слушать уже некому, нужен второй запуск.
/// Здесь вместо второго запуска тихое ожидание: опрос раз в секунду, строка в журнал — всё реже.
///
/// Запрос (`request`) зовётся один раз на входе: без него приложение не появляется в списке
/// «Расширенных возможностей», а повторные запросы система молча пропускает.
///
/// Возвращает `true`, если ждать пришлось. Конфиг-то прочитан до ожидания, и пока человек шёл до
/// переключателя, его могли поправить — такой слушатель обязан перечитать правила, а не стартовать с
/// вчерашними.
#[cfg(target_os = "macos")]
fn wait_for_keyboard_access(journal: &Arc<Journal>) -> bool {
    const TICK: Duration = Duration::from_millis(1000);
    const NOTE_FIRST: Duration = Duration::from_secs(30);
    const NOTE_STEP: Duration = Duration::from_secs(300);
    if platform::permissions::request() {
        journal.line("permissions: право оказалось выданным — подписываюсь на клавиатуру");
        return false;
    }
    let started = Instant::now();
    let mut next_note = NOTE_FIRST;
    loop {
        thread::sleep(TICK);
        if platform::permissions::trusted() {
            journal.line(&format!(
                "permissions: право выдано через {} с — подписываюсь на клавиатуру",
                started.elapsed().as_secs()
            ));
            return true;
        }
        if started.elapsed() >= next_note {
            journal.line(&format!(
                "permissions: жду права ({} с) — Настройки → Конфиденциальность и защита → \
                 Расширенные возможности; без него тап не создаётся",
                started.elapsed().as_secs()
            ));
            next_note += NOTE_STEP;
        }
    }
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
    // Куда и сколько пишем — отдельная строка: по ней видно и выключенный файл, и уменьшенный
    // человеком потолок, когда журнал «вдруг» стал короче.
    journal.line(&format!(
        "journal: {}",
        if journal.path().as_os_str().is_empty() {
            "файл выключен (log_file пуст) — строки только в консоли".to_string()
        } else if loaded.config.log_max_bytes == 0 {
            format!("{} без ограничения размера", journal.path().display())
        } else {
            format!(
                "{} потолок {} Б, переполненный переезжает в {}.1",
                journal.path().display(),
                loaded.config.log_max_bytes,
                journal.path().display()
            )
        }
    ));
    if journal.file_failed() {
        eprintln!("switch: журнал пишется только в консоль (файл недоступен)");
    }

    // Режим записи комбинации — самостоятельная ветка: правила могут быть пустыми или битыми,
    // именно поэтому мы сюда пришли, а слушать клавиатуру «в бою» ещё не обязаны.
    if let Some(kind) = opts.record {
        let outcome = record_and_save(loaded, journal, kind);
        // Клавиши аккорда, пока окно записи было в фокусе, осели во входном буфере консоли, и
        // `pause` в конце команды трея дочитал бы их мгновенно — человек не увидел бы итог.
        #[cfg(windows)]
        switch_win::console::flush_input();
        return outcome;
    }

    // --spy-keys: только показываем, что дошло до приложений. Правила не нужны — наблюдателю
    // всё равно, какая комбинация считается горячей; важна сама последовательность событий.
    if opts.spy {
        return spy_keys(journal, opts);
    }

    // --send только отправляет комбинацию: её должен поймать другой запущенный switch.
    // Правила и действия для этого не нужны — иначе проверить клавишу нельзя, пока в конфиге
    // опечатка (её как раз и хотят найти этим запуском).
    if opts.selftest.is_none()
        && let Some(spec_raw) = &opts.send
    {
        let spec = Spec::parse(spec_raw).map_err(|e| e.to_string())?;
        return start_injector(Arc::clone(journal), spec, opts, false)
            .join()
            .map_err(|_| "отправка прервана".into());
    }

    // Один «боевой» слушатель на систему. Хуки вызываются в обратном порядку установки, поэтому
    // второй процесс с consume=да скрыл бы комбинацию от первого: пользователь видел бы молчание
    // там, где программа исправно слушает. Выше специально пропущены режимы, которые рассчитаны
    // на соседство: --set-hotkey, --spy-keys и --send.
    //
    // Занятое имя — не повод выходить: человек обновил программу и запустил новый exe, а в лотке
    // осталась иконка процесса со старыми правилами. Новый экземпляр вытесняет прежний.
    //
    // Переменная с подчёркиванием в начале — не «мусор»: Guard должен жить до конца run(), а
    // освободить имя раньше времени значит разрешить ещё один запуск.
    #[cfg(any(windows, target_os = "macos"))]
    let _single_instance = acquire_listener(journal)?;
    #[cfg(windows)]
    journal.line("instance: слушатель единственный (мьютекс занят)");
    // На macOS свободный flock — это не только «никто не запустился», но и «прежний процесс не
    // завис с открытым замком»: владельцем считается pid, записанный в файл.
    #[cfg(target_os = "macos")]
    journal.line("instance: слушатель единственный (замок файла занят)");

    let mut rules = loaded.config.rules().map_err(|e| e.to_string())?;
    if rules.is_empty() {
        return Err("нет ни одного правила: задайте hotkey или double_hotkey в конфиге".into());
    }
    // --consume не трогая конфиг, прячем комбинацию от приложений: так проверяют перехват, не
    // меняя постоянные настройки, и откатывают проверку простым перезапуском без ключа.
    if opts.consume && rules.iter().any(|rule| !rule.consume) {
        journal.line("consume: включён ключом --consume, конфиг не меняем");
        for rule in &mut rules {
            rule.consume = true;
        }
    }
    for rule in &rules {
        journal.line(&format!(
            "rule {}: {} count={}{} consume={}",
            rule.kind.as_str(),
            rule.spec,
            rule.press_count,
            if rule.press_count == 2 {
                format!(" window={}ms", rule.window_ms)
            } else {
                String::new()
            },
            // Одиночное правило решает на отпускании, когда клавиши уже ушли приложениям, —
            // спрятать их задним числом нельзя. Печатать «да» в этом случае значило бы обещать то,
            // чего движок не делает.
            match (rule.consume, rule.press_count) {
                (false, _) => "нет",
                (true, 1) => "нет (решение на отпускании)",
                (true, _) => "да",
            }
        ));
    }

    // Право «Расширенные возможности» (Input Monitoring) — единственная причина, по которой тап
    // молчит при полностью исправном конфиге: событие не приходит, и выглядит это как сломанный
    // хоткей. Спрашиваем до подписки и пишем ответ в журнал.
    #[cfg(target_os = "macos")]
    {
        let trusted = platform::permissions::trusted();
        journal.line(&format!(
            "permissions: доступ к клавиатуре {}",
            if trusted {
                "выдан"
            } else {
                "НЕ выдан — включите switch в System Settings → Privacy & Security → Input Monitoring"
            }
        ));
        if !trusted {
            eprintln!(
                "switch: нажатия не дойдут, пока не выдадите программе Input Monitoring (см. \
                 журнал)"
            );
            // `--selftest` обязан вернуться сразу: его зовут из скриптов, и висящий там слушатель
            // выглядел бы как зависевшая проверка.
            if opts.selftest.is_none() && wait_for_keyboard_access(journal) {
                // Конфиг читался до ожидания, и пока человек ставил галку, его могли поправить.
                // Перечитываем тем же путём, что и `--signal reload`: новый процесс, те же
                // аргументы командной строки, правила с диска.
                journal.line("permissions: перечитываю конфиг новым экземпляром");
                RESTART.store(true, Ordering::SeqCst);
                return Ok(());
            }
        }
    }

    // Вторая причина молчания тапа на macOS: безопасный ввод. Пока экран заблокирован, система
    // оставляет тапу только модификаторы, и право при этом выданное — без этой строки журнал
    // выглядел бы как исправно слушающая программа.
    #[cfg(target_os = "macos")]
    journal.line(&platform::secure::journal_line());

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

    // --selftest слушает и тут же отправляет комбинацию себе: без правил и действий смысл теряется.
    // Свои нажатия при этом синтетические, а `ignore_injected` по умолчанию их отбрасывает —
    // самопроверка молчала бы и выглядела как сломанный хоткей. Значит, в этом режиме её отключаем.
    let ignore_injected = if opts.selftest.is_some() && loaded.config.ignore_injected {
        journal.line(
            "selftest: ignore_injected временно выключен, иначе свои SendInput-события не видны",
        );
        false
    } else {
        loaded.config.ignore_injected
    };
    if let Some(spec_raw) = &opts.selftest {
        // Пустая строка означает «проверить то, что уже записано в конфиге»: оболочке вроде
        // switch.bat не нужно разбирать JSON, чтобы отправить родную комбинацию.
        let spec = if spec_raw.trim().is_empty() {
            rules
                .iter()
                .find(|rule| rule.kind == RuleKind::Hotkey)
                .or_else(|| rules.first())
                .map(|rule| rule.spec.clone())
                .ok_or("в конфиге нет ни одного правила для самопроверки")?
        } else {
            Spec::parse(spec_raw).map_err(|e| e.to_string())?
        };
        start_injector(Arc::clone(journal), spec, opts, true);
    }

    let (tx, rx) = mpsc::channel::<Task>();
    // Порог долгого нажатия Caps передаём движку отдельно от правил: `None` означает «галочка
    // выключена», и тогда движок не помнит нажатия Caps вообще (см. `Engine::with_caps`). Ноль в
    // конфиге уже заменён стандартным значением в `Config::caps_switch`.
    let engine = Arc::new(std::sync::Mutex::new(Engine::with_caps(
        rules,
        ignore_injected,
        loaded.config.caps_switch(),
    )));
    // Нас поднял предыдущий экземпляр, а окно настройки всё ещё открыто и в фокусе: рождаемся уже
    // притупленными. Иначе в первую секунду жизни новый слушатель успел бы вцепиться в комбинацию,
    // которую человек набирает в окне.
    #[cfg(any(windows, target_os = "macos"))]
    if let Some(pid) = opts.pause {
        if pid == MUTE_FOREVER || platform::process::alive(pid) {
            set_muted(&engine, journal, true, pid);
        } else {
            journal.line(&format!(
                "start: проситель паузы (pid {pid}) уже мёртв — паузу не наследую"
            ));
        }
    }
    // Трей ставим после движка, но до хука: иконка — единственный способ выключить перехват и
    // остановить программу, когда она запущена двойным кликом и окна у неё нет.
    //
    // Ручку потока не сохраняем и не «джойним»: завершение нужно только по пункту меню «Выход»,
    // и оно идёт через stop_listen(), который шлёт WM_QUIT именно нити хука (см. `hook::quit`).
    //
    // В --selftest иконки не будет: этот режим живёт секунду и завершается сам, а иконка,
    // мелькнувшая и пропавшая, выглядит как сбой трея.
    #[cfg(windows)]
    if opts.selftest.is_none() {
        tray::spawn(
            Arc::clone(journal),
            Arc::clone(&engine),
            loaded.path.clone(),
        );
        spawn_signals(journal, &engine);
    }
    // Приёмник сигналов поднимается ДО трея: на macOS иконка забирает главный поток и не отдаёт его,
    // пока процесс жив (см. `tray_macos::run` ниже), поэтому без запущенного приёмника `--signal
    // reload` и просьба окна настройки притупить перехват просто некому было бы приходить.
    #[cfg(target_os = "macos")]
    if opts.selftest.is_none() {
        spawn_signals(journal, &engine);
    }
    // Снятие приёмника привязано к этому месту объявлением, а не вызовом: локальные переменные
    // вычитаются в обратном порядке, значит `SignalsGuard` умрёт раньше `_single_instance`, и сокет
    // уйдёт, пока имя слушателя ещё занято. Без этого вытеснение оставляет новый экземпляр живым и
    // глухим — замер 2026-12-07 на мини, `/tmp/takeover-test.sh`.
    #[cfg(target_os = "macos")]
    let _signals_order = SignalsGuard;
    // Ручка на движок для рабочего потока: по окончании перекодировки он сбрасывает состояние
    // нажатий — на время прохода движок не получал событий и отпускания хоткея не видел. Клонируем
    // до `handler`, потому что дальше `engine` уходит в замыкание хука.
    let engine_worker = Arc::clone(&engine);
    // Ручка на движок для трея: дальше `engine` уходит в замыкание обработчика клавиш, а иконке нужно
    // своё чтение и запись состояния. На Windows это не требуется — её трей поднимается до `handler`.
    #[cfg(target_os = "macos")]
    let engine_tray = Arc::clone(&engine);
    // Обработчик вызывается из потока хука, поэтому движок и отправка событий в рабочий поток
    // спрятаны за `Arc<Mutex<..>>`. Возвращаемое `Control` говорит хуку, что делать с нажатием.
    let handler: EventHandler = Arc::new(std::sync::Mutex::new(move |ev: KeyEvent| -> Control {
        // Пока перекодировка в работе, ведём себя так, будто нас нет: нажатия уходят в окно как
        // есть, движок их не видит. Вмешательство человека в собственный текст — его дело.
        if DELIVERING.load(Ordering::SeqCst) {
            return Control::Pass;
        }
        let mut guard = match engine.lock() {
            Ok(guard) => guard,
            // Если замок «отравлен» паникой другого потока, правильнее пустить клавишу дальше,
            // чем навсегда перекрыть пользователю ввод.
            Err(_) => return Control::Pass,
        };
        let out = guard.on_key(ev);
        // Освобождаем замок до запуска действия: `deliver` работает в своём потоке и тоже
        // пишет в журнал.
        drop(guard);
        // Долгое нажатие Caps: движок спрятал нажатие, поэтому Windows toggle не включила, и включать
        // его должен рабочий поток. Отдельно от `fires`, потому что ниже есть досрочный `return`
        // (гейт консоли), а у этого хода с гейтом ничего не связано: Caps в консоли не убивает
        // процесс, в отличие от нашего синтетического Ctrl+C.
        if out.caps == Some(switch_core::engine::CapsPress::Hold) {
            let _ = tx.send(Task::LatchCaps);
        }
        for fire in out.fires {
            if fire.kind == RuleKind::CapsLayout {
                // Переключение по Caps идёт мимо гейта консоли: гейт поставлен из-за нашего
                // синтетического Ctrl+C, который в консоли убивает процесс, а раскладку менять
                // нечем — клавиши в окно мы при этом не несём.
                let _ = tx.send(Task::Caps(fire));
                continue;
            }
            // Гейт шага 0. Срабатывание случилось, но фокус может быть у консоли, где Ctrl+C
            // убивает процесс вместо копирования. Тогда ведём себя так, будто нас не было:
            // клавиши не прячем и действие не запускаем.
            //
            // Из потока хука здесь только чтение окна (три вызова Win32): запись в журнал и
            // печать в консоль уезжают в рабочий поток вместе с причиной.
            #[cfg(windows)]
            let reason = switch_win::focus::current().and_then(|f| {
                switch_win::focus::blocked_reason(&f)
                    .map(|reason| format!("{reason} · pid {} · процесс {}", f.pid, f.process))
            });
            // Гейта консоли на macOS нет по классу окна (его там нет), зато есть приложение на
            // переднем плане: в терминале `Cmd+V` вставит текст в командную строку, и следующий
            // `Enter` запустит её. Стоп-лист и замер цены вызова — `crates/mac/src/focus.rs`.
            #[cfg(target_os = "macos")]
            let reason = platform::focus::current().and_then(|f| {
                platform::focus::blocked_reason(&f)
                    .map(|reason| format!("{reason} · pid {} · {}", f.process, f.title))
            });
            #[cfg(not(any(windows, target_os = "macos")))]
            let reason: Option<String> = None;
            match reason {
                Some(reason) => {
                    let _ = tx.send(Task::Skipped(reason));
                    // Прятать клавиши спрятанного срабатывания нельзя: приложения обязаны увидеть
                    // комбинацию целиком, иначе останутся с незакрытым модификатором.
                    return Control::Pass;
                }
                None => {
                    // Флаг поднят до постановки задачи: пока перекодирование в работе, новое не
                    // встаёт в очередь за ним — человек уже набрал дальше, и дописывать текст позже
                    // смысла нет. Сюда доходит только гонка внутри одного события, когда сработали
                    // оба правила сразу: кто выиграл swap — тот и отправляет задачу, проигравший
                    // передаёт в рабочий поток причину, чтобы в журнале была строка, а не молчание.
                    if DELIVERING.swap(true, Ordering::SeqCst) {
                        let _ = tx.send(Task::Busy);
                    } else if tx.send(Task::Deliver(fire)).is_err() {
                        // Рабочего потока больше нет — флаг держать не за кому.
                        DELIVERING.store(false, Ordering::SeqCst);
                    }
                }
            }
        }
        if out.consume {
            // Конфиг просит спрятать срабатывание: приложения его не увидят.
            Control::Consume
        } else {
            Control::Pass
        }
    }));

    // Способы управления зависят от платформы. Бандл macOS из LaunchAgent консоли не держит: строка
    // про Ctrl+C отправила бы человека искать то, чего в этом запуске не существует.
    #[cfg(target_os = "windows")]
    let controls = "в трее: левый клик — пауза/включить, правый — меню: одиночный хоткей, двойной \
                    хоткей, три галочки, Выход; в консоли ещё и Ctrl+C";
    #[cfg(target_os = "macos")]
    let controls = "в строке состояния: левый клик — пауза/включить, правый — меню: одиночный хоткей, \
                    двойной хоткей, три галочки, Выход; в консоли ещё и Ctrl+C";
    // Для Linux смысл прежний («иконки нет»): ветка просто перестала накрывать macOS, иначе две
    // строки объявили бы `controls` дважды.
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    let controls = "управление: правка конфига и `--signal reload|takeover`, журнал — switch.log; \
                    иконки в лотке ещё нет";
    journal.line(&format!("listen: ожидание клавиш ({controls})"));
    let worker_journal = Arc::clone(journal);
    let worker_actions = Arc::clone(&actions);
    // Длительность «удержания» синтетических Ctrl+C/Ctrl+V берём из того же ключа --hold-ms,
    // что и у --send: пользователь уже умеет подстраивать её под медленные приложения.
    let worker_hold = opts.hold_ms;
    let worker_settle = opts.settle_ms;
    // Галочка трея «Менять раскладку при перекодировке». Значение берём один раз при старте:
    // перечитывание конфига у нас делается перезапуском процесса (см. `Signal::Reload`), поэтому
    // рабочий поток не может разойтись с движком.
    let worker_switch_layout = loaded.config.recode_switches_layout;
    // Галочка трея «Умная замена» — по той же причине читается один раз при старте.
    let worker_smart = loaded.config.smart_replace;
    let worker = thread::spawn(move || {
        while let Ok(task) = rx.recv() {
            match task {
                Task::Deliver(fire) => {
                    // Страховка снимает флаг даже если `deliver` panicked: без неё одна паника
                    // оставила бы программу глухой к хоткеям до перезапуска — флаг уже никогда не
                    // сбросился бы.
                    let _guard = DeliverGuard;
                    deliver(
                        &worker_journal,
                        &worker_actions,
                        fire,
                        worker_hold,
                        worker_settle,
                        worker_switch_layout,
                        worker_smart,
                    );
                    // Сбрасываем ДО выхода из блока страховки: иначе между «флаг снят» и «состояние
                    // забыто» новое нажатие успело бы вооружиться на половинке старой комбинации.
                    if let Ok(mut e) = engine_worker.lock() {
                        e.reset();
                    }
                }
                Task::Busy => worker_journal
                    .line("пропуск: предыдущее срабатывание ещё выполняется — новое не ждём"),
                Task::Caps(fire) => deliver_caps(&worker_journal, fire),
                Task::LatchCaps => deliver_latch(&worker_journal),
                Task::Skipped(reason) => {
                    worker_journal.line(&format!("gate: пропуск срабатывания — {reason}"));
                    println!("пропуск: {reason} — действие не запускаем, клавиши ушли в окно");
                }
            }
        }
    });
    // Слушатель уходит на именованную нить: на macOS главная нужна трею — AppKit принимает события
    // строки состояния только на главной (`platform::app::run`, шаг 6.2), и отдать ей блокирующий
    // `listen` нельзя. На Windows состав нитей этим не меняется: цикл сообщений хука просто
    // перестаёт быть циклом главной нити, а трей, приёмник сигналов и рабочий поток уже жили на своих.
    let tap = thread::Builder::new()
        .name("tap".to_string())
        .spawn(move || {
            let out = backend.listen(handler);
            // Тап умер — по `stop_listen()`, по отказу прав или по панике внутри. На macOS об этом
            // обязан узнать главный поток: цикл AppKit держал бы процесс живым с мёртвым
            // перехватом, и сигнал Reload выглядел бы как зависание программы.
            #[cfg(target_os = "macos")]
            platform::app::request_stop();
            out
        })
        .map_err(|e| format!("не поднял нить слушателя: {e}"))?;
    // Трей забирает главный поток и держит его до тех пор, пока не попросят выйти — по пункту «Выход»
    // или по смерти тапа (см. `request_stop` выше). Отказ трея перехват не отменяет: без иконки
    // программа остаётся управляемой конфигом и `--signal`, поэтому просто ждём тап, как на Windows.
    #[cfg(target_os = "macos")]
    if opts.selftest.is_none() {
        match tray_macos::run(Arc::clone(journal), Arc::clone(&engine_tray), loaded.path.clone()) {
            // Иконка снята штатно. Тап мог и пережить её (человек вышел из меню, а не из программы),
            // поэтому останавливаем явно: `stop_listen` по уже мёртвому циклу сообщений безвреден.
            Ok(()) => platform::stop_listen(),
            Err(err) => journal.line(&format!(
                "tray error: {err} — перехват живёт без иконки, ждём его завершения"
            )),
        }
    }
    let result = match tap.join() {
        Ok(result) => result,
        // Паника внутри `listen` — не штатный выход: без этой строки журнал обрывался бы посреди
        // цикла, и причина молчания клавиш оставалась бы необъяснённой.
        Err(_) => Err(BackendError::Listen(
            "нить слушателя завершилась паникой".to_string(),
        )),
    };
    let _ = worker.join();
    result.map_err(|e| e.to_string())
}

/// Что рабочий поток должен сделать со срабатыванием: перекодировать, переключить раскладку по
/// Caps, включить Caps Lock после долгого нажатия или объяснить отказ.
///
/// Причина уезжает из потока хука вместе с задачей намеренно: журнал пишет в файл и зеркалит в
/// консоль, а низкоуровневый хук обязан возвращаться быстро, иначе Windows снимает его по таймауту.
enum Task {
    Deliver(Fire),
    /// Срабатывание пришлось на время, пока предыдущее ещё исполняется: задачу не ставим, а
    /// причину в журнал отдаём.
    Busy,
    /// Короткий тап по Caps Lock: переключить раскладку системной комбинацией.
    Caps(Fire),
    /// Долгое нажатие Caps Lock: включить toggle самим. Хук спрятал нажатие, поэтому система его не
    /// перевернула, и без нас Caps Lock так и останется выключенным.
    LatchCaps,
    Skipped(String),
}

/// Возвращает [`DELIVERING`] в «не работает» при выходе из блока перекодирования — по любой
/// причине, включая панику.
struct DeliverGuard;

impl Drop for DeliverGuard {
    fn drop(&mut self) {
        DELIVERING.store(false, Ordering::SeqCst);
    }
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
    /// Заглушка, которая отвечает за этот вид правила. `None` — внешнего действия нет вовсе.
    fn for_kind(&self, kind: RuleKind) -> Option<&Prepared> {
        match kind {
            RuleKind::Hotkey => Some(&self.hotkey),
            RuleKind::DoubleHotkey => Some(&self.double),
            // У переключения по Caps внешнего действия нет: человек просил сменить язык, а не
            // запускать программу. Такой ход существует, чтобы новый вид правила не унаследовал
            // молча заглушку от одиночного хоткея.
            RuleKind::CapsLayout => None,
        }
    }
}

fn deliver(
    journal: &Journal,
    actions: &Actions,
    fire: Fire,
    hold_ms: u64,
    settle_ms: u64,
    switch_layout_after: bool,
    smart: bool,
) {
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
    // Отдельная строка в консоль — ответ на вопрос «это наши руки или Punto?». Её видно в окне
    // слушателя в момент нажатия, и она не тонет в служебных строках журнала.
    println!(
        "это мы, сработали штатно: правило {}, клавиши {}",
        fire.kind.as_str(),
        keys
    );

    // Шаг 1.1–1.5 утверждённой схемы: снимок буфера → Ctrl+C → сравнение → перекодировка →
    // Ctrl+V → возврат снимка. Гейт консоли отработал раньше, в потоке хука, поэтому сюда доходит
    // только фокус у обычного приложения. Действие по срабатыванию (по умолчанию — заглушка из
    // `crates/stub`) запускаем после: перекодировка — основное, действие осталось как проверка
    // этапа 1.
    wait_hotkey_release(&fire.keys, journal);
    // Фолбэк последнего слова разрешён обоим правилам. Раньше он был только у `hotkey`, и двойное
    // нажатие работало лишь по уже выделенному тексту; по замеру `app/switch.log` от 2026-12-06 все
    // пять срабатываний `double_hotkey` оборвались на «выделения нет», тогда как одиночное в ту же
    // минуту перекодировало слово. Для человека это выглядело как «двойное нажатие не работает»,
    // тем более что второе нажатие ещё и спрятано (`consume`). Теперь оба способа значат одно:
    // перекодировать выделение, а без него — последнее набранное слово.
    match run_recode(journal, hold_ms, settle_ms, true, smart) {
        Ok(outcome) => {
            journal.line(&format!("recode: {outcome}"));
            println!("перекодировка: {outcome}");
            // Галочка трея «Менять раскладку при перекодировке». Текст мы поменяли, а состояние
            // клавиатуры — нет: следующее слово человек набрал бы в прежнем языке, и Punto-подобное
            // поведение без этой строки выглядело бы половиной работы. Меняем ровно после успеха:
            // при «выделения нет» или отказе буфера раскладку менять не под что.
            if switch_layout_after && matches!(outcome, RecodeOutcome::Done { .. }) {
                switch_recode_layout(journal);
            }
        }
        Err(err) => {
            journal.line(&format!("recode error: {err}"));
            println!("перекодировка не удалась: {err}");
        }
    }

    if let Some(prepared) = actions.for_kind(fire.kind) {
        match action::run(&prepared.action, &fire, &prepared.resolved) {
            Ok(status) => journal.line(&format!(
                "action: {} -> {status}",
                prepared.resolved.program.display()
            )),
            Err(err) => journal.line(&format!("action error: {err}")),
        }
    }
}

/// Короткий тап по Caps Lock: переключить раскладку системной комбинацией.
///
/// Ни перекодировки, ни внешнего действия здесь нет принципиально: человек просил сменить язык, а
/// не трогать выделение. Поэтому срабатывание идёт отдельной задачей, а не через [`deliver`].
fn deliver_caps(journal: &Journal, fire: Fire) {
    journal.line(&format!(
        "fired: rule={} spec={}",
        fire.kind.as_str(),
        fire.spec
    ));
    #[cfg(windows)]
    let note = switch_win::layout::switch_by_caps_tap();
    // На macOS тот же шаг — выбор источника ввода через TIS, а не нажатие комбинации: см. модуль
    // `switch_mac::layout`.
    #[cfg(target_os = "macos")]
    let note = platform::layout::switch_by_caps_tap();
    #[cfg(not(any(windows, target_os = "macos")))]
    let note = String::from("на этой платформе переключение по Caps ещё не подключено");
    journal.line(&format!("caps: {note}"));
    println!("раскладка по Caps: {note}");
}

/// Долгое нажатие Caps: включить Caps Lock синтетическим тапом.
///
/// Тап нужен именно от нас, потому что нажатие человек реально делал, но хук его спрятал — иначе
/// гашение включившегося регистра превращалось бы в гонку с устаревшим чтением состояния (см.
/// `switch_win::layout::latch_caps`).
fn deliver_latch(journal: &Journal) {
    #[cfg(windows)]
    let note = switch_win::layout::latch_caps();
    // На macOS регистр включается прямым вызовом HID, а не тапом: тапом система считает это
    // переключением раскладки (см. `switch_mac::layout::latch_caps`).
    #[cfg(target_os = "macos")]
    let note = platform::layout::latch_caps();
    #[cfg(not(any(windows, target_os = "macos")))]
    let note = String::from("на этой платформе включение Caps Lock ещё не подключено");
    journal.line(&format!("caps: {note}"));
    println!("Caps Lock: {note}");
}

/// Сменить раскладку после удачной перекодировки: на Windows — тем переключателем, который настроен
/// в системе (см. модуль `switch_win::layout`), на macOS — выбором следующего источника ввода (см.
/// `switch_mac::layout`).
fn switch_recode_layout(journal: &Journal) {
    #[cfg(windows)]
    let note = switch_win::layout::switch_layout();
    #[cfg(target_os = "macos")]
    let note = platform::layout::switch_layout();
    #[cfg(not(any(windows, target_os = "macos")))]
    let note = String::from("на этой платформе переключение раскладки ещё не подключено");
    journal.line(&format!("layout: {note}"));
}

/// Страховка чистых рук перед синтетическим Ctrl+C: дождаться отпускания клавиш срабатывания и
/// отпустить их самим, если человек всё ещё держит.
///
/// Для одиночного правила ожидание почти всегда проходит мгновенно: оно срабатывает ровно в
/// момент, когда зажатых клавиш не осталось. Окно остаётся для двойного правила (там замыкание —
/// на втором нажатии, клавиши ещё в руках) и для клавиш, нажатых между срабатыванием и первыми
/// инъекциями.
///
/// Без этого шага приложения видят не `Ctrl+C`, а `Ctrl+Shift+C` (меню) — копирования не происходит,
/// и в журнале остаётся «выделения нет». Проверено по `target/release/switch.log` от 2026-12-05: из
/// пяти срабатываний со строкой «по таймауту ещё удержаны: LShift» удачных ноль, среди тех, где
/// клавиши отпустили вовремя, — шесть из семи.
///
/// Таймаут конечный (1.5 с), иначе перекодировка висела бы столько, сколько человек держит Ctrl.
/// По истечении не бросаем попытку, а гасим зажатое синтетическим key-up: состояние приложения
/// очищается, и дальше все инъекции идут чистыми.
fn wait_hotkey_release(keys: &[PhysicalKey], journal: &Journal) {
    #[cfg(any(windows, target_os = "macos"))]
    {
        let held = platform::inject::wait_for_release(keys, Duration::from_millis(1500));
        if held.is_empty() {
            journal.line("keys: клавиши хоткея отпущены");
            return;
        }
        match platform::inject::force_release(&held) {
            Ok(names) => journal.line(&format!(
                "keys: по таймауту ещё удержаны: {} — отпускаем синтетически",
                names.join("+")
            )),
            // Отравить инъекции клавиши не перестанут, но в журнале останется и не отпустившееся,
            // и причина, по которой key-up до приложения не дошёл.
            Err(err) => journal.line(&format!(
                "keys: по таймауту ещё удержаны: {} — отпустить не удалось: {err}",
                held.iter()
                    .map(|k| k.display())
                    .collect::<Vec<_>>()
                    .join("+")
            )),
        }
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        let _ = (keys, journal);
    }
}

/// Собрать и прогнать конвейер перекодировки. Возвращает исход — ядро само решает, где встать.
///
/// `word_fallback` — разрешение ядру при отсутствии выделения самому выделить последнее слово
/// (см. [`recode_selection`]). Рабочий поток даёт его для любого сработавшего правила.
fn run_recode(
    journal: &Journal,
    hold_ms: u64,
    settle_ms: u64,
    word_fallback: bool,
    smart: bool,
) -> Result<RecodeOutcome, String> {
    let Some(clipboard) = make_clipboard() else {
        return Err("буфер обмена на этой платформе ещё не подключён".into());
    };
    // Поле пароля на macOS держит безопасный ввод: до focused-окна наши Cmd+C/Cmd+V не доходят,
    // а буфер мы уже стёрли бы снимком и записью. Отказываемся до первого нажатия (замер —
    // `crates/mac/src/secure.rs`: придут только модификаторы).
    #[cfg(target_os = "macos")]
    if platform::secure::current().is_some_and(|session| session.hides_plain_keys()) {
        return Err("безопасный ввод держит клавиатуру: перекодировку не делаем".into());
    }
    let Some(backend) = make_keys(hold_ms, journal) else {
        return Err("симуляция Ctrl+C/Ctrl+V на этой платформе недоступна".into());
    };
    let mut clipboard = LoggedClipboard {
        inner: clipboard,
        journal,
        backup_kind: BufferKind::default(),
    };
    let mut keys = backend;
    recode_selection(
        &mut clipboard,
        &mut keys,
        Duration::from_millis(settle_ms),
        word_fallback,
        smart,
    )
    .map_err(|err| err.to_string())
}

/// Буфер обмена этой ОС. Ядру нужен трейт, а не конкретный тип — так macOS и Linux подставятся
/// своими реализациями, не трогая алгоритм.
fn make_clipboard() -> Option<Box<dyn Clipboard>> {
    #[cfg(windows)]
    {
        Some(Box::new(switch_win::clipboard::WinClipboard::new()))
    }
    #[cfg(target_os = "macos")]
    {
        Some(Box::new(platform::clipboard::MacClipboard::new()))
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        None
    }
}

/// Нажатия Ctrl+C и Ctrl+V для конвейера.
///
/// Модификатор берём правым Ctrl намеренно: наш хоткей по умолчанию — левые Ctrl+Shift, и в момент
/// срабатывания левый Ctrl физически удержан. Если бы мы синтетически отпустили именно его,
/// приложение осталось бы без модификатора, а правый Ctrl — отдельная клавиша со своим кодом и её
/// отпускание левый не трогает.
struct TapKeys<'a> {
    backend: Box<dyn InputBackend>,
    copy: Vec<PhysicalKey>,
    paste: Vec<PhysicalKey>,
    /// Аккорд выделения последнего слова: правые Ctrl+Shift с «стрелкой влево». Правые стороны —
    /// потому что хоткей по умолчанию занимает левые Ctrl/Shift, а Windows переключает раскладку по
    /// ЛЕВЫМ Ctrl+Shift: правый аккорд тот же жест для редактора и незаметен для переключателя.
    word: Vec<PhysicalKey>,
    hold_ms: u64,
    journal: &'a Journal,
}

fn make_keys<'a>(hold_ms: u64, journal: &'a Journal) -> Option<TapKeys<'a>> {
    let backend = make_injector()?;
    // Клавиша-модификатор для копирования/вставки: на Windows это правый Ctrl, на macOS — правый
    // Command (`KeyId::Win` в модели ядра = Cmd; см. `crates/mac/src/keycode.rs`).
    #[cfg(windows)]
    let acc = KeyId::Ctrl;
    #[cfg(target_os = "macos")]
    let acc = KeyId::Win;
    #[cfg(not(any(windows, target_os = "macos")))]
    let acc = KeyId::Ctrl;
    let letter = |c: char| PhysicalKey::new(KeyId::Char(c), Side::Any);
    let left = PhysicalKey::new(KeyId::Named(NamedKey::Left), Side::Any);
    Some(TapKeys {
        backend,
        copy: vec![PhysicalKey::new(acc, Side::Right), letter('c')],
        paste: vec![PhysicalKey::new(acc, Side::Right), letter('v')],
        word: vec![
            PhysicalKey::new(acc, Side::Right),
            PhysicalKey::new(KeyId::Shift, Side::Right),
            left,
        ],
        hold_ms,
        journal,
    })
}

/// Как подписать аккорд в журнале: на Windows это Ctrl, на macOS — Command. Строка попадает в
/// журнал, и «Ctrl+C» под Cmd означало бы, что человек ищет не ту клавишу.
#[cfg(target_os = "macos")]
const ACCORD: &str = "Cmd";
#[cfg(not(target_os = "macos"))]
const ACCORD: &str = "Ctrl";

impl Hotkeys for TapKeys<'_> {
    fn copy(&mut self) -> Result<(), BackendError> {
        self.journal
            .line(&format!("keys: отправляем {ACCORD}+C (правый {ACCORD})"));
        tap(self.backend.as_mut(), &self.copy, self.hold_ms)
    }

    fn paste(&mut self) -> Result<(), BackendError> {
        self.journal
            .line(&format!("keys: отправляем {ACCORD}+V (правый {ACCORD})"));
        tap(self.backend.as_mut(), &self.paste, self.hold_ms)
    }

    /// Выделение слова: один тап правых `Ctrl+Shift+←`. Редакторы понимают его одинаково — курсор
    /// встаёт в конец слова, начало слова выделено.
    ///
    /// Ядро зовёт метод один раз за проход: когда своего выделения нет (так работает Punto
    /// Switcher). После вставки выделение не возвращается — второй хоткей сам выделит набранное
    /// слово этим же аккордом.
    ///
    /// Правые модификаторы вместо обычных `ctrl+shift+left` по той же причине, по какой copy/paste
    /// берут правый Ctrl: левые заняты физически удержанным хоткеем, а левые Ctrl+Shift к тому же
    /// служба переключения раскладки.
    fn select_word(&mut self) -> Result<(), BackendError> {
        self.journal
            .line(&format!("keys: аккорд R{ACCORD}+RShift+← (выделение слова)"));
        tap(self.backend.as_mut(), &self.word, self.hold_ms)
    }
}

/// Обёртка буфера: каждая операция оставляет строку в журнале, чтобы по `switch.log` было видно,
/// на каком именно шаге конвейер остановился (буфер занят, выделения нет, вставка не дошла).
struct LoggedClipboard<'a> {
    inner: Box<dyn Clipboard>,
    journal: &'a Journal,
    /// Тип буфера по последнему снимку — нужен, чтобы в строке «возвращаем снимок» было видно, ЧТО
    /// именно мы возвращаем: текст или картинку с файлами.
    backup_kind: BufferKind,
}

impl Clipboard for LoggedClipboard<'_> {
    fn peek(&mut self) -> Result<Peek, BackendError> {
        let peek = self.inner.peek()?;
        self.journal.line(&format!(
            "clipboard: тип — {}, текст {} символов, прочие форматы: {}",
            peek.kind.label(),
            peek.text.as_deref().map(|t| t.chars().count()).unwrap_or(0),
            if peek.extra.is_empty() {
                "нет".to_string()
            } else {
                peek.extra.join(", ")
            }
        ));
        Ok(peek)
    }

    fn set_text(&mut self, text: &str) -> Result<(), BackendError> {
        self.journal.line(&format!(
            "clipboard: записываем {} символов",
            text.chars().count()
        ));
        self.inner.set_text(text)
    }

    fn snapshot(&mut self) -> Result<Backup, BackendError> {
        let backup = self.inner.snapshot()?;
        // Строчка о потерях важнее строчки об успехе: по ней видно, почему конвейер встал,
        // не дойдя до нажатий. Служебные и «содержимые» потери различаем: первые не блокируют.
        let lost = if backup.lost.is_empty() {
            "нет".to_string()
        } else {
            backup.lost.join(", ")
        };
        let blocked = if backup.lost_content.is_empty() {
            String::new()
        } else {
            format!(" — потеряно содержимое: {}", backup.lost_content.join(", "))
        };
        self.backup_kind = backup.kind;
        self.journal.line(&format!(
            "clipboard: снимок типа «{}» — {} форматов ({}), потеряно: {}{blocked}",
            backup.kind.label(),
            backup.captured.len(),
            backup.captured.join(", "),
            lost
        ));
        Ok(backup)
    }

    fn restore(&mut self) -> Result<(), BackendError> {
        self.journal.line(&format!(
            "clipboard: возвращаем снимок (тип был «{}»)",
            self.backup_kind.label()
        ));
        self.inner.restore()
    }

    fn wait_change(&mut self, before: &Option<String>) -> Result<Option<Peek>, BackendError> {
        let after = self.inner.wait_change(before)?;
        self.journal.line(&format!(
            "clipboard: после Ctrl+C {}",
            match &after {
                // Метку line-copy пишем явно: без неё следующая строка журнала сказала бы
                // «перекодировать нечего» или «готово», а на самом деле выделения не было.
                Some(peek) => match (peek.text.as_deref(), peek.whole_line) {
                    (Some(text), true) => format!(
                        "пришёл текст ({} символов) с меткой «строка целиком»",
                        text.chars().count()
                    ),
                    (Some(text), false) => {
                        format!("пришёл текст ({} символов)", text.chars().count())
                    }
                    (None, _) => "пришёл буфер без текста".to_string(),
                },
                None => "без изменений — выделения нет".to_string(),
            }
        ));
        Ok(after)
    }
}

/// --set-hotkey / --set-double-hotkey: спросить комбинацию с клавиатуры и записать её в конфиг.
///
/// Порядок «показать текущее → записать → показать → спросить → сохранить» важен: пользователь
/// видит, что именно программа поняла, и только потом разрешает ей трогать файл.
fn record_and_save(
    loaded: &LoadedConfig,
    journal: &Arc<Journal>,
    kind: RuleKind,
) -> Result<(), String> {
    let field = kind.as_str();
    let current = match kind {
        RuleKind::Hotkey => &loaded.config.hotkey,
        RuleKind::DoubleHotkey => &loaded.config.double_hotkey,
        // Caps не записывают: это не комбинация, а галочка `caps_switches_layout` и порог
        // `caps_hold_ms`. Сюда доходят только --set-hotkey, --set-double-hotkey и вкладки окна
        // настройки, и ни один из них третий вид не даёт.
        RuleKind::CapsLayout => {
            return Err(
                "переключение по Caps настраивается галочкой (в трее или `caps_switches_layout` в \
                        конфиге), запись комбинации для него не предусмотрена"
                    .into(),
            );
        }
    };
    println!("switch: запись правила {field} в {}", loaded.path.display());
    // Текущее значение показываем так, как его понимает программа: «ctrl+shit» — опечатка, и
    // лучше увидеть её до записи, чем после.
    match Spec::parse(current) {
        Ok(spec) => println!("сейчас: {} (в файле {current:?})", spec.display()),
        Err(err) => println!("сейчас: {current:?} — {err}"),
    }
    println!("{}", prompt_for(kind));
    println!(
        "Esc или Backspace без нажатых клавиш отменяют, Ctrl+C прерывает: файл остаётся как был."
    );

    let mut backend = make_backend().map_err(|e| e.to_string())?;
    // `as_mut()` даёт `&mut dyn InputBackend` из `Box<dyn InputBackend>` — функция-обёртка
    // `stop_listen` спрячет платформенную специфику (см. ниже).
    // `Capture::Pass`: консольная запись клавиши не прячет — во-первых, слушатель остановлен и
    // конфига не касается, во-вторых, человеку полезно видеть, что делает его комбинация в
    // редакторе. Окно настройки передаст `Capture::Consume`.
    let recorded = record::record(backend.as_mut(), stop_listen, Capture::Pass, &mut |note| {
        console_note(note)
    });
    let spec = match recorded {
        record::Recorded::Done(spec) => spec,
        record::Recorded::Cancelled => {
            println!("отменено, файл не изменён");
            return Ok(());
        }
        record::Recorded::TimedOut => {
            println!("нажатий не было, файл не изменён");
            return Ok(());
        }
        record::Recorded::Failed(err) => return Err(err),
    };

    // Строку собрали мы сами, но писать в конфиг то, что не сможем прочитать обратно, нельзя.
    let parsed = Spec::parse(&spec)
        .map_err(|e| format!("внутренняя ошибка: записанная комбинация {spec} не читается: {e}"))?;
    if matches!(kind, RuleKind::Hotkey)
        && let Some(hint) = record::hint(&spec)
    {
        println!("предупреждение: {hint}");
    }
    if matches!(kind, RuleKind::DoubleHotkey) && parsed.tokens.len() > 1 {
        println!(
            "предупреждение: двойное нажатие из {0} клавиш придётся два раза подряд удерживать \
             синхронно — надёжнее одна клавиша",
            parsed.tokens.len()
        );
    }
    if !ask_save(field, &spec) {
        println!("отменено, файл не изменён");
        return Ok(());
    }

    config::set_hotkey(&loaded.path, kind, &spec).map_err(|e| e.to_string())?;
    journal.line(&format!(
        "config: {field} = {spec} ({} записано)",
        loaded.path.display()
    ));
    println!("сохранено: {field} = {spec}");
    // Пункт 3 ТЗ: записанное должно примениться без похода в трей. Стучимся работающему
    // слушателю — он выйдет и поднимет себя заново уже с новым конфигом (механика шага 2).
    // Ошибка тут не ошибка записи: файл уже на диске, поэтому возвращаем текст для человека,
    // а не Result.
    let answer = notify_reload(journal);
    println!("{answer}");

    // Перечитываем файл и показываем те же предупреждения, которые услышит слушатель при старте
    // (например, пересечение `hotkey` и `double_hotkey`).
    match config::load(Some(&loaded.path)) {
        Ok(reloaded) => {
            for warning in &reloaded.warnings {
                println!("предупреждение: {warning}");
                journal.line(&format!("warning: {warning}"));
            }
        }
        Err(err) => println!("предупреждение: не удалось перечитать конфиг: {err}"),
    }
    Ok(())
}

/// Как событие записи выглядит в консоли. Строки те же, что печатал модуль `record`, пока он
/// не переехал в ядро: менять их здесь, а не в ядре, — смысл переноса.
fn console_note(note: Note) {
    match note {
        Note::Key(key) => println!("  клавиша: {}", key.display()),
        Note::Removed(key) => println!("  убрали: {}", key.display()),
        Note::Capped => {
            println!("  больше {MAX_TOKENS} клавиш конфиг не принимает — лишние игнорируем")
        }
        Note::Finished(spec) => println!("  получено: {spec}"),
        Note::Cancelled => println!("  отмена"),
    }
}

/// --spy-keys: показать, какие нажатия всё ещё доходят до приложений.
///
/// Порядок установки низкоуровневых хуков обратный порядку вызова: установленный последним
/// вызывается первым. Значит наблюдатель, запущенный ДО слушателя switch, стоит «ниже по
/// потоку»: спрятанная слушателем комбинация (`Control::Consume`) сюда не придёт. Именно это
/// и проверяем — перехват виден по отсутствию строк, а не по догадкам, и без участия Punto.
fn spy_keys(journal: &Arc<Journal>, opts: &Options) -> Result<(), String> {
    let mut backend = make_backend().map_err(|e| e.to_string())?;
    let (tx, rx) = mpsc::channel::<KeyEvent>();
    // Нажатия наблюдателя не нужны движку правил — только человеку и скрипту-проверке, поэтому
    // обработчик складывает события в очередь и всегда отвечает «пропустить».
    let handler: EventHandler = Arc::new(std::sync::Mutex::new(move |ev: KeyEvent| {
        let _ = tx.send(ev);
        Control::Pass
    }));

    let limit = opts.spy_ms;
    journal.line(&format!(
        "spy: наблюдение за клавиатурой, {}. Ничего не прячем.",
        if limit > 0 {
            format!("{limit} мс")
        } else {
            "до Ctrl+C".to_string()
        }
    ));
    // Отсчёт ведём по монотонному времени самого события: оно приходит из потока хука и не
    // зависит от того, когда мы успели его напечатать.
    let started = now_ms();
    let mut seen = 0usize;
    thread::scope(|scope| {
        let listener = scope.spawn(move || backend.listen(handler));
        loop {
            // `recv_timeout` вместо `recv`: без лимита процесс ждал бы вечно, а проверке нужно
            // закончиться самой. 200 мс — просто чечётка, с которой сверяем дедлайн.
            let wait = if limit == 0 {
                Duration::from_secs(3600)
            } else {
                let left = limit.saturating_sub(now_ms().saturating_sub(started));
                if left == 0 {
                    break;
                }
                Duration::from_millis(left.min(200))
            };
            match rx.recv_timeout(wait) {
                Ok(ev) => {
                    seen += 1;
                    println!(
                        "+{} мс  {}  {}{}",
                        ev.at_ms.saturating_sub(started),
                        ev.key.display(),
                        if ev.down { "вниз" } else { "вверх" },
                        if ev.injected { "  синт." } else { "" }
                    );
                }
                // Таймаут — либо лимит истёк (проверим на следующей итерации), либо просто пауза.
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                // Обработчик живёт до снятия хука, поэтому «канал закрыт» означает обрыв слушателя.
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
        // Поток хука сидит в GetMessageW и сам не выйдет: выталкиваем его, как в режиме записи.
        stop_listen();
        match listener.join() {
            Ok(Ok(())) => {}
            Ok(Err(err)) => return Err(err.to_string()),
            Err(_) => return Err("поток наблюдателя завершился паникой".to_string()),
        }
        println!("всего событий: {seen}");
        journal.line(&format!("spy: всего событий {seen}"));
        Ok(())
    })
}

fn prompt_for(kind: RuleKind) -> &'static str {
    match kind {
        RuleKind::Hotkey => {
            "Зажмите первую клавишу, затем, не отпуская её, остальные, и отпустите всё: \
             запись закончится в момент отпускания. Backspace убирает последнюю клавишу. \
             По этой комбинации программа перекодирует выделение, а без выделения — последнее \
             набранное слово."
        }
        RuleKind::DoubleHotkey => {
            "Нажмите один раз ту клавишу, которую будете нажимать дважды. Двойное нажатие делает \
             то же, что одиночный хоткей: перекодирует выделение, а без выделения — последнее \
             набранное слово."
        }
        // Сюда не доходим: [`record_and_save`] для Caps выходит раньше. Ход держим не для красоты,
        // а чтобы новый вид правила не получил приглашение от соседнего и не начал записывать
        // комбинацию в чужое поле конфига.
        RuleKind::CapsLayout => "Caps Lock не записывается: её настраивают галочка и порог.",
    }
}

/// Спрашивает подтверждение. Пустой ответ — «нет»: случайный Enter не должен менять конфиг.
/// Заглавная буква в скобках и есть тот вариант, который выбирает Enter, — как принято в `[Y/n]`.
fn ask_save(field: &str, spec: &str) -> bool {
    let stdin = io::stdin();
    loop {
        // `print!` не переводит строку и буферизуется, поэтому flush обязателен — иначе
        // приглашение останется в буфере и человек его не увидит.
        print!("Сохранить {field} = {spec}? [y/д — да, N/нет — оставить как было, по Enter — N] ");
        let _ = io::stdout().flush();
        let mut line = String::new();
        // read_line возвращает Ok(0) на конце потока (Ctrl+Z в Windows, Ctrl+D в Unix) — «нет».
        match stdin.read_line(&mut line) {
            Ok(0) | Err(_) => return false,
            Ok(_) => {}
        }
        // Считаем ответ по нормализованной строке: регистр и пробелы не должны запутать.
        // «н» и «т» — русские клавиши на местах латинских y и n: ответ, набранный при русской
        // раскладке, должен значить то же, что и при английской.
        match line.trim().to_lowercase().as_str() {
            "y" | "yes" | "д" | "да" | "н" => return true,
            "" | "n" | "no" | "т" | "нет" => return false,
            other => println!("не понял {other:?} — ответьте y или n, Enter — n"),
        }
    }
}

/// Просит активный слушатель клавиатуры завершиться.
///
/// Обёртка нужна, чтобы остальной код не знал про Windows: сам вызов прячется за `cfg`, и на
/// платформах без реализации запись просто не сможет дождаться события (этап macOS/Linux
/// подставит сюда свой механизм).
fn stop_listen() {
    #[cfg(any(windows, target_os = "macos"))]
    platform::stop_listen();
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
    #[cfg(target_os = "macos")]
    {
        Ok(Box::new(switch_mac::MacBackend::new()))
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        Err(BackendError::Unsupported)
    }
}

fn make_injector() -> Option<Box<dyn InputBackend>> {
    #[cfg(windows)]
    {
        Some(Box::new(switch_win::WindowsBackend::new()))
    }
    #[cfg(target_os = "macos")]
    {
        Some(Box::new(switch_mac::MacBackend::new()))
    }
    #[cfg(not(any(windows, target_os = "macos")))]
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

/// Ключ приводится к «сплюснутой» форме: остаются только буквы и цифры в нижнем регистре.
/// Так `--set-hotkey`, `--setHotKey` и `--Set_HotKey` — один и тот же ключ, и опечатка в
/// регистре не превращается в «неизвестный аргумент».
fn flag_key(arg: &str) -> String {
    arg.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

fn parse_args(mut args: impl Iterator<Item = String>) -> Result<Options, String> {
    let mut opts = Options::default();
    // `while let Some(arg) = args.next()` вместо `for`: ключам нужны следующие за ними значения,
    // и итератор позволяет забрать их вручную.
    while let Some(arg) = args.next() {
        // Замыкания-помощники читают следующее значение; имя в сообщении — то, что набрал человек.
        let mut value = |name: &str| -> Result<String, String> {
            args.next()
                .ok_or_else(|| format!("{name} требует значение"))
        };
        let number = |name: &str, raw: String| -> Result<u64, String> {
            raw.parse()
                .map_err(|_| format!("{name}: нужно целое число"))
        };
        // Аргумент без прочерка — не ключ: иначе `switch config.json` молча съел бы файл.
        if !arg.starts_with('-') {
            return Err(format!("ожидался ключ вида --help, получено {arg:?}"));
        }
        match flag_key(&arg).as_str() {
            "config" => opts.config = Some(PathBuf::from(value(&arg)?)),
            "send" => opts.send = Some(value(&arg)?),
            "selftest" => opts.selftest = Some(value(&arg)?),
            "count" => opts.count = number(&arg, value(&arg)?)? as u8,
            "gapms" => opts.gap_ms = number(&arg, value(&arg)?)?,
            "holdms" => opts.hold_ms = number(&arg, value(&arg)?)?,
            "settlems" => opts.settle_ms = number(&arg, value(&arg)?)?,
            "lingerms" => opts.linger_ms = number(&arg, value(&arg)?)?,
            "printconfig" => opts.print_config = true,
            "printlog" => opts.print_log = true,
            "init" => opts.init = true,
            "settings" => opts.settings = true,
            "help" | "h" => opts.help = true,
            "sethotkey" => opts.record = Some(RuleKind::Hotkey),
            "setdoublehotkey" => opts.record = Some(RuleKind::DoubleHotkey),
            "spykeys" | "spy" => opts.spy = true,
            "signal" => opts.signal = Some(value(&arg)?),
            // Служебный ключ: его подставляет себе restart после Reload, чтобы новая копия
            // родилась уже притупленной (окно настройки в это время в фокусе).
            "pause" => opts.pause = Some(number(&arg, value(&arg)?)? as u32),
            "spyms" => opts.spy_ms = number(&arg, value(&arg)?)?,
            "consume" => opts.consume = true,
            // Имя ключа не подбираем: человек увидит ровно то, что набрал.
            _ => return Err(format!("неизвестный аргумент {arg:?}")),
        }
    }
    // Запись комбинации сама слушает клавиатуру, поэтому не совмещается с отправкой и
    // самопроверкой: иначе непонятно, чьи нажатия записывать.
    if opts.record.is_some() && (opts.send.is_some() || opts.selftest.is_some()) {
        return Err("--set-hotkey/--set-double-hotkey не совмещаются с --send и --selftest".into());
    }
    // --init только готовит файл, остальное он молча отменил бы — просим выбрать что-то одно.
    if opts.init && (opts.send.is_some() || opts.selftest.is_some() || opts.record.is_some()) {
        return Err("--init не совмещается с --send, --selftest и записью хоткея".into());
    }
    // --settings только поднимает окно и выходит: остальное оно молча отменило бы, а человеку
    // показалось бы, что команды сработали.
    if opts.settings
        && (opts.init
            || opts.signal.is_some()
            || opts.send.is_some()
            || opts.selftest.is_some()
            || opts.record.is_some()
            || opts.spy)
    {
        return Err("--settings не совмещается с --init, --signal, --send, --selftest, записью \
                    хоткея и --spy-keys"
            .into());
    }
    // Наблюдатель слушает клавиатуру сам и всегда пропускает нажатия, поэтому ни отправлять,
    // ни записывать, ни применять --consume в этом режиме нечего.
    if opts.spy
        && (opts.send.is_some() || opts.selftest.is_some() || opts.record.is_some() || opts.consume)
    {
        return Err(
            "--spy-keys не совмещается с --send, --selftest, записью хоткея и --consume".into(),
        );
    }
    if opts.spy_ms > 0 && !opts.spy {
        return Err("--spy-ms работает только вместе с --spy-keys".into());
    }
    // --signal — один удар в чужое окно: ни слушать, ни писать, ни отправять в этом запуске
    // нечего, а молча проигнорированный второй ключ выглядел бы как выполненное действие.
    if opts.signal.is_some()
        && (opts.send.is_some()
            || opts.selftest.is_some()
            || opts.record.is_some()
            || opts.spy
            || opts.consume
            || opts.init)
    {
        return Err("--signal не совмещается ни с одним другим действием".into());
    }
    // --pause имеет смысл только слушателю: наблюдатель и отправщик живут секунду и сами ни перед
    // кем замирать не должны, а молча проигнорированный pid окна выглядел бы как «мы в паузе».
    if opts.pause.is_some()
        && (opts.send.is_some()
            || opts.selftest.is_some()
            || opts.record.is_some()
            || opts.spy
            || opts.signal.is_some())
    {
        return Err("--pause работает только у слушателя".into());
    }
    Ok(opts)
}

fn usage() -> &'static str {
    "\
qexSwitcher — переключатель раскладки по горячим клавишам (аналог Punto Switcher)

Использование:
  switch [--config <файл>]                 слушать клавиши
  switch --set-hotkey                      записать одинарную комбинацию и сохранить в конфиг
  switch --set-double-hotkey               записать клавишу для двойного нажатия
  switch --signal reload                   сказать работающему слушателю перечитать конфиг
  switch --signal takeover                 попросить работающий слушатель штатно выгрузиться; то же
                                           делает запуск новой копии программы — прежний экземпляр
                                           уходит сам, а после двух секунд ожидания снимается
                                           принудительно
  switch --signal pause                    притупить перекодировку до --signal resume или
                                           перезапуска; окно настройки просит мягче — его пауза
                                           держится, пока окно живо, и снимается сама
  switch --signal resume                   разбудить перекодировку после паузы
  switch --send \"ctrl+shift\" [--count 2]     отправить комбинацию в систему (проверка)
  switch --selftest \"rctrl\" --count 2        слушать и сразу отправить самому себе
  switch --selftest \"\"                       то же, но с комбинацией из конфига
  switch --consume                           слушать и прятать срабатывание, не меняя конфиг
  switch --settle-ms 150                     ждать столько после Ctrl+V перед возвратом буфера
  switch --gap-ms 120                        пауза между нажатиями, когда --count больше одного
  switch --hold-ms 40                        сколько держать клавиши нажатыми внутри одного тапа
  switch --linger-ms 700                     ждать после отправки, прежде чем --selftest выйдет,
                                             чтобы у слушателя успело отработать то, что отправили
  switch --spy-keys [--spy-ms 10000]         показывать нажатия, дошедшие до приложений
  switch --print-config                      показать путь к конфигу
  switch --print-log                         показать путь к журналу
  switch --init                              создать конфиг по умолчанию и показать путь к нему
  switch --settings                          поднять окно настройки и выйти (там же, где лежит switch-ui)

Регистр и вид ключа не важны: --set-hotkey, --SetHotKey и --set_hotkey — один ключ.

Запись (--set-hotkey): программа показывает каждую нажатую клавишу, затем просит подтвердить
сохранение. Меняется только одно поле файла, остальные настройки и порядок ключей остаются.
Esc до первого нажатия и Ctrl+C отменяют без записи в файл.

Меню правого клика по иконке: «Назначить одиночный хоткей», «Назначить двойной хоткей», галочки
«Менять раскладку по Caps», «Менять раскладку при перекодировке» и «Умная замена», «Выход».
Пункты записи поднимают окно настройки `switch-ui.exe` (лежит рядом с switch.exe, окно одно) на
нужной вкладке; там рекордер показывает каждую нажатую клавишу, а после сохранения сам сигналит
слушателю — тот выходит и поднимается заново с новым конфигом. Нет `switch-ui.exe` — в журнале
подсказка собрать его `-p switch-ui`. Галочки меняют те же поля конфига, что и правка файла
руками, поэтому окно настройки и файл не расходятся. В окне консоли запись доступна руками:
`switch --set-hotkey`, `switch --set-double-hotkey` (ими же пользуется `switch.bat`, пункты 2 и 3).

Проверка перехвата (--consume + --spy-keys): низкоуровневые хуки вызываются в обратном порядке
установки, поэтому наблюдатель, запущенный первым, стоит «ниже» слушателя, запущенного вторым.
Если слушатель спрятал комбинацию, наблюдатель её не печатает. Без --spy-ms наблюдатель работает
до Ctrl+C.

Второй «боевой» запуск запрещён: слушатель занимает системный мьютекс и выходит с объяснением,
если он уже занят. Два слушателя подрались бы за хоткей — поздний прячет нажатие от раннего, и
ранний выглядит мёртвым. --send, --spy-keys и --set-hotkey работают рядом со слушателем намеренно.

Гейт консоли: если окно под фокусом терминальное (класс ConsoleWindowClass,
CASCADIA_HOSTING_WINDOW_CLASS, PseudoConsoleWindow) или процесс из стоп-листа (cmd, pwsh, powershell,
wt, conhost, far, alacritty и другие), срабатывание пропускаем целиком — клавиши не прячутся,
действие не запускается. Причина: следующий шаг — перекодировка — шлёт Ctrl+C, а в консоли это
убивает процесс.

Перекодировка выделенного текста (то, что происходит после пройденного гейта):
  1.1 посмотреть буфер обмена и снять его полный снимок — байты всех форматов, не только текста;
  1.2 дождаться, пока клавиши хоткея отпустят, и отправить Ctrl+C (правым Ctrl — левый в этот
      момент физически удержан как часть комбинации);
  1.3 дождаться изменения буфера: не изменился — выделения нет; тогда тапом правых
      `Ctrl+Shift+←` выделяем последнее набранное слово (так работает Punto Switcher) и повторяем
      Ctrl+C. Снова без изменения — выходим, ничего не трогаем;
  1.4 поменять каждый символ по таблице кодов клавиш (ghbdtn → привет), активный язык не смотрим;
  1.5 положить перекодированный текст в буфер, отправить Ctrl+V и восстановить из снимка все
      форматы.
Выделение после вставки НЕ возвращаем: Ctrl+V его съедает, каретка остаётся в конце вставленного, и
следующий хоткей выделит это слово заново — тем же аккордом на шаге 1.3. Так на экране не появляется
выделение, которое человек не просил.
Снимок нужен затем, чтобы браузер, Word или проводник не потеряли своё: HTML, RTF и список файлов
возвращаются байт в байт. Если формат не отдаёт данные даже через OLE, решение зависит от того, что
это за формат. Потеря содержимого (битмап, файлы, rich text) останавливает конвейер до шага 1.2 —
в журнале будет список. Потеря служебной метки не останавливает: редакторы кода кладут в буфер
`MSDEVLineSelect` и `VisualStudioEditorOperationsLineCutCopyClipboardTag`, чьё значение живёт в самой
ручке, а не в блоке памяти, — прочесть и вернуть их нельзя ни одним доступным способом, но текст от
этого текстом быть не перестаёт.
После шага 1.5 конвейер ждёт `--settle-ms` (по умолчанию 150) и только потом возвращает снимок: если
приложение читает буфер медленнее, чем мы его перепишем, вставится старое содержимое.
Каждый шаг пишет строку в журнал, поэтому по switch.log видно, на каком именно всё встало.
Действие из конфига (по умолчанию — заглушка `stub`, на Windows `stub.exe`) запускается после
перекодировки.

Клавиши в конфиге: ctrl/shift/alt/win с префиксом l или r (lctrl, rshift), буквы, цифры,
f1-f24, num0-num9, space, enter, numenter, tab, esc, стрелки и прочая пунктуация.
Без префикса — любая сторона. Записанная комбинация выглядит как \"LCtrl+Shift\".

Конфиг и журнал лежат в папке программы, рядом с switch.exe (--print-config показывает путь).
--config перебивает этот путь. Файл создаётся значениями по умолчанию при первом запуске.

Конфиг (JSON):
  hotkey                 одинарная комбинация, например \"ctrl+shift\"; по ней перекодировка
                         выделения, а без выделения — последнего набранного слова
  double_hotkey          двойное подряд нажатие одной клавиши, например \"shift\"
  double_press_window_ms окно между двумя нажатиями
  consume_hotkey         прятать нажатие от приложений (по умолчанию true — хоткей наш)
  ignore_injected        игнорировать синтетический ввод
  log_file               файл журнала относительно конфига; пустая строка — файл не вести вовсе
  log_max_bytes          потолок одного файла журнала в байтах (по умолчанию 1 048 576). Переполненный
                         переезжает в <имя>.1, на диске не больше двух файлов; 0 — без потолка
  caps_switches_layout   галочка трея «Менять раскладку по Caps»: тап по Caps переключает раскладку,
                         удержание включает Caps Lock как обычно (по умолчанию false)
  caps_hold_ms           порог между тапом и удержанием для предыдущего ключа, мс (по умолчанию 400)
  recode_switches_layout галочка трея «Менять раскладку при перекодировке»: выключена — перекодировка
                         подменяет только символы в буфере и не трогает системный переключатель
                         раскладок (по умолчанию true, как у Punto Switcher)
  smart_replace          галочка трея «Умная замена»: без выделения выделение расширяется тапами до
                         пробела (или до начала строки), а переписывается только ПОСЛЕДНЕЕ слово — всё
                         слева от пробела возвращается байт в байт, поэтому «моя k.,jdm» → «моя любовь»
                         и «ghbdtn kjrfkmyj» → «ghbdtn локально» (по умолчанию true)
  action / double_action program + args + env, запускается по срабатыванию
"
}

#[cfg(test)]
mod tests {
    use super::{
        Options, RuleKind, SETTINGS_ALREADY_OPEN, parse_args, settings_outcome,
    };

    fn flags(args: &[&str]) -> Options {
        // разобрать аргументы, упасть с объяснением при ошибке
        parse_args(args.iter().map(|s| s.to_string())).unwrap_or_else(|err| {
            panic!("{args:?}: {err}");
        })
    }

    #[test]
    fn flags_are_case_and_dash_insensitive() {
        assert!(flags(&["--init"]).init);
        assert!(flags(&["--INIT"]).init);
        assert!(flags(&["--print_config"]).print_config);
        assert!(flags(&["--settings"]).settings);
        assert!(flags(&["--SETTINGS"]).settings);
        assert!(!flags(&[]).settings);
        assert!(!flags(&[]).init);
        assert!(flags(&[]).record.is_none());
        let path = flags(&["--config", "a.json"])
            .config
            .expect("--config сохраняет путь");
        assert!(path.ends_with("a.json"));
    }

    #[test]
    fn record_flags_choose_the_rule_field() {
        // Каждый ключ пишет своё поле конфига: перепутать их — значит молча перезаписать другую
        // комбинацию.
        assert_eq!(flags(&["--set-hotkey"]).record, Some(RuleKind::Hotkey));
        assert_eq!(
            flags(&["--set-double-hotkey"]).record,
            Some(RuleKind::DoubleHotkey)
        );
        // Слово как отдельная цель снято: старый ключ должен отказывать внятно, а не записывать
        // в несуществующее поле.
        let err = parse_args(["--set-word-hotkey"].iter().map(|s| s.to_string()))
            .err()
            .expect("--set-word-hotkey больше нет");
        assert!(err.contains("неизвестный аргумент"), "{err}");
    }

    #[test]
    fn signal_takes_a_name_and_nothing_else() {
        // Имя сигнала человек набирает руками, поэтому ключ обязан сохранить его как есть и
        // потребовать значение.
        assert_eq!(
            flags(&["--signal", "reload"]).signal.as_deref(),
            Some("reload")
        );
        let err = parse_args(["--signal"].iter().map(|s| s.to_string()))
            .err()
            .expect("--signal без значения — ошибка");
        assert!(err.contains("--signal"), "{err}");
        // Совместить сигнал с любым действием — значит получить запуск, который сделал половину
        // и отчитался как целиком.
        let err = parse_args(
            ["--signal", "reload", "--set-hotkey"]
                .iter()
                .map(|s| s.to_string()),
        )
        .err()
        .expect("сигнал с записью хоткея обязан отклоняться");
        assert!(err.contains("--signal"), "{err}");
    }

    #[test]
    fn init_excludes_modes_that_would_be_silently_dropped() {
        // --init только готовит файл; остальные режимы он отменил бы молча — значит, сочетание ошибочно.
        for extra in [
            ["--send", "ctrl+shift"].as_slice(),
            ["--selftest", "rctrl"].as_slice(),
            ["--set-hotkey"].as_slice(),
        ] {
            let mut args = vec!["--init"];
            args.extend_from_slice(extra);
            let err = parse_args(args.iter().map(|s| s.to_string()))
                .err()
                .unwrap_or_else(|| panic!("{args:?} должны отклоняться"));
            assert!(err.contains("--init"), "сообщение про {args:?}: {err}");
        }
    }

    #[test]
    fn settings_reports_second_instance_as_success_and_crash_as_failure() {
        // Отказ «окно уже открыто» — это желаемый итог: окно человеку видно. Всё остальное, что
        // закончилось раньше окна, успехом быть не может: молчать про него нельзя.
        assert!(settings_outcome(Some(SETTINGS_ALREADY_OPEN)).1);
        assert!(!settings_outcome(Some(0)).1);
        assert!(!settings_outcome(Some(1)).1);
        assert!(!settings_outcome(None).1, "смерть от сигнала — тоже не поднятое окно");
        assert!(settings_outcome(Some(SETTINGS_ALREADY_OPEN)).0.contains("уже открыто"));
    }

    #[test]
    fn settings_excludes_modes_that_would_be_silently_dropped() {
        // --settings только поднимает окно и выходит: слушать, записывать и отправлять в этом
        // запуске нечего, а молча отменённое действие выглядело бы выполненным.
        for extra in [
            ["--init"].as_slice(),
            ["--signal", "reload"].as_slice(),
            ["--send", "ctrl+shift"].as_slice(),
            ["--selftest", "rctrl"].as_slice(),
            ["--set-hotkey"].as_slice(),
            ["--spy-keys"].as_slice(),
        ] {
            let mut args = vec!["--settings"];
            args.extend_from_slice(extra);
            let err = parse_args(args.iter().map(|s| s.to_string()))
                .err()
                .unwrap_or_else(|| panic!("{args:?} должны отклоняться"));
            assert!(err.contains("--settings"), "сообщение про {args:?}: {err}");
        }
        // А вот со своим конфигом и путём к нему ключ дружит: окно должно открыть именно тот файл,
        // который человек указал слушателю, иначе правка ушла бы в другую копию настроек.
        let path = flags(&["--settings", "--config", "a.json"])
            .config
            .expect("--settings сохраняет --config");
        assert!(path.ends_with("a.json"));
    }
}
