//! Что сейчас на переднем плане и почему терминал нужно пропустить.
//!
//! Гейт Этапа 5, пункт 3. Конвейер перекодировки шлёт `Cmd+C` и `Cmd+V`; в терминальном
//! приложении вставка кладёт текст в командную строку, и следующий `Enter` запускает её как
//! команду. Поэтому, если фокус у терминала, ведём себя так, будто нас не было: клавиши не прячем
//! и действие не запускаем — как на Windows, где причина другая (там `Ctrl+C` убивает процесс).
//!
//! На Windows решение опиралось на класс окна (`crates/win/src/focus.rs`); у окна на macOS
//! доступного класса нет, зато есть приложение. Его даёт `NSWorkspace.frontmostApplication`:
//! идентификатор бандла, путь к исполняемому файлу и локализованное имя. Замер 2026-12-07 на мини
//! из SSH при заблокированном экране (`.sandbox/focus-probe.m` и прогон `switch-mac-probe focus`):
//! вызов отвечает и без GUI — «передний план: pid=183 процесс=loginwindow
//! бандл=com.apple.loginwindow имя=loginwindow», а 200 вызовов подряд в debug-сборке стоят 9.4 мс,
//! то есть один — 0.047 мс; кэшировать его в потоке перехвата не нужно.
//!
//! Локализованное имя для стоп-листа не годится: у Терминала оно на этой машине «Терминал»
//! (замер `.sandbox/focus-fields.m`), и на другом языке стало бы другим. Сравниваем по идентификатору
//! бандла, а имя исполняемого файла оставляем запасным путём — для запускаемых без бандла.

use objc2_app_kit::{NSRunningApplication, NSWorkspace};

/// Приложение на переднем плане.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Focus {
    pub pid: i32,
    /// Имя исполняемого файла без пути и в нижнем регистре: `terminal`, `phpstorm`.
    pub process: String,
    /// `CFBundleIdentifier` целиком, если он есть: `com.apple.Terminal`.
    pub bundle: Option<String>,
    /// Имя, которое человек видит в доке и в переключателе окон (локализованное).
    pub title: String,
}

/// Идентификаторы бандлов терминальных приложений.
///
/// `com.apple.Terminal` снят с запущенного приложения этой машины 2026-12-07
/// (`.sandbox/focus-fields.m`: pid 523, `/System/Applications/Utilities/Terminal.app/Contents/
/// MacOS/Terminal`, имя «Терминал»). `com.termius.mac` — из `Info.plist` установленного здесь же
/// Termius.app (`defaults read /Applications/Termius.app/Contents/Info CFBundleIdentifier`);
/// запущенным он не был, поэтому в прогоне `focus` его строки нет. Остальные взяты из проектов
/// приложений, которых на мини нет, — проверить их здесь нельзя, и живая сверка остаётся.
pub const TERMINAL_BUNDLES: &[&str] = &[
    "com.apple.Terminal",
    "com.github.wez.wezterm",
    "com.googlecode.iterm2",
    "com.mitchellh.ghostty",
    "com.termius.mac",
    "dev.warp.Warp-Stable",
    "io.alacritty",
    "net.kovidgoyal.kitty",
];

/// Имена исполняемых файлов — запасной путь для процессов без идентификатора бандла.
/// В нижнем регистре, без `.app` и без пути.
pub const TERMINAL_PROCESSES: &[&str] = &[
    "alacritty",
    "ghostty",
    "iterm2",
    "kitty",
    "screen",
    "terminal",
    "tmux",
    "wezterm",
    "wezterm-gui",
];

