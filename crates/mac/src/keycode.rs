//! Соответствия между платформо-независимыми именами клавиш и кодами `kVK_*` из CoreGraphics.
//!
//! Порядок кодов на macOS — аппаратная матрица ANSI-клавиатуры, а не алфавит: `A` = 0x00,
//! `S` = 0x01, `D` = 0x02, `F` = 0x03. Поэтому каждая буква названа своей строкой, и `encode`
//! не может вычислить код арифметикой, как это делает Windows-слой со своими `VK_A..VK_Z`.
//!
//! Сторона модификатора берётся из кода, а не из флагов события: левый Control — 0x3B, правый —
//! 0x3E. Это ровно то, что нужно движку для `lctrl`/`rctrl`, и избавляет от вопроса, ставят ли
//! `kCGEventFlagMaskSecondary*` правую сторону.
//!
//! Числа берутся из `core_graphics::event::KeyCode`, а не переписаны сюда: они задаются
//! заголовками Apple, и своя таблица чисел завела бы в репо второй источник правды.

use core_graphics::event::KeyCode;
use switch_core::hotkey::{KeyId, NamedKey, PhysicalKey, Side};

/// Виртуальный код клавиши macOS (`CGKeyCode`).
pub type Code = u16;

/// Модификаторы: у каждого свои коды для левой и правой половины клавиатуры.
///
/// `KeyId::Win` на macOS — это Command: в конфиге остаётся то же поле `hotkey`, что и на Windows,
/// а парсер ядра принимает для него и `cmd`, и `super`, и `meta`.
const MODIFIERS: &[(Code, KeyId, Side)] = &[
    (KeyCode::CONTROL, KeyId::Ctrl, Side::Left),
    (KeyCode::RIGHT_CONTROL, KeyId::Ctrl, Side::Right),
    (KeyCode::SHIFT, KeyId::Shift, Side::Left),
    (KeyCode::RIGHT_SHIFT, KeyId::Shift, Side::Right),
    (KeyCode::OPTION, KeyId::Alt, Side::Left),
    (KeyCode::RIGHT_OPTION, KeyId::Alt, Side::Right),
    (KeyCode::COMMAND, KeyId::Win, Side::Left),
    (KeyCode::RIGHT_COMMAND, KeyId::Win, Side::Right),
];

const LETTERS: &[(Code, char)] = &[
    (KeyCode::ANSI_A, 'A'),
    (KeyCode::ANSI_S, 'S'),
    (KeyCode::ANSI_D, 'D'),
    (KeyCode::ANSI_F, 'F'),
    (KeyCode::ANSI_H, 'H'),
    (KeyCode::ANSI_G, 'G'),
    (KeyCode::ANSI_Z, 'Z'),
    (KeyCode::ANSI_X, 'X'),
    (KeyCode::ANSI_C, 'C'),
    (KeyCode::ANSI_V, 'V'),
    (KeyCode::ANSI_B, 'B'),
    (KeyCode::ANSI_Q, 'Q'),
    (KeyCode::ANSI_W, 'W'),
    (KeyCode::ANSI_E, 'E'),
    (KeyCode::ANSI_R, 'R'),
    (KeyCode::ANSI_Y, 'Y'),
    (KeyCode::ANSI_T, 'T'),
    (KeyCode::ANSI_O, 'O'),
    (KeyCode::ANSI_U, 'U'),
    (KeyCode::ANSI_I, 'I'),
    (KeyCode::ANSI_P, 'P'),
    (KeyCode::ANSI_L, 'L'),
    (KeyCode::ANSI_J, 'J'),
    (KeyCode::ANSI_K, 'K'),
    (KeyCode::ANSI_N, 'N'),
    (KeyCode::ANSI_M, 'M'),
];

const DIGITS: &[(Code, u8)] = &[
    (KeyCode::ANSI_1, 1),
    (KeyCode::ANSI_2, 2),
    (KeyCode::ANSI_3, 3),
    (KeyCode::ANSI_4, 4),
    (KeyCode::ANSI_5, 5),
    (KeyCode::ANSI_6, 6),
    (KeyCode::ANSI_7, 7),
    (KeyCode::ANSI_8, 8),
    (KeyCode::ANSI_9, 9),
    (KeyCode::ANSI_0, 0),
];

