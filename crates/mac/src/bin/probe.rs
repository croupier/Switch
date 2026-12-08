//! Диагностика macOS-слоя без конфига, трея и окна настроек.
//!
//! Нужен потому, что живая проверка перехвата на мини делается по SSH: правого Ctrl там не нажмёшь,
//! а «работает или нет» надо видеть числами. Программа печатает право «Расширенные возможности»,
//! затем сырые события тапа (код, клавиша, направление, синтетика) и сколько секунд они шли.
//!
//! Запуск: `switch-mac-probe [секунд]`, по умолчанию 10. Останов — по истечении времени либо по
//! `Control::Stop` от самого тапа.
//!
//! Отдельный режим `switch-mac-probe layout` — только раскладка: список источников, текущий,
//! состояние Caps Lock и один настоящий переход. Он нужен потому, что переключение проверяется без
//! клавиатуры и без разблокированного экрана (замер 2026-12-07), а перехват — нет.
//!
//! Режим `switch-mac-probe clipboard` — буфер обмена: что в нём лежит, и возвращаются ли картинка и
//! файлы после того, как мы переписали текст. Тоже headless-проверка: `NSPasteboard` доступен из
//! SSH-сессии даже при заблокированном экране (замер 2026-12-07), а Cmd+C — нет.
//!
//! Режим `switch-mac-probe focus` — передний план: чем гейд терминалов отличается от редактора и
//! сколько стоит вызов. Работает без разблокировки (замер 2026-12-07: передним висит `loginwindow`),
//! поэтому список запущенных приложений виден целиком, а вот смена переднего плана — нет.
//!
//! Режим `switch-mac-probe inject` — впрыск: коды левой и правой клавиши, видит ли
//! `CGEventSourceKeyState` нашу собственную синтетику, и сколько стоит аккорд. Клавиши выбраны так,
//! чтобы прогон по SSH ничего не скопировал и не вставил: одиночный правый Shift и `Cmd+Shift+F13`.
//!
//! Режим `switch-mac-probe shifts` — пара «левый Shift + правый Shift»: два кейдауна и два кейапа.
//! Нужен для шага 6.1. На Windows WebView2 терял кейап правой клавиши (след 2026-12-06 19:44), и по
//! строкам `key:` в журнале окна видно, повторяется ли то же в WKWebView или там приходят все четыре.
//!
//! Режим `switch-mac-probe letter` — контрольный прогон той же формы, но с буквой вместо второй
//! клавиши модификатора: он отделяет потерю кейапа от раннего финала по сверке группы.
//!
//! Режим `switch-mac-probe keys <комбинация>…` — впрыск любых комбинаций по именам конфига (Tab,
//! Space, Enter). Нужен, чтобы дойти до кнопки «Сохранить» без человека.
//!
//! Режим `switch-mac-probe windows [pid]` — окна глазами WindowServer: прямоугольники уже в
//! координатах CoreGraphics (`y` вниз от верхнего края). Нужен шагу 6.2 с двух сторон: по окну
//! элемента строки состояния прицелиться кликом (рамка `NSWindow` для этого непригодна — см.
//! [`switch_mac::window`]), и по окну со слоем строки меню проверить, что меню открылось.
//!
//! Режим `switch-mac-probe click <x> <y> [session] [combined] [moved] [state1] [nomark]
//! [keytest] [hold <мс>]` — клик мыши в точке экрана. Нужен для шага 6.2: иконка в строке
//! состояния проверяется только кликом по ней, а человека за мини нет. Точки — в системе
//! координат CoreGraphics (начало сверху слева), а не Cocoa (снизу слева); переводирует сама
//! программа трея и печатает готовое число в журнал. По умолчанию удар идёт на уровне HID из
//! состояния HID (`CGEventSourceStateID::HIDSystemState`) — как от настоящей мыши; `session`
//! понижает точку впрыска до Session (там стоит наш тап), `combined` меняет состояние источника
//! на то же, что у клавиатурного впрыска. Плюс печатается позиция курсора, прочитанная обратно:
//! без неё «клика не было» неотличимо от «курсор не наведён».
//!
//! Остальные флаги — A/B по каждому месту, где удар может потеряться: `keytest` впрыскивает перед
//! кликом LShift (если окно не видит и его, дело в правах этого бинарника, а не в мыши), `moved`
//! шлёт движение курсора перед нажатием (по нему WindowServer обновляет цель удара), `state1`
//! выставляет поле `MOUSE_EVENT_CLICK_STATE`, `nomark` убирает метку синтетики, `hold` растягивает
//! нажатие. Во время удержания зонд опрашивает `CGEventSourceButtonState`, и строка «состояние
//! кнопки…» отделяет «событие не вошло в поток» от «вошло, но направилось не туда».
//!
//! Проверяемое различие двух «глухих» состояний: невыданное право (тап не создаётся) и активный
//! безопасный ввод (тап создаётся, но обычных клавиш не видит). Первая строка отвечает на первый
//! вопрос, вторая — на второй.

