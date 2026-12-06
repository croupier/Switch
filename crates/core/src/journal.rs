//! Журнал событий: строка с локальным временем в файл и, опционально, в консоль.
//!
//! Файл нужен потому, что слушатель работает без окна: человек видит только иконку в трее, а
//! разбираясь с жалобой «не сработало», мы читаем именно журнал.
//!
//! Потолок размера: программа живёт в лотке месяцами и пишет в один файл. Замер 2026-12-06 —
//! 161 159 Б за сутки активной отладки; на боевой машине такие сутки не последние. Поэтому файл
//! крутится: как только строка выводит его за `max_bytes`, он переезжает в `<имя>.1`, а журнал
//! продолжается с нуля. Копия одна — это кольцо из двух файлов, а не архив: держим свежее, за что
//! и платим максимум двумя `max_bytes` на диске.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use chrono::Local;

/// Потолок одного файла журнала по умолчанию, байт. 1 МиБ — это десятки тысяч строк, то есть
/// несколько недель обычных срабатываний; при этом файл остаётся открытым в редакторе без тормозов.
pub const DEFAULT_MAX_BYTES: u64 = 1024 * 1024;

/// Куда переезжает полный файл.
fn backup_path(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(".1");
    PathBuf::from(name)
}

struct Sink {
    /// `None` — писать в файл некуда: его не открыли или он выключен пустым `log_file`.
    file: Option<fs::File>,
    /// Сколько байт в текущем файле. Считаем инкрементом, чтобы не дёргать `metadata()` на каждую
    /// строку: строка пишется на каждое срабатывание и на каждое нажатие в режиме записи хоткея.
    written: u64,
}

pub struct Journal {
    path: PathBuf,
    sink: Mutex<Sink>,
    mirror: bool,
    max_bytes: u64,
    /// Файл выключен намеренно — тогда `file_failed()` не должен сигнализировать о проблеме.
    disabled: bool,
}

impl Journal {
    /// Открыть журнал с потолком по умолчанию.
    pub fn open(path: PathBuf, mirror: bool) -> std::io::Result<Self> {
        Self::with_max(path, mirror, DEFAULT_MAX_BYTES)
    }

    /// Открыть журнал. `max_bytes = 0` — не ограничивать размер (съём мер, длительная отладка).
    pub fn with_max(path: PathBuf, mirror: bool, max_bytes: u64) -> std::io::Result<Self> {
        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .ok();
        let written = file
            .as_ref()
            .and_then(|f| f.metadata().ok())
            .map(|m| m.len())
            .unwrap_or(0);
        let journal = Self {
            path,
            sink: Mutex::new(Sink { file, written }),
            mirror,
            max_bytes,
            disabled: false,
        };
        // Файл мог перерасти потолок, пока программа не работала: например, человек уменьшил
        // `log_max_bytes` в конфиге. Иначе первая же строка дописала бы в переполненный файл.
        if max_bytes > 0
            && written > max_bytes
            && let Ok(mut sink) = journal.sink.lock()
        {
            Self::rotate(&mut sink, &journal.path);
        }
        Ok(journal)
    }

