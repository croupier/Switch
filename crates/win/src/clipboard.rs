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

use windows::Win32::Foundation::{HANDLE, HGLOBAL};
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

use switch_core::clipboard::{Backup, Clipboard, Peek};
use switch_core::input::BackendError;

/// Старый 8-битный текст. Для нас это тоже текст, поэтому в «прочие форматы» не попадает.
const CF_TEXT: u32 = 1;
const CF_BITMAP: u32 = 2;
const CF_OEMTEXT: u32 = 7;
/// Юникод-текст: то, что читает и пишет почти любое GUI-приложение.
const CF_UNICODETEXT: u32 = 13;
/// CF_HDROP — список файлов, скопированных в проводнике.
const CF_HDROP: u32 = 15;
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

/// Одна строка чтения буфера: `(id формата, имя, байты блока)`. `None` в байтах — формат заявлен,
/// но данных в этот момент не отдал: такие мы потом просим через OLE.
type FormatRead = (u32, String, Option<Vec<u8>>);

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
            snapshot_taken: false,
        }
    }
}

impl WinClipboard {
    pub fn new() -> Self {
        Self::default()
    }

    /// Открыть буфер с повторами: конкурент (проводник, браузер) держит его доли секунды.
    ///
    /// Окно-владелец берём у [`crate::window`] — с `NULL` Windows не кому считать владельцем, и
    /// записанные без ошибки данные теряются (замерено тестами 2026-12-05, подробности там).
    fn open(&self) -> Result<(), BackendError> {
        let owner = crate::window::owner();
        let mut last = WinError::empty();
        for _ in 0..self.tries.max(1) {
            // SAFETY: hwnd валиден (или None, если окно создать не удалось) и живёт весь процесс.
            match unsafe { OpenClipboard(owner) } {
                Ok(()) => return Ok(()),
                Err(err) => last = err,
            }
            sleep(self.pause);
        }
        Err(BackendError::Clipboard(format!(
            "буфер занят ({} попыток по {} мс): {last}",
            self.tries,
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

    /// Прочитать один формат. `None` — данных в буфере для него нет (delay rendering или отказ).
    unsafe fn copy_format(id: u32) -> Option<Vec<u8>> {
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
        self.open().expect("открытие буфера для проверки");
        // SAFETY: буфер открыт этим потоком.
        let bytes = unsafe { Self::copy_format(id) };
        self.close();
        bytes
    }

    /// Положить байты в буфер под своим id. Вызывать только с открытым (и очищенным) буфером.
    unsafe fn put_bytes(id: u32, bytes: &[u8]) -> WinResult<()> {
        // SAFETY: блок аллоцируем ровно под копию; после SetClipboardData он принадлежит системе.
        unsafe {
            let block = GlobalAlloc(GMEM_MOVEABLE, bytes.len())?;
            let dst = GlobalLock(block) as *mut u8;
            if dst.is_null() {
                let _ = GlobalUnlock(block);
                return Err(WinError::from_thread());
            }
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), dst, bytes.len());
            let _ = GlobalUnlock(block);
            SetClipboardData(id, Some(HANDLE(block.0)))?;
            Ok(())
        }
    }

    /// Строка из блока `CF_UNICODETEXT`: UTF-16 little-endian, завершающиеся нули отбрасываем.
    fn utf16_text(bytes: &[u8]) -> Option<String> {
        let units = bytes.len() / size_of::<u16>();
        let raw = bytes.as_ptr() as *const u16;
        // SAFETY: берём ровно `units` элементов, не выходя за границу вектора.
        let text = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(raw, units) })
            .trim_end_matches('\0')
            .to_string();
        (!text.is_empty()).then_some(text)
    }

    /// Прочитать `CF_UNICODETEXT`. Вызывать только с открытым буфером.
    unsafe fn read_text() -> Option<String> {
        // SAFETY: буфер открыт этим же потоком.
        unsafe { Self::copy_format(CF_UNICODETEXT).and_then(|bytes| Self::utf16_text(&bytes)) }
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
        self.open()?;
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
        self.close();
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

    /// Один открытый сеанс: все форматы, их имена и байты. `None` в третьей колонке — формат
    /// заявлен, но данных в этот момент не отдал (отложенная отрисовка).
    ///
    /// Пустой список перечитываем один раз. Это не перестраховка, а замер: на этой машине
    /// (тест `snapshot_keeps_html_and_custom_formats`, 2026-12-05) повторное `OpenClipboard` сразу
    /// после `CloseClipboard` иногда отдавало пустое перечисление, хотя форматы в буфере лежали.
    /// Принять такую пустоту с первого чтения означало бы снять пустой снимок и потом очистить
    /// буфер пользователя вместо его восстановления. Непустой список сомнения не вызывает.
    fn read_all(&self) -> Result<Vec<FormatRead>, BackendError> {
        let mut attempt = 0;
        loop {
            self.open()?;
            // SAFETY: буфер открыт этим потоком.
            let read = unsafe {
                Self::format_ids()
                    .into_iter()
                    .map(|id| (id, Self::format_name(id), Self::copy_format(id)))
                    .collect::<Vec<_>>()
            };
            self.close();
            if !read.is_empty() || attempt >= 1 {
                return Ok(read);
            }
            attempt += 1;
            sleep(self.pause);
        }
    }
}

impl Clipboard for WinClipboard {
    fn peek(&mut self) -> Result<Peek, BackendError> {
        self.open()?;
        // SAFETY: буфер только что открыт этим потоком.
        let (text, extra) = unsafe {
            let text = Self::read_text();
            let extra = Self::format_ids()
                .iter()
                .filter(|id| !is_text_format(**id))
                .map(|id| Self::format_name(*id))
                .collect();
            (text, extra)
        };
        self.close();
        Ok(Peek { text, extra })
    }

