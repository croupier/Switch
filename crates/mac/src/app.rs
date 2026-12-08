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
//! Выход — по флагу [`request_stop`]: ставит его любая нить, а главный поток сам смотрит на флаг
//! между порциями событий. `CFRunLoopSource` не взят потому, что безопасной обёртки для источника
//! произвольного колбэка в `core-foundation` 0.10 нет (`CFRunLoopSource::new` отсутствует, есть
//! только `from_file_descriptor`), а файловая трубка ради одного флага — лишний способ получить
//! ошибку в месте, где её никто не ждёт.
//!
//! Почему качаем события сами, а не зовём `-[NSApplication run]`: замер 2026-12-08 на мини
//! (билд 204, `--signal takeover`). Цикл был поднят, таймер на 0.25 с на главном потоке срабатывал
//! (первый тик виден в выводе), флаг выхода тик увидел и `-[NSApplication stop:]` был вызван — а
//! `run` из этого не вышел: через 34 с процесс всё ещё сидел в
//! `nextEventMatchingMask → __CFRunLoopServiceMachPort → mach_msg` (снимок `sample`), и был снят
//! только `SIGTERM`. То есть выход пришлось бы оформлять через `terminate:`, а это `exit()` внутри
//! AppKit: минуется и разбор причин выхода в `crates/app`, и перезапуск по Reload. Ручная перекачка
//! `nextEventMatchingMask:untilDate:inMode:dequeue:` + `sendEvent:` — тот же код, что `run` делает
//! внутри, только условие выхода наше. Её же использует tao (транспортное окно Tauri-окна настройки),
//! так что клики по пунктам строки состояния через неё приходят.

use std::sync::atomic::{AtomicBool, Ordering};

use objc2::MainThreadMarker;
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSEventMask, NSStatusItem,
};
use objc2_foundation::{NSDate, NSDefaultRunLoopMode};

/// Сколько секунд главный поток ждёт одно событие за раз. Столько же в худшем случае человек ждёт
/// реакции на `--signal takeover`; задержка в двадцую долю секунды на глаз не видна, а меньше —
/// значит будить цикл без причины.
const POLL: f64 = 0.05;

/// Выход из цикла запрошен. Отдельный флаг нужен по той же причине, что и в `tap`: просьба,
/// пришедшая между настройкой цикла и первым обращением к нему, не должна потеряться — без флага
/// процесс висел бы в AppKit до конца жизни.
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
/// гонку, которую закрывает проверка перед первым обращением к циклу.
pub fn run() -> Result<(), String> {
    let Some(mtm) = MainThreadMarker::new() else {
        return Err("цикл AppKit поднимается только на главном потоке процесса".to_string());
    };
    let app = NSApplication::sharedApplication(mtm);
    // Резидент без иконки в доке. `LSUIElement` есть у собранного бандла, а голый
    // `target/release/switch` запускается без `Info.plist`, и без этой строки программа встала бы
    // в док и в ⌘-Tab — слушателю клавиш там не место.
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    // Без `-[NSApp run]` эту работу никто за нас не сделает: связь с WindowServer, регистрация в
    // сессии пользователя и `applicationDidFinishLaunching`.
    app.finishLaunching();
    while !STOP.load(Ordering::SeqCst) {
        // `None` вместо даты означало бы «ждать до первого события» — и выход, запрошенный при
        // пустой очереди событий, не пришёл бы никогда. Поэтому дата на `POLL` секунд вперёд.
        let until = NSDate::dateWithTimeIntervalSinceNow(POLL);
        // SAFETY: `NSDefaultRunLoopMode` — статическая строка режима из Foundation, указатель живёт
        // всё время процесса.
        let mode = unsafe { NSDefaultRunLoopMode };
        match app.nextEventMatchingMask_untilDate_inMode_dequeue(
            // То же значение, что у `NSAnyEventMask` = `NSUIntegerMax` (objc2-app-kit 0.3.2,
            // generated/NSEvent.rs:375): брать сам статик нельзя — он помечен `#[deprecated]`, а
            // clippy не оставляет предупреждений в этом слое.
            NSEventMask(usize::MAX as _),
            Some(&until),
            mode,
            true,
        ) {
            // Отдать событие AppKit обязан именно `sendEvent:`: у элемента строки состояния действие
            // живёт в кнопке, а кнопка вызывается из рассылки событий приложения.
            Some(event) => app.sendEvent(&event),
            None => continue,
        }
    }
    Ok(())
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
