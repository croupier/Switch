//! Сопоставление потока событий клавиатуры с правилами. Чистая логика: время приходит
//! в KeyEvent, поэтому тестируется без железа и без ОС.

use crate::hotkey::{PhysicalKey, Spec};
use crate::input::KeyEvent;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuleKind {
    Hotkey,
    /// Перекодировка последнего набранного слова: если выделения нет, клавиши выделяет действие.
    WordHotkey,
    DoubleHotkey,
}

impl RuleKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Hotkey => "hotkey",
            Self::WordHotkey => "word_hotkey",
            Self::DoubleHotkey => "double_hotkey",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Rule {
    pub kind: RuleKind,
    pub spec: Spec,
    /// 1 — одинарное нажатие, 2 — двойное подряд той же физической клавишей.
    pub press_count: u8,
    /// Окно между двумя нажатиями для press_count = 2.
    pub window_ms: u64,
    /// Прятать нажатие от приложений.
    pub consume: bool,
}

#[derive(Debug, Clone)]
pub struct Fire {
    pub kind: RuleKind,
    pub spec: String,
    pub keys: Vec<PhysicalKey>,
    pub at_ms: u64,
}

#[derive(Debug, Default)]
pub struct Outcome {
    pub fires: Vec<Fire>,
    pub consume: bool,
}

/// Между событиями, разделяющими нажатия, не должно быть других клавиш; если пауза
/// длиннее этого значения, состояние считаем протухшим (например, после UAC-экрана,
/// куда хук не пускают).
pub const STALE_GAP_MS: u64 = 3_000;

#[derive(Debug, Clone)]
struct Armed {
    at_ms: u64,
    keys: Vec<PhysicalKey>,
}

/// Удерживаемая сейчас клавиша и признак того, что её нажатие уже решено спрятать.
/// Флаг нужен, чтобы скрыть и отпускание: приложение, увидев «отпустили» без «нажали»,
/// осталось бы с несогласованным состоянием модификатора.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Held {
    key: PhysicalKey,
    hidden: bool,
}

pub struct Engine {
    rules: Vec<Rule>,
    armed: Vec<Option<Armed>>,
    held: Vec<Held>,
    ignore_injected: bool,
    last_event_ms: Option<u64>,
    /// Выключен движок или нет. Клик по иконке в трее ставит паузу, и тогда программа ведёт себя
    /// так, будто её не запустили: клавиши идут приложениям нетронутыми.
    enabled: bool,
}

impl Engine {
    pub fn new(rules: Vec<Rule>, ignore_injected: bool) -> Self {
        let armed = vec![None; rules.len()];
        Self {
            rules,
            armed,
            held: Vec::new(),
            ignore_injected,
            last_event_ms: None,
            enabled: true,
        }
    }