use std::io::Write;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::Mutex;
use std::time::Duration;
use std::time::Instant;

use core_graphics::display::{
    CGDisplayIsActive, CGDisplayIsAsleep, CGDisplayIsInMirrorSet, CGDisplayPixelsHigh,
    CGDisplayPixelsWide, CGMainDisplayID,
};
use core_graphics::event::{CGEvent, CGEventTapLocation, CGEventType, CGMouseButton, EventField};
use core_graphics::event_source::{CGEventSource, CGEventSourceStateID};
use core_graphics::geometry::CGPoint;
use switch_core::clipboard::Clipboard;
use switch_core::hotkey::{KeyId, PhysicalKey, Side, Spec};
use switch_core::input::{Control, EventHandler, KeyEvent};
use switch_mac::{clipboard, focus, inject, keycode, layout, permissions, secure, tap, window};

unsafe extern "C" {
    /// Передвинуть системный курсор. Нужен клику: без наведения удар по строке состояния не
    /// отличается от удара в пустоту, потому что AppKit трекает кнопку под курсором.
    fn CGWarpMouseCursorPosition(where_: CGPoint) -> i32;
    /// Считанное системой состояние кнопки мыши. Нужен той же паре, что и чтение позиции курсора:
    /// «удар вошёл в систему» и «удар дошёл до окна» — разные факты, и первый виден только так.
    fn CGEventSourceButtonState(state: CGEventSourceStateID, button: CGMouseButton) -> bool;
}

fn main() {
    let first = std::env::args().nth(1);
    if first.as_deref() == Some("layout") {
        return probe_layout();
    }
    if first.as_deref() == Some("clipboard") {
        return probe_clipboard();
    }
    if first.as_deref() == Some("focus") {
        return probe_focus();
    }
    if first.as_deref() == Some("inject") {
        return probe_inject();
    }
    if first.as_deref() == Some("shifts") {
        return probe_shifts();
    }
    if first.as_deref() == Some("letter") {
        return probe_shift_letter();
    }
    if first.as_deref() == Some("keys") {
        return probe_keys(&std::env::args().skip(2).collect::<Vec<_>>());
    }
    if first.as_deref() == Some("click") {
        return probe_click(&std::env::args().skip(2).collect::<Vec<_>>());
    }
    if first.as_deref() == Some("windows") {
        return probe_windows(&std::env::args().skip(2).collect::<Vec<_>>());
    }
    let seconds = first.and_then(|arg| arg.parse::<u64>().ok()).unwrap_or(10);

    println!(
        "право «Расширенные возможности»: {}",
        permissions::trusted()
    );
    println!("{}", secure::journal_line());
    if !permissions::trusted() {
        println!(
            "запрашиваю право — добавьте программу в Настройки → Конфиденциальность и защита → \
             Расширенные возможности и запустите снова"
        );
        permissions::request();
        return;
    }

    // Считаем события, а не только печатаем: по числу видно, дожил ли тап до конца отведённого
    // времени (система умеет снимать его молча).
    let counter = Arc::new(Mutex::new(0u64));
    let printed = Arc::clone(&counter);
    let handler: EventHandler = Arc::new(Mutex::new(move |ev: KeyEvent| -> Control {
        let mut guard = printed.lock().expect("счётчик отравлен");
        *guard += 1;
        println!(
            "{} ms  {:>7}  {}  код {}  {}",
            ev.at_ms,
            if ev.down { "down" } else { "up" },
            ev.key.display(),
            keycode::encode(ev.key).map_or_else(|| "?".to_string(), |code| code.to_string()),
            if ev.injected {
                "синтетика"
            } else {
                ""
            },
        );
        Control::Pass
    }));

    let stopper = {
        let counter = Arc::clone(&counter);
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(seconds * 500));
            // Впрыск собственной клавиши: тап обязан пометить её как синтетику (метка в
            // пользовательском поле события). Без этой проверки перекодировка выглядела бы живой, а
            // на деле реагировала бы на собственные Ctrl+C и зациклилась.
            let shift = [PhysicalKey::new(KeyId::Shift, Side::Left)];
            let letter = [PhysicalKey::new(KeyId::Char('A'), Side::Any)];
            let injected = inject::send_keys(&shift, true)
                .and_then(|_| inject::send_keys(&shift, false))
                .and_then(|_| inject::send_keys(&letter, true))
                .and_then(|_| inject::send_keys(&letter, false));
            match injected {
                Ok(()) => println!(
                    "впрыснул LShift и A: дойти обязаны оба; если виден только LShift — тап глушит \
                     безопасный ввод (см. строку secure выше)"
                ),
                Err(err) => println!("впрыск не удался: {err}"),
            }
            std::thread::sleep(Duration::from_millis(seconds * 500));
            println!("проба окончена: {} событий за {seconds} с", count(&counter));
            tap::quit();
        })
    };

    if let Err(err) = tap::listen(handler) {
        println!("тап не работает: {err}");
        return;
    }
    stopper.join().expect("нить остановки не вернулась");
    println!("всего событий: {}", count(&counter));
}

