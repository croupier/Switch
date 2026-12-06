//! Ядро аналога Punto Switcher: платформа сюда не проникает.
//!
//! [`hotkey`] описывает клавиши и синтаксис комбинаций из конфига, [`input`] — единый
//! интерфейс, за которым прячутся вызовы конкретной ОС, [`engine`] сопоставляет поток
//! событий с правилами, [`action`] запускает действия, [`recode`] меняет раскладку текста
//! по таблице кодов клавиш, [`clipboard`] — договорённость о буфере обмена и порядок шагов
//! перекодировки выделенного текста, [`record`] записывает комбинацию по нажатию,
//! [`record_ipc`] — разговор окна настройки с процессом-рекордером, [`config`] читает настройки.

pub mod action;
pub mod clipboard;
pub mod config;
pub mod engine;
pub mod hotkey;
pub mod input;
pub mod journal;
pub mod recode;
pub mod record;
pub mod record_ipc;

pub use config::Config;
pub use engine::{Engine, Fire, Outcome, Rule, RuleKind};
pub use hotkey::{KeyId, PhysicalKey, Side, Spec, SpecError};
pub use input::{BackendError, Control, EventHandler, InputBackend, KeyEvent};
