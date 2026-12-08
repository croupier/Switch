//! Трей на macOS: силуэт в строке состояния, левый клик — пауза/возобновление, правый — меню из
//! шести пунктов: назначить одиночный хоткей, назначить двойной хоткей, три галочки («Менять
//! раскладку по Caps», «Менять раскладку при перекодировке», «Умная замена»), выйти.
//!
//! Модуль отдельный от [`crate::tray`], а не `cfg`-ветка внутри него, и дело не в вкусе: на Windows
//! трей живёт на СВОЕЙ нити, потому что главный поток занят циклом сообщений низкоуровневого хука, а
//! на macOS всё наоборот — главному потоку отдаётся цикл AppKit (muda строит `NSMenu` и
//! `NSStatusItem` только на нём, см. заголовок `crates/mac/src/app.rs`), а перехват клавиш уезжает на
//! рабочую нить. Разница тянет за собой весь каркас: здесь нет ни `spawn`, ни `quit`, ни
//! `PostThreadMessageW` — вместо них [`platform::app::request_stop`].
//!
//! Идентификаторы пунктов, подписи и имена полей конфига совпадают с Windows намеренно: журнал,
//! инструкция на сайте и привычка человека не должны зависеть от того, на какой машине они кликнули
//! «Умная замена».
//!
//! Чего здесь сознательно нет:
//! * всплывающих подтверждений — своего API balloon у `tray-icon` нет ни на одной платформе, на
//!   Windows мы шли через `Shell_NotifyIconW` напрямую, а на macOS это отдельный слой
//!   (`NSUserNotification`/`UserNotifications`), который заказан шагом 6.4. До него итог клика видно
//!   в журнале и по перекрашенной иконке;
//! * вопроса «Выйти?» — на Windows он появился потому, что значок лежит в свороте лотка и зовётся
//!   промахнувшись. Здесь выход — два осознанных действия (открыть меню строки состояния, ударить по
//!   пункту), а модальный запрос потребовал бы выводить фоновый процесс в передний план, то есть
//!   ломать `NSApplicationActivationPolicy::Accessory`;
//! * подавления двойного клика флагом: `DoubleClick` macOS-бекенд не создаёт вовсе, удары считает
//!   AppKit, и читаем их прямо из события ([`platform::app::is_double_click`]).

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::process::Child;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use switch_core::config::{self, Config};
use switch_core::engine::Engine;
use switch_core::journal::Journal;
use tray_icon::menu::{CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

use switch_mac as platform;

/// Картинки вшиты в бинарник по той же причине, что и на Windows: запуск из Finder не должен
/// зависеть от соседней папки с ресурсами. Сырьё — `tools/make-tray-icons.py`, формат — сырой RGBA
/// 32×32. Силуэт, а не плашка: почти все пиксели прозрачные (замер 2026-12-08 — 108 и 91
/// почти непрозрачный пиксель из 1024), и дальше их перекрашивает система.
const ICON_ON: &[u8] = include_bytes!("../assets/tray-mac-on.rgba");
const ICON_OFF: &[u8] = include_bytes!("../assets/tray-mac-off.rgba");
/// Сторона картинки в пикселях: должна совпадать с `SIZE` в генераторе, иначе `from_rgba` отвергнет
/// буфер (размер байт = сторона² · 4). В панели AppKit урезает её до высоты строки состояния —
/// `tray-icon` делает это сам, до 22 пунктов (platform_impl/macos/mod.rs:308).
const ICON_SIZE: u32 = 32;

/// Номер билда из `build.rs` — только в подсказке и в журнале, на самой иконке бейджа нет
/// (решение 2026-12-07). `0` — приставки нет вовсе (релиз или сборка без `.git`).
const BUILD: &str = env!("QEX_BUILD");

/// Идентификаторы пунктов меню: `MenuEvent::set_event_handler` в `muda` один на процесс, поэтому
/// все пункты разбираем здесь же. Те же строки, что в Windows-трее.
const QUIT: &str = "switch.quit";
const SET_HOTKEY: &str = "switch.set-hotkey";
const SET_DOUBLE_HOTKEY: &str = "switch.set-double-hotkey";
/// Галочки раскладки: `id` совпадает с именем поля `config.json` намеренно — по журналу видно, какое
/// поле программы трогает пункт, а правка подписи не должна тянуть переименование настройки.
const CAPS_LAYOUT: &str = "caps_switches_layout";
const RECODE_LAYOUT: &str = "recode_switches_layout";
const SMART_REPLACE: &str = "smart_replace";

/// Идентификаторы вкладок окна настройки — те же строки, что принимает `switch-ui --tab`.
const TAB_SINGLE: &str = "hotkey";
const TAB_DOUBLE: &str = "double-hotkey";

/// Выход запрошен пунктом меню, а не тем, что умер перехват. Нужен, чтобы различить в журнале «человек
/// нажал Выход» и «нас попросили выйти снаружи (Reload, Takeover)»: исход для трея одинаковый, а
/// причина — нет. `static`, а не `const`: у `const` каждое обращение — своя копия значения, и флаг
/// не дожил бы до конца цикла.
static EXIT_BY_MENU: AtomicBool = AtomicBool::new(false);

/// Ребёнок открытого окна настройки, чтобы второй клик не открыл второе окно: два рекордера читали бы
/// одни и те же нажатия, и человек не понял бы, какой из них что записал.
static RECORD: Mutex<Option<Child>> = Mutex::new(None);

// Иконка и пункты живут в потоке, который их создал, — то есть на главном. `TrayIcon` и
// `CheckMenuItem` построены на `Rc` и не являются `Send`, а глобальный обработчик `muda` требует
// `Send + Sync`, поэтому в статик их не положить. Вызов идёт из того же главного потока, где мы их
// создали, — thread_local законный способ достать иконку, чтобы перекрасить её.
thread_local! {
    static TRAY: RefCell<Option<TrayIcon>> = const { RefCell::new(None) };
    static FLAGS: RefCell<Option<Flags>> = const { RefCell::new(None) };
}

/// Три пункта-галочки меню одним списком — тот же приём, что в Windows-трее: перечисление нужна,
/// чтобы у пункта было одно место, где живут id, имя поля конфига и надпись.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Flag {
    Caps,
    Recode,
    Smart,
}

