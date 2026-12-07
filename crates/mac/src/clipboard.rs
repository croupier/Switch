//! Буфер обмена macOS: чтение, запись и **полный снимок** содержимого через `NSPasteboard`.
//!
//! Договор с ядром тот же, что в `crates/win/src/clipboard.rs`: перед тем как вставить свой текст
//! чужому окну, мы обязаны вернуть буфер таким, каким он был, поэтому снимаем байты ВСЕХ типов, а не
//! только текста. Браузер вместе с текстом кладёт HTML и RTF, Finder — список файлов.
//!
//! Чем macOS отличается от Win32 и как это видно в коде ниже:
//!
//! * Буфер не нужно открывать и закрывать: `generalPasteboard()` даёт ручку на весь вызов, а
//!   `clearContents()` заодно объявляет нас владельцем. Поэтому здесь нет цикла «20 попыток по
//!   15 мс», которым Windows ждёт, пока чужое приложение отпустит `OpenClipboard`.
//! * Один и тот же кусок содержимого система отдаёт несколькими именами. Замеры 2026-12-07 на мини
//!   (`.sandbox/pb-write.m`): текст «слово» виден как `public.utf8-plain-text` (10 байт) и
//!   `NSStringPboardType` (10 байт), PNG — как `public.png` (67) и `Apple PNG pasteboard type` (67),
//!   файл — как `public.file-url` (17), `CorePasteboardFlavorType 0x6675726C` (17) и
//!   `NSFilenamesPboardType` (219). Из нашего же PNG система вывела
//!   `public.tiff`/`NeXT TIFF v4.0 pasteboard type` (3 370 байт). Снимаем и возвращаем все имена:
//!   возврат частью списка дал бы буфер беднее исходного.
//! * `changeCount` двигает каждая новая претензия на содержимое, а не каждая запись байтов. Замеры
//!   2026-12-07: `setString:` в уже наш буфер счётчик не двинул (1 220 → 1 220), `clearContents` с
//!   записью поднял на 1 (1 220 → 1 221); запись из другого процесса видна так же (+1: 1 223 →
//!   1 224), и повтор ровно того же текста тоже (+1: 1 224 → 1 225). На последнем и держится
//!   «буфер изменился» в [`Clipboard::wait_change`]: сравнение одного текста пропустило бы случай,
//!   когда Cmd+C положил ровно то, что уже лежало.
//! * Чужая запись становится видна почти сразу: `.sandbox/pb-latency.m` (5 прогонов) даёт 0.27–
//!   0.34 мс после выхода писавшего процесса, а сам процесс записи (`pbcopy`) живёт 66.9–74.0 мс.
//!   То есть узкое место — приложение, ответившее на Cmd+C, а не пастборд.
//!
//! Чего здесь НЕ измерено до живой проверки:
//!
//! * Типа-метки «скопирована строка целиком». На Windows это `MSDEVLineSelect` и
//!   `VisualStudioEditorOperationsLineCutCopyClipboardTag`; у macOS-редакторов свои имена, и в
//!   отсоединённом прогоне их не получить — нужен редактор в фокусе. Поэтому [`Peek::whole_line`]
//!   здесь всегда `false`, а «копирование без выделения» ловится фолбэком «последнее слово» и
//!   проверкой человека (Этап 5).
//! * Набором типов настоящих приложений: таблицы ниже собраны по содержимому, которое положили мы
//!   сами, плюс значения констант AppKit (`.sandbox/pb-names.m`). Что кладут Safari или JetBrains —
//!   покажет `switch-mac-probe clipboard` на разблокированной машине.

use std::thread::sleep;
use std::time::Duration;

use objc2::rc::Retained;
use objc2_app_kit::NSPasteboard;
use objc2_foundation::{NSData, NSString};

use switch_core::clipboard::{Backup, BufferKind, Clipboard, Peek};
use switch_core::input::BackendError;

