//! Окно нашей консоли: что это за окно и как показать его человеку.
//!
//! Запись хоткея живёт в консоли, а консоль на этой машине создаёт не мы: окно принадлежит
//! терминальному хосту (Windows Terminal либо легаси `conhost.exe`), и процесс-родитель не может
//! знать, появилось ли оно вообще. Отсюда дефект, который этот модуль лечит: пункт меню трея
//! отрабатывает, рекордер слушает клавиши, а человек окна не видит — оно осталось где-то под
//! другими окнами без фокуса.
//!
//! Что здесь важно понимать (замеры 2026-12-06, `.sandbox/restart-stand.log`):
//!
//! * `GetConsoleWindow()` под ConPTY возвращает служебное **невидимое** окно `PseudoConsoleWindow`
//!   процесса `cmd.exe`, а не то окно, которое человек видит на экране. Верхний уровень принадлежит
//!   хосту — `windowsterminal.exe` с классом `CASCADIA_HOSTING_WINDOW_CLASS` — и наш процесс ничего
//!   про него не знает: у хоста столько окон-вкладок, сколько открыто, и выбора «наше» нет.
//! * Поэтому окно помечается изнутри: рекордер вызывает [`set_title`] и кладёт в заголовок маркер
//!   `#QEXSW<токен>#`, а [`window_by_marker`] ищет верхнее окно с этим маркером через `EnumWindows`
//!   (совпадение «содержит»: Windows Terminal дописывает к заголовку имя профиля). Токен задаёт тот,
//!   кто будет искать, — трей порождает `cmd.exe`, рекордер его ребёнок, и pid-и не совпадают.
//! * Маркер появляется не мгновенно: хост обновляет заголовок своего окна асинхронно. Первая попытка
//!   сразу после `SetConsoleTitleW` его не находит (в журнале это видно по строке «до»), поэтому
//!   поиск повторяется с паузой — [`wait_for_marker`] для уже открытого окна и
//!   [`raise_after_spawn`] для только что запущенного.
//! * Окно чужое, поэтому отказ переднего плана — норма: право менять его система отдаёт тому, кто
//!   получил последний ввод, а клика по иконке трея для этого не всегда хватает. Отсюда несколько
//!   попыток по убыванию «вежливости» — `BringWindowToTop`, `SetForegroundWindow`,
//!   `SwitchToThisWindow` (механизм переключения задач оболочки, ограничений переднего плана у него
//!   нет) — и `FlashWindowEx` в конце как страховка. После каждой проверяем `GetForegroundWindow()`
//!   (с учётом `GA_ROOT`: фокус может держать дочерний элемент терминала) и пишем в журнал: без
//!   замера мы бы гадали, какой из вызовов сработал.
//!
//! Все функции вызываются из процессов без слушателя клавиатуры: из рекордера (`--set-hotkey`,
//! `--set-double-hotkey`) и из потока трея, который поднимает окно по второму клику.

use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM};
use windows::Win32::System::Console::{GetConsoleWindow, SetConsoleTitleW};
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_FORMAT, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    BringWindowToTop, EnumWindows, FLASHW_ALL, FLASHWINFO, FlashWindowEx, GA_ROOT, GetAncestor,
    GetClassNameW, GetForegroundWindow, GetWindowTextLengthW, GetWindowTextW,
    GetWindowThreadProcessId, IsIconic, IsWindow, IsWindowVisible, SW_RESTORE, SetForegroundWindow,
    ShowWindow, SwitchToThisWindow, WNDENUMPROC,
};
use windows::core::{BOOL, PCWSTR, PWSTR};

/// Снимок окна консоли: всё, что нужно для журнала и для проверки «показали ли мы его».
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Info {
    /// Значение `HWND` как число: указатель в лог удобнее печатать в шестнадцатеричном виде,
    /// а само окно нам нужно только внутри этого модуля.
    pub hwnd: isize,
    /// Процесс-хост окна (Windows Terminal или conhost), а не наш.
    pub host_pid: u32,
    /// Имя хоста без пути, в нижнем регистре.
    pub host: String,
    /// Класс окна: `CASCADIA_HOSTING_WINDOW_CLASS` у Windows Terminal, `ConsoleWindowClass` у легаси.
    pub class: String,
    /// Заголовок окна — по нему человек и ищет нужное окно на панели задач.
    pub title: String,
    pub visible: bool,
    /// Окно свёрнуто: тогда одного подъёма мало, нужен `ShowWindow(SW_RESTORE)`.
    pub iconic: bool,
    /// Это окно уже переднее: поднимать нечего.
    pub foreground: bool,
}

