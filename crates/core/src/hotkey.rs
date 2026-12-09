//! Платформо-независимое описание клавиш и синтаксис комбинаций из конфига.

use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Side {
    Left,
    Right,
    Any,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum NamedKey {
    Space,
    Enter,
    Tab,
    Escape,
    Backspace,
    Delete,
    Insert,
    Home,
    End,
    PageUp,
    PageDown,
    Up,
    Down,
    Left,
    Right,
    Minus,
    Equals,
    LeftBracket,
    RightBracket,
    Backslash,
    Semicolon,
    Quote,
    Comma,
    Period,
    Slash,
    Grave,
    CapsLock,
    PrintScreen,
    Menu,
    NumpadEnter,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum KeyId {
    Ctrl,
    Shift,
    Alt,
    Win,
    Char(char),
    Digit(u8),
    Function(u8),
    Numpad(u8),
    Named(NamedKey),
}

impl KeyId {
    pub fn is_modifier(self) -> bool {
        matches!(self, Self::Ctrl | Self::Shift | Self::Alt | Self::Win)
    }

    pub fn name(self) -> String {
        match self {
            Self::Ctrl => "Ctrl".into(),
            Self::Shift => "Shift".into(),
            Self::Alt => "Alt".into(),
            Self::Win => "Win".into(),
            Self::Char(c) => c.to_uppercase().to_string(),
            Self::Digit(d) => d.to_string(),
            Self::Function(f) => format!("F{f}"),
            Self::Numpad(n) => format!("Num{n}"),
            Self::Named(n) => n.name().to_string(),
        }
    }

    fn parse(raw: &str) -> Option<Self> {
        let s = raw.trim().to_lowercase();
        if s.is_empty() {
            return None;
        }
        let chars: Vec<char> = s.chars().collect();
        if chars.len() == 1 {
            let c = chars[0];
            if c.is_ascii_alphabetic() {
                return Some(Self::Char(c.to_ascii_uppercase()));
            }
            if c.is_ascii_digit() {
                return Some(Self::Digit(c.to_digit(10)? as u8));
            }
        }
        if let Some(rest) = s.strip_prefix('f')
            && let Ok(n) = rest.parse::<u8>()
            && (1..=24).contains(&n)
        {
            return Some(Self::Function(n));
        }
        if let Some(rest) = s.strip_prefix("num")
            && let Ok(n) = rest.parse::<u8>()
            && n < 10
        {
            return Some(Self::Numpad(n));
        }
        match s.as_str() {
            "ctrl" | "control" => Some(Self::Ctrl),
            "shift" => Some(Self::Shift),
            "alt" | "option" => Some(Self::Alt),
            "win" | "windows" | "super" | "meta" | "cmd" => Some(Self::Win),
            _ => Self::parse_named(&s).map(Self::Named),
        }
    }

    fn parse_named(s: &str) -> Option<NamedKey> {
        Some(match s {
            "space" | "spacebar" => NamedKey::Space,
            "enter" | "return" => NamedKey::Enter,
            "tab" => NamedKey::Tab,
            "esc" | "escape" => NamedKey::Escape,
            "backspace" | "bs" => NamedKey::Backspace,
            "del" | "delete" => NamedKey::Delete,
            "ins" | "insert" => NamedKey::Insert,
            "home" => NamedKey::Home,
            "end" => NamedKey::End,
            "pgup" | "pageup" => NamedKey::PageUp,
            "pgdn" | "pagedn" | "pagedown" => NamedKey::PageDown,
            "up" => NamedKey::Up,
            "down" => NamedKey::Down,
            "left" => NamedKey::Left,
            "right" => NamedKey::Right,
            "minus" | "-" => NamedKey::Minus,
            "equals" | "=" => NamedKey::Equals,
            "[" | "leftbracket" | "bracketleft" => NamedKey::LeftBracket,
            "]" | "rightbracket" | "bracketright" => NamedKey::RightBracket,
            "\\" | "backslash" => NamedKey::Backslash,
            ";" | "semicolon" => NamedKey::Semicolon,
            "'" | "quote" | "apostrophe" => NamedKey::Quote,
            "," | "comma" => NamedKey::Comma,
            "." | "period" | "dot" => NamedKey::Period,
            "/" | "slash" => NamedKey::Slash,
            "`" | "grave" | "backtick" => NamedKey::Grave,
            "capslock" | "caps" => NamedKey::CapsLock,
            "printscreen" | "prtsc" | "prntscrn" => NamedKey::PrintScreen,
            "apps" | "menu" => NamedKey::Menu,
            "numenter" | "kpenter" => NamedKey::NumpadEnter,
            _ => return None,
        })
    }
}

impl NamedKey {
    pub fn name(self) -> &'static str {
        match self {
            Self::Space => "Space",
            Self::Enter => "Enter",
            Self::Tab => "Tab",
            Self::Escape => "Esc",
            Self::Backspace => "Backspace",
            Self::Delete => "Del",
            Self::Insert => "Ins",
            Self::Home => "Home",
            Self::End => "End",
            Self::PageUp => "PgUp",
            Self::PageDown => "PgDn",
            Self::Up => "Up",
            Self::Down => "Down",
            Self::Left => "Left",
            Self::Right => "Right",
            Self::Minus => "-",
            Self::Equals => "=",
            Self::LeftBracket => "[",
            Self::RightBracket => "]",
            Self::Backslash => "\\",
            Self::Semicolon => ";",
            Self::Quote => "'",
            Self::Comma => ",",
            Self::Period => ".",
            Self::Slash => "/",
            Self::Grave => "`",
            Self::CapsLock => "CapsLock",
            Self::PrintScreen => "PrtSc",
            Self::Menu => "Apps",
            Self::NumpadEnter => "NumEnter",
        }
    }
}

/// Физическая клавиша: левый Ctrl и правый Ctrl — разные значения.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PhysicalKey {
    pub id: KeyId,
    pub side: Side,
}

