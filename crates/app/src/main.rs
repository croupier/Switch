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

use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
// Флаг перезапуска (сигнал Reload) — windows-овский, как и весь трей с приёмником сигналов.
#[cfg(windows)]
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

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
#[cfg(windows)]
static RESTART: AtomicBool = AtomicBool::new(false);

/// Тот же перезапуск, но запрошенный человеком: сигнал `Reload` пришёл из окна настройки или из
/// меню трея. Нужен отдельным флагом, потому что `RESTART` ставит и наблюдатель рабочего потока,
/// а по одному лишь ему не отличить волю человека от аварии — см. [`child_restart_counter`].
#[cfg(windows)]
static RELOAD_REQUESTED: AtomicBool = AtomicBool::new(false);

/// Pid окна настройки, из-за которого перекодировка сейчас притуплена. Ноль — паузы нет.
/// По нему сторож понимает, за кем следить, а `restart_self` — что паузу надо передать новой
/// копии, а не проспать её в момент перезапуска.
#[cfg(windows)]
static MUTED_PID: AtomicU32 = AtomicU32::new(0);

/// Нить-сторож паузы — ровно одна на процесс (см. [`spawn_watchdog`]).
#[cfg(windows)]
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

/// Рабочий поток перекодировки умер: канал закрыт, то есть `send` больше не принимает задачи.
/// Поднимает его поток хука, снимает — нет: по этому флагу `run()` объясняет отказ в журнале и
/// выходит (пункт 2.5 аудита 2026-12-06).
static WORKER_DEAD: AtomicBool = AtomicBool::new(false);

/// Сколько раз подряд слушатель имеет право поднять себя сам после смерти рабочего потока
/// (Этап 3.4 плана релиза). Дальше программа гасит иконку и ждёт человека: если поток умирает
/// снова и снова, причина в самом окружении (чужой хук, блокированный буфер обмена), и новый
/// экземпляр её не лечит — он только моргает значок в лотке.
#[cfg(windows)]
const MAX_WORKER_RESTARTS: u32 = 2;

/// После этого времени работы счётчик попыток обнуляется. Нужно, чтобы единичный сбой сегодня
/// вечером не складывался с единичным сбоем через месяц: человек получает два перезапуска на
/// каждую аварию, а не два на всё время жизни установки.
#[cfg(windows)]
const RESTART_WINDOW: Duration = Duration::from_secs(600);

/// Флаг и ожидание для нити-наблюдателя: [`worker_gone`] только поднимает флаг и будит её, а
/// решение останавливать цикл хука принимает она сама
#[cfg(windows)]
static WORKER_DIED: std::sync::Mutex<bool> = std::sync::Mutex::new(false);
#[cfg(windows)]
static WORKER_DIED_CV: std::sync::Condvar = std::sync::Condvar::new();

/// Журнал текущего запуска для хука паники: `std::panic::set_hook` ставится один раз на процесс и
/// никакого контекста не получает (см. [`set_journal`], [`install_panic_hook`]).
static JOURNAL: std::sync::Mutex<Option<Arc<Journal>>> = std::sync::Mutex::new(None);

