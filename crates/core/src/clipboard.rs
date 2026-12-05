//! Буфер обмена и конвейер «выделил → перекодировал → вставил».
//!
//! Ядро не знает ни Win32, ни X11: здесь только договоренность о трёх вещах — что лежит в буфере,
//! как положить в него текст и как нажать Ctrl+C/Ctrl+V. Сам порядок шагов (пользовательская
//! схема 1.1–1.5) живёт в [`recode_selection`] и потому проверяется тестом на подставном буфере,
//! без GUI и без фокуса.
//!
//! Главное ограничение, из которого растёт весь алгоритм: **Ctrl+C в консоли убивает процесс**, а
//! не копирует выделение. Поэтому сначала гейт окна (см. этап про фокус в платформенном слое), и
//! только потом любые симуляции нажатий.

use crate::input::BackendError;
use crate::recode::recode;

/// Что лежит в буфере в момент взгляда.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Peek {
    /// Текст (`CF_UNICODETEXT` и аналоги). `None` — текстового формата в буфере нет.
    pub text: Option<String>,
    /// Названия остальных форматов: картинка, файлы, HTML. Нужны, чтобы честно отказаться трогать
    /// чужой буфер, который мы не умеем восстановить.
    pub extra: Vec<String>,
}

impl Peek {
    /// Есть ли в буфере то, что мы не сможем вернуть обратно после перекодировки.
    pub fn has_unrestorable(&self) -> bool {
        !self.extra.is_empty()
    }
}

/// Доступ к буферу обмена. Реализация живёт в платформенном слое.
pub trait Clipboard {
    /// Посмотреть содержимое, ничего не меняя.
    fn peek(&mut self) -> Result<Peek, BackendError>;

    /// Положить текст, заменив всё, что было.
    fn set_text(&mut self, text: &str) -> Result<(), BackendError>;

    /// Освободить буфер (пусто).
    fn clear(&mut self) -> Result<(), BackendError>;

    /// Дождаться текста, отличного от `before`. Возвращает `None`, если за отведённое время буфер
    /// не изменился: значит Ctrl+C ничего не скопировал — выделения нет.
    fn wait_change(&mut self, before: &Option<String>) -> Result<Option<String>, BackendError>;
}

/// Нажатия, которые ядро просит сделать, но не умеет делать само.
pub trait Hotkeys {
    fn copy(&mut self) -> Result<(), BackendError>;
    fn paste(&mut self) -> Result<(), BackendError>;
}

/// Чем закончился конвейер. Каждый вариант — отдельная строка в журнале, потому что пользователю
/// важно отличать «нет выделения» от «буфер не текстовый» и от «перекодировать нечего».
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// Текст перекодирован и вставлен, буфер возвращён к снимку `before`.
    Done { from: String, to: String },
    /// В буфере были форматы, которые мы не умеем восстановить: не трогали ничего.
    NotPlainText(Vec<String>),
    /// После Ctrl+C буфер не изменился — выделения нет (или приложение не поддерживает копирование).
    NoSelection,
    /// Копирование сработало, но в тексте нет ни одного символа из таблицы: вставка ничего бы не
    /// изменила, поэтому оставляем как есть — пользователь только что сам скопировал этот текст.
    NothingToRecode(String),
}

/// Короткий вид строки для журнала: длинные выделения в логи не просим.
fn preview(text: &str, limit: usize) -> String {
    let count = text.chars().count();
    if count <= limit {
        return text.to_string();
    }
    let head: String = text.chars().take(limit).collect();
    format!("{head}… (всего {count})")
}

impl std::fmt::Display for Outcome {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Done { from, to } => write!(
                f,
                "готово: «{}» → «{}», буфер возвращён из бэкапа",
                preview(from, 40),
                preview(to, 40)
            ),
            Self::NotPlainText(extra) => write!(
                f,
                "в буфере не только текст ({}), поэтому не трогали ничего",
                extra.join(", ")
            ),
            Self::NoSelection => write!(f, "выделения нет: после Ctrl+C буфер не изменился"),
            Self::NothingToRecode(text) => write!(
                f,
                "перекодировать нечего: «{}» остался как есть",
                preview(text, 40)
            ),
        }
    }
}

