//! Сопоставление потока событий клавиатуры с правилами. Чистая логика: время приходит
//! в KeyEvent, поэтому тестируется без железа и без ОС.

use crate::hotkey::{KeyId, NamedKey, PhysicalKey, Side, Spec};
use crate::input::KeyEvent;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuleKind {
    /// Комбинацию нажали и отпустили целиком: перекодировать выделение, а без него — последнее
    /// слово. Срабатывание именно на отпускании, см. [`Engine::on_key`].
    Hotkey,
    /// Два подряд нажатия одной клавиши в окне `Rule::window_ms`.
    DoubleHotkey,
    /// Короткое нажатие Caps Lock при включённой галочке «Менять раскладку по Caps». Отдельный вид
    /// правила, а не поле `Rule`, потому что у него другой источник истины: состояние клавиши
    /// считает ОС (toggle), а не наша комбинация, и решение принимается по ДЛИТЕЛЬНОСТИ нажатия.
    CapsLayout,
}

impl RuleKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Hotkey => "hotkey",
            Self::DoubleHotkey => "double_hotkey",
            Self::CapsLayout => "caps_layout",
        }
    }
}

/// Клавиша галочки «Менять раскладку по Caps»: одна логическая Caps Lock, обе стороны считаются ею
/// (на части клавиатур их две, и человек жмёт ту, что удобнее). `Side::Any` и у события из хука:
/// Windows сообщает VK_CAPITAL без расширения, поэтому различить стороны всё равно нельзя.
///
/// Отдельная константа (а не разбор конфига) затем, чтобы сравнения `key == CAPS_KEY` читались как
/// утверждение о физической клавише, а не о магическом значении.
pub const CAPS_KEY: PhysicalKey = PhysicalKey {
    id: KeyId::Named(NamedKey::CapsLock),
    side: Side::Any,
};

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

/// Чем закончилось отпускание Caps Lock при включённой галочке «Менять раскладку по Caps».
///
/// Возвращается в [`Outcome::caps`]; `None` в этом поле значит «событие к Caps отношения не имеет»
/// или «галочка выключена», поэтому отдельного хода «выключено» здесь нет.
///
/// Основное отличие от прежней схемы: **нажатие «вниз» прячем мы сами** ([`Engine::caps_press_at_down`]).
/// Windows переворачивает toggle именно по нажатию, значит спрятанное нажатие = невыключённый
/// Caps Lock. Гасить постфактум нечем: по замеру `app/switch.log` от 2026-12-06 (22:16–22:18)
/// обратный синтетический тап уходил, а журнал говорил «был включён, стало включён» — состояние
/// toggle через `GetKeyState` из своего потока читается с запаздыванием, и строить на нём решение
/// нельзя. Надёжное чтение появилось позже и выглядит иначе: временное присоединение очереди
/// фокусного окна (`crates/win/src/layout.rs`, `caps_state`), и именно им замер 2026-12-08 доказал,
/// что тап рабочий, а toggle не перевернулся.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CapsPress {
    /// Короткое нажатие: раскладку меняет рабочий поток, приложения не видели ни нажатия, ни
    /// отпускания, toggle остался как был. Просьба переключаться уезжает во `fires` срабатыванием
    /// [`RuleKind::CapsLayout`].
    Switch,
    /// Долгое нажатие — или короткое, которое испортила посторонняя клавиша, нажатая поверх уже
    /// спрятанной Caps. Человек Caps нажимал, значит toggle обязан перевернуться; раз мы спрятали
    /// нажатие, рабочий поток делает это сам синтетическим тапом.
    ///
    /// Отпускание при этом всё равно прячем: своего нажатия у приложений нет, а одиночное
    /// «отпустили» оставило бы модификатор зажатым в том виде, в каком мы его не показывали.
    Hold,
}

#[derive(Debug, Default)]
pub struct Outcome {
    pub fires: Vec<Fire>,
    pub consume: bool,
    /// Исход отпускания Caps Lock при включённой галочке «Менять раскладку по Caps».
    ///
    /// `None` — событие не про переключатель: галочка выключена, Caps не была единственной клавишей
    /// в момент нажатия, её нажатие спрятало двойное правило, либо событие до нас не дошло. Поле
    /// обязано быть отдельным от `consume`: у короткого тапа просим сменить раскладку, у долгого —
    /// включить toggle. Сами клавиши в обоих случаях спрятаны одинаково (`consume = true`), и именно
    /// `caps` говорит рабочему потоку, что из двух сделать.
    pub caps: Option<CapsPress>,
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
    /// В серии держали Caps Lock. Для комбинированных правил она не «посторонняя клавиша» (это
    /// переключатель, а не часть аккорда), но и своей группой не становится; отдельный флаг нужен,
    /// чтобы рабочий поток мог объяснить в журнале, почему серия не замкнулась.
    caps: bool,
}

/// Удерживаемая сейчас клавиша и признак того, что её нажатие уже решено спрятать.
/// Флаг нужен, чтобы скрыть и отпускание: приложение, увидев «отпустили» без «нажали»,
/// осталось бы с несогласованным состоянием модификатора.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Held {
    key: PhysicalKey,
    hidden: bool,
    /// Клавиша-переключатель (Caps Lock): она не добавляет модификатор к аккорду, поэтому такое
    /// нажатие не участвует в правиле «серия закончилась, когда руки пусты». Иначе тап по Caps сразу
    /// после Ctrl+Shift закрыл бы серию раньше времени и дал бы второе срабатывание хоткея.
    toggle: bool,
}

