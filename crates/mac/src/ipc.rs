//! Сигналы «в работающий слушатель» через доменный сокет в каталоге программы.
//!
//! Набор тот же, что и в `crates/win`, и по тем же причинам. Конфиг читается один раз при старте, а
//! записывает его отдельный запуск той же программы (`switch --set-hotkey`, окно настроек) — без
//! сигнала человеку приходится самому искать иконку и перезапускать слушателя. Второй случай —
//! запуск новой копии: прежняя обязана штатно выгрузиться, иначе замок экземпляра не освободится, а
//! `kill -9` оставит журнал недописанным. Третий — окно настройки просит притупить перекодировку,
//! пока оно живо ([`Signal::Pause`]), и сообщает свой pid, за которым слушатель потом следит.
//!
//! Почему сокет, а не `kill(pid, SIGUSR1)`. Сигнал не несёт данных: по одному номеру не различить
//! Reload и Pause, и не узнать pid отправителя, а он нужен и в журнале, и для сторожа окна. Номер
//! приёмника пришлось бы брать из файла — а это тот же сокет, только без проверки автора.
//!
//! Почему не FIFO в том же каталоге. У именованного канала нет способа узнать, кто пишет: любой
//! локальный процесс открыл бы запись и «перезагрузил» конфиг. У сокета есть [`libc::getpeereid`], и
//! мы сверяем uid до разбора байтов.
//!
//! Порядок вызовов: [`spawn`] поднимается только после того, как процесс занял замок экземпляра
//! ([`crate::instance::acquire`]). Иначе два слушателя поочерёди перетирали бы сокетный файл друг
//! друга, и сигналы уходили бы не туда.

use std::ffi::CString;
use std::os::fd::RawFd;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use switch_core::config::support_dir;
use switch_core::journal::Journal;

/// Имя сокета в каталоге программы.
const SOCK: &str = "switch.sock";

/// Байт сигнала плюс pid отправителя.
const BODY_LEN: usize = 1 + size_of::<u32>();

/// Как часто приёмник просыпается, чтобы проверить просьбу выйти.
const ACCEPT_POLL_MS: i32 = 100;

/// Сколько ждём тело сообщения от принятого соединения. Нужно, чтобы подключение, которое ничего не
/// написало, не подвесило приёмник: без лимита один локальный процесс смог бы выключить Reload,
/// Pause и Resume, просто открыв сокет и молча держя его.
const BODY_WAIT_MS: u64 = 200;

/// Что именно просим сделать у работающего слушателя.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Signal {
    /// Конфиг перезаписан нашей же утилитой — перечитать и пересобрать правила.
    Reload,
    /// Запустилась новая копия: прежняя обязана штатно выйти и освободить замок слушателя.
    Takeover,
    /// Открылось окно настройки — притупить перекодировку, пока окно живо.
    Pause,
    /// Окно настройки закрылось — снять [`Signal::Pause`].
    Resume,
    /// Притупить перекодировку по команде человека: в отличие от [`Signal::Pause`] смерть
    /// приславшего процесса паузу не снимает — только [`Signal::Resume`] или перезапуск.
    ///
    /// `switch --signal pause` из терминала жил ровно до следующего шага сторожа: просителя уже
    /// нет, и пауза снималась сама. Замер 2026-12-07 на мини — `Pause` в 12:30:52.908, «мертво» в
    /// 12:30:53.914. Для человека ключ выглядел сломанным.
    Mute,
}

impl Signal {
    /// Номер сигнала в однобайтовом заголовке. Ноль не используем: при обрезанном сообщении в буфере
    /// лежит ноль, и он обязан читаться как «мусор», а не как валидный сигнал.
    fn code(self) -> u8 {
        match self {
            Signal::Reload => 1,
            Signal::Takeover => 2,
            Signal::Pause => 3,
            Signal::Resume => 4,
            Signal::Mute => 5,
        }
    }

