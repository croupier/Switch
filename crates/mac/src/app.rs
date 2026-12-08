//! Главный поток процесса как цикл AppKit: без запущенного `NSApplication` иконка в строке
//! состояния есть, а кликов по ней нет.
//!
//! Почему цикл обязан жить на главном потоке, а не на своей нити, как на Windows: `tray-icon` на
//! macOS работает через `muda`, а та создаёт `NSMenu` и `NSStatusItem` только на главном потоке —
//! `MainThreadMarker::new()` на другой нити отвечает `None`, и крейт падает на
//! `expect("muda::Menu can only be created on the main thread")` (muda 0.22.2,
//! `platform_impl/macos/mod.rs:125`). Значит главный поток отдаётся циклу AppKit, а перехват
//! клавиш уезжает на рабочую нить: `tap::listen` крутит свой `CFRunLoop` и останавливается из
//! другой нити ([`crate::tap::quit`]) ещё с этапа 2, так что менять в нём нечего.
//!
//! Выход — по флагу [`request_stop`]: ставит его любая нить, а главный поток сам видит флаг на
//! тике таймера и зовёт `stop:` оттуда, где его и ждут. `CFRunLoopSource` не взят потому, что
//! безопасной обёртки для источника произвольного колбэка в `core-foundation` 0.10 нет
//! (`CFRunLoopSource::new` отсутствует, есть только `from_file_descriptor`), а файловая трубка ради
//! одного флага — лишний способ получить ошибку в месте, где её никто не ждёт.

use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, Ordering};

use core_foundation::date::CFAbsoluteTimeGetCurrent;
use core_foundation::runloop::{
    CFRunLoop, CFRunLoopTimer, CFRunLoopTimerContext, CFRunLoopTimerRef, kCFRunLoopDefaultMode,
};
use objc2::MainThreadMarker;
use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy, NSStatusItem};

/// Как часто главный поток смотрит на флаг выхода. Задержка в четверть секунды на исходе процесса
/// не видна, а чаще — значит будить цикл без причины.
const TICK: f64 = 0.25;

/// Выход из цикла запрошен. Отдельный флаг нужен по той же причине, что и в `tap`: `stop:` на не
/// запущенном цикле не делает ничего, и без флага просьба, пришедшая между настройкой цикла и
/// `app.run()`, потерялась бы — процесс висел бы в AppKit до конца жизни.
static STOP: AtomicBool = AtomicBool::new(false);

/// Попросить главный цикл закончить. Ошибок не возвращает принципиально: если цикла сейчас нет,
/// флаг дождётся [`run`] и тот выйдет, не начиная.
pub fn request_stop() {
    STOP.store(true, Ordering::SeqCst);
}

/// Что система сама знает про картинку иконки в строке состояния.
pub struct IconState {
    /// `NSImage.isTemplate` — то есть перекрашиванием силуэта под светлую и тёмную панель занимается
    /// система, а мы лишь дали ей альфу.
    pub template: bool,
    /// Размер картинки в пунктах, каким его AppKit будет рисовать в панели.
    pub width: f64,
    pub height: f64,
}

/// Мы на главном потоке процесса?
///
/// Спрашивает [`crate::app`] для трея заранее: `muda` на чужой нити не возвращает ошибку, а падает
/// на `expect` внутри `Menu::new()` (muda 0.22.2, `platform_impl/macos/mod.rs:125`) — то есть
/// ломает процесс вместо того, чтобы оставить перехват клавиш без иконки.
pub fn on_main_thread() -> bool {
    MainThreadMarker::new().is_some()
}

/// Прочитать состояние иконки у AppKit, а не у себя.
///
/// Живой проверке шага 6.2 нужен именно внешний ответ: `TrayIcon::icon_is_template()` возвращает
/// тот самый флаг, который мы положили в `set_icon_templated` (tray-icon 0.27.0,
/// `platform_impl/macos/mod.rs:629` — чтение `self.attrs`), и проверять им нечего. Здесь же
/// читается `isTemplate` у того `NSImage`, который реально висит на кнопке.
///
/// `MainThreadMarker` берём внутри, а не принимаем параметром: у `crates/app` нет своей зависимости
/// от `objc2-app-kit`, и просить его называть типы AppKit значило бы завести второй комплект
/// связанных черт в общем манифесте. Вне главного потока картинки и нет — там `NSStatusItem`
/// всё равно не создать.
pub fn icon_state(item: &NSStatusItem) -> Result<IconState, String> {
    let Some(mtm) = MainThreadMarker::new() else {
        return Err("состояние иконки читается на главном потоке".to_string());
    };
    let button = item
        .button(mtm)
        .ok_or("у элемента строки состояния нет кнопки")?;
    let image = button.image().ok_or("на кнопке элемента нет картинки")?;
    let size = image.size();
    Ok(IconState {
        template: image.isTemplate(),
        width: size.width,
        height: size.height,
    })
}