/// Открытое нажатие Caps Lock, которое мы сами спрятали от приложений.
///
/// `None` у этой переменной значит «Caps не была единственной клавишей серии» — например, человек
/// набрал текст или держит Ctrl. Такие нажатия движок не помнит вовсе: их не прячем, значит решения
/// отдавать нечего (поле `caps` остаётся `None`), и toggle работает как обычно.
#[derive(Debug, Clone, Copy)]
struct CapsPressState {
    down_ms: u64,
    /// Поверх спрятанной Caps отпустили другую клавишу: тапом для переключения раскладки этот жест
    /// быть перестал, но Caps человек всё равно нажимал — значит отпускание отдаём как `Hold`.
    disqualified: bool,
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
    /// Порог «долгого» нажатия Caps, мс. `None` — галочка «Менять раскладку по Caps» выключена, и
    /// движок к Caps Lock не прикасается вообще.
    caps_hold_ms: Option<u64>,
    /// Текущее открытое нажатие Caps Lock, см. [`CapsPressState`]. Отдельно от `held`, потому что
    /// короткое нажатие прячется ЗАДНИМ ЧИСЛОМ: в момент «вниз» его длительность неизвестна.
    caps_press: Option<CapsPressState>,
    /// Есть ли хоть одно двойное правило. Движок собирается из готового конфига и правила не
    /// меняет, поэтому признак считаем один раз: без него список «что в руках» собирался на
    /// КАЖДОЕ нажатие даже при конфиге из одного одиночного хоткея (пункт 3 аудита 2026-12-06).
    has_double: bool,
    /// Он же, `held` в терминах клавиш: переиспользуемый буфер, чтобы в процедуре хука не было
    /// аллокации на событие.
    pressed: Vec<PhysicalKey>,
}

impl Engine {
    pub fn new(rules: Vec<Rule>, ignore_injected: bool) -> Self {
        // Старый способ сборки движка — без галочки Caps: поведение ровно то, что было до неё.
        Self::with_caps(rules, ignore_injected, None)
    }

    /// `caps_hold_ms = Some(порог)` включает обработку одиночного нажатия Caps Lock; `None` —
    /// выключает её полностью. Значение приходит из конфига через
    /// [`crate::config::Config::caps_switch`], где нулевой порог уже заменён стандартным.
    pub fn with_caps(rules: Vec<Rule>, ignore_injected: bool, caps_hold_ms: Option<u64>) -> Self {
        let armed = vec![None; rules.len()];
        let episode = vec![Episode::default(); rules.len()];
        let has_double = rules.iter().any(|r| r.press_count != 1);
        Self {
            rules,
            armed,
            episode,
            held: Vec::new(),
            has_double,
            pressed: Vec::new(),
            ignore_injected,
            last_event_ms: None,
            enabled: true,
            muted: false,
            caps_hold_ms,
            caps_press: None,
        }
    }

    pub fn rules(&self) -> &[Rule] {
        &self.rules
    }