    fn from_code(code: u8) -> Option<Self> {
        match code {
            1 => Some(Signal::Reload),
            2 => Some(Signal::Takeover),
            3 => Some(Signal::Pause),
            4 => Some(Signal::Resume),
            5 => Some(Signal::Mute),
            _ => None,
        }
    }
}

/// Обработчик сигналов. Второй аргумент — pid процесса, приславшего сигнал: без него в журнале две
/// перезагрузки конфига выглядят одинаково, а для `Pause` это ещё и pid окна, за которым слушатель
/// следит.
type Handler = Arc<dyn Fn(Signal, u32) + Send + Sync + 'static>;

static HANDLER: Mutex<Option<Handler>> = Mutex::new(None);

/// Нить приёмника: нужна, чтобы [`shutdown`] дождался снятия сокета — иначе следующий экземпляр
/// поднялся бы поверх нашего ещё живого файла.
static WORKER: Mutex<Option<JoinHandle<()>>> = Mutex::new(None);

/// Просьба приёмнику выйти. В Windows для этого есть `WM_QUIT`, который постится в очередь потока;
/// здесь приёмник сам просыпается по таймауту [`ACCEPT_POLL_MS`], поэтому задержка выхода — до 100 мс.
static QUIT: AtomicBool = AtomicBool::new(false);

/// Запустить приёмник сигналов. Вызывать один раз на процесс и после занятия замка экземпляра.
///
/// Журнал нужен затем, чтобы смерть приёмника стала видимой: без него `Reload`, `Pause` и `Resume`
/// перестают доходить, а слушатель продолжает работать и молчать — по журналу это выглядит как
/// сломанный хоткей.
pub fn spawn(on_signal: impl Fn(Signal, u32) + Send + Sync + 'static, journal: Arc<Journal>) {
    QUIT.store(false, Ordering::SeqCst);
    *HANDLER.lock().expect("handler lock poisoned") = Some(Arc::new(on_signal));
    let worker = thread::Builder::new()
        .name("switch-ipc".into())
        .spawn(move || run(journal));
    let mut slot = WORKER.lock().expect("worker lock poisoned");
    match worker {
        Ok(handle) => *slot = Some(handle),
        // Нить не поднялась — значит человек получит только ручное перезагружение конфига.
        // Причина уже в журнале вызывающего, дублировать её здесь нечем.
        Err(_) => {
            *slot = None;
            drop(slot);
            *HANDLER.lock().expect("handler lock poisoned") = None;
        }
    }
}

/// Снять приёмник и дождаться нити. Вызывать перед стартом нового экземпляра и перед выходом
/// процесса: пока сокет жив, сигналы уходят в умирающий процесс.
pub fn shutdown() {
    QUIT.store(true, Ordering::SeqCst);
    if let Some(worker) = WORKER.lock().expect("worker lock poisoned").take() {
        // Ждём, а не «забываем»: сокет снимается в этой же ните.
        let _ = worker.join();
    }
    *HANDLER.lock().expect("handler lock poisoned") = None;
}

/// Кому принадлежит приёмник прямо сейчас. Нужен при вытеснении ([`Signal::Takeover`]): снять
/// принудительно разрешено только тот процесс, которому мы слали просьбу. Если за время ожидания имя
/// взял другой экземпляр, его pid отличается, и убивать его нельзя.
pub fn owner() -> Option<u32> {
    crate::instance::owner_pid(crate::instance::LISTENER)
}

/// Послать сигнал работающему слушателю. Успех — pid получателя: человеку показывают именно его, а
/// не свой собственный. Ошибку возвращаем текстом: вызывающий — CLI, ему нужно напечатать, почему
/// ничего не применилось.
pub fn post(signal: Signal) -> Result<u32, String> {
    let listener = owner().ok_or_else(|| {
        format!(
            "слушатель не найден по замку {}: значит он не запущен (или запущен из другой учётной записи)",
            crate::instance::LISTENER
        )
    })?;
    let path = socket_path()?;
    post_to(&path, signal, std::process::id())
        .map_err(|err| format!("{err} (сокет {})", path.display()))?;
    Ok(listener)
}