/// Раскладка: что система показывает, и что делает настоящий переход.
///
/// Порядок вывода выбран так, чтобы живой прогон читался сверху вниз: список → переключение →
/// состояние после. Второй вызов `switch_layout` возвращает обратно, поэтому режим не оставляет
/// мини в другом языке.
fn probe_layout() {
    println!("текущий источник: {:?}", layout::current_id());
    for source in layout::keyboard_sources() {
        println!(
            "  {} {}",
            if source.current { "*" } else { " " },
            source.label(),
        );
    }
    println!("переключение: {}", layout::switch_layout());
    println!("после: {:?}", layout::current_id());
    println!("caps lock: {:?}", layout::caps_state());
    println!("включение регистра: {}", layout::latch_caps());
    println!("caps lock после: {:?}", layout::caps_state());
    println!("обратно: {}", layout::switch_layout());
}

/// Буфер обмена: что лежит, что остаётся после нашей замены текста и как быстро видна чужая запись.
///
/// Порядок вывода — порядок конвейера: взгляд → снимок → замена → возврат → сверка байтов. Так по
/// журналу видно, на каком шаге macOS-слой отстаёт от Windows.
fn probe_clipboard() {
    let mut cb = clipboard::MacClipboard::new();
    println!("{}", clipboard_state(&mut cb, "было"));

    let picture = png();
    let url = b"file:///etc/hosts".to_vec();
    if let Err(err) = cb.set_types(&[
        ("public.utf8-plain-text", "слово".as_bytes()),
        ("public.png", &picture),
        ("public.file-url", &url),
    ]) {
        println!("положить текст, PNG и файл не удалось: {err}");
        return;
    }
    println!(
        "{}",
        clipboard_state(&mut cb, "положили текст + PNG + файл")
    );

    let backup = match cb.snapshot() {
        Ok(backup) => backup,
        Err(err) => {
            println!("снимок не удался: {err}");
            return;
        }
    };
    println!(
        "снимок: тип {}, снято {} ({}), потеряно {} ({:?}), из них содержимое {:?}",
        backup.kind.label(),
        backup.captured.len(),
        backup.captured.join(", "),
        backup.lost.len(),
        backup.lost,
        backup.lost_content,
    );

    if let Err(err) = cb.set_text("ПЕРЕКОДИРОВАНО") {
        println!("замена текста не удалась: {err}");
        return;
    }
    println!("{}", clipboard_state(&mut cb, "после нашей замены текста"));
    match cb.restore() {
        Ok(()) => println!("возврат: принят"),
        Err(err) => println!("возврат: {err}"),
    }
    println!("{}", clipboard_state(&mut cb, "после возврата"));
    println!(
        "байты картинки совпали: {}, файла: {}",
        cb.read_named("public.png").as_deref() == Some(picture.as_slice()),
        cb.read_named("public.file-url").as_deref() == Some(url.as_slice()),
    );

    // Ответ другого процесса: `wait_change` обязан поймать запись, не доходя до конца окна опроса.
    let before = match cb.peek() {
        Ok(peek) => peek.text,
        Err(err) => {
            println!("взгляд перед чужой записью не удался: {err}");
            return;
        }
    };
    let mut child = Command::new("/usr/bin/pbcopy")
        .stdin(Stdio::piped())
        .spawn();
    match &mut child {
        Ok(process) => {
            if let Some(mut stdin) = process.stdin.take() {
                // Только ASCII: `pbcopy` кодирует вход по локали, и кириллица приходит другими
                // байтами (замер 2026-12-07: UTF-8 превратился в `–≤—В–Њ—А–Њ–є`).
                let _ = stdin.write_all(b"foreign write\n");
            }
            let _ = process.wait();
        }
        Err(err) => println!("pbcopy не запустился: {err}"),
    }
    // Часами отсчитываем от выхода писавшего процесса: столько и ждёт наш опрос в конвейере.
    let started = Instant::now();
    let seen = cb.wait_change(&before).expect("опрос не падает");
    println!(
        "чужая запись: wait_change вернул {} через {} мс — {}",
        if seen.is_some() {
            "некоторое содержимое"
        } else {
            "ничего"
        },
        started.elapsed().as_millis(),
        seen.map(|peek| peek.text.unwrap_or_default())
            .unwrap_or_default(),
    );
}