    pub fn rules(&self) -> &[Rule] {
        &self.rules
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    /// Включить/выключить срабатывания. При паузе состояние обнуляется сразу, чтобы клавиши,
    /// нажатые «пока нас не было», не всплыли после включения.
    pub fn set_enabled(&mut self, on: bool) {
        self.enabled = on;
        if !on {
            self.reset();
        }
    }

    pub fn on_key(&mut self, ev: KeyEvent) -> Outcome {
        if self.ignore_injected && ev.injected {
            return Outcome::default();
        }
        if self
            .last_event_ms
            .is_some_and(|prev| ev.at_ms.saturating_sub(prev) > STALE_GAP_MS)
        {
            self.reset();
        }
        self.last_event_ms = Some(ev.at_ms);
        if !self.enabled {
            // Пауза: ни срабатываний, ни скрытия клавиш. Состояние чистим на каждом событии —
            // иначе удержанная во время паузы клавиша «вспомнится» сразу после включения.
            self.reset();
            return Outcome::default();
        }
        let key = ev.key;

        if !ev.down {
            // Отпускаем: если нажатие этой клавиши спрятали, спрячем и отпускание.
            let hidden = self.held.iter().any(|h| h.key == key && h.hidden);
            self.held.retain(|h| h.key != key);
            return Outcome {
                fires: Vec::new(),
                consume: hidden,
            };
        }

        if let Some(pos) = self.held.iter().position(|h| h.key == key) {
            // Автоповтор удерживаемой клавиши: не новое нажатие, только сохраняем consume.
            let consume = self.held[pos].hidden;
            return Outcome {
                fires: Vec::new(),
                consume,
            };
        }

        self.held.push(Held { key, hidden: false });

        // Любое постороннее нажатие сбрасывает взведённые двойные правила.
        for (i, rule) in self.rules.iter().enumerate() {
            if !rule.spec.accepts(key) {
                self.armed[i] = None;
            }
        }

        let pressed = self.held.iter().map(|h| h.key).collect::<Vec<_>>();
        let mut out = Outcome::default();
        for (i, rule) in self.rules.iter().enumerate() {
            if !rule.spec.completes(&pressed, key) {
                continue;
            }
            let fire = match rule.press_count {
                1 => Some(Fire {
                    kind: rule.kind,
                    spec: rule.spec.display(),
                    keys: pressed.clone(),
                    at_ms: ev.at_ms,
                }),
                2 => match self.armed[i].take() {
                    Some(prev)
                        if ev.at_ms.saturating_sub(prev.at_ms) <= rule.window_ms
                            && Spec::same_keys(&prev.keys, &pressed) =>
                    {
                        Some(Fire {
                            kind: rule.kind,
                            spec: rule.spec.display(),
                            keys: pressed.clone(),
                            at_ms: ev.at_ms,
                        })
                    }
                    _ => {
                        self.armed[i] = Some(Armed {
                            at_ms: ev.at_ms,
                            keys: pressed.clone(),
                        });
                        None
                    }
                },
                _ => None,
            };
            if let Some(fire) = fire {
                if rule.consume {
                    out.consume = true;
                    if let Some(slot) = self.held.iter_mut().find(|h| h.key == key) {
                        slot.hidden = true;
                    }
                }
                out.fires.push(fire);
            }
        }
        out
    }

    fn reset(&mut self) {
        self.held.clear();
        self.armed.fill(None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hotkey::{KeyId, NamedKey, Side};

    const LCTRL: PhysicalKey = PhysicalKey {
        id: KeyId::Ctrl,
        side: Side::Left,
    };
    const RCTRL: PhysicalKey = PhysicalKey {
        id: KeyId::Ctrl,
        side: Side::Right,
    };
    const LSHIFT: PhysicalKey = PhysicalKey {
        id: KeyId::Shift,
        side: Side::Left,
    };
    const RSHIFT: PhysicalKey = PhysicalKey {
        id: KeyId::Shift,
        side: Side::Right,
    };
    const LALT: PhysicalKey = PhysicalKey {
        id: KeyId::Alt,
        side: Side::Left,
    };
    const Q: PhysicalKey = PhysicalKey {
        id: KeyId::Char('Q'),
        side: Side::Any,
    };
    const SPACE: PhysicalKey = PhysicalKey {
        id: KeyId::Named(NamedKey::Space),
        side: Side::Any,
    };

    fn down(key: PhysicalKey, at_ms: u64) -> KeyEvent {
        KeyEvent {
            key,
            down: true,
            injected: false,
            at_ms,
        }
    }

    fn up(key: PhysicalKey, at_ms: u64) -> KeyEvent {
        KeyEvent {
            key,
            down: false,
            injected: false,
            at_ms,
        }
    }

    /// Короткое нажатие: вниз и вверх, время строго по порядку.
    fn tap(engine: &mut Engine, key: PhysicalKey, at_ms: u64) -> Outcome {
        let out = engine.on_key(down(key, at_ms));
        engine.on_key(up(key, at_ms + 5));
        out
    }

    fn engine(spec: &str, press_count: u8, window_ms: u64, consume: bool) -> Engine {
        Engine::new(
            vec![Rule {
                kind: if press_count == 1 {
                    RuleKind::Hotkey
                } else {
                    RuleKind::DoubleHotkey
                },
                spec: Spec::parse(spec).unwrap(),
                press_count,
                window_ms,
                consume,
            }],
            true,
        )
    }

    fn single(spec: &str) -> Engine {
        engine(spec, 1, 0, false)
    }

    fn double(spec: &str, window_ms: u64) -> Engine {
        engine(spec, 2, window_ms, false)
    }

    #[test]
    fn single_combo_fires_on_each_completion() {
        let mut e = single("ctrl+shift");
        e.on_key(down(LCTRL, 0));
        assert_eq!(e.on_key(down(LSHIFT, 10)).fires.len(), 1);
        assert_eq!(
            e.on_key(down(SPACE, 20)).fires.len(),
            0,
            "пока комбинация удержана — тишина"
        );
        e.on_key(up(LSHIFT, 30));
        e.on_key(up(LCTRL, 40));
        e.on_key(down(LCTRL, 50));
        assert_eq!(
            e.on_key(down(LSHIFT, 60)).fires.len(),
            1,
            "новое замыкание — новое срабатывание"
        );
    }

    #[test]
    fn auto_repeat_of_held_key_does_not_refire() {
        let mut e = single("ctrl+shift");
        e.on_key(down(LCTRL, 0));
        assert_eq!(e.on_key(down(LSHIFT, 10)).fires.len(), 1);
        assert_eq!(
            e.on_key(down(LSHIFT, 30)).fires.len(),
            0,
            "удержание генерирует repeats, не новые нажатия"
        );
        assert_eq!(e.on_key(down(LCTRL, 40)).fires.len(), 0);
    }

    #[test]
    fn extra_modifier_blocks_combo() {
        let mut e = single("ctrl+shift");
        e.on_key(down(LCTRL, 0));
        e.on_key(down(LALT, 5));
        assert_eq!(
            e.on_key(down(LSHIFT, 10)).fires.len(),
            0,
            "ctrl+alt+shift — не ctrl+shift"
        );
    }

    #[test]
    fn left_and_right_are_different_keys() {
        let mut e = single("lctrl+shift");
        e.on_key(down(RCTRL, 0));
        assert_eq!(
            e.on_key(down(LSHIFT, 10)).fires.len(),
            0,
            "правый ctrl не подходит под lctrl"
        );
        e.on_key(up(RCTRL, 15));
        e.on_key(down(LCTRL, 20));
        assert_eq!(
            e.on_key(down(RSHIFT, 30)).fires.len(),
            1,
            "shift без стороны принимает оба shift"
        );
        let mut e = single("lshift");
        assert_eq!(e.on_key(down(RSHIFT, 0)).fires.len(), 0);
        e.on_key(up(RSHIFT, 5));
        assert_eq!(e.on_key(down(LSHIFT, 10)).fires.len(), 1);
    }

    #[test]
    fn double_tap_fires_within_window() {
        let mut e = double("shift", 350);
        assert_eq!(
            tap(&mut e, LSHIFT, 0).fires.len(),
            0,
            "первое нажатие только взводит"
        );
        assert_eq!(tap(&mut e, LSHIFT, 200).fires.len(), 1);
        assert_eq!(
            tap(&mut e, LSHIFT, 400).fires.len(),
            0,
            "после срабатывания нужен новый первый тап"
        );
        assert_eq!(tap(&mut e, LSHIFT, 500).fires.len(), 1);
    }

    #[test]
    fn double_tap_needs_same_physical_key() {
        let mut e = double("shift", 350);
        tap(&mut e, LSHIFT, 0);
        assert_eq!(
            tap(&mut e, RSHIFT, 100).fires.len(),
            0,
            "левый и правый shift — разные клавиши"
        );
        assert_eq!(tap(&mut e, RSHIFT, 200).fires.len(), 1);
    }

    #[test]
    fn double_tap_window_and_other_keys() {
        let mut e = double("rctrl", 150);
        tap(&mut e, RCTRL, 0);
        assert_eq!(
            tap(&mut e, RCTRL, 500).fires.len(),
            0,
            "окно между нажатиями вышло"
        );
        assert_eq!(
            tap(&mut e, RCTRL, 600).fires.len(),
            1,
            "взвод обновился на предыдущем тапе"
        );

        let mut e = double("rctrl", 350);
        tap(&mut e, RCTRL, 0);
        e.on_key(down(Q, 50));
        e.on_key(up(Q, 55));
        assert_eq!(
            tap(&mut e, RCTRL, 100).fires.len(),
            0,
            "посторонняя клавиша сбрасывает взвод"
        );
    }

    #[test]
    fn double_tap_ignores_auto_repeat() {
        let mut e = double("rctrl", 150);
        e.on_key(down(RCTRL, 0));
        e.on_key(up(RCTRL, 5));
        e.on_key(down(RCTRL, 50));
        assert_eq!(
            e.on_key(down(RCTRL, 100)).fires.len(),
            0,
            "repeat не второе нажатие"
        );
        e.on_key(up(RCTRL, 150));
        assert_eq!(
            e.on_key(down(RCTRL, 200)).fires.len(),
            0,
            "окно отсчитывается от 50 мс, а не от 100"
        );
    }

    #[test]
    fn lost_keyup_is_dropped_after_stale_gap() {
        let mut e = single("ctrl+shift");
        e.on_key(down(LCTRL, 0));
        assert_eq!(
            e.on_key(down(LSHIFT, STALE_GAP_MS + 5)).fires.len(),
            0,
            "залипший ctrl сброшен"
        );
        e.on_key(up(LSHIFT, STALE_GAP_MS + 8));
        e.on_key(down(LCTRL, STALE_GAP_MS + 10));
        assert_eq!(e.on_key(down(LSHIFT, STALE_GAP_MS + 15)).fires.len(), 1);
    }

    #[test]
    fn injected_events_are_skipped_by_default() {
        let injected = KeyEvent {
            key: LSHIFT,
            down: true,
            injected: true,
            at_ms: 10,
        };
        let mut e = single("ctrl+shift");
        e.on_key(down(LCTRL, 0));
        assert_eq!(e.on_key(injected).fires.len(), 0);
        let mut trusting = Engine::new(
            vec![Rule {
                kind: RuleKind::Hotkey,
                spec: Spec::parse("ctrl+shift").unwrap(),
                press_count: 1,
                window_ms: 0,
                consume: false,
            }],
            false,
        );
        trusting.on_key(down(LCTRL, 0));
        assert_eq!(trusting.on_key(injected).fires.len(), 1);
    }

    #[test]
    fn hidden_combo_key_hides_its_release_too() {
        // Комбинация ctrl+shift со «спрятать»: скрыть надо и замыкающую клавишу, и её
        // отпускание, иначе приложение получит «shift отпущен», которого оно не видело.
        let mut e = engine("lctrl+shift", 1, 0, true);
        assert!(!e.on_key(down(LCTRL, 0)).consume, "обычная клавиша видна");
        let out = e.on_key(down(LSHIFT, 10));
        assert_eq!(out.fires.len(), 1);
        assert!(out.consume);
        assert!(e.on_key(down(LSHIFT, 20)).consume, "автоповтор скрыт");
        assert!(e.on_key(up(LSHIFT, 30)).consume);
        assert!(!e.on_key(up(LCTRL, 40)).consume, "ctrl не прятался");
    }

    #[test]
    fn double_tap_hides_only_the_firing_press() {
        // Первое нажатие двойной комбинации спрятать нельзя: в момент него ещё неизвестно,
        // будет ли второе. Одиночный Shift приложения не интересует, теряется ничего.
        let mut e = engine("shift", 2, 350, true);
        assert!(
            !e.on_key(down(LSHIFT, 0)).consume,
            "первое нажатие только взводит"
        );
        assert!(!e.on_key(up(LSHIFT, 10)).consume);
        let out = e.on_key(down(LSHIFT, 100));
        assert_eq!(out.fires.len(), 1);
        assert!(out.consume, "второе нажатие спрятано");
        assert!(e.on_key(up(LSHIFT, 110)).consume, "и спрятанное отпускание");
    }

    #[test]
    fn consume_off_keeps_everything_visible() {
        let mut e = engine("lctrl+shift", 1, 0, false);
        e.on_key(down(LCTRL, 0));
        let out = e.on_key(down(LSHIFT, 10));
        assert_eq!(out.fires.len(), 1);
        assert!(!out.consume);
        assert!(!e.on_key(up(LSHIFT, 20)).consume);
    }

    #[test]
    fn consume_follows_rule_and_survives_auto_repeat() {
        let mut e = engine("lctrl+lalt+f12", 1, 0, true);
        let f12 = PhysicalKey {
            id: KeyId::Function(12),
            side: Side::Any,
        };
        e.on_key(down(LCTRL, 0));
        e.on_key(down(LALT, 5));
        let out = e.on_key(down(f12, 10));
        assert_eq!(out.fires.len(), 1);
        assert!(out.consume);
        assert!(
            e.on_key(down(f12, 20)).consume,
            "автоповтор скрытой клавиши тоже скрыт"
        );
        assert!(!e.on_key(down(LALT, 25)).consume);
        assert!(
            e.on_key(up(f12, 30)).consume,
            "скрытое нажатие обязано скрыть и своё отпускание"
        );
        // Клавиша «забыта» после отпускания, поэтому следующее нажатие при всё ещё удержанных
        // Ctrl+Alt — это новое замыкание, и оно снова спрятано.
        let again = e.on_key(down(f12, 40));
        assert_eq!(again.fires.len(), 1);
        assert!(again.consume);
    }

    #[test]
    fn paused_engine_fires_nothing_and_hides_nothing() {
        // Пауза из трея: программа обязана вести себя так, будто её нет, — даже по правилу,
        // которое в рабочем режиме прячет клавиши.
        let mut e = engine("lctrl+shift", 1, 0, true);
        assert!(e.is_enabled(), "по умолчанию движок включён");
        e.set_enabled(false);
        e.on_key(down(LCTRL, 0));
        let out = e.on_key(down(LSHIFT, 10));
        assert!(out.fires.is_empty(), "на паузе срабатываний нет");
        assert!(!out.consume, "на паузе клавиши видны приложениям");
        assert!(!e.on_key(up(LSHIFT, 20)).consume);
        assert!(!e.on_key(up(LCTRL, 30)).consume);
        e.set_enabled(true);
        e.on_key(down(LCTRL, 40));
        assert_eq!(
            e.on_key(down(LSHIFT, 50)).fires.len(),
            1,
            "после включения то же правило снова работает"
        );
    }

    #[test]
    fn press_during_pause_is_forgotten_after_resume() {
        // Ctrl физически удержан через всю паузу. Движуру об этом неизвестно — он забыл нажатие,
        // значит комбинация не замкнётся без нового «вниз» для Ctrl. Так честнее, чем считать
        // удержанной клавишу, нажатую «когда нас не было».
        let mut e = engine("lctrl+shift", 1, 0, false);
        e.on_key(down(LCTRL, 0));
        e.set_enabled(false);
        assert!(e.on_key(down(LALT, 10)).fires.is_empty());
        e.set_enabled(true);
        assert!(
            e.on_key(down(LSHIFT, 20)).fires.is_empty(),
            "ctrl, нажатый до паузы, после включения не вспоминается"
        );
        e.on_key(up(LSHIFT, 25));
        e.on_key(down(LCTRL, 30));
        assert_eq!(e.on_key(down(LSHIFT, 40)).fires.len(), 1);
    }
}