impl Info {
    /// Одна строка для журнала/протокола: что за окно и в каком состоянии.
    pub fn line(&self) -> String {
        format!(
            "окно hwnd={:#x} хост={} (pid {}) класс={} заголовок={:?} visible={} iconic={} foreground={}",
            self.hwnd, self.host, self.host_pid, self.class, self.title, self.visible, self.iconic,
            self.foreground
        )
    }
}

/// Окно консоли этого процесса, если оно есть.
///
/// `None` означает «консоли нет вовсе»: запуск двойным кликом либо вывод в `NUL`. Поднимать в
/// таком случае нечего, и вызывающий код обязан это пережить молча.
pub fn hwnd() -> Option<HWND> {
    let window = unsafe { GetConsoleWindow() };
    // GetConsoleWindow возвращает NULL без консоли и не обязан сообщать ошибку — сравнение с
    // нулём и есть единственный признак.
    if window.0.is_null() {
        None
    } else {
        Some(window)
    }
}

/// Уникальный маркер в заголовке: по нему ищем верхнее окно терминала. Само окно нам не
/// принадлежит (его создал хост), и по `GetConsoleWindow()` его не найти.
const NEEDLE_PREFIX: &str = "#QEXSW";

/// Маркер задаёт тот, кто будет окно искать: трей порождает `cmd.exe`, а рекордер — его ребёнок,
/// поэтому pid-и не совпадают. Токен передаётся в аргументах запуска и попадает в заголовок.
///
/// Замыкающая решётка нужна, иначе поиск по токену «1» нашёл бы окно токена «12».
fn needle(token: &str) -> String {
    format!("{NEEDLE_PREFIX}{token}#")
}

/// Заголовок окна записи для токена: человеку видно назначение, нам — маркер в конце строки.
pub fn title_for(token: &str) -> String {
    format!("QEX Switch · запись хоткея · {}", needle(token))
}

/// Маркер по умолчанию: рекордер, запущенный человеком из терминала, помечает окно своим pid —
/// поднимать его всё равно некому, но в журнале строка становится разборчивой.
pub fn own_token() -> String {
    std::process::id().to_string()
}

/// Записать маркер в заголовок своей консоли. Делает сам рекордер при старте: окно появляется
/// раньше, чем нас успели позвать.
///
/// `SetConsoleTitleW` пишет в консоль, к которой процесс прицеплен, а показывает её хост — по
/// своему вкусу (Windows Terminal добавляет имя профиля), поэтому дальше ищем «содержит», а не
/// «равно».
pub fn set_title(token: &str) -> bool {
    // Без консоли `SetConsoleTitleW` может вернуть успех в никуда (замер 2026-12-06: GUI-процесс
    // с `CREATE_NEW_CONSOLE` отвечает «null» на `GetConsoleWindow()`, но запись заголовка
    // проходит). Честнее сказать «не записан»: маркера всё равно не будет видно.
    if hwnd().is_none() {
        return false;
    }
    let wide: Vec<u16> = title_for(token)
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    // Возвращает HRESULT-обёртку, и «успех» означает лишь «функция отработала». Заголовок всё
    // равно перечитываем в `top_window`: у `CONOUT$` из чужого потока он мог и не обновиться.
    unsafe { SetConsoleTitleW(PCWSTR(wide.as_ptr())) }.is_ok()
}

/// Одно перечисление всех верхних окон: то, в заголовке которого лежит наш маркер.
fn window_by_marker(token: &str) -> Option<HWND> {
    let mut state = SearchState {
        needle: needle(token),
        found: None,
    };
    // SAFETY: `state` жив до конца EnumWindows, колбэк читает и пишет только в него.
    unsafe {
        let callback: WNDENUMPROC = Some(collect_top);
        let _ = EnumWindows(callback, LPARAM(&mut state as *mut _ as isize));
    }
    state.found
}