/// Текст, который мы читаем как строку. `NSStringPboardType` — старое имя того же содержимого
/// (замер: те же 10 байт, что у `public.utf8-plain-text`); `public.utf16-external-plain-text` —
/// UTF-16 с порядковой меткой, `UTTypeConformsTo` относит его к тексту (`.sandbox/pb-uti.m`).
const PLAIN_TEXT_NAMES: &[&str] = &[
    "public.utf8-plain-text",
    "NSStringPboardType",
    "public.utf16-external-plain-text",
];

/// Rich text и HTML: содержимое, но не тот текст, который мы перекодировали бы. Без них буфер
/// перестал бы быть тем, что в него положил пользователь, — как `HTML Format` на Windows.
/// `com.apple.WebKit.WebArchive` добавлен по смыслу имени: в наших замерах типа не было, потому что
/// мы его не писали, но архив страницы — это содержимое, а не служебная метка.
const RICH_CONTENT_NAMES: &[&str] = &[
    "public.rtf",
    "NeXT Rich Text Format v1.0 pasteboard type",
    "com.apple.flat-rtfd",
    "NeXT RTFD pasteboard type",
    "public.html",
    "HyperText Markup Language pasteboard type",
    "Apple HTML pasteboard type",
    "com.apple.WebKit.WebArchive",
];

/// Растровое и векторное содержимое. Имена констант — из `.sandbox/pb-names.m`:
/// `NSPasteboardTypePNG` = `public.png`, `NSPDFPboardType` = `Apple PDF pasteboard type`.
const IMAGE_NAMES: &[&str] = &[
    "public.png",
    "Apple PNG pasteboard type",
    "public.tiff",
    "NeXT TIFF v4.0 pasteboard type",
    "com.adobe.pdf",
    "Apple PDF pasteboard type",
    "Apple PICT pasteboard type",
    "NeXT Encapsulated PostScript v1.2 pasteboard type",
];

/// Файлы и ссылки. `public.file-url` — адрес файла, `NSFilenamesPboardType` — его список,
/// `CorePasteboardFlavorType 0x6675726C` — тот же адрес в старом четырёхбуквенном коде `furl`.
/// Все три дала одна запись `NSURL` (замер `.sandbox/pb-write.m`). `public.url` — ссылка на сайт:
/// содержимое, но не файл, и в буфере она соседствует с текстом.
const FILE_NAMES: &[&str] = &[
    "public.file-url",
    "CorePasteboardFlavorType 0x6675726C",
    "NSFilenamesPboardType",
    "Apple files promise pasteboard type",
    "public.url",
    "Apple URL pasteboard type",
];

/// Есть ли у имени смысл для пользователя: потеря такого типа останавливает конвейер.
///
/// Незнакомые имена и динамические типы системы (`dyn.…`) содержимым не считаются — то же решение,
/// что в Windows-слое про служебные метки редакторов: не можем прочесть или вернуть — не виноваты.
fn is_content_name(name: &str) -> bool {
    PLAIN_TEXT_NAMES.contains(&name)
        || RICH_CONTENT_NAMES.contains(&name)
        || IMAGE_NAMES.contains(&name)
        || FILE_NAMES.contains(&name)
}

fn is_plain_text(name: &str) -> bool {
    PLAIN_TEXT_NAMES.contains(&name)
}

/// Тип содержимого по одному только перечню имён — до чтения байт, как на Windows.
fn buffer_kind(listed: &[String]) -> BufferKind {
    const TEXT: u8 = 1;
    const IMAGE: u8 = 2;
    const FILES: u8 = 4;
    let mut kinds = 0u8;
    for name in listed {
        if is_plain_text(name) {
            kinds |= TEXT;
        }
        if IMAGE_NAMES.contains(&name.as_str()) {
            kinds |= IMAGE;
        }
        if FILE_NAMES.contains(&name.as_str()) {
            kinds |= FILES;
        }
    }
    match kinds {
        0 => BufferKind::Empty,
        TEXT => BufferKind::Text,
        IMAGE => BufferKind::Image,
        FILES => BufferKind::Files,
        _ => BufferKind::Mixed,
    }
}