// Счётчик вложенности [`guarded`] на этом потоке. Нужен хук паники: перехваченная паника тоже в
// него приходит, а поток после неё жив — флаг [`WORKER_DEAD`] поднимать нельзя.
thread_local! {
    static GUARD_DEPTH: std::cell::Cell<u8> = const { std::cell::Cell::new(0) };
}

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
    /// Внутренний счётчик: сколько раз подряд этот экземпляр был поднят программным перезапуском
    /// после смерти рабочего потока. Нужен, чтобы отказ не превратился в бесконечную перезагрузку:
    /// потолок задаёт [`MAX_WORKER_RESTARTS`].
    restarts: u32,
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
    /// Автозапуск: `on`, `off` или `status`. Отдельный режим — клавиатуру не слушает, конфиг не
    /// трогает, работает только со значением `HKCU\...\CurrentVersion\Run`.
    autostart: Option<String>,
    /// Поднять слушателя отсоединённой копией себя и выйти сразу. Режим для установщика: MSI
    /// дожидается прямого ребёнка даже с `Return="ignore"`, поэтому вечный слушатель вешал бы
    /// транзакцию (замер 2026-12-08, `.sandbox/msi-c1.log`).
    start_listener: bool,
    /// Снять работающего слушателя и выйти только когда процесса уже нет. Режим для установщика:
    /// MSI зовёт его до `InstallValidate`, а Restart Manager опрашивает живые процессы, держащие
    /// файлы; слушатель, зависший на выходе, растягивал удаление до ~57 с (замер 2026-12-08,
    /// `.sandbox/msi-rm-probe3.txt`). Вежливая просьба и принудительное снятие — в одном действии.
    stop_listener: bool,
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
            restarts: 0,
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
            autostart: None,
            start_listener: false,
            stop_listener: false,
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
    // --autostart on|off|status: режим трогает только значение реестра, поэтому ни конфиг, ни
    // журнал ему не нужны — выводим и выходим до всего остального.
    if let Some(mode) = &opts.autostart {
        return match autostart_cmd(mode) {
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
    // --start-listener: поднять слушателя отсоединённо и дождаться, пока он подтвердит запуск.
    // Конфиг и журнал этому режиму не нужны: ребёнок откроет их сам. MSI всё равно ждёт этот
    // процесс (тип 82), поэтому ожидание ограничено потолком, а не длится сколько нужно.
    if opts.start_listener {
        return match start_listener_cmd(&opts) {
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
    // --stop-listener: снять слушателя и дождаться, пока процесс исчезнет. Установщику нужен
    // именно этот инвариант: дальше пойдёт InstallValidate, и живой держатель файлов вешает его.
    if opts.stop_listener {
        return match stop_listener_cmd() {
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
    let loaded = match config::load(opts.config.as_deref()) {
        Ok(loaded) => loaded,
        Err(err) => {
            eprintln!("switch: {err}");
            // Пункт 7 очереди плана релиза: при запуске из трея или двойным кликом stderr не
            // читает никто, и отказ конфига выглядит как «программа молча не запустилась».
            // Обычный журнал открывается строкой ниже и берётся из этого же файла, поэтому
            // причину пишем в журнал по пути из конфига (или по умолчанию). `mirror = false`:
            // в консоль уже ушла строка выше, дублировать её с меткой времени незачем.
            if let Ok(journal) = Journal::with_max(
                config::log_path(opts.config.as_deref()),
                false,
                Config::default().log_max_bytes,
            ) {
                journal.line(&format!("config error: {err}"));
            }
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
    // Пункт 2.5 аудита 2026-12-06: слушатель работает без окна, поэтому паника обязана попасть в
    // журнал, а не только в stderr, который при запуске из трея не читает никто.
    install_panic_hook(&journal);
    let started = std::time::Instant::now();
    let result = run(&loaded, &journal, &opts);
    // Этап 3.4 плана релиза: рабочий поток умер — перекодировать некому, слушать клавиши дальше
    // бессмысленно. Вместо молчаливого выхода поднимаем копию себя: у нового экземпляра свой хук,
    // свой трей и перечитанный конфиг. Потолок попыток нужен затем, что причину «поток падает
    // сразу» перезапуск не лечит — такая программа только моргала бы значком в лотке.
    #[cfg(windows)]
    let revive = if WORKER_DEAD.load(Ordering::SeqCst) && !RESTART.load(Ordering::SeqCst) {
        match worker_restart_plan(opts.restarts, started.elapsed()) {
            Some(next) => {
                journal.line(&format!(
                    "worker: поднимаю новую копию (попытка {next}/{MAX_WORKER_RESTARTS})"
                ));
                RESTART.store(true, Ordering::SeqCst);
                Some(next)
            }
            None => {
                journal.line(&format!(
                    "worker: перезапусков подряд уже {}/{MAX_WORKER_RESTARTS} — остаюсь \
                     выключенным, запускай вручную",
                    opts.restarts
                ));
                None
            }
        }
    } else {
        None
    };
    // Сигнал Reload: конфиг на диске уже перезаписан нашей же утилитой, а текущий процесс держит
    // старые правила. Применяем его новым экземпляром: этот выходит, освобождая мьютекс
    // слушателя, и поднимает копию себя с теми же аргументами командной строки.
    #[cfg(windows)]
    if RESTART.load(Ordering::SeqCst) {
        let reload = RELOAD_REQUESTED.load(Ordering::SeqCst);
        let next = child_restart_counter(reload, revive, opts.restarts);
        if reload && opts.restarts > 0 {
            journal.line(&format!(
                "restart: Reload от человека — счётчик отказов {}/ {} обнуляем",
                opts.restarts, MAX_WORKER_RESTARTS
            ));
        }
        restart_self(&journal, next);
    } else {
        // Выход без перезапуска — это вытеснение новым экземпляром или пункт меню «Выход». Свою
        // иконку и message-only окно снимаем здесь: `restart_self` делает это сам, а здесь иначе в
        // лотке повисла бы мёртвая иконка, и человек принял бы её за работающую программу.
        switch_win::ipc::shutdown();
        if !tray::quit() {
            journal.line("tray: нить не вышла за ожидание — процесс уходит без неё");
        }
    }
    if let Err(err) = result {
        journal.line(&format!("error: {err}"));
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

/// Поднять новую копию себя и выйти. Возвращается всегда: процессу пора умирать в любом случае,
/// а отказ фиксируется в журнале и в stderr.
///
/// Порядок важен: сначала снимаем своё message-only окно и иконку, только потом стартуем ребёнка.
/// Иначе новый экземпляр нашёл бы окном уходящий процесс (`FindWindowExW` берёт первое окно
/// класса), а человек увидел бы в лотке мёртвую иконку поверх живой.
///
/// Аргументы передаём те же, с которыми запускали нас: `--config`, `--consume`, `--hold-ms` — всё,
/// чем человек воспользовался. Конфиг при этом читается заново, поэтому запись хоткея через
/// `--set-hotkey` применяется именно новым процессом.
///
/// `restarts` — что положить ребёнку в служебный `--restarts`: после Reload ноль (просил человек,
/// цепочка отказов на этом обрывается), при смерти рабочего потока — следующий шаг цепочки,
/// который посчитал [`worker_restart_plan`]. Считает [`child_restart_counter`].
#[cfg(windows)]
fn restart_self(journal: &Journal, restarts: u32) {
    use std::os::windows::process::CommandExt;
    use std::process::Stdio;

    // Нас запустили как слушателя, поэтому окон и иконки может и не быть (например, в --selftest
    // их не ставят). Обе функции молча проходят по пустому слоту.
    switch_win::ipc::shutdown();
    if !tray::quit() {
        // Ребёнок поднимется всё равно: мёртвая иконка в лотке — меньшее зло, чем слушатель,
        // оставшийся без перекодировки. Строка нужна, чтобы «две иконки» читались как следствие
        // таймаута, а не как новая коварная поломка.
        journal.line("restart: нить трея не вышла за ожидание — иконка может пережить перезапуск");
    }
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
    // DETACHED_PROCESS: ребёнку не достаётся наша консоль (мы могли быть запущены из switch.bat,
    // и окно меню должно закрыться, когда закрылись мы). CREATE_NEW_PROCESS_GROUP: свой набор
    // сигналов, Ctrl+C в окне не убивает новый слушатель.
    //
    // Значение исправлено 2026-12-06: 0x10 — это CREATE_NEW_CONSOLE, а DETACHED_PROCESS = 0x08.
    // Ошибка была безобидна только потому, что GUI-ребёнок с CREATE_NEW_CONSOLE консоли всё равно
    // не получает (замер `--stdio-probe`), но задумано именно отсоединение.
    const DETACHED_PROCESS: u32 = 0x0000_0008;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
    // Собираем аргументы сами: служебные `--pause` и `--restarts` из нашей же строки выбрасываем и
    // добавляем актуальные значения. Иначе после второго сохранения подряд ребёнок унаследовал бы
    // pid уже мёртвого окна и сторож снял бы паузу, не дождавшись человека, а счётчик перезапусков
    // рос бы вглубь цепочки быстрее, чем происходит что-либо плохое.
    let mut args: Vec<std::ffi::OsString> = Vec::new();
    let mut raw = std::env::args_os().skip(1);
    while let Some(arg) = raw.next() {
        let key = arg.to_string_lossy();
        if key.eq_ignore_ascii_case("--pause") || key.eq_ignore_ascii_case("--restarts") {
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
    if restarts > 0 {
        args.push("--restarts".into());
        args.push(restarts.to_string().into());
    }
    let child = std::process::Command::new(&exe)
        .args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP)
        .spawn();
    match child {
        Ok(child) => journal.line(&format!(
            "restart: конфиг перечитает новый экземпляр (pid {}, перезапусков подряд {restarts})",
            child.id()
        )),
        Err(err) => {
            journal.line(&format!("restart error: {}: {err}", exe.display()));
            eprintln!(
                "switch: слушатель вышел, а новый поднять не удалось ({err}) — запустите switch.bat \
                 или switch.exe вручную"
            );
        }
    }
}

/// Занять имя слушателя — единственное, чем система отличает боевую копию от диагностического
/// запуска.
///
/// `name` — ключ мьютекса ([`switch_win::instance::LISTENER`]). Параметром, а не константой внутри:
/// иначе проверка отказа трогала бы имя рабочей копии на машине.
///
/// `allow_takeover` — можно ли вытеснять работающую копию. Боевой запуск может: человек обновил exe
/// или конфиг и запускает его повторно, прежняя копия держит мьютекс, и в лотке остаётся иконка
/// процесса со СТАРЫМИ правилами. Со стороны это выглядит так, будто программа проигнорировала новую
/// сборку, — и есть она, старая.
///
/// `--selftest` — нет: режим ставит свой хук на секунду и завершает процесс сам, поэтому после его
/// «диагностики» клавиши остались бы без слушателя, и ни одна строка в журнале об этом не сказала бы
/// (пункт 1.4 аудита 2026-12-08: раньше самопроверка шла тем же путём, что обычный запуск).
///
/// Как именно вытесняем — в [`takeover`].
fn acquire_listener(
    journal: &Journal,
    name: &str,
    allow_takeover: bool,
) -> Result<switch_win::instance::Guard, String> {
    // Пауза между попытками занять имя и сколько их всего. 50 мс × 40 = две секунды на вежливый
    // выход: за это время поток хука успевает получить WM_QUIT, дописать журнал и освободить ручку.
    const STEP: Duration = Duration::from_millis(50);
    const POLITE_TRIES: u32 = 40;
    // Ещё секунда после TerminateProcess: система снимает процесс, но мьютекс освобождается не
    // мгновенно, а гонять цикл без паузы смысла нет.
    const FORCE_TRIES: u32 = 20;

    match switch_win::instance::acquire(name) {
        Ok(guard) => Ok(guard),
        // Хозяина ищем в момент отказа: имя держит либо живой слушатель (его можно штатно попросить
        // выйти), либо остаток от сбитого процесса (просить некого, и совет «--stop-listener» уводит
        // человека по ложному следу).
        Err(reason) if !allow_takeover => Err(takeover_refusal(&reason, switch_win::ipc::owner())),
        Err(reason) => {
            journal.line(&format!(
                "takeover: {reason} — вытесняю работающий экземпляр"
            ));
            takeover(journal, name, STEP, POLITE_TRIES, FORCE_TRIES)
        }
    }
}

/// Вытеснить работающую копию программы и занять её имя.
///
/// Отделено от [`acquire_listener`], чтобы у режима «занять, только если имя свободно» не было
/// пути сюда: этот блок пишет в систему сигнал `Takeover` и умеет снимать процесс.
///
/// Порядок попыток сознательный: сначала штатная просьба ([`switch_win::ipc::Signal::Takeover`]), и
/// только по истечении ожидания — [`switch_win::process::terminate`]. Вежливый путь дописывает
/// журнал и снимает иконку, грубый оставляет мёртвую иконку до наведения курсора.
///
/// Принудительно снимаем только тот pid, которому писали: проверяем владельца окна слушателя ещё
/// раз. Иначе при двух одновременных запусках проигравший убил бы победителя, уже держащего мьютекс.
fn takeover(
    journal: &Journal,
    name: &str,
    step: Duration,
    polite_tries: u32,
    force_tries: u32,
) -> Result<switch_win::instance::Guard, String> {
    let pid = switch_win::ipc::post(switch_win::ipc::Signal::Takeover)
        .map_err(|err| format!("второй экземпляр не запущен, и вытеснить некого: {err}"))?;
    journal.line(&format!(
        "takeover: прошу pid {pid} освободить имя слушателя"
    ));

    for _ in 0..polite_tries {
        thread::sleep(step);
        if let Ok(guard) = switch_win::instance::acquire(name) {
            journal.line(&format!("takeover: pid {pid} вышел штатно, слушаю я"));
            return Ok(guard);
        }
    }

    if switch_win::ipc::owner() != Some(pid) {
        return Err(format!(
            "мьютекс слушателя занят не pid {pid} — вытеснять силой не буду, чтобы не снять \
             победившую копию"
        ));
    }
    journal.line(&format!(
        "takeover: pid {pid} не вышел за {} мс — снимаю принудительно",
        step.as_millis() as u64 * polite_tries as u64
    ));
    switch_win::process::terminate(pid)?;

    for _ in 0..force_tries {
        thread::sleep(step);
        if let Ok(guard) = switch_win::instance::acquire(name) {
            journal.line(&format!("takeover: pid {pid} снят, имя свободно"));
            return Ok(guard);
        }
    }
    Err(format!(
        "мьютекс слушателя так и не освободился (pid {pid})"
    ))
}

/// Почему `--selftest` отказался занимать имя и что с этим делать.
///
/// Живой слушатель и остаток мьютекса от сбитого процесса требуют разных слов: первому можно
/// предложить штатный уход (`--stop-listener`) и проверку рядом (`--send`), второму — только снять
/// процесс, иначе совет уводит человека по ложному следу.
fn takeover_refusal(reason: &str, live: Option<u32>) -> String {
    match live {
        Some(pid) => format!(
            "selftest: слушатель (pid {pid}) уже работает, и вытеснять я его не буду — \
             самопроверка ставит свой хук и завершает процесс, после неё клавиши остались бы \
             неслушанными. Живую копию проверяй ключом --send, а --selftest запускай после \
             switch.exe --stop-listener. Занято потому что: {reason}"
        ),
        None => format!(
            "selftest: имя слушателя занято, окна слушателя в системе нет — держит его не рабочий \
             экземпляр, а остаток прежнего запуска или копия из другой учётной записи. \
             --stop-listener не поможет: слушать некому. Сними процесс switch.exe (диспетчер задач \
             или taskkill /IM switch.exe /F) и повтори. Занято потому что: {reason}"
        ),
    }
}

/// Сколько жить сторожу паузы между проверками. Секунду: `OpenProcess` раз в секунду — не
/// нагрузка, а задержка, которую человек не заметит (окно закрыли, а перекодировка вернулась с
/// опозданием на шаг).
#[cfg(windows)]
const WATCHDOG_STEP_MS: u64 = 1000;

/// Притупить перекодировку по просьбе окна настройки — или разбудить обратно.
///
/// Окно зовёт это само: при старте (мы открыты и в фокусе), при возврате фокуса и при уходе из
/// фокуса. Пока мы притуплены, движок ведёт себя как на паузе из трея — клавиши идут приложениям,
/// действие не запускается, — и в окно записи не прилетают наши же Ctrl+C/Ctrl+V/стрелки.
///
/// `pid` — отправитель сигнала (окно настройки). При `on = false` не важен.
#[cfg(windows)]
fn set_muted(engine: &Arc<std::sync::Mutex<Engine>>, journal: &Arc<Journal>, on: bool, pid: u32) {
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
            spawn_watchdog(engine, journal);
        }
        return;
    }
    guard.set_muted(on);
    drop(guard);
    MUTED_PID.store(if on { pid } else { 0 }, Ordering::SeqCst);
    if on {
        journal.line(&format!(
            "ipc: окно настройки (pid {pid}) просит паузу — перекодировка замирает, клавиши идут \
             приложениям"
        ));
        spawn_watchdog(engine, journal);
    } else {
        journal.line("ipc: окно настройки отпустило паузу — перекодировка снова работает");
    }
}

/// Следить, жив ли процесс окна, и снять паузу самим, если окно убили.
///
/// Без этой страховки `taskkill` окна настройки (или его вылет) оставил бы человека с программой,
/// которая «ничего не делает», — а по журналу это выглядит как сломанный хоткей. Нить одна на
/// процесс: фокус окно ловит и теряет десятки раз за сеанс, и заводить на каждый случай по потоку
/// незачем.
#[cfg(windows)]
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
                if switch_win::process::alive(watched) {
                    continue;
                }
                journal_watch.line(&format!(
                    "ipc: окно настройки (pid {watched}) мертво — снимаю паузу сам, Resume не \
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

/// Расшифровать имя сигнала из командной строки и послать его слушателю.
///
/// Ошибку возвращаем текстом: режим `--signal` вызывается из скрипта, и человеку нужно видеть,
/// почему конфиг не применился — слушатель не запущен, имя не угадано, окно не нашлось.
#[cfg(windows)]
fn send_signal(name: &str) -> Result<String, String> {
    let signal = match name.to_ascii_lowercase().as_str() {
        "reload" => switch_win::ipc::Signal::Reload,
        "takeover" => switch_win::ipc::Signal::Takeover,
        "pause" => switch_win::ipc::Signal::Pause,
        "resume" => switch_win::ipc::Signal::Resume,
        other => {
            return Err(format!(
                "--signal: ждали reload, takeover, pause или resume, получено {other:?}"
            ));
        }
    };
    switch_win::ipc::post(signal)
        .map(|listener| format!("сигнал {name} отправлен слушателю (pid {listener})"))
}

#[cfg(not(windows))]
fn send_signal(name: &str) -> Result<String, String> {
    let _ = name;
    Err("сигналы работающему слушателю пока умеет отправлять только Windows".into())
}

/// Автозапуск одной командой: `on`, `off`, `status` (критерий готовности Этапа 2.5).
///
/// В реестр пишется путь ТОГО бинарника, который запустили, а не путь из конфига: портативную
/// копию из другой папки включает своя команда, и человеку сразу видно, что именно поднимется при
/// входе. Тот же путь показывает `status` после переноса папки — там запись становится устаревшей.
#[cfg(windows)]
fn autostart_cmd(mode: &str) -> Result<String, String> {
    use switch_win::autostart::{self, State};

    let exe = std::env::current_exe().map_err(|err| format!("не узнать путь к себе: {err}"))?;
    let here = autostart::value_for(&exe);
    match mode {
        "on" => {
            let before = autostart::state(&exe)?;
            autostart::write(&exe)?;
            Ok(match before {
                State::Off => format!("автозапуск включён: {here}"),
                State::On => format!("автозапуск уже включён: {here}"),
                State::Stale(old) => {
                    format!("автозапуск переведён на эту копию: было {old}, стало {here}")
                }
            })
        }
        "off" => match autostart::state(&exe)? {
            State::Off => Ok("автозапуск выключен: значения в реестре нет".to_string()),
            State::On => {
                autostart::erase()?;
                Ok(format!("автозапуск выключен: снято {here}"))
            }
            // Чужой путь снимаем намеренно: после переноса папки запись всё равно мёртвая, а
            // «выключено» должно означать «при входе не запускается ничего».
            State::Stale(old) => {
                autostart::erase()?;
                Ok(format!("автозапуск выключен: снято устаревшее {old}"))
            }
        },
        // Режим для установщика: снять запись, только если она указывает на ЭТОТ exe. Иначе
        // удаление MSI-копии выключило бы автозапуск портативной копии из другой папки — имя
        // значения одно на все копии, а `off` снимает и чужой путь (см. выше).
        "off-mine" => match autostart::state(&exe)? {
            State::Off => Ok("автозапуск: значения в реестре нет".to_string()),
            State::On => {
                autostart::erase()?;
                Ok(format!("автозапуск снят: {here}"))
            }
            State::Stale(old) => Ok(format!(
                "автозапуск оставлен: запись указывает на другой файл ({old}), а не на эту копию"
            )),
        },
        _ => Ok(match autostart::state(&exe)? {
            State::Off => format!("автозапуск выключен · было бы: {here}"),
            State::On => format!("автозапуск включён: {here}"),
            State::Stale(old) => format!(
                "автозапуск указывает на другой файл: {old}\n\
                 эта копия: {here} — `switch --autostart on` переведёт на неё"
            ),
        }),
    }
}

#[cfg(not(windows))]
fn autostart_cmd(mode: &str) -> Result<String, String> {
    let _ = mode;
    Err("автозапуск через реестр умеет только Windows".into())
}

/// Потолок ожидания подтверждения от слушателя. Это потолок, а не расписание: в обычном случае
/// цикл выходит сразу, как только окно приёмника появится. Ограничение нужно потому, что msiexec
/// дожидается именно этого процесса (тип 82 — синхронное ожидание прямого ребёнка): неограниченное
/// ожидание вернуло бы паузу, из-за которой ключ `--start-listener` и был заведён.
#[cfg(windows)]
const LISTENER_ACK_TIMEOUT: Duration = Duration::from_secs(10);

/// Шаг опроса окна приёмника. Пятьдесят миллисекунд — тот же шаг, что у вежливой фазы
/// `--stop-listener`: чаще опрашивать смысла нет, окно появляется не раньше, чем дочитается
/// конфиг, соберётся действие и поднимется трей.
#[cfg(windows)]
const LISTENER_ACK_STEP: Duration = Duration::from_millis(50);

/// Чем закончилось ожидание слушателя.
#[cfg(windows)]
#[derive(Debug, PartialEq, Eq)]
enum Ack {
    /// Окно приёмника принадлежит нашему ребёнку. Это подтверждение запуска, а не перехвата:
    /// хук ставится позже, в `backend.listen`.
    Up,
    /// Ребёнок вышел сам. Так кончается отказ `run()`: нет правил, конфиг не прочитался, имя
    /// слушателя успел занять конкурент. Код возврата — если система его сохранила.
    Gone(Option<i32>),
    /// Потолок пройден: ни нашего окна, и ребёнок ещё жив.
    Timeout,
}

/// Один шаг цикла ожидания: `None` — ждать дальше.
///
/// Чужое окно того же класса ответом не считается: `FindWindowExW` отдаёт одно из совпадений, и
/// по нему нельзя утверждать, что нашего слушателя нет. Отказ `run()` всё равно виден — при отказе
/// ребёнок выходит, и это ловит ветка `Gone`.
#[cfg(windows)]
fn ack_step(pid: u32, owner: Option<u32>, exited: bool, code: Option<i32>) -> Option<Ack> {
    if owner == Some(pid) {
        return Some(Ack::Up);
    }
    exited.then_some(Ack::Gone(code))
}

/// Цикл ожидания: спрашиваем `probe`, пока не получим ответ или не выйдет потолок.
#[cfg(windows)]
fn wait_for_ack(timeout: Duration, step: Duration, mut probe: impl FnMut() -> Option<Ack>) -> Ack {
    let deadline = std::time::Instant::now() + timeout;
    loop {
        if let Some(ack) = probe() {
            return ack;
        }
        if std::time::Instant::now() >= deadline {
            return Ack::Timeout;
        }
        thread::sleep(step);
    }
}

/// Текст для человека и журнала установки. Обещает ровно то, что проверено: `Up` — это окно
/// приёмника, а не установленный хук, поэтому про перехват здесь не говорят.
#[cfg(windows)]
fn ack_text(pid: u32, ack: &Ack, timeout: Duration, journal: &Path) -> String {
    match ack {
        Ack::Up => format!("слушатель pid {pid} поднят и принял окно сигналов"),
        Ack::Gone(Some(code)) => format!(
            "слушатель pid {pid} вышел сразу с кодом {code} — причина в журнале {}",
            journal.display()
        ),
        Ack::Gone(None) => format!(
            "слушатель pid {pid} вышел сразу — причина в журнале {}",
            journal.display()
        ),
        Ack::Timeout => format!(
            "слушатель pid {pid} не подтвердил запуск за {} с — процесс жив, окна приёмника нет; \
             причина в журнале {}",
            timeout.as_secs(),
            journal.display()
        ),
    }
}

/// Поднять слушателя и дождаться подтверждения запуска. Режим для установщика.
///
/// Зачем отдельный ключ, а не просто запуск `switch.exe`: Windows Installer ждёт завершения
/// прямого ребёнка CustomAction даже с `Return="ignore"` (тип 82 — синхронное ожидание, замер
/// 2026-12-08: msiexec не возвращал управление, пока жил запущенный слушатель). Поэтому здесь
/// поднимается ОТСОЕДИНЁННАЯ копия себя, а этот процесс живёт секунды и слушателя не держит.
///
/// Ждём подтверждения, а не выходим сразу: раньше ключ отвечал «слушатель поднят» до того, как
/// ребёнок успевал прочесть конфиг, и отказ `run()` (нет правил, непрочитанный конфиг, занятое
/// имя) оставался в журнале установки невидимым — тот же класс ложного успеха, что закрывала
/// очередь 6. Потолок [`LISTENER_ACK_TIMEOUT`] не даёт ожиданию превратиться в паузу.
///
/// Занятое имя слушателя — не ошибка: установщик просит «чтобы программа работала», а не «вытесни
/// работающую копию». Вытеснение делает обычный запуск, и ему для этого есть `takeover`.
fn start_listener_cmd(opts: &Options) -> Result<String, String> {
    use std::process::Stdio;

    #[cfg(windows)]
    if switch_win::instance::acquire(switch_win::instance::LISTENER).is_err() {
        return Ok("слушатель уже работает — второй экземпляр не поднимаем".to_string());
    }
    let exe = std::env::current_exe().map_err(|err| format!("не узнать путь к себе: {err}"))?;
    let mut cmd = std::process::Command::new(&exe);
    // Явный конфиг передаём ребёнку: установщик мог выбрать папку, а рядом с exe файла ещё нет.
    if let Some(path) = &opts.config {
        cmd.arg("--config").arg(path);
    }
    // Ни одна ручка не наследуется: у MSI-действия stdout — это журнал установки, и живой
    // слушатель держал бы его открытым до конца транзакции.
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        // Без этого шага слушатель унаследовал бы трубу вывода оболочки/установщика и держал бы
        // её открытой: вызывающий не дождался бы конца нашего вывода (замер 2026-12-08 21:39).
        switch_win::console::uninherit_std_handles();
        cmd.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
    }
    let child = cmd
        .spawn()
        .map_err(|err| format!("{}: {err}", exe.display()))?;
    let pid = child.id();

    #[cfg(windows)]
    {
        let mut child = child;
        let ack = wait_for_ack(LISTENER_ACK_TIMEOUT, LISTENER_ACK_STEP, || {
            // `try_wait` не блокирует: живому ребёнку отвечает «ещё нет», вышедшему — кодом.
            match child.try_wait().ok().flatten() {
                Some(status) => ack_step(pid, switch_win::ipc::owner(), true, status.code()),
                None => ack_step(pid, switch_win::ipc::owner(), false, None),
            }
        });
        // Путь к журналу считаем сами: в отказе причину ищут именно там, а `--config` мог
        // указывать на папку, выбранную человеком в диалоге установщика.
        let journal = config::log_path(opts.config.as_deref());
        Ok(ack_text(pid, &ack, LISTENER_ACK_TIMEOUT, &journal))
    }

    // Вне Windows слоя приёмника нет: подтверждать нечем, и молчать об этом нельзя.
    #[cfg(not(windows))]
    {
        Ok(format!("слушатель поднят (pid {pid})"))
    }
}

/// Снять работающего слушателя: вежливая просьба, затем принудительно, и выйти только когда
/// процесса уже нет.
///
/// Зачем не `--signal takeover`: тот лишь постит сообщение и возвращается, а слушатель дописывает
/// журнал и снимает иконку уже после. Установщику это безразлично только пока процесс успевает
/// уйти до `InstallValidate`; замер 2026-12-08 показал обратное — удаление висело 52–58 с, пока
/// Restart Manager ждал держателя файлов (`.sandbox/msi-rm-probe3.txt`, фазы C и D). Поэтому
/// действие само дожидается конца: 2 с на штатный выход, дальше `terminate` и ещё секунда.
///
/// Снимаем только тот pid, которому писали: окно слушателя одно, но между постом и проверкой
/// могла родиться новая копия — её трогать нельзя.
fn stop_listener_cmd() -> Result<String, String> {
    #[cfg(windows)]
    {
        const STEP: Duration = Duration::from_millis(50);
        const POLITE_TRIES: u32 = 40;
        const FORCE_TRIES: u32 = 20;

        let pid = match switch_win::ipc::post(switch_win::ipc::Signal::Takeover) {
            Ok(pid) => pid,
            Err(_) => return Ok("слушатель не работает — снимать некого".to_string()),
        };
        for _ in 0..POLITE_TRIES {
            if !switch_win::process::alive(pid) {
                return Ok(format!("слушатель pid {pid} вышел штатно"));
            }
            thread::sleep(STEP);
        }
        if switch_win::ipc::owner() != Some(pid) {
            return Ok(format!("слушатель pid {pid} уже сменился — снимаю не его"));
        }
        switch_win::process::terminate(pid)?;
        for _ in 0..FORCE_TRIES {
            if !switch_win::process::alive(pid) {
                return Ok(format!("слушатель pid {pid} снят принудительно"));
            }
            thread::sleep(STEP);
        }
        Err(format!("слушатель pid {pid} не снят за 3 с"))
    }
    #[cfg(not(windows))]
    {
        Err("снятие слушателя поддерживает только сборка Windows".to_string())
    }
}

/// Сказать работающему слушателю, что конфиг перезаписан, и вернуть человеку, что из этого вышло.
///
/// Текст, а не `Result`: запись в файл уже состоялась, и отсутствие слушателя её не отменяет —
/// человек просто узнаёт, что применять придётся запуском.
#[cfg(windows)]
fn notify_reload(journal: &Journal) -> String {
    match switch_win::ipc::post(switch_win::ipc::Signal::Reload) {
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

#[cfg(not(windows))]
fn notify_reload(journal: &Journal) -> String {
    journal.line("config: сигналы работающему слушателю поддерживает только Windows");
    "на лету не применилось: перезапустите switch вручную".to_string()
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
    // Переменная с подчёркиванием в начале — не «мусор»: Guard должен жить до конца run(), а
    // освободить имя раньше времени значит разрешить ещё один запуск.
    //
    // Вытеснение — поведение боевого запуска. `--selftest` имени не касается: иначе диагностика
    // снимала бы рабочий слушатель и оставляла клавиши без хозяина (пункт 1.4 аудита).
    let selftest = opts.selftest.is_some();
    let _single_instance = acquire_listener(journal, switch_win::instance::LISTENER, !selftest)?;
    journal.line(if selftest {
        "instance: имени слушателя не трогаю — проверяю свою копию хука"
    } else {
        "instance: слушатель единственный (мьютекс занят)"
    });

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
    #[cfg(windows)]
    if let Some(pid) = opts.pause {
        if switch_win::process::alive(pid) {
            set_muted(&engine, journal, true, pid);
        } else {
            journal.line(&format!(
                "start: окно настройки (pid {pid}) уже мертво — паузу не наследую"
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
    //
    // `settings_seen` передаём не зря: пока человек ни разу не был в окне настройки, трей сам его
    // открывает (см. ветку `first_run` в `tray::run`).
    #[cfg(windows)]
    if opts.selftest.is_none() {
        tray::spawn(
            Arc::clone(journal),
            Arc::clone(&engine),
            loaded.path.clone(),
            !loaded.config.settings_seen,
        );
        // Приёмник сигналов — там же, где и всё остальное, что видно без окна: режим записи
        // комбинации после сохранения конфига стучится именно сюда.
        let journal = Arc::clone(journal);
        // Отдельная ручка на журнал: поток приёмника сам пишет в неё, когда глохнет, — иначе его
        // смерть неотличима от «никто не стучал».
        let journal_ipc = Arc::clone(&journal);
        let engine_ipc = Arc::clone(&engine);
        switch_win::ipc::spawn(
            move |signal, from| {
                journal.line(&format!("ipc: пришёл сигнал {signal:?} от pid {from}"));
                match signal {
                    // Применяем перезапуском: точечно пересобирать пять мест состояния надёжнее
                    // выглядит только пока этих мест пять, а не пятнадцать.
                    switch_win::ipc::Signal::Reload => {
                        RESTART.store(true, Ordering::SeqCst);
                        RELOAD_REQUESTED.store(true, Ordering::SeqCst);
                        journal.line("ipc: выхожу, новый экземпляр перечитает конфиг");
                        // Тот же путь, что у пункта меню «Выход»: поток хука получает WM_QUIT,
                        // backend.listen() возвращается, run() освобождает мьютекс экземпляра.
                        switch_win::stop_listen();
                    }
                    // Нас вытесняет новая копия программы: выходим без перезапуска — ребёнок уже на
                    // подходе, и второй `restart_self` устроил бы гонку за мьютекс вместо очереди.
                    switch_win::ipc::Signal::Takeover => {
                        journal.line("ipc: вытеснение — выхожу, слушать остаётся новый экземпляр");
                        switch_win::stop_listen();
                    }
                    // Окно настройки в фокусе — притупляемся. Pid 0 означает, что стукнула чужая
                    // программа (имя зарегистрированного сообщения может зарезолвить кто угодно), а без
                    // живого pid не за кем следить: такую паузу не снимет ни Resume, ни сторож.
                    switch_win::ipc::Signal::Pause => {
                        if from == 0 {
                            journal.line("ipc: pause без pid — чужой сигнал, паузу не ставим");
                        } else {
                            set_muted(&engine_ipc, &journal, true, from);
                        }
                    }
                    switch_win::ipc::Signal::Resume => set_muted(&engine_ipc, &journal, false, 0),
                }
            },
            journal_ipc,
        );
    }
    // Ручка на движок для рабочего потока: по окончании перекодировки он сбрасывает состояние
    // нажатий — на время прохода движок не получал событий и отпускания хоткея не видел. Клонируем
    // до `handler`, потому что дальше `engine` уходит в замыкание хука.
    let engine_worker = Arc::clone(&engine);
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
        // Мёртвый рабочий поток останавливает весь проход: дальше ставить задачи некому, а прятать
        // клавиши (см. `out.consume` ниже) было бы обманом — их всё равно никто не перекодирует.
        if out.caps == Some(switch_core::engine::CapsPress::Hold)
            && tx.send(Task::LatchCaps).is_err()
        {
            worker_gone();
            return Control::Pass;
        }
        for fire in out.fires {
            if fire.kind == RuleKind::CapsLayout {
                // Переключение по Caps идёт мимо гейта консоли: гейт поставлен из-за нашего
                // синтетического Ctrl+C, который в консоли убивает процесс, а раскладку менять
                // нечем — клавиши в окно мы при этом не несём.
                if tx.send(Task::Caps(fire)).is_err() {
                    worker_gone();
                    return Control::Pass;
                }
                continue;
            }
            // Гейт шага 0. Срабатывание случилось, но фокус может быть у консоли, где Ctrl+C
            // убивает процесс вместо копирования. Тогда ведём себя так, будто нас не было:
            // клавиши не прячем и действие не запускаем.
            //
            // Из потока хука здесь только чтение окна (три вызова Win32): запись в журнал и
            // печать в консоль уезжают в рабочий поток вместе с причиной.
            let reason = switch_win::focus::current().and_then(|f| {
                switch_win::focus::blocked_reason(&f)
                    .map(|reason| format!("{reason} · pid {} · процесс {}", f.pid, f.process))
            });
            match reason {
                Some(reason) => {
                    if tx.send(Task::Skipped(reason)).is_err() {
                        worker_gone();
                        return Control::Pass;
                    }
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
                        if tx.send(Task::Busy).is_err() {
                            DELIVERING.store(false, Ordering::SeqCst);
                            worker_gone();
                        }
                    } else if tx.send(Task::Deliver(fire)).is_err() {
                        // Рабочего потока больше нет — флаг держать не за кому.
                        DELIVERING.store(false, Ordering::SeqCst);
                        worker_gone();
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

    journal.line(
        "listen: ожидание клавиш (в трее: левый клик — пауза/включить, правый — меню: одиночный \
         хоткей, двойной хоткей, три галочки, Выход; в консоли ещё и Ctrl+C)",
    );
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
    // Поток именованный: по имени паника опознаёт рабочего (см. `install_panic_hook`), и тред-дамп
    // отличает перекодировку от слушателя.
    let worker = thread::Builder::new()
        .name("worker".to_string())
        .spawn(move || {
            while let Ok(task) = rx.recv() {
                // Каждое действие — через `guarded`: паника одной задачи не имеет права уносить
                // поток, который держит всю перекодировку (пункт 2.5 аудита 2026-12-06).
                match task {
                    Task::Deliver(fire) => {
                        // Страховка снимает флаг даже если `deliver` panicked: без неё одна паника
                        // оставила бы программу глухой к хоткеям до перезапуска — флаг уже никогда не
                        // сбросился бы.
                        let _guard = DeliverGuard;
                        guarded(&worker_journal, "перекодировка", || {
                            deliver(
                                &worker_journal,
                                &worker_actions,
                                fire,
                                worker_hold,
                                worker_settle,
                                worker_switch_layout,
                                worker_smart,
                            );
                        });
                        // Сбрасываем ДО выхода из блока страховки: иначе между «флаг снят» и «состояние
                        // забыто» новое нажатие успело бы вооружиться на половинке старой комбинации.
                        // Сбрасываем и после паники: движок мог остаться с незакрытым нажатием, и
                        // следующее срабатывание стартовало бы с грязного состояния.
                        if let Ok(mut e) = engine_worker.lock() {
                            e.reset();
                        }
                    }
                    Task::Busy => worker_journal
                        .line("пропуск: предыдущее срабатывание ещё выполняется — новое не ждём"),
                    Task::Caps(fire) => {
                        guarded(&worker_journal, "раскладка по Caps", || {
                            deliver_caps(&worker_journal, fire)
                        });
                    }
                    Task::LatchCaps => {
                        guarded(
                            &worker_journal,
                            "переключение Caps Lock",
                            || deliver_latch(&worker_journal),
                        );
                    }
                    Task::Skipped(reason) => {
                        worker_journal.line(&format!("gate: пропуск срабатывания — {reason}"));
                    }
                }
            }
        })
        .map_err(|e| format!("не поднял рабочий поток: {e}"))?;
    // Слушатель уходит на именованную нить: на macOS главная нужна трею — AppKit принимает события
    // строки состояния только на главной (`NSApp.run()`, шаг 6.2), и отдать ей блокирующий `listen`
    // нельзя. На Windows состав нитей этим не меняется: цикл сообщений хука просто перестаёт быть
    // циклом главной нити, а трей, приёмник сигналов и рабочий поток уже жили на своих.
    #[cfg(windows)]
    let tap_journal = Arc::clone(journal);
    let tap = thread::Builder::new()
        .name("tap".to_string())
        .spawn(move || {
            // Приоритет поднимаем здесь, а не в `main`: `SetThreadPriority` действует на нить,
            // которая его вызвала, а крутить цикл сообщений хука будет именно эта. Отчёт — в
            // журнал: на машине с дефицитом ОЗУ отказ одного из трёх вызовов и есть объяснение,
            // почему клавиши перестали доходить.
            #[cfg(windows)]
            for note in switch_win::hook::raise_priority() {
                tap_journal.line(&format!("приоритет: {note}"));
            }
            backend.listen(handler)
        })
        .map_err(|e| format!("не поднял нить слушателя: {e}"))?;
    // Наблюдатель поднимаем после тапа: до этого момента нити слушателя нет, и будить её нечего.
    // Смысл один — смерть рабочего потока должна гасить хук сразу, а не на следующем нажатии
    // (Этап 3.4 плана релиза).
    #[cfg(windows)]
    spawn_worker_watch(journal);
    // Пока macOS-трея нет, главной нити ждать больше нечего, поэтому здесь просто `join`. С шагом
    // 6.2 на macOS этот `join` уедет за ранлуп: сначала `NSApp.run()` вернёт управление по «Выходу»,
    // потом будет остановлен тап.
    let result = match tap.join() {
        Ok(result) => result,
        // Паника внутри `listen` — не штатный выход: без этой строки журнал обрывался бы посреди
        // цикла, и причина молчания клавиш оставалась бы необъяснённой.
        Err(_) => Err(BackendError::Listen(
            "нить слушателя завершилась паникой".to_string(),
        )),
    };
    let _ = worker.join();
    // Пункт 2.5 аудита 2026-12-06: рабочий поток мёртв — слушать клавиши бессмысленно. Выход с
    // ошибкой гасит и иконку в трее (она принадлежит процессу), поэтому «программа работает, но
    // ничего не делает» остаётся в прошлом: человек видит пропавший значок, а в журнале — строку
    // о панике с файлом и строкой.
    if WORKER_DEAD.load(Ordering::SeqCst) {
        return Err("рабочий поток умер: перекодировка больше невозможна".to_string());
    }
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

/// Выполнить действие рабочего потока так, чтобы его паника не унесла сам поток (пункт 2.5 аудита
/// 2026-12-06).
///
/// Без перехвата одна неудачная перекодировка закрывала канал: движок продолжал распознавать
/// комбинацию, в журнале честно появлялось `fired:`, а задач принимать было некому — молчание,
/// которое со стороны выглядит как сломанный хоткей. Теперь в журнале остаётся текст паники с
/// файлом и строкой, флаг [`DELIVERING`] снимает [`DeliverGuard`], и следующее нажатие работает.
///
/// `false` означает «задача запаниковала» — вызывающему это сигнал не показывать результат, но
/// поток жив, и цикл читает следующую задачу.
fn guarded(journal: &Journal, what: &'static str, body: impl FnOnce()) -> bool {
    GUARD_DEPTH.with(|depth| depth.set(depth.get() + 1));
    // `AssertUnwindSafe` нужен, потому что задачи пишут в общие `Arc<Mutex<..>>` (движок, журнал),
    // а компилятор не может доказать их согласованность после раскрытия. Мы её и не обещаем: после
    // паники движок всё равно сбрасывается через `Engine::reset`.
    let done = std::panic::catch_unwind(std::panic::AssertUnwindSafe(body)).is_ok();
    GUARD_DEPTH.with(|depth| depth.set(depth.get() - 1));
    if !done {
        journal.line(&format!("worker: паника в задаче «{what}» — поток жив"));
    }
    done
}

/// Поток хука обнаружил, что рабочий поток не принимает задачи: канал закрыт, значит поток умер
/// (пункт 2.5 аудита 2026-12-06).
///
/// Здесь только флаг и остановка цикла: процедуру низкоуровневого хука Windows снимает по таймауту,
/// если она не вернулась вовремя, поэтому файл писать нельзя. Строку в журнал кладёт либо хук
/// паники (см. [`install_panic_hook`]), либо `run()` после `join`.
fn worker_gone() {
    WORKER_DEAD.store(true, Ordering::SeqCst);
    #[cfg(windows)]
    {
        // Будим наблюдателя до своего stop_listen: если хук клавиатуры ещё не зарегистрирован
        // (поток умер на старте), одиночный сигнал никуда не уходит, и только он повторит.
        *WORKER_DIED.lock().unwrap_or_else(|p| p.into_inner()) = true;
        WORKER_DIED_CV.notify_all();
        switch_win::stop_listen();
    }
}

/// Поднять нить, которая гасит слушателя сразу, как рабочий поток умер (Этап 3.4 плана релиза).
///
/// Без неё отказ виден только на следующем нажатии хоткея: поток хука замечает закрытый канал,
/// когда пытается отправить задачу, а если перекодировка умерла до регистрации хука, нажатий
/// можно ждать сколько угодно. Ожидание на condvar дешевле опроса по таймеру: нить просыпается
/// ровно один раз и только по делу.
#[cfg(windows)]
fn spawn_worker_watch(journal: &Arc<Journal>) {
    let journal = Arc::clone(journal);
    let raised = thread::Builder::new()
        .name("worker-watch".to_string())
        .spawn(move || {
            // Отравленный мьютекс — это паника внутри такой же паники: решение не меняется,
            // наблюдатель всё равно должен попробовать остановить хук.
            let mut guard = WORKER_DIED.lock().unwrap_or_else(|p| p.into_inner());
            while !*guard {
                guard = WORKER_DIED_CV
                    .wait(guard)
                    .unwrap_or_else(|p| p.into_inner());
            }
            drop(guard);
            // Повторяем секунду: раньше нить слушателя регистрировала хук асинхронно, и первый
            // PostThreadMessage мог уйти в ещё не опубликованный id. Теперь `hook::quit` запоминает
            // просьбу сам, но повтор дешёвый, а цена ошибки — живой слушатель при мёртвом рабочем
            // потоке.
            for _ in 0..10 {
                switch_win::stop_listen();
                thread::sleep(Duration::from_millis(100));
            }
        });
    if let Err(err) = raised {
        // Наблюдатель — подстраховка, а не условие работы: без него отказ обнаружится на первом
        // нажатии, как и раньше. Молча терять его нельзя, иначе «почему не перезапустилось»
        // читается как «хоткей сломался».
        journal.line(&format!(
            "worker: наблюдатель не поднялся ({err}) — отказ виден только по нажатию"
        ));
    }
}

/// Перезапускать ли себя после смерти рабочего потока и с каким счётчиком (Этап 3.4 плана релиза).
///
/// Возвращает значение для ключа `--restarts` нового экземпляра либо `None`, если перезапусков
/// хватило. Решение вынесено из `main()`, потому что это арифметика над двумя числами, а проверять
/// её иначе как подменяя счётчик — значит гонять живой процесс, который умеет только умирать
/// по-настоящему.
#[cfg(windows)]
fn worker_restart_plan(attempts: u32, uptime: Duration) -> Option<u32> {
    let base = if uptime >= RESTART_WINDOW {
        0
    } else {
        attempts
    };
    (base < MAX_WORKER_RESTARTS).then_some(base + 1)
}

/// Какое значение служебного `--restarts` получит новый экземпляр (пункт 8 очереди плана).
///
/// Reload — действие человека, а не следствие аварии, поэтому счётчик обнуляется. Иначе две
/// вчерашние смерти рабочего потока доставались бы по argv каждой следующей копии: после
/// сохранённого хоткея ребёнок стартовал бы с `--restarts 2`, и первый же свежий отказ дал бы
/// «остаюсь выключенным, запускай вручную» без единой попытки подъёма.
///
/// Вынесено в чистую функцию: проверить это иначе как подменяя флаги — значит гонять живой
/// процесс, который умеет только умирать по-настоящему.
#[cfg(windows)]
fn child_restart_counter(reload: bool, revive: Option<u32>, inherited: u32) -> u32 {
    if reload {
        0
    } else {
        revive.unwrap_or(inherited)
    }
}

/// Запомнить журнал для паник: хук ставится один раз на процесс и контекста не получает, а
/// молчать при смерти рабочего потока — ровно тот дефект, который правим.
fn set_journal(journal: Arc<Journal>) {
    if let Ok(mut slot) = JOURNAL.lock() {
        *slot = Some(journal);
    }
}

/// Печатать панику в журнал, а не только в stderr, и поднимать [`WORKER_DEAD`], если умер рабочий
/// поток (пункт 2.5 аудита 2026-12-06).
///
/// Слушатель живёт без окна: stderr уходит в никуда, и без этой строки смерть потока, которую
/// `guarded` не перехватил, осталась бы необъяснённой. Место паники (файл и строка) приходит из
/// самого `PanicHookInfo` — воспроизводить вслепую не приходится.
fn install_panic_hook(journal: &Arc<Journal>) {
    set_journal(Arc::clone(journal));
    std::panic::set_hook(Box::new(|info| {
        let note = panic_note(info);
        let journal = JOURNAL.lock().ok().and_then(|slot| slot.clone());
        // Паника внутри `guarded` уже перехвачена, и поток её пережил: флаг поднимать нельзя, иначе
        // живая программа объявит себя мёртвой. Строку в журнал всё равно кладём — только она и
        // остаётся следом паники у процесса без окна, где stderr не читает никто.
        if GUARD_DEPTH.with(|depth| depth.get()) > 0 {
            match &journal {
                Some(journal) => journal.line(&format!("panic: {note}")),
                None => eprintln!("panic: {note}"),
            }
            return;
        }
        let dead = std::thread::current().name() == Some("worker");
        match &journal {
            Some(journal) => {
                journal.line(&format!("panic: {note}"));
                if dead {
                    // Отдельная строка, а не текст в первой: первая — механизм (что сказано в
                    // `Location`), эта — следствие для человека, читающего журнал.
                    journal.line("worker: рабочий поток умер — перекодировка больше невозможна");
                }
            }
            None => eprintln!("panic: {note}"),
        }
        if dead {
            // Флаг мало поднять: цикл хука о нём не спрашивает, и без остановки слушателя отказ
            // обнаружился бы только на следующем нажатии — то есть никогда, если поток умер на
            // старте. `worker_gone` гасит нить хука, `run()` возвращается, и дальше решает тот самый
            // перезапуск из Этапа 3.4 плана релиза.
            worker_gone();
        }
    }));
}

/// Текст паники вместе с местом, где она случилась: `panic!("…")` несёт `&str`, `panic!("{x}")` —
/// `String`, а голое `unreachable!()` не даёт ни того, ни другого в удобном виде.
fn panic_note(info: &std::panic::PanicHookInfo<'_>) -> String {
    let payload = info.payload();
    let text = match payload.downcast_ref::<&str>() {
        Some(msg) => (*msg).to_string(),
        None => payload
            .downcast_ref::<String>()
            .cloned()
            .unwrap_or_else(|| "паника без сообщения".to_string()),
    };
    match info.location() {
        Some(loc) => format!("{text} ({}:{})", loc.file(), loc.line()),
        None => text,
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
    // Шаг 1.1–1.5 утверждённой схемы: снимок буфера → Ctrl+C → сравнение → перекодировка →
    // Ctrl+V → возврат снимка. Гейт консоли отработал раньше, в потоке хука, поэтому сюда доходит
    // только фокус у обычного приложения. Действие по срабатыванию (пока это stub.exe) запускаем
    // после: перекодировка — основное, действие осталось как проверка этапа 1.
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
    #[cfg(not(windows))]
    let note = String::from("на этой платформе переключение по Caps ещё не подключено");
    journal.line(&format!("caps: {note}"));
}

/// Долгое нажатие Caps: перевернуть Caps Lock синтетическим тапом.
///
/// Тап нужен именно от нас, потому что нажатие человек реально делал, но хук его спрятал. Итог
/// тапа рабочий поток проверяет чтением состояния (`switch_win::layout::caps_state`) и пишет в
/// журнал «переключён» или «НЕ перевернулся»: чужой глобальный хук умеет съесть синтетическую Caps,
/// и по замеру 2026-12-08 на стенде с Punto Switcher это происходило молча.
fn deliver_latch(journal: &Journal) {
    #[cfg(windows)]
    let note = switch_win::layout::latch_caps();
    #[cfg(not(windows))]
    let note = String::from("на этой платформе включение Caps Lock ещё не подключено");
    journal.line(&format!("caps: {note}"));
}

/// Сменить раскладку после удачной перекодировки — тем же переключателем, который настроен в
/// Windows, а не прямой активацией языка: см. модуль `switch_win::layout`.
fn switch_recode_layout(journal: &Journal) {
    #[cfg(windows)]
    let note = switch_win::layout::switch_layout();
    #[cfg(not(windows))]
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
    #[cfg(windows)]
    {
        let held = switch_win::inject::wait_for_release(keys, Duration::from_millis(1500));
        if held.is_empty() {
            journal.line("keys: клавиши хоткея отпущены");
            return;
        }
        match switch_win::inject::force_release(&held) {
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
    #[cfg(not(windows))]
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
    #[cfg(not(windows))]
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
    let ctrl = PhysicalKey::new(KeyId::Ctrl, Side::Right);
    let letter = |c: char| PhysicalKey::new(KeyId::Char(c), Side::Any);
    let left = PhysicalKey::new(KeyId::Named(NamedKey::Left), Side::Any);
    Some(TapKeys {
        backend,
        copy: vec![ctrl, letter('c')],
        paste: vec![ctrl, letter('v')],
        word: vec![ctrl, PhysicalKey::new(KeyId::Shift, Side::Right), left],
        hold_ms,
        journal,
    })
}

impl Hotkeys for TapKeys<'_> {
    fn copy(&mut self) -> Result<(), BackendError> {
        self.journal.line("keys: отправляем Ctrl+C (правый Ctrl)");
        tap(self.backend.as_mut(), &self.copy, self.hold_ms)
    }

    fn paste(&mut self) -> Result<(), BackendError> {
        self.journal.line("keys: отправляем Ctrl+V (правый Ctrl)");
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
            .line("keys: аккорд RCtrl+RShift+← (выделение слова)");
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
                "переключение по Caps настраивается галочкой в трее, запись комбинации \
                        для него не предусмотрена"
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
    #[cfg(windows)]
    switch_win::stop_listen();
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
            "autostart" => opts.autostart = Some(value(&arg)?.to_ascii_lowercase()),
            "startlistener" => opts.start_listener = true,
            "stoplistener" => opts.stop_listener = true,
            "help" | "h" => opts.help = true,
            "sethotkey" => opts.record = Some(RuleKind::Hotkey),
            "setdoublehotkey" => opts.record = Some(RuleKind::DoubleHotkey),
            "spykeys" | "spy" => opts.spy = true,
            "signal" => opts.signal = Some(value(&arg)?),
            // Служебный ключ: его подставляет себе restart после Reload, чтобы новая копия
            // родилась уже притупленной (окно настройки в это время в фокусе).
            "pause" => opts.pause = Some(number(&arg, value(&arg)?)? as u32),
            // Служебный счётчик перезапусков: его подставляет себе `restart_self` после смерти
            // рабочего потока, чтобы цепочка «упал — поднялся — упал» имела предел.
            "restarts" => opts.restarts = number(&arg, value(&arg)?)? as u32,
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
    // --autostart — отдельный режим: он не слушает клавиатуру, не пишет конфиг и не стучится в
    // чужое окно, поэтому второй смысл в том же запуске был бы непонятен.
    if opts.autostart.is_some()
        && (opts.send.is_some()
            || opts.selftest.is_some()
            || opts.record.is_some()
            || opts.spy
            || opts.signal.is_some()
            || opts.init
            || opts.consume
            || opts.pause.is_some())
    {
        return Err("--autostart не совмещается ни с одним другим действием".into());
    }
    if let Some(mode) = &opts.autostart
        && !matches!(mode.as_str(), "on" | "off" | "off-mine" | "status")
    {
        return Err(format!(
            "--autostart: нужно on, off, off-mine или status, получено {mode:?}"
        ));
    }
    // --start-listener — одноразовый лаунчер: ни слушать, ни писать, ни стучаться в чужое окно в
    // этом запуске нечего, а молча проигнорированный второй ключ выглядел бы как выполненное дело.
    if opts.start_listener
        && (opts.send.is_some()
            || opts.selftest.is_some()
            || opts.record.is_some()
            || opts.spy
            || opts.signal.is_some()
            || opts.autostart.is_some()
            || opts.init
            || opts.consume
            || opts.pause.is_some()
            || opts.restarts > 0)
    {
        return Err("--start-listener не совмещается ни с одним другим действием".into());
    }
    // --stop-listener — одноразовое снятие чужого процесса: свой запуск в том же вызове означал бы
    // «снял и поднял», а установщик зовёт ровно одно действие за раз.
    if opts.stop_listener
        && (opts.send.is_some()
            || opts.selftest.is_some()
            || opts.record.is_some()
            || opts.spy
            || opts.signal.is_some()
            || opts.autostart.is_some()
            || opts.init
            || opts.consume
            || opts.pause.is_some()
            || opts.restarts > 0
            || opts.start_listener)
    {
        return Err("--stop-listener не совмещается ни с одним другим действием".into());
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
    // Тот же смысл у счётчика перезапусков: одноразовые режимы перезапускать себя не могут, и
    // набранное вручную `--restarts 5` означало бы «я потом сдамся», чего человек не просил.
    if opts.restarts > 0
        && (opts.send.is_some()
            || opts.selftest.is_some()
            || opts.record.is_some()
            || opts.spy
            || opts.signal.is_some()
            || opts.init)
    {
        return Err("--restarts работает только у слушателя".into());
    }
    Ok(opts)
}

fn usage() -> &'static str {
    "\
qexSwitcher — переключатель раскладки по горячим клавишам (аналог Punto Switcher)

Использование:
  switch [--config <файл>]                 слушать клавиши
  switch --help                            эта справка
  switch --start-listener                  поднять слушателя отсоединённо и дождаться, пока он
                                           подтвердит запуск (для установщика: MSI ждёт завершения
                                           прямого ребёнка)
  switch --stop-listener                   снять работающего слушателя и выйти только когда
                                           процесса уже нет (для установщика: до InstallValidate)
  switch --set-hotkey                      записать одинарную комбинацию и сохранить в конфиг
  switch --set-double-hotkey               записать клавишу для двойного нажатия
  switch --signal reload                   сказать работающему слушателю перечитать конфиг
  switch --signal takeover                 попросить работающий слушатель штатно выгрузиться; то же
                                           делает запуск новой копии программы — прежний экземпляр
                                           уходит сам, а после двух секунд ожидания снимается
                                           принудительно
  switch --signal pause                    притупить перекодировку (это делает окно настройки, когда
                                           оно в фокусе: наши Ctrl+C/Ctrl+V не должны лететь в окно)
  switch --signal resume                   разбудить перекодировку после окна
  switch --send \"ctrl+shift\" [--count 2]     отправить комбинацию в систему (проверка)
  switch --selftest \"rctrl\" --count 2        слушать и сразу отправить самому себе
  switch --selftest \"\"                       то же, но с комбинацией из конфига. Живого слушателя
                                           режим не вытесняет: сначала switch --stop-listener, для
                                           работающей копии — --send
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
  switch --autostart status                  показать значение автозапуска в реестре
  switch --autostart on                      запускать ЭТУ копию при входе в систему
  switch --autostart off                     снять запись автозапуска
  switch --autostart off-mine                снять запись, только если она указывает на ЭТУ копию;
                                             чужой путь (портативная копия) остаётся — этим ключом
                                             пользуется установщик при удалении

Регистр и вид ключа не важны: --set-hotkey, --SetHotKey и --set_hotkey — один ключ.
Ключ --config <файл> принимают все режимы: без него конфиг ищется рядом с exe.
Служебные --pause <pid> и --restarts <n> программа подставляет себе сама при перезапуске.

Запись (--set-hotkey): программа показывает каждую нажатую клавишу, затем просит подтвердить
сохранение. Меняется только одно поле файла, остальные настройки и порядок ключей остаются.
Esc до первого нажатия и Ctrl+C отменяют без записи в файл.

Меню правого клика по иконке: «Назначить одиночный хоткей», «Назначить двойной хоткей», галочки
«Менять раскладку по Caps», «Менять раскладку при перекодировке», «Умная замена» и «Запускать при
входе в систему», «Выход».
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

Автозапуск (--autostart) — одно строковое значение `qexSwitcher` в
`HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Run`: его видно в «Диспетчере задач →
Автозагрузка», и человек снимает его сам без админских прав. Планировщик не нужен: switch.exe собран
GUI-подсистемой, поэтому окно при входе не мелькает. Пишется путь ТОГО запуска, который автозапуск
включил: копия из другой папки переводит запись на себя, а `status` после переноса показывает её
устаревшей и подсказывает команду. Та же галочка есть в меню правого клика по иконке — она снимает
и чужой путь тоже, потому что «выключено» должно означать «при входе не запускается ничего».
`status` никогда ничего не пишет.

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
Действие из конфига (stub.exe) запускается после перекодировки.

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
  settings_seen          отметка «окно настройки уже показывали»: пока false, первый запуск после
                         установки открывает его сам, а трей ставит true сразу после открытия
                         (по умолчанию false)
  action / double_action program + args + env, запускается по срабатыванию
"
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc;
    use std::thread;

    use switch_core::journal::Journal;

    #[cfg(windows)]
    use super::{
        Ack, Duration, Path, ack_step, ack_text, child_restart_counter, wait_for_ack,
        worker_restart_plan,
    };
    use super::{Arc, Options, RuleKind, acquire_listener, guarded, parse_args, takeover_refusal};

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
        assert!(!flags(&[]).init);
        assert!(flags(&[]).record.is_none());
        let path = flags(&["--config", "a.json"])
            .config
            .expect("--config сохраняет путь");
        assert!(path.ends_with("a.json"));
    }

    #[test]
    fn restarts_key_counts_for_the_listener_only() {
        // Счётчик — служебный: его подставляет себе `restart_self`. Слушателю он разрешён, а
        // одноразовому режиму не нужен: там сдаваться позже некому.
        assert_eq!(flags(&["--restarts", "2"]).restarts, 2);
        assert_eq!(flags(&[]).restarts, 0);
        for args in [
            ["--send", "ctrl+shift", "--restarts", "1"].as_slice(),
            ["--selftest", "rctrl", "--restarts", "1"].as_slice(),
            ["--init", "--restarts", "1"].as_slice(),
        ] {
            let err = match parse_args(args.iter().map(|s| s.to_string())) {
                Ok(_) => panic!("{args:?}: --restarts только слушателю"),
                Err(err) => err,
            };
            assert!(err.contains("--restarts"), "{err}");
        }
    }

    #[test]
    #[cfg(windows)]
    fn death_of_the_worker_restarts_the_listener_a_bounded_number_of_times() {
        // Этап 3.4 плана релиза: поток перекодировки умер — слушатель поднимает копию себя, но
        // цепочка ограничена, иначе отказ превратился бы в мигающий значок в лотке.
        let short = Duration::from_secs(5);
        let long = Duration::from_secs(601);
        assert_eq!(worker_restart_plan(0, short), Some(1));
        assert_eq!(worker_restart_plan(1, short), Some(2));
        assert_eq!(worker_restart_plan(2, short), None);
        // Прожил дольше окна — счётчик обнуляется: вчерашняя авария не должна съедать сегодняшнюю.
        assert_eq!(worker_restart_plan(2, long), Some(1));
    }

    #[test]
    #[cfg(windows)]
    fn reload_from_a_human_leaves_the_child_a_full_restart_budget() {
        // Пункт 8 очереди плана: раньше Reload переносил счётчик в ребёнка как есть, и после двух
        // отказов подряд любое сохранение конфига рождало слушателя с исчерпанным потолком.
        assert_eq!(child_restart_counter(true, None, 2), 0);
        // Даже если отказ потока случился в том же процессе, воля человека приоритетнее.
        assert_eq!(child_restart_counter(true, Some(1), 2), 0);
        // Без Reload — как считал наблюдатель, а если он отказал, остаётся унаследованное значение.
        assert_eq!(child_restart_counter(false, Some(1), 0), 1);
        assert_eq!(child_restart_counter(false, None, 2), 2);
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
    fn autostart_takes_one_of_four_words() {
        // Значение человек набирает руками, поэтому режим принимает ровно четыре слова и приводит
        // их к нижнему регистру: «ON» и «on» — одна команда.
        assert_eq!(
            flags(&["--autostart", "ON"]).autostart.as_deref(),
            Some("on")
        );
        assert_eq!(
            flags(&["--autostart", "status"]).autostart.as_deref(),
            Some("status")
        );
        // off-mine — режим установщика: снять только свою запись, чужую не трогать.
        assert_eq!(
            flags(&["--autostart", "OFF-MINE"]).autostart.as_deref(),
            Some("off-mine")
        );
        let err = parse_args(["--autostart"].iter().map(|s| s.to_string()))
            .err()
            .expect("--autostart без значения — ошибка");
        assert!(err.contains("--autostart"), "{err}");
        let err = parse_args(["--autostart", "now"].iter().map(|s| s.to_string()))
            .err()
            .expect("четвёртого слова нет");
        assert!(err.contains("--autostart"), "{err}");
        let err = parse_args(
            ["--autostart", "on", "--set-hotkey"]
                .iter()
                .map(|s| s.to_string()),
        )
        .err()
        .expect("реестр и запись хоткея в одном запуске — непонятно, что делать");
        assert!(err.contains("--autostart"), "{err}");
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
    fn start_listener_is_a_one_shot_launcher() {
        // Ключ установщика: поднимает слушателя и выходит сразу. Второй смысл в том же запуске
        // был бы молча проигнорирован, а MSI дожидается ровно этот короткий процесс.
        assert!(flags(&["--start-listener"]).start_listener);
        assert!(flags(&["--Start_Listener"]).start_listener);
        for extra in [
            ["--send", "ctrl+shift"].as_slice(),
            ["--signal", "reload"].as_slice(),
            ["--autostart", "on"].as_slice(),
            ["--set-hotkey"].as_slice(),
            ["--pause", "123"].as_slice(),
        ] {
            let mut args = vec!["--start-listener"];
            args.extend_from_slice(extra);
            let err = parse_args(args.iter().map(|s| s.to_string()))
                .err()
                .unwrap_or_else(|| panic!("{args:?} должны отклоняться"));
            assert!(
                err.contains("--start-listener"),
                "сообщение про {args:?}: {err}"
            );
        }
    }

    #[cfg(windows)]
    #[test]
    fn ack_answers_only_for_our_own_window() {
        let pid = 4242;
        assert_eq!(
            ack_step(pid, Some(pid), false, None),
            Some(Ack::Up),
            "своё окно приёмника — это подтверждение запуска"
        );
        assert_eq!(
            ack_step(pid, Some(7), false, None),
            None,
            "чужое окно того же класса ответа не даёт: FindWindowExW отдаёт одно из совпадений"
        );
        assert_eq!(
            ack_step(pid, None, false, None),
            None,
            "окна ещё нет — ждать дальше"
        );
        assert_eq!(
            ack_step(pid, None, true, Some(1)),
            Some(Ack::Gone(Some(1))),
            "ребёнок вышел с кодом — это отказ run(), а не успех"
        );
        assert_eq!(
            ack_step(pid, None, true, None),
            Some(Ack::Gone(None)),
            "вышел без сохранённого кода"
        );
        assert_eq!(
            ack_step(pid, Some(pid), true, Some(1)),
            Some(Ack::Up),
            "своё окно важнее кода возврата: если окно наше, процесс жив и слушает"
        );
    }

    #[cfg(windows)]
    #[test]
    fn ack_wait_ends_at_the_ceiling_or_at_the_first_answer() {
        let mut calls = 0;
        let ack = wait_for_ack(
            Duration::from_millis(200),
            Duration::from_millis(20),
            || {
                calls += 1;
                None
            },
        );
        assert_eq!(
            ack,
            Ack::Timeout,
            "без ответа потолок обязан закончиться отказом"
        );
        assert!(
            calls >= 2,
            "опросов должно быть больше одного, было {calls}"
        );

        let mut calls = 0;
        let ack = wait_for_ack(Duration::from_secs(5), Duration::from_millis(20), || {
            calls += 1;
            (calls == 3).then_some(Ack::Gone(Some(1)))
        });
        assert_eq!(ack, Ack::Gone(Some(1)), "ответ на третий опрос");
        assert_eq!(calls, 3, "после ответа цикл не крутится дальше");
    }

    #[cfg(windows)]
    #[test]
    fn ack_text_does_not_promise_more_than_was_checked() {
        let journal = Path::new(r"C:\Program Files\qexSwitcher\switch.log");
        let up = ack_text(4242, &Ack::Up, Duration::from_secs(10), journal);
        assert!(up.contains("4242") && up.contains("окно сигналов"), "{up}");
        assert!(
            !up.contains("хук"),
            "хук ставится позже окна приёмника, и обещать перехват нельзя: {up}"
        );
        let gone = ack_text(4242, &Ack::Gone(Some(1)), Duration::from_secs(10), journal);
        assert!(
            gone.contains("кодом 1") && gone.contains("switch.log"),
            "{gone}"
        );
        let timeout = ack_text(4242, &Ack::Timeout, Duration::from_secs(10), journal);
        assert!(
            timeout.contains("10 с") && timeout.contains("switch.log"),
            "{timeout}"
        );
    }

    #[test]
    fn stop_listener_is_a_one_shot_stopper() {
        // Ключ установщика: снимает слушателя и ждёт конца процесса. Второй смысл в том же
        // запуске был бы молча проигнорирован, а MSI зовёт ровно одно действие за раз.
        assert!(flags(&["--stop-listener"]).stop_listener);
        assert!(flags(&["--Stop_Listener"]).stop_listener);
        for extra in [
            ["--send", "ctrl+shift"].as_slice(),
            ["--signal", "takeover"].as_slice(),
            ["--autostart", "off-mine"].as_slice(),
            ["--start-listener"].as_slice(),
            ["--set-hotkey"].as_slice(),
            ["--pause", "123"].as_slice(),
        ] {
            let mut args = vec!["--stop-listener"];
            args.extend_from_slice(extra);
            let err = parse_args(args.iter().map(|s| s.to_string()))
                .err()
                .unwrap_or_else(|| panic!("{args:?} должны отклоняться"));
            assert!(
                err.contains("--stop-listener"),
                "сообщение про {args:?}: {err}"
            );
        }
    }

    #[test]
    fn selftest_never_evicts_the_live_listener() {
        // Пункт 1.4 аудита 2026-12-08: раньше --selftest шёл через вытеснение, снимал живую копию,
        // а нить-инжектор завершала процесс — после «диагностики» клавиши оставались без слушателя.
        // Ключ имени берём тестовый: боевое имя в этот момент держит рабочая копия на машине, и
        // трогать её из теста нельзя.
        let name = "Local\\QEX.Switch.test.selftest-claim";
        let journal = Journal::console_only(false);
        let live =
            acquire_listener(&journal, name, false).expect("свободное имя режим берёт на себя");
        let err = acquire_listener(&journal, name, false)
            .expect_err("занятое имя обязано отказать, а не вытеснять хозяина");
        assert!(err.contains("selftest"), "причина помечена режимом: {err}");
        // Хозяин не пострадал: имя всё ещё занято тем же охранником, а не снято из вежливости.
        assert!(
            switch_win::instance::acquire(name).is_err(),
            "после отказа имя остаётся занятым"
        );
        drop(live);
        drop(
            acquire_listener(&journal, name, false).expect("после освобождения имя снова свободно"),
        );
    }

    #[test]
    fn selftest_refusal_names_a_way_out_for_each_holder() {
        // Живому слушателю можно предложить штатный уход и проверку рядом (--send); тому, кто
        // держит имя без окна, --stop-listener не поможет — слушать некому, нужно снять процесс.
        let live = takeover_refusal("мьютекс занят", Some(4242));
        assert!(live.contains("pid 4242"), "отказ называет хозяина: {live}");
        assert!(
            live.contains("--send"),
            "живую копию есть чем проверить: {live}"
        );
        assert!(
            live.contains("--stop-listener"),
            "и есть как освободить место: {live}"
        );
        assert!(
            live.contains("мьютекс занят"),
            "системная причина сохранена: {live}"
        );
        let stale = takeover_refusal("мьютекс занят", None);
        assert!(
            stale.contains("switch.exe"),
            "остаток снимается процессом: {stale}"
        );
        assert!(
            !stale.contains("pid "),
            "несуществующий pid выдумывать нельзя: {stale}"
        );
    }

    #[test]
    fn a_panicking_task_does_not_take_the_worker_down() {
        // Пункт 2.5 аудита 2026-12-06: без перехвата первая же паника закрывала канал, и хук
        // ставил задачи в пустоту — «программа не работает» при живом слушателе. Здесь ровно та
        // форма, которой пользуется рабочий цикл: задача паникует, цикл должен прочитать следующую.
        let journal = Journal::console_only(false);
        let done = Arc::new(AtomicUsize::new(0));
        let worker_done = Arc::clone(&done);
        // Имя «worker» — не косметика: по нему хук паники опознаёт рабочий поток.
        let handle = thread::Builder::new()
            .name("worker".to_string())
            .spawn(move || {
                let (tx, rx) = mpsc::channel::<u8>();
                tx.send(1).unwrap();
                tx.send(2).unwrap();
                drop(tx);
                while let Ok(n) = rx.recv() {
                    if n == 1 {
                        assert!(
                            !guarded(&journal, "первая задача", || panic!("вот так")),
                            "паникнувшая задача обязана вернуть false"
                        );
                    } else {
                        guarded(&journal, "вторая задача", || {
                            worker_done.fetch_add(1, Ordering::SeqCst);
                        });
                    }
                }
            })
            .unwrap();
        // `join` с Err — это унесённая паникой нить: значит `guarded` не перехватил задачу.
        assert!(
            handle.join().is_ok(),
            "рабочий поток обязан пережить панику задачи"
        );
        assert_eq!(
            done.load(Ordering::SeqCst),
            1,
            "следующая задача обязана исполниться"
        );
    }

    #[test]
    fn a_healthy_task_reports_no_panic() {
        // Обратная сторона: `guarded` не должен придумывать панику там, где её нет, — иначе
        // «поток жив, продолжаем» заполонило бы журнал.
        let journal = Journal::console_only(false);
        let hits = Arc::new(AtomicUsize::new(0));
        let body_hits = Arc::clone(&hits);
        assert!(
            guarded(&journal, "штатная задача", move || {
                body_hits.fetch_add(1, Ordering::SeqCst);
            }),
            "штатная задача обязана вернуться true"
        );
        assert_eq!(
            hits.load(Ordering::SeqCst),
            1,
            "тело вызывается ровно один раз"
        );
    }
}
