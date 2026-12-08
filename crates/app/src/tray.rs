//! Иконка в системном лотке: левый клик — пауза/возобновление, правый — меню из семи пунктов:
//! назначить одиночный хоткей, назначить двойной хоткей, три галочки («Менять раскладку
//! по Caps» и «Менять раскладку при перекодировке», «Умная замена»), галочка «Запускать при входе
//! в систему», выйти. Первые два пункта открывают окно настройки (`switch-ui.exe`) на нужной
//! вкладке, галочки правят `config.json` на месте, галочка автозапуска правит одно значение
//! реестра (см. [`toggle_autostart`]), а «Выход» сперва спрашивает «Да/Нет» (см. [`confirm_exit`]).
//!
//! Трей нужен не «для красоты», а потому что с пререлиза программа стартует без окна: без
//! иконки её нельзя ни выключить на время, ни остановить, только `taskkill`-ом.
//!
//! Те же четыре галочки продублированы в окне настройки (`switch-ui`): трей остаётся быстрым путём
//! «поправил и пошёл дальше», а окно показывает их рядом с хоткеями. Состояние галочки — это поле
//! `config.json`, ничего своего поток трея не помнит (см. [`toggle_flag`]); автозапуск живёт в
//! реестре, и обе поверхности читают его оттуда, а не из памяти процесса.
//!
//! Почему отдельный поток. Иконку в Windows держит оконная процедура, а сообщения этой процедуры
//! разбирает цикл `GetMessageW` того потока, который иконку создал. Основной поток уже занят
//! другим циклом сообщений — там крутится низкоуровневый хук клавиатуры (см.
//! `switch_win::hook::pump_messages`), и два цикла в одном потоке не совместимы.
//!
//! Почему обработчики `set_event_handler`, а не опрос каналов `TrayIconEvent::receiver()`.
//! Проверено живьём 2026-12-05 (`target/release/switch.log`, 22:59:55): восемь переключений
//! состояния произошли в одну миллисекунду, то есть клики копились и были обработаны разом.
//! Причина в способе доставки: оболочка шлёт уведомление значка вызовом `SendMessage` нашей
//! оконной процедуре, а отправленные (sent) сообщения обрабатываются, пока поток сидит внутри
//! `GetMessageW`, и сам `GetMessageW` при этом НЕ возвращается. Процедура отработала, положила
//! событие в канал, а наш цикл продолжил ждать. Разбиралось всё сразу, когда приходило какое-то
//! настоящее posted-сообщение; чётное число накопившихся кликов возвращало состояние исходным —
//! «кликаю, изменений нет». Обработчик библиотеки вызывается прямо из оконной процедуры, в тот
//! же миг, когда пришёл клик, и очередь событий исчезает как класс.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::process::Child;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use switch_core::config::{self, Config};
use switch_core::engine::Engine;
use switch_core::journal::Journal;
use tray_icon::menu::{CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
use windows::Win32::Foundation::{FALSE, HWND, LPARAM, WPARAM};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Shell::{
    NIF_INFO, NIIF_INFO, NIIF_WARNING, NIM_MODIFY, NOTIFYICONDATAW, Shell_NotifyIconW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, GetMessageW, IDYES, MB_ICONQUESTION, MB_SETFOREGROUND, MB_TOPMOST, MB_YESNO,
    MSG, MessageBoxW, PM_NOREMOVE, PeekMessageW, PostThreadMessageW, TranslateMessage, WM_QUIT,
};
use windows::core::PCWSTR;

/// Картинки вшиты в exe: двойной клик по `switch.exe` не должен зависеть от соседней папки с
/// ресурсами. Сырьё — `tools/make-tray-icons.py`, формат — сырой RGBA 32×32 без сжатия.
const ICON_ON: &[u8] = include_bytes!("../assets/tray-on.rgba");
const ICON_OFF: &[u8] = include_bytes!("../assets/tray-off.rgba");
/// Сторона картинки в пикселях. Должна совпадать с `SIZE` в генераторе, иначе `from_rgba`
/// отвергнет буфер (размер байт = сторона² · 4).
const ICON_SIZE: u32 = 32;

/// Номер билда: его подставляет `build.rs`. Видно в подсказке трея и в стартовой строке журнала,
/// на самой иконке его нет. `0` — приставки нет вовсе (релиз или сборка без `.git`), `NN+` —
/// сборка с незакоммиченными правками.
const BUILD: &str = env!("QEX_BUILD");

/// Версия продукта: её берём из `[workspace.package]`, чтобы подсказка трея, свойства exe и тег
/// релиза не разъехались.
const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Идентификаторы пунктов меню: по ним узнаём событие. `MenuEvent::set_event_handler` в
/// библиотеке один на процесс, поэтому все пункты разбираем здесь же.
const QUIT: &str = "switch.quit";
const SET_HOTKEY: &str = "switch.set-hotkey";
const SET_DOUBLE_HOTKEY: &str = "switch.set-double-hotkey";
/// Галочки раскладки. Значения `id` совпадают с именами полей конфига намеренно: по журналу видно,
/// какое поле программы трогает пункт, а правка подписи пункта не должна тянуть за собой
/// переименование поля настройки.
const CAPS_LAYOUT: &str = "caps_switches_layout";
const RECODE_LAYOUT: &str = "recode_switches_layout";
const SMART_REPLACE: &str = "smart_replace";
/// Галочка автозапуска. Её id намеренно НЕ повторяет имя поля конфига: это не настройка движка, а
/// одно значение реестра (`HKCU\...\CurrentVersion\Run`), и общий обработчик галочек [`toggle_flag`]
/// писал бы её в файл настроек.
const AUTOSTART: &str = "switch.autostart";
/// Подпись пункта: в меню человек ищет свои слова «запускать при входе», а не термин «реестр» или
/// «Run key» — то, где именно лежит значение, он читает в подтверждении.
const AUTOSTART_TITLE: &str = "Запускать при входе в систему";

/// Идентификаторы вкладок окна настройки — те же строки, что принимает `switch-ui.exe --tab`.
const TAB_SINGLE: &str = "hotkey";
const TAB_DOUBLE: &str = "double-hotkey";

/// Файл окна настройки в той же папке, что и слушатель.
const UI_EXE: &str = "switch-ui.exe";

/// Ребёнок открытого окна настройки, чтобы второй клик не открыл второе окно: два рекордера читали
/// бы одни и те же нажатия, и человек не понял бы, какой из них что записал.
static RECORD: Mutex<Option<Child>> = Mutex::new(None);

// Иконка живёт в потоке трея. `TrayIcon` построен на `Rc` и не является `Send`, поэтому в
// глобальный обработчик (`Fn + Send + Sync + 'static`) его не положить. Обработчик вызывается
// этим же потоком — из оконной процедуры, — так что thread_local законный способ достать
// иконку, чтобы перекрасить её. Обычным комментарием, не rustdoc: на вызове макроса
// doc-комментарий не работает, и clippy на него ругается.
thread_local! {
    static TRAY: RefCell<Option<TrayIcon>> = const { RefCell::new(None) };
}

/// Три пункта-галочки меню одним списком.
///
/// Перечисление нужно, чтобы у пункта было ровно одно место, где живут его id, имя поля конфига и
/// надпись: четыре строки ниже (id, поле, подпись, чтение значения) расходятся иначе незаметно, а
/// проверка «галочка показывает то же, что файл» — это ровно эти четыре строки.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Flag {
    /// «Менять раскладку по Caps» — одиночное нажатие Caps Lock переключает раскладку.
    Caps,
    /// «Менять раскладку при перекодировке» — конвейер перекодировки трогает раскладку или нет.
    Recode,
    /// «Умная замена» — расширять выделение до пробела и править только латинские куски.
    Smart,
}