/// Отправить сигнал в конкретный сокет. Вынесено из [`post`], потому что тест проверяет настоящий
/// цикл «приёмник поднялся → сигнал дошёл», а не только сборку байтов.
pub fn post_to(path: &Path, signal: Signal, from: u32) -> Result<(), String> {
    let fd = unix_socket()?;
    let sent = send_body(fd, path, signal, from);
    // SAFETY: дескриптор открыт нами несколькими строками выше и больше не нужен.
    unsafe { libc::close(fd) };
    sent
}

fn run(journal: Arc<Journal>) {
    let path = match socket_path() {
        Ok(path) => path,
        Err(err) => {
            journal.line(&format!(
                "ipc: {err} — Reload, Pause и Resume не дойдут, конфиг применяет только новый экземпляр"
            ));
            return;
        }
    };
    let fd = match listen_on(&path) {
        Ok(fd) => fd,
        Err(err) => {
            journal.line(&format!(
                "ipc: приёмник не поднялся ({err}) — Reload, Pause и Resume не дойдут, конфиг \
                 применяет только новый экземпляр"
            ));
            return;
        }
    };
    // Замыкание-обёртка читает статику на каждом сигнале, чтобы shutdown() мог снять обработчик, не
    // выдёргивая приёмник из цикла.
    let signal_journal = Arc::clone(&journal);
    let dispatch: Handler = Arc::new(move |signal, from| {
        let handler = HANDLER.lock().ok().and_then(|guard| guard.clone());
        match handler {
            Some(handler) => handler(signal, from),
            None => {
                signal_journal.line("ipc: сигнал пришёл, а обработчика нет — приёмник уже снимают")
            }
        }
    });
    serve(fd, &path, &journal, &dispatch, &QUIT);
}

/// Крутить приёмник на слушающем сокете, пока `quit` не выставят.
fn serve(fd: RawFd, path: &Path, journal: &Journal, on_signal: &Handler, quit: &AtomicBool) {
    // Чем мы владеем, запоминаем ДО цикла: в этот момент по пути лежит только что привязанный НАШ
    // сокет. Снимать будем по этой паре, а не по дескриптору: у доменного сокета на macOS `fstat`
    // отдаёт `st_dev = -1` и собственный номер, не совпадающий с `stat` по пути (замер 2026-12-07 —
    // тест `cleanup_keeps_a_socket_the_newer_instance_owns` на этой разнице и упал).
    let ours = path_id(path);
    loop {
        if quit.load(Ordering::SeqCst) {
            break;
        }
        match wait_readable(fd, ACCEPT_POLL_MS) {
            Wait::Again => continue,
            Wait::Ready => {}
            Wait::Failed(err) => {
                journal.line(&format!(
                    "ipc: цикл приёмника оборвался ({err}) — Reload, Pause и Resume сюда больше не \
                     дойдут, конфиг применяет только новый экземпляр"
                ));
                break;
            }
        }
        // Разбираем всю очередь: poll сказал «есть соединение», а подключиться могли несколько
        // отправителей, и второй сигнал ждал бы следующих 100 мс.
        loop {
            match accept(fd) {
                Ok(Some(conn)) => handle(conn, journal, on_signal),
                Ok(None) => break,
                Err(err) => {
                    journal.line(&format!("ipc: accept: {err}"));
                    break;
                }
            }
        }
    }
    // SAFETY: дескриптор создан в listen_on и больше нигде не используется.
    unsafe { libc::close(fd) };
    // Снимать файл обязан именно приёмник: иначе следующий запуск найдёт висячий сокет, и `connect`
    // к нему сообщит человеку не «никто не слушает», а непонятную ошибку пути.
    remove_own_socket(path, ours, journal);
}