/// Одна строка (плюс список типов) про текущее состояние буфера.
fn clipboard_state(cb: &mut clipboard::MacClipboard, tag: &str) -> String {
    let Ok(peek) = cb.peek() else {
        return format!("{tag}: буфер не читается");
    };
    let text = peek.text.unwrap_or_default();
    let mut line = format!(
        "{tag}: тип {}, текст «{}», прочих типов {}",
        peek.kind.label(),
        shorten(&text, 30),
        peek.extra.len(),
    );
    for name in &peek.extra {
        let size = cb.read_named(name).map_or_else(
            || "данных нет".to_string(),
            |bytes| format!("{} байт", bytes.len()),
        );
        line.push_str(&format!("\n  {name}: {size}"));
    }
    line
}

/// Передний план: что видит гейд, чем он отличается терминал от редактора, и сколько стоит вызов.
///
/// Список запущенных приложений печатается со значением `blocked_reason`: по нему видно, какие
/// стоп-листы реально срабатывают на этой машине, а какие записаны «на будущее» и не проверены.
/// Список окон и точка удара по элементу строки состояния.
///
/// Фильтр по `pid` оставляем самому списку, а не `grep`: у своего процесса WindowServer отдаёт
/// прямоугольники без права «Запись экрана», и это единственное, что можно прочитать из-под SSH.
fn probe_windows(args: &[String]) {
    let pid = args
        .first()
        .and_then(|arg| arg.parse::<u32>().ok())
        .unwrap_or_default();
    // Состояние экрана печатается рядом с точкой прицела: пока дисплея нет (голый мини без
    // HDMI-заглушки) или он спит, строка меню не раскладывается, и «окно не найдено» означает
    // именно это, а не сломанный трей.
    let main = unsafe { CGMainDisplayID() };
    println!(
        "главный экран {}: широкий {}×высокий {} · активен {} · спит {} · зеркало {}",
        main,
        unsafe { CGDisplayPixelsWide(main) },
        unsafe { CGDisplayPixelsHigh(main) },
        unsafe { CGDisplayIsActive(main) },
        unsafe { CGDisplayIsAsleep(main) },
        unsafe { CGDisplayIsInMirrorSet(main) },
    );
    let windows = if args.iter().any(|arg| arg == "all") {
        window::all(pid)
    } else {
        window::on_screen(pid)
    };
    println!(
        "окон в списке: {} ({})",
        windows.len(),
        if pid == 0 {
            "все процессы".to_string()
        } else {
            format!("pid {pid}")
        }
    );
    for item in &windows {
        println!("{}", window::describe(item));
    }
    // Прицел по верхней строке экрана: элементы панели и сама строка меню живут слоем выше нуля.
    let strip: Vec<_> = windows.iter().filter(|item| item.layer >= 24).collect();
    let area = |item: &&window::Window| item.bounds.width * item.bounds.height;
    match strip
        .iter()
        .filter(|item| item.bounds.height > 0.0)
        .min_by(|a, b| area(a).partial_cmp(&area(b)).expect("размеры сравнимы"))
    {
        Some(item) => {
            let (x, y) = item.bounds.center();
            println!("клик по строке состояния: click {x:.0} {y:.0} moved");
        }
        None => println!("клик по строке состояния: окно панели с ненулевой высотой не найдено"),
    }
}