/// Ряд F: на Apple-клавиатуре F13…F20 — это то, что с `Fn` отдаётся как F5…F12, и коды у них
/// свои. F21…F24 кода не имеют, и `encode` для них отказывает.
const FUNCTIONS: &[(Code, u8)] = &[
    (KeyCode::F1, 1),
    (KeyCode::F2, 2),
    (KeyCode::F3, 3),
    (KeyCode::F4, 4),
    (KeyCode::F5, 5),
    (KeyCode::F6, 6),
    (KeyCode::F7, 7),
    (KeyCode::F8, 8),
    (KeyCode::F9, 9),
    (KeyCode::F10, 10),
    (KeyCode::F11, 11),
    (KeyCode::F12, 12),
    (KeyCode::F13, 13),
    (KeyCode::F14, 14),
    (KeyCode::F15, 15),
    (KeyCode::F16, 16),
    (KeyCode::F17, 17),
    (KeyCode::F18, 18),
    (KeyCode::F19, 19),
    (KeyCode::F20, 20),
];

/// Цифры дополнительного блока. Клавиши `-`, `+`, `*`, `/`, `.`, `=` и `Clear` блока в модели
/// ядра описаны не как `Num`, а как обычные клавиши-символы, кода для них нет — они не маппятся.
const NUMPAD: &[(Code, u8)] = &[
    (KeyCode::ANSI_KEYPAD_0, 0),
    (KeyCode::ANSI_KEYPAD_1, 1),
    (KeyCode::ANSI_KEYPAD_2, 2),
    (KeyCode::ANSI_KEYPAD_3, 3),
    (KeyCode::ANSI_KEYPAD_4, 4),
    (KeyCode::ANSI_KEYPAD_5, 5),
    (KeyCode::ANSI_KEYPAD_6, 6),
    (KeyCode::ANSI_KEYPAD_7, 7),
    (KeyCode::ANSI_KEYPAD_8, 8),
    (KeyCode::ANSI_KEYPAD_9, 9),
];

const NAMED: &[(Code, NamedKey)] = &[
    (KeyCode::RETURN, NamedKey::Enter),
    (KeyCode::ANSI_KEYPAD_ENTER, NamedKey::NumpadEnter),
    (KeyCode::TAB, NamedKey::Tab),
    (KeyCode::SPACE, NamedKey::Space),
    // `kVK_Delete` — клавиша над Enter, то есть наш Backspace. Настоящее удаление — Forward Delete.
    (KeyCode::DELETE, NamedKey::Backspace),
    (KeyCode::FORWARD_DELETE, NamedKey::Delete),
    (KeyCode::ESCAPE, NamedKey::Escape),
    (KeyCode::CAPS_LOCK, NamedKey::CapsLock),
    // Отдельного кода Insert у macOS нет: на внешних клавиатурах этой клавише соответствует
    // HELP (он же `Fn` на встроенных). Проверить на мини, что Insert не превращается в Fn.
    (KeyCode::HELP, NamedKey::Insert),
    (KeyCode::HOME, NamedKey::Home),
    (KeyCode::END, NamedKey::End),
    (KeyCode::PAGE_UP, NamedKey::PageUp),
    (KeyCode::PAGE_DOWN, NamedKey::PageDown),
    (KeyCode::LEFT_ARROW, NamedKey::Left),
    (KeyCode::RIGHT_ARROW, NamedKey::Right),
    (KeyCode::UP_ARROW, NamedKey::Up),
    (KeyCode::DOWN_ARROW, NamedKey::Down),
    (KeyCode::ANSI_MINUS, NamedKey::Minus),
    (KeyCode::ANSI_EQUAL, NamedKey::Equals),
    (KeyCode::ANSI_LEFT_BRACKET, NamedKey::LeftBracket),
    (KeyCode::ANSI_RIGHT_BRACKET, NamedKey::RightBracket),
    (KeyCode::ANSI_BACKSLASH, NamedKey::Backslash),
    (KeyCode::ANSI_SEMICOLON, NamedKey::Semicolon),
    (KeyCode::ANSI_QUOTE, NamedKey::Quote),
    (KeyCode::ANSI_COMMA, NamedKey::Comma),
    (KeyCode::ANSI_PERIOD, NamedKey::Period),
    (KeyCode::ANSI_SLASH, NamedKey::Slash),
    (KeyCode::ANSI_GRAVE, NamedKey::Grave),
];