/// Что лежит по пути `path`: пара «устройство + индекс» или `None`, если файла нет.
fn path_id(path: &Path) -> Option<(u64, u64)> {
    let cpath = CString::new(path.as_os_str().as_bytes()).ok()?;
    let mut stat = std::mem::MaybeUninit::<libc::stat>::uninit();
    // SAFETY: путь — валидный NUL-терминированный указатель, структура локальная.
    if unsafe { libc::stat(cpath.as_ptr(), stat.as_mut_ptr()) } != 0 {
        return None;
    }
    // SAFETY: stat вернул 0, значит структура заполнена.
    let stat = unsafe { stat.assume_init() };
    // `st_dev` на macOS — `u32`, его расширяем; `st_ino` уже `u64`, и каст там только создаёт
    // видимость разницы типов.
    Some((stat.st_dev as u64, stat.st_ino))
}

/// Снять сокетный файл, только если по этому пути всё ещё лежит НАШ сокет.
///
/// Гонка измерена 2026-12-07 на мини (`/tmp/takeover-test.sh`, прогон «вытеснение запуском второй
/// копии»): старый слушатель отпускает замок экземпляра в конце `run()`, а свой сокет снимает
/// позже — в `ipc::shutdown()`. Новый экземпляр занимает имя сразу, поднимает свой приёмник, а
/// старый доходит до снятия и стирает уже чужой файл. Слушатель остаётся живым и глухим:
/// `--signal reload` отвечает «слушатель не принимает: No such file or directory», и ни `Pause` из
/// окна настройки, ни `Takeover` больше не доходят.
///
/// Если по своему пути не удалось прочитать `stat` (файла там уже нет или он недоступен), ничего не
/// делаем: следующий экземпляр снимет висячий сокет сам при привязке, а ошибочное удаление чужого
/// оглушает слушателя.
fn remove_own_socket(path: &Path, ours: Option<(u64, u64)>, journal: &Journal) {
    let Some(on_disk) = path_id(path) else {
        return;
    };
    match ours {
        Some(id) if id == on_disk => {}
        Some(_) => {
            journal.line(
                "ipc: по пути сокета лежит файл другого процесса — не снимаем, иначе новый \
                 слушатель оглохнет",
            );
            return;
        }
        None => {
            journal.line(
                "ipc: не удалось узнать свой сокет — файл оставляем, следующий экземпляр снимет \
                 его при привязке",
            );
            return;
        }
    }
    if let Err(err) = unlink(path) {
        journal.line(&format!("ipc: не снять сокет {}: {err}", path.display()));
    }
}

/// Принять одно соединение и разобрать его. `Ok(None)` — очередь пуста, `Err` — приёмник оглох.
fn accept(fd: RawFd) -> Result<Option<RawFd>, String> {
    // SAFETY: адрес и длина нулевые — это разрешено, имя подключившегося не нужно, автора сверим по
    // правам соединения.
    let conn = unsafe { libc::accept(fd, std::ptr::null_mut(), std::ptr::null_mut()) };
    if conn >= 0 {
        return Ok(Some(conn));
    }
    let err = std::io::Error::last_os_error();
    match err.raw_os_error() {
        // Ложное пробуждение poll, либо клиента сняли до того, как мы его забрали.
        Some(libc::EAGAIN) | Some(libc::ECONNABORTED) => Ok(None),
        _ => Err(format!("accept: {err}")),
    }
}

fn handle(conn: RawFd, journal: &Journal, on_signal: &Handler) {
    let received = receive(conn);
    // SAFETY: дескриптор принадлежит нам с момента accept и закрывается ровно один раз здесь.
    unsafe { libc::close(conn) };
    let (signal, from) = match received {
        Ok(pair) => pair,
        // Чужой или обрезанный сигнал — не поломка приёмника: в журнале он должен быть виден, иначе
        // человек решит, что его CLI «сработал вхолостую».
        Err(err) => {
            journal.line(&format!("ipc: соединение отвергнуто: {err}"));
            return;
        }
    };
    on_signal(signal, from);
}