impl Flag {
    const ALL: [Flag; 3] = [Flag::Caps, Flag::Recode, Flag::Smart];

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

    fn read(self, cfg: &Config) -> bool {
        match self {
            Self::Caps => cfg.caps_switches_layout,
            Self::Recode => cfg.recode_switches_layout,
            Self::Smart => cfg.smart_replace,
        }
    }

    /// Что случилось с настройкой — человеческими словами. В журнале сейчас, в уведомлении шагом 6.4.
    fn done_text(self, on: bool) -> &'static str {
        match (self, on) {
            (Self::Caps, true) => "тап по Caps Lock меняет раскладку, долгое нажатие включает Caps \
                                   Lock как обычно",
            (Self::Caps, false) => "Caps Lock снова делает только то, что на ней написано",
            (Self::Recode, true) => "после перекодировки раскладка меняется как у Punto Switcher",
            (Self::Recode, false) => "перекодировка подменяет только символы, раскладка остаётся",
            (Self::Smart, true) => "слово расширяется до пробела, латиница правится только рядом с \
                                    кириллицей",
            (Self::Smart, false) => "берётся ровно выделение или одно последнее слово",
        }
    }
}

/// Сами пункты нужны, чтобы снять галочку обратно, если конфиг записать не удалось: файл победил, а
/// нарисованное состояние осталось бы врать.
struct Flags {
    items: [CheckMenuItem; 3],
}

impl Flags {
    fn set(&self, flag: Flag, on: bool) {
        let index = match flag {
            Flag::Caps => 0,
            Flag::Recode => 1,
            Flag::Smart => 2,
        };
        self.items[index].set_checked(on);
    }
}

/// Надпись под курсором. На macOS она показывается по наведению на элемент строки состояния и это
/// единственное место, где виден номер сборки.
fn tooltip(on: bool) -> String {
    let build = if BUILD == "0" {
        String::new()
    } else {
        format!(" · билд {BUILD}")
    };
    if on {
        format!("switch: перекодировка включена · левый клик — пауза · меню — правый клик{build}")
    } else {
        format!("switch: на паузе, клавиши не перехватываются · левый клик — включить{build}")
    }
}

/// Строка билда для журнала — та же, что в подсказке.
fn badge() -> String {
    if BUILD == "0" {
        String::new()
    } else {
        format!(" · билд {BUILD}")
    }
}

