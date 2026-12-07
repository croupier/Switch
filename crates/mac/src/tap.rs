//! Подписка на клавиатуру через event tap: то же место в потоке событий, что `WH_KEYBOARD_LL`
//! на Windows, и другие права вместо него — «Расширенные возможности» (Accessibility).
//!
//! Три отличия от хука определяют весь этот модуль:
//! * тап живёт на цикле событий (`CFRunLoop`), а не на очереди сообщений, поэтому досрочный выход
//!   делается вызовом `CFRunLoopStop` по сохранённому циклу, а не `WM_QUIT` в поток;
//! * модификаторы приходят отдельным типом `FlagsChanged` — нажатие Shift не даёт `KeyDown`, и
//!   направление (нажали/отпустили) читается из флагов этого же события;
//! * система вправе сама отключить тап (`TapDisabledByTimeout`, `TapDisabledByUserInput`), и его
//!   надо включать обратно, иначе перехват молчит до перезапуска программы.

use std::ffi::c_void;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicPtr, Ordering};

use core_foundation::base::TCFType;
use core_foundation::runloop::CFRunLoop;
use core_graphics::event::{
    CGEventFlags, CGEventTap, CGEventTapLocation, CGEventTapOptions, CGEventTapPlacement,
    CGEventType, CallbackResult, EventField,
};

use switch_core::hotkey::{KeyId, NamedKey, PhysicalKey};
use switch_core::input::{BackendError, Control, EventHandler, KeyEvent, now_ms};

use crate::keycode::{self, Code};

/// Цикл событий потока слушателя: по нему [`quit`] будит поток, когда новых нажатий не будет.
static LOOP: Mutex<Option<CFRunLoop>> = Mutex::new(None);

/// Выход запрошен. Нужен отдельный флаг, а не только [`LOOP`]: `CFRunLoopStop` на не запущенном
/// цикле не делает ничего, и без флага `listen` мог бы зависнуть в `run_current` навсегда —
/// сигнал пришёл между регистрацией источника и запуском цикла.
static STOPPED: AtomicBool = AtomicBool::new(false);

/// Машинный порт тапа: через него включаем тап заново после `TapDisabledByTimeout`.
///
/// Храним сырой указатель, а не `&CGEventTap`, потому что колбэк вызывается на том же потоке,
/// где живёт тап, и заимствование самого тапа в его же замыкание невозможно. Указатель
/// достоверен, пока `listen` не вернулся: тап живёт в его стеке.
static PORT: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    /// Включить или выключить тап по его порту. У обёртки `CGEventTap::enable` есть только
    /// `&self`, а `self` внутри собственного колбэка недоступен.
    fn CGEventTapEnable(tap: *const c_void, enable: bool);
}

/// Подписка на клавиатуру. Единственный экземпляр на процесс — как и хук на Windows.
pub struct KeyboardTap;

impl KeyboardTap {
    pub fn listen(&mut self, on_event: EventHandler) -> Result<(), BackendError> {
        listen(on_event)
    }
}

/// Сырое событие тапа в терминах ядра: клавиша и направление. `None` — событие не клавиатура
/// либо у клавиши нет кода в модели ядра.
///
/// Отдельная функция затем, что направление для модификаторов — не тип события: `FlagsChanged`
/// приходит и когда Shift нажали, и когда отпустили, и различает их только бит флага.
pub fn decode_tap(
    etype: CGEventType,
    code: Code,
    flags: CGEventFlags,
) -> Option<(PhysicalKey, bool)> {
    let key = keycode::decode(code)?;
    let down = match etype {
        CGEventType::KeyDown => true,
        CGEventType::KeyUp => false,
        CGEventType::FlagsChanged => match key.id {
            KeyId::Shift => flags.contains(CGEventFlags::CGEventFlagShift),
            KeyId::Ctrl => flags.contains(CGEventFlags::CGEventFlagControl),
            KeyId::Alt => flags.contains(CGEventFlags::CGEventFlagAlternate),
            KeyId::Win => flags.contains(CGEventFlags::CGEventFlagCommand),
            KeyId::Named(NamedKey::CapsLock) => flags.contains(CGEventFlags::CGEventFlagAlphaShift),
            // Флаги меняются и у `Fn`, и у клавиш ввода-вывода; для движка это не клавиши.
            _ => return None,
        },
        _ => return None,
    };
    Some((key, down))
}