/// Код клавиши → клавиша ядра. `None` — клавиши нет в модели ядра (`Fn`, громкость, клавиши
/// арифметики дополнительного блока) или у неё нет отдельного кода (`Apps`, PrintScreen).
pub fn decode(code: Code) -> Option<PhysicalKey> {
    if let Some((_, id, side)) = MODIFIERS.iter().find(|(c, _, _)| *c == code) {
        return Some(PhysicalKey::new(*id, *side));
    }
    if let Some((_, letter)) = LETTERS.iter().find(|(c, _)| *c == code) {
        return Some(PhysicalKey::new(KeyId::Char(*letter), Side::Any));
    }
    if let Some((_, digit)) = DIGITS.iter().find(|(c, _)| *c == code) {
        return Some(PhysicalKey::new(KeyId::Digit(*digit), Side::Any));
    }
    if let Some((_, n)) = FUNCTIONS.iter().find(|(c, _)| *c == code) {
        return Some(PhysicalKey::new(KeyId::Function(*n), Side::Any));
    }
    if let Some((_, n)) = NUMPAD.iter().find(|(c, _)| *c == code) {
        return Some(PhysicalKey::new(KeyId::Numpad(*n), Side::Any));
    }
    NAMED
        .iter()
        .find(|(c, _)| *c == code)
        .map(|(_, named)| PhysicalKey::new(KeyId::Named(*named), Side::Any))
}

/// Клавиша ядра → код. Для модификатора без стороны берётся левая клавиша: удержать надо что-то
/// конкретное, а левая половина есть на любой клавиатуре.
pub fn encode(key: PhysicalKey) -> Option<Code> {
    match key.id {
        KeyId::Ctrl | KeyId::Shift | KeyId::Alt | KeyId::Win => {
            let side = if key.side == Side::Right {
                Side::Right
            } else {
                Side::Left
            };
            MODIFIERS
                .iter()
                .find(|(_, id, s)| *id == key.id && *s == side)
                .map(|(code, _, _)| *code)
        }
        KeyId::Char(c) => LETTERS
            .iter()
            .find(|(_, l)| *l == c.to_ascii_uppercase())
            .map(|(code, _)| *code),
        KeyId::Digit(d) => DIGITS.iter().find(|(_, v)| *v == d).map(|(code, _)| *code),
        KeyId::Function(n) => FUNCTIONS.iter().find(|(_, v)| *v == n).map(|(code, _)| *code),
        KeyId::Numpad(n) => NUMPAD.iter().find(|(_, v)| *v == n).map(|(code, _)| *code),
        KeyId::Named(named) => NAMED.iter().find(|(_, k)| *k == named).map(|(code, _)| *code),
    }
}

