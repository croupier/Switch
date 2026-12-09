//! Буфер обмена Win32: чтение, запись и **полный снимок** содержимого.
//!
//! Снимок нужен для шага 1.1 утверждённой схемы: мы вставляем перекодированный текст чужому окну и
//! обязаны вернуть буфер таким, каким он был. Поэтому копируем байты всех форматов, а не только
//! текста: браузер вместе с `CF_UNICODETEXT` кладёт `HTML Format` и `Rich Text Format`, проводник —
//! `CF_HDROP` со списком файлов. Раньше наличие чужого формата было поводом отказаться, и это
//! ломало перекодировку именно в тех программах, где она нужна (см. журнал `app\switch.log`
//! от 16:44: «в буфере не только текст (HTML Format, …)»).
//!
//! Что важно знать про эти Win32-вызовы (для читателя, который Rust знает слабее, чем Windows API):
//!
//! * Вызовы помечены `unsafe`: мы передаём сырые указатели и блоки памяти, границы — на нас.
//!   В редакторе 2024 года этого мало — тело `unsafe fn` тоже требует явного блока `unsafe`,
//!   поэтому он есть в каждом помощнике ниже.
//! * Блок, переданный в [`SetClipboardData`], после вызова принадлежит системе: освобождать его
//!   нельзя, иначе будет двойное освобождение.
//! * [`GetClipboardData`] возвращает готовый блок системы: его только читают
//!   ([`GlobalLock`] → срез → [`GlobalUnlock`]), не меняют и не освобождают.
//! * Приложение может заявить формат, но данные не положить (*delay rendering*):
//!   [`GetClipboardData`] вернёт пустой указатель. Тогда данные просим у владельца через OLE
//!   ([`OleGetClipboard`] → `IDataObject::GetData`) — обязательно с закрытым буфером, потому что
//!   владельцу для отрисовки нужен тот же `OpenClipboard`, который держим мы.

use std::collections::HashMap;
use std::thread::sleep;
use std::time::Duration;

use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL};
use windows::Win32::System::Com::{
    CoInitializeEx, DVASPECT_CONTENT, FORMATETC, STGMEDIUM, TYMED_HGLOBAL,
};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, EnumClipboardFormats, GetClipboardData,
    GetClipboardFormatNameW, OpenClipboard, SetClipboardData,
};
use windows::Win32::System::Memory::{
    GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
};
use windows::Win32::System::Ole::{OleGetClipboard, ReleaseStgMedium};
use windows::core::{Error as WinError, Result as WinResult};

use switch_core::clipboard::{Backup, BufferKind, Clipboard, Peek};
use switch_core::input::BackendError;

/// Старый 8-битный текст. Для нас это тоже текст, поэтому в «прочие форматы» не попадает.
const CF_TEXT: u32 = 1;
const CF_BITMAP: u32 = 2;
const CF_OEMTEXT: u32 = 7;
/// Юникод-текст: то, что читает и пишет почти любое GUI-приложение.
const CF_UNICODETEXT: u32 = 13;
/// CF_HDROP — список файлов, скопированных в проводнике.
const CF_HDROP: u32 = 15;
/// Остальные форматы-содержимое из стандартного набора (значения закреплены WinUser.h).
const CF_METAFILEPICT: u32 = 3;
const CF_DIB: u32 = 8;
const CF_ENHMETAFILE: u32 = 14;
/// «Улучшенный» DIB: те же пиксели, плюс заголовок BITMAPV5HEADER.
const CF_DIBV5: u32 = 17;
/// Tag Image File Format. `WinUser.h` даёт ему 6; 19 — это `CF_MAX`, граница стандартного набора,
/// а не формат. Ошибка стоила того, что настоящий TIFF не попадал ни в «содержимое», ни в тип
/// буфера: картинка в формате TIFF считалась пустотой и затиралась без предупреждения.
const CF_TIFF: u32 = 6;
/// Палитра к 256-цветному растру: это `HPALETTE`, а не блок глобальной памяти.
const CF_PALETTE: u32 = 9;
const CF_DSPBITMAP: u32 = 0x82;
const CF_DSPMETAFILEPICT: u32 = 0x83;
const CF_DSPENHMETAFILE: u32 = 0x8E;
/// Локаль текстовых форматов — служебный спутник текста, а не отдельное содержимое.
const CF_LOCALE: u32 = 16;
/// «Ничего не выбрано»: встречается в списках при формально пустом буфере.
const CF_NULL: u32 = 0;

/// Формат считаем текстовым, если мы умеем его прочесть или он сопровождает текст.
fn is_text_format(id: u32) -> bool {
    matches!(
        id,
        CF_TEXT | CF_OEMTEXT | CF_UNICODETEXT | CF_LOCALE | CF_NULL
    )
}

/// Содержимое, а не служебная метка: без этого формата буфер перестаёт быть тем, что в него
/// положил пользователь.
///
/// Классификация нужна потому, что прочесть удаётся не всё. Зарегистрированные формат-значения
/// (`MSDEVLineSelect`, `VisualStudioEditorOperationsLineCutCopyClipboardTag` у редакторов кода)
/// содержат данные прямо в руке, а не в блоке памяти: `GlobalLock` к ним неприменим, OLE за блоком
/// не отвечает, и вернуть такой формат обратно нельзя — замерено 2026-12-05 зондом
/// `.sandbox/clip/probe.rs`: `SetClipboardData(id, 7)` обрывает процесс с `STATUS_HEAP_CORRUPTION`.
/// Если бы из-за этого конвейер отказывался работать целиком, перекодировка была бы мертва ровно в
/// тех редакторах, для которых её и делают. Битмап, файлы или rich text — другое дело: их потеря
/// необратима и заметна, поэтому по ним останавливаемся.
///
/// Зарегистрированные форматы, которые тоже содержимое: их id выдаются системе динамически, и
/// отличить их можно только по имени.
const CONTENT_NAMES: &[&str] = &["HTML Format", "Rich Text Format", "XML Spreadsheet"];

fn is_content_format(id: u32, name: &str) -> bool {
    matches!(
        id,
        // Текст и его старые варианты.
        CF_TEXT | CF_OEMTEXT | CF_UNICODETEXT
        // Растровые и векторные картинки, палитра, TIFF.
        | CF_BITMAP | CF_METAFILEPICT | CF_DIB | CF_DIBV5 | CF_ENHMETAFILE | CF_TIFF
        // Файлы из проводника и «отложенные» варианты картинок от приложений.
        | CF_HDROP | CF_DSPBITMAP | CF_DSPMETAFILEPICT | CF_DSPENHMETAFILE
    ) || CONTENT_NAMES.contains(&name)
}

/// Форматы, чья «ручка» — не блок глобальной памяти, а объект Windows или указатель на структуру OLE.
///
/// `GlobalLock`/`GlobalSize` к ним неприменимы: вызов на `HBITMAP`, `HENHMETAFILE` или `HPALETTE`
/// портит кучу и обрывает процесс без паники. Замерено 2026-12-05 (`.sandbox/npp/live7.log` +
/// `.sandbox/wer.txt`): снимок экрана, положенный .NET-приложением (`DataObject`,
/// `System.Drawing.Bitmap`, `CF_BITMAP`, `Ole Private Data`), дал в слушателе `Application Error`,
/// исключение `0xc0000374` (`STATUS_HEAP_CORRUPTION`) в `ntdll.dll` ровно на шаге снимка буфера.
/// `CF_PALETTE` (9) в том же списке: палитра кладётся рядом с 256-цветным растром, и это `HPALETTE`.
const OBJECT_HANDLE_NAMES: &[&str] = &["DataObject", "Ole Private Data"];

fn is_object_handle(id: u32, name: &str) -> bool {
    matches!(id, CF_BITMAP | CF_ENHMETAFILE | CF_PALETTE) || OBJECT_HANDLE_NAMES.contains(&name)
}

/// Доверять ли пустому перечню форматов.
///
/// `EnumClipboardFormats` отвечает 0 и когда форматов нет, и когда перечисливание сорвалось: само по
/// себе число ни о чём не говорит. Второй сигнал — тип буфера, который [`WinClipboard::peek`] посчитал
/// отдельным открытым сеансом: если он содержимое видел, пустой перечень позже — сбой, а не пустота.
fn empty_listing_is_honest(seen: BufferKind) -> bool {
    seen == BufferKind::Empty
}

/// Зарегистрированные имена растровых форматов: стандартного id у них нет, отличить можно только
/// по имени (PNG в буфере — обычное дело для браузеров и мессенджеров).
const IMAGE_NAMES: &[&str] = &["PNG"];
/// Имена списка файлов, кроме стандартного `CF_HDROP`: проводник и некоторые приложения кладут
/// дескрипторы и имена отдельными форматами.
const FILE_NAMES: &[&str] = &[
    "FileGroupDescriptor",
    "FileGroupDescriptorW",
    "FileName",
    "FileNameW",
];