impl Flag {
    /// Все пункты в том порядке, в котором они стоят в меню: сначала про Caps (его человек ищет),
    /// потом про перекодировку, затем умная замена.
    const ALL: [Flag; 3] = [Flag::Caps, Flag::Recode, Flag::Smart];

    /// Идентификатор пункта — он же имя поля `config.json`.
    fn field(self) -> &'static str {
        match self {
            Self::Caps => CAPS_LAYOUT,
            Self::Recode => RECODE_LAYOUT,
            Self::Smart => SMART_REPLACE,
        }
    }

    fn title(self) -> &'static str {
        match self {
            Self::Caps => "Менять раскладку по Caps",
            Self::Recode => "Менять раскладку при перекодировке",
            Self::Smart => "Умная замена",
        }
    }

    /// Текущее значение из конфига. Отдельная функция затем, чтобы чтение поля и его запись
    /// (`config::set_flag`) называли одно и то же имя в одном и том же месте.
    fn read(self, cfg: &Config) -> bool {
        match self {
            Self::Caps => cfg.caps_switches_layout,
            Self::Recode => cfg.recode_switches_layout,
            Self::Smart => cfg.smart_replace,
        }
    }

    /// Текст подтверждения: человек должен увидеть, что именно включилось, не открыв конфиг.
    fn done_text(self, on: bool) -> String {
        match (self, on) {
            (Self::Caps, true) => "Тап по Caps Lock меняет раскладку, долгое нажатие включает \
                                   Caps Lock как обычно."
                .to_string(),
            (Self::Caps, false) => "Caps Lock снова делает только то, что на ней написано: \
                                    программа её не трогает."
                .to_string(),
            (Self::Recode, true) => "После перекодировки раскладка меняется так же, как у Punto \
                                     Switcher."
                .to_string(),
            (Self::Recode, false) => "Перекодировка подменяет только символы: раскладка остаётся \
                                      той, что была."
                .to_string(),
            (Self::Smart, true) => "Без выделения слово расширяется до пробела, и латиница \
                                    правится только рядом с кириллицей: «моя k.,jdm» → «моя любовь»."
                .to_string(),
            (Self::Smart, false) => "Перекодировка берёт ровно выделение или одно последнее слово: \
                                    расширение до пробела и умный разбор фразы выключены."
                .to_string(),
        }
    }
}

/// Сами пункты нужны, чтобы снять галочку обратно, если настройку записать не удалось: файл или
/// реестр победили, а нарисованное состояние осталось бы врать.
///
/// Храним в `thread_local`, а не в замыкании обработчика: `CheckMenuItem` построен на `Rc` и не
/// является `Send`, глобальный же обработчик требует `Send + Sync`. Вызов идёт из того же потока
/// трея (оконная процедура), поэтому локаль потока — законный способ достать пункт, тот же приём,
/// что и с [`TRAY`].
struct Flags {
    items: [CheckMenuItem; 3],
    /// Галочка «Запускать при входе в систему»: отдельный пункт, потому что её состояние живёт не
    /// в `Flag::ALL` (там только поля конфига), а в реестре.
    autostart: CheckMenuItem,
}

impl Flags {
    fn item(&self, flag: Flag) -> &CheckMenuItem {
        match flag {
            Flag::Caps => &self.items[0],
            Flag::Recode => &self.items[1],
            Flag::Smart => &self.items[2],
        }
    }

    /// Нарисовать состояние пункта. Молча проходит, если поток уже снял меню: после выхода нити
    /// трея галочку показывать негде, а конфиг всё равно записан.
    fn set(&self, flag: Flag, on: bool) {
        self.item(flag).set_checked(on);
    }

    /// То же для галочки автозапуска — по той же причине, что и `set`: после неудачной попытки
    /// реестра нарисованное состояние обязано вернуться к настоящему.
    fn set_autostart(&self, on: bool) {
        self.autostart.set_checked(on);
    }
}

thread_local! {
    static FLAGS: RefCell<Option<Flags>> = const { RefCell::new(None) };
}

// Нить трея и её id нужны для [`quit`]: при перезапуске слушателя (сигнал Reload) процесс обязан
// снять иконку ДО выхода, иначе в лотке на несколько секунд повиснет мёртвая, а `Shell_NotifyIcon`
// от неё уже не отработает. `PostQuitMessage` работает только «из себя», поэтому держим id потока.
static WORKER: Mutex<Option<JoinHandle<()>>> = Mutex::new(None);
static THREAD_ID: AtomicU32 = AtomicU32::new(0);

/// Выход попрошен раньше, чем нить трея завела очередь сообщений. Без этого флага [`quit`],
/// вызванный на первых миллисекундах жизни, постил бы в нулевой id и ждал `join` вечно.
static QUIT_REQUESTED: AtomicBool = AtomicBool::new(false);

/// Надпись под курсором по текущему состоянию. Пользователь должен понять, что за кликом
/// последует, до того как кликнет.
///
/// Версия продукта стоит в начале всегда: по наведению видно, какой релиз живёт в лотке, без
/// запуска окна и без журнала. Номер билда — на время живых проверок: по нему различаются сборки
/// одного релиза. При `QEX_BADGE=0` (релиз) приставки про билд нет.
fn tooltip(on: bool) -> String {
    let build = if BUILD == "0" {
        String::new()
    } else {
        format!(" · билд {BUILD}")
    };
    let head = format!("qexSwitcher {VERSION}{build}");
    if on {
        format!("{head} — перекодировка включена · левый клик — пауза · правый — меню")
    } else {
        format!("{head} — на паузе, клавиши не перехватываются · левый клик — включить")
    }
}

