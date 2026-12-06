//! Сопоставление потока событий клавиатуры с правилами. Чистая логика: время приходит
//! в KeyEvent, поэтому тестируется без железа и без ОС.

use crate::hotkey::{PhysicalKey, Spec};
use crate::input::KeyEvent;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuleKind {
    /// Комбинацию нажали и отпустили целиком: перекодировать выделение, а без него — последнее
    /// слово. Срабатывание именно на отпускании, см. [`Engine::on_key`].
    Hotkey,
    /// Два подряд нажатия одной клавиши в окне `Rule::window_ms`.
    DoubleHotkey,
}

impl RuleKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Hotkey => "hotkey",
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
    /// Прятать нажатие от приложений. Работает только у двойного правила: одиночное принимается
    /// на отпускании, когда клавиши уже ушли приложениям, — задним числом их не спрячешь.
    pub consume: bool,
}

#[derive(Debug, Clone)]
pub struct Fire {
    pub kind: RuleKind,
    pub spec: String,
    /// Физические клавиши, которыми человек замкнул комбинацию: стороны нужны рабочему потоку,
    /// чтобы понять, какой Ctrl подставлять в Ctrl+C. У одиночного правила к моменту
    /// срабатывания все они уже отпущены.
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

/// Состояние одиночного правила внутри одной «серии» — от первого нажатия любой клавиши до
/// момента, когда отпущены все.
///
/// Серия нужна потому, что решение принимается на отпускании: в момент нажатия ещё неизвестно,
/// будет ли это «Ctrl+Shift» или «Ctrl+Shift+стрелка». Если в серии появилась клавиша вне группы,
/// правило дисквалифицируется — человек получает системную комбинацию редактора, а мы не мешаем ей
/// и не льём свои стрелки поверх его зажатой.
#[derive(Debug, Default, Clone)]
struct Episode {
    /// Все клавиши группы уже были нажаты одновременно и посторонних в серии не было.
    complete: bool,
    /// Те самые клавиши серии: одна и та же группа, набранная разными руками, — разные значения
    /// (левый Ctrl и правый Ctrl).
    keys: Vec<PhysicalKey>,
    /// В серии нажали клавишу вне группы. Флаг живой до конца серии, то есть пока не отпустили
    /// всё: «стрелку отпустили первой» комбинацию не спасает и не портит дополнительно.
    foreign: bool,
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
    episode: Vec<Episode>,
    held: Vec<Held>,
    ignore_injected: bool,
    last_event_ms: Option<u64>,
    /// Выключен движок или нет. Клик по иконке в трее ставит паузу, и тогда программа ведёт себя
    /// так, будто её не запустили: клавиши идут приложениям нетронутыми.
    enabled: bool,
    /// Второй независимый выключатель — «открыто окно настройки». Он не про человека, а про то,
    /// что пока человек набирает комбинацию, перекодировка обязана молчать: иначе её впрыски
    /// (Ctrl+C, Ctrl+V, стрелки) прилетают в фокусное окно — в само окно записи — и рвут набор, а
    /// в системе на секунду остаются логически зажатыми Ctrl и Shift, из-за чего глючат Alt+Tab и
    /// клики по иконкам.
    ///
    /// Отдельное поле, а не второй звонок `set_enabled`, нужно специально: паузу в трее ставит
    /// человек, и закрытие окна настройки её отменять не должно.
    muted: bool,
}

impl Engine {
    pub fn new(rules: Vec<Rule>, ignore_injected: bool) -> Self {
        let armed = vec![None; rules.len()];
        let episode = vec![Episode::default(); rules.len()];
        Self {
            rules,
            armed,
            episode,
            held: Vec::new(),
            ignore_injected,
            last_event_ms: None,
            enabled: true,
            muted: false,
        }
    }