/// Тип содержимого буфера по одному только перечню форматов.
///
/// Считается **до** чтения байт и определяет, чем восстанавливать буфер: текст возвращаем текстом,
/// картинку — блоками `CF_DIB`/`CF_DIBV5` (битмап-ручку не копируем намеренно), файлы — блоком
/// `CF_HDROP`. Локаль и `CF_NULL` в счёт не идут: они спутники текста и сами по себе тип не меняют.
fn buffer_kind(listed: &[(u32, String)]) -> BufferKind {
    // Три независимых признака собираем в биты: по ним видно, что содержимого больше одного вида.
    const TEXT: u8 = 1;
    const IMAGE: u8 = 2;
    const FILES: u8 = 4;
    let mut kinds = 0u8;
    for (id, name) in listed {
        let id = *id;
        if matches!(id, CF_TEXT | CF_OEMTEXT | CF_UNICODETEXT) {
            kinds |= TEXT;
        }
        if matches!(
            id,
            CF_BITMAP
                | CF_METAFILEPICT
                | CF_DIB
                | CF_DIBV5
                | CF_ENHMETAFILE
                | CF_TIFF
                | CF_DSPBITMAP
                | CF_DSPMETAFILEPICT
                | CF_DSPENHMETAFILE
        ) || IMAGE_NAMES.contains(&name.as_str())
        {
            kinds |= IMAGE;
        }
        if id == CF_HDROP || FILE_NAMES.contains(&name.as_str()) {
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

/// Метки «скопирована строка целиком, выделения не было».
///
/// Это не содержимое, а служебная запись редактора: по ней приложение, вставляющее буфер, понимает,
/// что текст был скопирован без выделения и вставлять его надо новой строкой, а не в каретку.
///
/// Замер 2026-12-05 (`.sandbox/npp/live4.log` и `.sandbox/npp/live5.log`, окно Notepad++ на файле
/// `мама123fff\r\nabcdef`):
/// * Ctrl+C без выделения → буфер `мама123fff\r\n` (12 символов, строка с переводом), и оба тега
///   в перечислении есть;
/// * Ctrl+C с выделением Home+Shift+End → буфер `мама123fff` (10 символов), тегов нет;
/// * Ctrl+C с выделением Shift+Down (то есть целая строка вместе с переводом выделена осознанно) →
///   буфер те же 12 символов, но тегов НЕТ. Значит тег привязан именно к отсутствию выделения, а не
///   к тому, что скопирована строка с концом строки.
///
/// Прочесть сами метки нельзя (`.sandbox/npp/live6.log`): `GetClipboardData(id)` для обеих отвечает
/// нулём с ошибкой 6 (`ERROR_INVALID_HANDLE`), хотя в перечислении форматы стоят, а отрисовки через
/// OLE не приходит. Отдельно зонд `.sandbox/clip/probe.rs` показал, что обратно в буфер такое не
/// положить: `SetClipboardData(id, 7)` обрывает процесс с `STATUS_HEAP_CORRUPTION`. Поэтому метки
/// игнорируем как содержимое (см. [`is_content_format`]) и используем только как односторонний
/// признак: пришли — выделения не было, вставку не делаем.
const LINE_COPY_MARKERS: &[&str] = &[
    "MSDEVLineSelect",
    "VisualStudioEditorOperationsLineCutCopyClipboardTag",
];

fn is_line_copy_marker(name: &str) -> bool {
    LINE_COPY_MARKERS.contains(&name)
}

/// Одна строка чтения буфера: `(id формата, имя, байты блока)`. `None` в байтах — формат заявлен,
/// но данных в этот момент не отдал: такие мы потом просим через OLE.
type FormatRead = (u32, String, Option<Vec<u8>>);

/// Открытый сеанс буфера: закрывает его при выходе из области видимости.
///
/// Создаётся только через [`WinClipboard::session`] — иначе легко забыть `close` на ветке отказа.
struct Session<'a> {
    owner: &'a WinClipboard,
}

impl Drop for Session<'_> {
    fn drop(&mut self) {
        self.owner.close();
    }
}

/// Буфер обмена текущего пользователя.
///
/// `tries`/`pause` — сколько ждать освобождения буфера, `wait_rounds` — сколько раз опросить его в
/// ожидании ответа на Ctrl+C. `backup` — снятый снимок: пары «id формата → байты блока». Он живёт
/// внутри структуры, потому что `dyn Clipboard` не может носить платформенный тип наружу.
pub struct WinClipboard {
    tries: u32,
    pause: Duration,
    wait_rounds: u32,
    backup: Vec<(u32, Vec<u8>)>,
    /// Тип буфера **на момент снимка** — по нему `restore` решает, чем именно возвращать содержимое.
    backup_kind: BufferKind,
    /// Тип буфера по последнему `peek` — независимое свидетельство, что содержимое там было. Нужно
    /// затем, чтобы отличить «буфер правда пуст» от сорванного перечисления (см.
    /// [`WinClipboard::list_formats`]).
    seen_kind: BufferKind,
    /// Отличает «снимок пуст, потому что буфер пуст» от «снимок никто не делал».
    snapshot_taken: bool,
}

impl Default for WinClipboard {
    fn default() -> Self {
        Self {
            // Буфер делённый: браузер, проводник и «история Clipboard» держат его десятками
            // миллисекунд. 20 попыток по 15 мс = до 300 мс ожидания, и это всё ещё быстрее, чем
            // нажать хоткей второй раз.
            tries: 20,
            pause: Duration::from_millis(15),
            wait_rounds: 16,
            backup: Vec::new(),
            backup_kind: BufferKind::Empty,
            seen_kind: BufferKind::Empty,
            snapshot_taken: false,
        }
    }
}

impl WinClipboard {
    pub fn new() -> Self {
        Self::default()
    }

    /// Открыть буфер и закрыть его в `Drop` (пункт 2.2 аудита 2026-12-06 про страховку RAII).
    ///
    /// Все `?` в методах ниже стоят до открытия, и всё же полагаться на порядок строк в каждом
    /// новом методе — значит однажды оставить буфер открытым: паника между `open()` и `close()`
    /// держит буфер занятым до выхода процесса, а это ломает чужой Ctrl+C у человека, который про
    /// нашу программу ничего не знает.
    fn session(&self) -> Result<Session<'_>, BackendError> {
        self.open()?;
        Ok(Session { owner: self })
    }

    /// Открыть буфер с повторами: конкурент (проводник, браузер) держит его доли секунды.
    ///
    /// Окно-владелец берём у [`crate::window`] — с `NULL` Windows не кому считать владельцем, и
    /// записанные без ошибки данные теряются (замерено тестами 2026-12-05, подробности там).
    /// Поэтому отказ окна не повод для повторов и не повод садиться на `NULL`: он прерывает
    /// попытку с причиной (пункт 2.13 аудита 2026-12-08).
    fn open(&self) -> Result<(), BackendError> {
        let owner = crate::window::owner().map_err(|reason| {
            BackendError::Clipboard(format!("окно-владелец буфера не создано: {reason}"))
        })?;
        let tries = self.tries.max(1);
        let mut last = WinError::empty();
        for attempt in 0..tries {
            // SAFETY: hwnd валиден и живёт до выхода процесса: окно мы не уничтожаем.
            match unsafe { OpenClipboard(Some(owner)) } {
                Ok(()) => return Ok(()),
                Err(err) => {
                    last = err;
                    // После последней попытки пауза не нужна: отказ уходит наружу сразу (§7 аудита
                    // 2026-12-08). На заблокированной станции исчерпание стоило 340 мс, из них
                    // 300 — двадцать пауз по 15 мс; одна лишняя пауза — это +15 мс впустую.
                    if attempt + 1 < tries {
                        sleep(self.pause);
                    }
                }
            }
        }
        Err(BackendError::Clipboard(format!(
            "буфер занят ({tries} попыток по {} мс): {last}",
            self.pause.as_millis()
        )))
    }

    fn close(&self) {
        // Ошибка закрытия нам не мешает: либо мы его не держали, либо уже закрыли.
        // SAFETY: парный вызов к успешно открытому буферу.
        let _ = unsafe { CloseClipboard() };
    }

    /// Все id форматов, заявленных в буфере. Вызывать только с открытым буфером.
    unsafe fn format_ids() -> Vec<u32> {
        // SAFETY: перебор форматов разрешён на открытом буфере; 0 — начало списка и признак конца.
        unsafe {
            let mut ids = Vec::new();
            let mut id = EnumClipboardFormats(0);
            while id != 0 {
                ids.push(id);
                id = EnumClipboardFormats(id);
            }
            ids
        }
    }

    /// Человекочитаемое имя формата: зарегистрированные дают имя, встроенные — только номер.
    unsafe fn format_name(id: u32) -> String {
        // SAFETY: массив на стеке принадлежит нам, длину считаем сами.
        unsafe {
            let mut buffer = [0u16; 256];
            let len = GetClipboardFormatNameW(id, &mut buffer);
            if len > 0 {
                return String::from_utf16_lossy(&buffer[..len as usize]);
            }
            match id {
                CF_UNICODETEXT => "CF_UNICODETEXT",
                CF_TEXT => "CF_TEXT",
                CF_OEMTEXT => "CF_OEMTEXT",
                CF_LOCALE => "CF_LOCALE",
                CF_NULL => "CF_NULL",
                CF_HDROP => "CF_HDROP",
                CF_BITMAP => "CF_BITMAP",
                // Стандартные id система именем не подписывает (замер зонда
                // `dib_backup_brings_the_bitmap_handle_back`): без этих строк в журнале было бы
                // «формат #8» вместо понятного `CF_DIB`.
                CF_METAFILEPICT => "CF_METAFILEPICT",
                CF_DIB => "CF_DIB",
                CF_ENHMETAFILE => "CF_ENHMETAFILE",
                CF_DIBV5 => "CF_DIBV5",
                CF_TIFF => "CF_TIFF",
                CF_PALETTE => "CF_PALETTE",
                _ => return format!("формат #{id}"),
            }
            .to_string()
        }
    }

    /// Копия блока глобальной памяти в наши байты. `None` — блок закрыт или нулевой.
    unsafe fn copy_block(block: HGLOBAL) -> Option<Vec<u8>> {
        // SAFETY: блок выдан системой этому процессу: читаем и сразу отпускаем.
        unsafe {
            if block.0.is_null() {
                return None;
            }
            let raw = GlobalLock(block) as *const u8;
            if raw.is_null() {
                let _ = GlobalUnlock(block);
                return None;
            }
            let size = GlobalSize(block);
            let bytes = std::slice::from_raw_parts(raw, size).to_vec();
            let _ = GlobalUnlock(block);
            Some(bytes)
        }
    }

    /// Прочитать один формат. `None` — данных в буфере для него нет (отложенная отрисовка или
    /// отказ), либо ручка не является блоком памяти: такие форматы не трогаем вовсе, см.
    /// [`is_object_handle`].
    unsafe fn copy_format(id: u32, name: &str) -> Option<Vec<u8>> {
        if is_object_handle(id, name) {
            return None;
        }
        // SAFETY: буфер открыт этим потоком.
        unsafe {
            let handle = GetClipboardData(id).ok()?;
            Self::copy_block(HGLOBAL(handle.0))
        }
    }

    /// То же, но для теста: сам открывает буфер с повторами и закрывает, чтобы сравнить байты после
    /// восстановления. Публичному коду это не нужно — там буфер уже открыт вызывающим.
    ///
    /// Повторы обязательны: замерено, что чужой процесс держит буфер в момент проверки и
    /// однократный `OpenClipboard` отвечает `ERROR_ACCESS_DENIED (0x80070005)`.
    #[cfg(test)]
    fn read_back(&self, id: u32) -> Option<Vec<u8>> {
        let session = self.session().expect("открытие буфера для проверки");
        // SAFETY: буфер открыт этим потоком.
        let bytes = unsafe { Self::copy_format(id, &Self::format_name(id)) };
        drop(session);
        bytes
    }

    /// Положить байты в буфер под своим id. Вызывать только с открытым (и очищенным) буфером.
    unsafe fn put_bytes(id: u32, bytes: &[u8]) -> WinResult<()> {
        // SAFETY: блок аллоцируем ровно под копию; после успешного SetClipboardData он принадлежит
        // системе, и трогать его нельзя. До этого момента блок наш, и любая ветка отказа обязана его
        // освободить (пункт 2.2 аудита 2026-12-06): раньше `SetClipboardData(...)?` выходил из функции
        // с висящим блоком — по утечке на каждую неудачную запись формата. Отказы не редкость:
        // конкурент держит буфер, и `EmptyClipboard` тогда отвечает отказом.
        unsafe {
            let block = GlobalAlloc(GMEM_MOVEABLE, bytes.len())?;
            let dst = GlobalLock(block) as *mut u8;
            if dst.is_null() {
                let _ = GlobalUnlock(block);
                let _ = GlobalFree(Some(block));
                return Err(WinError::from_thread());
            }
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), dst, bytes.len());
            let _ = GlobalUnlock(block);
            if let Err(err) = SetClipboardData(id, Some(HANDLE(block.0))) {
                // Освобождать можно только нашего блока: при успехе он уже принадлежит буферу.
                let _ = GlobalFree(Some(block));
                return Err(err);
            }
            Ok(())
        }
    }

    /// Строка из блока `CF_UNICODETEXT`: UTF-16 little-endian, завершающиеся нули отбрасываем.
    fn utf16_text(bytes: &[u8]) -> Option<String> {
        // Разбор по байтам, а не срез по `u16`: `bytes` приходит из `Vec<u8>` с выравниванием 1,
        // а `u16` требует 2, и `from_raw_parts` с таким адресом формально UB (пункт 10 раздела 3
        // аудита 2026-12-08). Блок `GlobalLock` выровнен, но полагаться на это код не обязан.
        let units: Vec<u16> = bytes
            .as_chunks::<{ size_of::<u16>() }>()
            .0
            .iter()
            .map(|pair| u16::from_le_bytes(*pair))
            .collect();
        let text = String::from_utf16_lossy(&units)
            .trim_end_matches('\0')
            .to_string();
        (!text.is_empty()).then_some(text)
    }

    /// Прочитать `CF_UNICODETEXT`. Вызывать только с открытым буфером.
    unsafe fn read_text() -> Option<String> {
        // SAFETY: буфер открыт этим же потоком.
        unsafe {
            Self::copy_format(CF_UNICODETEXT, "CF_UNICODETEXT")
                .and_then(|bytes| Self::utf16_text(&bytes))
        }
    }

    /// Положить текст в уже открытый буфер: UTF-16 с завершающим нулём, как требует формат.
    unsafe fn write_text(text: &str) -> WinResult<()> {
        let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
        let mut bytes = Vec::with_capacity(wide.len() * size_of::<u16>());
        for unit in &wide {
            bytes.extend_from_slice(&unit.to_le_bytes());
        }
        // SAFETY: буфер открыт этим потоком.
        unsafe { Self::put_bytes(CF_UNICODETEXT, &bytes) }
    }

    /// Записать набор форматов целиком, заменив всё содержимое. Нужен тестам, которые изображают
    /// «копирование из браузера»: текст плюс `HTML Format` плюс свой формат.
    #[cfg(test)]
    fn set_formats(&mut self, items: &[(u32, Vec<u8>)]) -> Result<(), BackendError> {
        let session = self.session()?;
        // SAFETY: буфер открыт этим потоком.
        let failed = unsafe {
            let mut failed = Vec::new();
            if let Err(err) = EmptyClipboard() {
                failed.push(format!("очистка не удалась: {err}"));
            } else {
                for (id, bytes) in items {
                    if let Err(err) = Self::put_bytes(*id, bytes) {
                        failed.push(format!("{}: {err}", Self::format_name(*id)));
                    }
                }
            }
            failed
        };
        drop(session);
        if failed.is_empty() {
            Ok(())
        } else {
            Err(BackendError::Clipboard(format!(
                "запись форматов не удалась: {}",
                failed.join("; ")
            )))
        }
    }

    /// Зарегистрировать формат по имени — так в буфере появляются `HTML Format` и прочие чужие.
    #[cfg(test)]
    fn register(name: &str) -> u32 {
        use windows::core::PCWSTR;
        let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
        // SAFETY: строка UTF-16 с нулём живёт до конца вызова.
        unsafe {
            windows::Win32::System::DataExchange::RegisterClipboardFormatW(PCWSTR(wide.as_ptr()))
        }
    }

    /// Попросить владельца буфера отрисовать задержанные форматы. Буфер держим закрытым: иначе
    /// `SetClipboardData` внутри приложения не сможет его открыть.
    ///
    /// Возвращает только то, что реально удалось прочесть. Чего не хватает в ответе, тот формат
    /// считать нечем — вызывающий заносит его в `lost`.
    unsafe fn render_pending(ids: &[u32]) -> HashMap<u32, Vec<u8>> {
        let mut got = HashMap::new();
        // SAFETY: OleGetClipboard не требует открытого буфера.
        let Ok(object) = (unsafe { OleGetClipboard() }) else {
            return got;
        };
        for &id in ids {
            let format = FORMATETC {
                cfFormat: id as u16,
                ptd: std::ptr::null_mut(),
                dwAspect: DVASPECT_CONTENT.0,
                lindex: -1,
                // Просим только блок памяти: битмапы и метафайлы в байты не разворачиваются.
                tymed: TYMED_HGLOBAL.0 as u32,
            };
            let medium = match unsafe { object.GetData(&format) } {
                Ok(medium) => medium,
                Err(_) => continue,
            };
            // take_medium обязателен в любом случае: он вызывает ReleaseStgMedium, иначе блок
            // памяти владельца останется висеть в нашем процессе.
            if let Some(bytes) = unsafe { Self::take_medium(&medium) } {
                got.insert(id, bytes);
            }
        }
        got
    }

    /// Забрать байты из [`STGMEDIUM`] и освободить саму структуру.
    unsafe fn take_medium(medium: &STGMEDIUM) -> Option<Vec<u8>> {
        // SAFETY: переносим владение в локальную копию без клонирования (в структуре лежит
        // ManuallyDrop), затем один раз вызываем ReleaseStgMedium — он снимает и память, и
        // счётчик pUnkForRelease.
        let mut owned = unsafe { std::ptr::read(medium) };
        let bytes = if owned.tymed == TYMED_HGLOBAL.0 as u32 {
            unsafe { Self::copy_block(owned.u.hGlobal) }
        } else {
            None
        };
        unsafe { ReleaseStgMedium(&mut owned) };
        bytes
    }

    /// Инициализировать COM этого потока для `OleGetClipboard`.
    ///
    /// Без этого вызова OLE-путь возвращает `CO_E_NOTINITIALIZED`, и все форматы с отложенной
    /// отрисовкой ушли бы в `lost` — конвейер отказался бы перекодировать выделение в браузере.
    /// Повторный вызов на уже инициализированном потоке возвращает ошибку — это нормально,
    /// `CoUninitialize` мы не зовём: поток слушателя живёт до выхода процесса.
    fn ensure_com() {
        use windows::Win32::System::Com::COINIT_APARTMENTTHREADED;
        // SAFETY: вызов идемпотентен по смыслу: либо инициализирует поток, либо говорит, что уже
        // инициализирован.
        let _ = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
    }

    /// Один открытый сеанс: имена и байты уже перечисленных форматов. `None` в третьей колонке —
    /// формат заявлен, но данных в этот момент не отдал (отложенная отрисовка) или это ручка-объект,
    /// которую мы не трогаем.
    ///
    /// Пустой результат перечитываем один раз. Это не перестраховка, а замер: на этой машине
    /// (тест `snapshot_keeps_html_and_custom_formats`, 2026-12-05) повторное `OpenClipboard` сразу
    /// после `CloseClipboard` иногда отдавало пустое перечисление, хотя форматы в буфере лежали.
    /// Принять такую пустоту с первого чтения означало бы снять пустой снимок и потом очистить
    /// буфер пользователя вместо его восстановления. Непустой список сомнения не вызывает.
    fn read_blocks(&self, listed: &[(u32, String)]) -> Result<Vec<FormatRead>, BackendError> {
        if listed.is_empty() {
            // Перечитывать нечего: пустой перечень уже разобран в [`WinClipboard::list_formats`].
            return Ok(Vec::new());
        }
        let mut attempt = 0;
        loop {
            let session = self.session()?;
            // SAFETY: буфер открыт этим потоком.
            let read = unsafe {
                listed
                    .iter()
                    .map(|(id, name)| (*id, name.clone(), Self::copy_format(*id, name)))
                    .collect::<Vec<_>>()
            };
            drop(session);
            if !read.is_empty() || attempt >= 1 {
                return Ok(read);
            }
            attempt += 1;
            sleep(self.pause);
        }
    }

    /// Только перечень форматов с именами, без единого обращения к чужим ручкам. Из него считают
    /// [`buffer_kind`] **до** снимка байт: тип решает, что вообще имеет смысл копировать.
    ///
    /// Ошибкой возвращается только один случай: пустой список второй подряд, когда предыдущий `peek`
    /// тип буфера видел. Для конвейера это надежнее «пустого снимка» — последний означал бы, что
    /// позже мы очистим буфер вместо возврата содержимого.
    fn list_formats(&self) -> Result<Vec<(u32, String)>, BackendError> {
        let mut attempt = 0;
        loop {
            let session = self.session()?;
            // SAFETY: буфер открыт этим потоком.
            let listed = unsafe {
                Self::format_ids()
                    .into_iter()
                    .map(|id| (id, Self::format_name(id)))
                    .collect::<Vec<_>>()
            };
            drop(session);
            if !listed.is_empty() || attempt >= 1 {
                // Пусто со второй попытки. Это «буфер пуст» только если и недавний `peek` ничего не
                // видел: он открывал буфер отдельным сеансом и является независимым свидетелем. Если
                // он содержимое показал, а перечень его не отдаёт — перечисливание сорвалось, и
                // принимать такую пустоту нельзя: снимок «пустой буфер» позже означал бы
                // `EmptyClipboard` вместо возврата пользовательского содержимого (пункт 2.8 аудита
                // 2026-12-08).
                if listed.is_empty() && !empty_listing_is_honest(self.seen_kind) {
                    return Err(BackendError::Clipboard(format!(
                        "перечисление форматов пустое, хотя peek видел тип «{}» — буфер не трогаем",
                        self.seen_kind.label()
                    )));
                }
                return Ok(listed);
            }
            attempt += 1;
            sleep(self.pause);
        }
    }

    /// Только текст `CF_UNICODETEXT`: без перечисления форматов и без их имён. Нужен
    /// [`WinClipboard::wait_change`], который в ожидании ответа на Ctrl+C сравнивает именно текст
    /// (§7 аудита 2026-12-08: полный `peek` на каждый раунд — это сотни системных вызовов).
    fn text_now(&self) -> Result<Option<String>, BackendError> {
        let session = self.session()?;
        // SAFETY: буфер только что открыт этим потоком.
        let text = unsafe { Self::read_text() };
        drop(session);
        Ok(text)
    }
}