/// Проверить автора соединения и прочитать заголовок.
fn receive(conn: RawFd) -> Result<(Signal, u32), String> {
    let mut peer_uid: libc::uid_t = 0;
    let mut peer_gid: libc::gid_t = 0;
    // SAFETY: указатели на локальные переменные, соединение — наше.
    if unsafe { libc::getpeereid(conn, &mut peer_uid, &mut peer_gid) } != 0 {
        return Err(format!(
            "getpeereid: {}",
            std::io::Error::last_os_error()
        ));
    }
    // SAFETY: geteuid только читает эффективный uid процесса.
    let ours = unsafe { libc::geteuid() };
    if peer_uid != ours {
        return Err(format!("пишет процесс с uid {peer_uid}, а наш — {ours}"));
    }

    let mut body = [0u8; BODY_LEN];
    let mut filled = 0usize;
    let deadline = Instant::now() + Duration::from_millis(BODY_WAIT_MS);
    while filled < body.len() && Instant::now() < deadline {
        if !matches!(wait_readable(conn, 50), Wait::Ready) {
            continue;
        }
        let slice = &mut body[filled..];
        // SAFETY: буфер локальный, длина ему соответствует.
        let got = unsafe { libc::read(conn, slice.as_mut_ptr().cast(), slice.len()) };
        if got > 0 {
            filled += got as usize;
            continue;
        }
        if got == 0 {
            return Err("соединение закрыли, ничего не написав".into());
        }
        let err = std::io::Error::last_os_error();
        if err.raw_os_error() != Some(libc::EAGAIN) {
            return Err(format!("read: {err}"));
        }
    }
    if filled < body.len() {
        return Err(format!(
            "сигнал оборвался: пришло {filled} байт из {}",
            body.len()
        ));
    }
    let signal = Signal::from_code(body[0]).ok_or_else(|| {
        format!("неизвестный код сигнала {}: чужой процесс в нашем сокете", body[0])
    })?;
    let from = u32::from_le_bytes([body[1], body[2], body[3], body[4]]);
    Ok((signal, from))
}

enum Wait {
    Ready,
    Again,
    Failed(String),
}

/// Ждать, пока на дескрипторе появятся данные. `Again` — таймаут: это не ошибка, а способ приёмника
/// проснуться и проверить просьбу выйти, а для соединения — признак «молчит».
fn wait_readable(fd: RawFd, ms: i32) -> Wait {
    let mut pfd = libc::pollfd {
        fd,
        events: libc::POLLIN as libc::c_short,
        revents: 0,
    };
    // SAFETY: pfd — локальная структура из одного элемента, адрес и длина согласованы.
    let ready = unsafe { libc::poll(&mut pfd, 1, ms) };
    if ready > 0 {
        // POLLHUP сюда тоже идёт «читай сам»: read вернёт ноль, и мы назовём причину словами.
        if pfd.revents & (libc::POLLERR | libc::POLLNVAL) != 0 {
            return Wait::Failed(format!("poll: сокет fd {fd} в ошибочном состоянии"));
        }
        return Wait::Ready;
    }
    if ready == 0 {
        return Wait::Again;
    }
    let err = std::io::Error::last_os_error();
    if err.raw_os_error() == Some(libc::EINTR) {
        Wait::Again
    } else {
        Wait::Failed(format!("poll: {err}"))
    }
}

