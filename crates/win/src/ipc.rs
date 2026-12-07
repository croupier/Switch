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
    /// Притупить перекодировку по команде человека: в отличие от [`Signal::Pause`] смерть
    /// приславшего процесса паузу не снимает — только [`Signal::Resume`] или перезапуск.
    ///
    /// `Pause` придуман для окна записи, которое живёт всё время паузы и за которое слушатель
    /// следит. У `switch --signal pause` процесса-просителя к тому моменту уже нет, и сторож
    /// снимал паузу через шаг опроса: замер 2026-12-07 — `Pause` в 12:32:04.722, «мертво» в
    /// 12:32:05.723. Для человека это выглядело как сломанный ключ.
    Mute,
}

/// Все сигналы, которые умеет принимать слушатель. Порядок = порядок id в [`IDS`].
const ALL: [Signal; 5] = [
    Signal::Reload,
    Signal::Takeover,
    Signal::Pause,
    Signal::Resume,
    Signal::Mute,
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
            Signal::Mute => "QEX.Switch.mute",
        }
    }

    /// Id сообщения в этом процессе. `RegisterWindowMessageW` идемпотентна: повторный вызов с той
    /// же строкой вернёт тот же id, так что звать её можно и в отправителе, и в обработчике.
    pub fn message_id(self) -> u32 {
        let wide: Vec<u16> = self
            .name()
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        // SAFETY: буфер живёт до конца вызова, строка ASCII-совместима и оканчивается нулём.
        unsafe { RegisterWindowMessageW(PCWSTR(wide.as_ptr())) }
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
/// Пары «id → сигнал» ровно те, что перечислены в [`ALL`]: каждое зарегистрированное имя — своё
/// число, и угадывать по прежним двум было бы «сигнал Pause долетит как Takeover».
static IDS: Mutex<Option<[(u32, Signal); ALL.len()]>> = Mutex::new(None);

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
    let ids: [(u32, Signal); ALL.len()] = ALL.map(|signal| (signal.message_id(), signal));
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
    let known = IDS.lock().ok().and_then(|g| *g);
    if let Some(table) = known
        && let Some((_, signal)) = table.iter().find(|(id, _)| *id == msg)
    {
        let handler = HANDLER.lock().map(|g| g.clone()).ok().flatten();
        if let Some(handler) = handler {
            // pid отправителя передаёт `post` через lParam. Ноль означает, что стукнул не наш
            // CLI: зарегистрировать то же имя сообщения может любая программа, и в журнале это
            // будет видно по pid 0. Для Pause это pid окна настройки — по нему слушатель потом
            // проверяет, живо ли ещё окно.
            handler(*signal, lparam.0.max(0) as u32);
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
    let listener_pid = owner().ok_or_else(|| {
        format!("слушатель не найден по классу {CLASS}: значит он не запущен (или запущен из другой учётной записи)")
    })?;
    // Найти окно и послать сообщение между этими двумя действиями окно класса может успеть умереть;
    // PostMessageW тогда вернёт ошибку, и она уйдёт вызывающему текстом.
    let wide: Vec<u16> = CLASS.encode_utf16().chain(std::iter::once(0)).collect();
    // SAFETY: строка UTF-16 с нулём на конце, указатель жив до конца вызова.
    let Ok(hwnd) = (unsafe { FindWindowExW(None, None, PCWSTR(wide.as_ptr()), PCWSTR::null()) })
    else {
        return Err(format!("слушатель умер, пока мы ему писали (pid {listener_pid})"));
    };
    // pid отправителя в lParam — чтобы в журнале слушателя было видно, кто дёрнул конфиг.
    let from = std::process::id() as usize;
    // SAFETY: PostMessageW только кладёт сообщение в очередь чужого потока.
    unsafe {
        PostMessageW(
            Some(hwnd),
            signal.message_id(),
            WPARAM(0),
            LPARAM(from as isize),
        )
    }
    .map_err(|e| format!("PostMessageW: {e}"))?;
    Ok(listener_pid)
}