impl Clipboard for WinClipboard {
    fn peek(&mut self) -> Result<Peek, BackendError> {
        let session = self.session()?;
        // SAFETY: буфер только что открыт этим потоком.
        let (text, listed) = unsafe {
            let listed = Self::format_ids()
                .into_iter()
                .map(|id| (id, Self::format_name(id)))
                .collect::<Vec<_>>();
            (Self::read_text(), listed)
        };
        drop(session);
        // Тип считаем по полному перечню форматов — до того, как вообще коснулись чужих ручек:
        // именно он решает, чем потом возвращать буфер (см. [`buffer_kind`]).
        let kind = buffer_kind(&listed);
        // Имена перечисляем один раз: по ним и «прочие форматы» для журнала, и метка line-copy.
        let extra = listed
            .iter()
            .filter(|(id, _)| !is_text_format(*id))
            .map(|(_, name)| name.clone())
            .collect::<Vec<_>>();
        let whole_line = extra.iter().any(|name| is_line_copy_marker(name));
        // Запоминаем тип: если снимок позже увидит пустое перечисление, именно эта запись решит, был
        // ли буфер пуст на самом деле (см. [`WinClipboard::list_formats`]).
        self.seen_kind = kind;
        Ok(Peek {
            text,
            extra,
            whole_line,
            kind,
        })
    }

