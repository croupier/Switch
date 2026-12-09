//! Windows-реализация [`InputBackend`]: низкоуровневый хук клавиатуры + SendInput.

/// Автозапуск: единственное значение в `HKCU\...\CurrentVersion\Run`, которым владеет программа.
pub mod autostart;
pub mod clipboard;
pub mod console;
pub mod focus;
pub mod hook;
pub mod inject;
pub mod instance;
pub mod ipc;
/// Эмуляция системного переключателя раскладки (нужна движку для Caps-тапа и перекодировки).
pub mod layout;
pub mod process;
/// Запрос к работающему окну настройки из второй копии `switch-ui.exe` (вкладка и `--record`).
pub mod ui_ipc;
pub mod vk;
pub mod window;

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

/// Досрочно завершает активный `listen`, в каком бы потоке он ни сидел.
///
/// Нужен консольной записи хоткея: когда пользователь отнял руки от клавиатуры, новых
/// событий не будет, и поток никогда не проснётся сам. Работает без экземпляра, потому что
/// хук в процессе один и его поток хранится в статике модуля [`hook`].
pub fn stop_listen() {
    hook::quit();
}