impl PhysicalKey {
    pub fn new(id: KeyId, side: Side) -> Self {
        Self { id, side }
    }

    pub fn display(self) -> String {
        let side = match self.side {
            Side::Left => "L",
            Side::Right => "R",
            Side::Any => "",
        };
        format!("{side}{}", self.id.name())
    }
}

impl fmt::Display for PhysicalKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.display())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Token {
    pub id: KeyId,
    pub side: Side,
}

impl Token {
    pub fn matches(self, key: PhysicalKey) -> bool {
        self.id == key.id && (self.side == Side::Any || self.side == key.side)
    }

    /// Могут ли два токена закрыться ОДНОЙ физической клавишей.
    ///
    /// `ctrl` и `lctrl` — да: бессторонний `ctrl` принимает левый Ctrl, поэтому правило
    /// `ctrl+lctrl` срабатывало бы от одного нажатия (пункт 2.8 аудита 2026-12-06). `lctrl` и
    /// `rctrl` — нет: это две разные клавиши, и `LShift+RShift` как раз такое правило, причём
    /// значение по умолчанию. Поэтому сравниваем не `id` и не токен целиком, а пересечение множеств
    /// физических клавиш.
    pub fn overlaps(self, other: Self) -> bool {
        self.id == other.id
            && (self.side == Side::Any || other.side == Side::Any || self.side == other.side)
    }

    pub fn display(self) -> String {
        PhysicalKey {
            id: self.id,
            side: self.side,
        }
        .display()
    }
}

#[derive(Debug, thiserror::Error)]
pub enum SpecError {
    #[error("пустая комбинация")]
    Empty,
    #[error("слишком длинная комбинация: {0} клавиш, максимум {MAX_TOKENS}")]
    TooLong(usize),
    #[error(
        "неизвестная клавиша {name:?} — поддерживаются a-z, 0-9, f1-f24, num0-num9, ctrl, shift, alt, win \
         (lctrl/rshift), space, enter, numenter, tab, esc, backspace, delete, insert, home, end, pgup, pgdn, \
         up, down, left, right, minus, equals, [, ], \\, ;, ', comma, period, slash, grave, capslock, printscreen, apps"
    )]
    Unknown { name: String },
    #[error("префикс стороны (l/r) применим только к Ctrl/Shift/Alt/Win, а не к {0:?}")]
    SideOnNonModifier(String),
    #[error("клавиша {0:?} указана в комбинации дважды")]
    Duplicate(String),
    #[error(
        "клавиши {a:?} и {b:?} пересекаются: одна физическая клавиша закрывает обе — оставьте \
             одну сторону, а вторую возьмите другую (например, l{short}+r{short})"
    )]
    Overlap { a: String, b: String, short: String },
}