/// Одинарный это клик по иконке или второй удар двойного.
///
/// `tray-icon` на macOS различия не знает: обработчику приходит пара «вниз/вверх» на КАЖДОЕ
/// нажатие (platform_impl/macos/mod.rs, методы `mouseDown:`/`mouseUp:`; `TrayIconEvent::DoubleClick`
/// этим бекендом не создаётся вовсе — grep по файлу даёт ноль совпадений). Значит двойной клик
/// перевернул бы состояние дважды, и человек увидел бы «кликаю — ничего не происходит» — ровно тот
/// дефект, что на Windows лечился флагом `suppress`. Удары считает сама AppKit в `clickCount`, и
/// поле он держит актуальным, пока мы сидим внутри вызвавшего нас метода, — поэтому читаем
/// `currentEvent` здесь, а не заводим свой таймер между кликами.
///
/// `false` — когда события нет: не главный поток, теста без цикла, клавиатурный вызов пункта.
pub fn is_double_click() -> bool {
    let Some(mtm) = MainThreadMarker::new() else {
        return false;
    };
    let Some(event) = NSApplication::sharedApplication(mtm).currentEvent() else {
        return false;
    };
    event.clickCount() >= 2
}

/// Поднять `NSApplication` и крутить его цикл на вызывающем потоке, пока не попросили выход.
///
/// `Err` — только «это не главный поток»: молча не поднять иконку нельзя, человек иначе примет
/// отсутствие трея за сломанный перехват. Вызов не сбрасывает [`STOP`]: сброс открыл бы ту же
/// гонку, которую закрывает проверка перед `app.run()`.
pub fn run() -> Result<(), String> {
    let Some(mtm) = MainThreadMarker::new() else {
        return Err("цикл AppKit поднимается только на главном потоке процесса".to_string());
    };
    let app = NSApplication::sharedApplication(mtm);
    // Резидент без иконки в доке. `LSUIElement` есть у собранного бандла, а голый
    // `target/release/switch` запускается без `Info.plist`, и без этой строки программа встала бы
    // в док и в ⌘-Tab — слушателю клавиш там не место.
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    // Колбэков контекста у нас нет (`info` не нужен — состояние живёт в статиках), поэтому все
    // указатели нулевые, и структура может лежать на стеке: `CFRunLoopTimerCreate` копирует её.
    let mut context = CFRunLoopTimerContext {
        version: 0,
        info: null_mut(),
        retain: None,
        release: None,
        copyDescription: None,
    };
    let timer = CFRunLoopTimer::new(
        // `fireDate` — абсолютная отметка, поэтому отсчитываем тик от текущего момента.
        // SAFETY: `CFAbsoluteTimeGetCurrent` — системная функция без предусловий.
        (unsafe { CFAbsoluteTimeGetCurrent() }) + TICK,
        TICK,
        0,
        0,
        on_tick,
        &mut context,
    );
    let run_loop = CFRunLoop::get_current();
    // SAFETY: константа — указатель на статический `CFString`, отданный системной библиотекой
    // (тот же приём, что в `tap::listen`, и та же причина не писать свою строку).
    let mode = unsafe { kCFRunLoopDefaultMode };
    run_loop.add_timer(&timer, mode);
    if !STOP.load(Ordering::SeqCst) {
        app.run();
    }
    run_loop.remove_timer(&timer, mode);
    Ok(())
}

/// Тик таймера выхода. Приходит он на главном потоке — там, где и ждут `-[NSApplication stop:]`.
extern "C" fn on_tick(_timer: CFRunLoopTimerRef, _info: *mut c_void) {
    if !STOP.load(Ordering::SeqCst) {
        return;
    }
    // Вне главного потока таймер не сработает, но `MainThreadMarker` дешевле проверки, чем
    // паника на неверном потоке: `None` здесь означал бы, что цикл AppKit уехал не туда.
    if let Some(mtm) = MainThreadMarker::new() {
        NSApplication::sharedApplication(mtm).stop(None);
    }
}

#[cfg(test)]
mod tests {
    use super::{request_stop, run};
    use std::sync::atomic::Ordering;

    /// Цикл AppKit на чужой нити обязан отказаться, а не зависнуть: `tray_macos` строит на этом
    /// отказе свою запасную ветку «слушаем без иконки».
    #[test]
    fn cycle_refuses_a_secondary_thread() {
        let out = std::thread::spawn(run).join().expect("нить не паниковала");
        assert!(out.is_err(), "чужая нить не должна получить цикл AppKit");
    }

    /// Просьба выхода переживает отсутствие цикла: [`run`] на главном потоке обязан выйти сразу,
    /// не дождавшись первого тика. Флаг глобальный на процесс, поэтому тест проверяет именно
    /// установку флага, а не полный цикл (он требует GUI-сессии).
    #[test]
    fn request_stop_raises_the_flag() {
        request_stop();
        assert!(super::STOP.load(Ordering::SeqCst));
    }
}
