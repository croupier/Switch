//! Иконка в системном лотке: левый клик — пауза/возобновление, правый — меню с пунктом «Выход».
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
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};

use switch_core::engine::Engine;
use switch_core::journal::Journal;
use tray_icon::menu::{Menu, MenuEvent, MenuItem};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
use windows::Win32::Foundation::{LPARAM, WPARAM};
use windows::Win32::System::Threading::GetCurrentThreadId;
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

/// Идентификатор пункта «Выход»: по нему узнаём событие меню.
const QUIT: &str = "switch.quit";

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

fn run(journal: Arc<Journal>, engine: Arc<Mutex<Engine>>) {
    let menu = Menu::new();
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
        let quit = Arc::clone(&quit);
        MenuEvent::set_event_handler(Some(Arc::new(move |event| {
            if event.id == QUIT {
                quit.store(true, Ordering::SeqCst);
                // Постим WM_QUIT в очередь этого же потока: `GetMessageW` вернёт 0, цикл выйдет,
                // иконка снимется, а слушатель остановим ниже через stop_listen().
                unsafe { PostQuitMessage(0) };
            }
        })));
    }
    journal.line("tray: иконка в трее (левый клик — вкл/выкл, правый — меню «Выход»)");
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
}