/// Собрать картинку состояния. Строим на месте: `Icon` у `tray-icon` — обёртка над собственным
/// хранилищем, и держать её в замыкании глобального обработчика нельзя.
fn icon(off: bool) -> Result<Icon, String> {
    let (bytes, name) = if off {
        (ICON_OFF, "tray-mac-off.rgba")
    } else {
        (ICON_ON, "tray-mac-on.rgba")
    };
    Icon::from_rgba(bytes.to_vec(), ICON_SIZE, ICON_SIZE).map_err(|e| format!("{name}: {e}"))
}

/// Перекрасить иконку и обновить подсказку. `on` — состояние перекодировки, а не «какую картинку
/// брать»: связь переворачивает [`icon`], и в одном месте.
fn repaint(journal: &Journal, on: bool) {
    let Some(tray) = TRAY.with(|slot| slot.borrow().clone()) else {
        journal.line("tray error: иконка недоступна (цикл уже выходит), перекраска пропущена");
        return;
    };
    let picture = match icon(!on) {
        Ok(picture) => picture,
        Err(err) => {
            journal.line(&format!("tray error: {err}"));
            return;
        }
    };
    // Именно `set_icon_templated`: обычный `set_icon` в `tray-icon` сбрасывает флаг шаблона, и после
    // первой же перекраски панель рисовала бы нашу альфу как цветную картинку.
    if let Err(err) = tray.set_icon_templated(Some(picture)) {
        journal.line(&format!("tray error: иконка не обновилась: {err}"));
    }
    if let Err(err) = tray.set_tooltip(Some(tooltip(on))) {
        journal.line(&format!("tray error: подсказка не обновилась: {err}"));
    }
}

/// Инвертируем состояние движка и перекрашиваем иконку. Движок — единственный источник истины: своя
/// копия флага разошлась бы с ним при первом же внешнем сигнале (Pause/Mute из окна настройки).
fn toggle(journal: &Journal, engine: &Arc<Mutex<Engine>>) {
    if platform::app::is_double_click() {
        journal.line(
            "tray: двойной клик по иконке — второй удар пропущен, состояние перевернул первый",
        );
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
            return;
        }
    };
    repaint(journal, enabled);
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
}

/// Клик по пункту-галочке: прочитать конфиг, инвертировать поле, записать его и позвать слушателя
/// перечитывать.
///
/// Файл читаем, а не верим нарисованной галочке, по той же причине, что и на Windows: `muda` на
/// macOS переворачивает состояние пункта САМА в момент клика (`MenuItemAction::Toggle` в обработчике
/// действия), поэтому к нашему вызову пункт уже показывает новое. Победить должен файл: если он
/// разошёлся с картинкой (его правили руками, или слушатель перезапустился с другим `--config`),
/// иначе галочка записала бы в настройки состояние меню.
fn toggle_flag(journal: &Journal, path: &Path, flag: Flag) {
    let field = flag.field();
    let current = match config::load(Some(path)) {
        Ok(loaded) => flag.read(&loaded.config),
        Err(err) => {
            journal.line(&format!(
                "tray error: {field} не изменить — конфиг {} не прочитать: {err}",
                path.display()
            ));
            return;
        }
    };
    let next = !current;
    if let Err(err) = config::set_flag(path, field, next) {
        FLAGS.with(|slot| {
            if let Some(flags) = slot.borrow().as_ref() {
                flags.set(flag, current);
            }
        });
        journal.line(&format!(
            "tray error: {field} = {next} не записано в {}: {err}",
            path.display()
        ));
        return;
    }
    FLAGS.with(|slot| {
        if let Some(flags) = slot.borrow().as_ref() {
            flags.set(flag, next);
        }
    });
    journal.line(&format!(
        "config: {field} = {next} записано в {} — {}",
        path.display(),
        flag.done_text(next)
    ));
    // Живое применение тем же сигналом, что и запись хоткея: слушатель выходит и поднимается заново,
    // перечитав конфиг. Отказ не отменяет запись — файл на диске, и следующий запуск прочитает его.
    match platform::ipc::post(platform::ipc::Signal::Reload) {
        Ok(pid) => journal.line(&format!(
            "config: reload отправлен слушателю (pid {pid}) — новая настройка применится сразу"
        )),
        Err(err) => journal.line(&format!(
            "config: reload не прошёл — {err}; настройка действует с следующего запуска слушателя"
        )),
    }
}

