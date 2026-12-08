//! Окна так, как их видит WindowServer: координаты уже в системе CoreGraphics, сверху вниз.
//!
//! Модуль нужен потому, что у элемента строки состояния `NSWindow::frame` непригоден. Замер
//! 2026-12-08 на мини (билд 205, разблокированный экран, запуск через `launchctl asuser 501`):
//! рамка вернула `(0,0) 38×0` — ширина предметная (это длина элемента), а начало и высота нулевые:
//! AppKit держит окно панели в собственном координатном пространстве и заполняет прямоугольник
//! только при раскладке меню. Клик, посчитанный из такой рамки, уехал бы на нижний край экрана, и
//! «трей не отвечает» оказался бы дефектом проверки, а не слоя.
//!
//! Здесь же закрывается вторая половина шага 6.2: признаком того, что меню по правому клику
//! открылось, служит окно со слоем строки меню — его видно этим же списком.

use core_foundation::base::{CFType, TCFType};
use core_foundation::dictionary::CFDictionary;
use core_foundation::number::CFNumber;
use core_foundation::string::CFString;
use core_graphics::window::{
    copy_window_info, kCGNullWindowID, kCGWindowListExcludeDesktopElements, kCGWindowListOptionAll,
    kCGWindowListOptionOnScreenOnly,
};

/// Прямоугольник окна в координатах CoreGraphics: `y` растёт вниз от верхнего края главного экрана.
/// В них же работает `CGEventCreateMouseEvent`, то есть числа готовы для удара без пересчёта.
pub struct Bounds {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl Bounds {
    /// Середина — туда наводится мышь, когда целимся по окну, а не по его углу.
    pub fn center(&self) -> (f64, f64) {
        (self.x + self.width / 2.0, self.y + self.height / 2.0)
    }
}

/// Одно окно из списка WindowServer.
pub struct Window {
    pub id: u32,
    pub pid: u32,
    /// `kCGWindowLayer`: 24 — строка меню, 25 — её элементы, 0 — обычные окна программ.
    pub layer: i64,
    /// `kCGWindowName`: у чужих процессов без права «Запись экрана» не читается, поэтому пустая
    /// строка здесь — не признак отсутствия окна.
    pub name: String,
    pub bounds: Bounds,
}

/// Значение ключа словаря как владеяемый объект.
///
/// `copy_window_info` отдаёт массив словарей с типом значений `CFTypeRef` (core-graphics 0.25.0,
/// window.rs:55 — `Option<CFArray>` без параметра), поэтому каждый ключ и значение читаются через
/// сырой указатель: `CFDictionary::find` принимает `ToVoid<*const c_void>`, а `downcast` живёт на
/// `CFType`. Обёртка на `CFType` удерживает ссылку сама — `wrap_under_get_rule` соответствует
/// правилу «Get» для значений, возвращённых из словаря пополюбовно.
fn value(dict: &CFDictionary, key: &str) -> Option<CFType> {
    let name = CFString::new(key);
    let raw = dict.find(name.as_CFTypeRef())?;
    // SAFETY: `find` вернул nonzero указатель на объект, живущий в словаре окна; правило «Get»
    // означает, что обёртка обязана удержать его сама, что `wrap_under_get_rule` и делает.
    Some(unsafe { CFType::wrap_under_get_rule(*raw) })
}

/// Число из словаря окна: `None`, если ключа нет или он не число.
fn number(dict: &CFDictionary, key: &str) -> Option<f64> {
    value(dict, key)?.downcast::<CFNumber>()?.to_f64()
}

/// Словарь окна, спрятанный в значении другого словаря.
fn dict(dict: &CFDictionary, key: &str) -> Option<CFDictionary> {
    value(dict, key)?.downcast::<CFDictionary>()
}

/// Видимые окна; `pid = 0` — все процессы сразу (окно меню рисует не наш процесс, его ищем по слою).
pub fn on_screen(pid: u32) -> Vec<Window> {
    listed(
        kCGWindowListOptionOnScreenOnly | kCGWindowListExcludeDesktopElements,
        pid,
    )
}

/// Все окна, включая не лежащие на экране и элементы стола: нужен различию «окно не создано» и
/// «создано, но отфильтровано предыдущим списком».
pub fn all(pid: u32) -> Vec<Window> {
    listed(kCGWindowListOptionAll, pid)
}

fn listed(option: core_graphics::window::CGWindowListOption, pid: u32) -> Vec<Window> {
    let Some(list) = copy_window_info(option, kCGNullWindowID) else {
        return Vec::new();
    };
    list.iter()
        .filter_map(|entry| {
            // SAFETY: элемент списка — висячий указатель на `CFDictionaryRef`; правило «Get»
            // закрывает его владение обёрткой.
            let obj = unsafe { CFType::wrap_under_get_rule(*entry) };
            let info = obj.downcast::<CFDictionary>()?;
            let owner = number(&info, "kCGWindowOwnerPID")? as u32;
            if pid != 0 && owner != pid {
                return None;
            }
            let rect = dict(&info, "kCGWindowBounds")?;
            Some(Window {
                id: number(&info, "kCGWindowNumber").unwrap_or_default() as u32,
                pid: owner,
                // Слой может отсутствовать в словаре; 0 тогда читается как «обычное окно», и это
                // единственное честное значение по умолчанию — выдумывать панель нельзя.
                layer: number(&info, "kCGWindowLayer").unwrap_or_default() as i64,
                name: value(&info, "kCGWindowName")
                    .and_then(|raw| raw.downcast::<CFString>())
                    .map(|name| name.to_string())
                    .unwrap_or_default(),
                bounds: Bounds {
                    x: number(&rect, "X")?,
                    y: number(&rect, "Y")?,
                    width: number(&rect, "Width")?,
                    height: number(&rect, "Height")?,
                },
            })
        })
        .collect()
}

/// Центр элемента строки состояния в координатах для удара мышью.
///
/// Берём самое маленькое окно процесса выше слоя 24: у слушателя их два — сам элемент панели и
/// (когда меню открыто) окно меню, и именно элемент нужен для первого клика. Нулевая высота не
/// годится — такой прямоугольник WindowServer отдаёт для неположенных окон.
pub fn status_item_point(pid: u32) -> Result<(f64, f64), String> {
    let mut best: Option<(f64, f64)> = None;
    let mut area = f64::MAX;
    for item in on_screen(pid) {
        if item.layer < 24 || item.bounds.height <= 0.0 {
            continue;
        }
        let size = item.bounds.width * item.bounds.height;
        if size < area {
            area = size;
            best = Some(item.bounds.center());
        }
    }
    best.ok_or_else(|| format!("pid {pid}: окно строки состояния не найдено в списке WindowServer"))
}

/// Строка-снимок для журнала и зонда: без неё «окно появилось» и «список пуст» выглядят одинаково.
pub fn describe(window: &Window) -> String {
    format!(
        "окно {} pid {} слой {} · «{}» · {:.0}×{:.0} @ ({:.0}; {:.0})",
        window.id,
        window.pid,
        window.layer,
        window.name,
        window.bounds.width,
        window.bounds.height,
        window.bounds.x,
        window.bounds.y,
    )
}
