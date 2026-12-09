//! Односторонний сигнал «в работающий слушатель» из другой копии программы.
//!
//! Зачем нужен. Конфиг читается один раз при старте, а записать его может отдельный запуск той же
//! программы: `switch.exe --set-hotkey`, `--set-double-hotkey`, позже — окно настроек. Без сигнала
//! человеку приходится самому искать иконку в трее и перезапускать слушателя, а это ровно то, что
//! раздражает в аналогах. Второй случай — запуск нового экземпляра: прежний обязан штатно
//! выгрузиться, иначе мьютекс слушателя (`instance`) не отдаст имя, а force-kill оставит журнал
//! недописанным. Третий — окно настройки просит притупить перекодировку на время своей жизни
//! (`Pause`/`Resume`): пока человек набирает комбинацию, никакие впрыски в его же окно не нужны.
//!
//! Почему message-only окно, а не именованное событие. Событие (`SetEvent`/`WaitForSingleObject`)
//! глобально на сессию: его услышит любой слушатель, а не тот, кому писали, и передать по нему
//! ничего нельзя. Окно адресуется конкретно: класс `QEX.Switch.listener` в системе ровно у одного
//! слушателя (второй не запускается тем же мьютексом), а `lParam` везёт pid отправителя — с ним в
//! журнале видно, кто именно дёрнул конфиг.
//!
//! Почему не `ReadDirectoryChangesW`. Наблюдение за папкой поймало бы и ручную правку в редакторе,
//! но это не сигнал от нашей утилиты: редакторы пишут файл по несколько раз, нужен дебаунс, и
//! «сохранили случайно» от «сохранили осознанно» не отличить.
//!
//! Идентификаторы сообщений берём через `RegisterWindowMessageW`, а не выдумываем `WM_APP+n`:
//! система выдаёт один и тот же id всем процессам, зарегистрировавшим одинаковую строку, поэтому
//! отправителю не нужно знать ничего о получателе, а чужое окно наше сообщение проигнорирует.

use std::sync::Arc;
use std::sync::Mutex;
use std::thread::{self, JoinHandle};

use switch_core::journal::Journal;

use windows::Win32::Foundation::{
    ERROR_CLASS_ALREADY_EXISTS, GetLastError, HWND, LPARAM, LRESULT, WPARAM,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, FindWindowExW, GetMessageW,
    GetWindowThreadProcessId, HWND_MESSAGE, MSG, PostMessageW, PostQuitMessage, PostThreadMessageW,
    RegisterClassW, RegisterWindowMessageW, TranslateMessage, WM_DESTROY, WM_QUIT, WNDCLASSW,
};
use windows::core::PCWSTR;

/// Класс окна слушателя. Имя — единственное, чем нас находят в другой копии программы, поэтому
/// менять его можно только вместе со всеми собранными сборками.
const CLASS: &str = "QEX.Switch.listener";

/// Что именно просим сделать у работающего слушателя.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Signal {
    /// Конфиг перезаписан нашей же утилитой — перечитать и пересобрать правила.
    Reload,
    /// Запустилась новая копия: прежняя обязана штатно выйти и освободить имя слушателя.
    Takeover,
    /// Открылось окно настройки — притупить перекодировку, пока окно живо.
    ///
    /// Пока окно открыто, человек набирает комбинацию, и любое срабатывание запускает впрыски
    /// (Ctrl+C, Ctrl+V, стрелки) в фокусное окно — то есть в само окно записи. Замер 2026-12-06:
    /// журнал ловит `fired: rule=double_hotkey` через 109 с после открытия окна, и набор
    /// `LShift+RShift` после этого не дописывается, а в системе на секунду остаются логически
    /// зажатыми Ctrl и Shift — отсюда глючные Alt+Tab и клики по иконкам.
    Pause,
    /// Окно настройки закрылось — снять [`Signal::Pause`].
    Resume,
}

/// Все сигналы, которые умеет принимать слушатель. Порядок = порядок id в [`IDS`].
const ALL: [Signal; 4] = [
    Signal::Reload,
    Signal::Takeover,
    Signal::Pause,
    Signal::Resume,
];

