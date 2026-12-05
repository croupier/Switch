//! Соответствия между платформо-независимыми именами клавиш и Windows виртуальными кодами.

use switch_core::hotkey::{KeyId, NamedKey, PhysicalKey, Side};

pub const VK_LSHIFT: u32 = 0xA0;
pub const VK_RSHIFT: u32 = 0xA1;
pub const VK_LCONTROL: u32 = 0xA2;
pub const VK_RCONTROL: u32 = 0xA3;
pub const VK_LMENU: u32 = 0xA4;
pub const VK_RMENU: u32 = 0xA5;
pub const VK_LWIN: u32 = 0x5B;
pub const VK_RWIN: u32 = 0x5C;
pub const VK_APPS: u32 = 0x5D;
pub const VK_RETURN: u32 = 0x0D;

/// Расширенные клавиши: правые модификаторы и блок навигации. Нужны для SendInput,
/// иначе приложение получит, например, основной Enter вместо Enter с цифрового блока.
const EXTENDED_VKS: &[u32] = &[
    VK_RCONTROL,
    VK_RMENU,
    VK_RWIN,
    0x21,
    0x22,
    0x23,
    0x24,
    0x25,
    0x27,
    0x28,
    0x2D,
    0x2E,
    0x2F,
    0x5D,
    0x6F,
];

pub fn is_extended(vk: u32) -> bool {
    EXTENDED_VKS.contains(&vk)
}

/// Левый Ctrl и правый Ctrl приходят в хук разными vkCode, так что сторона восстанавливается
/// из кода, а не из состояния модификаторов.
pub fn decode(vk: u32, extended: bool) -> Option<PhysicalKey> {
    let key = match vk {
        VK_LSHIFT => (KeyId::Shift, Side::Left),
        VK_RSHIFT => (KeyId::Shift, Side::Right),
        VK_LCONTROL => (KeyId::Ctrl, Side::Left),
        VK_RCONTROL => (KeyId::Ctrl, Side::Right),
        VK_LMENU => (KeyId::Alt, Side::Left),
        VK_RMENU => (KeyId::Alt, Side::Right),
        VK_LWIN => (KeyId::Win, Side::Left),
        VK_RWIN => (KeyId::Win, Side::Right),
        VK_APPS => (KeyId::Named(NamedKey::Menu), Side::Any),
        VK_RETURN if extended => (KeyId::Named(NamedKey::NumpadEnter), Side::Any),
        0x41..=0x5A => (KeyId::Char(char::from_u32(vk)?), Side::Any),
        0x30..=0x39 => (KeyId::Digit((vk - 0x30) as u8), Side::Any),
        0x70..=0x87 => (KeyId::Function((vk - 0x6F) as u8), Side::Any),
        0x60..=0x69 => (KeyId::Numpad((vk - 0x60) as u8), Side::Any),
        other => (KeyId::Named(named_from_vk(other)?), Side::Any),
    };
    Some(PhysicalKey {
        id: key.0,
        side: key.1,
    })
}

fn named_from_vk(vk: u32) -> Option<NamedKey> {
    Some(match vk {
        VK_RETURN => NamedKey::Enter,
        0x20 => NamedKey::Space,
        0x09 => NamedKey::Tab,
        0x1B => NamedKey::Escape,
        0x08 => NamedKey::Backspace,
        0x2E => NamedKey::Delete,
        0x2D => NamedKey::Insert,
        0x24 => NamedKey::Home,
        0x23 => NamedKey::End,
        0x21 => NamedKey::PageUp,
        0x22 => NamedKey::PageDown,
        0x26 => NamedKey::Up,
        0x28 => NamedKey::Down,
        0x25 => NamedKey::Left,
        0x27 => NamedKey::Right,
        0xBD => NamedKey::Minus,
        0xBB => NamedKey::Equals,
        0xDB => NamedKey::LeftBracket,
        0xDD => NamedKey::RightBracket,
        0xDC => NamedKey::Backslash,
        0xBA => NamedKey::Semicolon,
        0xDE => NamedKey::Quote,
        0xBC => NamedKey::Comma,
        0xBE => NamedKey::Period,
        0xBF => NamedKey::Slash,
        0xC0 => NamedKey::Grave,
        0x14 => NamedKey::CapsLock,
        0x2C => NamedKey::PrintScreen,
        _ => return None,
    })
}

/// Виртуальный код для SendInput вместе с признаком расширенной клавиши.
pub fn encode(key: PhysicalKey) -> Option<(u32, bool)> {
    let vk = match key.id {
        KeyId::Ctrl => match key.side {
            Side::Right => VK_RCONTROL,
            Side::Left | Side::Any => VK_LCONTROL,
        },
        KeyId::Shift => match key.side {
            Side::Right => VK_RSHIFT,
            Side::Left | Side::Any => VK_LSHIFT,
        },
        KeyId::Alt => match key.side {
            Side::Right => VK_RMENU,
            Side::Left | Side::Any => VK_LMENU,
        },
        KeyId::Win => match key.side {
            Side::Right => VK_RWIN,
            Side::Left | Side::Any => VK_LWIN,
        },
        KeyId::Char(c) => {
            let c = c.to_ascii_uppercase();
            if !c.is_ascii_alphabetic() {
                return None;
            }
            u32::from(c as u8)
        }
        KeyId::Digit(d) if d < 10 => 0x30 + u32::from(d),
        KeyId::Function(f) if (1..=24).contains(&f) => 0x6F + u32::from(f),
        KeyId::Numpad(n) if n < 10 => 0x60 + u32::from(n),
        KeyId::Named(n) => vk_from_named(n)?,
        _ => return None,
    };
    Some((
        vk,
        is_extended(vk) || matches!(key.id, KeyId::Named(NamedKey::NumpadEnter)),
    ))
}

fn vk_from_named(n: NamedKey) -> Option<u32> {
    Some(match n {
        NamedKey::Enter => VK_RETURN,
        NamedKey::NumpadEnter => VK_RETURN,
        NamedKey::Space => 0x20,
        NamedKey::Tab => 0x09,
        NamedKey::Escape => 0x1B,
        NamedKey::Backspace => 0x08,
        NamedKey::Delete => 0x2E,
        NamedKey::Insert => 0x2D,
        NamedKey::Home => 0x24,
        NamedKey::End => 0x23,
        NamedKey::PageUp => 0x21,
        NamedKey::PageDown => 0x22,
        NamedKey::Up => 0x26,
        NamedKey::Down => 0x28,
        NamedKey::Left => 0x25,
        NamedKey::Right => 0x27,
        NamedKey::Minus => 0xBD,
        NamedKey::Equals => 0xBB,
        NamedKey::LeftBracket => 0xDB,
        NamedKey::RightBracket => 0xDD,
        NamedKey::Backslash => 0xDC,
        NamedKey::Semicolon => 0xBA,
        NamedKey::Quote => 0xDE,
        NamedKey::Comma => 0xBC,
        NamedKey::Period => 0xBE,
        NamedKey::Slash => 0xBF,
        NamedKey::Grave => 0xC0,
        NamedKey::CapsLock => 0x14,
        NamedKey::PrintScreen => 0x2C,
        NamedKey::Menu => VK_APPS,
    })
}