    /// Порог долгого нажатия Caps (`None` — галочка выключена). Нужен рабочему потоку, чтобы
    /// написать в журнале, что именно он понял под «долго».
    pub fn caps_hold_ms(&self) -> Option<u64> {
        self.caps_hold_ms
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
    ///
    /// Caps Lock при включённой галочке разбирается отдельно — см. [`Self::caps_press_at_down`] и
    /// [`Self::caps_press_at_up`].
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
            // «Руки пусты» считаем без переключателей: Caps физически отпустили, но для модификаторов
            // серии она всё равно что не существовала — см. Held::toggle.
            let hands_empty = !self.held.iter().any(|h| !h.toggle);

            let mut out = Outcome {
                fires: Vec::new(),
                consume: hidden,
                caps: None,
            };
            // Caps разбираем ДО обнуления серий: решение по нажатию зависит от того, держат ли ещё
            // что-то в руках, а список рук чистят строкой выше.
            out.caps = self.caps_press_at_up(key, ev.at_ms, &mut out.consume);
            if out.caps == Some(CapsPress::Switch) {
                // Короткий тап = просьба переключить раскладку. Она уезжает во `fires`, потому что
                // в потоке хука переключаться нельзя: эмуляция системной комбинации — это SendInput
                // плюс пауза на асинхронный ответ системы, а хук обязан вернуться за миллисекунды.
                // Долгое удержание (`Hold`) сюда не попадает принципиально: раскладку человек
                // не просил, он просил регистр.
                out.fires.push(Fire {
                    kind: RuleKind::CapsLayout,
                    spec: CAPS_KEY.display(),
                    keys: vec![CAPS_KEY],
                    at_ms: ev.at_ms,
                });
            }
            // Отпустили НЕ Caps, а спрятанное нажатие Caps всё ещё в руках (человек схватил Ctrl, не
            // отпуская переключатель). Тапом по переключателю такой жест не считается, поэтому метку
            // не снимаем, а помечаем нажатие испорченным: отпускание Caps уйдёт как `Hold` и включит
            // toggle — ровно то, что сделала бы система по незакрытому нажатию.
            if key != CAPS_KEY
                && let Some(press) = self.caps_press.as_mut()
            {
                press.disqualified = true;
            }
            if hands_empty {
                // Руки пусты — серия закончилась. Из одиночных правил срабатывает то, чья группа
                // собралась целиком и не была испорчена посторонним нажатием. Двойные правила
                // живут своими взведениями, их состояние не трогаем.
                for (i, rule) in self.rules.iter().enumerate() {
                    if rule.press_count != 1 {
                        continue;
                    }
                    let ep = &mut self.episode[i];
                    // `ep.caps` на решение не влияет: переключатель не часть аккорда, и срабатывание
                    // «Ctrl+Shift, потом тап Caps» остаётся срабатыванием. Поле нужно для журнала.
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

        // Автоповтор Caps при удержании: состояние уже помечено, таймер не перезапускаем, а
        // скрытие отдаём тому же решению, что и обычное нажатие (спрятанное остаётся спрятанным).
        if key == CAPS_KEY && self.caps_press.is_some() {
            let hidden = self.held.iter().any(|h| h.key == key && h.hidden);
            return Outcome {
                fires: Vec::new(),
                consume: hidden,
                caps: None,
            };
        }
        if let Some(pos) = self.held.iter().position(|h| h.key == key) {
            // Автоповтор удерживаемой клавиши: не новое нажатие, только сохраняем consume.
            let consume = self.held[pos].hidden;
            return Outcome {
                fires: Vec::new(),
                consume,
                caps: None,
            };
        }

        self.held.push(Held {
            key,
            hidden: false,
            toggle: key == CAPS_KEY,
        });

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
            if key == CAPS_KEY {
                // Caps — переключатель, а не член аккорда: серию она не дисквалифицирует.
                ep.caps = true;
                continue;
            }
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

        // Список «что в руках» нужен только двойным правилам: одиночные решают на отпускании.
        if self.has_double {
            self.pressed.clear();
            self.pressed.extend(self.held.iter().map(|h| h.key));
        }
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
            if !rule.spec.completes(&self.pressed, key) {
                continue;
            }
            let fire = match rule.press_count {
                2 => match self.armed[i].take() {
                    Some(prev)
                        if ev.at_ms.saturating_sub(prev.at_ms) <= rule.window_ms
                            && Spec::same_keys(&prev.keys, &self.pressed) =>
                    {
                        Some(Fire {
                            kind: rule.kind,
                            spec: rule.spec.display(),
                            keys: self.pressed.clone(),
                            at_ms: ev.at_ms,
                        })
                    }
                    _ => {
                        self.armed[i] = Some(Armed {
                            at_ms: ev.at_ms,
                            keys: self.pressed.clone(),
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
        // Caps решаем ПОСЛЕ двойных правил: они могли спрятать это нажатие раньше нас, и тогда
        // прятать его второй раз нельзя — у двойного правила своё согласование нажатий.
        if self.caps_press_at_down(key, ev.at_ms, out.consume, ev.injected) {
            out.consume = true;
            if let Some(slot) = self.held.iter_mut().find(|h| h.key == key) {
                slot.hidden = true;
            }
        }
        out
    }

    /// Спрятать нажатие Caps Lock, если галочка включена и клавиша подходит на роль переключателя.
    ///
    /// «Подходит» = на момент нажатия в руках нет ничего, кроме самой Caps, нажатие не спрятало
    /// двойное правило и это не наша собственная инъекция: иначе человек набирает системную
    /// комбинацию с Caps (`Caps+←`, `Ctrl+Caps`) или мы гасим сами себя. Прострел ДО Caps помеченное
    /// нажатие не отменяет — его смотрим на «вверх», там, где решаем.
    ///
    /// Нажатие прячем именно здесь, а не на «вверх»: Windows переключает toggle по нажатию, и
    /// отданное приложениям нажатие уже ничего не отменит надёжно (см. [`CapsPress`]).
    fn caps_press_at_down(
        &mut self,
        key: PhysicalKey,
        at_ms: u64,
        hidden: bool,
        injected: bool,
    ) -> bool {
        if self.caps_hold_ms.is_none() || key != CAPS_KEY || hidden || injected {
            return false;
        }
        // На моменте «вниз» Caps уже лежит в `held`, поэтому «одна» значит «кроме неё ничего».
        // Прошу серии (не было ли прострела ДО Caps) здесь не смотрим: состояние помечаем, а
        // дисквалификацию проверяем на «вверх». Иначе тот, кто сначала печатал текст, а потом тапнул
        // Caps, получил бы молчание вместо переключения.
        let alone = self.held.iter().all(|h| h.key == CAPS_KEY);
        self.caps_press = if alone {
            Some(CapsPressState {
                down_ms: at_ms,
                disqualified: false,
            })
        } else {
            None
        };
        alone
    }

    /// Закрыть нажатие Caps Lock: решить, короткое оно или долгое, и что сказать хуку.
    ///
    /// Короткое → [`CapsPress::Switch`]: раскладку меняет рабочий поток. Долгое → [`CapsPress::Hold`]:
    /// рабочий поток включает toggle сам. Отпускание в обоих случаях прячем (`consume = true`):
    /// нажатие тоже спрятано, и несогласованное «отпустили» приложениям не нужно.
    fn caps_press_at_up(
        &mut self,
        key: PhysicalKey,
        at_ms: u64,
        consume: &mut bool,
    ) -> Option<CapsPress> {
        // Отпускание НЕ Caps решение не отдаёт: оно только портит открытое нажатие (см. ниже по
        // тексту `on_key`), а собственное «вверх» Caps ещё впереди.
        if key != CAPS_KEY {
            return None;
        }
        let press = self.caps_press.take()?;
        *consume = true;
        // Две причины включить toggle вместо переключения раскладки: удержание длиннее порога и
        // посторонняя клавиша, отпущенная поверх спрятанной Caps ([`CapsPressState::disqualified`]).
        let threshold = self.caps_hold_ms.unwrap_or(0);
        let held_other = self.held.iter().any(|h| h.key != CAPS_KEY);
        if press.disqualified || held_other || at_ms.saturating_sub(press.down_ms) >= threshold {
            return Some(CapsPress::Hold);
        }
        Some(CapsPress::Switch)
    }

    /// Забыть всё накопленное состояние нажатий: какие клавиши считаются зажатыми, вооружённые
    /// серии и незакрытые эпизоды.
    ///
    /// Нужен потоку-исполнителю: на время прохода обработчик хука отдаёт клавиши окну и не даёт нам
    /// событий, поэтому отпускание хоткея движок не видит. Без сброса половина комбинации осталась
    /// бы «зажатой», и следующее нажатие собрало бы правило из чужих событий.
    pub fn reset(&mut self) {
        self.held.clear();
        self.armed.fill(None);
        self.episode.fill(Episode::default());
        self.caps_press = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hotkey::{KeyId, NamedKey, Side};

    const CAPS: PhysicalKey = PhysicalKey {
        id: KeyId::Named(NamedKey::CapsLock),
        side: Side::Any,
    };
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

    /// Движок с включённой галочкой «Менять раскладку по Caps» и заданным порогом. Правил может не
    /// быть вовсе: переключатель по Caps живёт отдельно от комбинаций.
    fn caps(rules: Vec<Rule>, hold_ms: u64) -> Engine {
        Engine::with_caps(rules, true, Some(hold_ms))
    }

    /// Нажать Caps и отпустить через `hold_ms` миллисекунд; вернуть исход отпускания — тот самый,
    /// где движок решает «переключение» или «удержание».
    fn press_caps(engine: &mut Engine, at_ms: u64, hold_ms: u64) -> Outcome {
        let out_down = engine.on_key(down(CAPS, at_ms));
        assert!(
            out_down.consume,
            "нажатие подходящей Caps прячем сразу: Windows переворачивает toggle по нажатию, и \
             отданное назад нажатие уже не отменить надёжно"
        );
        engine.on_key(up(CAPS, at_ms + hold_ms))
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

    /// Замер горячего пути: сколько наносекунд стоит одно событие клавиатуры.
    ///
    /// Гонять отдельно — `cargo test -p switch-core --release -- --ignored --nocapture bench_on_key`.
    /// Нужен затем, чтобы правки процедуры хука (пункт 3 аудита 2026-12-06) сверять числом, а не
    /// ощущением: Windows снимает низкоуровневый хук, если процедура не вернулась за
    /// `LowLevelHooksTimeout`, и запас по времени в ней — то, что мы бережём.
    ///
    /// Нагрузочный профиль = типичный почерк: два тапа левой Ctrl подряд (двойное правило
    /// взводится и срабатывает) и замыкание `LShift+RShift` (одиночное правило на отпускании).
    #[test]
    #[ignore = "замер 400 000 итераций: гонять отдельно, в обычном наборе не нужен"]
    fn bench_on_key_hot_path() {
        use std::time::Instant;

        const N: u64 = 400_000;
        /// Событий в одном прогоне цикла: 4 на тапы Ctrl и 4 на пару Shift.
        const PER_ITER: u64 = 8;

        let rules_double = vec![
            Rule {
                kind: RuleKind::Hotkey,
                spec: Spec::parse("lshift+rshift").unwrap(),
                press_count: 1,
                window_ms: 0,
                consume: false,
            },
            Rule {
                kind: RuleKind::DoubleHotkey,
                spec: Spec::parse("lctrl").unwrap(),
                press_count: 2,
                window_ms: 350,
                consume: true,
            },
        ];

        for (name, mut e) in [
            ("только одиночное", single("lshift+rshift")),
            (
                "одиночное + двойное",
                Engine::new(rules_double.clone(), true),
            ),
        ] {
            let start = Instant::now();
            let mut fired = 0usize;
            for i in 0..N {
                let at = i * 70;
                // Одиночное правило: обе клавиши вниз, обе вверх — срабатывание на последнем
                // отпускании. Суммируем и нажатия, и отпускания: двойное решает на нажатии.
                for k in [LSHIFT, RSHIFT] {
                    fired += e.on_key(down(k, at)).fires.len();
                }
                for k in [RSHIFT, LSHIFT] {
                    fired += e.on_key(up(k, at + 12)).fires.len();
                }
                // Двойное правило: два тапа левой Ctrl подряд.
                for tap_no in 0..2u64 {
                    let t = at + 30 + tap_no * 20;
                    fired += e.on_key(down(LCTRL, t)).fires.len();
                    fired += e.on_key(up(LCTRL, t + 8)).fires.len();
                }
            }
            let per_event = start.elapsed().as_nanos() as f64 / (N * PER_ITER) as f64;
            println!(
                "{name}: {:.1} нс на событие ({} событий, срабатываний {fired})",
                per_event,
                N * PER_ITER
            );
        }
    }

    #[test]
    fn a_rule_outside_one_and_two_presses_never_arms() {
        // Пункт 5 аудита 2026-12-06: `press_count` вне {1, 2} — за границей того, что отдаёт
        // конфиг (`Config::rules()` строит только 1 и 2). Такое правило обязано вести себя как
        // отсутствующее: не взводиться, не срабатывать и не прятать нажатия. Иначе рука,
        // поправившая JSON на «три тапа», получила бы молчаливое срабатывание на втором.
        for count in [0u8, 3, 4] {
            let mut e = engine("rctrl", count, 350, true);
            for i in 0..5u64 {
                let at = i * 100;
                let out_down = e.on_key(down(RCTRL, at));
                let out_up = e.on_key(up(RCTRL, at + 5));
                assert!(
                    out_down.fires.is_empty() && out_up.fires.is_empty(),
                    "press_count = {count}: тап в {at} мс выдал срабатывание"
                );
                assert!(
                    !out_down.consume && !out_up.consume,
                    "press_count = {count}: незнакомое правило спрятало нажатие"
                );
            }
        }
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

    /// Потерянное отпускание БУКВЫ держит «руки занятыми»: серия одиночного правила не закрывается,
    /// и пока человек печатает непрерывно — с паузами короче `STALE_GAP_MS` — срабатываний нет
    /// вовсе. Сброс по простою единственный рычаг: после него та же комбинация работает.
    ///
    /// Потерянное отпускание и честное удержание без состояния ОС неразличимы (автоповтор в хуке не
    /// помечен, а модификаторы повторяться не обязаны), поэтому поведение зафиксировано тестом, а не
    /// исправлено — правка требует сверки с состоянием клавиатуры в платформенном слое
    /// (пункт 2.5 аудита 2026-12-08).
    #[test]
    fn a_lost_letter_release_blocks_the_hotkey_until_a_pause() {
        let mut e = single("lctrl+lshift");
        e.on_key(down(Q, 0));
        // Отпускание Q потеряно. Дальше — обычная комбинация без единой паузы дольше STALE_GAP_MS.
        e.on_key(down(LCTRL, 1000));
        e.on_key(down(LSHIFT, 1010));
        assert!(
            e.on_key(up(LSHIFT, 1060)).fires.is_empty(),
            "ctrl и потерянная q ещё в руках"
        );
        assert!(
            e.on_key(up(LCTRL, 1070)).fires.is_empty(),
            "серия не закрылась: руки не пусты"
        );

        // Контроль: та же комбинация без потерянной клавиши срабатывает сразу.
        let mut clean = single("lctrl+lshift");
        assert_eq!(
            press_and_release(&mut clean, 1000, &[LCTRL, LSHIFT])
                .fires
                .len(),
            1
        );

        // Простой дольше STALE_GAP_MS сбрасывает состояние, и комбинация снова работает.
        let after = 1070 + STALE_GAP_MS + 1;
        e.on_key(down(LCTRL, after));
        e.on_key(down(LSHIFT, after + 10));
        assert!(e.on_key(up(LSHIFT, after + 50)).fires.is_empty());
        let fired = e.on_key(up(LCTRL, after + 60));
        assert_eq!(
            fired.fires.len(),
            1,
            "после простоя срабатывание обязано быть"
        );
        assert_eq!(fired.fires[0].at_ms, after + 60);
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

    // ── Галочка «Менять раскладку по Caps» ────────────────────────────────────────────────

    #[test]
    fn caps_without_the_flag_changes_nothing() {
        // Старый способ собрать движок (`Engine::new`) — это выключенная галочка. Обязанство:
        // поведение ровно прежнее, ни скрытия, ни решений про раскладку.
        let mut e = Engine::new(Vec::new(), true);
        assert_eq!(e.caps_hold_ms(), None);
        let out = e.on_key(down(CAPS, 0));
        assert!(!out.consume && out.caps.is_none() && out.fires.is_empty());
        let up = e.on_key(up(CAPS, 60));
        assert!(
            !up.consume && up.caps.is_none() && up.fires.is_empty(),
            "без галочки отпускание Caps не прячем и раскладку не меняем"
        );
    }

    #[test]
    fn short_caps_press_switches_layout_and_hides_the_release() {
        let mut e = caps(Vec::new(), 400);
        let out = press_caps(&mut e, 1000, 120);
        assert_eq!(out.caps, Some(CapsPress::Switch));
        assert!(
            out.consume,
            "короткое нажатие — наш жест: приложения не должны увидеть отпускание"
        );
        assert_eq!(
            out.fires.len(),
            1,
            "просьба переключить раскладку уходит во fires отдельным видом правила"
        );
        assert_eq!(out.fires[0].kind, RuleKind::CapsLayout);
        assert_eq!(out.fires[0].keys, vec![CAPS]);
    }

    #[test]
    fn long_caps_press_asks_us_to_turn_caps_lock_on() {
        // Долгое нажатие = человек хочет регистр. Нажатие мы уже спрятали (короткое или долгое —
        // узнаём только на отпускании), значит toggle сама ОС не включила: просим рабочий поток
        // включить его синтетическим тапом. Раскладку при этом НЕ меняем.
        let mut e = caps(Vec::new(), 400);
        let out = press_caps(&mut e, 0, 900);
        assert_eq!(out.caps, Some(CapsPress::Hold));
        assert!(
            out.consume,
            "спрятанное нажатие требует спрятанного отпускания: приложение не должно увидеть \
             «отпустили» без «нажали»"
        );
        assert!(
            out.fires.is_empty(),
            "долгое нажатие — не жест переключения раскладки: во fires ничего не уходит"
        );
    }

    #[test]
    fn caps_threshold_is_exclusive_at_the_boundary() {
        // Ровно порог — уже «долго»: человек держит достаточно, чтобы хотеть регистр. На 1 мс
        // меньше — переключение. Фиксируем границу договором, а не случайностью `>=`.
        let mut e = caps(Vec::new(), 400);
        assert_eq!(press_caps(&mut e, 0, 399).caps, Some(CapsPress::Switch));
        assert_eq!(press_caps(&mut e, 1000, 400).caps, Some(CapsPress::Hold));
    }

    #[test]
    fn auto_repeat_of_caps_does_not_reopen_the_press() {
        // Удержание Caps даёт автоповторы «вниз». Они не новое нажатие: состояние не перезаписываем,
        // иначе таймер сбрасывался бы и долгое нажатие никогда не считалось долгим. Скрытие — то же,
        // что у спряманного нажатия: иначе приложения увидят повторение клавиши, которой нет.
        let mut e = caps(Vec::new(), 400);
        e.on_key(down(CAPS, 0));
        for i in 1..4 {
            let repeat = e.on_key(down(CAPS, i * 100));
            assert!(
                repeat.consume,
                "автоповтор спрятанной Caps обязан прятаться вместе с ней"
            );
        }
        let out = e.on_key(up(CAPS, 700));
        assert_eq!(
            out.caps,
            Some(CapsPress::Hold),
            "таймер идёт от первого «вниз»"
        );
    }

    /// Инвариант ветки автоповтора Caps: открытое нажатие существует, только пока сама Caps лежит в
    /// `held`. Проверен на смешанной последовательности (переключатель поверх модификатора, поверх
    /// буквы, автоповторы, отпускания) — если бы состояние рассинхронизировалось, следующий короткий
    /// тап ушёл бы в автоповтор без нового решения. Пункт 2.6 аудита 2026-12-08 опасался именно
    /// такого расхождения; замера его нет, поэтому вместо проверки «клавиша реально в руках» здесь
    /// стоит фиксация инварианта.
    #[test]
    fn an_open_caps_press_always_has_the_key_in_held() {
        let mut e = caps(Vec::new(), 400);
        let events = [
            down(CAPS, 0),
            up(CAPS, 50),
            down(LCTRL, 100),
            down(CAPS, 110),
            up(CAPS, 160),
            up(LCTRL, 200),
            down(CAPS, 300),
            down(CAPS, 330),
            down(CAPS, 360),
            up(CAPS, 400),
            down(Q, 500),
            down(CAPS, 510),
            up(CAPS, 560),
            up(Q, 600),
            down(CAPS, 700),
            up(CAPS, 750),
        ];
        for ev in events {
            e.on_key(ev);
            assert!(
                e.caps_press.is_none() || e.held.iter().any(|h| h.key == CAPS),
                "открытое нажатие Caps осталось без самой Caps в руках"
            );
        }
    }

    /// Потерянное отпускание Caps: движок не знает, что клавиша ушла, и следующий короткий тап
    /// попадает в ветку автоповтора. Порог «долгого» меряется от ПЕРВОГО нажатия, поэтому тап
    /// получает `Hold` (рабочий поток включает toggle синтетикой) вместо `Switch`.
    ///
    /// Отличить такой тап от честного удержания нечем, поэтому поведение зафиксировано, а не
    /// исправлено (пункт 2.6 аудита 2026-12-08). Граница вреда — `STALE_GAP_MS`: тап через простой
    /// дольше него приходит уже на сброшенное состояние и снова даёт `Switch`.
    #[test]
    fn a_lost_caps_release_turns_the_next_tap_into_a_hold() {
        let mut e = caps(Vec::new(), 400);
        assert!(e.on_key(down(CAPS, 0)).consume, "нажатие спрятано");
        // Отпускание потеряно: событий нет, открытое нажатие закрытым не считается.
        assert!(
            e.on_key(down(CAPS, 2000)).consume,
            "тап ушёл в автоповтор открытого нажатия"
        );
        let out = e.on_key(up(CAPS, 2050));
        assert_eq!(
            out.caps,
            Some(CapsPress::Hold),
            "порог меряется от первого нажатия"
        );
        assert!(
            out.consume,
            "отпускание прячем: своего нажатия приложения не видели"
        );

        // Контроль 1: те же два тапа с видимыми отпусканиями — оба Switch.
        let mut ok = caps(Vec::new(), 400);
        assert_eq!(press_caps(&mut ok, 0, 50).caps, Some(CapsPress::Switch));
        assert_eq!(press_caps(&mut ok, 5000, 50).caps, Some(CapsPress::Switch));

        // Контроль 2: та же потеря, но тап через простой дольше STALE_GAP_MS — состояние сброшено,
        // нажатие новое, и переключение раскладки на месте.
        let mut healed = caps(Vec::new(), 400);
        assert!(healed.on_key(down(CAPS, 0)).consume);
        assert!(healed.on_key(down(CAPS, STALE_GAP_MS + 100)).consume);
        assert_eq!(
            healed.on_key(up(CAPS, STALE_GAP_MS + 150)).caps,
            Some(CapsPress::Switch),
            "простой сбрасывает открытое нажатие Caps"
        );
    }

    #[test]
    fn caps_with_a_modifier_held_is_left_alone() {
        // Ctrl+Caps, Shift+Caps — системные или редакторские комбинации. Мы в них не лезем:
        // нажатие Caps не считается переключателем, отпускание не прячется.
        for modifier in [LCTRL, LSHIFT, LALT] {
            let mut e = caps(Vec::new(), 400);
            e.on_key(down(modifier, 0));
            e.on_key(down(CAPS, 10));
            let out = e.on_key(up(CAPS, 100));
            assert_eq!(
                out.caps, None,
                "{modifier}: Caps нажата поверх удерживаемой клавиши — помеченного нажатия нет,                  значит и решения нет"
            );
            assert!(!out.consume);
            assert!(out.fires.is_empty());
            // Отпустить модификатор тоже должно дойти приложениям.
            assert!(!e.on_key(up(modifier, 120)).consume);
        }
    }

    #[test]
    fn typed_letter_before_caps_does_not_block_the_switch() {
        // Печатаем букву, потом тапаем Caps. Переключение обязано сработать: этого человек ждёт от
        // Punto-подобного поведения. «Серия была грязной» ни при чём — дисквалификация серии нужна
        // комбинированным правилам, а Caps это переключатель, а не член аккорда.
        let mut e = caps(Vec::new(), 400);
        e.on_key(down(Q, 0));
        e.on_key(up(Q, 20));
        e.on_key(down(CAPS, 30));
        let out = e.on_key(up(CAPS, 100));
        assert_eq!(
            out.caps,
            Some(CapsPress::Switch),
            "тап после печати — переключение"
        );
        assert!(out.consume, "отпускание нашего тапа приложения не видят");
        let next = press_caps(&mut e, 1000, 100);
        assert_eq!(next.caps, Some(CapsPress::Switch));
    }

    #[test]
    fn caps_after_caps_still_switches() {
        // Два тапа подряд — два переключения, как и ожидает человек: состояние не «съедается»
        // первым нажатием навсегда.
        let mut e = caps(Vec::new(), 400);
        assert_eq!(press_caps(&mut e, 0, 80).caps, Some(CapsPress::Switch));
        assert_eq!(press_caps(&mut e, 500, 80).caps, Some(CapsPress::Switch));
        // Долгое после короткого — тоже своё решение: метка не «застревает» от первого тапа.
        let hold = press_caps(&mut e, 1000, 700);
        assert_eq!(hold.caps, Some(CapsPress::Hold));
    }

    #[test]
    fn caps_held_while_another_key_releases_is_silent() {
        // Человек держит Caps и в это время отпускает, скажем, стрелку выделения. Помеченное нажатие
        // снимаем: тапом по переключателю такой жест не считается, и собственное отпускание Caps
        // обязано пройти приложениям без нашего решения.
        let mut e = caps(Vec::new(), 400);
        e.on_key(down(LEFT, 0));
        e.on_key(down(CAPS, 10));
        e.on_key(up(LEFT, 50));
        let out = e.on_key(up(CAPS, 90));
        assert_eq!(out.caps, None, "метка снята на чужом отпускании");
        assert!(!out.consume);
        assert!(out.fires.is_empty());
    }

    #[test]
    fn caps_does_not_disqualify_a_hotkey_episode() {
        // Caps — переключатель, а не член аккорда: тап по ней ПОСЛЕ полной комбинации не должен
        // превращать «Ctrl+Shift» в «мы не трогаем». Проверяем и порядок: сначала комбо целиком,
        // потом Caps, и срабатывание обязано остаться ровно одним.
        let mut e = caps(
            vec![Rule {
                kind: RuleKind::Hotkey,
                spec: Spec::parse("lctrl+lshift").unwrap(),
                press_count: 1,
                window_ms: 0,
                consume: false,
            }],
            400,
        );
        e.on_key(down(LCTRL, 0));
        e.on_key(down(LSHIFT, 10));
        let released = e.on_key(up(LSHIFT, 20));
        assert!(released.fires.is_empty(), "ctrl ещё в руках — рано");
        let after_caps = e.on_key(up(LCTRL, 30));
        assert_eq!(
            after_caps.fires.len(),
            1,
            "комбинация замкнута отпусканием ctrl"
        );
        // Тап по Caps после закрытой серии — отдельное событие, переключение.
        let tap = press_caps(&mut e, 100, 60);
        assert_eq!(tap.caps, Some(CapsPress::Switch));
        assert!(
            tap.fires.iter().all(|f| f.kind == RuleKind::CapsLayout) || tap.fires.is_empty(),
            "второго срабатывания хоткея Caps не даёт: {:?}",
            tap.fires.iter().map(|f| f.kind).collect::<Vec<_>>()
        );
    }

    #[test]
    fn hotkey_still_fires_when_caps_is_tapped_mid_chord() {
        // Ctrl+Caps+Shift: Caps не портит серию, и на отпускании всех трёх клавиш хоткей обязан
        // сработать (переключатель не считается посторонней клавишей).
        let mut e = caps(
            vec![Rule {
                kind: RuleKind::Hotkey,
                spec: Spec::parse("lctrl+lshift").unwrap(),
                press_count: 1,
                window_ms: 0,
                consume: false,
            }],
            400,
        );
        e.on_key(down(LCTRL, 0));
        e.on_key(down(CAPS, 10));
        let up_caps = e.on_key(up(CAPS, 60));
        assert_eq!(
            up_caps.caps, None,
            "Caps нажата поверх ctrl — помеченного нажатия нет, решения тоже нет"
        );
        assert!(!up_caps.consume);
        e.on_key(down(LSHIFT, 70));
        e.on_key(up(LSHIFT, 80));
        let fired = e.on_key(up(LCTRL, 90));
        assert_eq!(
            fired.fires.len(),
            1,
            "хоткей замкнулся, Caps ему не помешала"
        );
    }

    #[test]
    fn caps_hidden_by_a_double_rule_is_not_our_press() {
        // Двойное правило по той же клавише спрятало нажатие раньше нас → Caps-логика в него не
        // лезет: ни метки, ни решения, ни просьбы включить toggle. Отпускание прячет само правило.
        // Ситуация редкая (о ней предупреждает Config::validate), но именно она портит модификаторы.
        let mut e = caps(
            vec![Rule {
                kind: RuleKind::DoubleHotkey,
                spec: Spec::parse("caps").unwrap(),
                press_count: 2,
                window_ms: 350,
                consume: true,
            }],
            400,
        );
        // Первый тап взводит, второй — срабатывает и прячется вместе с отпусканием.
        e.on_key(down(CAPS, 0));
        e.on_key(up(CAPS, 50));
        let armed = e.on_key(down(CAPS, 100));
        assert_eq!(armed.fires.len(), 1);
        assert!(armed.consume, "второе нажатие двойного правила спрятано");
        let up = e.on_key(up(CAPS, 150));
        assert_eq!(
            up.caps, None,
            "нажатие спрятало не мы — нашего решения по Caps быть не может"
        );
        assert!(up.consume, "скрытое нажатие требует скрытого отпускания");
        assert_eq!(
            up.fires.len(),
            0,
            "переключение раскладки двойное правило по Caps не запрашивает"
        );
    }

    #[test]
    fn paused_engine_leaves_caps_alone() {
        // Пауза из трея снимает и Caps-переключатель: программа должна вести себя так, будто её нет.
        let mut e = caps(Vec::new(), 400);
        e.set_enabled(false);
        e.on_key(down(CAPS, 0));
        let out = e.on_key(up(CAPS, 100));
        assert!(out.caps.is_none(), "на паузе решений про Caps нет");
        assert!(!out.consume);
        // Нажатие, начатое на паузе, после включения не вспоминается.
        e.set_enabled(true);
        assert_eq!(press_caps(&mut e, 1000, 100).caps, Some(CapsPress::Switch));
    }

    #[test]
    fn stale_gap_drops_an_open_caps_press() {
        // Caps нажали, потом провал больше STALE_GAP_MS (UAC-экран, куда хук не пускают):
        // «залипшую» серию забываем, и пришедшее позже отпускание не должно ни прятаться, ни
        // переключать раскладку.
        let mut e = caps(Vec::new(), 400);
        e.on_key(down(CAPS, 0));
        let out = e.on_key(up(CAPS, STALE_GAP_MS + 500));
        assert!(
            out.caps.is_none(),
            "сброс по простою не выдаёт решение про Caps"
        );
        assert!(!out.consume);
    }

    #[test]
    fn caps_held_while_another_key_releases_latches_instead_of_switching() {
        // Новая схема: нажатие Caps мы уже спрятали, поэтому «испорченный» тап не может остаться без
        // последствий — ОС toggle не включала. Отпускаем стрелку поверх Caps, затем Caps: получаем
        // просьбу включить Caps Lock сами и по-прежнему спрятанное отпускание.
        let mut e = caps(Vec::new(), 400);
        e.on_key(down(CAPS, 0));
        e.on_key(down(LEFT, 20));
        e.on_key(up(LEFT, 50));
        let out = e.on_key(up(CAPS, 90));
        assert_eq!(
            out.caps,
            Some(CapsPress::Hold),
            "тапом для раскладки жест стал не считается, но Caps человек нажимал"
        );
        assert!(out.consume, "нажатие спрятано — прячем и отпускание");
        assert!(out.fires.is_empty(), "раскладку не меняем");
    }

    #[test]
    fn injected_caps_never_becomes_a_candidate_press() {
        // Собственный тап по Caps (включение toggle при долгом нажатии, переключение при
        // Toggle\Hotkey = 4) проходит через наш же хук. При ignore_injected = false движок его
        // видит — и не имеет права прятать: иначе гасил бы сам себя, а раскладка менялась бы
        // дважды.
        let mut e = Engine::with_caps(Vec::new(), false, Some(400));
        let down = KeyEvent {
            key: CAPS,
            down: true,
            injected: true,
            at_ms: 0,
        };
        let out = e.on_key(down);
        assert!(!out.consume, "синтетическое нажатие не прячем");
        let up = e.on_key(KeyEvent {
            key: CAPS,
            down: false,
            injected: true,
            at_ms: 100,
        });
        assert!(
            up.caps.is_none() && !up.consume && up.fires.is_empty(),
            "синтетический Caps не открывает и не закрывает нажатие"
        );
    }

    #[test]
    fn caps_and_hotkey_rules_coexist() {
        // Основной хоткей продолжает работать при включённой галочке, и наоборот: переключение по
        // Caps не дисквалифицирует серию и не мешает комбо.
        let mut e = caps(
            vec![Rule {
                kind: RuleKind::Hotkey,
                spec: Spec::parse("lctrl+lshift").unwrap(),
                press_count: 1,
                window_ms: 0,
                consume: false,
            }],
            400,
        );
        let switch = press_caps(&mut e, 0, 90);
        assert_eq!(switch.caps, Some(CapsPress::Switch));
        assert!(switch.consume, "короткое нажатие прячет отпускание");
        assert_eq!(
            switch.fires.len(),
            1,
            "тап по Caps — только переключение раскладки, хоткей тут ни при чём"
        );
        assert_eq!(switch.fires[0].kind, RuleKind::CapsLayout);
        let fired = press_and_release(&mut e, 1000, &[LCTRL, LSHIFT]);
        assert_eq!(
            fired.fires.len(),
            1,
            "хоткей после Caps работает как обычно"
        );
        assert_eq!(fired.fires[0].kind, RuleKind::Hotkey);
        assert_eq!(
            fired.caps, None,
            "обычная комбинация про Caps ничего не сообщает"
        );
        // И в обратную сторону: долгое нажатие Caps не мешает комбо ниже.
        let hold = press_caps(&mut e, 2000, 900);
        assert_eq!(hold.caps, Some(CapsPress::Hold));
        assert!(
            hold.fires.is_empty(),
            "удержание Caps не должно будить ни хоткей, ни переключение"
        );
        let again = press_and_release(&mut e, 3000, &[LCTRL, LSHIFT]);
        assert_eq!(again.fires.len(), 1);
    }
}