impl Signal {
    /// Строка для `RegisterWindowMessageW`. Префикс `QEX.` — чтобы не пересечься с чужими
    /// зарегистрированными сообщениями.
    fn name(self) -> &'static str {
        match self {
            Signal::Reload => "QEX.Switch.reload",
            Signal::Takeover => "QEX.Switch.takeover",
            Signal::Pause => "QEX.Switch.pause",
            Signal::Resume => "QEX.Switch.resume",
        }
    }

    /// Id сообщения в этом процессе. `RegisterWindowMessageW` идемпотентна: повторный вызов с той
    /// же строкой вернёт тот же id, так что звать её можно и в отправителе, и в обработчике.
    ///
    /// `None` — система отказала в регистрации имени. Ноль здесь не «ещё один id», а `WM_NULL`:
    /// `PostMessageW` такое сообщение принимает и молча выбрасывает, поэтому отправитель обязан
    /// узнать об отказе, иначе человек увидит «применено», а слушатель не получит ничего
    /// (пункт 2.11 аудита 2026-12-08).
    pub fn message_id(self) -> Option<u32> {
        let wide: Vec<u16> = self
            .name()
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        // SAFETY: буфер живёт до конца вызова, строка ASCII-совместима и оканчивается нулём.
        let id = unsafe { RegisterWindowMessageW(PCWSTR(wide.as_ptr())) };
        (id != 0).then_some(id)
    }
}

/// Обработчик сигналов. Как и в `hook`, оконная процедура обязана быть свободной функцией, поэтому
/// замыкание лежит в статике: ставит его [`spawn`], вызывает — та же нить, что крутит цикл сообщений.
///
/// Второй аргумент — pid процесса, приславшего сигнал (он приходит в `lParam`). Без него в журнале
/// две перезагрузки конфига выглядят одинаково, а понять, кто именно их устроил, нужно.
type Handler = Arc<dyn Fn(Signal, u32) + Send + Sync + 'static>;

static HANDLER: Mutex<Option<Handler>> = Mutex::new(None);

/// Держим id, чтобы в процедуре не звать `RegisterWindowMessageW` на каждое сообщение.
/// Пары «id → сигнал» ровно те, что зарегистрировались: четыре имени — это четыре разных числа, и
/// угадывать по старым двум было бы «сигнал Pause долетит как Takeover». Невырожденное имя в
/// таблицу не попадает, а причина уходит в журнал из [`run`].
static IDS: Mutex<Option<Vec<(u32, Signal)>>> = Mutex::new(None);

/// Нить приёмника: по ней [`shutdown`] стучится в цикл сообщений, когда процесс решает выйти.
static WORKER: Mutex<Option<JoinHandle<()>>> = Mutex::new(None);

/// Состояние приёмника: id потока, который качает очередь сообщений, и просьба выйти, если она
/// пришла раньше.
///
/// `PostQuitMessage` работает только «из себя», а нас просят выйти из другого потока, поэтому нужен
/// именно id (тот же приём, что в `hook::quit`). Флаг `quit` — для просьбы «до окна»: между
/// `CreateWindowExW` и первым `GetMessageW` очереди сообщений у потока ещё нет, `PostThreadMessageW`
/// уходит в пустоту, а `join()` ждёт поток, который никогда не сядет в цикл.
///
/// Оба поля лежат под одним замком нарочно: выбор «стучать в id или выставить флаг» и выбор «сесть
/// в цикл или разойтись» должны исключать друг друга. Иначе возможен перекос, при котором уходящий
/// не застал id, а приёмник не застал флаг, — и процесс зависает в `shutdown` вместо выхода.
struct Receiver {
    thread_id: Option<u32>,
    quit: bool,
}

static RECEIVER: Mutex<Receiver> = Mutex::new(Receiver {
    thread_id: None,
    quit: false,
});