// Окно, которому принадлежит иконка, и её номер внутри этого окна. Нужны для всплывающего
// уведомления: в `tray-icon` 0.28 своего API для balloon нет (проверено grep-ом по исходникам
// крейта), а оболочка Windows опознаёт иконку по паре `(hWnd, uID)`, которой та зарегистрирована.
// Держим атомарные копии, а не читаем `TRAY`: иконка лежит в thread_local потока трея, и доступ к
// ней из другого потока был бы скрытым требованием «звони только оттуда». HWND обнуляем при выходе
// потока — уходящей иконке уведомление не нужно.
static TRAY_HWND: AtomicIsize = AtomicIsize::new(0);

/// Номер иконки (`uID`). `tray-icon` берёт его из внутреннего счётчика и наружу не отдаёт, поэтому
/// номер неизвестен и подбирается пробой (см. [`balloon`]). Успешный запоминаем, чтобы не гадать
/// на каждом клике; 0 — «ещё не знаем».
static TRAY_UID: AtomicU32 = AtomicU32::new(0);

/// Скопировать текст в поле `NOTIFYICONDATAW` — массив `u16` с завершающим нулём.
///
/// Оболочка читает поле до первого нуля, поэтому опасна не сама обрезка, а отсутствие терминатора:
/// пишем не больше `dst.len() - 1` единиц UTF-16 и ставим ноль сразу за ними.
fn copy_wide(src: &str, dst: &mut [u16]) {
    let mut taken = 0usize;
    for unit in src.encode_utf16() {
        if taken + 1 >= dst.len() {
            break;
        }
        dst[taken] = unit;
        taken += 1;
    }
    dst[taken] = 0;
}

/// Отправить balloon для конкретной пары `(hwnd, uID)`; `true` — оболочка приняла уведомление.
///
/// Неизвестный номер даёт FALSE и никаких побочных эффектов: `NIM_MODIFY` ничего не создаёт, а
/// `(hWnd, uID)` уникален в пределах нашего окна, где иконка ровно одна. Поэтому перебор номеров
/// безопасен — ложные пробы молча отбиваются, а настоящая показывает текст.
fn send_balloon(hwnd: HWND, uid: u32, title: &str, text: &str, warn: bool) -> bool {
    let mut nid = NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: uid,
        // Только NIF_INFO: картинка, тултип и callback уже заданы регистрацией в `tray-icon`;
        // трогать их здесь нечем — меняем исключительно уведомление.
        uFlags: NIF_INFO,
        szInfoTitle: [0u16; 64],
        szInfo: [0u16; 256],
        // NIIF_INFO — синяя «i», NIIF_WARNING — жёлтый треугольник. Разные исходы должны
        // различаться без чтения текста: клик по меню «Выход» и отказ запуска — не одно и то же.
        dwInfoFlags: if warn { NIIF_WARNING } else { NIIF_INFO },
        ..Default::default()
    };
    copy_wide(title, &mut nid.szInfoTitle);
    copy_wide(text, &mut nid.szInfo);
    // SAFETY: структура заполнена значениями своих же размеров (`copy_wide` обрезает по границе
    // массива и гарантирует завершающий ноль), `hwnd` пришёл из [`TRAY_HWND`] — это окно, созданное
    // `tray-icon` в этом процессе и ещё не уничтоженное; `Shell_NotifyIconW` структуру только
    // читает и указателей не сохраняет.
    unsafe { Shell_NotifyIconW(NIM_MODIFY, &nid) != FALSE }
}

/// Показать всплывающее уведомление от имени иконки трея.
///
/// Зачем оно нужно: журнал человек не читает, а на Windows 11 иконка по умолчанию спрятана в
/// свороте лотка, поэтому итог клика по меню обязан появиться сам — иначе действие выглядит
/// молчаливым отказом (претензия от 2026-12-06: «не вижу, что сработало»).
///
/// Если оболочка отказала всем номерам, пишем только в журнал: показывать balloon про то, что
/// balloon не показался, нечем — той же отказавшей оболочкой.
fn balloon(title: &str, text: &str, warn: bool, journal: &Journal) {
    let raw = TRAY_HWND.load(Ordering::SeqCst);
    if raw == 0 {
        journal.line("tray: уведомление не показать — иконка уже снята");
        return;
    }
    let hwnd = HWND(raw as *mut core::ffi::c_void);
    // Кэшированный номер пробуем первым: в обычном случае это он и есть, и перебор не нужен.
    let cached = TRAY_UID.load(Ordering::SeqCst);
    for uid in [cached].into_iter().chain(1..=8u32) {
        if uid == 0 {
            continue;
        }
        // Порядок важен: balloon отправляем тем же вызовом, которым `tray-icon` регистрировал
        // иконку этого процесса, — окно живёт, пока нить трея не вышла из цикла сообщений.
        if send_balloon(hwnd, uid, title, text, warn) {
            TRAY_UID.store(uid, Ordering::SeqCst);
            return;
        }
    }
    journal.line("tray error: уведомление не принято оболочкой (иконка по (hwnd, uID) не найдена)");
}

/// Собрать картинку состояния. Строим на месте, а не держим в замыкании: `Icon` на Windows —
/// обёртка над HICON с `unsafe impl Send`, но без `Sync`, а обработчик требует и того и другого.
fn icon(off: bool) -> Result<Icon, String> {
    let (bytes, name) = if off {
        (ICON_OFF, "tray-off.rgba")
    } else {
        (ICON_ON, "tray-on.rgba")
    };
    Icon::from_rgba(bytes.to_vec(), ICON_SIZE, ICON_SIZE).map_err(|e| format!("{name}: {e}"))
}

/// Запустить поток трея и запомнить его для [`quit`]. Ошибок не возвращаем принципиально:
/// отсутствие иконки не повод не перехватывать клавиши, и причина всё равно уходит в журнал.
///
/// `config` — путь, который этот слушатель реально прочитал: окно обязано править тот же файл,
/// иначе после «Сохранить» человек увидит в логе `reload: перечитываю`, а настройки там не те.
///
/// `first_run` — человек ещё ни разу не открывал окно настройки (`settings_seen` в конфиге
/// выставлен в `false`). По нему трей поднимает окно сразу после иконки (см. [`run`]).
pub fn spawn(journal: Arc<Journal>, engine: Arc<Mutex<Engine>>, config: PathBuf, first_run: bool) {
    // Поднимаем иконку заново — запрос на выход, поданный прежней нити трея, к этой отношения не
    // имеет: иначе новая иконка погасла бы, не отработав и цикла.
    QUIT_REQUESTED.store(false, Ordering::SeqCst);
    let worker = thread::Builder::new()
        .name("switch-tray".into())
        .spawn(move || run(journal, engine, config, first_run));
    *WORKER.lock().expect("worker lock poisoned") = worker.ok();
}

