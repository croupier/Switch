//! Иконка в системном лотке: левый клик — пауза/возобновление, правый — меню из трёх пунктов:
//! записать одинарный хоткей, записать двойной хоткей, выйти.
//!
//! Трей нужен не «для красоты», а потому что с пререлиза программа стартует без окна: без
//! иконки её нельзя ни выключить на время, ни остановить, только `taskkill`-ом.
//!
//! Почему отдельный поток. Иконку в Windows держит оконная процедура, а сообщения этой процедуры
//! разбирает цикл `GetMessageW` того потока, который иконку создал. Основной поток уже занят
//! другим циклом сообщений — там крутится низкоуровневый хук клавиатуры (см.
//! `switch_win::hook::pump_messages`), и два цикла в одном потоке не совместимы.
//!
//! Почему обработчики `set_event_handler`, а не опрос каналов `TrayIconEvent::receiver()`.
//! Проверено живьём 2026-12-05 (`target/release/switch.log`, 22:59:55): восемь переключений
//! состояния произошли в одну миллисекунду, то есть клики копились и были обработаны разом.
//! Причина в способе доставки: оболочка шлёт уведомление значка вызовом `SendMessage` нашей
//! оконной процедуре, а отправленные (sent) сообщения обрабатываются, пока поток сидит внутри
//! `GetMessageW`, и сам `GetMessageW` при этом НЕ возвращается. Процедура отработала, положила
//! событие в канал, а наш цикл продолжил ждать. Разбиралось всё сразу, когда приходило какое-то
//! настоящее posted-сообщение; чётное число накопившихся кликов возвращало состояние исходным —
//! «кликаю, изменений нет». Обработчик библиотеки вызывается прямо из оконной процедуры, в тот
//! же миг, когда пришёл клик, и очередь событий исчезает как класс.

use std::cell::RefCell;
use std::os::windows::process::CommandExt;
use std::process::Child;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};

use switch_core::engine::Engine;
use switch_core::journal::Journal;
use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
use windows::Win32::Foundation::{FALSE, HWND, LPARAM, WPARAM};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Shell::{
    NIF_INFO, NIIF_INFO, NIIF_WARNING, NIM_MODIFY, NOTIFYICONDATAW, Shell_NotifyIconW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, GetMessageW, MSG, PostQuitMessage, PostThreadMessageW, TranslateMessage,
    WM_QUIT,
};

/// Картинки вшиты в exe: двойной клик по `switch.exe` не должен зависеть от соседней папки с
/// ресурсами. Сырьё — `tools/make-tray-icons.py`, формат — сырой RGBA 32×32 без сжатия.
const ICON_ON: &[u8] = include_bytes!("../assets/tray-on.rgba");
const ICON_OFF: &[u8] = include_bytes!("../assets/tray-off.rgba");
/// Сторона картинки в пикселях. Должна совпадать с `SIZE` в генераторе, иначе `from_rgba`
/// отвергнет буфер (размер байт = сторона² · 4).
const ICON_SIZE: u32 = 32;

/// Идентификаторы пунктов меню: по ним узнаём событие. `MenuEvent::set_event_handler` в
/// библиотеке один на процесс, поэтому все три пункта разбираем здесь же.
const QUIT: &str = "switch.quit";
const SET_HOTKEY: &str = "switch.set-hotkey";
const SET_DOUBLE_HOTKEY: &str = "switch.set-double-hotkey";

/// Ребёнок открытого окна записи, чтобы второй клик не открыл второе окно: два рекордера читали
/// бы одни и те же нажатия, и человек не понял бы, какой из них что записал.
/// Живой ребёнок меню записи и маркер его окна.
///
/// Окно принадлежит не нам: мы запускаем `cmd.exe`, а рекордер — его ребёнок, поэтому pid-и
/// разные и искать окно по pid бессмысленно. Маркер (`--record-token`) придумываем здесь же и
/// передаём вниз: только так второй клик по пункту меню поднимет то же самое окно.
static RECORD: Mutex<Option<(Child, String)>> = Mutex::new(None);

/// Номер следующего окна записи: маркеры не должны повторяться, даже если pid перезаймут.
static RECORD_SEQ: AtomicU32 = AtomicU32::new(0);