/// Запустить приёмник сигналов. Вызывать один раз на процесс: окно с таким классом в системе
/// должно быть одно, иначе отправитель будет слать сообщения в первое попавшееся.
///
/// Ручку потока храним в статике [`WORKER`] не для «джойна по смыслу», а чтобы [`shutdown`] мог
/// дождаться снятия окна: без этого следующий экземпляр нашёл бы окном нашим же, уходящим.
///
/// Журнал нужен затем, чтобы смерть приёмника стала видимой: без него `Reload`, `Pause` и `Resume`
/// перестают доходить, а слушатель продолжает работать и молчать — по журналу это выглядит как
/// сломанный хоткей.
pub fn spawn(on_signal: impl Fn(Signal, u32) + Send + Sync + 'static, journal: Arc<Journal>) {
    let handler: Handler = Arc::new(on_signal);
    *HANDLER.lock().expect("handler lock poisoned") = Some(handler);
    let worker = thread::Builder::new()
        .name("switch-ipc".into())
        .spawn(move || run(&journal));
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

/// Снять окно приёмника и дождаться нити. Вызывать перед стартом нового экземпляра и перед
/// выходом процесса: пока окно живо, `FindWindowExW` в другой копии находит именно его, и сигнал
/// уходит в умирающий процесс.
pub fn shutdown() {
    let id = {
        let mut state = RECEIVER.lock().expect("receiver lock poisoned");
        match state.thread_id.take() {
            Some(id) => Some(id),
            None => {
                state.quit = true;
                None
            }
        }
    };
    if let Some(id) = id {
        // SAFETY: PostThreadMessageW только кладёт сообщение в очередь нашего потока.
        unsafe {
            let _ = PostThreadMessageW(id, WM_QUIT, WPARAM(0), LPARAM(0));
        }
    }
    if let Some(worker) = WORKER.lock().expect("worker lock poisoned").take() {
        // Ждём, а не «забываем»: окно уничтожается в этой же ните после цикла сообщений.
        let _ = worker.join();
    }
    *HANDLER.lock().expect("handler lock poisoned") = None;
}

/// Снять таблицы приёмника. Нужен на ранних выходах [`run`], когда окна так и не стало: мёртвые
/// пары «id → сигнал» в статике выглядели бы как живой приёмник для любого, кто успеет их прочесть.
fn clear_ids() {
    *IDS.lock().expect("ids lock poisoned") = None;
}

/// Поставить окно и крутить его цикл сообщений, пока поток не попросят закрыть.
fn run(journal: &Journal) {
    let mut ids: Vec<(u32, Signal)> = Vec::with_capacity(ALL.len());
    let mut refused: Vec<&str> = Vec::new();
    for signal in ALL {
        match signal.message_id() {
            Some(id) => ids.push((id, signal)),
            None => refused.push(signal.name()),
        }
    }
    if !refused.is_empty() {
        // Отказ в регистрации имени виден только здесь: в таблице он отсутствует, и «сигнал не
        // дошёл» иначе выглядит как «чего не нажимали».
        journal.line(&format!(
            "ipc: система отказала в регистрации сообщений {} — эти сигналы до слушателя не дойдут",
            refused.join(", ")
        ));
    }
    *IDS.lock().expect("ids lock poisoned") = Some(ids);

    let Ok(module) = (unsafe { GetModuleHandleW(None) }) else {
        clear_ids();
        return;
    };
    let wide: Vec<u16> = CLASS.encode_utf16().chain(std::iter::once(0)).collect();
    let class = WNDCLASSW {
        lpfnWndProc: Some(wnd_proc),
        hInstance: module.into(),
        lpszClassName: PCWSTR(wide.as_ptr()),
        ..Default::default()
    };
    // Нулевой код — класс уже зарегистрирован этим процессом: повторный spawn. Окно всё равно
    // нужно создать, поэтому отличаем «уже есть» от настоящей ошибки по последнему коду.
    if unsafe { RegisterClassW(&class) } == 0
        && unsafe { GetLastError() } != ERROR_CLASS_ALREADY_EXISTS
    {
        clear_ids();
        return;
    }

    // HWND_MESSAGE — окно без родителя: невидимое, без пункта в панели и без алт-таба, живёт
    // только для перекидывания сообщений.
    let Ok(hwnd) = (unsafe {
        CreateWindowExW(
            Default::default(),
            PCWSTR(wide.as_ptr()),
            PCWSTR(wide.as_ptr()),
            Default::default(),
            0,
            0,
            0,
            0,
            Some(HWND_MESSAGE),
            None,
            Some(module.into()),
            None,
        )
    }) else {
        clear_ids();
        return;
    };

    // Id потока публикуем только здесь: с этого момента очередь сообщений у потока реально есть,
    // и `shutdown` стучится в неё не впустую. Публикация выше оставляла его заполненным, если
    // отказал GetModuleHandleW, RegisterClassW или CreateWindowExW: shutdown() постил WM_QUIT в
    // несуществующую очередь, а потом ждал `join()` потока, который никогда не запускал цикл —
    // перезапуск по Reload вместо выхода вешал весь процесс.
    {
        let mut state = RECEIVER.lock().expect("receiver lock poisoned");
        if state.quit {
            // Попросили выйти, пока мы только поднимали окно: снимаем его и выходим, не садясь в
            // цикл — иначе нас некому остановить.
            drop(state);
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
            clear_ids();
            return;
        }
        state.thread_id = Some(unsafe { GetCurrentThreadId() });
    }

    let mut msg = MSG::default();
    // Ноль — WM_QUIT: его постит себе же поток в обработчике WM_DESTROY, а из другого потока —
    // [`shutdown`]. Отрицательный код — отказ `GetMessageW`, то есть приёмник оглох сам по себе.
    // Раньше оба случая выходили из цикла одинаково, и глухой приёмник не отличался от спокойного
    // «никто не стучал»: слушатель перехватывал клавиши, а `Reload` не применялся без единой строки
    // в журнале.
    let pump_error = loop {
        let got = unsafe { GetMessageW(&mut msg, None, 0, 0) };
        if got.0 > 0 {
            unsafe {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            continue;
        }
        break if got.0 == 0 {
            0
        } else {
            // Код ошибки читаем сразу: следующий вызов Windows его перетирает.
            unsafe { GetLastError().0 }
        };
    };
    RECEIVER.lock().expect("receiver lock poisoned").thread_id = None;
    unsafe {
        let _ = DestroyWindow(hwnd);
    }
    if pump_error != 0 {
        // Перезапуск не пытаемся: причина отказа — состояние очереди сообщений этого процесса, и
        // второе окно того же класса из умирающего потока только запутало бы отправителя.
        journal.line(&format!(
            "ipc: цикл сообщений приёмника оборвался с ошибкой Windows {pump_error} — Reload, \
             Pause и Resume сюда больше не дойдут, конфиг применяет только новый экземпляр"
        ));
    }
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let known = IDS.lock().ok().and_then(|g| g.clone());
    if let Some(table) = known
        && let Some((_, signal)) = table.iter().find(|(id, _)| *id == msg)
    {
        let handler = HANDLER.lock().map(|g| g.clone()).ok().flatten();
        if let Some(handler) = handler {
            // pid отправителя передаёт `post` через lParam. Ноль означает, что стукнул не наш
            // CLI: зарегистрировать то же имя сообщения может любая программа, и в журнале это
            // будет видно по pid 0. Для Pause это pid окна настройки — по нему слушатель потом
            // проверяет, живо ли ещё окно.
            //
            // Паника в обработчике не должна раскручиваться сквозь границу `extern "system"`: за
            // ней контракт Windows без раскрутки, и уход паники означал бы abort с недописанным
            // журналом и снятым окном приёмника (пункт 2.14 аудита 2026-12-08). Контроль на старом
            // коде: тест роняет процесс — «thread caused non-unwinding panic», 0xC0000409. О самой
            // панике пишет хук процесса; приёмник остаётся живым и принимает следующие сигналы.
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
                handler(*signal, lparam.0.max(0) as u32)
            }));
        }
        return LRESULT(0);
    }
    if msg == WM_DESTROY {
        unsafe { PostQuitMessage(0) };
        return LRESULT(0);
    }
    // SAFETY: всё остальное отдаём стандартной процедуре — иначе окно не получит WM_QUIT.
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