/// Полная схема: снимок → Ctrl+C → дождаться изменения → перекодировать → положить текст →
/// Ctrl+V → вернуть снимок.
///
/// Буфер восстанавливается только на успешном пути. Если мы ничего не записывали (не было
/// выделения, текст не перекодируется, буфер не текстовый), возврат был бы порчей: приложение
/// только что само положило туда выделенный текст по нашему Ctrl+C, и стирать его нельзя.
pub fn recode_selection(
    clipboard: &mut dyn Clipboard,
    keys: &mut dyn Hotkeys,
) -> Result<Outcome, BackendError> {
    let before = clipboard.peek()?;
    if before.has_unrestorable() {
        return Ok(Outcome::NotPlainText(before.extra));
    }

    keys.copy()?;
    let Some(copied) = clipboard.wait_change(&before.text)? else {
        return Ok(Outcome::NoSelection);
    };

    let recoded = recode(&copied);
    if recoded == copied {
        return Ok(Outcome::NothingToRecode(copied));
    }

    clipboard.set_text(&recoded)?;
    keys.paste()?;

    // Пауза перед восстановлением: часть приложений читает буфер не в момент нажатия, а чуть
    // позже, и мгновенная перезапись отняла бы у них вставляемый текст.
    std::thread::sleep(std::time::Duration::from_millis(150));
    match &before.text {
        Some(text) => clipboard.set_text(text)?,
        None => clipboard.clear()?,
    }

    Ok(Outcome::Done {
        from: copied,
        to: recoded,
    })
}

#[cfg(test)]
mod tests {
    use super::{Clipboard, Hotkeys, Outcome, Peek, recode_selection};
    use crate::input::BackendError;

    /// Буфер для тестов: содержимое задаётся руками, вызовы записываются по порядку.
    struct Fake {
        text: Option<String>,
        extra: Vec<String>,
        /// Что положит в буфер симулированный Ctrl+C. `None` — выделения нет.
        after_copy: Option<String>,
        calls: Vec<String>,
    }

    impl Fake {
        fn new(text: Option<&str>) -> Self {
            Self {
                text: text.map(str::to_string),
                extra: Vec::new(),
                after_copy: None,
                calls: Vec::new(),
            }
        }
    }

    impl Clipboard for Fake {
        fn peek(&mut self) -> Result<Peek, BackendError> {
            self.calls.push("peek".into());
            Ok(Peek {
                text: self.text.clone(),
                extra: self.extra.clone(),
            })
        }

        fn set_text(&mut self, text: &str) -> Result<(), BackendError> {
            self.calls.push(format!("set:{text}"));
            self.text = Some(text.to_string());
            Ok(())
        }

        fn clear(&mut self) -> Result<(), BackendError> {
            self.calls.push("clear".into());
            self.text = None;
            Ok(())
        }

        fn wait_change(&mut self, before: &Option<String>) -> Result<Option<String>, BackendError> {
            self.calls.push("wait".into());
            // Так ведёт себя настоящее приложение: по нашему Ctrl+C оно кладёт выделение в буфер.
            if self.after_copy.is_some() && self.after_copy != *before {
                self.text = self.after_copy.clone();
            }
            Ok(self
                .text
                .clone()
                .filter(|text| Some(text) != before.as_ref()))
        }
    }

    /// Нажатия подставные: изменение буфера имитирует [`Fake::wait_change`], здесь только порядок вызовов.
    struct Keys {
        calls: Vec<&'static str>,
    }

    impl Hotkeys for Keys {
        fn copy(&mut self) -> Result<(), BackendError> {
            self.calls.push("copy");
            Ok(())
        }

        fn paste(&mut self) -> Result<(), BackendError> {
            self.calls.push("paste");
            Ok(())
        }
    }