// Иконка живёт в потоке трея. `TrayIcon` построен на `Rc` и не является `Send`, поэтому в
// глобальный обработчик (`Fn + Send + Sync + 'static`) его не положить. Обработчик вызывается
// этим же потоком — из оконной процедуры, — так что thread_local законный способ достать
// иконку, чтобы перекрасить её. Обычным комментарием, не rustdoc: на вызове макроса
// doc-комментарий не работает, и clippy на него ругается.
thread_local! {
    static TRAY: RefCell<Option<TrayIcon>> = const { RefCell::new(None) };
}

// Нить трея и её id нужны для [`quit`]: при перезапуске слушателя (сигнал Reload) процесс обязан
// снять иконку ДО выхода, иначе в лотке на несколько секунд повиснет мёртвая, а `Shell_NotifyIcon`
// от неё уже не отработает. `PostQuitMessage` работает только «из себя», поэтому держим id потока.
static WORKER: Mutex<Option<JoinHandle<()>>> = Mutex::new(None);
static THREAD_ID: AtomicU32 = AtomicU32::new(0);

/// Надпись под курсором по текущему состоянию. Пользователь должен понять, что за кликом
/// последует, до того как кликнет.
fn tooltip(on: bool) -> String {
    if on {
        "switch: перекодировка включена · левый клик — пауза · правый — меню".to_string()
    } else {
        "switch: на паузе, клавиши не перехватываются · левый клик — включить".to_string()
    }
}

// Окно, которому принадлежит иконка, и её номер внутри этого окна. Нужны для всплывающего
// уведомления: в `tray-icon` 0.28 своего API для balloon нет (проверено grep-ом по исходникам
// крейта), а оболочка Windows опознаёт иконку по паре `(hWnd, uID)`, которой та зарегистрирована.
// Держим атомарные копии, а не читаем `TRAY`: иконка лежит в thread_local потока трея, и доступ к
// ней из другого потока был бы скрытым требованием «звони только оттуда». HWND обнуляем при выходе
// потока — уходящей иконке уведомление не нужно.
static TRAY_HWND: AtomicIsize = AtomicIsize::new(0);

/// Номер иконки (`uID`). `tray-icon` берёт его из внутреннего счётчика и наружу не отдаёт, поэтому
/// номер неизвестен и подбирается пробой (см. [`balloon`]). Успешный запоминаем, чтобы не гадать
/// на каждом клике; 0 — «ещё не знаем».
static TRAY_UID: AtomicU32 = AtomicU32::new(0);

/// Скопировать текст в поле `NOTIFYICONDATAW` — массив `u16` с завершающим нулём.
///
/// Оболочка читает поле до первого нуля, поэтому опасна не сама обрезка, а отсутствие терминатора:
/// пишем не больше `dst.len() - 1` единиц UTF-16 и ставим ноль сразу за ними.
fn copy_wide(src: &str, dst: &mut [u16]) {
    let mut taken = 0usize;
    for unit in src.encode_utf16() {
        if taken + 1 >= dst.len() {
            break;
        }
        dst[taken] = unit;
        taken += 1;
    }
    dst[taken] = 0;
}

/// Отправить balloon для конкретной пары `(hwnd, uID)`; `true` — оболочка приняла уведомление.
///
/// Неизвестный номер даёт FALSE и никаких побочных эффектов: `NIM_MODIFY` ничего не создаёт, а
/// `(hWnd, uID)` уникален в пределах нашего окна, где иконка ровно одна. Поэтому перебор номеров
/// безопасен — ложные пробы молча отбиваются, а настоящая показывает текст.
fn send_balloon(hwnd: HWND, uid: u32, title: &str, text: &str, warn: bool) -> bool {
    let mut nid = NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: uid,
        // Только NIF_INFO: картинка, тултип и callback уже заданы регистрацией в `tray-icon`;
        // трогать их здесь нечем — меняем исключительно уведомление.
        uFlags: NIF_INFO,
        szInfoTitle: [0u16; 64],
        szInfo: [0u16; 256],
        // NIIF_INFO — синяя «i», NIIF_WARNING — жёлтый треугольник. Разные исходы должны
        // различаться без чтения текста: клик по меню «Выход» и отказ запуска — не одно и то же.
        dwInfoFlags: if warn { NIIF_WARNING } else { NIIF_INFO },
        ..Default::default()
    };
    copy_wide(title, &mut nid.szInfoTitle);
    copy_wide(text, &mut nid.szInfo);
    // SAFETY: структура заполнена значениями своих же размеров (`copy_wide` обрезает по границе
    // массива и гарантирует завершающий ноль), `hwnd` пришёл из [`TRAY_HWND`] — это окно, созданное
    // `tray-icon` в этом процессе и ещё не уничтоженное; `Shell_NotifyIconW` структуру только
    // читает и указателей не сохраняет.
    unsafe { Shell_NotifyIconW(NIM_MODIFY, &nid) != FALSE }
}

