//! Единственный «боевой» слушатель клавиатуры в системе — замок на файле (`flock`).
//!
//! Смысл тот же, что и у именованного мьютекса в `crates/win`: два запущенных switch дерутся за одну
//! комбинацию, и позже стартовавший прячет нажатия от первого. Со стороны это выглядит как «программа
//! не работает», хотя она слушает, — поэтому второй слушатель не запускаем.
//!
//! Два отличия от Windows, и оба видны в этом файле:
//!
//! 1. Замок держит не ручка ядра с именем, а открытое файловое описание. Блокировку снимает ядро —
//!    и при штатном выходе, и при `kill -9`, поэтому «мёртвый экземпляр держит имя» невозможно.
//! 2. Message-only окна здесь нет, и [`crate::ipc::owner`] не может спросить у системы, кому
//!    принадлежит приёмник сигналов. Поэтому владелец пишет в файл свой pid, а [`owner_pid`] читает
//!    его и проверяет, что процесс жив.

use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

use switch_core::config::support_dir;

/// Замок слушателя. Имена — имена файлов в каталоге программы, а не системные имена ядра, поэтому
/// префикс `Local\` из Windows-версии здесь не нужен: каталог и так принадлежит одному пользователю.
pub const LISTENER: &str = "listener.lock";

/// Замок окна настройки. Нужен отдельно от слушателя: окно переживает перезапуск слушателя по
/// Reload, и без охраны второй клик открыл бы второе окно, идентичное первому.
pub const SETTINGS: &str = "settings.lock";

/// Держит захват: пока объект жив, второй [`acquire`] с тем же файлом откажет.
///
/// В `main` нужен только как охранитель — значение не читается, но и выкидывать сразу нельзя.
#[derive(Debug)]
pub struct Guard {
    /// Само файловое описание и есть замок: закрытие дескриптора снимает блокировку, отдельного
    /// `flock(LOCK_UN)` нет нарочно — так блокировка переживает и `kill -9`, и панику потока.
    _file: File,
}

/// Занять замок по имени из каталога программы.
pub fn acquire(name: &str) -> Result<Guard, String> {
    let dir = support_dir().ok_or("нет HOME: каталог файлов программы не определён")?;
    std::fs::create_dir_all(&dir)
        .map_err(|err| format!("не создать каталог {}: {err}", dir.display()))?;
    acquire_path(&dir.join(name))
}

/// Занять замок конкретного файла. Отдельная функция потому, что тестам нельзя писать в реальный
/// каталог программы: они бы мешали живому слушателю.
pub fn acquire_path(path: &Path) -> Result<Guard, String> {
    // `truncate(false)` обязателен: иначе вторая попытка срежет pid первого экземпляра до того, как
    // мы узнаем, что замок занят, и сообщение об отказе потеряет pid.
    let mut file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(path)
        .map_err(|err| format!("не открыть замок {}: {err}", path.display()))?;

    // SAFETY: дескриптор живёт в `file`, а `file` — в возвращаемом [`Guard`].
    let taken = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
    if taken != 0 {
        let err = std::io::Error::last_os_error();
        if err.raw_os_error() == Some(libc::EWOULDBLOCK) {
            // Отказ обязан содержать слово «уже запущен»: именно его печатает и Windows-слой, и по
            // нему человек отличает «второй экземпляр» от системной ошибки.
            return Err(match read_pid(path) {
                Some(pid) => format!(
                    "экземпляр уже запущен (pid {pid}): второй спрятал бы клавиши от первого"
                ),
                None => "экземпляр уже запущен: второй спрятал бы клавиши от первого".to_string(),
            });
        }
        return Err(format!("flock({}): {err}", path.display()));
    }

    // pid в файл — чтобы [`crate::ipc::owner`] нашёл работающий экземпляр. Запись не удаётся только
    // на отказе диска; слушать при этом можно, но вытеснение по Takeover перестанет находить нас.
    let pid = std::process::id().to_string();
    let written = file
        .set_len(0)
        .and_then(|_| file.rewind())
        .and_then(|_| file.write_all(pid.as_bytes()));
    if let Err(err) = written {
        eprintln!("instance: не записать pid в {}: {err}", path.display());
    }
    Ok(Guard { _file: file })
}

/// Pid экземпляра, держащего замок `name`, если файл читается и процесс жив.
pub fn owner_pid(name: &str) -> Option<u32> {
    let dir = support_dir()?;
    let pid = read_pid(&dir.join(name))?;
    crate::process::alive(pid).then_some(pid)
}

fn read_pid(path: &Path) -> Option<u32> {
    let mut text = String::new();
    File::open(path)
        .ok()?
        .read_to_string(&mut text)
        .ok()?;
    text.trim().parse::<u32>().ok()
}

#[cfg(test)]
mod tests {
    use super::acquire_path;
    use std::path::PathBuf;

    fn temp_lock(tag: &str) -> PathBuf {
        let mut path = std::env::temp_dir();
        path.push(format!("qex-switch-mac-{tag}-{}.lock", std::process::id()));
        path
    }

    #[test]
    fn second_acquire_with_same_path_is_refused() {
        let path = temp_lock("same");
        let _first = acquire_path(&path).expect("первый запуск должен взять замок");
        let err = acquire_path(&path).expect_err("второй запуск обязан отказаться");
        assert!(err.contains("уже запущен"), "неожиданная причина: {err}");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn other_paths_do_not_conflict() {
        let left = temp_lock("left");
        let right = temp_lock("right");
        let _a = acquire_path(&left).unwrap();
        let _b = acquire_path(&right).unwrap();
        let _ = std::fs::remove_file(&left);
        let _ = std::fs::remove_file(&right);
    }

    #[test]
    fn dropping_the_guard_frees_the_lock() {
        let path = temp_lock("released");
        let first = acquire_path(&path).unwrap();
        drop(first);
        drop(
            acquire_path(&path).expect("после закрытия дескриптора замок снова свободен"),
        );
        let _ = std::fs::remove_file(&path);
    }
}