/// Снять иконку и дождаться нити трея. Вызывать перед выходом процесса, который перезапускает
/// себя: «умер и лоток почистился сам» не работает — оболочка держит мёртвую иконку до клика.
///
/// Выход по пункту меню идёт не сюда: там нить уже сама выходит и зовёт `stop_listen()`.
///
/// Возвращает `false`, если нить не закончилась за [`QUIT_WAIT`]: процессу всё равно пора умирать,
/// но вызывающий обязан это записать — иначе «перезапуск не случился» выглядит как сломанный хоткей.
pub fn quit() -> bool {
    QUIT_REQUESTED.store(true, Ordering::SeqCst);
    let Some(worker) = WORKER.lock().expect("worker lock poisoned").take() else {
        return true;
    };
    // Одно общее ожидание на обе фазы — достучаться до id, потом дождаться выхода. Два потолка
    // подряд стоили процессу двух секунд даже тогда, когда нить трея давно вышла: замер
    // 2026-12-08 — рабочий поток умер на старте, иконка снята через 1 мс после старта нити, а
    // `quit` всё это время искал непубликованный id.
    //
    // `join` без таймаута здесь нельзя: нить может сидеть в модальном вопросе «Выйти?», и тогда
    // ожидание утащило бы за собой и выход, и перезапуск.
    let mut posted = false;
    for _ in 0..WAIT_TICKS {
        if worker.is_finished() {
            let _ = worker.join();
            return true;
        }
        if !posted {
            // Обмен вместо чтения: второй выход не должен постить той же нити второй WM_QUIT.
            // Если id ещё не опубликован, остаётся на флаге — нить сама попросит выход, сев в цикл.
            let id = THREAD_ID.swap(0, Ordering::SeqCst);
            if id != 0 {
                // SAFETY: PostThreadMessageW только кладёт сообщение в очередь нашего потока.
                unsafe {
                    let _ = PostThreadMessageW(id, WM_QUIT, WPARAM(0), LPARAM(0));
                }
                posted = true;
            }
        }
        thread::sleep(Duration::from_millis(WAIT_TICK_MS));
    }
    worker.is_finished()
}

/// Сколько и с каким шагом ждём: [`quit`] вызывается только на выходе процесса, и две секунды —
/// всё ещё лучше вечного. Столько же потребуется, если нить сидит в модальном вопросе «Выйти?».
const WAIT_TICKS: u32 = 80;
const WAIT_TICK_MS: u64 = 25;

/// Открыт ли уже вопрос «Выйти?»: второй клик по пункту не должен ставить второй модальный диалог —
/// иначе человек отвечает на один, а выход приходит от другого.
static CONFIRM: AtomicBool = AtomicBool::new(false);

/// Спросить «Да/Нет» и остановить слушателя только по «Да».
///
/// Почему не прямо в обработчике: обработчик меню вызывается из оконной процедуры трея, а модальный
/// `MessageBoxW` удержал бы очередь этого потока на себе — ровно та проблема, из-за которой клики уже
/// копились в канале событий (см. заголовок модуля). Отдельная нить задаёт свой вопрос, нитка трея
/// продолжает разбирать сообщения, а решение приходит в неё обычным `WM_QUIT`.
fn confirm_exit(journal: &Arc<Journal>, quit: &Arc<AtomicBool>) {
    if CONFIRM.swap(true, Ordering::SeqCst) {
        // Флаг уже стоит: диалог открыт, снимет его эта нить, когда человек ответит.
        journal.line("tray: вопрос о выходе уже задан — повторный клик пропущен");
        return;
    }
    // id потока читаем сейчас: после выхода из цикла сообщений он обнуляется, и постить будет некуда.
    let id = THREAD_ID.load(Ordering::SeqCst);
    if id == 0 {
        CONFIRM.store(false, Ordering::SeqCst);
        journal.line("tray error: выход по меню невозможен — нить трея уже завершилась");
        return;
    }
    let log = Arc::clone(journal);
    let quitting = Arc::clone(quit);
    let spawned = thread::Builder::new()
        .name("switch-tray-confirm".into())
        .spawn(move || {
            let yes = confirm_dialog();
            CONFIRM.store(false, Ordering::SeqCst);
            if !yes {
                log.line("tray: выход отменён человеком («Нет» в запросе)");
                return;
            }
            quitting.store(true, Ordering::SeqCst);
            // SAFETY: id принадлежит потоку трея этого же процесса; сообщение только кладётся в его
            // очередь, `GetMessageW` в его цикле вернёт 0 и цикл выйдет штатно.
            unsafe {
                let _ = PostThreadMessageW(id, WM_QUIT, WPARAM(0), LPARAM(0));
            }
            log.line("tray: выход подтверждён («Да» в запросе)");
        });
    if let Err(err) = spawned {
        CONFIRM.store(false, Ordering::SeqCst);
        journal.line(&format!("tray error: запрос о выходе не показать: {err}"));
        // Без диалога человек нажал «Выход» осознанно и второго шанса не получит — выходим сразу.
        quit.store(true, Ordering::SeqCst);
        unsafe {
            let _ = PostThreadMessageW(id, WM_QUIT, WPARAM(0), LPARAM(0));
        }
    }
}

/// Модальный вопрос «Выйти?» системными кнопками «Да» и «Нет»: `true` — нажат «Да».
///
/// `MB_TOPMOST | MB_SETFOREGROUND` обязательны: у процесса нет своего окна, и без них вопрос тонет под
/// свёрнутым приложением, а клик по пункту меню выглядит молчанием.
fn confirm_dialog() -> bool {
    let text = to_wide(
        "qexSwitcher перестанет перехватывать клавиши, а перекодировка остановится.\n\
         Чтобы вернуть его, запустите switch.exe снова.\n\nВыйти?",
    );
    let title = to_wide("Выход из qexSwitcher");
    // SAFETY: оба буфера — валидные строки UTF-16 с завершающим нулём, живут до конца вызова;
    // окно-владелец не указываем (его нет), модальный цикл ведёт сама система.
    unsafe {
        MessageBoxW(
            None,
            PCWSTR(text.as_ptr()),
            PCWSTR(title.as_ptr()),
            MB_YESNO | MB_ICONQUESTION | MB_TOPMOST | MB_SETFOREGROUND,
        ) == IDYES
    }
}