/// Сколько раз перечитать окна в ожидании маркера и с каким шагом. Замер 2026-12-06
/// (`.sandbox/window-probe-last.txt`): сразу после `SetConsoleTitleW` первого перечисления
/// маркера нет — хост обновляет заголовок своего окна асинхронно, и окно ищется уже после того,
/// как мы подняли что-то другое.
const SEARCH_ATTEMPTS: usize = 12;
const SEARCH_STEP_MS: u64 = 25;

/// Сколько ждём окно после запуска ребёнка-рекордера: процессу нужно время подняться и записать
/// маркер. 30 шагов по 100 мс = до 3 с, и это только в отдельном потоке (см. [`raise_after_spawn`]).
const SPAWN_ATTEMPTS: usize = 30;
const SPAWN_STEP_MS: u64 = 100;

/// Окно с маркером, с коротким ожиданием: заголовок появляется не в тот же миг.
///
/// Ждём суммарно не больше 300 мс: вызов сидит в потоке трея, который крутит цикл сообщений, и
/// длинная пауза выглядела бы как зависшая иконка.
fn wait_for_marker(token: &str) -> Option<HWND> {
    for attempt in 0..SEARCH_ATTEMPTS {
        if let Some(window) = window_by_marker(token) {
            return Some(window);
        }
        if attempt + 1 < SEARCH_ATTEMPTS {
            std::thread::sleep(std::time::Duration::from_millis(SEARCH_STEP_MS));
        }
    }
    None
}

/// Верхнее окно терминала, в котором нас видно: сначала по маркеру, потом через родителя
/// псевдоконсоли (`GA_ROOT`), и только потом — сама псевдоконсоль.
///
/// Порядок важен: маркер находит окно именно нужного запуска, а `GA_ROOT` — любое верхнее окно,
/// к которому прикреплена наша консоль (под `wt.exe` это и есть нужное окно, и маркер там может
/// ещё не отпечататься, если хост переписал заголовок).
pub fn top_window(token: &str) -> Option<HWND> {
    // Маркер сначала и обязательно сам по себе: у процесса без консоли (поток трея) `hwnd()` —
    // `None`, а окно записи при этом находится отлично (замер 2026-12-06).
    if let Some(found) = window_by_marker(token) {
        return Some(found);
    }
    let console = hwnd()?;
    // SAFETY: окно живое (проверили в hwnd), GA_ROOT спрашивает «верхнее окно, которому
    // принадлежит это». Псевдоконсоль ни к кому не прикреплена — тогда NULL, и оставляем её саму.
    let root = unsafe { GetAncestor(console, GA_ROOT) };
    if root.0.is_null() {
        Some(console)
    } else {
        Some(root)
    }
}

/// Собирает верхние окна с нашим маркером в заголовке.
///
/// Колбэк обязан быть свободной функцией (`WNDENUMPROC`), а состояние передаём через `LPARAM` —
/// это единственный способ что-то донести в колбэк.
unsafe extern "system" fn collect_top(window: HWND, lparam: LPARAM) -> BOOL {
    // SAFETY: указатель сюда положил `top_window`, и живёт объект дольше перечисления.
    let state = unsafe { &mut *(lparam.0 as *mut SearchState) };
    let text = title(window);
    if !text.is_empty() && text.contains(&state.needle) {
        state.found = Some(window);
        // Ложь останавливает перечисление: дальше искать незачем, окно найдено.
        return false.into();
    }
    true.into()
}

struct SearchState {
    needle: String,
    found: Option<HWND>,
}

/// Состояние конкретного окна: хост, класс, заголовок, видимость.
pub fn info(window: HWND) -> Info {
    let mut pid = 0u32;
    // Поток окна нам не нужен: мы не отправляем ему сообщений, только просим систему показать.
    unsafe { GetWindowThreadProcessId(window, Some(&mut pid)) };

    Info {
        hwnd: window.0 as isize,
        host_pid: pid,
        host: process_name(pid),
        class: class_name(window),
        title: title(window),
        visible: unsafe { IsWindowVisible(window).as_bool() },
        iconic: unsafe { IsIconic(window).as_bool() },
        foreground: on_top(window),
    }
}

