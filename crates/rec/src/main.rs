//! switch-record: слушает клавиатуру и пишет ход записи комбинации в stdout.
//!
//! Окно настройки (`switch-ui.exe`) больше не ставит низкий хук сам: в процессе с вебвью он не
//! вызывается, а пока стоит — не отдаёт события никому ниже по цепи (замер 2026-12-06 в этапе
//! `feat/tauri-record-window`). Здесь только то, что не должно жить в процессе окна: подписка на
//! `WH_KEYBOARD_LL`, состояние записи из `switch_core::record` и поток событий в пайп.
//!
//! Как это выглядит с другой стороны пайпа:
//! * окно пишет в наш `stdin` строки-команды; закрытый поток (`EOF`) означает «окно умерло» —
//!   это единственная проверка живости родителя, которая одинаково работает в Windows, macOS и
//!   Linux, поэтому никаких Win32-объектов здесь нет;
//! * мы пишем в `stdout` по одной строке протокола на событие (`switch_core::record_ipc`);
//! * если окно исчезло, не дождавшись итога, перехват снимает выход из процесса: система убирает
//!   низкий хук вместе с ним. Это же делает безопасной любую нашу ошибку — человек не остаётся с
//!   мёртвой клавиатурой.
//!
//! Ручной запуск из `cmd` тоже работает и полезен для проверки без окна: `prepare_stdio` цепляет
//! нас к родительской консоли, и строки протокола видно своими глазами.

// Как у слушателя: никакого окна консоли по двойному клику. Потоки готовит `prepare_stdio`.
#![cfg_attr(windows, windows_subsystem = "windows")]

use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use switch_core::journal::Journal;
use switch_core::record::{self, Capture, Recorded};
use switch_core::record_ipc::{self, Event};

/// Сколько миллисекунд держать перехват, если человек ничего не нажал. Общий таймаут ядра
/// (`record::WAIT_TIMEOUT_MS`) — две минуты, и столько с живым `Capture::Consume` никто не должен
/// ходить: на практике окно само снимает запись по потере фокуса, а сторож — страховка на случай,
/// когда процесс пережил окно.
const DEFAULT_LIMIT_MS: u64 = 30_000;

/// «Нас отменили»: команда `cancel` из окна или закрытый поток команд.
///
/// Нужен именно флаг, а не только пост `WM_QUIT`: между `SetWindowsHookExW` и первым `GetMessageW`
/// очереди сообщений у потока слушателя ещё нет, и остановка в этот миг уходит в пустоту.
static CANCELLED: AtomicBool = AtomicBool::new(false);

/// Итоговая строка уже ушла в пайп.
///
/// Закончить запись могут три места почти одновременно: главный поток (человек отпустил клавиши),
/// поток команд (окно отменил или умер) и сторож (прошёл лимит). Окно же ждёт ровно один финал, и
/// второй итог после `done` выглядел бы как «комбинация, потом отмена». Кто первый — тот и прав:
/// отмена, пришедшая в тот же миг, что и готовая комбинация, для окна важнее.
static FINAL_SENT: AtomicBool = AtomicBool::new(false);

struct Options {
    /// 0 — не сторожить, положиться только на общий таймаут ядра и на окно.
    limit_ms: u64,
    journal: Option<PathBuf>,
    help: bool,
}