/// Строка как массив UTF-16 с завершающим нулём — такой указатель ждёт `PCWSTR`.
fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Открыть окно настройки (`switch-ui.exe`) на нужной вкладке. `true` — окно живо или поднято,
/// `false` — человек уже предупреждён почему нет (нужно вызову при первом запуске: пока окно не
/// открылось, флаг «побывал в настройках» не ставим).
///
/// Почему не консоль с `--set-hotkey`, как было: окно консоли человек не видит (его поднимает
/// Windows Terminal, и в нём же `pause` ждёт Enter), а назначаемая комбинация в этот момент уходит
/// слушателю и запускает перекодировку. `switch-ui.exe` ставит СВОЙ низкий хук: хуки вызываются в
/// обратном порядку установки, поэтому окно перехватывает нажатия первым, и сама комбинация
/// остаётся записью, а не действием.
///
/// Флаги создания процесса не нужны: у окна своя GUI-подсистема и своё окно, консоль ему не
/// выделяем (замер `--stdio-probe` от 2026-12-06 нужен был только консольному рекордеру).
///
/// Окно ищется в папке самого `switch.exe`, а не по `PATH`: иначе из собранного стенда открылась бы
/// копия программы из другого места, с другим конфигом.
fn open_settings(tab: &str, config: &Path, journal: &Journal) -> bool {
    let mut slot = RECORD.lock().expect("record child lock poisoned");
    if let Some(child) = slot.as_mut() {
        // `Some(child)` ниже по функции появляется только после удачного spawn, поэтому дождаться
        // здесь обязаны: отказ означает, что процесс исчез из-под нас (его убили или он завершился
        // между проверкой и этим моментом).
        match child.try_wait() {
            // Окно ещё живо — значит рекордер ждёт нажатий или подтверждения.
            Ok(None) => {
                // Требование человека 2026-12-06: всплывашка здесь неправильный исход — открытое
                // окно должно просто получить фокус. Поднимаем его, ничего не объясняя.
                //
                // Право на передний план отдаём именно pid этого окна: слушатель сам работает фоном,
                // и без разрешения система оставляет чужое окно поверх — тогда клик по меню снова
                // выглядел бы молчанием, только теперь уже без подсказки.
                let pid = child.id();
                let allowed = switch_win::window::allow_foreground(pid);
                let raised = switch_win::window::raise_by_title(switch_win::window::SETTINGS_TITLE);
                journal.line(&format!(
                    "tray: окно настройки уже открыто (вкладка {tab}, pid {pid}) — поднимаю его: \
                     окно найдено {raised}, право на передний план выдано {allowed}"
                ));
                return true;
            }
            Ok(_) => *slot = None,
            Err(err) => {
                journal.line(&format!(
                    "tray error: состояние окна настройки не узнать: {err}"
                ));
                *slot = None;
            }
        }
    }
    let exe = match settings_exe(journal) {
        Some(exe) => exe,
        None => return false,
    };
    // Аргументы передаём по одному: `std` сам берет в кавычки путь, если в нём есть пробел.
    // `--config` обязателен: окно правит ровно тот файл, который читает этот слушатель, а не
    // соседний по умолчанию (человек мог запустить программу с другим конфигом).
    let child = std::process::Command::new(&exe)
        .arg("--tab")
        .arg(tab)
        .arg("--config")
        .arg(config)
        .spawn();
    match child {
        Ok(child) => {
            // Право на передний план отдаём сразу и конкретному pid: слушатель сам фоном, и без
            // разрешения система вправе оставить новое окно под чужими — клик по меню тогда выглядит
            // как «ничего не произошло».
            if !switch_win::window::allow_foreground(child.id()) {
                journal
                    .line("tray: окну не выдано право на передний план (AllowSetForegroundWindow)");
            }
            journal.line(&format!(
                "tray: открыто окно настройки (вкладка {tab}, pid {}, конфиг {})",
                child.id(),
                config.display()
            ));
            balloon(
                "Окно настройки открыто",
                "Нажми в нём «Записать хоткей», затем нужную комбинацию и «Сохранить». Слушатель \
                 перечитает конфиг сам, перезапуск не нужен.",
                false,
                journal,
            );
            *slot = Some(child);
            true
        }
        Err(err) => {
            journal.line(&format!("tray error: окно настройки не открыто: {err}"));
            balloon(
                "Окно настройки не открыто",
                &format!("{} не стартовал: {err}", exe.display()),
                true,
                journal,
            );
            false
        }
    }
}

/// Путь к окну настройки — рядом с этим exe. `None` означает, что человеку уже сказано почему.
fn settings_exe(journal: &Journal) -> Option<PathBuf> {
    let own = match std::env::current_exe() {
        Ok(own) => own,
        Err(err) => {
            journal.line(&format!("tray error: свой путь не узнать: {err}"));
            balloon(
                "Окно настройки не открыто",
                &format!("Свой путь не определить: {err}"),
                true,
                journal,
            );
            return None;
        }
    };
    let Some(dir) = own.parent() else {
        journal.line("tray error: у своего пути нет папки");
        balloon(
            "Окно настройки не открыто",
            "Не понять, в какой папке лежит switch.exe",
            true,
            journal,
        );
        return None;
    };
    let ui = dir.join(UI_EXE);
    if !ui.exists() {
        journal.line(&format!(
            "tray error: окно настройки не найдено: {}",
            ui.display()
        ));
        balloon(
            "Окно настройки не открыто",
            &format!(
                "Нет файла {} рядом со слушателем. Собери его командой `cargo build --release \
                 -p switch-ui` и положи в ту же папку.",
                ui.display()
            ),
            true,
            journal,
        );
        return None;
    }
    Some(ui)
}

