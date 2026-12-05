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
//! Почему события читаются из каналов, а не через `set_event_handler`. `TrayIcon` внутри —
//! `Rc<RefCell<..>>`, то есть не `Send`, и в глобальный обработчик-замыкание (`Fn + Send + Sync`)
//! его не положить. Зато у библиотеки есть глобальные каналы-приёмники `TrayIconEvent::receiver()` и
//! `MenuEvent::receiver()`: обработчик кладёт событие в канал, а мы забираем его здесь, в том же
//! потоке, где живёт иконка. Событие появляется в канале во время `DispatchMessageW`, поэтому
//! опрос после разбора сообщения — и поток никогда не «спит вхолостую».

use std::sync::{Arc, Mutex};
use std::thread;

use switch_core::engine::Engine;
use switch_core::journal::Journal;
use tray_icon::menu::{Menu, MenuEvent, MenuItem};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, GetMessageW, MSG, TranslateMessage,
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

/// Надпись под курсором по текущему состоянию. Пользователь должен понять, что за кликом
/// последует, до того как кликнет.
fn tooltip(on: bool) -> String {
    if on {
        "switch: перекодировка включена · левый клик — пауза · правый — меню".to_string()
    } else {
        "switch: на паузе, клавиши не перехватываются · левый клик — включить".to_string()
    }
}

fn icon(off: bool) -> Result<Icon, String> {
    let (bytes, name) = if off {
        (ICON_OFF, "tray-off.rgba")
    } else {
        (ICON_ON, "tray-on.rgba")
    };
    Icon::from_rgba(bytes.to_vec(), ICON_SIZE, ICON_SIZE).map_err(|e| format!("{name}: {e}"))
}

/// Запустить поток трея. Ошибка возврата — «иконки не будет», слушатель при этом работает:
/// отсутствие трея не повод не перехватывать клавиши, но повод написать в журнал.
pub fn spawn(journal: Arc<Journal>, engine: Arc<Mutex<Engine>>) -> thread::JoinHandle<()> {
    thread::spawn(move || run(&journal, &engine))
}

fn run(journal: &Journal, engine: &Arc<Mutex<Engine>>) {
    let (on, off) = match (icon(false), icon(true)) {
        (Ok(on), Ok(off)) => (on, off),
        (Err(err), _) | (Ok(_), Err(err)) => {
            journal.line(&format!("tray error: {err}"));
            return;
        }
    };

    let menu = Menu::new();
    if let Err(err) = menu.append(&MenuItem::with_id(QUIT, "Выход", true, None)) {
        journal.line(&format!("tray error: меню «Выход» не собрано: {err}"));
        return;
    }

    // `menu_on_left_click` по умолчанию включён: левый клик показал бы меню вместо тумблера.
    let tray = match TrayIconBuilder::new()
        .with_menu(Box::new(menu))
        .with_icon(on.clone())
        .with_tooltip(tooltip(true))
        .with_menu_on_left_click(false)
        .build()
    {
        Ok(tray) => tray,
        Err(err) => {
            journal.line(&format!("tray error: иконка не поставлена: {err}"));
            return;
        }
    };
    journal.line("tray: иконка в трее (левый клик — вкл/выкл, правый — меню «Выход»)");

    // Второе событие от двойного клика: Windows шлёт «вниз», «вверх», «двойной», «вверх».
    // Без этого флага двойной клик переключил бы состояние дважды — визуально «ничего не
    // произошло», и человек решил бы, что тумблер сломан.
    let mut ignore_next_left_up = false;
    let mut quit = false;
    let mut msg = MSG::default();
    while !quit {
        // Возврат <= 0 — это WM_QUIT (мы постим его сами при «Выходе») или ошибка. Оба исхода
        // означают «цикл окончен».
        let got = unsafe { GetMessageW(&mut msg, None, 0, 0) };
        if got.0 <= 0 {
            break;
        }
        unsafe {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        // Клики по иконке.
        while let Ok(event) = TrayIconEvent::receiver().try_recv() {
            match event {
                TrayIconEvent::DoubleClick {
                    button: MouseButton::Left,
                    ..
                } => ignore_next_left_up = true,
                TrayIconEvent::Click {
                    button: MouseButton::Left,
                    button_state: MouseButtonState::Up,
                    ..
                } => {
                    if ignore_next_left_up {
                        ignore_next_left_up = false;
                        continue;
                    }
                    toggle(journal, engine, &tray, &on, &off);
                }
                _ => {}
            }
        }

        // Пункты меню. Меню Windows показывает модальный цикл внутри wndproc, поэтому событие
        // приходит сюда уже после того, как меню закрылось.
        while let Ok(event) = MenuEvent::receiver().try_recv() {
            if event.id == QUIT {
                quit = true;
            }
        }
    }

    if quit {
        journal.line("tray: выход по меню");
        // Просим поток хука выйти из своего цикла сообщений: `run()` в main вернётся, и процесс
        // завершится сам — с закрытым журналом и освобождённым мьютексом экземпляра.
        switch_win::stop_listen();
    }
    // Порядок важен: `drop` снимает иконку из лотка, а процесс ещё жив несколько миллисекунд.
    drop(tray);
}

/// Инвертируем состояние движка и подкрашиваем иконку. Движок — единственный источник истины:
/// своя копия флага разошлась бы с ним при первом же сбое замка.
fn toggle(journal: &Journal, engine: &Arc<Mutex<Engine>>, tray: &TrayIcon, on: &Icon, off: &Icon) {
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
    let (icon, name) = if enabled {
        (on, "включена")
    } else {
        (off, "выключена")
    };
    if let Err(err) = tray.set_icon(Some(icon.clone())) {
        journal.line(&format!("tray error: иконка не обновилась: {err}"));
    }
    if let Err(err) = tray.set_tooltip(Some(tooltip(enabled))) {
        journal.line(&format!("tray error: подсказка не обновилась: {err}"));
    }
    journal.line(&format!(
        "tray: перекодировка {name} ({})",
        if enabled {
            "правила работают"
        } else {
            "клавиши идут приложениям"
        }
    ));
}
