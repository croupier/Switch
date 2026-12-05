//! Журнал событий: строка с локальным временем в файл и, опционально, в консоль.

use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use chrono::Local;

pub fn stamp() -> String {
    Local::now().format("%Y-%m-%d %H:%M:%S%.3f").to_string()
}

pub struct Journal {
    path: PathBuf,
    file: Mutex<Option<std::fs::File>>,
    mirror: bool,
}

impl Journal {
    pub fn open(path: PathBuf, mirror: bool) -> std::io::Result<Self> {
        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .ok();
        Ok(Self {
            path,
            file: Mutex::new(file),
            mirror,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn file_failed(&self) -> bool {
        self.file.lock().map(|g| g.is_none()).unwrap_or(true)
    }

    pub fn line(&self, msg: &str) {
        let line = format!("{}  {msg}\n", stamp());
        if let Ok(mut guard) = self.file.lock()
            && let Some(file) = guard.as_mut()
        {
            let _ = file.write_all(line.as_bytes());
            let _ = file.flush();
        }
        if self.mirror {
            eprint!("{line}");
        }
    }
}
