//! Иконка в системном лотке: левый клик — пауза/возобновление, правый — меню из шести пунктов:
//! назначить одиночный хоткей, назначить двойной хоткей, три галочки («Менять раскладку
//! по Caps» и «Менять раскладку при перекодировке», «Умная замена»), выйти. Первые два пункта
//! открывают окно настройки (`switch-ui.exe`) на нужной вкладке, галочки правят `config.json` на
//! месте, а «Выход» сперва спрашивает «Да/Нет» (см. [`confirm_exit`]).
//!
//! Трей нужен не «для красоты», а потому что с пререлиза программа стартует без окна: без
//! иконки её нельзя ни выключить на время, ни остановить, только `taskkill`-ом.
//!
//! Галочки раскладки живут здесь, а не в окне настройки, по той же причине: окно — следующий этап,
//! а переключателем по Caps человек хочет воспользоваться сегодня. Состояние галочки — это поле
//! `config.json`, ничего своего поток трея не помнит (см. [`toggle_flag`]).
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
    MessageBoxW, MSG, PostThreadMessageW, TranslateMessage, WM_QUIT,
};
use windows::core::PCWSTR;

/// Картинки вшиты в exe: двойной клик по `switch.exe` не должен зависеть от соседней папки с
/// ресурсами. Сырьё — `tools/make-tray-icons.py`, формат — сырой RGBA 32×32 без сжатия.
const ICON_ON: &[u8] = include_bytes!("../assets/tray-on.rgba");
const ICON_OFF: &[u8] = include_bytes!("../assets/tray-off.rgba");
/// Сторона картинки в пикселях. Должна совпадать с `SIZE` в генераторе, иначе `from_rgba`
/// отвергнет буфер (размер байт = сторона² · 4).
const ICON_SIZE: u32 = 32;

/// Номер билда для бейджа на иконке: его подставляет `build.rs`. `0` — бейджа нет (релиз или
/// сборка без `.git`), `NN+` — сборка с незакоммиченными правками, знак на иконке не рисуем.
const BUILD: &str = env!("QEX_BUILD");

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

/// Сами пункты нужны, чтобы снять галочку обратно, если конфиг записать не удалось: файл победил,
/// а нарисованное состояние осталось бы врать.
///
/// Храним в `thread_local`, а не в замыкании обработчика: `CheckMenuItem` построен на `Rc` и не
/// является `Send`, глобальный же обработчик требует `Send + Sync`. Вызов идёт из того же потока
/// трея (оконная процедура), поэтому локаль потока — законный способ достать пункт, тот же приём,
/// что и с [`TRAY`].
struct Flags {
    items: [CheckMenuItem; 3],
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
}

thread_local! {
    static FLAGS: RefCell<Option<Flags>> = const { RefCell::new(None) };
}

// Нить трея и её id нужны для [`quit`]: при перезапуске слушателя (сигнал Reload) процесс обязан
// снять иконку ДО выхода, иначе в лотке на несколько секунд повиснет мёртвая, а `Shell_NotifyIcon`
// от неё уже не отработает. `PostQuitMessage` работает только «из себя», поэтому держим id потока.
static WORKER: Mutex<Option<JoinHandle<()>>> = Mutex::new(None);
static THREAD_ID: AtomicU32 = AtomicU32::new(0);