pub const MAX_TOKENS: usize = 4;

/// Добавить клавишу в собираемую комбинацию и проверить, что она не дублирует уже принятую.
///
/// Проверка одна на оба источника (`parse` из текста конфига и `from_web_codes` из событий
/// страницы): иначе правила разбора разъехались бы, и окно записи приняло бы то, что конфиг
/// отвергает. `raw` — как клавишу назвал человек (или какой `code` пришло из браузера), чтобы в
/// ошибке было то же слово, что он и вводил.
fn add_token(tokens: &mut Vec<Token>, token: Token, raw: &str) -> Result<(), SpecError> {
    if let Some(prev) = tokens.iter().find(|t| t.overlaps(token)) {
        if prev == &token {
            return Err(SpecError::Duplicate(raw.to_string()));
        }
        return Err(SpecError::Overlap {
            a: prev.display(),
            b: raw.to_string(),
            short: token_short_name(token),
        });
    }
    tokens.push(token);
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Spec {
    pub tokens: Vec<Token>,
    pub raw: String,
}

impl Spec {
    /// `Ctrl+Shift`, `lctrl+shift`, `rshift`, `lctrl+lalt+q` — регистр не важен.
    pub fn parse(raw: &str) -> Result<Self, SpecError> {
        let mut tokens = Vec::new();
        for part in raw.split('+').map(str::trim).filter(|p| !p.is_empty()) {
            if tokens.len() >= MAX_TOKENS {
                // Считать нужно клавиши, а не сегменты `split('+')`: пустые (`a++b`, хвостовой `+`)
                // в клавиши не превращаются, и человек должен увидеть своё число нажатых.
                return Err(SpecError::TooLong(
                    raw.split('+').filter(|p| !p.trim().is_empty()).count(),
                ));
            }
            let token = parse_token(part).map_err(|e| match e {
                TokenError::Unknown => SpecError::Unknown {
                    name: part.to_string(),
                },
                TokenError::SideOnNonModifier => SpecError::SideOnNonModifier(part.to_string()),
            })?;
            add_token(&mut tokens, token, part)?;
        }
        if tokens.is_empty() {
            return Err(SpecError::Empty);
        }
        Ok(Self {
            tokens,
            raw: raw.to_string(),
        })
    }

    /// Комбинация из событий вебвью: набор `KeyboardEvent.code` в порядке нажатия.
    ///
    /// Окно настройки получает нажатия стандартным событием страницы, а не нативным хуком, и этому
    /// событию нужен наш токен. Берём именно `code`, а не `key`: `code` описывает ФИЗИЧЕСКУЮ клавишу
    /// и не зависит от раскладки («ShiftLeft» остаётся «ShiftLeft» и в русской, и в английской),
    /// тогда как `key` зависит и от раскладки, и от Caps Lock.
    ///
    /// Ошибки те же, что у [`Spec::parse`], включая длину: человек в окне видит привычное сообщение,
    /// а не новый текст про браузер.
    pub fn from_web_codes(codes: &[String]) -> Result<Self, SpecError> {
        let mut tokens = Vec::new();
        for code in codes {
            if tokens.len() >= MAX_TOKENS {
                return Err(SpecError::TooLong(codes.len()));
            }
            let Some(token) = web_code(code) else {
                return Err(SpecError::Unknown { name: code.clone() });
            };
            add_token(&mut tokens, token, code)?;
        }
        if tokens.is_empty() {
            return Err(SpecError::Empty);
        }
        Ok(Self {
            tokens,
            raw: codes.join("+"),
        })
    }

    /// Срабатывание: `completing` замкнула комбинацию (остальные клавиши уже удержаны),
    /// и ни один лишний модификатор не прижат. Порядок нажатий не важен.
    ///
    /// `held` — набор клавиш, а не список нажатий: одна клавиша дважды не удерживается (движок
    /// обрабатывает автоповтор до добавления в «руки»), поэтому «список без замыкающей» — это
    /// фильтр по срезу, а не копия с `remove` (пункт 3 аудита 2026-12-06: функция стоит в
    /// процедуре хука и аллокация на каждое нажатие в ней лишняя).
    pub fn completes(&self, held: &[PhysicalKey], completing: PhysicalKey) -> bool {
        let Some(closing) = self.tokens.iter().position(|t| t.matches(completing)) else {
            return false;
        };
        if held.iter().any(|h| h.id.is_modifier() && !self.accepts(*h)) {
            return false;
        }
        self.tokens
            .iter()
            .enumerate()
            .all(|(i, t)| i == closing || held.iter().any(|h| *h != completing && t.matches(*h)))
    }

    pub fn accepts(&self, key: PhysicalKey) -> bool {
        self.tokens.iter().any(|t| t.matches(key))
    }

    /// Одна и та же физическая раскладка клавиш в два момента времени.
    pub fn same_keys(a: &[PhysicalKey], b: &[PhysicalKey]) -> bool {
        a.len() == b.len() && a.iter().all(|k| b.contains(k))
    }

    /// Человекочитаемая форма для лога и конфига. Поле `raw` (то, что было написано в файле)
    /// при этом не меняется: иначе сравнение двух правил ломалось бы из-за регистра.
    pub fn display(&self) -> String {
        let mut out = String::new();
        for (i, t) in self.tokens.iter().enumerate() {
            if i > 0 {
                out.push('+');
            }
            out.push_str(&t.display());
        }
        out
    }
}

impl fmt::Display for Spec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.display())
    }
}