fn main() -> ExitCode {
    let opts = read_args();
    // Самый первый вызов, как у слушателя: у GUI-процесса может не быть валидных стандартных
    // рук, а паника в процессе, держащем перехват всей клавиатуры, — худший из исходов.
    switch_win::console::prepare_stdio();

    let journal_path = opts.journal.unwrap_or_else(default_journal_path);
    // `mirror: false`: зеркало журнала идёт в `stderr`, и окно вправе слить его со `stdout`, а
    // там поток протокола читается построчно — лишние строки в нём не нужны.
    let journal = Arc::new(Journal::open(journal_path, false).expect("журнал рекордера не открыт"));
    if opts.help {
        // Справка — в `stderr`: в `stdout` живёт протокол, и текст помощи окно прочитало бы как
        // события записи.
        eprint!("{}", help());
        return ExitCode::SUCCESS;
    }
    journal.line(&format!(
        "rec: старт pid {}, лимит {} мс, журнал {}",
        std::process::id(),
        opts.limit_ms,
        journal.path().display()
    ));

    // Команды окна читаем в отдельном потоке: `record` блокирует главный до конца записи.
    std::thread::spawn({
        let journal = Arc::clone(&journal);
        move || watch_commands(journal)
    });
    if opts.limit_ms > 0 {
        std::thread::spawn({
            let journal = Arc::clone(&journal);
            let limit = opts.limit_ms;
            move || watchdog(journal, limit)
        });
    }

    // `ready` до установки хука честна: процесс жив и ставит его прямо сейчас. Если хук не
    // встанет, `record` вернёт `Failed` в первую же миллисекунду, и окно увидит `error`.
    if !emit(
        &journal,
        &Event::Ready {
            pid: std::process::id(),
        },
    ) {
        journal.line("rec: пайп закрыт до старта — окно уже ушло, записи не будет");
        return ExitCode::SUCCESS;
    }

    let outcome = record::record(
        &mut switch_win::hook::KeyboardHook::new(),
        switch_win::hook::quit,
        // Нажатия прячем от приложений: иначе та самая комбинация, которую человек только что
        // назначил, уйдёт слушателю как горячая клавиша и программе в фокусе.
        Capture::Consume,
        &mut |note| {
            // Окно закрылось посреди нажатия. Снимаем хук тем же способом, каким это делает сам
            // `record`, и дальше процесс добирается до выхода по потоку команд.
            if let Some(event) = record_ipc::from_note(&note)
                && !emit(&journal, &event)
            {
                journal.line("rec: пайп закрыт во время записи, снимаем хук");
                switch_win::hook::quit();
            }
        },
    );

    // Одна строка о записи целиком: итог, сколько раз Windows реально вошла в процедуру хука и
    // сколько жил цикл сообщений. Без последней пары «никто не нажимал» и «слушатель умер в первую
    // миллисекунду» выглядят в журнале одинаково.
    let (pump_exit, pump_err, pump_from, pump_to) = switch_win::hook::pump_state();
    journal.line(&format!(
        "rec: итог {outcome:?}, отмена {}, хук вызван {} раз, цикл жил {} мс (выход {pump_exit}, ошибка {pump_err})",
        CANCELLED.load(Ordering::SeqCst),
        switch_win::hook::call_count(),
        pump_to.saturating_sub(pump_from),
    ));

    // Нас отменили — значит итог «отменено», даже если в буфере записи что-то осталось: окно
    // закрылось, потеряло фокус или нажало «Стоп», и показывать ему половину комбинации нельзя.
    let final_event = if CANCELLED.load(Ordering::SeqCst) {
        Event::Cancel
    } else {
        match &outcome {
            // «Хук не вызван ни разу» — это не «человек ничего не нажимал», а «нам не отдали
            // клавиатуру». Разница видна только по счётчику вызовов процедуры хука, а он живёт
            // здесь, в процессе-рекордере, поэтому уезжает в окно текстом внутри `timeout`.
            Recorded::TimedOut if switch_win::hook::call_count() == 0 => {
                let (exit, err, from, to) = switch_win::hook::pump_state();
                Event::Timeout(Some(format!(
                    "хук не вызван ни разу, цикл жил {} мс (выход {exit}, ошибка {err})",
                    to.saturating_sub(from)
                )))
            }
            other => record_ipc::from_recorded(other),
        }
    };
    emit_final(&journal, &final_event);
    match outcome {
        Recorded::Failed(_) => ExitCode::FAILURE,
        _ => ExitCode::SUCCESS,
    }
}

/// Одна строка протокола в `stdout`. `false` — писать некуда: окно закрыло пайп.
fn emit(journal: &Journal, event: &Event) -> bool {
    let line = event.encode();
    journal.line(&format!("rec: → {line}"));
    let mut out = io::stdout();
    // Перевод строки обязателен: читатель разбирает поток построчно. `Stdout` в Rust буферизуется
    // по строкам, но `flush` здесь нарочно есть — он стоит микросекунды, а индикатор записи должен
    // обновляться в тот же миг, когда человек нажал клавишу.
    if writeln!(out, "{line}").is_err() {
        return false;
    }
    out.flush().is_ok()
}

/// Финальная строка потока: уходит одна, сколько бы путей не попытались её написать.
fn emit_final(journal: &Journal, event: &Event) {
    if FINAL_SENT.swap(true, Ordering::SeqCst) {
        journal.line(&format!(
            "rec: итог уже отправлен, вторая финальная строка {:?} не идёт",
            event.encode()
        ));
        return;
    }
    let _ = emit(journal, event);
}

/// Читает команды окна из `stdin` до конца потока и выходит из процесса.
///
/// `EOF` — единственный признак того, что родителя больше нет, доступный без платформенного кода:
/// `read_line` вернул 0 байт, когда окно закрыло пайп (умерло, убило нас, нас снял диспатчер
/// задач). Для будущего macOS/Linux этот же код работает без изменений.
fn watch_commands(journal: Arc<Journal>) {
    let stdin = io::stdin();
    let mut lines = stdin.lock().lines();
    loop {
        // `Lines` как итератор: `None` — это `EOF`, то есть родитель закрыл пайп.
        match lines.next() {
            None => {
                journal.line("rec: поток команд закрыт (окно ушло)");
                break;
            }
            Some(Ok(line)) => {
                journal.line(&format!("rec: ← {:?}", line));
                if line.trim() == record_ipc::CMD_CANCEL {
                    journal.line("rec: окно просит отменить запись");
                    break;
                }
                // Неизвестную команду игнорируем, а не закрываемся: окно и рекордер обновляются
                // раздельно, и команда из будущей версии не должна ломать запись сегодня.
            }
            Some(Err(err)) => {
                journal.line(&format!("rec: ошибка чтения команд: {err}"));
                break;
            }
        }
    }
    CANCELLED.store(true, Ordering::SeqCst);
    shutdown(&journal, &Event::Cancel, "отмена");
}

