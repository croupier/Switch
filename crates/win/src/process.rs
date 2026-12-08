//! Жив ли процесс с чужим pid — без окна и без права читать его память.
//!
//! Зачем нужно. Окно настройки просит слушателя притупить перекодировку ([`crate::ipc::Signal::Pause`])
//! и везёт в `lParam` свой pid. Если окно не закрыли, а убили (`taskkill`, вылет, смерть родителя),
//! сигнал `Resume` никто не пришлёт, и программа осталась бы глухой к хоткеям до следующей
//! перезагрузки. Поэтому слушатель раз в секунду смотрит, жив ли ещё pid окна.
//!
//! Почему `PROCESS_QUERY_LIMITED_INFORMATION`, а не ручка `SYNCHRONIZE`. Окошко может быть запущено
//! из другой учётной записи, и тогда `SYNCHRONIZE` не дадут; ограниченный запрос доступен даже без
//! админских прав и при этом даёт `GetExitCodeProcess` — ровно то, что нужно для «жив или нет».
//!
//! Ограничение принято осознанно: pid переиспользуется. Если окно умерло, а система отдала его
//! номер другой программе, пауза протянется, пока жива та. Снимает её всё равно штатный `Resume`
//! при закрытии окна, а эта проверка — страховка от убитого процесса, поэтому сравнивать ещё и
//! имя исполняемого файла здесь не стали.

use windows::Win32::Foundation::CloseHandle;
use windows::Win32::System::Threading::{
    GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE,
    TerminateProcess,
};

/// Код выхода «процесс ещё работает» (`STILL_ACTIVE` из WinBase.h).
const STILL_ACTIVE: u32 = 259;

/// True, если процесс с таким pid жив. False — если pid нулевой, процесса нет, доступа нет или он
/// уже завершился (код выхода не `STILL_ACTIVE`).
pub fn alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    let Ok(handle) = (unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }) else {
        return false;
    };
    let mut code = 0u32;
    let query = unsafe { GetExitCodeProcess(handle, &mut code) };
    // Ручку закрываем в любом случае: процесс чужой, а счётчик объектов — наш.
    let _ = unsafe { CloseHandle(handle) };
    query.is_ok() && code == STILL_ACTIVE
}

/// Убить процесс по pid. Нужен как последняя попытка при вытеснении: новый экземпляр попросил
/// старый штатно выгрузиться ([`crate::ipc::Signal::Takeover`]), тот не ответил за отведённое
/// время, и имя слушателя продолжает занятым.
///
/// Почему это вообще допустимо: второй слушатель хуже мёртвого. Пока старый жив, новый не может
/// занять мьютекс, и человек видит в трее иконку, которая слушает НЕ тот конфиг, который он только
/// что сохранил. Принудительный снимок теряет небуферизованные строки журнала — поэтому [`terminate`]
/// вызывается только после штатной просьбы, а не вместо неё.
pub fn terminate(pid: u32) -> Result<(), String> {
    if pid == 0 {
        return Err("нет pid: сигнала от нашего слушателя не было".into());
    }
    let Ok(handle) = (unsafe { OpenProcess(PROCESS_TERMINATE, false, pid) }) else {
        // Доступа нет, если процесс уже умер (pid отдан другому) или если он принадлежит другой
        // учётной записи.
        return Err(format!(
            "OpenProcess({pid}): отказано в доступе или процесса нет"
        ));
    };
    let killed = unsafe { TerminateProcess(handle, 1) };
    let _ = unsafe { CloseHandle(handle) };
    killed.map_err(|err| format!("TerminateProcess({pid}): {err}"))
}

#[cfg(test)]
mod tests {
    use super::alive;

    #[test]
    fn own_process_is_alive() {
        assert!(alive(std::process::id()), "себя мы видим живым");
    }

    #[test]
    fn zero_and_absurd_pids_are_not_alive() {
        // Ноль — это «отправитель не наш»: именно так приходит сигнал от программы, которая
        // зарегистрировала наше имя сообщения сама.
        assert!(!alive(0), "pid 0 — не процесс");
        // 0xFFFF... заведомо не отдаётся под процесс на этой машине.
        assert!(!alive(u32::MAX), "несуществующий pid не жив");
    }
}