    /// Журнал только в консоль: файл не создаётся и не открывается.
    pub fn console_only(mirror: bool) -> Self {
        Self {
            path: PathBuf::new(),
            sink: Mutex::new(Sink {
                file: None,
                written: 0,
            }),
            mirror,
            max_bytes: 0,
            disabled: true,
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Не пишет ли в файл вопреки настройке (диск, права, занятый путь).
    pub fn file_failed(&self) -> bool {
        if self.disabled {
            return false;
        }
        self.sink.lock().map(|s| s.file.is_none()).unwrap_or(true)
    }

    pub fn line(&self, msg: &str) {
        let line = format!("{}  {msg}\n", stamp());
        if let Ok(mut sink) = self.sink.lock()
            && let Some(file) = sink.file.as_mut()
        {
            let _ = file.write_all(line.as_bytes());
            let _ = file.flush();
            sink.written += line.len() as u64;
            if self.max_bytes > 0 && sink.written > self.max_bytes {
                Self::rotate(&mut sink, &self.path);
            }
        }
        if self.mirror {
            eprint!("{line}");
        }
    }

    /// Переезд полного файла в `<имя>.1` и продолжение с нуля. Под тем же замком, что и запись,
    /// поэтому строки не могут разделиться между старым и новым файлом.
    fn rotate(sink: &mut Sink, path: &Path) {
        // Дескриптор закрываем до переименования: на Windows открытый файл не переименовать.
        sink.file = None;
        if fs::rename(path, backup_path(path)).is_ok() {
            sink.file = OpenOptions::new().create(true).append(true).open(path).ok();
        }
        // Счётчик обнуляем и в случае неудачи: иначе каждая следующая строка лезла бы в `rotate`
        // и журнал остановился бы на попытке переименовать. Лучше переполненный файл, чем молчание.
        sink.written = 0;
    }
}

pub fn stamp() -> String {
    Local::now().format("%Y-%m-%d %H:%M:%S%.3f").to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Каталог с уникальным именем: тесты гоняются параллельно и не должны толкаться в одном файле.
    fn tmp(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "qex-journal-{tag}-{}-{}",
            std::process::id(),
            stamp().replace([' ', ':', '.'], "-")
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Длина одной строки: 23 символа штампа, два пробела, перевод строки и тело.
    fn line_len(body: usize) -> usize {
        23 + 2 + body + 1
    }

    #[test]
    fn full_file_moves_to_backup_and_continues_from_zero() {
        let dir = tmp("rotate");
        let path = dir.join("switch.log");
        // Потолок между «одна строка» и «две строки», чтобы ротация случилась ровно на второй.
        let max = 120usize;
        assert!(
            line_len(40) < max && 2 * line_len(40) > max,
            "проверка сама для себя замера"
        );
        let journal = Journal::with_max(path.clone(), false, max as u64).unwrap();
        journal.line(&"X".repeat(40));
        assert_eq!(
            fs::read(&path).unwrap().len(),
            line_len(40),
            "сначала просто пишем"
        );
        journal.line(&"Y".repeat(40));
        journal.line(&"Z".repeat(40));
        drop(journal);

        // Переезжает всё, что накопилось к моменту превышения, — обе переполнившие файл строки.
        let backup = fs::read(backup_path(&path)).unwrap();
        let current = fs::read(&path).unwrap();
        assert_eq!(
            backup.len(),
            2 * line_len(40),
            "в бэкапе — вытесненное содержимое"
        );
        assert!(backup.windows(1).any(|w| w == b"X") && backup.windows(1).any(|w| w == b"Y"));
        assert_eq!(
            current.len(),
            line_len(40),
            "после ротации файл начинается заново"
        );
        assert!(current.windows(1).any(|w| w == b"Z"));
        fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn oversized_file_is_rotated_on_open() {
        let dir = tmp("open");
        let path = dir.join("switch.log");
        fs::write(&path, vec![b'x'; 500]).unwrap();
        drop(Journal::with_max(path.clone(), false, 100).unwrap());
        assert_eq!(fs::read(&path).unwrap().len(), 0, "новый файл пуст");
        assert_eq!(fs::read(backup_path(&path)).unwrap().len(), 500);
        fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn zero_limit_never_rotates() {
        let dir = tmp("nolimit");
        let path = dir.join("switch.log");
        let journal = Journal::with_max(path.clone(), false, 0).unwrap();
        for _ in 0..50 {
            journal.line("строка, которая точно переполнила бы любой разумный потолок");
        }
        drop(journal);
        assert!(
            fs::read(backup_path(&path)).is_err(),
            "бэкапа быть не должно"
        );
        assert!(fs::read(&path).unwrap().len() > 50 * 60);
        fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn console_only_creates_no_file_and_reports_no_failure() {
        let dir = tmp("console");
        let journal = Journal::console_only(false);
        journal.line("это не должно нигде сохраниться");
        assert!(!journal.file_failed(), "выключенный файл — не ошибка");
        assert!(
            fs::read_dir(&dir).unwrap().next().is_none(),
            "в каталоге не должно появиться файлов"
        );
        fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn broken_path_is_reported_as_failure() {
        // Каталог несуществующий: открыть файл нельзя, и `file_failed` обязан это показать.
        let path = std::env::temp_dir()
            .join("qex-нет-такого-каталога")
            .join("switch.log");
        let journal = Journal::with_max(path, false, 100).unwrap();
        assert!(journal.file_failed());
        // Пустая строка в журнал не должна паниковать: писать некуда, но и падать незачем.
        journal.line("эту строку не прочитает никто");
    }
}
