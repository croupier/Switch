//! Протокол записи комбинации между окном настройки и процессом-рекордером.
//!
//! Зачем это нужно, а не «записать прямо в окне»: низкий хук клавиатуры, поставленный процессом
//! окна на Tauri, не вызывается вообще, и пока он стоит — цепочка низких хуков не отдаёт события
//! никому ниже по потоку. Замер 2026-12-06 (`.sandbox/ui-l.ps1`): инъекции с `SendInput` rc=1,
//! счётчик вызовов процедуры хука 0 при 13 независимых снимках, наблюдатель-слушатель ниже по цепи
//! принимает 4 события до запуска окна и 4 после его убийства — и 0 между ними. Вне рантайма окна
//! тот же конвейер пишет комбинацию (`crates/ui/examples/record-probe.rs`: `Done`, хук вызван 4
//! раза). Значит слушать клавиатуру должен отдельный маленький процесс, а окно — только показывать
//! то, что он сообщил.
//!
//! Формат нарочито простой: одна строка = одно событие, табуляция разделяет код и данные. Такой
//! поток легко читать глазами в журнале, писать на нём отладочный скрипт и — главное — он не
//! требует от нас своего двоичного парсера. JSON для одной строки дороже и хуже в отладке.
//!
//! Оба направления текстовые, поэтому работают одинаково в Windows, macOS и Linux: договорённость
//! живёт здесь, в ядре, а [`crate::input`] остаётся единственным местом, где появляется ОС.

use crate::record::{Note, Recorded};

/// Событие, которое рекордер сообщает окну.
///
/// Хранит уже готовые строки, а не [`crate::hotkey::PhysicalKey`]: окно показывает и сохраняет
/// ровно то, что увидел человек, и та же форма (`Spec::display`) приходит из конфига. Тащить тип
/// клавиши через пайп означало бы дважды решать, как она печатается.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// Рекордер жив и прямо сейчас ставит хук. Окно ждёт эту строку, чтобы честно написать
    /// «нажмите клавиши»: до неё процесс ещё не слушал, а если хук не встанет, следом придёт
    /// `error` — обычно в первую же миллисекунду, а не через две минуты ожидания.
    Ready { pid: u32 },
    /// Клавиша вошла в комбинацию — метка вида `LShift`.
    Key(String),
    /// Откат по Backspace: клавиша убрана из комбинации.
    Removed(String),
    /// Лимит [`crate::hotkey::MAX_TOKENS`] исчерпан, лишние нажатия игнорируются.
    Capped,
    /// Готово: в данных — собранная комбинация, её и пишем в конфиг.
    Done(String),
    /// Отмена (Esc, Backspace на пустом или команда окна).
    Cancel,
    /// Ни одной клавиши за отведённое время. В данных — диагностика рекордера, если он успел её
    /// собрать: «нажатий не было» и «нам не отдали клавиатуру» для человека выглядят одинаково, и
    /// различает их именно счётчик вызовов процедуры хука.
    Timeout(Option<String>),
    /// Ошибка слушателя: хук не встал, поток упал. Текст — что именно сказала ОС.
    Error(String),
}

impl Event {
    /// Строка для записи в пайп, без перевода строки.
    pub fn encode(&self) -> String {
        match self {
            Event::Ready { pid } => format!("ready\t{pid}"),
            Event::Key(label) => format!("key\t{label}"),
            Event::Removed(label) => format!("unkey\t{label}"),
            Event::Capped => "capped".to_string(),
            Event::Done(spec) => format!("done\t{spec}"),
            Event::Cancel => "cancel".to_string(),
            Event::Timeout(None) => "timeout".to_string(),
            Event::Timeout(Some(text)) => format!("timeout\t{text}"),
            Event::Error(text) => format!("error\t{text}"),
        }
    }

    /// Разобрать строку, пришедшую от рекордера. `None` — строка не из протокола: пустая, без
    /// известного кода или с мусором после кода там, где данных быть не должно.
    ///
    /// Неизвестную строку зовущий обязан не проглотить молча, а написать в журнал: именно так
    /// выглядят будущие расхождения протокола между окном и рекордером.
    pub fn decode(line: &str) -> Option<Event> {
        // `\r` сюда приходит легко: окно читает строки из пайпа, а перевод строки на Windows —
        // два байта. Молча резать его здесь надёжнее, чем требовать от каждой стороны своей правки.
        let line = line.trim_end_matches(['\r', '\n']);
        let (code, data) = match line.split_once('\t') {
            Some((code, data)) => (code, data),
            // Без табуляции — событие без данных; пустой строки в протоколе нет.
            None => (line, ""),
        };
        match code {
            "ready" => Some(Event::Ready {
                pid: data.parse().ok()?,
            }),
            "key" if !data.is_empty() => Some(Event::Key(data.to_string())),
            "unkey" if !data.is_empty() => Some(Event::Removed(data.to_string())),
            "capped" => Some(Event::Capped),
            "done" if !data.is_empty() => Some(Event::Done(data.to_string())),
            "cancel" => Some(Event::Cancel),
            "timeout" => Some(Event::Timeout((!data.is_empty()).then(|| data.to_string()))),
            "error" => Some(Event::Error(data.to_string())),
            _ => None,
        }
    }
}