/// Общий буфер этой машины: именно с ним работают Cmd+C и Cmd+V.
fn general() -> Retained<NSPasteboard> {
    NSPasteboard::generalPasteboard()
}

/// Имена типов, заявленные в буфере сейчас. Пустой список от системы — «типов нет», а не «ошибка».
fn type_names(pb: &NSPasteboard) -> Vec<String> {
    let Some(types) = pb.types() else {
        return Vec::new();
    };
    types.iter().map(|name| name.to_string()).collect()
}

/// Байты одного типа; `None` — тип заявлен, но данных владелец не отдаёт.
fn read_bytes(pb: &NSPasteboard, name: &str) -> Option<Vec<u8>> {
    let kind = NSString::from_str(name);
    pb.dataForType(&kind).map(|data| data.to_vec())
}

/// Строка из первого текстового имени, которое буфер отдаёт.
fn read_text(pb: &NSPasteboard, listed: &[String]) -> Option<String> {
    PLAIN_TEXT_NAMES
        .iter()
        .filter(|name| listed.iter().any(|found| found == *name))
        .find_map(|name| {
            let kind = NSString::from_str(name);
            pb.stringForType(&kind).map(|text| text.to_string())
        })
}

/// Буфер обмена текущего пользователя.
///
/// `wait_rounds`/`pause` — окно ожидания ответа на Cmd+C; `backup` — снятые пары «имя типа →
/// байты»; `change` — `changeCount` последнего взгляда, он же отправная точка для `wait_change`.
pub struct MacClipboard {
    wait_rounds: u32,
    pause: Duration,
    backup: Vec<(String, Vec<u8>)>,
    /// Тип буфера на момент снимка: по нему пишем в журнал, чем именно рискуем.
    backup_kind: BufferKind,
    /// Отличает «снимок пуст, потому что буфер пуст» от «снимок никто не делал».
    snapshot_taken: bool,
    change: Option<isize>,
}

impl Default for MacClipboard {
    fn default() -> Self {
        Self {
            // Живой ответ приложения здесь не измерить: нужны фокус и настоящая клавиатура, поэтому
            // окно унаследовано с Windows и помечено на сверку в Этапе 5 — 16 опросов по 25 мс дают
            // до 400 мс. Самого пастборда это касается слабо: чужая запись видна через 0.27–0.34 мс
            // после выхода писавшего процесса (замер `.sandbox/pb-latency.m`, 5 прогонов).
            wait_rounds: 16,
            pause: Duration::from_millis(25),
            backup: Vec::new(),
            backup_kind: BufferKind::Empty,
            snapshot_taken: false,
            change: None,
        }
    }
}

impl MacClipboard {
    pub fn new() -> Self {
        Self::default()
    }

    /// Прочитать байты типа по имени: для журнала и для диагностики, чем именно мы рискуем.
    pub fn read_named(&self, name: &str) -> Option<Vec<u8>> {
        read_bytes(&general(), name)
    }

    /// Положить несколько типов сразу. Конвейер пишет один текст; это нужно тестам и probe-режиму,
    /// чтобы проверить возврат картинки и файлов на настоящем буфере, а не на подставном.
    pub fn set_types(&mut self, items: &[(&str, &[u8])]) -> Result<(), BackendError> {
        let pb = general();
        // Ноль означает, что владение буфером нам не отдали: писать поверх чужого содержимого нельзя.
        if pb.clearContents() == 0 {
            return Err(BackendError::Clipboard(
                "очистка не удалась: clearContents вернул 0".into(),
            ));
        }
        for (name, bytes) in items {
            let kind = NSString::from_str(name);
            // Текст пишем строкой: система сама выводит дубликаты и производные типы, как это
            // делает любое приложение. Байты при этом те же UTF-8 (замер `.sandbox/pb-write.m`).
            let ok = if is_plain_text(name) {
                let text = NSString::from_str(std::str::from_utf8(bytes).unwrap_or(""));
                pb.setString_forType(&text, &kind)
            } else {
                pb.setData_forType(Some(&NSData::with_bytes(bytes)), &kind)
            };
            if !ok {
                return Err(BackendError::Clipboard(format!(
                    "запись типа «{name}» не удалась"
                )));
            }
        }
        self.change = Some(pb.changeCount());
        Ok(())
    }
}