/// Показать всплывающее уведомление от имени иконки трея.
///
/// Зачем оно нужно: журнал человек не читает, а на Windows 11 иконка по умолчанию спрятана в
/// свороте лотка, поэтому итог клика по меню обязан появиться сам — иначе действие выглядит
/// молчаливым отказом (претензия от 2026-12-06: «не вижу, что сработало»).
///
/// Если оболочка отказала всем номерам, пишем только в журнал: показывать balloon про то, что
/// balloon не показался, нечем — той же отказавшей оболочкой.
fn balloon(title: &str, text: &str, warn: bool, journal: &Journal) {
    let raw = TRAY_HWND.load(Ordering::SeqCst);
    if raw == 0 {
        journal.line("tray: уведомление не показать — иконка уже снята");
        return;
    }
    let hwnd = HWND(raw as *mut core::ffi::c_void);
    // Кэшированный номер пробуем первым: в обычном случае это он и есть, и перебор не нужен.
    let cached = TRAY_UID.load(Ordering::SeqCst);
    for uid in [cached].into_iter().chain(1..=8u32) {
        if uid == 0 {
            continue;
        }
        // Порядок важен: balloon отправляем тем же вызовом, которым `tray-icon` регистрировал
        // иконку этого процесса, — окно живёт, пока нить трея не вышла из цикла сообщений.
        if send_balloon(hwnd, uid, title, text, warn) {
            TRAY_UID.store(uid, Ordering::SeqCst);
            return;
        }
    }
    journal.line("tray error: уведомление не принято оболочкой (иконка по (hwnd, uID) не найдена)");
}

/// Собрать картинку состояния. Строим на месте, а не держим в замыкании: `Icon` на Windows —
/// обёртка над HICON с `unsafe impl Send`, но без `Sync`, а обработчик требует и того и другого.
fn icon(off: bool) -> Result<Icon, String> {
    let (bytes, name) = if off {
        (ICON_OFF, "tray-off.rgba")
    } else {
        (ICON_ON, "tray-on.rgba")
    };
    Icon::from_rgba(bytes.to_vec(), ICON_SIZE, ICON_SIZE).map_err(|e| format!("{name}: {e}"))
}

/// Запустить поток трея и запомнить его для [`quit`]. Ошибок не возвращаем принципиально:
/// отсутствие иконки не повод не перехватывать клавиши, и причина всё равно уходит в журнал.
pub fn spawn(journal: Arc<Journal>, engine: Arc<Mutex<Engine>>) {
    let worker = thread::Builder::new()
        .name("switch-tray".into())
        .spawn(move || run(journal, engine));
    *WORKER.lock().expect("worker lock poisoned") = worker.ok();
}

/// Снять иконку и дождаться нити трея. Вызывать перед выходом процесса, который перезапускает
/// себя: «умер и лоток почистился сам» не работает — оболочка держит мёртвую иконку до клика.
///
/// Выход по пункту меню идёт не сюда: там нить уже сама выходит и зовёт `stop_listen()`.
pub fn quit() {
    let id = THREAD_ID.swap(0, Ordering::SeqCst);
    if id != 0 {
        // SAFETY: PostThreadMessageW только кладёт сообщение в очередь нашего потока.
        unsafe {
            let _ = PostThreadMessageW(id, WM_QUIT, WPARAM(0), LPARAM(0));
        }
    }
    if let Some(worker) = WORKER.lock().expect("worker lock poisoned").take() {
        let _ = worker.join();
    }
}

