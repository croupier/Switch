//! Интерактивная запись комбинации клавиш для конфига.
//!
//! Модуль ничего не печатает и ничего не сохраняет: он только слушает клавиатуру и сообщает
//! вызывающему коду, что происходит. Так одна реализация правил служит две оболочки — консоль
//! (`switch.exe --set-hotkey`) и окно настройки (`switch-ui.exe`), а «запись» и «сохранение»
//! остаются разными ответственностями.
//!
//! Три вещи, которые определяют конструкцию:
//!
//! 1. Клавиатуру слушает низкоуровневый хук Windows, а он обязан работать в потоке с циклом
//!    сообщений (`GetMessageW`). Такой поток блокируется до первого события, поэтому слушать
//!    приходится в отдельном потоке, а решения принимать в основном.
//! 2. По таймеру поток хука сам не проснётся: единственное, что в нём происходит, — событие
//!    клавиатуры. Значит, чтобы закончить запись, когда пользователь уже отнял руки от
//!    клавиатуры, основной поток должен явно «вытолкнуть» слушателя наружу функцией `stop`.
//! 3. Нажатия приходят пачками: Ctrl, затем Shift, пауза, отпускание. Комбинация закончена в
//!    тот момент, когда отпущена последняя клавиша, — пока что-то зажато, пользователь ещё
//!    набирает. Раньше после отпускания держалось окно в 600 мс «вдруг добавят клавишу», и в
//!    это окно попадали случайные нажатия: в записанную комбинацию влезали Backspace и цифры,
//!    которые человек бил уже по другой причине. Теперь способ добавить клавишу один — держать
//!    уже нажатые. Откат последней — Backspace, отмена — Esc.
//!
//! Вся логика окон считает время в миллисекундах из `KeyEvent::at_ms`, поэтому её можно тестировать
//! без ОС и без реального ожидания — как движок сопоставления правил.

use std::sync::Arc;
// `mpsc` = multiple producer, single consumer: односторонняя очередь между потоками.
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread;
use std::time::Duration;

use crate::hotkey::{KeyId, MAX_TOKENS, NamedKey, PhysicalKey, Spec, Token};
use crate::input::{Control, EventHandler, InputBackend, KeyEvent, now_ms};

/// Сколько ждём первое нажатие, прежде чем признать, что записывать никто не собирается.
pub const WAIT_TIMEOUT_MS: u64 = 120_000;

/// Прятать ли записываемые клавиши от остальных программ.
///
/// Консольной записи нужен [`Capture::Pass`]: человек видит эффект на собственном редакторе, а
/// слушатель в это время остановлен. Окну настройки нужен [`Capture::Consume`] — иначе та же
/// комбинация, которую человек только что назначил, в тот же момент уйдёт и слушателю (он её
/// «сожжёт» как горячую клавишу), и программе в фокусе.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Capture {
    Pass,
    Consume,
}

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

/// Что произошло по ходу записи — повод сказать об этом человеку.
///
/// Отдельные события, а не «перерисуй всё»: оболочке важно отличить добавление клавиши от отката
/// и от упора в лимит, а итог показать один раз.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Note {
    /// Клавиша вошла в комбинацию.
    Key(PhysicalKey),
    /// Откат по Backspace: клавиша из комбинации убрана.
    Removed(PhysicalKey),
    /// Лимит [`MAX_TOKENS`] исчерпан, лишние нажатия игнорируются. Присылается один раз за запись.
    Capped,
    /// Запись завершена, в `String` — то же, что вернёт [`record`].
    Finished(String),
    /// Отмена: Esc до первого нажатия или Backspace, когда откатывать уже нечего.
    Cancelled,
}