    #[test]
    fn happy_path_restores_the_backup_after_paste() {
        let mut cb = Fake::new(Some("старый буфер"));
        // Симулируем то, что делает приложение по Ctrl+C: кладёт выделение в буфер.
        cb.after_copy = Some("ghbdtn".to_string());
        let mut keys = Keys { calls: Vec::new() };

        let out = recode_selection(&mut cb, &mut keys).unwrap();
        assert_eq!(
            out,
            Outcome::Done {
                from: "ghbdtn".into(),
                to: "привет".into()
            }
        );
        assert_eq!(cb.text.as_deref(), Some("старый буфер"));
        assert_eq!(
            cb.calls,
            vec!["peek", "wait", "set:привет", "set:старый буфер"]
        );
        assert_eq!(
            keys.calls,
            vec!["copy", "paste"],
            "Ctrl+C до вставки, Ctrl+V после"
        );
    }

    #[test]
    fn empty_clipboard_is_cleared_after_paste() {
        let mut cb = Fake::new(None);
        cb.after_copy = Some("bdfyjd".to_string());
        let mut keys = Keys { calls: Vec::new() };

        let out = recode_selection(&mut cb, &mut keys).unwrap();
        assert!(matches!(out, Outcome::Done { .. }));
        // Бэкапа не было — значит буфер обязан стать пустым, а не остаться с нашим текстом.
        assert_eq!(cb.text, None);
        assert!(cb.calls.iter().any(|c| c == "clear"));
    }

    #[test]
    fn no_selection_touches_nothing() {
        let mut cb = Fake::new(Some("старый буфер"));
        cb.after_copy = None;
        let mut keys = Keys { calls: Vec::new() };

        let out = recode_selection(&mut cb, &mut keys).unwrap();
        assert_eq!(out, Outcome::NoSelection);
        assert_eq!(cb.text.as_deref(), Some("старый буфер"));
        assert!(
            !cb.calls
                .iter()
                .any(|c| c.starts_with("set:") || c == "clear")
        );
    }

    #[test]
    fn unrestorable_clipboard_stops_before_ctrl_c() {
        let mut cb = Fake::new(None);
        cb.extra = vec!["CF_HDROP".into()];
        cb.after_copy = Some("должно быть недостижимо".into());
        let mut keys = Keys { calls: Vec::new() };

        let out = recode_selection(&mut cb, &mut keys).unwrap();
        assert_eq!(out, Outcome::NotPlainText(vec!["CF_HDROP".into()]));
        // Ни одного вызова дальше: ни Ctrl+C, ни записи в буфер.
        assert_eq!(cb.calls, vec!["peek"]);
        assert!(keys.calls.is_empty(), "Ctrl+C не отправляем");
    }

    #[test]
    fn text_without_table_chars_keeps_the_fresh_copy() {
        let mut cb = Fake::new(Some("старый буфер"));
        cb.after_copy = Some("12345 !?".to_string());
        let mut keys = Keys { calls: Vec::new() };

        let out = recode_selection(&mut cb, &mut keys).unwrap();
        assert_eq!(out, Outcome::NothingToRecode("12345 !?".into()));
        // Пользователь только что скопировал этот текст: не откатываем его обратно в «старый буфер».
        assert_eq!(cb.text.as_deref(), Some("12345 !?"));
    }

    #[test]
    fn outcome_reads_as_one_journal_line() {
        assert_eq!(
            Outcome::NoSelection.to_string(),
            "выделения нет: после Ctrl+C буфер не изменился"
        );
        let done = Outcome::Done {
            from: "ghbdtn".into(),
            to: "привет".into(),
        }
        .to_string();
        assert!(
            done.contains("«ghbdtn» → «привет»") && done.contains("буфер возвращён"),
            "{done}"
        );
        // Длинное выделение в журнал целиком не пишем.
        let long = Outcome::NothingToRecode("x".repeat(60)).to_string();
        assert!(long.contains("… (всего 60)"), "{long}");
    }
}