/// Кому принадлежит окно слушателя прямо сейчас. Нужен при вытеснении ([`Signal::Takeover`]):
/// снять принудительно разрешено только тот процесс, которому мы слали просьбу. Если за время
/// ожидания имя взял другой экземпляр (победитель гонки за мьютекс), его pid отличается, и убивать
/// его нельзя — иначе новый слушатель лишился бы именно того, который уже работает.
pub fn owner() -> Option<u32> {
    let wide: Vec<u16> = CLASS.encode_utf16().chain(std::iter::once(0)).collect();
    // SAFETY: строка UTF-16 с нулём на конце, указатель жив до конца вызова.
    let Ok(hwnd) = (unsafe { FindWindowExW(None, None, PCWSTR(wide.as_ptr()), PCWSTR::null()) })
    else {
        return None;
    };
    let mut pid = 0u32;
    // SAFETY: читаем pid владельца найденного окна по указателю на локальную переменную.
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    (pid != 0).then_some(pid)
}

/// Послать сигнал работающему слушателю. Успех — pid получателя: человеку показывают именно его,
/// а не свой собственный (отправитель и слушатель — разные процессы, и путаница в этой строке
/// стоит потерянных минут при разборе). Ошибку возвращаем текстом: вызывающий — CLI, ему нужно
/// напечатать, почему ничего не применилось.
pub fn post(signal: Signal) -> Result<u32, String> {
    // Отказ регистрации проверяем первым: нулевой id — это `WM_NULL`, `PostMessageW` такое принимает
    // молча, и вызывающий напечатал бы «применено», хотя слушатель не получил ничего.
    let id = signal.message_id().ok_or_else(|| {
        format!(
            "система отказала в регистрации сообщения {} — сигнал не отправлен",
            signal.name()
        )
    })?;
    let listener_pid = owner().ok_or_else(|| {
        format!("слушатель не найден по классу {CLASS}: значит он не запущен (или запущен из другой учётной записи)")
    })?;
    // Найти окно и послать сообщение между этими двумя действиями окно класса может успеть умереть;
    // PostMessageW тогда вернёт ошибку, и она уйдёт вызывающему текстом.
    let wide: Vec<u16> = CLASS.encode_utf16().chain(std::iter::once(0)).collect();
    // SAFETY: строка UTF-16 с нулём на конце, указатель жив до конца вызова.
    let Ok(hwnd) = (unsafe { FindWindowExW(None, None, PCWSTR(wide.as_ptr()), PCWSTR::null()) })
    else {
        return Err(format!(
            "слушатель умер, пока мы ему писали (pid {listener_pid})"
        ));
    };
    // pid отправителя в lParam — чтобы в журнале слушателя было видно, кто дёрнул конфиг.
    let from = std::process::id() as usize;
    // SAFETY: PostMessageW только кладёт сообщение в очередь чужого потока.
    unsafe { PostMessageW(Some(hwnd), id, WPARAM(0), LPARAM(from as isize)) }
        .map_err(|e| format!("PostMessageW: {e}"))?;
    Ok(listener_pid)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Тесты приёмника пишут в статики процесса (`HANDLER`, `IDS`, `WORKER`, `RECEIVER`), а `cargo
    /// test` по умолчанию пускает тесты в разных нитях — без этого замка они мешают друг другу.
    static SERIAL: Mutex<()> = Mutex::new(());

    #[test]
    fn every_signal_gets_its_own_non_zero_id() {
        // Четыре имени — четыре разных ненулевых id. Ноль означал бы отказ регистрации, а совпадение
        // двух id — что `Pause` долетит как `Takeover`.
        let ids: Vec<u32> = ALL
            .iter()
            .filter_map(|signal| signal.message_id())
            .collect();
        assert_eq!(ids.len(), ALL.len());
        let mut sorted = ids.clone();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(sorted.len(), ALL.len());
    }

    /// Паника в обработчике сигнала не должна уносить приёмник: за границей `extern "system"`
    /// раскрутки нет (пункт 2.14 аудита). После паники следующий сигнал должен дойти.
    #[test]
    fn a_panicking_signal_handler_leaves_the_receiver_working() {
        let _serial = SERIAL.lock().expect("serial lock poisoned");
        let ids: Vec<(u32, Signal)> = ALL
            .iter()
            .filter_map(|signal| signal.message_id().map(|id| (id, *signal)))
            .collect();
        *IDS.lock().expect("ids lock poisoned") = Some(ids);
        let seen = Arc::new(Mutex::new(Vec::new()));
        let recorder = Arc::clone(&seen);
        *HANDLER.lock().expect("handler lock poisoned") = Some(Arc::new(move |signal, from| {
            if signal == Signal::Reload {
                panic!("обработчик паникует")
            }
            recorder
                .lock()
                .expect("recorder poisoned")
                .push((signal, from));
        }));
        let reload = Signal::Reload.message_id().expect("система дала id");
        let pause = Signal::Pause.message_id().expect("система дала id");
        // SAFETY: окно приёмнику не нужно — процедура разбирает только номер сообщения и зовёт
        // обработчик, HWND она при этом не читает.
        let null_hwnd = HWND(std::ptr::null_mut());
        let first = unsafe { wnd_proc(null_hwnd, reload, WPARAM(0), LPARAM(7)) };
        let second = unsafe { wnd_proc(null_hwnd, pause, WPARAM(0), LPARAM(9)) };
        *HANDLER.lock().expect("handler lock poisoned") = None;
        *IDS.lock().expect("ids lock poisoned") = None;
        assert_eq!(first.0, 0, "сигнал не был принят как обработанный");
        assert_eq!(second.0, 0, "сигнал после паники не был принят");
        assert_eq!(
            *seen.lock().expect("recorder poisoned"),
            vec![(Signal::Pause, 9u32)],
            "после паники обработчик должен получать следующие сигналы"
        );
    }

    /// Интеграция приёмника (§6 пункт 1 аудита 2026-12-08): приёмник поднят в нити, `Reload`
    /// приходит из другой нити, обработчик его видит и дописывает журнал. Ловит 2.11 — отказ
    /// регистрации имени сообщения изнутри выглядит как «сигнал не дошёл», а человек в это время
    /// видит «применено».
    #[test]
    fn a_signal_from_another_thread_reaches_the_receiver_and_the_journal() {
        let _serial = SERIAL.lock().expect("serial lock poisoned");

        let dir = std::env::temp_dir().join(format!("qex-ipc-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("временный каталог под журнал");
        let journal_path = dir.join("journal.log");
        let journal =
            Arc::new(Journal::open(journal_path.clone(), false).expect("журнал открывается"));

        let seen = Arc::new(Mutex::new(Vec::<(Signal, u32)>::new()));
        let recorder = Arc::clone(&seen);
        let handler_journal = Arc::clone(&journal);
        spawn(
            move |signal, from| {
                recorder
                    .lock()
                    .expect("recorder poisoned")
                    .push((signal, from));
                handler_journal.line(&format!("ipc test: {signal:?} от {from}"));
            },
            Arc::clone(&journal),
        );

        // Приёмник встаёт в другой нити, а `post` ищет окно по классу: пока оно не наше, сигнал
        // уходит живому слушателю, который может быть запущен на машине. Ждём именно этого.
        let self_pid = std::process::id();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while owner() != Some(self_pid) {
            if std::time::Instant::now() >= deadline {
                shutdown();
                let _ = std::fs::remove_dir_all(&dir);
                panic!("окно класса {CLASS} не наше: owner() = {:?}", owner());
            }
            thread::sleep(std::time::Duration::from_millis(20));
        }

        // Тот же путь, что у записи хоткея из окна настройки: отправитель — отдельная нить.
        let posted = thread::spawn(|| post(Signal::Reload))
            .join()
            .expect("нить отправителя не паниковала");
        assert!(
            matches!(posted, Ok(pid) if pid == self_pid),
            "post вернул не наш pid: {posted:?}"
        );

        // Обработчик живёт в нити приёмника, поэтому ждём и сигнал, и строку журнала.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            let got = seen.lock().expect("recorder poisoned").clone();
            let logged = std::fs::read_to_string(&journal_path).unwrap_or_default();
            if !got.is_empty() && logged.contains("ipc test: Reload") {
                assert_eq!(
                    got,
                    vec![(Signal::Reload, self_pid)],
                    "обработчик получил не тот сигнал"
                );
                break;
            }
            if std::time::Instant::now() >= deadline {
                shutdown();
                let _ = std::fs::remove_dir_all(&dir);
                panic!("сигнал не дошёл: обработчик видит {got:?}, журнал: {logged}");
            }
            thread::sleep(std::time::Duration::from_millis(20));
        }

        shutdown();
        // Окно наше снято: пока оно живо, следующий экземпляр нашёл бы умирающий слушатель. Чужой
        // слушатель на машине в этой проверке не мешает.
        assert_ne!(
            owner(),
            Some(self_pid),
            "после shutdown окно осталось за нами"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