/// Открыть доменный потоковый сокет с close-on-exec.
///
/// Флаг ставим отдельным `fcntl`, потому что `SOCK_CLOEXEC` — расширение Linux, и на macOS его нет.
/// Без флага окно настройки, стартуя ребёнка, передало бы ему дескриптор, и ребёнок подслушал бы
/// собственный сигнал.
fn unix_socket() -> Result<RawFd, String> {
    // SAFETY: доменный потоковый сокет в стандартном протоколе.
    let fd = unsafe { libc::socket(libc::AF_UNIX, libc::SOCK_STREAM, 0) };
    if fd < 0 {
        return Err(format!("socket: {}", std::io::Error::last_os_error()));
    }
    // SAFETY: F_SETFD меняет флаги только нашего дескриптора.
    if unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) } != 0 {
        let err = format!("fcntl(F_SETFD): {}", std::io::Error::last_os_error());
        // SAFETY: дескриптор открыт двумя строками выше и никуда не передан.
        unsafe { libc::close(fd) };
        return Err(err);
    }
    Ok(fd)
}

/// Убрать старый файл и поставить сокет, слушающий на этом пути.
fn listen_on(path: &Path) -> Result<RawFd, String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|err| format!("не создать каталог {}: {err}", parent.display()))?;
    }
    // Висящий сокет — это процесс, который умер, не дойдя до снятия. Право слушать есть только у
    // того, кто занял замок экземпляра, поэтому «файл живого слушателя» здесь быть не может.
    if path.exists() {
        unlink(path)?;
    }
    let fd = unix_socket()?;
    if let Err(err) = bind_and_listen(fd, path) {
        // SAFETY: дескриптор наш, никуда не передан.
        unsafe { libc::close(fd) };
        let _ = unlink(path);
        return Err(err);
    }
    Ok(fd)
}

fn bind_and_listen(fd: RawFd, path: &Path) -> Result<(), String> {
    let (addr, len) = sockaddr_for(path)?;
    // SAFETY: addr жив до конца вызова, длина соответствует его содержимому.
    let bound =
        unsafe { libc::bind(fd, &addr as *const libc::sockaddr_un as *const libc::sockaddr, len) };
    if bound != 0 {
        return Err(format!("bind({}): {}", path.display(), std::io::Error::last_os_error()));
    }
    let c_path = c_path(path)?;
    // 0o600: каталог и так наш, но права сокета наследуются от маски процесса, и без этого к нам
    // смог бы подключиться любой локальный процесс.
    // SAFETY: путь — валидный CString.
    if unsafe { libc::chmod(c_path.as_ptr(), 0o600) } != 0 {
        return Err(format!("chmod: {}", std::io::Error::last_os_error()));
    }
    // Неблокирующий: `poll` уже сказал «есть соединение», но между ним и `accept` очередь может
    // опустеть, и блокирующий accept подвесил бы приёмник до следующего сигнала.
    // SAFETY: F_SETFL меняет флаги только нашего дескриптора.
    if unsafe { libc::fcntl(fd, libc::F_SETFL, libc::O_NONBLOCK) } != 0 {
        return Err(format!("fcntl: {}", std::io::Error::last_os_error()));
    }
    // SAFETY: 16 — запас очереди на случай, когда CLI и окно стукнули одновременно.
    if unsafe { libc::listen(fd, 16) } != 0 {
        return Err(format!("listen: {}", std::io::Error::last_os_error()));
    }
    Ok(())
}

fn send_body(fd: RawFd, path: &Path, signal: Signal, from: u32) -> Result<(), String> {
    let (addr, len) = sockaddr_for(path)?;
    // Блокирующий connect к доменному сокету безопасен: приёмник держит соединение не дольше
    // BODY_WAIT_MS и выбирает очередь целиком, так что встать намертво тут не на чём.
    // SAFETY: addr жив до конца вызова.
    if unsafe { libc::connect(fd, &addr as *const libc::sockaddr_un as *const libc::sockaddr, len) }
        != 0
    {
        return Err(format!(
            "слушатель не принимает: {}",
            std::io::Error::last_os_error()
        ));
    }
    let pid = from.to_le_bytes();
    let body = [signal.code(), pid[0], pid[1], pid[2], pid[3]];
    // SAFETY: body — локальный массив, длина ему соответствует.
    let written = unsafe { libc::write(fd, body.as_ptr().cast(), body.len()) };
    if written as usize != body.len() {
        return Err(format!("write: {}", std::io::Error::last_os_error()));
    }
    Ok(())
}