pub fn listen(on_event: EventHandler) -> Result<(), BackendError> {
    STOPPED.store(false, Ordering::SeqCst);
    let tap = CGEventTap::new(
        // Session, а не HID: тап на HID видит клавиатуру до системных обработчиков, и там наше
        // «спрятать» ломало бы системные комбинации (Power, сон и блокировка экрана). Session — уровень,
        // сопоставимый с `WH_KEYBOARD_LL`.
        CGEventTapLocation::Session,
        CGEventTapPlacement::HeadInsertEventTap,
        // `Default` = активный фильтр: только он даёт право вернуть `Drop` (наш `Control::Consume`).
        // `ListenOnly` умеет лишь смотреть.
        CGEventTapOptions::Default,
        vec![
            CGEventType::KeyDown,
            CGEventType::KeyUp,
            CGEventType::FlagsChanged,
        ],
        move |_proxy, etype, event| {
            if matches!(
                etype,
                CGEventType::TapDisabledByTimeout | CGEventType::TapDisabledByUserInput
            ) {
                // Система сняла тап сама: первый случай — мы не успели обработать событие,
                // второй — сработало вмешательство другого уровня. Молча продолжаем слушать.
                let port = PORT.load(Ordering::SeqCst);
                if !port.is_null() {
                    // SAFETY: порт живой — он принадлежит тапу в стеке `listen`.
                    unsafe { CGEventTapEnable(port, true) };
                }
                return CallbackResult::Keep;
            }
            let raw = event.get_integer_value_field(EventField::KEYBOARD_EVENT_KEYCODE);
            let Some(code) = u16::try_from(raw).ok() else {
                return CallbackResult::Keep;
            };
            let Some((key, down)) = decode_tap(etype, code, event.get_flags()) else {
                return CallbackResult::Keep;
            };
            // Свой синтетический ввод помечен числом в пользовательском поле события (см.
            // `inject::MARK`). Чужую синтетику — скрипты, `osascript` — этим способом не видно,
            // и `ignore_injected` на macOS прикрывает только нас самих.
            let injected =
                event.get_integer_value_field(EventField::EVENT_SOURCE_USER_DATA)
                    == crate::inject::MARK;
            let control = match on_event.lock() {
                Ok(mut handler) => handler(KeyEvent {
                    key,
                    down,
                    injected,
                    at_ms: now_ms(),
                }),
                // Замок «отравлен» паникой другого потока: пускаем клавишу дальше, чем
                // перекрывать человеку ввод.
                Err(_) => return CallbackResult::Keep,
            };
            match control {
                Control::Pass => CallbackResult::Keep,
                Control::Consume => CallbackResult::Drop,
                Control::Stop => {
                    stop_current_loop();
                    CallbackResult::Keep
                }
            }
        },
    )
    .map_err(|_| {
        // Отказ без права — обычный случай; отказ при выданном праве означает, что процесс сидит
        // вне график-сессии (например, под launchd без подключения к экрану). Это разные
        // объяснения, и человеку нужно то из них, которое верно.
        BackendError::Listen(if crate::permissions::trusted() {
            "event tap не создан при выданном праве: процесс вне график-сессии"
        } else {
            "нет права «Расширенные возможности»: Настройки → Конфиденциальность и защита → \
             Расширенные возможности"
        }
        .to_string())
    })?;

    let source = tap
        .mach_port()
        .create_runloop_source(0)
        .map_err(|_| BackendError::Listen("не удалось добавить event tap в цикл событий".into()))?;
    PORT.store(
        tap.mach_port().as_concrete_TypeRef() as *mut c_void,
        Ordering::SeqCst,
    );
    let run_loop = CFRunLoop::get_current();
    // Режим — константа CoreFoundation, а не строка с тем же содержимым. Разница измерена на мини
    // 2026-12-07 сравнением одной строки: до правки `--spy-keys --spy-ms 12000` в потоке
    // `thread::scope` завершался через 11 мс с «всего событий 0», после — живёт 12.0 с и печатает
    // 4 события от `--send` другого процесса; в основном потоке `--selftest ""` после правки
    // доходит до строки `fired:`, до правки — нет.
    //
    // Вероятное объяснение — режим сравнивается по указателю: «добавить во все общие режимы»
    // понимается только для самого объекта `kCFRunLoopCommonModes`, а для равной по содержимому
    // строки заводится отдельный режим, который поток не крутит.
    // SAFETY: константа — указатель на статический CFString, отданный системной библиотекой.
    let mode = unsafe { core_foundation::runloop::kCFRunLoopDefaultMode };
    run_loop.add_source(&source, mode);
    tap.enable();
    *LOOP.lock().expect("listener loop lock poisoned") = Some(run_loop);
    // Выход могли попросить, пока мы только регистрировали источник.
    if !STOPPED.load(Ordering::SeqCst) {
        CFRunLoop::run_current();
    }
    *LOOP.lock().expect("listener loop lock poisoned") = None;
    PORT.store(std::ptr::null_mut(), Ordering::SeqCst);
    drop(source);
    // Тап снимается при `drop` (порт инвалидируется), держать его до конца функции обязательно:
    // `CGEventTap` помечен `must_use` именно потому, что при сбросе выключается.
    drop(tap);
    Ok(())
}

