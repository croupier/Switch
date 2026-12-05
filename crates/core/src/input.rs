//! Единый API для платформенных слоёв: сюда прячутся все вызовы конкретной ОС.

use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;

use crate::hotkey::PhysicalKey;

/// Сырое событие клавиатуры до сопоставления с правилами.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyEvent {
    pub key: PhysicalKey,
    pub down: bool,
    /// Событие пришло от синтетического ввода (SendInput и аналоги).
    pub injected: bool,
    /// Монотонные миллисекунды от запуска процесса.
    pub at_ms: u64,
}

/// Решение обработчика по событию: пропустить, спрятать или остановить поток событий.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Control {
    Pass,
    Consume,
    Stop,
}

pub type EventHandler = Arc<Mutex<dyn FnMut(KeyEvent) -> Control + Send>>;

#[derive(Debug, thiserror::Error)]
pub enum BackendError {
    #[error("не удалось подписаться на клавиатуру: {0}")]
    Listen(String),
    #[error("клавиша {0} не описана для этой ОС")]
    UnknownKey(String),
    #[error("не удалось отправить событие ввода: {0}")]
    Inject(String),
    #[error("буфер обмена недоступен: {0}")]
    Clipboard(String),
    #[error("платформа ещё не поддерживается этим этапом")]
    Unsupported,
}

pub trait InputBackend: Send {
    /// Блокирует вызывающий поток и вызывает `on_event` для каждого события клавиатуры.
    /// `Control::Stop` завершает поток событий и снимает подписку.
    fn listen(&mut self, on_event: EventHandler) -> Result<(), BackendError>;

    /// Только для самопроверки: воспроизвести комбинацию реальным вводом в систему.
    fn inject(&self, _keys: &[PhysicalKey], _down: bool) -> Result<(), BackendError> {
        Err(BackendError::Unsupported)
    }
}

static CLOCK: OnceLock<Instant> = OnceLock::new();

pub fn now_ms() -> u64 {
    let start = CLOCK.get_or_init(Instant::now);
    start.elapsed().as_millis() as u64
}