/// Строка «что видно сейчас» для журнала. Без консоли — честное «консоли нет».
pub fn describe(token: &str) -> String {
    let Some(window) = top_window(token).or_else(hwnd) else {
        return "консоли нет (GetConsoleWindow = NULL)".to_string();
    };
    info(window).line()
}

/// Переднее окно — наше? Сравниваем и по родителю: фокус может держать дочерний элемент
/// терминала, и тогда `GetForegroundWindow()` отдаёт не верхний уровень.
fn on_top(window: HWND) -> bool {
    let front = unsafe { GetForegroundWindow() };
    front == window || unsafe { GetAncestor(front, GA_ROOT) } == window
}

/// Показать окно записи сразу после запуска рекордера.
///
/// Здесь ждём дольше, чем в [`wait_for_marker`]: процесс ещё должен подняться, прицепиться к
/// консоли и записать маркер. Звать только из отдельного потока — подъём занимает секунды, а
/// цикл сообщений трея в это время обязан отвечать на клики.
pub fn raise_after_spawn(token: &str) -> String {
    for _ in 0..SPAWN_ATTEMPTS {
        if window_by_marker(token).is_some() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(SPAWN_STEP_MS));
    }
    raise(token)
}

/// Показать окно записи человеку. Возвращает протокол попыток — одной строкой, для журнала.
///
/// Порядок не случаен: сначала вежливые способы, и только если передний план так и не достался —
/// `SwitchToThisWindow`, который умеет переключать задачу из чужого процесса. Каждый шаг
/// проверяется, потому что отказ Windows здесь нормален (защита переднего плана), и молча
/// проглотить его значит оставить человека без окна и без объяснения.
pub fn raise(token: &str) -> String {
    let mut steps: Vec<String> = Vec::new();

    // Маркер важнее самого заголовка: без него окно записи неотличимо от любой другой вкладки
    // терминала, и подъём показал бы не то окно.
    let mut window = match wait_for_marker(token) {
        Some(window) => {
            steps.push(format!("по маркеру: {}", info(window).line()));
            window
        }
        None => match hwnd() {
            Some(console) => {
                steps.push(format!("маркера нет, пробуем консоль: {}", info(console).line()));
                console
            }
            None => return "поднять нечего: окна с маркером нет и консоли тоже".to_string(),
        },
    };

    if !attempt(window, &mut steps) {
        // Маркер мог отпечататься, пока мы дёргали псевдоконсоль: перечитываем окна и пробуем ещё
        // раз — уже настоящее окно терминала (замер 2026-12-06: так и происходит).
        if let Some(found) = window_by_marker(token) {
            if found != window {
                window = found;
                steps.push(format!("маркер появился: {}", info(window).line()));
                attempt(window, &mut steps);
            }
        }
    }

    let reached = on_top(window);
    if !reached {
        // Передний план не отдали: мигаем, чтобы окно хотя бы нашлось глазами.
        let info = FLASHWINFO {
            cbSize: std::mem::size_of::<FLASHWINFO>() as u32,
            hwnd: window,
            dwFlags: FLASHW_ALL,
            uCount: 3,
            // 0 — длительность по системному умолчанию (мигание таймера курсора).
            dwTimeout: 0,
        };
        // BOOL на выходе — «удалось ли включить мигание»; проверить это отдельно нельзя, поэтому
        // просто глушим значение.
        let _ = unsafe { FlashWindowEx(&info) };
        steps.push("FlashWindowEx (мигаем 3 раза)".to_string());
    }

    steps.push(format!("итог: foreground={reached}"));
    steps.join(" → ")
}