enum TokenError {
    Unknown,
    SideOnNonModifier,
}

/// Один `KeyboardEvent.code` → наш токен, или `None`, если клавишу не умеем называть.
///
/// Имена берутся из перечисления W3C UI Events: его отдаёт любой Chromium, а значит и WebView2, на
/// любой раскладке. Модификаторы разбираются полным совпадением (у них есть сторона), буквы, цифры,
/// `F…` и `Numpad…` — по шаблону имени, остальное списком. Стрелки («ArrowLeft») и «PageUp» — это
/// имена клавиш, а не сторона, поэтому их сопоставляем целиком: иначе «ArrowLeft» стало бы «стрелкой
/// влево со стороной Left», чего в конфиге нет.
/// Имя клавиши в том виде, в каком его пишут в конфиге (строчные, без стороны): нужен, чтобы
/// подсказка в ошибке про пересечение была копируемой — «lctrl+rctrl», а не «LCtrl+RCtrl».
fn token_short_name(token: Token) -> String {
    token.id.name().to_lowercase()
}

pub fn web_code(code: &str) -> Option<Token> {
    let side = |id: KeyId, side: Side| Token { id, side };
    let plain = |id: KeyId| Token {
        id,
        side: Side::Any,
    };

    match code {
        "ControlLeft" => return Some(side(KeyId::Ctrl, Side::Left)),
        "ControlRight" => return Some(side(KeyId::Ctrl, Side::Right)),
        "ShiftLeft" => return Some(side(KeyId::Shift, Side::Left)),
        "ShiftRight" => return Some(side(KeyId::Shift, Side::Right)),
        "AltLeft" => return Some(side(KeyId::Alt, Side::Left)),
        "AltRight" => return Some(side(KeyId::Alt, Side::Right)),
        // «Meta…» — как в современном стандарте, «OS…» — старое имя того же ключа Windows.
        "MetaLeft" | "OSLeft" => return Some(side(KeyId::Win, Side::Left)),
        "MetaRight" | "OSRight" => return Some(side(KeyId::Win, Side::Right)),
        _ => {}
    }

    if let Some(letter) = code.strip_prefix("Key")
        && letter.len() == 1
        && letter.as_bytes()[0].is_ascii_alphabetic()
    {
        return Some(plain(KeyId::Char(
            letter.as_bytes()[0].to_ascii_uppercase() as char,
        )));
    }
    if let Some(rest) = code.strip_prefix("Digit")
        && let Ok(digit) = rest.parse::<u8>()
        && digit < 10
    {
        return Some(plain(KeyId::Digit(digit)));
    }
    // «Numpad5» — цифра, «NumpadEnter» — именованная клавиша: ветка ниже поймает её после отказа
    // разбора числа, поэтому порядок «сначала цифры, потом список» здесь правильный.
    if let Some(rest) = code.strip_prefix("Numpad")
        && let Ok(digit) = rest.parse::<u8>()
        && digit < 10
    {
        return Some(plain(KeyId::Numpad(digit)));
    }
    if let Some(rest) = code.strip_prefix("F")
        && let Ok(n) = rest.parse::<u8>()
        && (1..=24).contains(&n)
    {
        return Some(plain(KeyId::Function(n)));
    }

    Some(plain(KeyId::Named(match code {
        "Space" => NamedKey::Space,
        "Enter" => NamedKey::Enter,
        "NumpadEnter" => NamedKey::NumpadEnter,
        "Tab" => NamedKey::Tab,
        "Escape" => NamedKey::Escape,
        "Backspace" => NamedKey::Backspace,
        "Delete" => NamedKey::Delete,
        "Insert" => NamedKey::Insert,
        "Home" => NamedKey::Home,
        "End" => NamedKey::End,
        "PageUp" => NamedKey::PageUp,
        "PageDown" => NamedKey::PageDown,
        "ArrowUp" => NamedKey::Up,
        "ArrowDown" => NamedKey::Down,
        "ArrowLeft" => NamedKey::Left,
        "ArrowRight" => NamedKey::Right,
        "Minus" => NamedKey::Minus,
        "Equal" => NamedKey::Equals,
        "BracketLeft" => NamedKey::LeftBracket,
        "BracketRight" => NamedKey::RightBracket,
        "Backslash" => NamedKey::Backslash,
        "Semicolon" => NamedKey::Semicolon,
        "Quote" => NamedKey::Quote,
        "Comma" => NamedKey::Comma,
        "Period" => NamedKey::Period,
        "Slash" => NamedKey::Slash,
        "Backquote" => NamedKey::Grave,
        "CapsLock" => NamedKey::CapsLock,
        "PrintScreen" => NamedKey::PrintScreen,
        "ContextMenu" => NamedKey::Menu,
        _ => return None,
    })))
}

