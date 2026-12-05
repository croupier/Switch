//! Интерактивная запись комбинации клавиш для конфига (`--set-hotkey`).
//!
//! Три вещи, которые определяют конструкцию:
//!
//! 1. Клавиатуру слушает низкоуровневый хук Windows, а он обязан работать в потоке с циклом
//!    сообщений (`GetMessageW`). Такой поток блокируется до первого события, поэтому слушать
//!    приходится в отдельном потоке, а решения принимать в основном.
//! 2. По таймеру поток хука сам не проснётся: единственное, что в нём происходит, — событие
//!    клавиатуры. Значит, чтобы закончить запись, когда пользователь уже отнял руки от
//!    клавиатуры, основной поток должен явно «вытолкнуть» слушателя наружу функцией `stop`.
//! 3. Нажатия приходят пачками: Ctrl, затем Shift, пауза, отпускание. Одного факта «всё
//!    отпущено» мало — вдруг пользователь собирался добавить третью клавишу. Поэтому после
//!    отпускания открывается короткое окно, и если новых нажатий в нём не было, комбинация
//!    считается записанной.
//!
//! Вся логика окон считает время в миллисекундах из `KeyEvent::at_ms`, поэтому её можно тестировать
//! без ОС и без реального ожидания — как движок сопоставления правил.

use std::sync::Arc;
// `mpsc` = multiple producer, single consumer: односторонняя очередь между потоками.
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread;
use std::time::Duration;

use switch_core::hotkey::{KeyId, MAX_TOKENS, NamedKey, PhysicalKey, Spec, Token};
use switch_core::input::{Control, EventHandler, InputBackend, KeyEvent, now_ms};

/// Сколько ждём первое нажатие, прежде чем признать, что записывать никто не собирается.
pub const WAIT_TIMEOUT_MS: u64 = 120_000;

/// Комбинация закончена, если все клавиши отпущены и новых нет столько времени.
/// 600 мс — компромисс: дольше люди обычно уже начинают следующую комбинацию.
pub const RELEASE_WINDOW_MS: u64 = 600;

/// Результат записи. `Done` содержит ровно то, что ляжет в поле `hotkey`, — строку вида
/// «LCtrl+Shift», то есть ту же, которую мы показали пользователю.
///
/// `#[derive(Debug, PartialEq, Eq)]` просит компилятор самому научиться печатать и сравнивать
/// значения типа через `==` — нужно для тестов и для проверки «запись отменена».
#[derive(Debug, PartialEq, Eq)]
pub enum Recorded {
    /// Комбинация записана.
    Done(String),
    /// Нажатий ещё не было, и пользователь нажал Esc.
    Cancelled,
    /// Ни одного нажатия за `WAIT_TIMEOUT_MS`.
    TimedOut,
    /// Хук не установился или поток слушателя упал. Текст — причина для человека.
    Failed(String),
}