/// Надпись под курсором по текущему состоянию. Пользователь должен понять, что за кликом
/// последует, до того как кликнет.
///
/// Номер билда — на время живых проверок: в свёрнутом лотке бейдж на иконке разобрать нельзя, а по
/// наведению мыши видно сразу. При `QEX_BADGE=0` (релиз) приставки нет.
fn tooltip(on: bool) -> String {
    let build = if BUILD == "0" {
        String::new()
    } else {
        format!(" · билд {BUILD}")
    };
    if on {
        format!(
            "switch: перекодировка включена · левый клик — пауза · правый — меню{build}"
        )
    } else {
        format!(
            "switch: на паузе, клавиши не перехватываются · левый клик — включить{build}"
        )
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
    let mut pixels = bytes.to_vec();
    draw_build(&mut pixels, BUILD);
    Icon::from_rgba(pixels, ICON_SIZE, ICON_SIZE).map_err(|e| format!("{name}: {e}"))
}

/// Светлая плашка под цифры: фон иконки — графит, тёмные цифры на нём не прочитать, а белое пятно
/// видно и в зелёном, и в перечёркнутом состоянии.
const BADGE_PLATE: [u8; 4] = [236, 240, 244, 255];
const BADGE_INK: [u8; 4] = [16, 23, 32, 255];

/// Цифры 3×5: по байту на ряд, старший из трёх битов — левый столбец.
const BADGE_FONT: [[u8; 5]; 10] = [
    [0b111, 0b101, 0b101, 0b101, 0b111],
    [0b010, 0b110, 0b010, 0b010, 0b111],
    [0b111, 0b001, 0b111, 0b100, 0b111],
    [0b111, 0b001, 0b111, 0b001, 0b111],
    [0b101, 0b101, 0b111, 0b001, 0b001],
    [0b111, 0b100, 0b111, 0b001, 0b111],
    [0b111, 0b100, 0b111, 0b101, 0b111],
    [0b111, 0b001, 0b010, 0b010, 0b010],
    [0b111, 0b101, 0b111, 0b101, 0b111],
    [0b111, 0b101, 0b111, 0b001, 0b111],
];

/// Во сколько раз увеличивать шрифт. Масштаб 2 давал плашку 15×12, а лоток Windows рисует иконку
/// в 16 пикселях: оставалось 7×6 — цифры не читались. Масштаб 4 — 28×22 в исходнике, ~14×11 на
/// экране. Плашка перекрывает стрелку; для временного билд-бейджа это принято.
const BADGE_SCALE: usize = 4;

/// Пиксельная сетка буфера: ровно то, что лежит в `.rgba` — сторона в пикселях, RGBA по строкам.
const ICON_PX: usize = ICON_SIZE as usize;

/// Нарисовать номер билда в правом нижнем углу буфера RGBA.
///
/// Рисуем на лету, а не в `tools/make-tray-icons.py`: номер меняется на каждой сборке, и держать
/// ради него второй комплект `.rgba` нечем. Показываем две последние цифры — трёхзначный номер
/// коммита в 32 пикселя не влезает, полный виден в журнале.
fn draw_build(buf: &mut [u8], build: &str) {
    let n: u32 = match build.trim_end_matches('+').parse() {
        Ok(0) | Err(_) => return,
        Ok(v) => v % 100,
    };
    let text = n.to_string();
    let digit_w = 3 * BADGE_SCALE;
    let gap = BADGE_SCALE / 2;
    let w = 2 + text.len() * digit_w + (text.len() - 1) * gap;
    let h = 2 + 5 * BADGE_SCALE;
    let (x0, y0) = (ICON_PX - w, ICON_PX - h);
    fill(buf, x0, y0, x0 + w - 1, y0 + h - 1, BADGE_PLATE);
    for (i, digit) in text.bytes().enumerate() {
        let glyph = &BADGE_FONT[(digit - b'0') as usize];
        for (row, bits) in glyph.iter().enumerate() {
            for col in 0..3 {
                if bits & (1 << (2 - col)) != 0 {
                    for dy in 0..BADGE_SCALE {
                        for dx in 0..BADGE_SCALE {
                            put(
                                buf,
                                x0 + 1 + i * (digit_w + gap) + col * BADGE_SCALE + dx,
                                y0 + 1 + row * BADGE_SCALE + dy,
                                BADGE_INK,
                            );
                        }
                    }
                }
            }
        }
    }
}

fn put(buf: &mut [u8], x: usize, y: usize, color: [u8; 4]) {
    if x >= ICON_PX || y >= ICON_PX {
        return;
    }
    let i = (y * ICON_PX + x) * 4;
    buf[i..i + 4].copy_from_slice(&color);
}

fn fill(buf: &mut [u8], x0: usize, y0: usize, x1: usize, y1: usize, color: [u8; 4]) {
    for y in y0..=y1 {
        for x in x0..=x1 {
            put(buf, x, y, color);
        }
    }
}

/// Запустить поток трея и запомнить его для [`quit`]. Ошибок не возвращаем принципиально:
/// отсутствие иконки не повод не перехватывать клавиши, и причина всё равно уходит в журнал.
///
/// `config` — путь, который этот слушатель реально прочитал: окно обязано править тот же файл,
/// иначе после «Сохранить» человек увидит в логе `reload: перечитываю`, а настройки там не те.
pub fn spawn(journal: Arc<Journal>, engine: Arc<Mutex<Engine>>, config: PathBuf) {
    let worker = thread::Builder::new()
        .name("switch-tray".into())
        .spawn(move || run(journal, engine, config));
    *WORKER.lock().expect("worker lock poisoned") = worker.ok();
}

/// Снять иконку и дождаться нити трея. Вызывать перед выходом процесса, который перезапускает
/// себя: «умер и лоток почистился сам» не работает — оболочка держит мёртвую иконку до клика.
///
/// Выход по пункту меню идёт не сюда: там нить уже сама выходит и зовёт `stop_listen()`.
pub fn quit() {
    let id = THREAD_ID.swap(0, Ordering::SeqCst);
    if id != 0 {
        // SAFETY: PostThreadMessageW только кладёт сообщение в очередь нашего потока.
        unsafe {
            let _ = PostThreadMessageW(id, WM_QUIT, WPARAM(0), LPARAM(0));
        }
    }
    if let Some(worker) = WORKER.lock().expect("worker lock poisoned").take() {
        let _ = worker.join();
    }
}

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

/// Открыть окно настройки (`switch-ui.exe`) на нужной вкладке.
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
fn open_settings(tab: &str, config: &Path, journal: &Journal) {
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
                return;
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
        None => return,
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
                "Нажми в нём «Записать», затем нужную комбинацию и «Сохранить». Слушатель \
                 перечитает конфиг сам, перезапуск не нужен.",
                false,
                journal,
            );
            *slot = Some(child);
        }
        Err(err) => {
            journal.line(&format!("tray error: окно настройки не открыто: {err}"));
            balloon(
                "Окно настройки не открыто",
                &format!("{} не стартовал: {err}", exe.display()),
                true,
                journal,
            );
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

fn run(journal: Arc<Journal>, engine: Arc<Mutex<Engine>>, config: PathBuf) {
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
    // Вектор здесь заведомо из трёх элементов (`Flag::ALL` именно такой), и `unwrap` нужен, чтобы
    // `Flags` хранил массив, а не вектор: индексы пунктов соответствуют порядку перечисления.
    FLAGS.with(|slot| {
        *slot.borrow_mut() = Some(Flags {
            items: check_items
                .try_into()
                .ok()
                .expect("три пункта — три элемента"),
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
         хоткей, галочки раскладки и умная замена; конфиг {}{build})",
        config.display()
    ));
    THREAD_ID.store(unsafe { GetCurrentThreadId() }, Ordering::SeqCst);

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

    fn blank() -> Vec<u8> {
        vec![7; ICON_PX * ICON_PX * 4]
    }

    fn pixel(buf: &[u8], x: usize, y: usize) -> [u8; 4] {
        let i = (y * ICON_PX + x) * 4;
        buf[i..i + 4].try_into().expect("пиксель внутри буфера")
    }

    #[test]
    fn build_zero_leaves_the_icon_alone() {
        // Релизная сборка (`QEX_BADGE=0`) обязана не трогать картинку состояния вовсе.
        let base = blank();
        let mut painted = base.clone();
        draw_build(&mut painted, "0");
        assert_eq!(base, painted, "нулевой номер нарисовал бейдж");
    }

    #[test]
    fn badge_sits_in_the_bottom_right_corner() {
        let mut buf = blank();
        draw_build(&mut buf, "214");
        assert_eq!(pixel(&buf, 31, 31), BADGE_PLATE, "в углу нет плашки");
        assert_eq!(pixel(&buf, 0, 0), [7, 7, 7, 7], "бейдж залез на стрелку");
        // Размер плашки = то, что человек просил видеть в лотке: 28×22 при BADGE_SCALE = 4,
        // левый верхний угол — (32-28, 32-22).
        assert_eq!(pixel(&buf, 4, 10), BADGE_PLATE, "плашка съехала с (4, 10)");
        assert_eq!(pixel(&buf, 3, 10), [7, 7, 7, 7], "плашка шире 28 пикселей");
        assert_eq!(pixel(&buf, 4, 9), [7, 7, 7, 7], "плашка выше 22 пикселей");
        let ink = buf
            .chunks_exact(4)
            .filter(|p| *p == BADGE_INK)
            .count();
        assert!(ink > 0, "цифр не видно");
    }

    #[test]
    fn dirty_marker_does_not_change_the_picture() {
        let mut plain = blank();
        let mut dirty = blank();
        draw_build(&mut plain, "214");
        draw_build(&mut dirty, "214+");
        assert_eq!(plain, dirty, "плюс незакоммиченного должен остаться в журнале");
    }

    #[test]
    fn tooltip_names_the_build_except_in_release() {
        // Тултип — единственное место, где номер виден целиком: бейдж на иконке показывает только
        // две последние цифры, и в свёрнутом лотке их не разобрать.
        for state in [true, false] {
            assert_eq!(
                tooltip(state).contains("билд"),
                BUILD != "0",
                "тултип: {}",
                tooltip(state)
            );
        }
    }
}