fn socket_path() -> Result<PathBuf, String> {
    let dir = support_dir().ok_or("нет HOME: каталог файлов программы не определён")?;
    Ok(dir.join(SOCK))
}

/// Собрать адрес доменного сокета: семейство, путь и длину для `bind`/`connect`.
fn sockaddr_for(path: &Path) -> Result<(libc::sockaddr_un, libc::socklen_t), String> {
    let raw = path.as_os_str().as_bytes();
    let path_at = std::mem::offset_of!(libc::sockaddr_un, sun_path);
    let field = size_of::<libc::sockaddr_un>() - path_at;
    if raw.len() + 1 > field {
        return Err(format!(
            "путь доменного сокета длиннее {}, чем позволяет macOS: {}",
            field - 1,
            path.display()
        ));
    }
    // SAFETY: обнулённая POD-структура адреса — валидное состояние; путь дописан ниже, хвост остаётся
    // нулями, и именно по ним ядро определяет конец строки.
    let mut addr: libc::sockaddr_un = unsafe { std::mem::zeroed() };
    addr.sun_family = libc::AF_UNIX as libc::sa_family_t;
    for (slot, byte) in addr.sun_path.iter_mut().zip(raw) {
        *slot = *byte as libc::c_char;
    }
    let len = path_at + raw.len() + 1;
    // sun_len — поле BSD-семейства sockaddr: по нему ядро отличает обрезанный адрес от полного.
    addr.sun_len = len as u8;
    Ok((addr, len as libc::socklen_t))
}

fn c_path(path: &Path) -> Result<CString, String> {
    CString::new(path.as_os_str().as_bytes())
        .map_err(|_| format!("в пути есть нулевой байт: {}", path.display()))
}