/// Записывает одну комбинацию.
///
/// * `backend` — слушатель клавиатуры конкретной ОС. `&mut dyn InputBackend` читается как
///   «одолжи мне любой тип, реализующий трейт `InputBackend`, и знай, что я могу его менять».
///   `dyn` — динамическая диспетчеризация: что именно за ОС, решается при запуске.
/// * `stop` — функция без аргументов, снимающая подписку (см. пункт 2 в шапке модуля).
///
/// Синтетический ввод (`SendInput` из другого процесса) записывается наравне с физическим:
/// это позволяет и проверить режим автоматизацией, и настроить конфиг скриптом.
pub fn record(backend: &mut dyn InputBackend, stop: fn()) -> Recorded {
    // `tx` (transmit) — ручка записи в очередь, её забирает обработчик хука;
    // `rx` (receive) — ручка чтения, её читаем мы.
    let (tx, rx) = mpsc::channel::<KeyEvent>();

    // Обработчик обязан лежать в `Arc<Mutex<..>>`: Arc — счётчик ссылок для передачи между
    // потоками, Mutex — замок, потому что тре́йт требует потокобезопасности.
    // `move` забирает `tx` в замыкание целиком: иначе очередь уничтожилась бы вместе с этой
    // функцией, а хук живёт в другом потоке.
    let handler: EventHandler = Arc::new(std::sync::Mutex::new(move |ev: KeyEvent| {
        let _ = tx.send(ev);
        // Запись прозрачна: не прячем нажатие и не завершаем поток — выход делает `stop`.
        Control::Pass
    }));

    // `thread::scope` запускает поток, одалживая данные у текущего, и гарантирует, что поток
    // будет присоединён до выхода из блока. Без него `backend` пришлось бы передавать во
    // владение через `Box`, а потом ещё как-то забирать обратно.
    thread::scope(|scope| {
        let listener = scope.spawn(move || backend.listen(handler));
        let outcome = Recorder::default().run(&rx);

        // Слушатель всё ещё сидит в `GetMessageW`. Разбудим его, иначе присоединение ниже
        // зависнет навсегда — вместе с процессом.
        stop();

        // `join` даёт `Result<Result<(), BackendError>, _>`: внешний Result — не упала ли нить
        // паникой, внутренний — что вернул сам `listen`.
        let listen_err = match listener.join() {
            Ok(Ok(())) => None,
            Ok(Err(err)) => Some(err.to_string()),
            Err(_) => Some("поток слушателя завершился паникой".to_string()),
        };

        // Если клавиш не было и хук успел сообщить ошибку, важнее ошибка: «таймаут» здесь лишь
        // следствие того, что событиям было неоткуда взяться.
        match (&outcome, listen_err) {
            (Recorded::Cancelled | Recorded::TimedOut, Some(err)) => Recorded::Failed(err),
            _ => outcome,
        }
    })
}

/// Ответ обработчика одного события: продолжай ждать или сворачиваемся.
#[derive(PartialEq)]
enum Step {
    Keep,
    Cancel,
}

/// Состояние записи: что уже попало в комбинацию, что ещё зажато и когда открылось окно.
#[derive(Debug)]
struct Recorder {
    /// Записанное: порядок нажатий, без повторов.
    combo: Vec<PhysicalKey>,
    /// Физически удерживаемые сейчас клавиши. Нужны, чтобы отличить автоповтор (Windows шлёт
    /// повторные «нажатия», пока держишь клавишу) от новой клавишы в комбинации.
    held: Vec<PhysicalKey>,
    /// Миллисекунды, когда отпущена последняя клавиша; `None` — что-то ещё зажато.
    /// `Option<u64>` — это «либо есть момент, либо ничего».
    released_at_ms: Option<u64>,
    /// Отсчёт для `WAIT_TIMEOUT_MS`.
    started_at_ms: u64,
    /// Подсказка про лимит клавиш показывается один раз, а не на каждое лишнее нажатие.
    capped_hinted: bool,
}

impl Default for Recorder {
    fn default() -> Self {
        Self {
            combo: Vec::new(),
            held: Vec::new(),
            released_at_ms: None,
            started_at_ms: now_ms(),
            capped_hinted: false,
        }
    }
}

impl Recorder {
    /// Основной цикл: ждём события, пока время не скажет, что запись закончилась.
    fn run(&mut self, rx: &Receiver<KeyEvent>) -> Recorded {
        loop {
            // Проверка «время вышло» выполняется на каждом витке, а не только по таймауту:
            // непрерывный поток автоповторов не должен удерживать цикл вечно.
            if let Some(done) = self.finished(now_ms()) {
                return done;
            }
            let left = self.left_ms(now_ms());
            match rx.recv_timeout(Duration::from_millis(left)) {
                Ok(ev) => {
                    if self.on_key(ev) == Step::Cancel {
                        return Recorded::Cancelled;
                    }
                }
                // Событий не было отведённое время: возможно, всё отпустили — решает `finished`
                // на следующем витке цикла.
                Err(RecvTimeoutError::Timeout) => {}
                // Поток слушателя завершился сам (хук сняли извне или не удалось подписаться).
                // Клавиши есть — отдаём их, нет — пусть разбирается вызывающий код.
                Err(RecvTimeoutError::Disconnected) => {
                    return self.current();
                }
            }
        }
    }