/// Открыть окно, где рекордер просит нажать комбинацию.
///
/// Про окно надо понимать главное: оно НЕ наше. Наш процесс только прицеплен к консоли, а окно
/// создаёт и показывает хост — верхний уровень принадлежит терминальному приложению, а не
/// `cmd.exe`. `GetConsoleWindow()` из-под ConPTY отдаёт служебное невидимое окно псевдоконсоли,
/// поэтому поднять его нельзя в принципе; окно записи ищем по маркеру в заголовке
/// (`switch_win::console_window`) и поднимаем уже верхний уровень.
///
/// Почему через `cmd.exe /c`, а не самим `switch.exe` с флагом `CREATE_NEW_CONSOLE`: замер
/// 2026-12-06 (тот же `--stdio-probe`, файл `.sandbox/probe-last.txt`). GUI-ребёнок с
/// `CREATE_NEW_CONSOLE` остаётся без консоли — `console=false`, и `prepare_stdio` отправляет его
/// вывод в `NUL`, то есть подсказок человек не увидел бы вовсе. Под `cmd /c` процесс цепляется к
/// консоли родителя (`console=true`, `attached=true`, подменено 3 ручки) и печатает в окно.
///
/// `chcp 65001` — чтобы итог записи и текст `pause` совпали с UTF-8 наших сообщений; `echo.` и
/// `pause` — чтобы окно не закрылось в тот же миг, как рекордер отработал: там последняя строка
/// про то, применился ли конфиг на лету.
fn spawn_record(flag: &str, journal: &Arc<Journal>) {
    const CREATE_NEW_CONSOLE: u32 = 0x0000_0010;
    let mut slot = RECORD.lock().expect("record child lock poisoned");
    if let Some((child, token)) = slot.as_mut() {
        // `Some(child)` ниже по функции появляется только после удачного spawn, поэтому дождаться
        // здесь обязаны: отказ означает, что процесс исчез из-под нас (его убили или он завершился
        // между проверкой и этим моментом).
        match child.try_wait() {
            // Окно ещё живо — значит рекордер ждёт нажатий или подтверждения. Второй клик по тому
            // же пункту — не «пропускаем», а поднимаем это окно: человек кликнул именно за ним.
            Ok(None) => {
                let steps = switch_win::console_window::raise(token);
                journal.line(&format!(
                    "tray: окно записи уже открыто ({flag}, токен {token}) — поднимаем: {steps}"
                ));
                balloon(
                    "Окно записи поднято",
                    "Рекордер ждёт нажатия в том же окне. Не видишь его — посмотри вкладку \
                     терминала: окно принадлежит терминалу, а не нам.",
                    false,
                    journal,
                );
                return;
            }
            Ok(_) => *slot = None,
            Err(err) => {
                journal.line(&format!(
                    "tray error: состояние окна записи не узнать: {err}"
                ));
                *slot = None;
            }
        }
    }
    let exe = match std::env::current_exe() {
        Ok(exe) => exe,
        Err(err) => {
            journal.line(&format!("tray error: свой путь не узнать: {err}"));
            balloon(
                "Окно записи не открыто",
                &format!("Свой путь не определить: {err}"),
                true,
                journal,
            );
            return;
        }
    };
    // Маркер окна придумываем здесь и отдаём вниз вместе с командой: поднять окно сможет только
    // тот, кто знает, какой заголовок искать. Формат — pid трея плюс счётчик попыток: pid сам по
    // себе не отличает первое окно записи от второго после перезапуска.
    let token = format!(
        "{}-{}",
        std::process::id(),
        RECORD_SEQ.fetch_add(1, Ordering::SeqCst) + 1
    );
    // Аргументы передаём по одному: `std` сам берет в кавычки путь, если в нём есть пробел, а
    // `&` и `>nul` остаются отдельными словами, которые разбирает cmd. Кавычки вокруг всего
    // выражения cmd понял бы иначе — его правила экранирования отличаются от CreateProcessW.
    // Список собран из `&OsStr`, чтобы путь и строковые ключи встали в один вектор.
    let parts: Vec<&std::ffi::OsStr> = vec![
        std::ffi::OsStr::new("/c"),
        std::ffi::OsStr::new("chcp"),
        std::ffi::OsStr::new("65001"),
        std::ffi::OsStr::new(">nul"),
        std::ffi::OsStr::new("&"),
        exe.as_os_str(),
        std::ffi::OsStr::new(flag),
        std::ffi::OsStr::new("--record-token"),
        std::ffi::OsStr::new(&token),
        std::ffi::OsStr::new("&"),
        std::ffi::OsStr::new("echo."),
        std::ffi::OsStr::new("&"),
        std::ffi::OsStr::new("pause"),
    ];
    let child = std::process::Command::new("cmd.exe")
        .args(parts)
        .creation_flags(CREATE_NEW_CONSOLE)
        .spawn();
    match child {
        Ok(child) => {
            journal.line(&format!(
                "tray: открыто окно записи {flag} (pid {}, токен {token})",
                child.id()
            ));
            balloon(
                "Окно записи открыто",
                "Нажми в нём нужную комбинацию клавиш. Одиночную — для перекодировки, двойную — \
                 если назначаешь её. Итог: «применено» или «отменено», окно закроется по Enter.",
                false,
                journal,
            );
            // Окно терминала появляется не в тот же миг, и право выйти на передний план система
            // нам не всегда отдаёт, поэтому подъём — отдельным потоком с ожиданием: цикл сообщений
            // трея не должен спать три секунды.
            let raise_token = token.clone();
            *slot = Some((child, token));
            drop(slot);
            let journal_clone = journal.clone();
            if let Err(err) = std::thread::Builder::new()
                .name("switch-record-raise".into())
                .spawn(move || {
                    let steps = switch_win::console_window::raise_after_spawn(&raise_token);
                    journal_clone.line(&format!(
                        "tray: подъём окна записи (токен {raise_token}): {steps}"
                    ));
                })
            {
                journal.line(&format!("tray error: подъём окна записи не запущен: {err}"));
            }
        }
        Err(err) => {
            journal.line(&format!("tray error: окно записи не открыто: {err}"));
            balloon(
                "Окно записи не открыто",
                &format!("cmd.exe не стартовал: {err}"),
                true,
                journal,
            );
        }
    }
}