fn probe_focus() {
    match focus::current() {
        Some(front) => println!(
            "передний план: pid={} процесс={} бандл={} имя={} → {}",
            front.pid,
            front.process,
            front.bundle.as_deref().unwrap_or("(нет)"),
            front.title,
            focus::blocked_reason(&front).unwrap_or_else(|| "перекодировать можно".into())
        ),
        None => println!("передний план: система не назвала приложение"),
    }

    // Цена вызова тем же кодом, которым пользуется поток перехвата. C-зонд дал 0.1 мс на 200
    // вызовов; повторяем, чтобы цифра относилась к сборке, а не к зонду.
    let first = focus::current();
    let start = Instant::now();
    let mut same = 0u32;
    for _ in 0..200 {
        if focus::current() == first {
            same += 1;
        }
    }
    println!(
        "200 вызовов frontmostApplication: {} мс, совпало с первым: {same}",
        start.elapsed().as_secs_f64() * 1000.0
    );

    println!("запущенные приложения:");
    for app in focus::running() {
        match focus::blocked_reason(&app) {
            Some(reason) => println!(
                "   пропуск: pid={} процесс={} бандл={} имя={} ({reason})",
                app.pid,
                app.process,
                app.bundle.as_deref().unwrap_or("(нет)"),
                app.title
            ),
            None => println!(
                "   обычный:   pid={} процесс={} бандл={}",
                app.pid,
                app.process,
                app.bundle.as_deref().unwrap_or("(нет)")
            ),
        }
    }
}

/// Пара «два Shift»: ровно тот набор, на котором WebView2 потерял кейап правой клавиши.
///
/// Живой след Windows (2026-12-06 19:44) дал `keydown ShiftRight` с `repeat=да` и ни одного
/// `keyup ShiftRight`, поэтому страница сверяется с `getModifierState` по всей группе. Для WKWebView
/// вопрос открытый: модификаторы она приносит иначе, и проверять это надо одним и тем же набором
/// событий. Окно настройки пишет каждый приход в `switch-ui.log` командой `key_trace` — по числу
/// строк и видно, дошёл ли кейап правой клавиши.
///
/// Порядок — как у человека: левая вниз, правая вниз, правая вверх, левая вверх. Одиночные Shift
/// выбраны нарочно: они не входят ни в системное сочетание, ни в чужую горячую клавишу.
fn probe_shifts() {
    let left = [PhysicalKey::new(KeyId::Shift, Side::Left)];
    let right = [PhysicalKey::new(KeyId::Shift, Side::Right)];
    run_plan(
        "два Shift",
        &[
            ("keydown LShift", &left, true, 0u64),
            ("keydown RShift", &right, true, 40),
            ("keyup   RShift", &right, false, 120),
            ("keyup   LShift", &left, false, 40),
        ],
    );
}

/// Контрольный прогон: «левый Shift + буква A». Нужен, чтобы различить две причины молчания
/// страницы после третьего события: WKWebView потерял последний кейап, либо набор закрылся раньше
/// по сверке группы (на синтетике `getModifierState` не показывает удержанный Shift, и страница
/// снимает со счёта всю группу). У буквы группы нет — если приходят все четыре строки, кейапы
/// WKWebView отдаёт, а ранний финал в `shifts` объясняется эвристикой, а не потерей события.
fn probe_shift_letter() {
    let left = [PhysicalKey::new(KeyId::Shift, Side::Left)];
    let letter = [PhysicalKey::new(KeyId::Char('A'), Side::Any)];
    run_plan(
        "LShift + A",
        &[
            ("keydown LShift", &left, true, 0u64),
            ("keydown A", &letter, true, 40),
            ("keyup   A", &letter, false, 120),
            ("keyup   LShift", &left, false, 40),
        ],
    );
}

/// Впрыск по именам из конфига: `switch-mac-probe keys Tab Tab Space`.
///
/// Нужен, чтобы проверить весь путь окна без человека: набранную комбинацию ещё надо отправить в
/// Rust, а «Сохранить» — кнопка, до которой на macOS можно дойти с клавиатуры. Каждый аргумент —
/// одна комбинация (клавиши внутри неё нажимаются вместе), между комбинациями пауза 60 мс. Имена
/// разбирает наш же `Spec::parse`, поэтому список не может разъехаться с таблицей кодов.
fn probe_keys(names: &[String]) {
    println!(
        "право «Расширенные возможности»: {}",
        permissions::trusted()
    );
    println!("{}", secure::journal_line());
    if names.is_empty() {
        println!("пусто: передайте комбинации словами, например `keys Tab Tab Space`");
        return;
    }
    let start = Instant::now();
    for raw in names {
        let spec = match Spec::parse(raw) {
            Ok(spec) => spec,
            Err(err) => {
                println!("{raw}: НЕ комбинация — {err}");
                continue;
            }
        };
        let keys: Vec<PhysicalKey> = spec
            .tokens
            .iter()
            .map(|token| PhysicalKey::new(token.id, token.side))
            .collect();
        let call = Instant::now();
        let note = match inject::send_keys(&keys, true).and_then(|_| {
            std::thread::sleep(Duration::from_millis(30));
            inject::send_keys(&keys, false)
        }) {
            Ok(()) => "ок".to_string(),
            Err(err) => format!("ОТКАЗ — {err}"),
        };
        println!(
            "{raw}: {note} ({} мс, +{} мс от старта)",
            call.elapsed().as_millis(),
            start.elapsed().as_millis()
        );
        std::thread::sleep(Duration::from_millis(60));
    }
}