/// Почему это приложение нельзя трогать перекодировкой, если нельзя. `None` — обычное приложение
/// с полем ввода.
///
/// Имя исполняемого файла смотрим только когда идентификатора бандла нет: у приложения из `.app`
/// бандл есть всегда, и иначе один процесс с именем `screen` (или редактор, названный `kitty`)
/// блокировался бы вместо разбора того, что перед нами на самом деле. Без бандла остаются сборки
/// из исходников и запуск из терминала — там имя и есть всё, что видно.
pub fn blocked_reason(focus: &Focus) -> Option<String> {
    if let Some(bundle) = focus
        .bundle
        .as_deref()
        .and_then(|id| TERMINAL_BUNDLES.iter().find(|b| b.eq_ignore_ascii_case(id)))
    {
        return Some(format!("бандл {bundle}"));
    }
    if focus.bundle.is_none() {
        if let Some(name) = TERMINAL_PROCESSES
            .iter()
            .find(|p| p.eq_ignore_ascii_case(&focus.process))
        {
            return Some(format!("процесс {name}"));
        }
    }
    None
}

/// Приложение на переднем плане. `None`, если система сейчас ничего не считает активным —
/// перекодировать в этом случае нечего в том же смысле, в каком нечего перекодировать без окна.
pub fn current() -> Option<Focus> {
    let workspace = NSWorkspace::sharedWorkspace();
    let app = workspace.frontmostApplication()?;
    Some(describe(&app))
}

/// Как описано запущенное приложение. Вынесено из [`current`], чтобы прогон мог показать любое
/// приложение, а не только переднее: при заблокированном экране передним всегда сидит `loginwindow`.
///
/// `processIdentifier` по заголовку Apple возвращает `-1`, у которого pid нет (приложения,
/// запущенные не через LaunchServices); мы его так и оставляем — `-1` в журнале честнее, чем ноль,
/// который выглядит как реальный процесс.
pub fn describe(app: &NSRunningApplication) -> Focus {
    Focus {
        pid: app.processIdentifier(),
        process: executable_name(app).unwrap_or_default(),
        bundle: app
            .bundleIdentifier()
            .map(|id| id.to_string())
            .filter(|id| !id.is_empty()),
        title: app
            .localizedName()
            .map(|name| name.to_string())
            .unwrap_or_default(),
    }
}

/// Все запущенные приложения — нужен прогону, чтобы сравнить поля со снятыми значениями.
///
/// По заголовку Apple `runningApplications` можно читать из фонового потока (он отдаёт значение
/// атомарно), и порядок вызовов устойчив. Это документация Apple, а не наш замер: наш замер
/// непустого ответа — тест `reads_from_a_worker_thread`.
pub fn running() -> Vec<Focus> {
    let workspace = NSWorkspace::sharedWorkspace();
    workspace
        .runningApplications()
        .iter()
        .map(|app| describe(&app))
        .collect()
}

/// Имя исполняемого файла: последний компонент `executableURL`, в нижнем регистре.
fn executable_name(app: &NSRunningApplication) -> Option<String> {
    let path = app.executableURL()?.path()?.to_string();
    path.rsplit(['/', '\\']).next().map(|last| last.to_lowercase())
}

#[cfg(test)]
mod tests {
    use super::{Focus, TERMINAL_BUNDLES, TERMINAL_PROCESSES, blocked_reason};

    fn focus(process: &str, bundle: Option<&str>) -> Focus {
        Focus {
            pid: 1,
            process: process.into(),
            bundle: bundle.map(str::to_string),
            title: String::new(),
        }
    }

    #[test]
    fn terminal_bundles_are_blocked() {
        // Первый — снят с этой машины, остальные из списка выше.
        assert_eq!(
            blocked_reason(&focus("terminal", Some("com.apple.Terminal"))),
            Some("бандл com.apple.Terminal".into())
        );
        for bundle in TERMINAL_BUNDLES {
            assert!(
                blocked_reason(&focus("что-то", Some(bundle))).is_some(),
                "{bundle} должно быть в стоп-листе"
            );
        }
    }

    #[test]
    fn process_names_block_only_without_a_bundle() {
        assert_eq!(
            blocked_reason(&focus("tmux", None)),
            Some("процесс tmux".into()),
            "запущенный без бандла процесс ловим по имени"
        );
        assert_eq!(
            blocked_reason(&focus("Iterm2", Some("com.example.editor"))),
            None,
            "идентификатор бандла важнее совпадения по имени: редактор с таким именем существует"
        );
    }