/// Записывает одну комбинацию.
///
/// * `backend` — слушатель клавиатуры конкретной ОС. `&mut dyn InputBackend` читается как
///   «одолжи мне любой тип, реализующий трейт `InputBackend`, и знай, что я могу его менять».
///   `dyn` — динамическая диспетчеризация: что именно за ОС, решается при запуске.
/// * `stop` — функция без аргументов, снимающая подписку (см. пункт 2 в шапке модуля).
/// * `capture` — прятать ли нажатия от приложений (см. [`Capture`]).
/// * `sink` — вызывается из этого потока на каждое событие записи; консоль печатает, окно
///   перерисовывает индикатор.
///
/// Синтетический ввод (`SendInput` из другого процесса) записывается наравне с физическим:
/// это позволяет и проверить режим автоматизацией, и настроить конфиг скриптом.
pub fn record(
    backend: &mut dyn InputBackend,
    stop: fn(),
    capture: Capture,
    sink: &mut dyn FnMut(Note),
) -> Recorded {
    // `tx` (transmit) — ручка записи в очередь, её забирает обработчик хука;
    // `rx` (receive) — ручка чтения, её читаем мы.
    let (tx, rx) = mpsc::channel::<KeyEvent>();
    let hide = matches!(capture, Capture::Consume);

    // Обработчик обязан лежать в `Arc<Mutex<..>>`: Arc — счётчик ссылок для передачи между
    // потоками, Mutex — замок, потому что тре́йт требует потокобезопасности.
    // `move` забирает `tx` в замыкание целиком: иначе очередь уничтожилась бы вместе с этой
    // функцией, а хук живёт в другом потоке.
    let handler: EventHandler = Arc::new(std::sync::Mutex::new(move |ev: KeyEvent| {
        let _ = tx.send(ev);
        // Запись ничего не завершает: выход делает `stop`. Решает только вызвавший — прятать или нет.
        if hide {
            Control::Consume
        } else {
            Control::Pass
        }
    }));

    // `thread::scope` запускает поток, одалживая данные у текущего, и гарантирует, что поток
    // будет присоединён до выхода из блока. Без него `backend` пришлось бы передавать во
    // владение через `Box`, а потом ещё как-то забирать обратно.
    thread::scope(|scope| {
        let listener = scope.spawn(move || backend.listen(handler));
        let outcome = Recorder::default().run(&rx, sink);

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

/// Состояние записи: что уже попало в комбинацию и что ещё зажато.
#[derive(Debug)]
struct Recorder {
    /// Записанное: порядок нажатий, без повторов.
    combo: Vec<PhysicalKey>,
    /// Физически удерживаемые сейчас клавиши. Нужны, чтобы отличить автоповтор (Windows шлёт
    /// повторные «нажатия», пока держишь клавишу) от новой клавишы в комбинации, и чтобы понять,
    /// что пользователь ещё не закончил набирать.
    held: Vec<PhysicalKey>,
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
            started_at_ms: now_ms(),
            capped_hinted: false,
        }
    }
}

impl Recorder {
    /// Основной цикл: ждём события, пока время не скажет, что запись закончилась.
    fn run(&mut self, rx: &Receiver<KeyEvent>, sink: &mut dyn FnMut(Note)) -> Recorded {
        loop {
            // Проверка «время вышло» выполняется на каждом витке, а не только по таймауту:
            // непрерывный поток автоповторов не должен удерживать цикл вечно.
            if let Some(done) = self.finished(now_ms()) {
                // Итог сообщаем один раз — здесь, а не в обработчике события: иначе каждое
                // отпускание печатало бы «получено» заново.
                if let Recorded::Done(spec) = &done {
                    sink(Note::Finished(spec.clone()));
                }
                return done;
            }
            let left = self.left_ms(now_ms());
            match rx.recv_timeout(Duration::from_millis(left)) {
                Ok(ev) => {
                    if self.on_key(ev, sink) == Step::Cancel {
                        return Recorded::Cancelled;
                    }
                }
                // Событий не было отведённое время: `finished` на следующем витке решит,
                // истёк ли общий таймаут ожидания.
                Err(RecvTimeoutError::Timeout) => {}
                // Поток слушателя завершился сам (хук сняли извне или не удалось подписаться).
                // Клавиши есть — отдаём их, нет — пусть разбирается вызывающий код.
                Err(RecvTimeoutError::Disconnected) => {
                    return self.current();
                }
            }
        }
    }

    /// Обработка одного события клавиатуры. Время события здесь не нужно: сроки считает цикл
    /// `run` по часам `now_ms`, а состояние меняется только от фактов «нажато»/«отпущено».
    fn on_key(&mut self, ev: KeyEvent, sink: &mut dyn FnMut(Note)) -> Step {
        if ev.down {
            // Автоповтор удерживаемой клавиши — то же нажатие, а не новая клавиша.
            if self.held.contains(&ev.key) {
                return Step::Keep;
            }
            // Esc до первого нажатия — отмена. Если Esc уже часть комбинации, он обычная клавиша.
            if self.combo.is_empty() && ev.key.id == KeyId::Named(NamedKey::Escape) {
                sink(Note::Cancelled);
                return Step::Cancel;
            }
            // Клавиша попадает в удерживаемые ДО разбора: иначе защита от автоповтора выше её не
            // видит, и удержанный Backspace — каждый повтор снимает ещё одну клавишу, пока комбо
            // не опустеет и запись не отменится — съедал всю комбинацию. Человек держит Backspace,
            // чтобы стереть опечатку, и терял запись целиком.
            self.held.push(ev.key);
            // Backspace — откат последней клавиши, а не клавиша комбинации: иначе «зажал,
            // опечатался, поправился» записалось бы как Ctrl+Shift+Backspace.
            if ev.key.id == KeyId::Named(NamedKey::Backspace) {
                match self.combo.pop() {
                    Some(removed) => sink(Note::Removed(removed)),
                    // Откатываться некуда — запись пустая, это отмена.
                    None => {
                        sink(Note::Cancelled);
                        return Step::Cancel;
                    }
                }
                if self.combo.is_empty() {
                    sink(Note::Cancelled);
                    return Step::Cancel;
                }
                return Step::Keep;
            }
            // Клавишу отпустили и нажали снова, не выпуская остальные: это та же комбинация,
            // дубликат в конфиг не пишем.
            if self.combo.contains(&ev.key) {
                return Step::Keep;
            }
            if self.combo.len() >= MAX_TOKENS {
                if !self.capped_hinted {
                    sink(Note::Capped);
                    self.capped_hinted = true;
                }
                return Step::Keep;
            }
            self.combo.push(ev.key);
            sink(Note::Key(ev.key));
            return Step::Keep;
        }

        // Отпускание: убираем клавишу из удерживаемых. `retain` оставляет только те элементы,
        // для которых условие истинно (звёздочка разыменовывает ссылку на клавишу).
        // Больше ничего: «отпустили последнюю» означает «готово», и решает это `finished`.
        self.held.retain(|k| *k != ev.key);
        Step::Keep
    }

    /// Сколько миллисекунд подождать следующее событие.
    fn left_ms(&self, now: u64) -> u64 {
        // `saturating_sub` даёт 0 вместо паники, если срок уже просрочен.
        (self.started_at_ms + WAIT_TIMEOUT_MS).saturating_sub(now)
    }

    /// Пора заканчивать? Возвращает `Some(итог)`, если соответствующий срок прошёл.
    fn finished(&self, now: u64) -> Option<Recorded> {
        // Всё отпущено и что-то набрано — комбинация готова в этот же момент. Окно «вдруг
        // добавят клавишу» убрано нарочно: в него попадали случайные нажатия, к записи
        // отношения не имеющие.
        if !self.combo.is_empty() && self.held.is_empty() {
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
        "только модификаторы: правило hotkey сработает на каждое нажатие; \
             для двойного нажатия это нормально"
            .to_string()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hotkey::Side;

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
    const BS: PhysicalKey = PhysicalKey {
        id: KeyId::Named(NamedKey::Backspace),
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
    /// Годится для проверок «что набралось», но не для проверок завершения: тот, кто дописал
    /// клавишу после завершения, в `run` уже не попал бы — для него есть `replay_run`.
    fn replay(events: &[KeyEvent], now: u64) -> Recorded {
        let mut rec = recorder();
        for &e in events {
            if rec.on_key(e, &mut |_| {}) == Step::Cancel {
                return Recorded::Cancelled;
            }
        }
        match rec.finished(now) {
            Some(done) => done,
            // Срок не прошёл — отдаём снимок.
            None => rec.current(),
        }
    }

    /// Прогон точь-в-точь как цикл `run`: обработали событие, проверили, не пора ли кончать.
    /// Возвращает итог и сколько событий успели разобрать — остальное рекордер не увидел.
    fn replay_run(events: &[KeyEvent]) -> (Recorded, usize) {
        let mut rec = recorder();
        for (i, &e) in events.iter().enumerate() {
            if rec.on_key(e, &mut |_| {}) == Step::Cancel {
                return (Recorded::Cancelled, i + 1);
            }
            // В `run` проверка стоит перед ожиданием, то есть сразу после предыдущего события.
            if let Some(done) = rec.finished(e.at_ms) {
                return (done, i + 1);
            }
        }
        (rec.current(), events.len())
    }

    /// Те же события, но собираем то, что рекордер сообщил оболочке: проверяем не только итог,
    /// но и порядок подсказок.
    fn replay_notes(events: &[KeyEvent]) -> (Recorded, Vec<Note>) {
        let mut rec = recorder();
        let mut notes = Vec::new();
        for &e in events {
            if rec.on_key(e, &mut |note: Note| notes.push(note)) == Step::Cancel {
                return (Recorded::Cancelled, notes);
            }
            if let Some(done) = rec.finished(e.at_ms) {
                if let Recorded::Done(spec) = &done {
                    notes.push(Note::Finished(spec.clone()));
                }
                return (done, notes);
            }
        }
        (rec.current(), notes)
    }

    #[test]
    fn combo_completes_the_moment_everything_is_released() {
        let events = [
            ev(LCTRL, true, 100),
            ev(LSHIFT, true, 140),
            ev(LSHIFT, false, 300),
            ev(LCTRL, false, 320),
        ];
        // Пока что-то зажато — не готово.
        let mut rec = recorder();
        for &e in &events[..3] {
            rec.on_key(e, &mut |_| {});
        }
        assert_eq!(rec.finished(300), None, "LCtrl ещё нажат");
        // Отпустили последнюю — готова в этот же момент, без всякого окна.
        rec.on_key(events[3], &mut |_| {});
        assert_eq!(
            rec.finished(320),
            Some(Recorded::Done("LCtrl+LShift".into())),
            "через 0 мс после отпускания комбинация уже записана"
        );
    }

    #[test]
    fn key_after_release_is_not_part_of_combo() {
        // Ровно тот случай, который портил конфиг раньше: между отпусканием и новой клавишей
        // любая пауза — запись уже закончена, пятая клавиша не нужна.
        let events = [
            ev(LCTRL, true, 100),
            ev(LSHIFT, true, 140),
            ev(LSHIFT, false, 300),
            ev(LCTRL, false, 320),
            ev(F13, true, 700),
            ev(F13, false, 800),
        ];
        let (done, used) = replay_run(&events);
        assert_eq!(done, Recorded::Done("LCtrl+LShift".into()));
        assert_eq!(used, 4, "F13 рекордер уже не видел");
    }

    #[test]
    fn auto_repeat_counts_once() {
        let events = [
            ev(LSHIFT, true, 100),
            ev(LSHIFT, true, 130),
            ev(LSHIFT, true, 160),
            ev(LSHIFT, false, 400),
        ];
        assert_eq!(replay(&events, 400), Recorded::Done("LShift".into()));
    }

    #[test]
    fn repress_of_a_recorded_key_does_not_extend_the_combo() {
        // Отпустили Shift и нажали снова: раньше это молча продлевало окно и запись не
        // кончалась. Теперь первая же пауза между нажатиями завершает комбинацию.
        let events = [
            ev(LSHIFT, true, 100),
            ev(LSHIFT, false, 200),
            ev(LSHIFT, true, 300),
            ev(LSHIFT, false, 400),
        ];
        let (done, used) = replay_run(&events);
        assert_eq!(done, Recorded::Done("LShift".into()));
        assert_eq!(used, 2);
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
                300
            ),
            Recorded::Done("LCtrl+Esc".into())
        );
    }

    #[test]
    fn backspace_rolls_back_the_last_key() {
        // Опечатались третьей клавишей, откатили её, не выпуская модификаторы — в конфиге
        // остаётся то, что реально держат.
        let events = [
            ev(LCTRL, true, 100),
            ev(LSHIFT, true, 140),
            ev(Q, true, 200),
            ev(Q, false, 260),
            ev(BS, true, 300),
            ev(BS, false, 360),
            ev(LSHIFT, false, 400),
            ev(LCTRL, false, 420),
        ];
        let (done, used) = replay_run(&events);
        assert_eq!(done, Recorded::Done("LCtrl+LShift".into()));
        assert_eq!(
            used,
            events.len(),
            "откат не завершает запись, ждём отпускания"
        );
    }

    #[test]
    fn held_backspace_repeats_do_not_eat_the_combo() {
        // Backspace удерживают, чтобы стереть опечатку, и Windows шлёт автоповторы. До переноса
        // `held.push` в начало каждый повтор снимал ещё одну клавишу: комбинация пустела и запись
        // отменялась. Откатываться должен ровно один раз — первое нажатие.
        let (done, used) = replay_run(&[
            ev(LCTRL, true, 100),
            ev(LSHIFT, true, 140),
            ev(BS, true, 200),
            ev(BS, true, 260),
            ev(BS, true, 320),
            ev(BS, false, 380),
            ev(LSHIFT, false, 400),
            ev(LCTRL, false, 420),
        ]);
        assert_eq!(
            done,
            Recorded::Done("LCtrl".into()),
            "три нажатия Backspace подряд откатили одну клавишу"
        );
        assert_eq!(used, 8, "отмена не случилась ни на одном повторе");
    }

    #[test]
    fn backspace_without_a_combo_cancels() {
        // Откатываться некуда: пустая комбинация и Backspace = отмена, как Esc.
        let (done, used) = replay_run(&[ev(BS, true, 100), ev(BS, false, 200)]);
        assert_eq!(done, Recorded::Cancelled);
        assert_eq!(used, 1);
    }

    #[test]
    fn backspace_never_becomes_a_combo_key() {
        // Хоткей «Ctrl+Backspace» recorder не запишет: Backspace — служебный. Это сознательный
        // размен (откат важнее), и он описан в приглашении.
        let (done, _) = replay_run(&[
            ev(LCTRL, true, 100),
            ev(BS, true, 150),
            ev(BS, false, 200),
            ev(LCTRL, false, 250),
        ]);
        assert_eq!(
            done,
            Recorded::Cancelled,
            "под Ctrl откатили единственную клавишу"
        );
    }

    #[test]
    fn nothing_pressed_times_out() {
        let rec = recorder();
        assert_eq!(rec.finished(WAIT_TIMEOUT_MS - 1), None);
        assert_eq!(rec.finished(WAIT_TIMEOUT_MS), Some(Recorded::TimedOut));
        // Пока клавиши не нажаты, ждать надо до общего таймаута: завершать нечего.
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
            replay(&events, 250),
            Recorded::Done("LCtrl+LShift+RAlt+F13".into())
        );
        assert_eq!(MAX_TOKENS, 4);
    }

    #[test]
    fn waiting_is_bounded_by_the_overall_timeout() {
        let mut rec = recorder();
        rec.on_key(ev(LCTRL, true, 1_000), &mut |_| {});
        // Пока клавиша зажата, ждём до общего таймаута: отсчёт от старта (0) до 120 000.
        assert_eq!(rec.left_ms(1_000), WAIT_TIMEOUT_MS - 1_000);
        rec.on_key(ev(LCTRL, false, 1_500), &mut |_| {});
        // Отпускание больше не сокращает ожидание: оно завершает запись, и решает это `finished`.
        assert_eq!(rec.left_ms(1_500), WAIT_TIMEOUT_MS - 1_500);
        // Просроченный срок не уходит в минус — `saturating_sub` даёт ноль.
        assert_eq!(rec.left_ms(1_000_000), 0);
    }

    #[test]
    fn keys_left_held_at_timeout_are_recorded_as_is() {
        // Пользователь нажал и не отпускает: по общему таймауту фиксируем набранное.
        let mut rec = recorder();
        rec.on_key(ev(LCTRL, true, 100), &mut |_| {});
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
        // Формулировка не имеет права говорить «одинокий»: предупреждение приходит и паре
        // модификаторов, а `LShift+RShift` — значение по умолчанию двойного правила.
        let text = hint("LShift+RShift").expect("пара модификаторов предупреждается");
        assert!(text.starts_with("только модификаторы"), "{text}");
    }

    #[test]
    fn notes_follow_the_recording() {
        // Оболочка живёт на этих событиях: добавление, откат, итог — и порядок, и состав.
        let events = [
            ev(LCTRL, true, 100),
            ev(LSHIFT, true, 140),
            ev(Q, true, 200),
            ev(Q, false, 260),
            ev(BS, true, 300),
            ev(BS, false, 360),
            ev(LSHIFT, false, 400),
            ev(LCTRL, false, 420),
        ];
        let (done, notes) = replay_notes(&events);
        assert_eq!(done, Recorded::Done("LCtrl+LShift".into()));
        assert_eq!(
            notes,
            vec![
                Note::Key(LCTRL),
                Note::Key(LSHIFT),
                Note::Key(Q),
                Note::Removed(Q),
                Note::Finished("LCtrl+LShift".into()),
            ]
        );
    }

    #[test]
    fn cap_is_reported_once() {
        // Пять нажатий при лимите четыре: «лишние игнорируем» должно прозвучать один раз,
        // иначе окно мигает подсказкой на каждую клавишу.
        let events = [
            ev(LCTRL, true, 100),
            ev(LSHIFT, true, 110),
            ev(RALT, true, 120),
            ev(F13, true, 130),
            ev(Q, true, 140),
            ev(ESC, true, 150),
            ev(ESC, false, 160),
            ev(Q, false, 170),
            ev(F13, false, 220),
            ev(RALT, false, 230),
            ev(LSHIFT, false, 240),
            ev(LCTRL, false, 250),
        ];
        let (_, notes) = replay_notes(&events);
        assert_eq!(notes.iter().filter(|n| **n == Note::Capped).count(), 1);
    }

    #[test]
    fn cancel_is_reported_to_the_shell() {
        // Отмена — тоже событие: окно должно убрать индикатор, а консоль печатает «отмена».
        let (_, notes) = replay_notes(&[ev(ESC, true, 100)]);
        assert_eq!(notes, vec![Note::Cancelled]);
    }
}