/// Клик мыши в точке экрана — режим `click` (см. шапку модуля).
///
/// Порядок «переместить курсор, down, пауза, up» повторяет то, что делает рука: кнопка строки
/// состояния обрабатывает наведение, и без `CGWarpMouseCursorPosition` удар мог бы уйти окну под
/// курсором, а не иконке. Уровень по умолчанию — HID, то есть событие входит в систему там же,
/// где настоящий ввод; `session` нужен, чтобы видеть разницу (тап слушателя стоит на Session).
fn probe_click(args: &[String]) {
    println!(
        "право «Расширенные возможности»: {}",
        permissions::trusted()
    );
    let (Some(raw_x), Some(raw_y)) = (args.first(), args.get(1)) else {
        println!("click: нужны две координаты, например `click 1400 12`");
        return;
    };
    let Ok(x) = raw_x.parse::<f64>() else {
        println!("click: {raw_x} — не число");
        return;
    };
    let Ok(y) = raw_y.parse::<f64>() else {
        println!("click: {raw_y} — не число");
        return;
    };
    let at = CGPoint::new(x, y);
    let hid = !args.contains(&"session".to_string());
    let post = if hid {
        CGEventTapLocation::HID
    } else {
        CGEventTapLocation::Session
    };
    let state = if args.contains(&"combined".to_string()) {
        CGEventSourceStateID::CombinedSessionState
    } else {
        CGEventSourceStateID::HIDSystemState
    };
    let Ok(source) = CGEventSource::new(state) else {
        println!("click: источник событий не создать");
        return;
    };
    // SAFETY: функция берёт структуру по значению и указателей не сохраняет.
    let warped = unsafe { CGWarpMouseCursorPosition(at) };
    // Позиция курсора читается из «пустого» события: это то, что видит WindowServer, а не то, что
    // мы попросили. Разница между «наведение не сработало» и «удар не дошёл» видна только так.
    let cursor = CGEvent::new(source.clone())
        .map(|event| event.location())
        .unwrap_or_else(|_| CGPoint::new(-1.0, -1.0));
    println!(
        "наведение: код {warped}, курсор теперь ({:.0}, {:.0}), цель ({:.0}, {:.0}), пост {}",
        cursor.x,
        cursor.y,
        at.x,
        at.y,
        if hid { "HID" } else { "Session" }
    );
    // Режимы A/B: у окна есть три независимых места, где удар может потеряться, и каждое
    // проверяется отдельно — права этого бинарника на впрыск (`keytest`), движение курсора перед
    // ударом (`moved`), состояние клика (`state1`) и метка синтетики (`nomark`).
    let moved = args.contains(&"moved".to_string());
    let click_state = args.contains(&"state1".to_string());
    let mark = !args.contains(&"nomark".to_string());
    println!(
        "click: режимы {}{}{}{}",
        if moved { "moved " } else { "" },
        if click_state { "state1 " } else { "" },
        if mark { "mark " } else { "nomark " },
        if args.contains(&"keytest".to_string()) {
            "keytest"
        } else {
            "-"
        }
    );
    if args.contains(&"keytest".to_string()) {
        let shift = [PhysicalKey::new(KeyId::Shift, Side::Left)];
        let keys = inject::send_keys(&shift, true).and_then(|_| inject::send_keys(&shift, false));
        let note = match keys {
            Ok(()) => {
                "LShift вниз/вверх отправлен — смотри flagsChanged в журнале окна".to_string()
            }
            Err(err) => format!("ОТКАЗ — {err}"),
        };
        println!("клавиши этого бинарника доходят: {note}");
        std::thread::sleep(Duration::from_millis(150));
    }
    let start = Instant::now();
    let post_event = |kind: CGEventType, hold_after: u64| {
        let Ok(event) = CGEvent::new_mouse_event(source.clone(), kind, at, CGMouseButton::Left)
        else {
            println!("click {kind:?}: событие не создать (код источника {warped})");
            return false;
        };
        if click_state {
            event.set_integer_value_field(EventField::MOUSE_EVENT_CLICK_STATE, 1);
        }
        if mark {
            event.set_integer_value_field(EventField::EVENT_SOURCE_USER_DATA, inject::MARK);
        }
        event.post(post);
        println!(
            "click {kind:?}: ок ({}, +{} мс от старта)",
            if warped == 0 {
                "курсор наведён"
            } else {
                "наведение не удалось"
            },
            start.elapsed().as_millis()
        );
        std::thread::sleep(Duration::from_millis(hold_after));
        true
    };

    if moved && post_event(CGEventType::MouseMoved, 20) {
        println!("наведение событием: отправлено");
    }
    let hold = args
        .iter()
        .position(|arg| arg == "hold")
        .and_then(|at| args.get(at + 1))
        .and_then(|raw| raw.parse::<u64>().ok())
        .unwrap_or(40);
    if !post_event(CGEventType::LeftMouseDown, 0) {
        return;
    }
    // Пока кнопка «нажата», спрашиваем систему, видит ли она её нажатой. Опрос намеренно идёт в
    // том же процессе: если состояние нажато, а окно молчит — вопрос к маршрутизации удара; если
    // нет — событие не вошло в поток, и окно тут ни при чём.
    let samples = (hold / 20).max(1);
    let mut seen = 0u32;
    for _ in 0..samples {
        std::thread::sleep(Duration::from_millis(20));
        // SAFETY: функция читает состояние источника, указателей не сохраняет.
        let down = unsafe {
            CGEventSourceButtonState(CGEventSourceStateID::HIDSystemState, CGMouseButton::Left)
                || CGEventSourceButtonState(
                    CGEventSourceStateID::CombinedSessionState,
                    CGMouseButton::Left,
                )
        };
        seen += u32::from(down);
    }
    println!("состояние кнопки за удержание {hold} мс: нажато в {seen} из {samples} опросов");
    post_event(CGEventType::LeftMouseUp, 0);
}