fn unlink(path: &Path) -> Result<(), String> {
    let c_path = c_path(path)?;
    // SAFETY: путь — валидный CString без внутренних нулей.
    if unsafe { libc::unlink(c_path.as_ptr()) } == 0 {
        return Ok(());
    }
    let err = std::io::Error::last_os_error();
    if err.raw_os_error() == Some(libc::ENOENT) {
        return Ok(());
    }
    Err(format!("unlink({}): {err}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::{
        Handler, Signal, listen_on, path_id, post_to, remove_own_socket, serve, sockaddr_for, unlink,
    };
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;
    use switch_core::journal::Journal;

    #[test]
    fn signal_codes_survive_a_round_trip() {
        for signal in [
            Signal::Reload,
            Signal::Takeover,
            Signal::Pause,
            Signal::Resume,
            Signal::Mute,
        ] {
            assert_eq!(Signal::from_code(signal.code()), Some(signal));
        }
        assert_eq!(Signal::from_code(0), None, "ноль — мусор, а не сигнал");
        assert_eq!(Signal::from_code(255), None);
    }

    #[test]
    fn socket_path_must_fit_the_kernel_field() {
        assert!(sockaddr_for(Path::new("/tmp/qex.sock")).is_ok());
        let long = format!("/tmp/{}.sock", "x".repeat(200));
        let err = sockaddr_for(Path::new(&long)).expect_err("длинный путь обязан отказаться");
        assert!(err.contains("длиннее"), "неожиданная причина: {err}");
    }

    #[test]
    fn posted_signal_reaches_the_receiver() {
        let mut path = std::env::temp_dir();
        path.push(PathBuf::from(format!("qex-switch-ipc-{}.sock", std::process::id())));
        let _ = unlink(&path);

        let journal = Arc::new(Journal::console_only(false));
        let seen: Arc<Mutex<Vec<(Signal, u32)>>> = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&seen);
        let quit = Arc::new(AtomicBool::new(false));
        let thread_quit = Arc::clone(&quit);

        let worker = {
            let journal = Arc::clone(&journal);
            let path = path.clone();
            std::thread::spawn(move || {
                let fd = listen_on(&path).expect("приёмник должен поднять сокет");
                let dispatch: Handler = Arc::new(move |signal, from| {
                    sink.lock().expect("seen lock poisoned").push((signal, from));
                });
                serve(fd, &path, &journal, &dispatch, &thread_quit);
            })
        };

        // connect к ещё не созданному сокету даёт ошибку — это гонка запуска нити, а не поломка.
        let mut delivered = false;
        for _ in 0..200 {
            if post_to(&path, Signal::Reload, 4242).is_ok() {
                delivered = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(delivered, "сигнал не ушёл в приёмник");

        for _ in 0..200 {
            if !seen.lock().expect("seen lock poisoned").is_empty() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        quit.store(true, Ordering::SeqCst);
        worker.join().expect("приёмник не завершился штатно");

        assert_eq!(
            *seen.lock().expect("seen lock poisoned"),
            vec![(Signal::Reload, 4242)],
            "сигнал или pid отправителя дошли искажёнными"
        );
        assert!(
            !path.exists(),
            "приёмник обязан снять сокетный файл при выходе"
        );
    }

    /// Снимать разрешено только свой файл: иначе умирающий слушатель оглушает тот, который уже
    /// слушает.
    #[test]
    fn cleanup_keeps_a_socket_the_newer_instance_owns() {
        let mut path = std::env::temp_dir();
        path.push(PathBuf::from(format!(
            "qex-switch-own-{}.sock",
            std::process::id()
        )));
        let _ = unlink(&path);
        let journal = Journal::console_only(false);

        let first = listen_on(&path).expect("первый приёмник обязан поднять сокет");
        let first_id = path_id(&path).expect("сразу после привязки по пути лежит наш сокет");
        // Так ведёт себя новый экземпляр: `listen_on` сам снимает висячий файл и ставит свой.
        let second = listen_on(&path).expect("второй приёмник обязан подняться поверх чужого файла");
        let second_id = path_id(&path).expect("и снова по пути лежит свежий сокет");
        assert_ne!(second_id, first_id, "проверка бессмысленна, если индекс тот же");

        // Развязка гонки: старый приходит снимать сокет ПОСЛЕ того, как путь занял новый.
        remove_own_socket(&path, Some(first_id), &journal);
        assert!(path.exists(), "чужой сокет стирать нельзя");
        assert_eq!(
            path_id(&path),
            Some(second_id),
            "по пути должен остаться сокет нового приёмника"
        );

        remove_own_socket(&path, Some(second_id), &journal);
        assert!(!path.exists(), "свой файл приёмник обязан снять");

        for fd in [first, second] {
            // SAFETY: оба дескриптора созданы listen_on в этом тесте и больше не используются.
            unsafe { libc::close(fd) };
        }
    }

    /// Без подтверждения владельца файл не трогаем: следующий экземпляр снимет его сам при привязке.
    #[test]
    fn cleanup_without_identity_keeps_the_file() {
        let mut path = std::env::temp_dir();
        path.push(PathBuf::from(format!(
            "qex-switch-unk-{}.sock",
            std::process::id()
        )));
        let _ = unlink(&path);
        let journal = Journal::console_only(false);
        let fd = listen_on(&path).expect("приёмник обязан поднять сокет");
        let ours = path_id(&path).expect("сразу после привязки по пути лежит наш сокет");

        remove_own_socket(&path, None, &journal);
        assert_eq!(path_id(&path), Some(ours), "файл обязан остаться на месте");

        remove_own_socket(&path, Some(ours), &journal);
        assert!(!path.exists(), "свой файл снимается как обычно");
        // SAFETY: дескриптор создан listen_on выше и закрытие до этого места ему не требовалось.
        unsafe { libc::close(fd) };
    }
}