    #[test]
    fn ordinary_editors_are_allowed() {
        // Снятые с мини идентификаторы: PhpStorm (`com.jetbrains.PhpStorm`, исполняемый `phpstorm`)
        // и сам Qoder. Пропустить в них перекодировку — значит сломать основной сценарий.
        for (process, bundle) in [
            ("phpstorm", Some("com.jetbrains.PhpStorm")),
            ("qoder", Some("com.qoder.app")),
            ("finder", Some("com.apple.finder")),
            ("code", Some("com.microsoft.VSCode")),
        ] {
            assert_eq!(
                blocked_reason(&focus(process, bundle)),
                None,
                "{process} пропускать нельзя"
            );
        }
    }

    #[test]
    fn empty_focus_is_allowed() {
        // Идентификатор не прочитался: молча пропустить срабатывание хуже, чем попробовать.
        assert_eq!(blocked_reason(&focus("", None)), None);
    }

    #[test]
    fn stop_lists_are_lowercase_and_unique() {
        for name in TERMINAL_PROCESSES {
            assert_eq!(*name, name.to_lowercase(), "{name} не в нижнем регистре");
            assert!(!name.contains('/'), "{name} — не имя исполняемого файла");
            assert!(!name.ends_with(".app"), "{name} — не имя бандла");
        }
        let mut sorted = TERMINAL_PROCESSES.to_vec();
        sorted.sort_unstable();
        let before = sorted.len();
        sorted.dedup();
        assert_eq!(before, sorted.len(), "в стоп-листе процессов дубликат");

        for id in TERMINAL_BUNDLES {
            assert!(id.contains('.'), "{id} — не идентификатор бандла");
        }
        let mut sorted = TERMINAL_BUNDLES.to_vec();
        sorted.sort_unstable();
        let before = sorted.len();
        sorted.dedup();
        assert_eq!(before, sorted.len(), "в стоп-листе бандлов дубликат");
    }

    #[test]
    fn frontmost_app_reads_without_gui() {
        // На мини тест идёт из SSH при заблокированном экране: передним сидит `loginwindow`.
        // Проверяем механику (вызов не падает и отдаёт непустое описание), а не конкретное приложение.
        let focus = super::current().expect("переднее приложение читается");
        assert!(focus.pid > 0, "pid: {focus:?}");
        assert!(
            !focus.process.is_empty() || focus.bundle.is_some(),
            "описание без имени и без бандла: {focus:?}"
        );
    }

    #[test]
    fn reads_from_a_worker_thread() {
        // Поток перехвата на macOS не главный: тап живёт в цикле событий своего потока, и именно
        // оттуда гейд спрашивает передний план. AppKit это не обещает, поэтому проверяем замером,
        // а не верой: вызов из отдельного потока должен вернуть описание и не уронить процесс.
        let handle = std::thread::spawn(|| {
            let front = super::current();
            (front.clone(), front.as_ref().map(super::blocked_reason))
        });
        let (front, reason) = handle.join().expect("поток не упал");
        assert!(front.is_some(), "передний план не читается из рабочего потока");
        let _ = reason;
    }

    #[test]
    fn running_apps_expose_the_measured_terminal() {
        // Снято с этой машины: Терминал запущен (pid 523) даже при заблокированном экране.
        let terminal = super::running()
            .into_iter()
            .find(|f| f.bundle.as_deref() == Some("com.apple.Terminal"));
        match terminal {
            Some(f) => {
                assert_eq!(f.process, "terminal", "{f:?}");
                assert!(
                    blocked_reason(&f).is_some(),
                    "Терминал этой машины должен попадать в стоп-лист: {f:?}"
                );
            }
            None => {
                // Не запущен — не повод считать слой сломанным, но повод сказать это прямо.
                println!("Терминал не запущен, проверка полей пропущена");
            }
        }
    }
}