    /// Обработка одного события клавиатуры. `ev.at_ms` — время события, оно же и часы записи.
    fn on_key(&mut self, ev: KeyEvent) -> Step {
        if ev.down {
            // Автоповтор удерживаемой клавиши — то же нажатие, а не новая клавиша.
            if self.held.contains(&ev.key) {
                return Step::Keep;
            }
            // Esc до первого нажатия — отмена. Если Esc уже часть комбинации, он обычная клавиша.
            if self.combo.is_empty() && ev.key.id == KeyId::Named(NamedKey::Escape) {
                println!("  отмена");
                return Step::Cancel;
            }
            self.held.push(ev.key);
            // Клавишу отпустили и нажали снова — в список не добавляем, но окно закрываем:
            // пользователь продолжает набирать ту же комбинацию.
            if self.combo.contains(&ev.key) {
                self.released_at_ms = None;
                return Step::Keep;
            }
            if self.combo.len() >= MAX_TOKENS {
                if !self.capped_hinted {
                    println!(
                        "  больше {MAX_TOKENS} клавиш конфиг не принимает — лишние игнорируем"
                    );
                    self.capped_hinted = true;
                }
                return Step::Keep;
            }
            self.combo.push(ev.key);
            self.released_at_ms = None;
            println!("  клавиша: {}", ev.key.display());
            return Step::Keep;
        }

        // Отпускание: убираем клавишу из удерживаемых. `retain` оставляет только те элементы,
        // для которых условие истинно (звёздочка разыменовывает ссылку на клавишу).
        self.held.retain(|k| *k != ev.key);
        // Всё отпущено — открываем окно, в котором можно либо добавить клавишу, либо закончить.
        if !self.combo.is_empty() && self.held.is_empty() && self.released_at_ms.is_none() {
            self.released_at_ms = Some(ev.at_ms);
            println!("  получено: {}", display(&self.combo));
        }
        Step::Keep
    }

    /// Сколько миллисекунд подождать следующее событие.
    fn left_ms(&self, now: u64) -> u64 {
        // `saturating_sub` даёт 0 вместо паники, если срок уже просрочен.
        match self.released_at_ms {
            Some(at) => (at + RELEASE_WINDOW_MS).saturating_sub(now),
            None => (self.started_at_ms + WAIT_TIMEOUT_MS).saturating_sub(now),
        }
    }

    /// Пора заканчивать? Возвращает `Some(итог)`, если соответствующий срок прошёл.
    fn finished(&self, now: u64) -> Option<Recorded> {
        // `if ... && ...` с проверкой `Some(...)` — «цепочка let» (let-chains), доступная
        // начиная с редакции 2024: иначе пришлось бы писать вложенный if.
        if let Some(at) = self.released_at_ms
            && now >= at + RELEASE_WINDOW_MS
        {
            return Some(self.current());
        }
        if now >= self.started_at_ms + WAIT_TIMEOUT_MS {
            // Держат слишком долго — фиксируем то, что уже набрано (или таймаут, если пусто).
            return Some(self.current());
        }
        None
    }

    /// Текущий снимок: комбинация либо таймаут, если не нажато ничего.
    fn current(&self) -> Recorded {
        if self.combo.is_empty() {
            return Recorded::TimedOut;
        }
        Recorded::Done(display(&self.combo))
    }
}

fn display(combo: &[PhysicalKey]) -> String {
    // приватная: метка в конце строки определения
    // `PhysicalKey` → `Token` превращает «конкретная нажатая клавиша» в «клавиша в правиле»:
    // то же имя и та же сторона (левый Ctrl остаётся левым). `join("+")` даёт «LCtrl+Shift».
    //
    // пишем ровно то, что реально нажато, а не «ctrl+shift»: код из события не врёт, а догадка
    // о намерении — врёт. Кто нажал правый Ctrl, тот и будет нажимать, и правило «любой Ctrl»
    // сработал бы ещё на чужих сочетаниях.
    //
    // TODO(этап «уточнение намерения»): спросить пользователя, важна ли ему сторона, и уметь
    // сузить «LCtrl+LShift» до «ctrl+shift» — для людей, которые жмут то левый, то правый Shift.
    combo
        .iter()
        .map(|k| Token {
            id: k.id,
            side: k.side,
        })
        .map(|t| t.display())
        .collect::<Vec<_>>()
        .join("+")
}

