//! macOS-реализация [`InputBackend`]: event tap клавиатуры + инъекции через CoreGraphics.
//!
//! Разделение то же, что и в `crates/win`: [`tap`] слушает, [`inject`] нажимает, [`instance`] и
//! [`ipc`] решают «кто тут один» и «как передать сигнал», [`process`] отвечает за «жив ли владелец
//! замка», [`permissions`] — за право «Расширенные возможности», без которого тап не создаётся,
//! [`secure`] — за то, отдаёт ли система тапу обычные клавиши (при активном безопасном вводе не
//! отдаёт), [`layout`] — за список источников ввода, его переключение и состояние Caps Lock.
//! Буфера обмена здесь пока нет: он уезжает в Этап 4 плана `docs/plan-macos.md`, и пока его нет,
//! конвейер перекодировки на macOS остаётся выключенным, а не работающим вполовину.

pub mod inject;
pub mod instance;
pub mod ipc;
pub mod keycode;
pub mod layout;
pub mod permissions;
pub mod process;
pub mod secure;
pub mod tap;

use switch_core::hotkey::PhysicalKey;
use switch_core::input::{BackendError, EventHandler, InputBackend};

pub use tap::KeyboardTap;

/// Собранный слой: подписка на клавиатуру и отправка нажатий.
pub struct MacBackend {
    tap: KeyboardTap,
}

impl MacBackend {
    pub fn new() -> Self {
        Self {
            tap: KeyboardTap,
        }
    }
}

impl Default for MacBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl InputBackend for MacBackend {
    fn listen(&mut self, on_event: EventHandler) -> Result<(), BackendError> {
        self.tap.listen(on_event)
    }

    fn inject(&self, keys: &[PhysicalKey], down: bool) -> Result<(), BackendError> {
        inject::send_keys(keys, down)
    }
}

/// Досрочно завершает активный `listen`, в каком бы потоке он ни сидел.
pub fn stop_listen() {
    tap::quit();
}