/// Снимает перехват по своему лимиту, если запись всё ещё идёт.
fn watchdog(journal: Arc<Journal>, limit_ms: u64) {
    std::thread::sleep(Duration::from_millis(limit_ms));
    if !switch_win::hook::is_listening() {
        // Запись закончилась сама (или ещё не начиналась по-настоящему) — не мешаем процессу
        // выйти по своей логике и не пишем в пайп второй итог.
        return;
    }
    journal.line(&format!("rec: сторож: прошло {limit_ms} мс, снимаем хук"));
    // Именно `timeout`, а не `cancel`: человек не отменял, нажатий не было. Ноль вызовов процедуры
    // хука добавляем в текст: «не нажимали» и «нам не отдали клавиатуру» надо различать глазами.
    let blind = switch_win::hook::call_count() == 0;
    shutdown(
        &journal,
        &Event::Timeout(Some(format!(
            "нажатий не было за {limit_ms} мс{}",
            if blind {
                ", хук не вызван ни разу"
            } else {
                ""
            }
        ))),
        "лимит ожидания",
    );
}

/// Остановить слушателя и закончить процесс. Никогда не возвращается.
///
/// Порядок такой, а не «сразу `exit`», по двум причинам: сначала надо успеть сказать окну итог
/// (ему ещё нужно снять индикатор), и сначала надо отдать `WM_QUIT` потоку хука — иначе
/// присоединение внутри `record` может зависнуть, а с ним и выход.
///
/// Выход из процесса — не формальность, а гарантия: вместе с процессом система снимает низкий
/// хук, поэтому ни одна наша ошибка (слушатель не встал, пост ушёл в пустоту, окно пропало) не
/// оставляет человека с перехваченной клавиатурой.
fn shutdown(journal: &Journal, final_event: &Event, reason: &str) -> ! {
    for _ in 0..15 {
        if !switch_win::hook::is_listening() {
            break;
        }
        switch_win::hook::quit();
        std::thread::sleep(Duration::from_millis(20));
    }
    emit_final(journal, final_event);
    journal.line(&format!("rec: выход ({reason})"));
    std::process::exit(0);
}

/// Журнал рядом с исполняемым файлом — как у слушателя, чтобы все файлы стенда лежали в одной
/// папке. Если путь к себе неизвестен, пишем во временную: молчаливая потеря диагностики хуже,
/// чем журнал в чужой папке.
fn default_journal_path() -> PathBuf {
    let name = "switch-record.log";
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf))
        .map(|dir| dir.join(name))
        .unwrap_or_else(|| std::env::temp_dir().join(name))
}

fn read_args() -> Options {
    let mut opts = Options {
        limit_ms: DEFAULT_LIMIT_MS,
        journal: None,
        help: false,
    };
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        // `value` читает следующий аргумент; отсутствие значения — не ошибка, а «как по умолчанию».
        let mut value = || args.next().map(PathBuf::from);
        match arg.as_str() {
            "--limit" => {
                if let Some(raw) = value() {
                    opts.limit_ms = raw.to_string_lossy().parse().unwrap_or(DEFAULT_LIMIT_MS);
                }
            }
            "--journal" => opts.journal = value(),
            "--help" | "-h" => opts.help = true,
            _ => {}
        }
    }
    opts
}

fn help() -> &'static str {
    "\
switch-record: записывает одну комбинацию и печатает ход записи в stdout.

Используется окном настройки (`switch-ui.exe`) как отдельный процесс: низкий хук \
клавиатуры в процессе с вебвью не вызывается, поэтому слушает здесь, а окно только \
читает строки протокола.

Ключи:
  --limit <мс>   через сколько снять перехват, если нажатий не было (по умолчанию 30000, 0 — выключить)
  --journal <путь>  куда писать журнал (по умолчанию рядом с switch-record.exe)
  -h, --help     эта справка (в stderr: stdout занят протоколом)

Строки stdout: ready<TAB>pid, key<TAB>ЛевыйShift, unkey<TAB>…, capped, done<TAB>LCtrl+RCtrl, \
cancel, timeout, error<TAB>текст. Команда stdin: cancel.
"
}