fn run(journal: Arc<Journal>, engine: Arc<Mutex<Engine>>, config: PathBuf, first_run: bool) {
    // Файл, в который галочки пишут своё состояние, — тот же, что реально прочитал слушатель:
    // аргумент пришёл из `main`, поэтому `--config` и поиск рядом с exe уже учтены.
    let menu = Menu::new();
    let items = [
        (SET_HOTKEY, "Назначить одиночный хоткей"),
        (SET_DOUBLE_HOTKEY, "Назначить двойной хоткей"),
    ];
    for (id, title) in items {
        if let Err(err) = menu.append(&MenuItem::with_id(id, title, true, None)) {
            journal.line(&format!("tray error: меню «{title}» не собрано: {err}"));
            return;
        }
    }
    // Галочки раскладки рисуем по ФАЙЛУ, а не по памяти процесса: слушатель мог перечитать конфиг
    // перезапуском, человек мог править файл руками, и единственное, чему здесь стоит верить, —
    // то, что движок прочитает при следующем старте.
    //
    // Ошибка чтения не снимает иконку: пункты всё равно показываем — по значениям по умолчанию
    // (капс-переключатель выключен, перекодировка раскладку меняет), а человек узнает про проблему
    // из журнала и из отказа записать клик.
    let flags = match config::load(Some(&config)) {
        Ok(loaded) => loaded.config,
        Err(err) => {
            journal.line(&format!(
                "tray error: конфиг {config:?} не прочитать — галочки рисуем выключенными: {err}"
            ));
            Config::default()
        }
    };
    let mut check_items = Vec::new();
    for flag in Flag::ALL {
        let item =
            CheckMenuItem::with_id(flag.field(), flag.title(), true, flag.read(&flags), None);
        if let Err(err) = menu.append(&item) {
            journal.line(&format!(
                "tray error: меню «{}» не собрано: {err}",
                flag.title()
            ));
            return;
        }
        check_items.push(item);
    }
    // Галочка автозапуска рисуется по РЕЕСТРУ, а не по конфигу: её значение живёт вне файла
    // настроек, человек мог снять его «Диспетчером задач → Автозагрузка» или включить другой копией
    // программы. Не прочитать — рисуем выключенной и пишем причину в журнал: «нет значения» и есть
    // «выключено», а врать про включённый автозапуск опаснее, чем наоборот.
    let autostart_on = match std::env::current_exe() {
        Ok(exe) => match switch_win::autostart::state(&exe) {
            Ok(state) => state.registered(),
            Err(err) => {
                journal.line(&format!("tray error: автозапуск не проверить: {err}"));
                false
            }
        },
        Err(err) => {
            journal.line(&format!("tray error: свой путь не узнать: {err}"));
            false
        }
    };
    let autostart_item =
        CheckMenuItem::with_id(AUTOSTART, AUTOSTART_TITLE, true, autostart_on, None);
    if let Err(err) = menu.append(&autostart_item) {
        journal.line(&format!(
            "tray error: меню «{AUTOSTART_TITLE}» не собрано: {err}"
        ));
        return;
    }
    // Вектор здесь заведомо из трёх элементов (`Flag::ALL` именно такой), и `unwrap` нужен, чтобы
    // `Flags` хранил массив, а не вектор: индексы пунктов соответствуют порядку перечисления.
    FLAGS.with(|slot| {
        *slot.borrow_mut() = Some(Flags {
            items: check_items
                .try_into()
                .ok()
                .expect("три пункта — три элемента"),
            autostart: autostart_item,
        })
    });
    if let Err(err) = menu.append(&PredefinedMenuItem::separator()) {
        journal.line(&format!("tray error: разделитель меню не поставлен: {err}"));
        return;
    }
    if let Err(err) = menu.append(&MenuItem::with_id(QUIT, "Выход", true, None)) {
        journal.line(&format!("tray error: меню «Выход» не собрано: {err}"));
        return;
    }
    let start_icon = match icon(false) {
        Ok(icon) => icon,
        Err(err) => {
            journal.line(&format!("tray error: {err}"));
            return;
        }
    };
    let tray = match TrayIconBuilder::new()
        .with_menu(Box::new(menu))
        .with_icon(start_icon)
        .with_tooltip(tooltip(true))
        // По умолчанию включён: левый клик показал бы меню вместо тумблера.
        .with_menu_on_left_click(false)
        .build()
    {
        Ok(tray) => tray,
        Err(err) => {
            journal.line(&format!("tray error: иконка не поставлена: {err}"));
            return;
        }
    };
    TRAY.with(|slot| *slot.borrow_mut() = Some(tray.clone()));
    // Окно иконки нужно для balloon-подтверждений. Записываем сразу после сборки: события трея
    // приходят в этот же поток, но номер держим в атомарной переменной, чтобы не зависеть от
    // этого факта.
    TRAY_HWND.store(tray.window_handle() as isize, Ordering::SeqCst);

    // Первый запуск (обычно сразу после установки): человек ещё ни разу не был в окне настройки, и
    // это единственный момент, когда ему не нужно ничего искать руками. Окно открываем ПОСЛЕ
    // иконки: подтверждение уходит balloon-ом, а он адресуется именно окну значка, и до этой строки
    // `balloon()` пишет отказ.
    //
    // Признак живёт в конфиге (`settings_seen`), а не в инсталлере и не в факте «файла не было»:
    // MSI кладёт config.json в пакет, поэтому «файла нет» отличает только удаление с последующей
    // переустановкой. На macOS и Linux инсталлеры другие, а это поле — общее для всех платформ.
    //
    // Флаг пишем только при удачном открытии: отказ (нет `switch-ui.exe` рядом) должен повториться
    // при следующем старте, иначе человек остаётся без окна навсегда.
    if first_run {
        journal.line("tray: окна настройки ещё не открывали — это первый запуск");
        if open_settings(TAB_SINGLE, &config, &journal) {
            if let Err(err) = config::set_flag(&config, "settings_seen", true) {
                journal.line(&format!(
                    "tray error: флаг первого запуска не записать: {err}"
                ));
            }
        }
    }

    // Флаг «проигнорировать следующий левый вверх». Двойной клик Windows даёт
    // «вниз, вверх, двойной, вверх»: без флага состояние переключилось бы дважды, и человек
    // увидел бы «ничего не произошло».
    let suppress = Arc::new(AtomicBool::new(false));
    let quit = Arc::new(AtomicBool::new(false));

    // `set_event_handler` действует ровно один раз на процесс (в библиотеке это OnceLock),
    // поэтому обработчик ставится здесь, до цикла, и второго трея в процессе быть не должно.
    {
        let journal = Arc::clone(&journal);
        let engine = Arc::clone(&engine);
        let suppress = Arc::clone(&suppress);
        TrayIconEvent::set_event_handler(Some(move |event| match event {
            TrayIconEvent::DoubleClick {
                button: MouseButton::Left,
                ..
            } => suppress.store(true, Ordering::SeqCst),
            TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } => toggle(&journal, &engine, &suppress),
            // Правый «вверх» не трогаем: по нему меню показывает сама библиотека.
            _ => {}
        }));
    }
    {
        let journal = Arc::clone(&journal);
        let quit = Arc::clone(&quit);
        let config = config.clone();
        MenuEvent::set_event_handler(Some(Arc::new(move |event| {
            if event.id == QUIT {
                // Выход снимает перехват клавиш по всей системе, а иконка на Windows 11 живёт в
                // свороте лотка и зовётся легко промахнувшись: сначала спрашиваем «Да/Нет».
                confirm_exit(&journal, &quit);
            } else if event.id == SET_HOTKEY {
                open_settings(TAB_SINGLE, &config, &journal);
            } else if event.id == SET_DOUBLE_HOTKEY {
                open_settings(TAB_DOUBLE, &config, &journal);
            } else if event.id == CAPS_LAYOUT {
                toggle_flag(&journal, &config, Flag::Caps);
            } else if event.id == RECODE_LAYOUT {
                toggle_flag(&journal, &config, Flag::Recode);
            } else if event.id == SMART_REPLACE {
                toggle_flag(&journal, &config, Flag::Smart);
            } else if event.id == AUTOSTART {
                toggle_autostart(&journal);
            }
        })));
    }
    // Номер билда в журнале нужен живым проверкам: по нему видно, какая именно сборка поднялась
    // после правки. При `QEX_BADGE=0` (релиз) приставки нет — лог остаётся как у установочной версии.
    let build = if BUILD == "0" {
        String::new()
    } else {
        format!(" · билд {BUILD}")
    };
    journal.line(&format!(
        "tray: иконка в трее (левый клик — вкл/выкл, правый — меню: одиночный хоткей, двойной \
         хоткей, галочки раскладки и умная замена, «{AUTOSTART_TITLE}»; конфиг {}{build})",
        config.display()
    ));
    // Очередь сообщений у темы появляется только на первом обращении к `GetMessageW`/`PeekMessageW`.
    // До него пост из другой темы уходит в пустоту, поэтому id публикуем после пробного вызова:
    // иначе [`quit`] «достучался» бы до числа, которого нет в очереди, и выход держался бы на
    // единственном оставшемся механизме — флаге ниже.
    unsafe {
        let mut probe = MSG::default();
        let _ = PeekMessageW(&mut probe, None, 0, 0, PM_NOREMOVE);
    }
    THREAD_ID.store(unsafe { GetCurrentThreadId() }, Ordering::SeqCst);
    // Выход могли попросить до того, как очередь сообщений появилась: [`quit`] забирает id обменом,
    // и в гонке забирает ноль. Тот же пост, но уже в себя — и цикл ниже завершится, не начавшись.
    if QUIT_REQUESTED.load(Ordering::SeqCst) {
        unsafe {
            let _ = PostThreadMessageW(GetCurrentThreadId(), WM_QUIT, WPARAM(0), LPARAM(0));
        }
    }

    let mut msg = MSG::default();
    // Возврат <= 0 — WM_QUIT: его постит либо нить вопроса «Выйти?» после «Да» ([`confirm_exit`]),
    // либо [`quit`] из потока, который решает перезапустить слушателя (`PostThreadMessageW`).
    // Оба исхода означают «цикл окончен». Сам цикл нужен затем, чтобы оконная процедура иконки
    // получала время работать.
    while unsafe { GetMessageW(&mut msg, None, 0, 0) }.0 > 0 {
        unsafe {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    THREAD_ID.store(0, Ordering::SeqCst);

    if quit.load(Ordering::SeqCst) {
        journal.line("tray: выход по меню");
        // Просим поток хука выйти из своего цикла сообщений: `run()` в main вернётся, и процесс
        // завершится сам — с закрытым журналом и освобождённым мьютексом экземпляра.
        switch_win::stop_listen();
    } else {
        journal.line("tray: иконка снята по внешнему требованию выхода");
    }
    TRAY_HWND.store(0, Ordering::SeqCst);
    TRAY.with(|slot| *slot.borrow_mut() = None);
    FLAGS.with(|slot| *slot.borrow_mut() = None);
    // Порядок важен: `drop` снимает иконку из лотка, а процесс живёт ещё несколько миллисекунд.
    drop(tray);
}

/// Клик по пункту-галочке: прочитать конфиг, инвертировать поле, записать его и позвать слушателя
/// перечитывать.
///
/// Почему читаем файл, а не верим нарисованной галочке: `CheckMenuItem` на Windows muda инвертирует
/// состояние САМА в момент клика (`MenuItemAction::Toggle` в обработчике `WM_COMMAND`), поэтому к
/// нашему вызову пункт уже показывает новое. Значит «новое» = «прочитанное из файла + переворот», а
/// не «то, что нарисовано»: если файл к этому моменту разошёлся с картинкой (его правили руками,
/// или слушатель перезапустился с другим `--config`), победить должен файл — иначе галочка записала
/// бы в настройки состояние окна меню.
///
/// Порядок «записать → показать balloon → послать Reload» важен: Reload глушит этот процесс (поток
/// хука получает WM_QUIT, [`restart_self`] в main поднимает новый), и уведомление, отправленное
/// после, могла бы не успеть принять оболочка.
fn toggle_flag(journal: &Journal, path: &Path, flag: Flag) {
    let field = flag.field();
    let current = match config::load(Some(path)) {
        Ok(loaded) => flag.read(&loaded.config),
        Err(err) => {
            journal.line(&format!(
                "tray error: {field} не изменить — конфиг {} не прочитать: {err}",
                path.display()
            ));
            balloon(
                "Настройка не изменена",
                &format!("Файл конфигурации не прочитать: {err}"),
                true,
                journal,
            );
            return;
        }
    };
    let next = !current;
    if let Err(err) = config::set_flag(path, field, next) {
        // Файл остался прежним — возвращаем пункту прежнее состояние, иначе человек видел бы
        // включённую галочку при выключенной настройке до следующего открытия меню.
        FLAGS.with(|slot| {
            if let Some(flags) = slot.borrow().as_ref() {
                flags.set(flag, current);
            }
        });
        journal.line(&format!(
            "tray error: {field} = {next} не записано в {}: {err}",
            path.display()
        ));
        balloon(
            "Настройка не сохранена",
            &format!("Файл конфигурации не записать: {err}"),
            true,
            journal,
        );
        return;
    }
    // Состояние пункта ставим явно, а не оставляем то, что нарисовала библиотека: так журнал и
    // картинка гарантированно описывают одно и то же значение.
    FLAGS.with(|slot| {
        if let Some(flags) = slot.borrow().as_ref() {
            flags.set(flag, next);
        }
    });
    journal.line(&format!(
        "config: {field} = {next} записано в {}",
        path.display()
    ));
    balloon(
        &format!(
            "{} — {}",
            flag.title(),
            if next {
                "включено"
            } else {
                "выключено"
            }
        ),
        &flag.done_text(next),
        false,
        journal,
    );
    // Живое применение тем же сигналом, что и запись хоткея: слушатель выходит и поднимается заново,
    // перечитав конфиг, — поэтому галочке не нужно уметь пересобирать движок на ходу.
    match switch_win::ipc::post(switch_win::ipc::Signal::Reload) {
        Ok(pid) => journal.line(&format!(
            "config: reload отправлен слушателю (pid {pid}) — новая настройка применится сразу"
        )),
        // Запись не отменяем: файл на диске, и следующий запуск слушателя прочитает её наверняка.
        Err(err) => {
            journal.line(&format!("config: reload не прошёл — {err}"));
            balloon(
                "Сохранено, но не применено",
                "Работающий слушатель не отвечал — настройка действует с его следующего запуска.",
                true,
                journal,
            );
        }
    }
}

/// Клик по галочке автозапуска: записать значение в `HKCU\...\CurrentVersion\Run` или снять его.
///
/// Через [`toggle_flag`] пункт не проходит принципиально: тот правит поле `config.json` и зовёт
/// слушателя перечитывать, а автозапуск не меняет в работающем движке ничего — он описывает только
/// следующий вход в систему, поэтому и Reload ему не нужен.
///
/// Направление решаем по факту в реестре, а не по нарисованной галочке: `CheckMenuItem` на Windows
/// muda инвертирует состояние сам в момент клика, а «устаревшая» запись (путь из перенесённой
/// папки или другой копии) показана включённой. Клик по ней обязан снять мёртвое значение, а не
/// оставить в реестре вторую команду наряду с ней.
fn toggle_autostart(journal: &Journal) {
    use switch_win::autostart::{self, State};

    /// Нарисовать пункту настоящее состояние: после неудачной попытки реестра библиотека уже
    /// показала переворот, и без явной правки галочка врала бы до следующего открытия меню.
    fn redraw(on: bool) {
        FLAGS.with(|slot| {
            if let Some(flags) = slot.borrow().as_ref() {
                flags.set_autostart(on);
            }
        });
    }

    fn denied(journal: &Journal, err: String, keep: bool) {
        redraw(keep);
        journal.line(&format!("tray error: автозапуск не изменить: {err}"));
        balloon(
            "Автозапуск не изменён",
            &format!("Значение в реестре осталось прежним: {err}"),
            true,
            journal,
        );
    }

    let exe = match std::env::current_exe() {
        Ok(exe) => exe,
        Err(err) => return denied(journal, format!("свой путь не определить: {err}"), false),
    };
    // Настоящее состояние читаем перед записью: галочка нарисована при старте трея, а с тех пор
    // значение мог снять «Диспетчер задач» или переписать другой экземпляр программы. Не прочитать —
    // показываем «выключено» и прямо говорим про отказ: включённая галочка обещала бы запуск при
    // входе, а обещать то, чего не проверили, хуже, чем недообещать.
    let before = match autostart::state(&exe) {
        Ok(state) => state,
        Err(err) => return denied(journal, err, false),
    };
    if !before.registered() {
        if let Err(err) = autostart::write(&exe) {
            return denied(journal, err, false);
        }
        redraw(true);
        journal.line(&format!(
            "autostart: записано {}",
            autostart::value_for(&exe)
        ));
        balloon(
            "Автозапуск включён",
            &format!(
                "При следующем входе стартует эта копия: {}. Снять — этот же пункт меню.",
                exe.display()
            ),
            false,
            journal,
        );
        return;
    }
    // Снимаем и нашу запись, и чужую: «выключено» должно означать, что при входе не запускается
    // ничего, а мёртвый путь после переноса папки всё равно слушателя не поднимает.
    let removed = match before {
        State::Stale(old) => old,
        _ => autostart::value_for(&exe),
    };
    if let Err(err) = autostart::erase() {
        return denied(journal, err, true);
    }
    redraw(false);
    journal.line(&format!("autostart: снято {removed}"));
    balloon(
        "Автозапуск выключен",
        "При входе в систему qexSwitcher больше не стартует. Работающий слушатель не тронут: он \
         перехватывает клавиши, пока его не остановить.",
        false,
        journal,
    );
}

/// Инвертируем состояние движка и перекрашиваем иконку. Движок — единственный источник истины:
/// своя копия флага разошлась бы с ним при первом же сбое замка.
fn toggle(journal: &Journal, engine: &Arc<Mutex<Engine>>, suppress: &AtomicBool) {
    if suppress.swap(false, Ordering::SeqCst) {
        return;
    }
    let enabled = match engine.lock() {
        Ok(mut guard) => {
            let next = !guard.is_enabled();
            guard.set_enabled(next);
            next
        }
        // Замок «отравлен» паникой другого потока. Менять состояние наугад не будем.
        Err(_) => {
            journal.line("tray error: движок недоступен (замок отравлен), клик проигнорирован");
            balloon(
                "Состояние не изменилось",
                "Движок недоступен: клик по иконке пропущен.",
                true,
                journal,
            );
            return;
        }
    };
    let picture = match icon(!enabled) {
        Ok(picture) => picture,
        Err(err) => {
            journal.line(&format!("tray error: {err}"));
            return;
        }
    };
    let Some(tray) = TRAY.with(|slot| slot.borrow().clone()) else {
        journal.line("tray error: иконка недоступна (поток её уже снял), клик проигнорирован");
        return;
    };
    if let Err(err) = tray.set_icon(Some(picture)) {
        journal.line(&format!("tray error: иконка не обновилась: {err}"));
    }
    if let Err(err) = tray.set_tooltip(Some(tooltip(enabled))) {
        journal.line(&format!("tray error: подсказка не обновилась: {err}"));
    }
    journal.line(&format!(
        "tray: перекодировка {} ({})",
        if enabled {
            "включена"
        } else {
            "выключена"
        },
        if enabled {
            "правила работают"
        } else {
            "клавиши идут приложениям"
        }
    ));
    // Подтверждение тем же способом, что и пункты меню: перекраска иконки на Windows 11 обычно
    // невидима (иконка лежит в свороте лотка), и без balloons человек не понимает, сработал ли
    // клик.
    balloon(
        if enabled {
            "Перекодировка включена"
        } else {
            "Перекодировка на паузе"
        },
        if enabled {
            "Хоткеи перехватываются, текст перекодировается. Левый клик — пауза."
        } else {
            "Клавиши уходят приложениям как есть. Левый клик — включить снова."
        },
        false,
        journal,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tooltip_names_the_build_except_in_release() {
        // Тултип — единственное место, где видно номер сборки: на иконке бейджа нет (правка
        // 2026-12-07 — «убираем бейдж с иконки, оставляем только в тайтле номер билда»), а по
        // наведению мыши номер читается целиком, без обрезки до двух цифр.
        for state in [true, false] {
            assert_eq!(
                tooltip(state).contains("билд"),
                BUILD != "0",
                "тултип: {}",
                tooltip(state)
            );
        }
    }

    #[test]
    fn tooltip_leads_with_version_and_fits_the_shell_limit() {
        // Требование 2026-12-09 — «в тултипе трея версия + билд». Версия обязана быть видна всегда,
        // в том числе в релизной сборке без номера билда.
        //
        // 127 — не придуманное число: `NotifyIconDataW.szTip` в Windows это массив из 128
        // `WCHAR` с завершающим нулём, поэтому длиннее подсказка просто обрезалась бы посреди слов.
        for state in [true, false] {
            let text = tooltip(state);
            assert!(
                text.starts_with(&format!("qexSwitcher {VERSION}")),
                "тултип: {text}"
            );
            assert!(
                text.chars().count() <= 127,
                "тултип длиннее 127 символов: {} — {}",
                text.chars().count(),
                text
            );
        }
    }
}