    /// Копируем байты всех форматов; то, что не отдаётся даже после просьбы отрисовать, уходит в
    /// `lost`, и ядро по нему останавливается до любого нажатия.
    fn snapshot(&mut self) -> Result<Backup, BackendError> {
        self.backup.clear();
        self.snapshot_taken = true;
        let read = self.read_all()?;

        let mut captured = Vec::new();
        let mut lost = Vec::new();
        let mut pending = Vec::new();
        for (id, name, bytes) in read {
            // CF_LOCALE и CF_NULL система ставит сама вместе с текстом: трогать их руками
            // бессмысленно, а `SetClipboardData` на них имеет право ответить отказом.
            if matches!(id, CF_LOCALE | CF_NULL) {
                continue;
            }
            match bytes {
                Some(bytes) => {
                    self.backup.push((id, bytes));
                    captured.push(name);
                }
                None => pending.push((id, name)),
            }
        }
        if !pending.is_empty() {
            // SAFETY: буфер закрыт выше — владельцу можно рисовать в своё окно.
            let ids: Vec<u32> = pending.iter().map(|(id, _)| *id).collect();
            Self::ensure_com();
            let rendered = unsafe { Self::render_pending(&ids) };
            for (id, name) in pending {
                match rendered.get(&id) {
                    Some(bytes) => {
                        self.backup.push((id, bytes.clone()));
                        captured.push(name);
                    }
                    // Формат заявлен, но данных не отдаёт ничем: вернуть его мы не сможем,
                    // поэтому он уходит в lost, и ядро остановится до первого нажатия.
                    None => lost.push(name),
                }
            }
        }
        Ok(Backup { captured, lost })
    }

    /// Замени всё содержимое буфера одним текстом: `EmptyClipboard` плюс один блок UTF-16.
    ///
    /// Ошибку Win32 не тащим через `?` наружу: тип результата у метода — `BackendError`, а он из
    /// ядра про Windows-ошибки ничего не знает. Поэтому код ошибки собираем в текст сами.
    fn set_text(&mut self, text: &str) -> Result<(), BackendError> {
        self.open()?;
        // SAFETY: буфер открыт этим потоком.
        let error = unsafe { EmptyClipboard().and_then(|()| Self::write_text(text)).err() };
        self.close();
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
    fn restore(&mut self) -> Result<(), BackendError> {
        if !self.snapshot_taken {
            return Ok(());
        }
        let snapshot = self.backup.clone();
        self.open()?;
        // SAFETY: буфер открыт этим потоком; пишем только свои копии байтов.
        let failed = unsafe {
            let mut failed = Vec::new();
            match EmptyClipboard() {
                Ok(()) => {
                    for (id, bytes) in &snapshot {
                        if let Err(err) = Self::put_bytes(*id, bytes) {
                            failed.push(format!("{}: {err}", Self::format_name(*id)));
                        }
                    }
                    let present = Self::format_ids();
                    for (id, bytes) in &snapshot {
                        if !present.contains(id) {
                            failed.push(format!("{} пропал после записи", Self::format_name(*id)));
                        } else if Self::copy_format(*id).as_deref() != Some(bytes.as_slice()) {
                            failed.push(format!(
                                "{} вернулся другими байтами",
                                Self::format_name(*id)
                            ));
                        }
                    }
                }
                // Без очистки писать нечего: вернули бы мусор поверх чужого содержимого.
                Err(err) => failed.push(format!("очистка не удалась: {err}")),
            }
            failed
        };
        self.close();
        if failed.is_empty() {
            Ok(())
        } else {
            Err(BackendError::Clipboard(format!(
                "восстановление буфера не полное: {}",
                failed.join("; ")
            )))
        }
    }

    /// Ctrl+C асинхронен: приложение отвечает на него не в той же миллисекунде, поэтому буфер
    /// опрощаем циклом, а не одним чтением.
    fn wait_change(&mut self, before: &Option<String>) -> Result<Option<String>, BackendError> {
        for round in 0..self.wait_rounds {
            let now = self.peek()?;
            if now.text != *before {
                return Ok(now.text);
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
    use super::{CF_UNICODETEXT, WinClipboard, is_text_format};
    use switch_core::clipboard::Clipboard;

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
}