/// Событие записи из [`Note`] — то, что пишет в пайп процесс-рекордер.
///
/// `None` для [`Note::Finished`]: итог отдаёт одна строка из [`Recorded`] (см.
/// [`from_recorded`]), иначе окно получило бы `done` дважды и должно было бы догадываться, какой
/// из них настоящий.
pub fn from_note(note: &Note) -> Option<Event> {
    match note {
        Note::Key(key) => Some(Event::Key(key.display())),
        Note::Removed(key) => Some(Event::Removed(key.display())),
        Note::Capped => Some(Event::Capped),
        Note::Finished(_) => None,
        Note::Cancelled => Some(Event::Cancel),
    }
}

/// Итог записи из [`Recorded`]: финальная строка потока, после неё рекордер выходит.
///
/// Это единственный носитель `done` в протоколе: [`Note::Finished`] в пайп не пишена
/// ([`from_note`] отдаёт для него `None`), чтобы окно не получало одну комбинацию двумя строками.
pub fn from_recorded(recorded: &Recorded) -> Event {
    match recorded {
        Recorded::Done(spec) => Event::Done(spec.clone()),
        Recorded::Cancelled => Event::Cancel,
        Recorded::TimedOut => Event::Timeout(None),
        Recorded::Failed(err) => Event::Error(err.clone()),
    }
}

/// Команда окна рекордеру: прервать запись и выйти (кнопка «Стоп», потеря фокуса, закрытие окна).
pub const CMD_CANCEL: &str = "cancel";

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hotkey::{KeyId, PhysicalKey, Side};

    #[test]
    fn every_event_survives_a_round_trip() {
        let events = [
            Event::Ready { pid: 4732 },
            Event::Key("LShift".to_string()),
            Event::Removed("RShift".to_string()),
            Event::Capped,
            Event::Done("LShift+RShift".to_string()),
            Event::Cancel,
            Event::Timeout(None),
            Event::Timeout(Some("хук не вызван ни разу".to_string())),
            Event::Error("SetWindowsHookExW(WH_KEYBOARD_LL) отказался".to_string()),
        ];
        for event in events {
            let line = event.encode();
            assert_eq!(Event::decode(&line), Some(event.clone()), "строка {line:?}");
        }
    }

    #[test]
    fn combination_signs_survive_the_pipe() {
        // «done» несёт то, что потом попадёт в конфиг: плюс, дефис сторон, двоеточие в тексте
        // ошибки — ничего из этого не должно сломать разбор.
        let line = Event::Done("LCtrl+RShift+F13".to_string()).encode();
        assert_eq!(
            Event::decode(&line),
            Some(Event::Done("LCtrl+RShift+F13".to_string()))
        );
        let line = Event::Error("нет руки: io error\tосмотреть".to_string()).encode();
        assert_eq!(
            Event::decode(&line),
            Some(Event::Error("нет руки: io error\tосмотреть".to_string()))
        );
    }

    #[test]
    fn carriage_return_from_windows_pipes_is_not_data() {
        assert_eq!(
            Event::decode("key\tLShift\r"),
            Some(Event::Key("LShift".to_string()))
        );
    }

    #[test]
    fn unknown_and_empty_lines_are_not_events() {
        assert_eq!(Event::decode(""), None);
        assert_eq!(Event::decode("routing: message 42"), None);
        assert_eq!(Event::decode("ready\tне-число"), None);
        assert_eq!(Event::decode("ready"), None);
        // Событие без данных не может нести пустую метку: «нажата клавиша с пустым именем» — это
        // обрыв протокола, а не клавиша.
        assert_eq!(Event::decode("key\t"), None);
    }

    #[test]
    fn recorder_notes_map_to_wire_events() {
        let shift = PhysicalKey::new(KeyId::Shift, Side::Left);
        assert_eq!(
            from_note(&Note::Key(shift)),
            Some(Event::Key("LShift".to_string()))
        );
        assert_eq!(from_note(&Note::Capped), Some(Event::Capped));
        assert_eq!(from_note(&Note::Cancelled), Some(Event::Cancel));
        // Итог записи в пайп не идёт: его несёт единственная финальная строка из `Recorded`.
        assert_eq!(
            from_note(&Note::Finished("LShift".to_string())),
            None,
            "Finished не должен дублировать «done»"
        );
        assert_eq!(
            from_recorded(&Recorded::Done("LShift".to_string())),
            Event::Done("LShift".to_string())
        );
        assert_eq!(from_recorded(&Recorded::TimedOut), Event::Timeout(None));
        assert_eq!(
            from_recorded(&Recorded::Failed("нет хука".to_string())),
            Event::Error("нет хука".to_string())
        );
    }
}
