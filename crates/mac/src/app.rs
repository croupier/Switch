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

use core_graphics::display::{CGDisplayPixelsHigh, CGMainDisplayID};
use objc2::MainThreadMarker;
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSEventMask, NSStatusItem,
};
use objc2_foundation::{NSDate, NSDefaultRunLoopMode, NSPoint};

/// Сколько секунд главный поток ждёт одно событие за раз. Столько же в худшем случае человек ждёт
/// реакции на `--signal takeover`; задержка в двадцую долю секунды на глаз не видна, а меньше —
/// значит будить цикл без причины.
const POLL: f64 = 0.05;

/// Выход из цикла запрошен. Отдельный флаг нужен по той же причине, что и в `tap`: просьба,
/// пришедшая между настройкой цикла и первым обращением к нему, не должна потеряться — без флага
/// процесс висел бы в AppKit до конца жизни.
static STOP: AtomicBool = AtomicBool::new(false);

/// Приложение зарегистрировано в WindowServer. Нужно, чтобы [`run`] не позвал
/// [`start`] второй раз: повторный `finishLaunching` после того, как трей уже построен, — лишний
/// проход раскладки, а сама попытка спрятана за этим флагом.
static STARTED: AtomicBool = AtomicBool::new(false);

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

/// Точка удара по иконке в координатах CoreGraphics — строка, без которой трей нельзя проверить
/// из-под SSH: `switch-mac-probe click x y moved` (шаг 6.2а).
///
/// Источника два, и оба внешние:
/// 1. список WindowServer ([`crate::window`]) — там лежат реально наложенные окна, и их `y` уже
///    отсчитывается сверху вниз, пересчёт не нужен;
/// 2. рамка `NSWindow` — с переворотом на высоту главного экрана, потому что Cocoa считает `y`
///    снизу, а `CGEventCreateMouseEvent` сверху.
///
/// Одна рамка негодует, и это измерено, а не предполагаемо: 2026-12-08 на мини (билд 205, экран
/// заблокирован) построенный трей дал рамку `(0,0) 38×0` — ширина предметная (длина элемента,
/// кнопка при этом `38×22`), а начало и высота нулевые; в списке WindowServer у pid слушателя не
/// было ни одного окна (на всех процессов — 28). Перевёрнутая такая рамка отправляет клик на
/// нижний край экрана, и «иконка не отвечает» становится дефектом проверки, а не слоя. Порядок
/// вызова — `finishLaunching` до создания элемента, как в тао, — на это не влияет (замер того же
/// дня), как и замена перекачки на `-[NSApplication run]` и запуск из `.app`-бандла: рамка во всех
/// трёх случаях оставалась `(0,0) 38×0`. Метод при этом исправен: запущенный рядом TextEdit
/// появляется в том же списке со своим окном, а главный экран — активен и не спит. Остаётся то,
/// что проверить из-под SSH нельзя: при заблокированном экране система не раскладывает панель
/// пользователю, и живая проверка шага 6.2 требует разблокированного экрана.
///
/// `Err` с числами внутри — честное «точку взять неоткуда»: пока панель не разложена, в журнале
/// остаётся причина, а не правдоподобная ложь.
pub fn click_point(item: &NSStatusItem) -> Result<(f64, f64), String> {
    let pid = std::process::id();
    if let Ok(point) = crate::window::status_item_point(pid) {
        return Ok(point);
    }
    let server = "окна строки состояния нет в списке WindowServer";
    let Some(mtm) = MainThreadMarker::new() else {
        return Err(format!("{server}; рамку читать негде — не главный поток"));
    };
    let Some(button) = item.button(mtm) else {
        return Err(format!("{server}; у элемента строки состояния нет кнопки"));
    };
    let Some(window) = button.window() else {
        return Err(format!("{server}; окно элемента ещё не пристроено"));
    };
    let frame = window.frame();
    if frame.size.height <= 0.0 {
        return Err(format!(
            "{server}; рамка окна не разложена: начало ({:.0}; {:.0}), размер {:.0}×{:.0}",
            frame.origin.x, frame.origin.y, frame.size.width, frame.size.height
        ));
    }
    // Высота именно главного экрана: на нём система держит строку меню, и от её верхнего края
    // считает координаты `CGEventCreateMouseEvent` (core-graphics 0.25.0, display.rs:761 и :797 —
    // `unsafe` здесь формальность объявления из `extern`).
    let high = unsafe { CGDisplayPixelsHigh(CGMainDisplayID()) } as f64;
    Ok(flip_to_core_graphics(frame.mid(), high))
}

/// Переворот центра окна из координат Cocoa в координаты CoreGraphics.
///
/// Вынесено из [`click_point`] ради проверяемости: живого `NSStatusItem` без GUI-сессии не
/// собрать, а арифметика переворота — единственное место, где клик уезжает не туда молча.
fn flip_to_core_graphics(center: NSPoint, screen_high: f64) -> (f64, f64) {
    (center.x, screen_high - center.y)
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
pub fn start() -> Result<(), String> {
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
    STARTED.store(true, Ordering::SeqCst);
    Ok(())
}

pub fn run() -> Result<(), String> {
    if !STARTED.load(Ordering::SeqCst) {
        start()?;
    }
    let Some(mtm) = MainThreadMarker::new() else {
        return Err("цикл AppKit поднимается только на главном потоке процесса".to_string());
    };
    let app = NSApplication::sharedApplication(mtm);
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
    use super::{flip_to_core_graphics, request_stop, run};
    use objc2_foundation::NSPoint;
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
    /// Переворот координат проверяется числом: окно элемента панели сидит в Cocoa на высоте
    /// экрана минус строка меню, и после переворота центр обязан попасть в верхние ~15 px — туда,
    /// куда на самом деле рисуется панель. Без переворота тот же центр даёт 1069, то есть удар у
    /// нижнего края экрана, и журнал показал бы правдоподобную чушь.
    #[test]
    fn flip_puts_the_menu_bar_on_top() {
        let (x, y) = flip_to_core_graphics(NSPoint::new(900.0, 1069.0), 1080.0);
        assert_eq!((x, y), (900.0, 11.0), "горизонталь не меняется, вертикаль — зеркало");
        assert!(y < 30.0, "строка меню — в верхних 30 px, получено {y}");
        // Нижнее правое окно того же экрана после переворота обязано остаться внизу.
        let (_, bottom) = flip_to_core_graphics(NSPoint::new(10.0, 10.0), 1080.0);
        assert_eq!(bottom, 1070.0);
    }

    #[test]
    fn request_stop_raises_the_flag() {
        request_stop();
        assert!(super::STOP.load(Ordering::SeqCst));
    }
}