fn parse_token(part: &str) -> Result<Token, TokenError> {
    let lower = part.to_lowercase();
    let side = match lower.as_bytes().first() {
        Some(b'l') => Side::Left,
        Some(b'r') => Side::Right,
        _ => Side::Any,
    };
    // "l"/"r" сами по себе — это клавиши L и R, префикс стороны только для многосимвольных имён.
    if side != Side::Any && lower.len() > 1 && !matches!(lower.as_str(), "left" | "right") {
        let rest = &lower[1..];
        if let Some(id) = KeyId::parse(rest) {
            return if id.is_modifier() {
                Ok(Token { id, side })
            } else {
                Err(TokenError::SideOnNonModifier)
            };
        }
    }
    KeyId::parse(&lower)
        .map(|id| Token {
            id,
            side: Side::Any,
        })
        .ok_or(TokenError::Unknown)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(spec: &str) -> Vec<(KeyId, Side)> {
        Spec::parse(spec)
            .unwrap()
            .tokens
            .iter()
            .map(|t| (t.id, t.side))
            .collect()
    }

    #[test]
    fn parses_plain_and_named_keys() {
        assert_eq!(
            ids("ctrl+shift"),
            vec![(KeyId::Ctrl, Side::Any), (KeyId::Shift, Side::Any)]
        );
        assert_eq!(ids("SHIFT"), vec![(KeyId::Shift, Side::Any)]);
        assert_eq!(
            ids("lctrl+rshift"),
            vec![(KeyId::Ctrl, Side::Left), (KeyId::Shift, Side::Right)]
        );
        assert_eq!(
            ids("lctrl+lalt+q"),
            vec![
                (KeyId::Ctrl, Side::Left),
                (KeyId::Alt, Side::Left),
                (KeyId::Char('Q'), Side::Any)
            ]
        );
        assert_eq!(ids("r"), vec![(KeyId::Char('R'), Side::Any)]);
        assert_eq!(ids("left"), vec![(KeyId::Named(NamedKey::Left), Side::Any)]);
        assert_eq!(
            ids("win+f12"),
            vec![(KeyId::Win, Side::Any), (KeyId::Function(12), Side::Any)]
        );
    }

    #[test]
    fn rejects_bad_specs() {
        assert!(matches!(Spec::parse(""), Err(SpecError::Empty)));
        assert!(matches!(
            Spec::parse("ctrl+shit"),
            Err(SpecError::Unknown { .. })
        ));
        assert!(matches!(
            Spec::parse("lq"),
            Err(SpecError::SideOnNonModifier(_))
        ));
        assert!(matches!(
            Spec::parse("lspace"),
            Err(SpecError::SideOnNonModifier(_))
        ));
        assert!(matches!(
            Spec::parse("ctrl+ctrl"),
            Err(SpecError::Duplicate(_))
        ));
        // Пункт 2.8 аудита 2026-12-06: `ctrl+lctrl` был валиден, хотя обе позиции закрывает ОДНА
        // клавиша. Такое правило срабатывало на левый Ctrl, а человек ждал нажатия двух.
        for spec in ["ctrl+lctrl", "lctrl+ctrl", "shift+rshift"] {
            assert!(
                matches!(Spec::parse(spec), Err(SpecError::Overlap { .. })),
                "{spec} должна отвергаться как пересечение",
            );
        }
        // Повтор того же токена остаётся отдельной ошибкой: подсказка про «две стороны» тут лишняя.
        assert!(matches!(
            Spec::parse("alt+alt"),
            Err(SpecError::Duplicate(_))
        ));
        assert!(matches!(
            Spec::parse("a+b+c+d+e"),
            Err(SpecError::TooLong(_))
        ));
    }

    #[test]
    fn too_long_counts_keys_not_empty_segments() {
        // Пункт 4 раздела 3 аудита 2026-12-08: в сообщение уходило число сегментов `split('+')`,
        // а не клавиш, поэтому «a+b+c+d+e+» отвечало «6 клавиш» при пяти набранных.
        for (raw, keys) in [
            ("a+b+c+d+e", 5),
            ("a+b+c+d+e+", 5),
            ("a++b+c+d+e", 5),
            ("a + b + c + d + e", 5),
        ] {
            match Spec::parse(raw) {
                Err(SpecError::TooLong(got)) => assert_eq!(got, keys, "для {raw:?}"),
                other => panic!("{raw:?} должна быть слишком длинной: {other:?}"),
            }
        }
        // Пустой сегмент клавишей не считается: четыре клавиши и хвостовой `+` — нормальная строка.
        let spec = Spec::parse("ctrl+shift+a+").expect("пустой сегмент не клавиша");
        assert_eq!(spec.display(), "Ctrl+Shift+A");
    }

    #[test]
    fn different_sides_of_the_same_key_stay_a_valid_pair() {
        // Обратная сторона той же правки: `LShift+RShift` — значение по умолчанию и реальная пара из
        // двух клавиш. Сверять надо пересечение физических клавиш, а не имя или `id` токена, иначе
        // исправление 2.8 сломало бы собственный конфиг программы.
        for spec in ["lshift+rshift", "lctrl+rctrl", "ctrl+shift", "lctrl+rshift"] {
            assert!(Spec::parse(spec).is_ok(), "{spec} должна собираться");
        }
        // Текст подсказки — его человек читает в окне и в `--set-hotkey`.
        let err = Spec::parse("ctrl+lctrl").unwrap_err().to_string();
        assert!(err.contains("lctrl+rctrl"), "{err}");
    }

    #[test]
    fn round_trips_display() {
        assert_eq!(Spec::parse("lctrl+shift").unwrap().display(), "LCtrl+Shift");
        assert_eq!(Spec::parse("rshift").unwrap().display(), "RShift");
    }

    #[test]
    fn accepts_follows_tokens_not_order() {
        let combo = Spec::parse("ctrl+shift").unwrap();
        let rctrl = PhysicalKey {
            id: KeyId::Ctrl,
            side: Side::Right,
        };
        let lshift = PhysicalKey {
            id: KeyId::Shift,
            side: Side::Left,
        };
        let q = PhysicalKey {
            id: KeyId::Char('Q'),
            side: Side::Any,
        };
        assert!(combo.accepts(rctrl) && combo.accepts(lshift));
        assert!(!combo.accepts(q), "клавиша вне комбинации не принимается");

        // Явная сторона сужает правило: под `LCtrl` правое нажатие уже не подходит.
        let left = Spec::parse("lctrl").unwrap();
        assert!(left.accepts(PhysicalKey {
            id: KeyId::Ctrl,
            side: Side::Left,
        }));
        assert!(!left.accepts(rctrl));
    }

    #[test]
    fn every_displayed_name_parses_back() {
        // Консольная запись хоткея сохраняет ровно то, что показывает `display()`, поэтому
        // каждое имя обязано разбираться обратно и давать то же самое. Иначе после перезапуска
        // записанная комбинация стала бы другой клавишей.
        let names = [
            "Ctrl",
            "Shift",
            "Alt",
            "Win",
            "A",
            "Z",
            "5",
            "F1",
            "F13",
            "F24",
            "Num5",
            "Space",
            "Enter",
            "NumEnter",
            "Tab",
            "Esc",
            "Backspace",
            "Del",
            "Ins",
            "Home",
            "End",
            "PgUp",
            "PgDn",
            "Up",
            "Down",
            "Left",
            "Right",
            "-",
            "=",
            "[",
            "]",
            "\\",
            ";",
            "'",
            ",",
            ".",
            "/",
            "`",
            "CapsLock",
            "PrtSc",
            "Apps",
        ];
        for name in names {
            let spec = Spec::parse(name).unwrap_or_else(|e| panic!("{name}: {e}"));
            assert_eq!(
                spec.display(),
                name,
                "{name}: потеряли имя при обратном разборе"
            );
            assert_eq!(
                Spec::parse(&spec.display()).unwrap(),
                spec,
                "{name}: дубликат не совпал"
            );
        }
        // Комбинация из нескольких клавиш тоже обязана проходить по кругу. Сравнение — по
        // клавишам: `display()` переписывает `raw` на канонический вид, а он в `PartialEq` входит.
        let combo = Spec::parse("lctrl+rshift+f13").unwrap();
        let again = Spec::parse(&combo.display()).unwrap();
        assert_eq!(again.tokens, combo.tokens);
        assert_eq!(again.display(), combo.display());
    }

    #[test]
    fn completion_requires_every_key_and_no_extra_modifier() {
        let spec = Spec::parse("lctrl+shift").unwrap();
        let lctrl = PhysicalKey {
            id: KeyId::Ctrl,
            side: Side::Left,
        };
        let lshift = PhysicalKey {
            id: KeyId::Shift,
            side: Side::Left,
        };
        let rshift = PhysicalKey {
            id: KeyId::Shift,
            side: Side::Right,
        };
        let lalt = PhysicalKey {
            id: KeyId::Alt,
            side: Side::Left,
        };
        let q = PhysicalKey {
            id: KeyId::Char('Q'),
            side: Side::Any,
        };

        assert!(spec.completes(&[lctrl, lshift], lshift));
        assert!(
            spec.completes(&[lctrl, rshift], lshift),
            "shift без префикса принимает любую сторону"
        );
        assert!(
            spec.completes(&[lctrl, lshift], lctrl),
            "замыкает любая клавиша, если остальные удержаны"
        );
        assert!(
            !spec.completes(&[lctrl, lshift], q),
            "клавиша вне комбинации ничего не замыкает"
        );
        assert!(!spec.completes(&[lshift], lshift), "ctrl не удержан");
        assert!(
            !spec.completes(&[lctrl, lalt, lshift], lshift),
            "лишний модификатор блокирует"
        );
    }

    #[test]
    fn side_specific_rule_ignores_other_side() {
        let spec = Spec::parse("lctrl").unwrap();
        let rctrl = PhysicalKey {
            id: KeyId::Ctrl,
            side: Side::Right,
        };
        assert!(
            !spec.completes(&[rctrl], rctrl),
            "правый ctrl — не левый ctrl"
        );
    }

    #[test]
    fn web_codes_keep_the_side_of_modifiers() {
        // Главный смысл записи из окна: «LShift+RShift» должна получиться из событий страницы так же,
        // как из хука. Порядок в списке = порядок нажатий, как человек и держал.
        let codes: Vec<String> = ["ShiftLeft", "ShiftRight", "ControlRight", "MetaLeft"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let spec = Spec::from_web_codes(&codes).expect("комбинация собрана");
        assert_eq!(spec.display(), "LShift+RShift+RCtrl+LWin");
    }

    #[test]
    fn web_codes_ignore_the_layout() {
        // `code` описывает физическую клавишу: на русской раскладке клавиша «A» приходит как «KeyA» и
        // даёт тот же токен, что и на английской. Это и есть причина брать `code`, а не `key`.
        for (code, want) in [
            ("KeyA", "A"),
            ("Digit1", "1"),
            ("Numpad5", "Num5"),
            ("F7", "F7"),
            ("ArrowLeft", "Left"),
            ("PageDown", "PgDn"),
            ("CapsLock", "CapsLock"),
            ("Backquote", "`"),
            ("ContextMenu", "Apps"),
        ] {
            let spec = Spec::from_web_codes(&[code.to_string()]).unwrap_or_else(|_| {
                panic!("клавиша {code} должна разбираться: окно не сможет её показать")
            });
            assert_eq!(spec.display(), want, "имя для {code}");
        }
    }

    #[test]
    fn every_supported_web_code_parses_back_from_its_display() {
        // Круг: событие страницы → наш токен → человекочитаемая строка → `Spec::parse`. Если строка
        // не читается обратно, конфиг, записанный окном, оказался бы непонятен слушателю.
        let codes = [
            "ControlLeft",
            "ControlRight",
            "ShiftLeft",
            "ShiftRight",
            "AltLeft",
            "AltRight",
            "MetaLeft",
            "MetaRight",
            "OSLeft",
            "OSRight",
            "KeyQ",
            "Digit0",
            "Numpad9",
            "NumpadEnter",
            "F1",
            "F24",
            "Space",
            "Enter",
            "Tab",
            "Escape",
            "Backspace",
            "Delete",
            "Insert",
            "Home",
            "End",
            "PageUp",
            "PageDown",
            "ArrowUp",
            "ArrowDown",
            "ArrowLeft",
            "ArrowRight",
            "Minus",
            "Equal",
            "BracketLeft",
            "BracketRight",
            "Backslash",
            "Semicolon",
            "Quote",
            "Comma",
            "Period",
            "Slash",
            "Backquote",
            "CapsLock",
            "PrintScreen",
            "ContextMenu",
        ];
        for code in codes {
            let spec = Spec::from_web_codes(&[code.to_string()])
                .unwrap_or_else(|err| panic!("{code}: {err}"));
            let shown = spec.display();
            let again = Spec::parse(&shown).unwrap_or_else(|err| panic!("{code} → {shown}: {err}"));
            assert_eq!(again.tokens, spec.tokens, "потеря токена на круге {code}");
        }
    }

    #[test]
    fn bad_web_codes_get_the_same_errors_as_typed_ones() {
        // Неизвестная клавиша (её окно всё равно покажет человекочитаемо), повтор, пусто и длина —
        // четыре отказа, которые человек может увидеть в окне.
        let unknown = Spec::from_web_codes(&["AudioVolumeUp".to_string()]).unwrap_err();
        assert!(matches!(unknown, SpecError::Unknown { .. }));
        let repeated =
            Spec::from_web_codes(&["ShiftLeft".to_string(), "ShiftLeft".to_string()]).unwrap_err();
        assert!(matches!(repeated, SpecError::Duplicate(_)));
        assert!(matches!(
            Spec::from_web_codes(&[]).unwrap_err(),
            SpecError::Empty
        ));
        let five: Vec<String> = ["ShiftLeft", "ControlLeft", "AltLeft", "MetaLeft", "KeyA"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        assert!(matches!(
            Spec::from_web_codes(&five).unwrap_err(),
            SpecError::TooLong(_)
        ));
    }
}