/// Один цикл подъёма конкретного окна. Возвращает `true`, если окно стало передним.
///
/// Каждый шаг проверяется, потому что отказ Windows здесь нормален (защита переднего плана), а
/// молча проглотить его значит оставить человека без окна и без объяснения в журнале.
fn attempt(window: HWND, steps: &mut Vec<String>) -> bool {
    // Окно могло исчезнуть между кликом по меню и этим вызовом (терминал закрыли). Для чужого
    // HWND это единственный способ проверить живость перед тем, как дёргать систему.
    if unsafe { !IsWindow(Some(window)).as_bool() } {
        steps.push("окно уже закрыто".to_string());
        return false;
    }

    if unsafe { IsIconic(window).as_bool() } {
        // SW_RESTORE разворачивает и сам по себе просит системе показать окно. Возвращает BOOL
        // («было ли окно свёрнуто») — он нам не нужен, состояние перечитываем ниже.
        let _ = unsafe { ShowWindow(window, SW_RESTORE) };
        steps.push("развернули из свёрнутого".to_string());
    }

    let _ = unsafe { BringWindowToTop(window) };
    let set = unsafe { SetForegroundWindow(window).as_bool() };
    steps.push(format!("BringWindowToTop → SetForegroundWindow={set}"));

    if on_top(window) {
        return true;
    }

    // Код возврата не проверяем: `SwitchToThisWindow` — механизм переключения задач оболочки, он
    // либо доводит дело, и тогда ниже `on_top` истинно, либо нет.
    unsafe { SwitchToThisWindow(window, true.into()) };
    steps.push("SwitchToThisWindow".to_string());
    on_top(window)
}

/// Имя процесса-хоста без пути, в нижнем регистре; пусто, если доступ запрещён.
///
/// Своя копия, а не [`crate::focus::current`], потому что там окно всегда берётся как
/// переднее, а нам нужно конкретное — консольное.
fn process_name(pid: u32) -> String {
    if pid == 0 {
        return String::new();
    }
    let Ok(handle) = (unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }) else {
        return String::new();
    };
    let mut buffer = [0u16; 1024];
    let mut size = buffer.len() as u32;
    let query = unsafe {
        QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_FORMAT(0),
            PWSTR(buffer.as_mut_ptr()),
            &mut size,
        )
    };
    // Ручка чужого процесса закрыта в любом случае: счётчик объектов у нас.
    let _ = unsafe { CloseHandle(handle) };
    if query.is_err() {
        return String::new();
    }
    let full = String::from_utf16_lossy(&buffer[..size as usize]);
    full.rsplit(['\\', '/'])
        .next()
        .unwrap_or_default()
        .to_lowercase()
}

/// Класс окна (регистр сохраняется — так его показывает инспектор).
fn class_name(window: HWND) -> String {
    let mut buffer = [0u16; 256];
    let written = unsafe { GetClassNameW(window, &mut buffer) };
    if written <= 0 {
        return String::new();
    }
    String::from_utf16_lossy(&buffer[..written as usize])
}

/// Заголовок окна. Пустой — терминал ещё не успел его задать.
fn title(window: HWND) -> String {
    // Длина без завершающего нуля; буфер берём на символ больше, чтобы Windows было куда
    // положить завершающий ноль.
    let len = unsafe { GetWindowTextLengthW(window) };
    if len <= 0 {
        return String::new();
    }
    let mut buffer = vec![0u16; (len + 1) as usize];
    let written = unsafe { GetWindowTextW(window, &mut buffer) };
    if written <= 0 {
        return String::new();
    }
    String::from_utf16_lossy(&buffer[..written as usize])
}

#[cfg(test)]
mod tests {
    use super::{NEEDLE_PREFIX, needle, own_token, title_for};

    #[test]
    fn title_contains_the_marker_and_a_readable_purpose() {
        let title = title_for("42");
        assert!(title.contains(&needle("42")), "по маркеру окно ищется: {title}");
        assert!(
            title.contains("запись хоткея"),
            "человек должен понимать, что это за окно: {title}"
        );
    }

    #[test]
    fn markers_of_different_runs_do_not_collide() {
        // Две вкладки записи в одном терминале: подъём обязан найти нужную, а не первую.
        assert_ne!(needle("1"), needle("2"));
        for (mine, other) in [("1", "12"), ("2", "20"), ("10", "1")] {
            assert!(
                !title_for(other).contains(&needle(mine).as_str()),
                "запуск «{other}» не должен находиться по маркеру «{mine}»"
            );
        }
    }

    #[test]
    fn plain_titles_do_not_match_a_marker() {
        for text in [
            "C:\\WINDOWS\\system32\\cmd.exe",
            "QEX Switch",
            "Ubuntu",
            NEEDLE_PREFIX,
        ] {
            assert!(
                !text.contains(&needle("1")),
                "обычное окно нельзя принять за окно записи: {text}"
            );
        }
    }

    #[test]
    fn own_token_is_the_process_id() {
        assert_eq!(own_token(), std::process::id().to_string());
    }
}
