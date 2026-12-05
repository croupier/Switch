//! Windows-реализация [`InputBackend`]: низкоуровневый хук клавиатуры + SendInput.

pub mod hook;
pub mod inject;
pub mod vk;

pub use hook::KeyboardHook;

use switch_core::hotkey::PhysicalKey;
use switch_core::input::{BackendError, EventHandler, InputBackend};

pub struct WindowsBackend {
    hook: KeyboardHook,
}

impl WindowsBackend {
    pub fn new() -> Self {
        Self { hook: KeyboardHook }
    }
}

impl Default for WindowsBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl InputBackend for WindowsBackend {
    fn listen(&mut self, on_event: EventHandler) -> Result<(), BackendError> {
        self.hook.listen(on_event)
    }

    fn inject(&self, keys: &[PhysicalKey], down: bool) -> Result<(), BackendError> {
        inject::send_keys(keys, down)
    }
}