fn run(journal: Arc<Journal>, engine: Arc<Mutex<Engine>>) {
    let menu = Menu::new();
    let items = [
        (SET_HOTKEY, "Назначить одиночный хоткей"),
        (SET_DOUBLE_HOTKEY, "Назначить двойной хоткей"),
    ];
    for (id, title) in items {
        if let Err(err) = menu.append(&MenuItem::with_id(id, title, true, None)) {
            journal.line(&format!("tray error: меню «{title}» не собрано: {err}"));
            return;
        }
    }
    if let Err(err) = menu.append(&PredefinedMenuItem::separator()) {
        journal.line(&format!("tray error: разделитель меню не поставлен: {err}"));
        return;
    }
    if let Err(err) = menu.append(&MenuItem::with_id(QUIT, "Выход", true, None)) {
        journal.line(&format!("tray error: меню «Выход» не собрано: {err}"));
        return;
    }
    let start_icon = match icon(false) {
        Ok(icon) => icon,
        Err(err) => {
            journal.line(&format!("tray error: {err}"));
            return;
        }
    };
    let tray = match TrayIconBuilder::new()
        .with_menu(Box::new(menu))
        .with_icon(start_icon)
        .with_tooltip(tooltip(true))
        // По умолчанию включён: левый клик показал бы меню вместо тумблера.
        .with_menu_on_left_click(false)
        .build()
    {
        Ok(tray) => tray,
        Err(err) => {
            journal.line(&format!("tray error: иконка не поставлена: {err}"));
            return;
        }
    };
    TRAY.with(|slot| *slot.borrow_mut() = Some(tray.clone()));
    // Окно иконки нужно для balloon-подтверждений. Записываем сразу после сборки: события трея
    // приходят в этот же поток, но номер держим в атомарной переменной, чтобы не зависеть от
    // этого факта.
    TRAY_HWND.store(tray.window_handle() as isize, Ordering::SeqCst);

    // Флаг «проигнорировать следующий левый вверх». Двойной клик Windows даёт
    // «вниз, вверх, двойной, вверх»: без флага состояние переключилось бы дважды, и человек
    // увидел бы «ничего не произошло».
    let suppress = Arc::new(AtomicBool::new(false));
    let quit = Arc::new(AtomicBool::new(false));

    // `set_event_handler` действует ровно один раз на процесс (в библиотеке это OnceLock),
    // поэтому обработчик ставится здесь, до цикла, и второго трея в процессе быть не должно.
    {
        let journal = Arc::clone(&journal);
        let engine = Arc::clone(&engine);
        let suppress = Arc::clone(&suppress);
        TrayIconEvent::set_event_handler(Some(move |event| match event {
            TrayIconEvent::DoubleClick {
                button: MouseButton::Left,
                ..
            } => suppress.store(true, Ordering::SeqCst),
            TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } => toggle(&journal, &engine, &suppress),
            // Правый «вверх» не трогаем: по нему меню показывает сама библиотека.
            _ => {}
        }));
    }
    {
        let journal = Arc::clone(&journal);
        let quit = Arc::clone(&quit);
        MenuEvent::set_event_handler(Some(Arc::new(move |event| {
            if event.id == QUIT {
                quit.store(true, Ordering::SeqCst);
                // Постим WM_QUIT в очередь этого же потока: `GetMessageW` вернёт 0, цикл выйдет,
                // иконка снимется, а слушатель остановим ниже через stop_listen().
                unsafe { PostQuitMessage(0) };
            } else if event.id == SET_HOTKEY {
                spawn_record("--set-hotkey", &journal);
            } else if event.id == SET_DOUBLE_HOTKEY {
                spawn_record("--set-double-hotkey", &journal);
            }
        })));
    }
    journal.line(
        "tray: иконка в трее (левый клик — вкл/выкл, правый — меню: одиночный хоткей, двойной \
         хоткей, Выход)",
    );
    THREAD_ID.store(unsafe { GetCurrentThreadId() }, Ordering::SeqCst);

    let mut msg = MSG::default();
    // Возврат <= 0 — WM_QUIT: его постит либо наш обработчик меню «Выход» (`PostQuitMessage`),
    // либо [`quit`] из потока, который решает перезапустить слушателя (`PostThreadMessageW`).
    // Оба исхода означают «цикл окончен». Сам цикл нужен затем, чтобы оконная процедура иконки
    // получала время работать.
    while unsafe { GetMessageW(&mut msg, None, 0, 0) }.0 > 0 {
        unsafe {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    THREAD_ID.store(0, Ordering::SeqCst);

    if quit.load(Ordering::SeqCst) {
        journal.line("tray: выход по меню");
        // Просим поток хука выйти из своего цикла сообщений: `run()` в main вернётся, и процесс
        // завершится сам — с закрытым журналом и освобождённым мьютексом экземпляра.
        switch_win::stop_listen();
    } else {
        journal.line("tray: иконка снята по внешнему требованию выхода");
    }
    TRAY_HWND.store(0, Ordering::SeqCst);
    TRAY.with(|slot| *slot.borrow_mut() = None);
    // Порядок важен: `drop` снимает иконку из лотка, а процесс живёт ещё несколько миллисекунд.
    drop(tray);
}

/// Инвертируем состояние движка и перекрашиваем иконку. Движок — единственный источник истины:
/// своя копия флага разошлась бы с ним при первом же сбое замка.
fn toggle(journal: &Journal, engine: &Arc<Mutex<Engine>>, suppress: &AtomicBool) {
    if suppress.swap(false, Ordering::SeqCst) {
        return;
    }
    let enabled = match engine.lock() {
        Ok(mut guard) => {
            let next = !guard.is_enabled();
            guard.set_enabled(next);
            next
        }
        // Замок «отравлен» паникой другого потока. Менять состояние наугад не будем.
        Err(_) => {
            journal.line("tray error: движок недоступен (замок отравлен), клик проигнорирован");
            balloon(
                "Состояние не изменилось",
                "Движок недоступен: клик по иконке пропущен.",
                true,
                journal,
            );
            return;
        }
    };
    let picture = match icon(!enabled) {
        Ok(picture) => picture,
        Err(err) => {
            journal.line(&format!("tray error: {err}"));
            return;
        }
    };
    let Some(tray) = TRAY.with(|slot| slot.borrow().clone()) else {
        journal.line("tray error: иконка недоступна (поток её уже снял), клик проигнорирован");
        return;
    };
    if let Err(err) = tray.set_icon(Some(picture)) {
        journal.line(&format!("tray error: иконка не обновилась: {err}"));
    }
    if let Err(err) = tray.set_tooltip(Some(tooltip(enabled))) {
        journal.line(&format!("tray error: подсказка не обновилась: {err}"));
    }
    journal.line(&format!(
        "tray: перекодировка {} ({})",
        if enabled {
            "включена"
        } else {
            "выключена"
        },
        if enabled {
            "правила работают"
        } else {
            "клавиши идут приложениям"
        }
    ));
    // Подтверждение тем же способом, что и пункты меню: перекраска иконки на Windows 11 обычно
    // невидима (иконка лежит в свороте лотка), и без balloons человек не понимает, сработал ли
    // клик.
    balloon(
        if enabled {
            "Перекодировка включена"
        } else {
            "Перекодировка на паузе"
        },
        if enabled {
            "Хоткеи перехватываются, текст перекодировается. Левый клик — пауза."
        } else {
            "Клавиши уходят приложениям как есть. Левый клик — включить снова."
        },
        false,
        journal,
    );
}