impl Clipboard for MacClipboard {
    fn peek(&mut self) -> Result<Peek, BackendError> {
        let pb = general();
        let listed = type_names(&pb);
        let kind = buffer_kind(&listed);
        let text = read_text(&pb, &listed);
        let extra = listed
            .iter()
            .filter(|name| !is_plain_text(name))
            .cloned()
            .collect();
        self.change = Some(pb.changeCount());
        Ok(Peek {
            text,
            extra,
            // Метки «строка целиком» на macOS не измерена — см. шапку модуля.
            whole_line: false,
            kind,
        })
    }

    /// Снять байты всех типов. Что не отдалось, уходит в `lost`, и только потеря содержимого
    /// (`lost_content`) останавливает конвейер.
    fn snapshot(&mut self) -> Result<Backup, BackendError> {
        self.backup.clear();
        self.backup_kind = BufferKind::Empty;
        self.snapshot_taken = true;
        let pb = general();
        let listed = type_names(&pb);
        let kind = buffer_kind(&listed);
        let mut captured = Vec::new();
        let mut lost = Vec::new();
        for name in listed {
            match read_bytes(&pb, &name) {
                Some(bytes) => {
                    self.backup.push((name.clone(), bytes));
                    captured.push(name);
                }
                None => lost.push(name),
            }
        }
        let lost_content: Vec<String> = lost
            .iter()
            .filter(|name| is_content_name(name))
            .cloned()
            .collect();
        self.backup_kind = kind;
        self.change = Some(pb.changeCount());
        Ok(Backup {
            captured,
            lost,
            lost_content,
            kind,
        })
    }

    /// Вернуть все типы, снятые [`MacClipboard::snapshot`], и проверить, что они действительно на
    /// месте: `setData:forType:` отвечает `YES` и на тип, который система потом не отдаст.
    fn restore(&mut self) -> Result<(), BackendError> {
        if !self.snapshot_taken {
            return Ok(());
        }
        let snapshot = self.backup.clone();
        let pb = general();
        let mut failed = Vec::new();
        if pb.clearContents() == 0 {
            failed.push("очистка не удалась: clearContents вернул 0".to_string());
        } else {
            for (name, bytes) in &snapshot {
                let kind = NSString::from_str(name);
                if !pb.setData_forType(Some(&NSData::with_bytes(bytes)), &kind) {
                    failed.push(format!("{name}: setData:forType: не принял"));
                }
            }
            let present = type_names(&pb);
            for (name, bytes) in &snapshot {
                if !present.iter().any(|found| found == name) {
                    failed.push(format!("{name} пропал после записи"));
                } else if read_bytes(&pb, name).as_deref() != Some(bytes.as_slice()) {
                    failed.push(format!("{name} вернулся другими байтами"));
                }
            }
        }
        self.change = Some(pb.changeCount());
        if failed.is_empty() {
            Ok(())
        } else {
            Err(BackendError::Clipboard(format!(
                "восстановление буфера типа «{}» не полное: {}",
                self.backup_kind.label(),
                failed.join("; ")
            )))
        }
    }

    /// Заменить всё содержимое одним текстом: `clearContents` плюс одна строка.
    fn set_text(&mut self, text: &str) -> Result<(), BackendError> {
        let pb = general();
        if pb.clearContents() == 0 {
            return Err(BackendError::Clipboard(
                "очистка не удалась: clearContents вернул 0".into(),
            ));
        }
        let kind = NSString::from_str("public.utf8-plain-text");
        let value = NSString::from_str(text);
        let ok = pb.setString_forType(&value, &kind);
        self.change = Some(pb.changeCount());
        if ok {
            return Ok(());
        }
        let preview: String = text.chars().take(20).collect();
        Err(BackendError::Clipboard(format!(
            "запись текста не удалась: setString:forType: вернул false для «{preview}»"
        )))
    }