/// Открыть окно настройки (`switch-ui`) на нужной вкладке.
///
/// Окно ищется рядом с этим бинарником, а не по `PATH`: иначе из собранного бандла открылась бы копия
/// программы из другого места, с другим конфигом. `--config` обязателен: окно правит ровно тот файл,
/// который читает этот слушатель.
fn open_settings(tab: &str, config: &Path, journal: &Journal) {
    let mut slot = RECORD.lock().expect("record child lock poisoned");
    if let Some(child) = slot.as_mut() {
        match child.try_wait() {
            // Окно ещё живо — значит рекордер ждёт нажатий. Поднять его на передний план отсюда
            // нечем: у фонового процесса нет права на передний план, а `NSRunningApplication`
            // требует pid окна, который мы узнаём только из самого UI. Поэтому честно говорим, что
            // окно уже есть.
            Ok(None) => {
                journal.line(&format!(
                    "tray: окно настройки уже открыто (вкладка {tab}, pid {}) — второе не поднимаем",
                    child.id()
                ));
                return;
            }
            Ok(Some(status)) => {
                if status.code() == Some(crate::SETTINGS_ALREADY_OPEN) {
                    journal.line(
                        "tray: окно настройки уже открыто другим экземпляром — новое не поднимали",
                    );
                }
                *slot = None;
            }
            Err(err) => {
                journal.line(&format!("tray error: состояние окна настройки не узнать: {err}"));
                *slot = None;
            }
        }
    }
    let exe = match settings_exe(journal) {
        Some(exe) => exe,
        None => return,
    };
    match std::process::Command::new(&exe)
        .arg("--tab")
        .arg(tab)
        .arg("--config")
        .arg(config)
        .spawn()
    {
        Ok(child) => {
            journal.line(&format!(
                "tray: открыто окно настройки (вкладка {tab}, pid {}, конфиг {})",
                child.id(),
                config.display()
            ));
            *slot = Some(child);
        }
        Err(err) => journal.line(&format!(
            "tray error: окно настройки не открыто: {err} ({})",
            exe.display()
        )),
    }
}

/// Путь к окну настройки — рядом с этим бинарником. `None` означает, что человеку уже сказано почему.
fn settings_exe(journal: &Journal) -> Option<PathBuf> {
    let own = match std::env::current_exe() {
        Ok(own) => own,
        Err(err) => {
            journal.line(&format!("tray error: свой путь не узнать: {err}"));
            return None;
        }
    };
    let dir = own.parent();
    let ui = match dir {
        Some(dir) => dir.join(crate::UI_EXE),
        None => {
            journal.line("tray error: у своего пути нет папки");
            return None;
        }
    };
    if !ui.exists() {
        journal.line(&format!(
            "tray error: окно настройки не найдено: {} — его кладут в тот же каталог, что и \
             слушателя (`cargo build --release -p switch-ui`)",
            ui.display()
        ));
        return None;
    }
    Some(ui)
}