    pub fn rules(&self) -> &[Rule] {
        &self.rules
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    /// Открыто ли окно настройки: срабатываний не будет, даже если трей ставил «включено».
    pub fn is_muted(&self) -> bool {
        self.muted
    }

    /// Притупить движок на время чужого окна. Как и при паузе из трея, состояние обнуляется сразу:
    /// полусобранная серия клавиш не должна всплыть, когда окно закроют.
    pub fn set_muted(&mut self, on: bool) {
        self.muted = on;
        if on {
            self.reset();
        }
    }

    /// Включить/выключить срабатывания. При паузе состояние обнуляется сразу, чтобы клавиши,
    /// нажатые «пока нас не было», не всплыли после включения.
    pub fn set_enabled(&mut self, on: bool) {
        self.enabled = on;
        if !on {
            self.reset();
        }
    }

    /// Одно событие клавиатуры → что сделать с ним и что запустить.
    ///
    /// Одиночное правило (`press_count = 1`) срабатывает в момент, когда отпущены **вообще все**
    /// клавиши, и только если серия состояла ровно из его группы: ни одной посторонней клавиши за
    /// серию нажато не было. Так «Ctrl+Shift» остаётся нашей командой, а «Ctrl+Shift+стрелка» —
    /// целиком комбинацией редактора: мы не лезем в чужое выделение и не льём свои стрелки поверх
    /// удерживаемой человеческой.
    ///
    /// Двойное правило (`press_count = 2`) решает на нажатии, как и раньше: там «замыкание» — это
    /// второе нажатие, а не отпускание, и спрятать его от приложений всё ещё можно.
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
        if !self.enabled || self.muted {
            // Пауза (трей) или открытое окно настройки: ни срабатываний, ни скрытия клавиш.
            // Состояние чистим на каждом событии — иначе удержанная во время паузы клавиша
            // «вспомнится» сразу после включения.
            self.reset();
            return Outcome::default();
        }
        let key = ev.key;

        if !ev.down {
            // Отпускаем: если нажатие этой клавиши спрятали, спрячем и отпускание.
            let hidden = self.held.iter().any(|h| h.key == key && h.hidden);
            self.held.retain(|h| h.key != key);

            let mut out = Outcome {
                fires: Vec::new(),
                consume: hidden,
            };
            if self.held.is_empty() {
                // Руки пусты — серия закончилась. Из одиночных правил срабатывает то, чья группа
                // собралась целиком и не была испорчена посторонним нажатием. Двойные правила
                // живут своими взведениями, их состояние не трогаем.
                for (i, rule) in self.rules.iter().enumerate() {
                    if rule.press_count != 1 {
                        continue;
                    }
                    let ep = &mut self.episode[i];
                    if ep.complete && !ep.foreign {
                        out.fires.push(Fire {
                            kind: rule.kind,
                            spec: rule.spec.display(),
                            keys: ep.keys.clone(),
                            at_ms: ev.at_ms,
                        });
                    }
                    *ep = Episode::default();
                }
            }
            return out;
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

        for (i, rule) in self.rules.iter().enumerate() {
            if rule.press_count != 1 {
                continue;
            }
            // Все чтения — до изменяемого заимствования `episode[i]`: `rule` держит `self.rules`,
            // а ниже нужен `&mut self.episode`.
            let in_group = rule.spec.accepts(key);
            let gathered = in_group
                && rule
                    .spec
                    .tokens
                    .iter()
                    .all(|t| self.held.iter().any(|h| t.matches(h.key)));
            let ep = &mut self.episode[i];
            if !in_group {
                // Любая клавиша вне группы портит серию — и нажата она вместе с комбинацией или
                // до неё, разницы нет: серия кончится только когда отпустят всё.
                ep.foreign = true;
                ep.complete = false;
                continue;
            }
            if !ep.keys.contains(&key) {
                ep.keys.push(key);
            }
            // Дисквалификация необратима до конца серии: «Ctrl+Shift+стрелка» не становится нашей
            // командой, даже если стрелку отпустили первой.
            ep.complete = gathered && !ep.foreign;
        }

        let pressed = self.held.iter().map(|h| h.key).collect::<Vec<_>>();
        let mut out = Outcome::default();
        for (i, rule) in self.rules.iter().enumerate() {
            if rule.press_count == 1 {
                continue;
            }
            if !rule.spec.accepts(key) {
                // Любое постороннее нажатие сбрасывает взведённые двойные правила.
                self.armed[i] = None;
                continue;
            }
            if !rule.spec.completes(&pressed, key) {
                continue;
            }
            let fire = match rule.press_count {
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
                // press_count вне {1, 2} движок не взводит: конфиг даёт только 1 и 2.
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
        self.episode.fill(Episode::default());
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
    const LEFT: PhysicalKey = PhysicalKey {
        id: KeyId::Named(NamedKey::Left),
        side: Side::Any,
    };
    const Q: PhysicalKey = PhysicalKey {
        id: KeyId::Char('Q'),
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

    /// Прогон одиночной комбинации «по-человечески»: все клавиши вниз, все вверх. Возвращает
    /// итоговый исход последнего отпускания — того самого, где и должно произойти срабатывание.
    fn press_and_release(engine: &mut Engine, at_ms: u64, keys: &[PhysicalKey]) -> Outcome {
        let mut out = Outcome::default();
        for (i, key) in keys.iter().enumerate() {
            out = engine.on_key(down(*key, at_ms + i as u64));
        }
        for (i, key) in keys.iter().rev().enumerate() {
            out = engine.on_key(up(*key, at_ms + 50 + i as u64));
        }
        out
    }

    #[test]
    fn single_combo_fires_when_the_whole_chord_is_released() {
        let mut e = single("lctrl+lshift");
        e.on_key(down(LCTRL, 0));
        let closing = e.on_key(down(LSHIFT, 10));
        assert!(
            closing.fires.is_empty(),
            "пока комбинация только набрана — ждём: мог бы добавиться ещё один символ"
        );
        assert!(
            e.on_key(up(LSHIFT, 20)).fires.is_empty(),
            "shift отпущен, ctrl ещё в руке — рано"
        );
        let fired = e.on_key(up(LCTRL, 30));
        assert_eq!(fired.fires.len(), 1);
        assert_eq!(fired.fires[0].kind, RuleKind::Hotkey);
        assert_eq!(fired.fires[0].at_ms, 30, "момент срабатывания — отпускание");
        assert_eq!(
            fired
                .fires
                .iter()
                .flat_map(|f| f.keys.iter().map(|k| k.display()))
                .collect::<Vec<_>>()
                .join("+"),
            "LCtrl+LShift",
            "в Fire уходят именно те клавиши, которыми жали"
        );
    }

    #[test]
    fn held_chord_is_silent_until_release() {
        // То, из-за чего жаловались на «перескок на строку выше»: человек держит Ctrl+Shift и
        // жмёт стрелку. Раньше правило замыкалось на Shift и конвейер лил свои стрелки поверх
        // человеческой. Теперь молчание — и стрелка целиком достаётся редактору.
        let mut e = single("lctrl+lshift");
        e.on_key(down(LCTRL, 0));
        e.on_key(down(LSHIFT, 10));
        for i in 0..4 {
            assert!(
                press_and_release(&mut e, 20 + i * 100, &[LEFT])
                    .fires
                    .is_empty(),
                "стрелка — не клавиша группы, срабатывания быть не должно"
            );
        }
        assert!(
            e.on_key(up(LSHIFT, 500)).fires.is_empty(),
            "серия с прострелом дисквалифицирована, отпускание ничего не запускает"
        );
        assert!(e.on_key(up(LCTRL, 510)).fires.is_empty());
    }

    #[test]
    fn foreign_key_released_first_does_not_revive_the_combo() {
        // Ctrl+Shift+←, где стрелку отпустили раньше модификаторов: для редактора это обычное
        // выделение слова, и наше решение не должно меняться от порядка отпускания.
        let mut e = single("lctrl+lshift");
        e.on_key(down(LCTRL, 0));
        e.on_key(down(LSHIFT, 10));
        e.on_key(down(LEFT, 20));
        e.on_key(up(LEFT, 30));
        e.on_key(up(LSHIFT, 40));
        assert!(
            e.on_key(up(LCTRL, 50)).fires.is_empty(),
            "стрелка уже была в серии — она не «выходит» из неё, отпустившись"
        );
    }

    #[test]
    fn typed_letter_while_chord_held_disqualifies() {
        // Ctrl+Shift+C, Ctrl+Shift+1 и прочая чужая работа: мы не имеем права её перехватывать.
        for extra in [Q, LALT, LEFT] {
            let mut e = single("lctrl+lshift");
            e.on_key(down(LCTRL, 0));
            e.on_key(down(LSHIFT, 10));
            e.on_key(down(extra, 20));
            e.on_key(up(extra, 30));
            assert!(e.on_key(up(LSHIFT, 40)).fires.is_empty());
            assert!(
                e.on_key(up(LCTRL, 50)).fires.is_empty(),
                "комбинация + {} — не наша команда",
                extra.display()
            );
        }
    }

    #[test]
    fn disqualification_lifts_once_everything_is_up() {
        let mut e = single("lctrl+lshift");
        e.on_key(down(LCTRL, 0));
        e.on_key(down(Q, 10));
        e.on_key(up(Q, 20));
        e.on_key(up(LCTRL, 30));
        // Всё отпущено — следующая чистая серия работает как новая.
        let fired = press_and_release(&mut e, 100, &[LCTRL, LSHIFT]);
        assert_eq!(fired.fires.len(), 1);
    }

    #[test]
    fn single_rule_hides_nothing() {
        // Прятать нажатия одиночного правила физически невозможно: решение принимается, когда
        // клавиши уже ушли приложениям. Проверка фиксирует это как договор, а не как случайность.
        let mut e = engine("lctrl+lshift", 1, 0, true);
        assert!(!e.on_key(down(LCTRL, 0)).consume);
        assert!(!e.on_key(down(LSHIFT, 10)).consume);
        assert!(!e.on_key(down(LSHIFT, 20)).consume, "автоповтор виден");
        let out = e.on_key(up(LSHIFT, 30));
        assert!(!out.consume);
        let fired = e.on_key(up(LCTRL, 40));
        assert_eq!(fired.fires.len(), 1);
        assert!(
            !fired.consume,
            "и само срабатывание не прячет отпускание ctrl"
        );
    }

    #[test]
    fn auto_repeat_of_held_key_neither_refires_nor_disqualifies() {
        let mut e = single("lctrl+lshift");
        e.on_key(down(LCTRL, 0));
        e.on_key(down(LSHIFT, 10));
        assert!(e.on_key(down(LSHIFT, 30)).fires.is_empty());
        assert!(e.on_key(down(LCTRL, 40)).fires.is_empty());
        e.on_key(up(LSHIFT, 50));
        let fired = e.on_key(up(LCTRL, 60));
        assert_eq!(
            fired.fires.len(),
            1,
            "Автоповтор удерживаемой клавиши группы — то же нажатие, а не посторонняя клавиша."
        );
    }

    #[test]
    fn left_and_right_are_different_keys() {
        let mut e = single("lctrl+shift");
        e.on_key(down(RCTRL, 0));
        e.on_key(down(LSHIFT, 10));
        assert!(
            e.on_key(up(LSHIFT, 20)).fires.is_empty(),
            "правый ctrl не подходит под lctrl"
        );
        assert!(e.on_key(up(RCTRL, 25)).fires.is_empty());
        e.on_key(down(LCTRL, 30));
        e.on_key(down(RSHIFT, 40));
        assert_eq!(
            e.on_key(up(RSHIFT, 50)).fires.len(),
            0,
            "shift без стороны принимает оба shift, но ctrl ещё держат"
        );
        assert_eq!(e.on_key(up(LCTRL, 60)).fires.len(), 1);

        let mut e = single("lshift");
        e.on_key(down(RSHIFT, 0));
        assert!(e.on_key(up(RSHIFT, 10)).fires.is_empty());
        e.on_key(down(LSHIFT, 20));
        assert_eq!(e.on_key(up(LSHIFT, 30)).fires.len(), 1);
    }

    #[test]
    fn one_key_combo_fires_on_its_own_release() {
        // Правило из одной клавиши (например «rctrl» как одиночный хоткей) срабатывает, как
        // только её отпустили, и не срабатывает на удержании.
        let mut e = single("rctrl");
        let out = e.on_key(down(RCTRL, 0));
        assert!(out.fires.is_empty(), "нажатие одной клавиши ещё не команда");
        assert_eq!(e.on_key(up(RCTRL, 10)).fires.len(), 1);
    }

    #[test]
    fn chord_with_arrow_inside_the_rule_fires_on_release() {
        // Если человек записал стрелку в хоткей (LCtrl+LShift+Left), она становится клавишей
        // группы: чужой прострел есть, и срабатывание законно.
        let mut e = single("lctrl+lshift+left");
        let fired = press_and_release(&mut e, 0, &[LCTRL, LSHIFT, LEFT]);
        assert_eq!(fired.fires.len(), 1);
        assert_eq!(e.on_key(down(LCTRL, 200)).fires.len(), 0);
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
        assert!(
            e.on_key(down(LSHIFT, 105)).consume,
            "и автоповтор спрятанного нажатия"
        );
        assert!(e.on_key(up(LSHIFT, 110)).consume, "и спрятанное отпускание");
    }

    #[test]
    fn consume_off_keeps_everything_visible() {
        let mut e = engine("rctrl", 2, 350, false);
        e.on_key(down(RCTRL, 0));
        e.on_key(up(RCTRL, 10));
        let out = e.on_key(down(RCTRL, 100));
        assert_eq!(out.fires.len(), 1);
        assert!(!out.consume);
        assert!(!e.on_key(up(RCTRL, 110)).consume);
    }

    #[test]
    fn lost_keyup_is_dropped_after_stale_gap() {
        let mut e = single("ctrl+shift");
        e.on_key(down(LCTRL, 0));
        // Между нажатиями больше STALE_GAP_MS — «залипший» ctrl забыт, комбинация не замкнута.
        e.on_key(down(LSHIFT, STALE_GAP_MS + 5));
        e.on_key(up(LSHIFT, STALE_GAP_MS + 8));
        assert_eq!(
            e.on_key(up(LCTRL, STALE_GAP_MS + 9)).fires.len(),
            0,
            "сброс после простоя не должен выдать срабатывание"
        );
        e.on_key(down(LCTRL, STALE_GAP_MS + 10));
        e.on_key(down(LSHIFT, STALE_GAP_MS + 15));
        e.on_key(up(LSHIFT, STALE_GAP_MS + 20));
        assert_eq!(e.on_key(up(LCTRL, STALE_GAP_MS + 25)).fires.len(), 1);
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
        assert!(e.on_key(injected).fires.is_empty());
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
        trusting.on_key(injected);
        trusting.on_key(up(LCTRL, 20));
        assert_eq!(
            trusting
                .on_key(KeyEvent {
                    key: LSHIFT,
                    down: false,
                    injected: true,
                    at_ms: 25,
                })
                .fires
                .len(),
            1,
            "с ignore_injected = false движок видит и синтетические клавиши"
        );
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
        let fired = press_and_release(&mut e, 40, &[LCTRL, LSHIFT]);
        assert_eq!(
            fired.fires.len(),
            1,
            "после включения то же правило снова работает"
        );
    }

    #[test]
    fn muted_engine_is_blind_but_keeps_the_users_pause() {
        // Окно настройки: движок должен молчать ровно как на паузе из трея, но состояние «включено
        // ли по-человечески» трогать нельзя — иначе закрытие окна включит то, что человек выключал
        // сам.
        let mut e = engine("lctrl+shift", 1, 0, true);
        e.set_muted(true);
        assert!(e.is_muted(), "окно открыто");
        assert!(
            e.is_enabled(),
            "а трей ничего не выключал — его пауза осталась выключена"
        );
        e.on_key(down(LCTRL, 0));
        let out = e.on_key(down(LSHIFT, 10));
        assert!(out.fires.is_empty(), "при открытом окне срабатываний нет");
        assert!(!out.consume, "при открытом окне клавиши видны приложениям");
        assert!(!e.on_key(up(LSHIFT, 20)).consume);
        assert!(!e.on_key(up(LCTRL, 30)).consume);
        e.set_muted(false);
        let fired = press_and_release(&mut e, 40, &[LCTRL, LSHIFT]);
        assert_eq!(
            fired.fires.len(),
            1,
            "закрыли окно — правило снова работает"
        );
        // Человек выключил перекодировку трея, потом открыли и закрыли окно: пауза трея обязана
        // остаться.
        e.set_enabled(false);
        e.set_muted(true);
        e.set_muted(false);
        assert!(!e.is_enabled(), "окно не отменяет человеческую паузу");
        assert!(
            press_and_release(&mut e, 50, &[LCTRL, LSHIFT])
                .fires
                .is_empty(),
            "и на человеческой паузе при закрытом окне по-прежнему тихо"
        );
    }

    #[test]
    fn press_during_pause_is_forgotten_after_resume() {
        // Ctrl физически удержан через всю паузу. Движку об этом неизвестно — он забыл нажатие,
        // значит комбинация не замкнётся без нового «вниз» для Ctrl. Так честнее, чем считать
        // удержанной клавишу, нажатую «когда нас не было».
        let mut e = single("lctrl+shift");
        e.on_key(down(LCTRL, 0));
        e.set_enabled(false);
        assert!(e.on_key(down(LALT, 10)).fires.is_empty());
        e.set_enabled(true);
        e.on_key(down(LSHIFT, 20));
        e.on_key(up(LSHIFT, 25));
        assert!(
            e.on_key(up(LCTRL, 26)).fires.is_empty(),
            "ctrl, нажатый до паузы, после включения не вспоминается"
        );
        e.on_key(down(LCTRL, 30));
        e.on_key(down(LSHIFT, 40));
        e.on_key(up(LSHIFT, 45));
        assert_eq!(e.on_key(up(LCTRL, 50)).fires.len(), 1);
    }

    #[test]
    fn two_rules_report_in_their_own_order() {
        // Одинарное и двойное правило на разных клавишах живут параллельно: одиночное молчит до
        // полного отпускания, двойное стреляет на втором нажатии.
        let mut e = Engine::new(
            vec![
                Rule {
                    kind: RuleKind::Hotkey,
                    spec: Spec::parse("lctrl+lshift").unwrap(),
                    press_count: 1,
                    window_ms: 0,
                    consume: false,
                },
                Rule {
                    kind: RuleKind::DoubleHotkey,
                    spec: Spec::parse("ralt").unwrap(),
                    press_count: 2,
                    window_ms: 350,
                    consume: false,
                },
            ],
            true,
        );
        let ralt = PhysicalKey {
            id: KeyId::Alt,
            side: Side::Right,
        };
        let fired = press_and_release(&mut e, 0, &[LCTRL, LSHIFT]);
        assert_eq!(fired.fires.len(), 1);
        assert_eq!(fired.fires[0].kind, RuleKind::Hotkey);
        assert_eq!(
            tap(&mut e, ralt, 100).fires.len(),
            0,
            "первый тап только взводит"
        );
        let out = tap(&mut e, ralt, 200);
        assert_eq!(out.fires.len(), 1, "двойное правило не ждёт отпускания");
        assert_eq!(out.fires[0].kind, RuleKind::DoubleHotkey);
    }

    #[test]
    fn interleaved_taps_disqualify_the_chord() {
        // Ctrl+Shift держат и в это время стучат правым Alt. Двойное правило не замыкается:
        // посторонние модификаторы для него — та же причина отказа, что и всегда. Одинарное
        // дисквалифицируется самим тапом и молчит до тех пор, пока клавиши не отпустят и не
        // нажмут заново.
        let mut e = Engine::new(
            vec![
                Rule {
                    kind: RuleKind::Hotkey,
                    spec: Spec::parse("lctrl+lshift").unwrap(),
                    press_count: 1,
                    window_ms: 0,
                    consume: false,
                },
                Rule {
                    kind: RuleKind::DoubleHotkey,
                    spec: Spec::parse("ralt").unwrap(),
                    press_count: 2,
                    window_ms: 350,
                    consume: false,
                },
            ],
            true,
        );
        let ralt = PhysicalKey {
            id: KeyId::Alt,
            side: Side::Right,
        };
        e.on_key(down(LCTRL, 0));
        e.on_key(down(LSHIFT, 10));
        assert!(tap(&mut e, ralt, 50).fires.is_empty(), "первый тап");
        assert!(
            tap(&mut e, ralt, 150).fires.is_empty(),
            "второй тап при удержанных Ctrl+Shift — не замыкание"
        );
        e.on_key(up(LSHIFT, 200));
        assert!(
            e.on_key(up(LCTRL, 210)).fires.is_empty(),
            "в серию Ctrl+Shift попал правый Alt — одинарное правило дисквалифицировано"
        );
        let fired = press_and_release(&mut e, 300, &[LCTRL, LSHIFT]);
        assert_eq!(
            fired.fires.len(),
            1,
            "чистая серия после отпускания всего работает"
        );
    }
}