    /// Ждать, пока буфер станет другим: по тексту ИЛИ по `changeCount`. Второй признак нужен ровно
    /// для одного случая — приложение скопировало тот же текст, что уже лежал.
    fn wait_change(&mut self, before: &Option<String>) -> Result<Option<Peek>, BackendError> {
        let start = self.change;
        for round in 0..self.wait_rounds {
            let now = self.peek()?;
            let counter_moved = start.is_some_and(|seen| self.change != Some(seen));
            if now.text != *before || counter_moved {
                return Ok(Some(now));
            }
            if round + 1 < self.wait_rounds {
                sleep(self.pause);
            }
        }
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::{
        IMAGE_NAMES, MacClipboard, PLAIN_TEXT_NAMES, buffer_kind, is_content_name, is_plain_text,
    };
    use std::time::Duration;
    use switch_core::clipboard::{Backup, BufferKind, Clipboard};

    /// Пастборд один на всю машину, а тесты пишут в него из разных потоков одного прогона.
    static PASTEBOARD_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn lock_pasteboard() -> std::sync::MutexGuard<'static, ()> {
        // Отравленный замок — это упавший предыдущий тест; буфер мы всё равно возвращаем, поэтому
        // продолжаем, а не паникуем повторно.
        PASTEBOARD_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|name| name.to_string()).collect()
    }

    fn all_names(backup: &Backup) -> Vec<String> {
        backup
            .captured
            .iter()
            .chain(backup.lost.iter())
            .cloned()
            .collect()
    }

    /// Минимальный валидный PNG 1x1 — тестовый вектор, а не «данные пользователя».
    fn png() -> Vec<u8> {
        vec![
            0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48,
            0x44, 0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00,
            0x00, 0x1f, 0x15, 0xc4, 0x89, 0x00, 0x00, 0x00, 0x0a, 0x49, 0x44, 0x41, 0x54, 0x78,
            0x9c, 0x63, 0x00, 0x01, 0x00, 0x00, 0x05, 0x00, 0x01, 0x0d, 0x0a, 0x2d, 0xb4, 0x00,
            0x00, 0x00, 0x00, 0x49, 0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
        ]
    }

    #[test]
    fn kind_comes_from_the_name_list_only() {
        assert_eq!(buffer_kind(&[]), BufferKind::Empty);
        assert_eq!(
            buffer_kind(&names(&["public.utf8-plain-text", "public.rtf"])),
            BufferKind::Text,
            "rich text — содержимое, но типа оно не меняет"
        );
        assert_eq!(
            buffer_kind(&names(&["public.png", "public.tiff"])),
            BufferKind::Image
        );
        assert_eq!(
            buffer_kind(&names(&["public.file-url", "NSFilenamesPboardType"])),
            BufferKind::Files
        );
        assert_eq!(
            buffer_kind(&names(&["public.utf8-plain-text", "public.png"])),
            BufferKind::Mixed
        );
    }

    #[test]
    fn unknown_names_are_not_content() {
        // Динамические типы система выводит сама, и по одному имени непонятно, какое содержимое за
        // ними стоит. Их потеря конвейер не останавливает — как служебные метки на Windows.
        assert!(!is_content_name("dyn.ah62d4rv4gu8y6y4grf0gn5xbrzw1gydcr7u1e3cytf2gn"));
        assert!(!is_content_name("QEX Switch Probe"));
        assert!(is_content_name("com.apple.WebKit.WebArchive"));
        assert!(is_content_name("public.file-url"));
        assert!(is_plain_text("NSStringPboardType"));
        assert!(!is_plain_text("public.url"));
        assert!(IMAGE_NAMES.contains(&"Apple PNG pasteboard type"));
        assert!(PLAIN_TEXT_NAMES.contains(&"public.utf8-plain-text"));
    }

    /// Критерий Этапа 4: картинка и файлы возвращаются после того, как мы переписали текст.
    /// Проверка на настоящем буфере этой машины — именно его использует конвейер.
    #[test]
    fn image_and_files_survive_our_text_replacement() {
        let _guard = lock_pasteboard();
        let mut cb = MacClipboard::new();
        let picture = png();
        let url = b"file:///etc/hosts".to_vec();
        cb.set_types(&[
            ("public.utf8-plain-text", "слово".as_bytes()),
            ("public.png", &picture),
            ("public.file-url", &url),
        ])
        .expect("положить текст, PNG и файл в буфер");

        let backup = cb.snapshot().expect("снимок");
        assert_eq!(backup.kind, BufferKind::Mixed, "{:?}", all_names(&backup));
        assert!(backup.lost.is_empty(), "потеряно: {:?}", backup.lost);

        cb.set_text("ПЕРЕКОДИРОВАНО").expect("замена текста");
        let mid = cb.peek().expect("взгляд после вставки");
        assert_eq!(mid.text.as_deref(), Some("ПЕРЕКОДИРОВАНО"));
        assert!(
            !mid.extra.iter().any(|name| name == "public.png"),
            "картинка не должна пережить очистку: {:?}",
            mid.extra
        );

        cb.restore().expect("вернуть буфер");
        let after = cb.peek().expect("взгляд после возврата");
        assert_eq!(after.text.as_deref(), Some("слово"));
        assert_eq!(after.kind, BufferKind::Mixed);
        assert_eq!(
            cb.read_named("public.png").as_deref(),
            Some(picture.as_slice()),
            "байты картинки изменились"
        );
        assert_eq!(cb.read_named("public.file-url").as_deref(), Some(url.as_slice()));
    }

    /// Тот самый случай, который текстом не поймать: скопировали ровно то, что уже лежало.
    #[test]
    fn same_text_written_again_counts_as_change() {
        let _guard = lock_pasteboard();
        let mut cb = MacClipboard::new();
        cb.set_text("повтор").expect("первая запись");
        let before = cb.peek().expect("взгляд").text;
        assert_eq!(before.as_deref(), Some("повтор"));
        // «Чужое» приложение пишет через отдельный экземпляр: счётчик нашего взгляда при этом не
        // обновляется — именно так это выглядит в конвейере, где между снимком и опросом буфер
        // трогаем не мы.
        MacClipboard::new().set_text("повтор").expect("такая же запись");
        let changed = cb
            .wait_change(&before)
            .expect("опрос не падает")
            .expect("changeCount обязан поймать повторную запись того же текста");
        assert_eq!(changed.text.as_deref(), Some("повтор"));
    }

    /// Никакого изменения — и никакого ложного «выделение есть».
    #[test]
    fn wait_change_gives_up_without_inventing_a_selection() {
        let _guard = lock_pasteboard();
        let mut cb = MacClipboard::new();
        cb.set_text("тишина").expect("запись");
        let before = cb.peek().expect("взгляд").text;
        // Окно ожидания уменьшаем на месте: тест не должен спать секундами.
        cb.wait_rounds = 3;
        cb.pause = Duration::from_millis(5);
        assert!(cb.wait_change(&before).expect("опрос не падает").is_none());
    }

    /// Взгляд ничего не меняет: ни типы, ни счётчик.
    #[test]
    fn peek_does_not_touch_the_pasteboard() {
        let _guard = lock_pasteboard();
        let mut cb = MacClipboard::new();
        cb.set_text("взгляд").expect("запись");
        assert_eq!(cb.peek().expect("первый взгляд"), cb.peek().expect("второй взгляд"));
    }

    /// Без снимка возвращать нечего: молчаливый отказ, а не стирание чужого буфера.
    #[test]
    fn restore_without_snapshot_is_a_no_op() {
        let _guard = lock_pasteboard();
        let mut cb = MacClipboard::new();
        cb.set_text("осталось как было").expect("запись");
        let mut fresh = MacClipboard::new();
        assert!(!fresh.snapshot_taken);
        fresh.restore().expect("без снимка ничего не делаем");
        assert_eq!(
            fresh.peek().unwrap().text.as_deref(),
            Some("осталось как было")
        );
    }
}