/// Отправить набор клавиш с выдержками и напечатать цену каждого шага.
fn run_plan(name: &str, plan: &[(&str, &[PhysicalKey], bool, u64)]) {
    println!(
        "право «Расширенные возможности»: {}",
        permissions::trusted()
    );
    println!("{}", secure::journal_line());
    println!("прогон «{name}»");

    let start = Instant::now();
    for (label, keys, down, pause) in plan {
        std::thread::sleep(Duration::from_millis(*pause));
        let call = Instant::now();
        let note = match inject::send_keys(keys, *down) {
            Ok(()) => "ок".to_string(),
            Err(err) => format!("ОТКАЗ — {err}"),
        };
        println!(
            "{label}: {note} ({} мс, выдержка перед этим {pause} мс)",
            call.elapsed().as_millis()
        );
    }
    println!(
        "набор отправлен за {} мс; сверяйте строки `key:` в switch-ui.log",
        start.elapsed().as_millis()
    );
}

/// Впрыск: различаются ли стороны клавиши в кодах, видит ли `CGEventSourceKeyState` нашу
/// синтетику, и сколько стоит целый аккорд.
///
/// Вопрос практический: `wait_for_release` и `force_release` читают ровно то состояние, которым мы
/// сами помечаем нажатые клавиши. Если собственный key-down остаётся «нажатым», ожидание отпускания
/// будет ждать нас самих, а `force_release` начнёт гасить то, что уже погасили.
fn probe_inject() {
    println!(
        "право «Расширенные возможности»: {}",
        permissions::trusted()
    );
    println!("{}", secure::journal_line());

    println!("коды по стороне клавиши:");
    for (label, pair) in [
        (
            "ctrl",
            [
                PhysicalKey::new(KeyId::Ctrl, Side::Left),
                PhysicalKey::new(KeyId::Ctrl, Side::Right),
            ],
        ),
        (
            "shift",
            [
                PhysicalKey::new(KeyId::Shift, Side::Left),
                PhysicalKey::new(KeyId::Shift, Side::Right),
            ],
        ),
        (
            "cmd",
            [
                PhysicalKey::new(KeyId::Win, Side::Left),
                PhysicalKey::new(KeyId::Win, Side::Right),
            ],
        ),
    ] {
        println!(
            "   {label}: {} → код {}, {} → код {}",
            pair[0].display(),
            keycode::encode(pair[0]).map_or_else(|| "?".into(), |c| c.to_string()),
            pair[1].display(),
            keycode::encode(pair[1]).map_or_else(|| "?".into(), |c| c.to_string()),
        );
    }

    // Состояние проверяем на одиночном правом Shift: он ни в какое системное сочетание не входит,
    // и прогон не может ничего скопировать или вставить в фокусном окне.
    let shift = [PhysicalKey::new(KeyId::Shift, Side::Right)];
    let names = |keys: &[PhysicalKey]| -> String {
        if keys.is_empty() {
            "нет".into()
        } else {
            keys.iter()
                .map(|k| k.display())
                .collect::<Vec<_>>()
                .join(",")
        }
    };

    println!(
        "до впрыска нажатыми считаются: {}",
        names(&inject::held_keys(&shift))
    );
    let start = Instant::now();
    inject::send_keys(&shift, true).expect("key-down не отправлен");
    println!(
        "key-down правого Shift: {} мс",
        start.elapsed().as_secs_f64() * 1000.0
    );
    for pause_ms in [0u64, 10, 100] {
        if pause_ms > 0 {
            std::thread::sleep(Duration::from_millis(pause_ms));
        }
        println!(
            "   через {pause_ms} мс после key-down нажатыми считаются: {}",
            names(&inject::held_keys(&shift))
        );
    }

    let start = Instant::now();
    inject::send_keys(&shift, false).expect("key-up не отправлен");
    println!(
        "key-up правого Shift: {} мс",
        start.elapsed().as_secs_f64() * 1000.0
    );
    for pause_ms in [0u64, 10, 100, 500] {
        if pause_ms > 0 {
            std::thread::sleep(Duration::from_millis(pause_ms));
        }
        println!(
            "   через {pause_ms} мс после key-up нажатыми считаются: {}",
            names(&inject::held_keys(&shift))
        );
    }

    let start = Instant::now();
    let still = inject::wait_for_release(&shift, Duration::from_millis(250));
    println!(
        "wait_for_release(250 мс) по отпущенной клавише: {} мс, нажатыми остались: {}",
        start.elapsed().as_secs_f64() * 1000.0,
        names(&still)
    );
    match inject::force_release(&shift) {
        Ok(released) => println!("force_release отпустил: {}", names_len(&released)),
        Err(err) => println!("force_release ошибка: {err:?}"),
    }

    // Цена настоящего аккорда: `Cmd+Shift+F13` — та же длина, что у `Cmd+C`, но без системного
    // смысла, поэтому замер не трогает буфер и не вставляет символ в фокусное поле.
    let chord = [
        PhysicalKey::new(KeyId::Win, Side::Left),
        PhysicalKey::new(KeyId::Shift, Side::Right),
        PhysicalKey::new(KeyId::Function(13), Side::Any),
    ];
    let codes = chord
        .iter()
        .map(|k| keycode::encode(*k).map_or_else(|| "?".into(), |c| c.to_string()))
        .collect::<Vec<_>>()
        .join("+");
    let start = Instant::now();
    inject::send_keys(&chord, true).expect("аккорд не отправлен");
    let down_ms = start.elapsed().as_secs_f64() * 1000.0;
    std::thread::sleep(Duration::from_millis(40));
    let start = Instant::now();
    inject::send_keys(&chord, false).expect("аккорд не отпущен");
    println!(
        "аккорд {codes} (коды): key-down {down_ms} мс, key-up {} мс, пауза между ними 40 мс",
        start.elapsed().as_secs_f64() * 1000.0
    );
}

/// Список имён, которые уже готовы к печати (`force_release` отдаёт строки, а не клавиши).
fn names_len(names: &[String]) -> String {
    if names.is_empty() {
        "нет".into()
    } else {
        names.join(",")
    }
}

/// Минимальный валидный PNG 1x1 — тот же вектор, что в тестах модуля.
fn png() -> Vec<u8> {
    vec![
        0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1f,
        0x15, 0xc4, 0x89, 0x00, 0x00, 0x00, 0x0a, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0x00,
        0x01, 0x00, 0x00, 0x05, 0x00, 0x01, 0x0d, 0x0a, 0x2d, 0xb4, 0x00, 0x00, 0x00, 0x00, 0x49,
        0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
    ]
}

fn shorten(text: &str, limit: usize) -> String {
    let count = text.chars().count();
    if count <= limit {
        return text.to_string();
    }
    let head: String = text.chars().take(limit).collect();
    format!("{head}… ({count})")
}

fn count(counter: &Arc<Mutex<u64>>) -> u64 {
    *counter.lock().expect("счётчик отравлен")
}
