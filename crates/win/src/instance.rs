//! Единственный «боевой» слушатель клавиатуры в системе.
//!
//! Низкоуровневый хук ставит каждый процесс свой, и вызываются они в обратном порядку установки.
//! Значит два запущенных switch дерутся за одну комбинацию: тот, что стартовал позже, прячет
//! нажатие (`consume`) и предыдущий экземпляр перестаёт его видеть. Со стороны это выглядит как
//! «программа не работает», хотя она слушает — поэтому второй слушатель просто не запускаем.

use windows::Win32::Foundation::{
    CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, SetLastError, WIN32_ERROR,
};
use windows::Win32::System::Threading::CreateMutexW;
use windows::core::PCWSTR;

/// Имя мьютекса слушателя. Префикс `Local\` — видно только в текущей сессии входа в систему,
/// то есть под другим пользователем на той же машине можно запустить свой экземпляр.
pub const LISTENER: &str = "Local\\QEX.Switch.listener";

/// Имя мьютекса окна настройки. Нужен именно окну, а не только трею: трей держит ребёнка в своей
/// памяти, а слушатель после «Сохранить» перезапускает себя (сигнал Reload) и слот забывает. Без
/// охраны второй клик открыл бы второе окно, идентичное первым — два рекордера читали бы одни и те
/// же нажатия, и человек не понял бы, какое окно что записало.
pub const SETTINGS: &str = "Local\\QEX.Switch.settings";

/// Держит захват имени: пока объект жив, второй [`acquire`] с тем же именем откажет.
///
/// В `main` он нужен только как «охранитель» — значение не читается, но и выкидывать его сразу
/// нельзя: освободится имя раньше, чем процесс закончит слушать.
#[derive(Debug)]
pub struct Guard(HANDLE);

impl Drop for Guard {
    fn drop(&mut self) {
        // Без CloseHandle имя освободилось бы только при выходе процесса. Для теста, который
        // проверяет «освободил — снова взял», это принципиально.
        let closed = unsafe { CloseHandle(self.0) };
        debug_assert!(
            closed.is_ok(),
            "мьютекс {LISTENER} принадлежал этому процессу"
        );
    }
}

/// Занять имя `name`. Отказ — это и занятое имя, и сбой Win32: вызывающему в обоих случаях
/// нужно напечатать причину и не слушать клавиатуру, различать их поведению незачем.
pub fn acquire(name: &str) -> Result<Guard, String> {
    // Windows ждёт UTF-16 с завершающим нулём: `String` в такой вид напрямую не превращается,
    // поэтому собираем вектор кодовых единиц и передаём указатель на него.
    let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();

    // Атрибуты безопасности не нужны, `true` — владеть мьютексом сразу: нам важен сам факт,
    // что имя занято, а не очереди ожидания.
    //
    // Код ошибки обнуляем НАМЕРЕННО (пункт 2.6 аудита 2026-12-06): `CreateMutexW` при успехе его НЕ
    // пишет, поэтому решение ниже читает то, что оставил любой предыдущий неудачный Win32-вызов
    // этого потока. Если там случайно залёг `ERROR_ALREADY_EXISTS`, единственный экземпляр отказался
    // бы слушать, а в журнале появилось бы «экземпляр уже запущен» без второго процесса. Тот же
    // приём уже применён в `console::prepare_stdio` (`:136-139`).
    // SAFETY: `SetLastError` только пишет код ошибки в хранилище потока и ничего не читает,
    // поэтому вызов безопасен при любом значении.
    unsafe { SetLastError(WIN32_ERROR(0)) };
    let handle = unsafe { CreateMutexW(None, true, PCWSTR(wide.as_ptr())) }
        .map_err(|err| format!("CreateMutexW: {err}"))?;

    // CreateMutexW возвращает успешный указатель и при уже существующем объекте — отличает
    // случай только последний код ошибки.
    if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
        unsafe {
            let _ = CloseHandle(handle);
        }
        return Err("экземпляр уже запущен: второй спрятал бы клавиши от первого".into());
    }

    Ok(Guard(handle))
}

#[cfg(test)]
mod tests {
    use super::{ERROR_ALREADY_EXISTS, SetLastError, acquire};

    #[test]
    fn second_acquire_with_same_name_is_refused() {
        let name = "Local\\QEX.Switch.test.same";
        let _first = acquire(name).expect("первый запуск должен взять имя");
        let err = acquire(name).expect_err("второй запуск обязан отказаться");
        assert!(err.contains("уже запущен"), "неожиданная причина: {err}");
    }

    #[test]
    fn a_stale_last_error_does_not_fake_a_second_instance() {
        // Пункт 2.6 аудита 2026-12-06: чужой `ERROR_ALREADY_EXISTS`, оставленный в хранилище потока,
        // не должен решить за нас, что экземпляр уже запущен. Код ошибки хранится на поток, а
        // `acquire` вызывается отсюда же, без перескока на другую нить, поэтому тест детерминирован
        // даже при параллельном прогоне.
        //
        // Замер этой правки (2026-12-08, Windows 10.0.26300): тест проходил и БЕЗ обнуления —
        // `CreateMutexW` на свежем имени сам пишет нулевой код. Значит воспроизвести отказ на этой
        // версии не удалось, и тест охраняет контракт, а не доказывает нужность строки; сама строка
        // остаётся как страховка от реализации, которая кода ошибки не сбрасывает.
        // SAFETY: вызов пишет код ошибки в хранилище потока, ничего не читая.
        unsafe { SetLastError(ERROR_ALREADY_EXISTS) };
        let name = "Local\\QEX.Switch.test.stale";
        let guard = acquire(name).expect("унаследованный код ошибки не должен запретить имя");
        drop(guard);
    }

    #[test]
    fn other_names_do_not_conflict() {
        let _a = acquire("Local\\QEX.Switch.test.left").unwrap();
        let _b = acquire("Local\\QEX.Switch.test.right").unwrap();
    }

    #[test]
    fn dropping_the_guard_frees_the_name() {
        let name = "Local\\QEX.Switch.test.released";
        let first = acquire(name).unwrap();
        drop(first);
        drop(acquire(name).expect("после освобождения имя снова свободно"));
    }
}