/// Предупреждение для поля `hotkey`: если записали только модификаторы (например «Shift»),
/// одинарное правило будет срабатывать на каждое их нажатие. Для `double_hotkey` это норма.
pub fn hint(spec: &str) -> Option<String> {
    // `.ok()` превращает `Result` в `Option`, отбрасывая причину; `?` выходит из функции с
    // `None`, если строка не разбирается. `.then(|| ...)` возвращает `Some` при истинном условии.
    let parsed = Spec::parse(spec).ok()?;
    parsed.tokens.iter().all(|t| t.id.is_modifier()).then(|| {
        "одинокий модификатор: правило hotkey сработает на каждое нажатие; \
             для двойного нажатия это нормально"
            .to_string()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use switch_core::hotkey::Side;

    const LCTRL: PhysicalKey = PhysicalKey {
        id: KeyId::Ctrl,
        side: Side::Left,
    };
    const LSHIFT: PhysicalKey = PhysicalKey {
        id: KeyId::Shift,
        side: Side::Left,
    };
    const RALT: PhysicalKey = PhysicalKey {
        id: KeyId::Alt,
        side: Side::Right,
    };
    const ESC: PhysicalKey = PhysicalKey {
        id: KeyId::Named(NamedKey::Escape),
        side: Side::Any,
    };
    const F13: PhysicalKey = PhysicalKey {
        id: KeyId::Function(13),
        side: Side::Any,
    };
    const Q: PhysicalKey = PhysicalKey {
        id: KeyId::Char('Q'),
        side: Side::Any,
    };

    fn ev(key: PhysicalKey, down: bool, at_ms: u64) -> KeyEvent {
        KeyEvent {
            key,
            down,
            injected: false,
            at_ms,
        }
    }

    /// Recorder с нулевым отсчётом: время в тестах задаём числами, а не ждём по-настоящему.
    fn recorder() -> Recorder {
        Recorder {
            started_at_ms: 0,
            ..Recorder::default()
        }
    }

    /// Прогоняет список событий и возвращает итог в момент `now`.
    fn replay(events: &[KeyEvent], now: u64) -> Recorded {
        let mut rec = recorder();
        for &e in events {
            if rec.on_key(e) == Step::Cancel {
                return Recorded::Cancelled;
            }
        }
        match rec.finished(now) {
            Some(done) => done,
            // Срок не прошёл — отдаем снимок (этот путь в тестах про окно не используется).
            None => rec.current(),
        }
    }

    #[test]
    fn combo_completes_after_release_window() {
        let events = [
            ev(LCTRL, true, 100),
            ev(LSHIFT, true, 140),
            ev(LSHIFT, false, 300),
            ev(LCTRL, false, 320),
        ];
        // Сразу после отпускания окно ещё открыто...
        assert_eq!(replay(&events, 320), Recorded::Done("LCtrl+LShift".into()));
        // ...а через `RELEASE_WINDOW_MS` запись считается законченной сама.
        let mut rec = recorder();
        for &e in &events {
            rec.on_key(e);
        }
        assert_eq!(rec.finished(320 + RELEASE_WINDOW_MS - 1), None);
        assert_eq!(
            rec.finished(320 + RELEASE_WINDOW_MS),
            Some(Recorded::Done("LCtrl+LShift".into()))
        );
    }

    #[test]
    fn extra_key_inside_window_extends_combo() {
        // Третья клавиша приходит до конца окна — значит, комбинация ещё набирается.
        let mut rec = recorder();
        for e in [
            ev(LCTRL, true, 100),
            ev(LSHIFT, true, 140),
            ev(LSHIFT, false, 300),
            ev(LCTRL, false, 320),
        ] {
            rec.on_key(e);
        }
        assert_eq!(rec.finished(700), None, "окно 320+600=920 ещё открыто");
        for e in [ev(F13, true, 700), ev(F13, false, 800)] {
            rec.on_key(e);
        }
        assert_eq!(
            rec.finished(800 + RELEASE_WINDOW_MS),
            Some(Recorded::Done("LCtrl+LShift+F13".into()))
        );
    }

    #[test]
    fn auto_repeat_counts_once() {
        let events = [
            ev(LSHIFT, true, 100),
            ev(LSHIFT, true, 130),
            ev(LSHIFT, true, 160),
            ev(LSHIFT, false, 400),
        ];
        assert_eq!(
            replay(&events, 400 + RELEASE_WINDOW_MS),
            Recorded::Done("LShift".into())
        );
    }

    #[test]
    fn repress_of_a_recorded_key_does_not_duplicate_it() {
        // Отпустили Shift и нажали снова — клавиша та же, дубликата в конфиге быть не должно.
        let events = [
            ev(LSHIFT, true, 100),
            ev(LSHIFT, false, 200),
            ev(LSHIFT, true, 300),
            ev(LSHIFT, false, 400),
        ];
        assert_eq!(
            replay(&events, 400 + RELEASE_WINDOW_MS),
            Recorded::Done("LShift".into())
        );
    }

    #[test]
    fn esc_before_any_key_cancels_but_esc_in_combo_is_a_key() {
        assert_eq!(
            replay(&[ev(ESC, true, 100), ev(ESC, false, 200)], 9_000),
            Recorded::Cancelled
        );
        // А здесь Esc — часть комбинации: отмены быть не должно.
        assert_eq!(
            replay(
                &[
                    ev(LCTRL, true, 100),
                    ev(ESC, true, 150),
                    ev(ESC, false, 250),
                    ev(LCTRL, false, 300)
                ],
                300 + RELEASE_WINDOW_MS
            ),
            Recorded::Done("LCtrl+Esc".into())
        );
    }

    #[test]
    fn nothing_pressed_times_out() {
        let rec = recorder();
        assert_eq!(rec.finished(WAIT_TIMEOUT_MS - 1), None);
        assert_eq!(rec.finished(WAIT_TIMEOUT_MS), Some(Recorded::TimedOut));
        // Пока клавиши не нажаты, окно отпускания не открывается, и ждать надо долго.
        assert_eq!(rec.left_ms(0), WAIT_TIMEOUT_MS);
    }

    #[test]
    fn held_keys_are_capped_at_max_tokens() {
        let events = [
            ev(LCTRL, true, 100),
            ev(LSHIFT, true, 110),
            ev(RALT, true, 120),
            ev(F13, true, 130),
            // Пятая клавиша — за пределом лимита, её игнорируем.
            ev(Q, true, 140),
            ev(Q, false, 210),
            ev(F13, false, 220),
            ev(RALT, false, 230),
            ev(LSHIFT, false, 240),
            ev(LCTRL, false, 250),
        ];
        assert_eq!(
            replay(&events, 250 + RELEASE_WINDOW_MS),
            Recorded::Done("LCtrl+LShift+RAlt+F13".into())
        );
        assert_eq!(MAX_TOKENS, 4);
    }

    #[test]
    fn waiting_for_next_event_shrinks_after_release() {
        let mut rec = recorder();
        rec.on_key(ev(LCTRL, true, 1_000));
        // Пока клавиша зажата, окно отпускания не открыто, и ждём до общего таймаута:
        // отсчёт от момента нажатия (1000) до конца ожидания (120000).
        assert_eq!(rec.left_ms(1_000), WAIT_TIMEOUT_MS - 1_000);
        rec.on_key(ev(LCTRL, false, 1_500));
        assert_eq!(rec.left_ms(1_500), RELEASE_WINDOW_MS);
        assert_eq!(rec.left_ms(1_500 + RELEASE_WINDOW_MS), 0);
        // Просроченный срок не уходит в минус — `saturating_sub` даёт ноль.
        assert_eq!(rec.left_ms(1_000_000), 0);
    }

    #[test]
    fn keys_left_held_at_timeout_are_recorded_as_is() {
        // Пользователь нажал и не отпускает: по общему таймауту фиксируем набранное.
        let mut rec = recorder();
        rec.on_key(ev(LCTRL, true, 100));
        assert_eq!(
            rec.finished(WAIT_TIMEOUT_MS),
            Some(Recorded::Done("LCtrl".into()))
        );
    }

    #[test]
    fn hint_only_for_modifier_only_combos() {
        assert!(hint("LCtrl+LShift").is_some());
        assert!(hint("LCtrl+F13").is_none());
        assert!(hint("не клавиша").is_none(), "битую строку не комментируем");
    }
}