/// Есть ли у клавиши код на этой ОС — для сообщения «клавиша {0} не описана для этой ОС».
pub fn is_known(key: PhysicalKey) -> bool {
    encode(key).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modifier_halves_are_different_keys() {
        for (id, left, right) in [
            (KeyId::Ctrl, KeyCode::CONTROL, KeyCode::RIGHT_CONTROL),
            (KeyId::Shift, KeyCode::SHIFT, KeyCode::RIGHT_SHIFT),
            (KeyId::Alt, KeyCode::OPTION, KeyCode::RIGHT_OPTION),
            (KeyId::Win, KeyCode::COMMAND, KeyCode::RIGHT_COMMAND),
        ] {
            assert_eq!(
                decode(left),
                Some(PhysicalKey::new(id, Side::Left)),
                "левая половина {id:?}"
            );
            assert_eq!(
                decode(right),
                Some(PhysicalKey::new(id, Side::Right)),
                "правая половина {id:?}"
            );
            assert_eq!(encode(PhysicalKey::new(id, Side::Right)), Some(right));
            // Без стороны берём левую: вложить в событие «любой Ctrl» нельзя.
            assert_eq!(encode(PhysicalKey::new(id, Side::Any)), Some(left));
        }
    }

    /// Главный смысл таблицы: буквы идут не по алфавиту, и это нельзя «догадаться» посчитать.
    #[test]
    fn letters_follow_the_hardware_matrix() {
        assert_eq!(encode(PhysicalKey::new(KeyId::Char('A'), Side::Any)), Some(0x00));
        assert_eq!(encode(PhysicalKey::new(KeyId::Char('S'), Side::Any)), Some(0x01));
        assert_eq!(encode(PhysicalKey::new(KeyId::Char('M'), Side::Any)), Some(0x2E));
        assert_eq!(decode(0x08), Some(PhysicalKey::new(KeyId::Char('C'), Side::Any)));
    }

    #[test]
    fn every_mapped_key_survives_a_round_trip() {
        for (code, id, side) in MODIFIERS {
            let key = PhysicalKey::new(*id, *side);
            assert_eq!(decode(*code), Some(key), "модификатор {key}");
            assert_eq!(encode(key), Some(*code), "модификатор {key}");
        }
        for (code, letter) in LETTERS {
            let key = PhysicalKey::new(KeyId::Char(*letter), Side::Any);
            assert_eq!(decode(*code), Some(key), "буква {letter}");
            assert_eq!(encode(key), Some(*code), "буква {letter}");
        }
        for (code, digit) in DIGITS {
            let key = PhysicalKey::new(KeyId::Digit(*digit), Side::Any);
            assert_eq!(decode(*code), Some(key), "цифра {digit}");
            assert_eq!(encode(key), Some(*code), "цифра {digit}");
        }
        for (code, n) in FUNCTIONS {
            let key = PhysicalKey::new(KeyId::Function(*n), Side::Any);
            assert_eq!(decode(*code), Some(key), "F{n}");
            assert_eq!(encode(key), Some(*code), "F{n}");
        }
        for (code, n) in NUMPAD {
            let key = PhysicalKey::new(KeyId::Numpad(*n), Side::Any);
            assert_eq!(decode(*code), Some(key), "Num{n}");
            assert_eq!(encode(key), Some(*code), "Num{n}");
        }
        for (code, named) in NAMED {
            let key = PhysicalKey::new(KeyId::Named(*named), Side::Any);
            assert_eq!(decode(*code), Some(key), "{named:?}");
            assert_eq!(encode(key), Some(*code), "{named:?}");
        }
    }

    #[test]
    fn backspace_and_delete_are_different_keys() {
        assert_eq!(
            decode(KeyCode::DELETE),
            Some(PhysicalKey::new(KeyId::Named(NamedKey::Backspace), Side::Any))
        );
        assert_eq!(
            decode(KeyCode::FORWARD_DELETE),
            Some(PhysicalKey::new(KeyId::Named(NamedKey::Delete), Side::Any))
        );
    }

    /// У клавиш, которых на macOS нет, не должно быть «приближённого» кода: иначе конфигурация
    /// `apps` начала бы нажимать что-то другое.
    #[test]
    fn keys_without_a_mac_equivalent_are_refused() {
        for id in [
            KeyId::Named(NamedKey::Menu),
            KeyId::Named(NamedKey::PrintScreen),
            KeyId::Function(21),
            KeyId::Char('ё'),
        ] {
            let key = PhysicalKey::new(id, Side::Any);
            assert_eq!(encode(key), None, "{key} не должна иметь кода");
            assert!(!is_known(key), "{key} не должна считаться известной");
        }
    }

    #[test]
    fn unknown_codes_decode_to_nothing() {
        // Fn, громкость и клавиши арифметики доп. блока — вне модели ядра.
        for code in [KeyCode::FUNCTION, KeyCode::VOLUME_UP, KeyCode::ANSI_KEYPAD_PLUS] {
            assert_eq!(decode(code), None, "код {code:#04x}");
        }
    }
}