/// Поставить иконку в строку состояния и крутить цикл AppKit до просьбы выйти.
///
/// Вызывать ОБЯЗАТЕЛЬНО с главного потока: `run()` ниже отказывается сам, но пункты меню к этому
/// моменту уже были бы созданы, а `muda` на чужой нити не возвращает ошибку — она падает. Поэтому
/// поток проверяется первым делом, до единого вызова AppKit.
///
/// Возврат из функции означает «иконка снята». Дальше решает вызывающий: выход по меню остановил
/// перехват здесь (см. [`platform::stop_listen`]), а при внешнем требовании (Reload, Takeover) тап
/// уже умирает сам.
pub fn run(
    journal: Arc<Journal>,
    engine: Arc<Mutex<Engine>>,
    config: PathBuf,
) -> Result<(), String> {
    if !platform::app::on_main_thread() {
        return Err(
            "трей поднялся бы не на главном потоке — цикл AppKit там не работает".to_string(),
        );
    }
    // Приложение регистрируется в WindowServer ДО создания элемента: замер 2026-12-08 на мини
    // (билд 205) — построенный до `finishLaunching` `NSStatusItem` остался с рамкой окна
    // `(0,0) 38×0` при живой кнопке `38×22`, и его окна не было ни в одном снимке
    // `CGWindowListCopyWindowInfo` (0 строк для pid слушателя против 28 у всех процессов). То есть
    // иконка существовала только в ожиданиях AppKit: клику по ней взяться неоткуда. Тао
    // (транспортное окно настройки) делает те же три шага в том же порядке — `sharedApplication`,
    // `setActivationPolicy`, `finishLaunching` — и строит трей после них.
    platform::app::start()?;
    let menu = Menu::new();
    for (id, title) in [
        (SET_HOTKEY, "Назначить одиночный хоткей"),
        (SET_DOUBLE_HOTKEY, "Назначить двойной хоткей"),
    ] {
        if let Err(err) = menu.append(&MenuItem::with_id(id, title, true, None)) {
            return Err(format!("меню «{title}» не собрано: {err}"));
        }
    }
    // Галочки рисуем по ФАЙЛУ, а не по памяти процесса: слушатель мог перечитать конфиг перезапуском,
    // человек мог править файл руками. Ошибка чтения иконку не снимает — показываем значения по
    // умолчанию и пишем в журнал.
    let flags = match config::load(Some(&config)) {
        Ok(loaded) => loaded.config,
        Err(err) => {
            journal.line(&format!(
                "tray error: конфиг {} не прочитать — галочки рисуем выключенными: {err}",
                config.display()
            ));
            Config::default()
        }
    };
    let mut check_items = Vec::new();
    for flag in Flag::ALL {
        let item =
            CheckMenuItem::with_id(flag.field(), flag.title(), true, flag.read(&flags), None);
        if let Err(err) = menu.append(&item) {
            return Err(format!("меню «{}» не собрано: {err}", flag.title()));
        }
        check_items.push(item);
    }
    FLAGS.with(|slot| {
        *slot.borrow_mut() = Some(Flags {
            items: check_items
                .try_into()
                .ok()
                .expect("три пункта — три элемента"),
        })
    });
    if let Err(err) = menu.append(&PredefinedMenuItem::separator()) {
        return Err(format!("разделитель меню не поставлен: {err}"));
    }
    if let Err(err) = menu.append(&MenuItem::with_id(QUIT, "Выход", true, None)) {
        return Err(format!("меню «Выход» не собрано: {err}"));
    }
    // Стартовое состояние берём у движка, а не предполагаем «включено»: процесс мог родиться уже
    // притупленным (`--pause <pid>` от окна настройки) или заглушённым сигналом Mute.
    let start_on = match engine.lock() {
        Ok(guard) => guard.is_enabled(),
        Err(_) => true,
    };
    let start_icon = icon(!start_on).map_err(|err| format!("иконка не собрана: {err}"))?;
    let tray = TrayIconBuilder::new()
        .with_menu(Box::new(menu))
        .with_icon_templated(start_icon)
        .with_tooltip(tooltip(start_on))
        // Без этого левый клик показал бы меню вместо тумблера, и «пауза одним кликом» не было бы.
        .with_menu_on_left_click(false)
        .build()
        .map_err(|err| format!("иконка не поставлена: {err}"))?;
    TRAY.with(|slot| *slot.borrow_mut() = Some(tray.clone()));

    // `set_event_handler` действует ровно один раз на процесс (в `muda`/`tray-icon` это OnceLock),
    // поэтому второй трей в процессе невозможен — и не нужен: он живёт на главном потоке один.
    {
        let journal = Arc::clone(&journal);
        let engine = Arc::clone(&engine);
        TrayIconEvent::set_event_handler(Some(move |event| {
            // Правый клик и «вниз» не трогаем: меню по правому показывает сама система, а на «вниз»
            // macOS присылает событие так же, как и на «вверх», — иначе переключение случилось бы дважды.
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                toggle(&journal, &engine);
            }
        }));
    }
    {
        let journal = Arc::clone(&journal);
        let config = config.clone();
        MenuEvent::set_event_handler(Some(Arc::new(move |event| {
            if event.id == QUIT {
                EXIT_BY_MENU.store(true, Ordering::SeqCst);
                platform::app::request_stop();
            } else if event.id == SET_HOTKEY {
                open_settings(TAB_SINGLE, &config, &journal);
            } else if event.id == SET_DOUBLE_HOTKEY {
                open_settings(TAB_DOUBLE, &config, &journal);
            } else if let Some(flag) = [Flag::Caps, Flag::Recode, Flag::Smart]
                .into_iter()
                .find(|f| event.id == f.field())
            {
                toggle_flag(&journal, &config, flag);
            }
        })));
    }
    journal.line(&format!(
        "tray: иконка в строке состояния (левый клик — вкл/выкл, правый — меню: одиночный хоткей, \
         двойной хоткей, галочки раскладки и умная замена; конфиг {}{})",
        config.display(),
        badge()
    ));
    // Единственная честная проверка режима шаблона: спрашиваем у AppKit, что висит на кнопке, а не у
    // `tray-icon`, который вернул бы наш же флаг. Заодно виден размер, до которого панель урезала
    // наши 32 px.
    //
    // Второй строкой — точка удара в координатах CoreGraphics: без неё трей нельзя проверить
    // из-под SSH, где нет ни экрана, ни записи экрана, а значит «иконка не отвечает» неотличить от
    // «мышь мажешь не туда». Готовая команда в журнале — чтобы не пересчитывать вручную.
    match tray.ns_status_item().as_ref() {
        Some(item) => {
            match platform::app::icon_state(item) {
                Ok(state) => journal.line(&format!(
                    "tray: иконка: template={} · {:.0}×{:.0} pt",
                    state.template, state.width, state.height
                )),
                Err(err) => journal.line(&format!("tray error: иконка не проверить: {err}")),
            }
            match platform::app::click_point(item) {
                Ok((x, y)) => journal.line(&format!(
                    "tray: клик по иконке: switch-mac-probe click {x:.0} {y:.0} moved",
                )),
                Err(err) => journal.line(&format!("tray error: точка клика не вычислена: {err}")),
            }
        }
        None => journal.line(
            "tray error: у иконки нет элемента строки состояния — проверка шаблона невозможна",
        ),
    }

    let cycle = platform::app::run();

    // Снимаем всё, что показали: процесс ещё живёт миллисекунды, и висящий мёртвый элемент строки
    // состояния человек принял бы за работающую программу.
    let by_menu = EXIT_BY_MENU.swap(false, Ordering::SeqCst);
    TRAY.with(|slot| *slot.borrow_mut() = None);
    FLAGS.with(|slot| *slot.borrow_mut() = None);
    drop(tray);
    if by_menu {
        journal.line("tray: выход по меню");
        platform::stop_listen();
    } else {
        journal.line("tray: иконка снята по внешнему требованию выхода");
    }
    cycle
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn tooltip_names_the_build_except_in_release() {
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
    fn icons_are_exactly_the_generator_size() {
        // Генератор пишет сырой RGBA без сжатия; если `SIZE` в `tools/make-tray-icons.py` изменится,
        // `from_rgba` должен отказать нам на сборке, а не при первом клике по иконке.
        for bytes in [ICON_ON, ICON_OFF] {
            assert_eq!(
                bytes.len(),
                (ICON_SIZE * ICON_SIZE * 4) as usize,
                "размер буфера не RGBA {ICON_SIZE}×{ICON_SIZE}"
            );
            assert!(icon(false).is_ok() && icon(true).is_ok(), "from_rgba отверг буфер");
        }
    }

    #[test]
    fn menu_ids_are_unique_and_match_the_config_fields() {
        let mut ids: HashSet<&str> = HashSet::new();
        assert!(ids.insert(QUIT));
        assert!(ids.insert(SET_HOTKEY));
        assert!(ids.insert(SET_DOUBLE_HOTKEY));
        let cfg = Config::default();
        for flag in Flag::ALL {
            assert!(ids.insert(flag.field()), "повтор id: {}", flag.field());
            // Значение читается по тому же имени, что и пишется: расхождение заметнее всего здесь.
            let _ = flag.read(&cfg);
        }
        assert_eq!(
            [CAPS_LAYOUT, RECODE_LAYOUT, SMART_REPLACE],
            [Flag::Caps.field(), Flag::Recode.field(), Flag::Smart.field()],
            "id галочек обязаны остаться именами полей конфига"
        );
    }

    #[test]
    fn every_flag_explains_both_states() {
        for flag in Flag::ALL {
            assert!(flag.done_text(true).len() > 10, "{flag:?}");
            assert_ne!(flag.done_text(true), flag.done_text(false), "{flag:?}");
        }
    }
}