    /// Копируем байты всех форматов. Что не отдалось даже после просьбы отрисовать, уходит в `lost`;
    /// из него отдельно считаем `lost_content` — только по потере содержимого ядро отказывается
    /// трогать буфер (см. [`is_content_format`]).
    ///
    /// Снимок публикуется только в самом конце, когда перечень и байты действительно получены. Иначе
    /// сорванная попытка оставляла бы состояние «снимок сделан и он пуст», и следующий `restore`
    /// ради такого снимка стирал буфер пользователя, рапортуя успех (пункт 2.7 аудита 2026-12-08).
    fn snapshot(&mut self) -> Result<Backup, BackendError> {
        // Сначала — только перечень форматов и его классификация. Тип буфера нужен **до** чтения
        // байт: он решает, что вообще осмысленно копировать и чем потом возвращать (см.
        // [`buffer_kind`] и [`WinClipboard::restore`]).
        let listed = self.list_formats()?;
        let kind = buffer_kind(&listed);
        let read = self.read_blocks(&listed)?;

        // Черновик снимка: в `self.backup` он переедет последней строкой, когда все Windows-вызовы
        // отработают.
        let mut backup: Vec<(u32, Vec<u8>)> = Vec::new();
        let mut captured = Vec::new();
        let mut lost: Vec<(u32, String)> = Vec::new();
        let mut pending = Vec::new();
        for (id, name, bytes) in read {
            // CF_LOCALE и CF_NULL система ставит сама вместе с текстом: трогать их руками
            // бессмысленно, а `SetClipboardData` на них имеет право ответить отказом.
            if matches!(id, CF_LOCALE | CF_NULL) {
                continue;
            }
            match bytes {
                Some(bytes) => {
                    backup.push((id, bytes));
                    captured.push(name);
                }
                None => {
                    // Ручку-объект через OLE в байты не развернуть, а просить её бессмысленно:
                    // `render_pending` работает только с TYMED_HGLOBAL. Сразу в `lost`.
                    if is_object_handle(id, &name) {
                        lost.push((id, name));
                    } else {
                        pending.push((id, name));
                    }
                }
            }
        }
        if !pending.is_empty() {
            // SAFETY: буфер закрыт выше — владельцу можно рисовать в своё окно.
            let ids: Vec<u32> = pending.iter().map(|(id, _)| *id).collect();
            Self::ensure_com();
            let mut rendered = unsafe { Self::render_pending(&ids) };
            for (id, name) in pending {
                // Блок забираем из карты владением, а не копией: отрисованный `CF_DIB` — мегабайты.
                match rendered.remove(&id) {
                    Some(bytes) => {
                        backup.push((id, bytes));
                        captured.push(name);
                    }
                    // Формат заявлен, но данных не отдаёт ничем: вернуть его мы не сможем.
                    None => lost.push((id, name)),
                }
            }
        }
        // `CF_BITMAP` — тот же рисунок, что `CF_DIB`/`CF_DIBV5`: пиксели мы снимаем блоками памяти,
        // а битмап-ручку не читаем намеренно (см. [`is_object_handle`]). Решение «эта потеря нам не
        // мешает» принимаем по типу буфера, который посчитали **до** чтения байт: если в перечне
        // стояли форматы изображения, значит содержимое-картинка у нас есть в `CF_DIB`/`CF_DIBV5`, а
        // сама ручка `CF_BITMAP` — только обёртка над теми же пикселями.
        //
        // Замер 2026-12-05 (`.sandbox/npp/live7.log`, `.sandbox/npp/clip-now.txt`): снимок экрана
        // лежит в буфере как id=2 + id=8 (1 525 668 байт) + id=17, и Notepad++ вставляет картинку по
        // `CF_DIB`. Считай мы потерю `CF_BITMAP` фатальной, перекодировка была бы мертва всякий раз,
        // когда у человека в буфере скриншот, — а это ровно тот случай, где её просят не трогать.
        let image_kind = matches!(kind, BufferKind::Image | BufferKind::Mixed);
        let lost_content: Vec<String> = lost
            .iter()
            .filter(|(id, name)| is_content_format(*id, name))
            .filter(|(id, _)| !(*id == CF_BITMAP && image_kind))
            .map(|(_, name)| name.clone())
            .collect();
        // И только теперь снимок считается состоявшимся: до этих трёх строк любой отказ оставлял
        // прежний снимок нетронутым, а `restore` — молчащимся на `snapshot_taken == false`.
        self.backup = backup;
        self.backup_kind = kind;
        self.snapshot_taken = true;
        Ok(Backup {
            captured,
            lost: lost.into_iter().map(|(_, name)| name).collect(),
            lost_content,
            kind,
        })
    }