/// Разбудить поток слушателя, в каком бы потоке о нём ни попросили.
pub fn quit() {
    STOPPED.store(true, Ordering::SeqCst);
    if let Some(run_loop) = LOOP.lock().expect("listener loop lock poisoned").as_ref() {
        run_loop.stop();
    }
}

/// Остановить цикл текущего потока — путь из колбэка, когда ядро просит `Control::Stop`.
fn stop_current_loop() {
    STOPPED.store(true, Ordering::SeqCst);
    CFRunLoop::get_current().stop();
}

#[cfg(test)]
mod tests {
    use super::decode_tap;
    use core_graphics::event::{CGEventFlags, CGEventType, KeyCode};
    use switch_core::hotkey::{KeyId, NamedKey, PhysicalKey, Side};

    fn key(id: KeyId, side: Side) -> PhysicalKey {
        PhysicalKey::new(id, side)
    }

    #[test]
    fn ordinary_keys_come_from_their_type() {
        let (k, down) = decode_tap(CGEventType::KeyDown, KeyCode::ANSI_A, CGEventFlags::empty())
            .expect("нажатие декодируется");
        assert_eq!(k, key(KeyId::Char('A'), Side::Any));
        assert!(down);
        let (_, down) = decode_tap(CGEventType::KeyUp, KeyCode::ANSI_A, CGEventFlags::empty())
            .expect("keyup decodes");
        assert!(!down);
    }

    /// Модификатор приходит `FlagsChanged` с уже изменёнными флагами: направление — по флагу
    /// этой клавиши, а не по типу события.
    #[test]
    fn modifiers_read_their_direction_from_flags() {
        let held = CGEventFlags::CGEventFlagShift;
        let (k, down) = decode_tap(CGEventType::FlagsChanged, KeyCode::SHIFT, held).unwrap();
        assert_eq!(k, key(KeyId::Shift, Side::Left));
        assert!(down, "бит Shift стоит — клавишу нажали");
        let (_, down) = decode_tap(CGEventType::FlagsChanged, KeyCode::SHIFT, CGEventFlags::empty())
            .unwrap();
        assert!(!down, "бита нет — клавишу отпустили");
        let (right, down) =
            decode_tap(CGEventType::FlagsChanged, KeyCode::RIGHT_CONTROL, CGEventFlags::CGEventFlagControl)
                .unwrap();
        assert_eq!(right, key(KeyId::Ctrl, Side::Right));
        assert!(down);
    }

    #[test]
    fn caps_lock_direction_comes_from_alpha_shift() {
        let (k, down) = decode_tap(
            CGEventType::FlagsChanged,
            KeyCode::CAPS_LOCK,
            CGEventFlags::CGEventFlagAlphaShift,
        )
        .unwrap();
        assert_eq!(k, key(KeyId::Named(NamedKey::CapsLock), Side::Any));
        assert!(down);
        let (k, down) = decode_tap(
            CGEventType::FlagsChanged,
            KeyCode::CAPS_LOCK,
            CGEventFlags::empty(),
        )
        .unwrap();
        assert_eq!(k, key(KeyId::Named(NamedKey::CapsLock), Side::Any));
        assert!(!down);
    }

    /// `Fn` и прочие клавиши без кода в модели ядра не должны доходить до движка вообще.
    #[test]
    fn keys_outside_the_model_are_skipped() {
        assert!(
            decode_tap(CGEventType::FlagsChanged, KeyCode::FUNCTION, CGEventFlags::empty()).is_none()
        );
        assert!(decode_tap(CGEventType::MouseMoved, KeyCode::ANSI_A, CGEventFlags::empty()).is_none());
    }
}