    /// Замени всё содержимое буфера одним текстом: `EmptyClipboard` плюс один блок UTF-16.
    ///
    /// Ошибку Win32 не тащим через `?` наружу: тип результата у метода — `BackendError`, а он из
    /// ядра про Windows-ошибки ничего не знает. Поэтому код ошибки собираем в текст сами.
    fn set_text(&mut self, text: &str) -> Result<(), BackendError> {
        let session = self.session()?;
        // SAFETY: буфер открыт этим потоком.
        let error = unsafe { EmptyClipboard().and_then(|()| Self::write_text(text)).err() };
        drop(session);
        match error {
            None => Ok(()),
            Some(err) => Err(BackendError::Clipboard(format!(
                "запись текста не удалась: {err}"
            ))),
        }
    }

    /// Вернуть все форматы, снятые [`WinClipboard::snapshot`].
    ///
    /// Проверка идёт в том же открытом сеансе, сразу после записи: `SetClipboardData` может вернуть
    /// успех, а формат в перечислении — не появиться. Не сообщив об этом, мы бы записали в журнал
    /// «буфер возвращён», хотя у пользователя осталась только наша вставка.
    ///
    /// Возврат соответствует типу буфера, который [`WinClipboard::snapshot`] посчитал **до** чтения
    /// байт ([`buffer_kind`]): текст возвращаем блоками UTF-16, картинку — блоками `CF_DIB`/`CF_DIBV5`
    /// (по ним система сама восстановит ручку `CF_BITMAP` — замер в
    /// `dib_backup_brings_the_bitmap_handle_back`), файлы — блоком `CF_HDROP`. Ручки-объекты в снимке
    /// не лежат в принципе, поэтому здесь нечего и нечего проверять кроме записанных байтов.
    fn restore(&mut self) -> Result<(), BackendError> {
        if !self.snapshot_taken {
            return Ok(());
        }
        let session = self.session()?;
        // SAFETY: буфер открыт этим потоком; пишем только свои копии байтов.
        //
        // Снимок читаем по ссылке, а не копией: на снимке экрана это 1.5 МБ лишнего переноса на
        // каждое срабатывание (замер копии — 0.28 мс). `mem::take` вместо ссылки не годится: ядро
        // зовёт `restore` дважды по одному снимку — на отказе внутри прохода и потом в страховке
        // `recode_selection`, а пустой снимок означал бы `EmptyClipboard` без записи, то есть
        // стёртый буфер пользователя при рапорте об успехе.
        let failed = unsafe {
            let mut failed = Vec::new();
            match EmptyClipboard() {
                Ok(()) => {
                    for (id, bytes) in &self.backup {
                        if let Err(err) = Self::put_bytes(*id, bytes) {
                            failed.push(format!("{}: {err}", Self::format_name(*id)));
                        }
                    }
                    let present = Self::format_ids();
                    for (id, bytes) in &self.backup {
                        // Имя спрашиваем один раз на формат: раньше его звали до трёх (§7 аудита).
                        let name = Self::format_name(*id);
                        if !present.contains(id) {
                            failed.push(format!("{name} пропал после записи"));
                        } else if Self::copy_format(*id, &name).as_deref() != Some(bytes.as_slice())
                        {
                            failed.push(format!("{name} вернулся другими байтами"));
                        }
                    }
                }
                // Без очистки писать нечего: вернули бы мусор поверх чужого содержимого.
                Err(err) => failed.push(format!("очистка не удалась: {err}")),
            }
            failed
        };
        drop(session);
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

    /// Ctrl+C асинхронен: приложение отвечает на него не в той же миллисекунде, поэтому буфер
    /// опрощаем циклом, а не одним чтением.
    ///
    /// Раунды дешёвые: перечисление форматов, их имена и метка line-copy нужны только самому
    /// результату, поэтому полный [`WinClipboard::peek`] строится один раз — когда текст действительно
    /// изменился (§7 аудита 2026-12-08). Сравнение ведёт тот же `read_text`, что и `peek`, так что
    /// набор раундов не меняется.
    fn wait_change(&mut self, before: &Option<String>) -> Result<Option<Peek>, BackendError> {
        for round in 0..self.wait_rounds {
            if self.text_now()? != *before {
                let now = self.peek()?;
                // Буфер успевает измениться и обратно между двумя чтениями: результат отдаём только
                // когда полный `peek` подтвердил изменение.
                if now.text != *before {
                    return Ok(Some(now));
                }
            }
            if round + 1 < self.wait_rounds {
                sleep(Duration::from_millis(25));
            }
        }
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::{
        CF_BITMAP, CF_DIB, CF_DIBV5, CF_ENHMETAFILE, CF_HDROP, CF_LOCALE, CF_METAFILEPICT, CF_NULL,
        CF_OEMTEXT, CF_PALETTE, CF_TEXT, CF_TIFF, CF_UNICODETEXT, Duration, WinClipboard,
        buffer_kind, empty_listing_is_honest, is_content_format, is_line_copy_marker,
        is_object_handle, is_text_format,
    };
    use switch_core::clipboard::{Backup, BufferKind, Clipboard};

    /// Буфер обмена один на всю машину, а тесты ядра гоняются в разных потоках. Замок не даёт двум
    /// прогонам полезть в один буфер одновременно: иначе один пишет HTML, второй в это же время
    /// читает и получает чужие байты.
    static CLIPBOARD_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn lock_clipboard() -> std::sync::MutexGuard<'static, ()> {
        // Отравленный замок — это упавший предыдущий тест, буфер мы всё равно возвращаем в
        // `with_real_clipboard`, поэтому продолжаем, а не паникуем повторно.
        CLIPBOARD_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Реальный буфер этой машины с гарантией возврата: что бы ни случилось внутри, содержимое
    /// пользователя возвращается в конце.
    fn with_real_clipboard<T>(body: impl FnOnce(&mut WinClipboard) -> T) -> T {
        let _guard = lock_clipboard();
        let mut cb = WinClipboard::new();
        let backup = cb.snapshot().expect("снять снимок реального буфера");
        let out = body(&mut cb);
        cb.restore().expect("вернуть буфер обратно");
        let _ = backup;
        out
    }

    fn utf16_with_nul(text: &str) -> Vec<u8> {
        let mut bytes = Vec::new();
        for unit in text.encode_utf16().chain(std::iter::once(0)) {
            bytes.extend_from_slice(&unit.to_le_bytes());
        }
        bytes
    }

    #[test]
    fn a_panicking_session_still_frees_the_clipboard() {
        // Вторая половина пункта 2.2 аудита 2026-12-06 (страховка RAII): если паника случилась
        // между `open()` и `close()`, буфер обязан освободиться. Без `Drop` наш процесс держал бы
        // его до выхода, и Ctrl+C в любом приложении перестал бы работать — человек увидел бы
        // «сломанный буфер обмена», не подозревая про перекодировщика.
        let _lock = lock_clipboard();
        let cb = WinClipboard::new();
        let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _session = cb.session().expect("открыть буфер для теста");
            panic!("авария в середине сеанса");
        }))
        .is_err();
        assert!(panicked, "тест обязан упасть внутри сеанса");
        // Проверяем с ДРУГОЙ нити: пока буфер открыт первой, `OpenClipboard` чужой нити откажет,
        // и «успешно открыли» означает, что наш сеанс действительно закрылся в `Drop`.
        let freed = std::thread::spawn(|| WinClipboard::new().session().is_ok())
            .join()
            .expect("нить проверки жива");
        assert!(freed, "буфер остался открытым после паники");
    }

    #[test]
    fn only_content_formats_block_the_pipeline() {
        // Содержимое: текст, картинки, файлы — их потеря необратима и заметна пользователю.
        assert!(is_content_format(CF_UNICODETEXT, "CF_UNICODETEXT"));
        assert!(is_content_format(CF_TEXT, "CF_TEXT"));
        assert!(is_content_format(CF_HDROP, "CF_HDROP"));
        assert!(is_content_format(8, "CF_DIB"));
        // Зарегистрированные форматы определяются по имени: id система выдаёт динамически.
        assert!(is_content_format(49_726, "HTML Format"));
        assert!(is_content_format(49_727, "Rich Text Format"));
        // Метки выделения редакторов кода и наши собственные форматы — не содержимое.
        assert!(!is_content_format(49_728, "MSDEVLineSelect"));
        assert!(!is_content_format(
            49_729,
            "VisualStudioEditorOperationsLineCutCopyClipboardTag"
        ));
        assert!(!is_content_format(49_730, "QEX Switch Probe"));
        // Локаль и «пусто» — спутники текста, сами по себе они ничего не значат.
        assert!(!is_content_format(CF_LOCALE, "CF_LOCALE"));
        assert!(!is_content_format(CF_NULL, "CF_NULL"));
    }

    #[test]
    fn text_format_ids_are_recognised() {
        // 13 — юникод, 1 и 7 — ANSI/OEM, 16 — локаль, 0 — пустота. Всё это «текст».
        assert!(is_text_format(13));
        assert!(is_text_format(1));
        assert!(is_text_format(7));
        assert!(is_text_format(16));
        assert!(is_text_format(0));
        // 15 — CF_HDROP (файлы из проводника), 2 — CF_BITMAP, 49726 — зарегистрированный формат.
        assert!(!is_text_format(15));
        assert!(!is_text_format(2));
        assert!(!is_text_format(49726));
    }

    #[test]
    fn object_handles_are_never_treated_as_memory_blocks() {
        // 2 — CF_BITMAP (HBITMAP), 14 — CF_ENHMETAFILE (HENHMETAFILE): GlobalLock к ним неприменим,
        // трогание рвёт кучу (0xc0000374 из live7).
        assert!(is_object_handle(2, "CF_BITMAP"));
        assert!(is_object_handle(14, "CF_ENHMETAFILE"));
        // Служебные записи OLE-владельца: это указатели на структуры, а не блоки памяти.
        assert!(is_object_handle(49_700, "DataObject"));
        assert!(is_object_handle(49_701, "Ole Private Data"));
        // Блок памяти есть у текста, DIB-ов и файлов — их читаем спокойно.
        assert!(!is_object_handle(13, "CF_UNICODETEXT"));
        assert!(!is_object_handle(8, "CF_DIB"));
        assert!(!is_object_handle(17, "CF_DIBV5"));
        assert!(!is_object_handle(15, "CF_HDROP"));
        // Метки строки — не ручка-объект, их просто не считаем содержимым.
        assert!(!is_object_handle(50_101, "MSDEVLineSelect"));
    }

    /// Минимальный корректный `CF_DIB`: `BITMAPINFOHEADER` + 2 строки по 2 пикселя RGBA.
    fn tiny_dib() -> Vec<u8> {
        let mut dib = Vec::new();
        dib.extend_from_slice(&40u32.to_le_bytes()); // biSize
        dib.extend_from_slice(&2i32.to_le_bytes()); // biWidth
        dib.extend_from_slice(&2i32.to_le_bytes()); // biHeight
        dib.extend_from_slice(&1u16.to_le_bytes()); // biPlanes
        dib.extend_from_slice(&32u16.to_le_bytes()); // biBitCount
        dib.extend_from_slice(&0u32.to_le_bytes()); // biCompression = BI_RGB
        dib.extend_from_slice(&0u32.to_le_bytes()); // biSizeImage
        dib.extend_from_slice(&0i32.to_le_bytes()); // biXPelsPerMeter
        dib.extend_from_slice(&0i32.to_le_bytes()); // biYPelsPerMeter
        dib.extend_from_slice(&0u32.to_le_bytes()); // biClrUsed
        dib.extend_from_slice(&0u32.to_le_bytes()); // biClrImportant
        dib.extend_from_slice(&[0u8; 16]);
        dib
    }

    /// Ключевое свойство возврата картинки: система сама дорисовывает `CF_BITMAP` и `CF_DIBV5` по
    /// нашему блоку `CF_DIB`, поэтому ручку-битмап в снимке держать не нужно.
    ///
    /// Замер 2026-12-05 (этот тест на devbackmono): записали только id=8 → перечень форматов стал
    /// `[(8, CF_DIB), (2, CF_BITMAP), (17, CF_DIBV5)]`, а [`buffer_kind`] на нём даёт `Image`. До
    /// этого зонд давал тот же результат в `.sandbox/npp/live7.log` на настоящем снимке экрана.
    #[test]
    fn dib_backup_brings_the_bitmap_handle_back() {
        let dib = tiny_dib();
        let listed = with_real_clipboard(|cb| {
            cb.set_formats(&[(CF_DIB, dib.clone())])
                .expect("пишем CF_DIB");
            cb.list_formats().expect("перечень форматов")
        });
        let ids: Vec<u32> = listed.iter().map(|(id, _)| *id).collect();
        assert!(ids.contains(&CF_DIB), "CF_DIB пропал: {listed:?}");
        assert!(
            ids.contains(&CF_BITMAP),
            "система не восстановила CF_BITMAP по CF_DIB: {listed:?}"
        );
        assert_eq!(buffer_kind(&listed), BufferKind::Image);
    }

    #[test]
    fn buffer_kind_reads_from_the_format_list_only() {
        // Тип считаем по перечню ДО чтения байт, поэтому здесь только пары «id → имя».
        let kind = |list: &[(u32, &str)]| {
            buffer_kind(
                &list
                    .iter()
                    .map(|(id, name)| (*id, (*name).to_string()))
                    .collect::<Vec<_>>(),
            )
        };
        // Голый текст — текст; локаль это спутник, тип она не меняет.
        assert_eq!(kind(&[(13, "CF_UNICODETEXT")]), BufferKind::Text);
        assert_eq!(
            kind(&[(13, "CF_UNICODETEXT"), (16, "CF_LOCALE")]),
            BufferKind::Text
        );
        // Буфер вообще без известных нам видов содержимого — пусто.
        assert_eq!(kind(&[]), BufferKind::Empty);
        assert_eq!(kind(&[(50_101, "MSDEVLineSelect")]), BufferKind::Empty);
        // Снимок экрана из live7: id=2 + id=8 + id=17, текста нет.
        assert_eq!(
            kind(&[(2, "CF_BITMAP"), (8, "CF_DIB"), (17, "CF_DIBV5")]),
            BufferKind::Image
        );
        // PNG-блок (Skype, браузеры) — тоже картинка, хотя стандартного id у него нет.
        assert_eq!(kind(&[(49_800, "PNG")]), BufferKind::Image);
        // Файлы из проводника.
        assert_eq!(kind(&[(15, "CF_HDROP")]), BufferKind::Files);
        assert_eq!(kind(&[(49_801, "FileGroupDescriptorW")]), BufferKind::Files);
        // Текст вместе с картинкой — смешанный: именно такой случай требует аккуратного возврата.
        assert_eq!(
            kind(&[(13, "CF_UNICODETEXT"), (8, "CF_DIB")]),
            BufferKind::Mixed
        );
        assert_eq!(
            kind(&[(13, "CF_UNICODETEXT"), (15, "CF_HDROP")]),
            BufferKind::Mixed
        );
    }

    #[test]
    fn line_copy_markers_are_the_editor_tags_only() {
        // Те самые две метки, которые Notepad++ кладёт при Ctrl+C без выделения (замер live4).
        assert!(is_line_copy_marker("MSDEVLineSelect"));
        assert!(is_line_copy_marker(
            "VisualStudioEditorOperationsLineCutCopyClipboardTag"
        ));
        // Настоящее выделение и содержимое буфера напутать не должны.
        assert!(!is_line_copy_marker("HTML Format"));
        assert!(!is_line_copy_marker("CF_LOCALE"));
        assert!(!is_line_copy_marker("CF_UNICODETEXT"));
        assert!(!is_line_copy_marker("QEX Switch Probe"));
    }

    #[test]
    fn peek_does_not_change_the_clipboard() {
        // Буфер может быть пуст или занят другим приложением — peek обязан просто не паниковать.
        with_real_clipboard(|cb| {
            let first = cb.peek().expect("peek не должен падать");
            let second = cb.peek().expect("повторный peek такой же");
            assert_eq!(first, second);
        });
    }

    /// Тот самый случай из журнала пользователя: текст плюс HTML плюс служебный формат.
    /// Раньше конвейер на этом отказывался, теперь — снимает, меняет и возвращает всё байт в байт.
    #[test]
    fn snapshot_keeps_html_and_custom_formats() {
        with_real_clipboard(|cb| {
            let html = WinClipboard::register("HTML Format");
            let custom = WinClipboard::register("QEX Switch Probe");
            assert!(html != 0 && custom != 0, "регистрация формата вернула 0");

            let text = utf16_with_nul("исходный ghbdtn");
            let html_bytes = b"<html><body>isxomjhntk ghbdtn</body></html>\0".to_vec();
            let custom_bytes = b"probe-payload\0".to_vec();
            cb.set_formats(&[
                (CF_UNICODETEXT, text.clone()),
                (html, html_bytes.clone()),
                (custom, custom_bytes.clone()),
            ])
            .expect("запись форматов в буфер");

            // peek видит чужие форматы — это то, что пишется в журнал.
            let peek = cb.peek().unwrap();
            assert_eq!(peek.text.as_deref(), Some("исходный ghbdtn"));
            assert!(
                peek.extra.iter().any(|n| n == "HTML Format"),
                "{:?}",
                peek.extra
            );

            let backup = cb.snapshot().unwrap();
            assert!(backup.lost.is_empty(), "потеряно: {:?}", backup.lost);
            assert!(
                backup.captured.len() >= 3,
                "снято мало: {:?}",
                backup.captured
            );

            // Перекодировка оставляет в буфере только текст — так делает конвейер.
            cb.set_text("привет").unwrap();
            assert_eq!(cb.peek().unwrap().text.as_deref(), Some("привет"));
            assert!(cb.peek().unwrap().extra.is_empty());

            // Восстановление обязано вернуть ВСЁ: и текст, и HTML, и служебный формат.
            cb.restore().unwrap();
            let after = cb.peek().unwrap();
            assert_eq!(after.text.as_deref(), Some("исходный ghbdtn"));
            assert!(
                after.extra.iter().any(|n| n == "HTML Format"),
                "{:?}",
                after.extra
            );
            let restored_text = cb.read_back(CF_UNICODETEXT);
            assert_eq!(restored_text.as_deref(), Some(text.as_slice()));
            let restored_html = cb.read_back(html);
            assert_eq!(restored_html.as_deref(), Some(html_bytes.as_slice()));
            let restored_custom = cb.read_back(custom);
            assert_eq!(restored_custom.as_deref(), Some(custom_bytes.as_slice()));
        });
    }

    /// Отдельный прогон: `cargo test -p switch-win -- --ignored`.
    /// Проверяет снимок на настоящем содержимом буфера этой машины (браузер, проводник, чат).
    #[test]
    #[ignore = "читает настоящий буфер обмена этой машины"]
    fn snapshot_of_the_real_clipboard_reports_everything_it_read() {
        let _guard = lock_clipboard();
        let mut cb = WinClipboard::new();
        let before = cb.peek().unwrap();
        let backup = cb.snapshot().unwrap();
        println!(
            "текст {} символов, снято {} форматов ({}), потеряно {} ({:?})",
            before.text.as_deref().unwrap_or("").chars().count(),
            backup.captured.len(),
            backup.captured.join(", "),
            backup.lost.len(),
            backup.lost
        );
        cb.restore().unwrap();
        assert_eq!(cb.peek().unwrap().text, before.text);
    }

    /// Разбор блока `CF_UNICODETEXT` без буфера: чистая функция, поэтому работает и на
    /// заблокированной станции, где буферные тесты красны.
    #[test]
    fn utf16_text_decodes_le_bytes_without_a_u16_slice() {
        let le = |text: &str| -> Vec<u8> {
            text.encode_utf16()
                .flat_map(|unit| unit.to_le_bytes())
                .collect()
        };
        assert_eq!(
            WinClipboard::utf16_text(&le("любовь")).as_deref(),
            Some("любовь")
        );
        // Завершающий ноль формата отбрасывается, нечётный хвостовой байт — как и раньше.
        let mut with_nul = le("abc");
        with_nul.extend_from_slice(&[0, 0]);
        assert_eq!(WinClipboard::utf16_text(&with_nul).as_deref(), Some("abc"));
        let mut odd = le("abc");
        odd.push(0x41);
        assert_eq!(WinClipboard::utf16_text(&odd).as_deref(), Some("abc"));
        // Одиночный суррогат — знак замены, ровно как у `from_utf16_lossy`.
        assert_eq!(
            WinClipboard::utf16_text(&[0x38, 0xd8, 0x00, 0x00]).as_deref(),
            Some("\u{fffd}")
        );
        assert_eq!(WinClipboard::utf16_text(&[]), None);
        assert_eq!(WinClipboard::utf16_text(&[0x41]), None);
    }

    #[test]
    fn standard_ids_and_their_classes_follow_winuser_h() {
        // Пункт 1.2 аудита 2026-12-08: `CF_TIFF` жил значением 19 — это `CF_MAX`, граница набора, а
        // не формат. Таблица держит все стандартные id вместе: ошибка в одной цифре меняет
        // классификацию целого формата молча, ни один другой тест на неё не наткнётся.
        let table: &[(u32, &str)] = &[
            (CF_NULL, "CF_NULL"),
            (CF_TEXT, "CF_TEXT"),
            (CF_BITMAP, "CF_BITMAP"),
            (CF_METAFILEPICT, "CF_METAFILEPICT"),
            (CF_TIFF, "CF_TIFF"),
            (CF_OEMTEXT, "CF_OEMTEXT"),
            (CF_DIB, "CF_DIB"),
            (CF_PALETTE, "CF_PALETTE"),
            (CF_UNICODETEXT, "CF_UNICODETEXT"),
            (CF_ENHMETAFILE, "CF_ENHMETAFILE"),
            (CF_HDROP, "CF_HDROP"),
            (CF_LOCALE, "CF_LOCALE"),
            (CF_DIBV5, "CF_DIBV5"),
        ];
        let ids = [
            CF_TEXT,
            CF_BITMAP,
            CF_METAFILEPICT,
            CF_TIFF,
            CF_OEMTEXT,
            CF_DIB,
            CF_PALETTE,
            CF_UNICODETEXT,
            CF_ENHMETAFILE,
            CF_HDROP,
            CF_LOCALE,
            CF_DIBV5,
        ];
        // Порядок и значения — WinUser.h: 1, 2, 3, 6, 7, 8, 9, 13, 14, 15, 16, 17.
        assert_eq!(ids, [1, 2, 3, 6, 7, 8, 9, 13, 14, 15, 16, 17]);
        // Имена система встроенным форматам не выдаёт, поэтому подписываем их сами (см. format_name).
        for (id, want) in table {
            assert_eq!(unsafe { WinClipboard::format_name(*id) }, *want, "id {id}");
        }
        // Классификация, от которой зависит решение «трогать буфер или нет».
        assert!(is_content_format(CF_TIFF, "CF_TIFF"));
        assert!(is_object_handle(CF_PALETTE, "CF_PALETTE"));
        assert!(!is_content_format(CF_PALETTE, "CF_PALETTE"));
        assert_eq!(
            buffer_kind(&[(CF_TIFF, "CF_TIFF".to_string())]),
            BufferKind::Image,
            "TIFF — картинка, а не пустота"
        );
    }

    #[test]
    fn a_lost_tiff_blocks_the_pipeline_and_a_palette_does_not() {
        // TIFF — содержимое: если его байты не снялись, вернуть буфер мы не сможем и лезть в него
        // нельзя. Палитра — спутник растра (как локаль у текста): её потеря повод написать в журнал,
        // но не останавливать перекодировку.
        let tiff_lost = Backup {
            captured: vec!["CF_UNICODETEXT".into()],
            lost: vec!["CF_TIFF".into()],
            lost_content: vec!["CF_TIFF".into()],
            kind: BufferKind::Mixed,
        };
        assert!(!tiff_lost.is_safe_to_replace());
        let palette_lost = Backup {
            captured: vec!["CF_UNICODETEXT".into()],
            lost: vec!["CF_PALETTE".into()],
            lost_content: Vec::new(),
            kind: BufferKind::Text,
        };
        assert!(palette_lost.is_safe_to_replace());
    }

    #[test]
    fn an_empty_listing_is_trusted_only_after_an_empty_peek() {
        // Пункт 2.8 аудита 2026-12-08: пустой перечень после второй попытки — «буфер пуст» только
        // когда `peek` тоже ничего не видел. Иначе это сорванное перечисление, и снимок по нему
        // позже очистил бы буфер вместо возврата содержимого.
        assert!(empty_listing_is_honest(BufferKind::Empty));
        for kind in [
            BufferKind::Text,
            BufferKind::Image,
            BufferKind::Files,
            BufferKind::Mixed,
        ] {
            assert!(
                !empty_listing_is_honest(kind),
                "peek видел «{}» — пустому перечню доверять нельзя",
                kind.label()
            );
        }
    }

    #[test]
    fn a_torn_snapshot_leaves_the_buffer_alone() {
        // Пункт 2.7 аудита 2026-12-08. Прежде `snapshot` помечал снимок состоявшимся до перечисления
        // и чтения байтов: отказ посередине оставлял состояние «снимок есть, он пуст», и следующий
        // `restore` ради такого снимка стирал буфер, возвращая Ok. Проверка на настоящем буфере:
        // чужая нить держит его открытым, и `session()` у нас обязан отказать (тот же приём, что в
        // `a_panicking_session_still_frees_the_clipboard`).
        with_real_clipboard(|cb| {
            cb.set_formats(&[(CF_UNICODETEXT, utf16_with_nul("снято страховкой"))])
                .expect("положить текст в буфер");
            let good = cb.snapshot().expect("снимок открытого буфера");
            assert_eq!(good.kind, BufferKind::Text);

            let (held_tx, held_rx) = std::sync::mpsc::channel::<()>();
            let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
            let holder = std::thread::spawn(move || {
                let holder = WinClipboard::new();
                let Ok(session) = holder.session() else {
                    return;
                };
                let _ = held_tx.send(());
                let _ = release_rx.recv();
                drop(session);
            });
            if held_rx.recv_timeout(Duration::from_secs(2)).is_err() {
                // Буфер не удержали: без захвата проверка ничего не доказывает, а вешать прогон
                // нельзя. Отпускаем нить и выходим — остальные проверки очереди 2 не реальные.
                let _ = release_tx.send(());
                let _ = holder.join();
                eprintln!("пропуск: чужая нить не смогла открыть буфер");
                return;
            }

            // `tries` маленький: ждать освобождения мы не должны, нам нужен именно отказ.
            let mut torn = WinClipboard {
                tries: 3,
                pause: Duration::from_millis(5),
                ..WinClipboard::default()
            };
            let outcome = torn.snapshot();
            let _ = release_tx.send(());
            let _ = holder.join();

            assert!(outcome.is_err(), "сорванный снимок обязан вернуть ошибку");
            assert!(!torn.snapshot_taken, "несостоявшийся снимок не публикуется");
            torn.restore()
                .expect("восстановить несостоявшийся снимок — ничего не сделать");
            assert_eq!(
                torn.read_back(CF_UNICODETEXT)
                    .and_then(|bytes| WinClipboard::utf16_text(&bytes))
                    .as_deref(),
                Some("снято страховкой"),
                "буфер стёрт восстановлением несостоявшегося снимка"
            );

            // А прежний успешный снимок пережил сорванную попытку и возвращается как обычно.
            cb.restore().expect("вернуть снятое");
            assert_eq!(
                cb.peek().expect("peek после возврата").text.as_deref(),
                Some("снято страховкой")
            );
        });
    }

    #[test]
    #[ignore = "кладёт в буфер настоящий CF_TIFF и создаёт HPALETTE"]
    fn a_tiff_block_and_a_palette_survive_the_snapshot() {
        // Живая половина пунктов 1.2–1.3 аудита 2026-12-08: таблицы классификации проверяются
        // unit-тестами, а `HPALETTE` в буфере — это настоящий `GlobalLock` на чужой ручке, и он
        // обязан не произойти. Палитра кладётся как объект, поэтому единственный способ проверить
        // правку — положить её так, как кладёт приложение.
        use windows::Win32::Foundation::HANDLE;
        use windows::Win32::Graphics::Gdi::{CreatePalette, LOGPALETTE, PALETTEENTRY};
        use windows::Win32::System::DataExchange::{EmptyClipboard, SetClipboardData};

        with_real_clipboard(|cb| {
            let session = cb.session().expect("открыть буфер");
            // SAFETY: буфер открыт этим потоком; блок TIFF делаем сами, палитру отдаём буферу.
            let (put_tiff, put_palette) = unsafe {
                let cleared = EmptyClipboard();
                let tiff = WinClipboard::put_bytes(CF_TIFF, b"II*\0\x2c\x00\x00\x00");
                let palette = LOGPALETTE {
                    palVersion: 0x300,
                    // Массив в `LOGPALETTE` объявлен одним элементом: длина настоящая задаётся
                    // счётчиком выше, и для проверки достаточно одной записи.
                    palNumEntries: 1,
                    palPalEntry: [PALETTEENTRY {
                        peRed: 0x80,
                        peGreen: 0x80,
                        peBlue: 0x80,
                        peFlags: 0,
                    }],
                };
                let hpalette = CreatePalette(&palette);
                // Владение ручкой после успеха переходит к буферу: `DeleteObject` не нужен.
                let put = if hpalette.is_invalid() {
                    Err(windows::core::Error::from_thread())
                } else {
                    SetClipboardData(CF_PALETTE, Some(HANDLE(hpalette.0 as *mut _)))
                };
                (cleared.and(tiff), put)
            };
            drop(session);
            put_tiff.expect("очистить буфер и положить CF_TIFF");
            put_palette.expect("положить HPALETTE как CF_PALETTE");

            let backup = cb
                .snapshot()
                .expect("снимок не имеет права падать на ручке-объекте");
            assert!(
                backup.captured.iter().any(|name| name == "CF_TIFF"),
                "TIFF не снят: {:?}",
                backup.captured
            );
            assert_eq!(
                backup.kind,
                BufferKind::Image,
                "TIFF — картинка: {backup:?}"
            );
            assert!(
                backup.lost.iter().any(|name| name == "CF_PALETTE"),
                "палитра обязана числиться потерей: {:?}",
                backup.lost
            );
            assert!(
                backup.is_safe_to_replace(),
                "потеря палитры не повод отказываться: {:?}",
                backup.lost_content
            );
        });
    }
}
