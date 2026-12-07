# Справочник команд CLI

<cite>
**Файлы, на которые ссылается этот документ**   
- [main.rs](file://crates/app/src/main.rs)
- [ipc.rs](file://crates/win/src/ipc.rs)
- [Cargo.toml](file://crates/app/Cargo.toml)
- [config.rs](file://crates/core/src/config.rs)
</cite>

## Содержание
1. [Введение](#введение)
2. [Структура проекта](#структура-проекта)
3. [Ключевые компоненты](#ключевые-компоненты)
4. [Обзор архитектуры](#обзор-архитектуры)
5. [Подробный разбор компонентов](#подробный-разбор-компонентов)
6. [Анализ зависимостей](#анализ-зависимостей)
7. [Вопросы производительности](#вопросы-производительности)
8. [Руководство по устранению неполадок](#руководство-по-устранению-неполадок)
9. [Заключение](#заключение)

## Введение

Этот документ — полный справочник по каждому флагу командной строки, который отдаёт исполняемый файл `switch` (`crates/app/src/main.rs`, собирается под именем бинарника `switch` согласно `crates/app/Cargo.toml`). CLI управляет тем, как программа стартует: слушает ли она хоткеи, внедряет ли синтетические события клавиш в систему, записывает ли комбинацию интерактивно, общается ли с уже работающим слушателем или печатает диагностические расположения.

Набор флагов задан структурой `Options` и её реализацией `Default` в `crates/app/src/main.rs`, разбирается `parse_args()` и печатается `usage()`. Каждый режим короткого возврата (help, print-config, print-log, signal, init) выходит из `main()` рано, до дорогих стадий загрузки и работы, поэтому флаги, влияющие лишь на тайминги инъекции и поведение во время работы, на этих путях недосягаемы.

## Структура проекта

CLI целиком живёт в одном исходном файле плюс маленький помощник интерактивной записи:

```mermaid
graph TB
    subgraph "Крейт switch-app"
        main_rs["crates/app/src/main.rs<br/>main(), Options, parse_args(), usage()"]
        record_rs["crates/core/src/record.rs<br/>record(), Recorded, Recorder"]
        cargo["crates/app/Cargo.toml<br/>[[bin]] name = switch"]
    end
    subgraph "Крейт core"
        config_mod["модуль config"]
        engine_mod["модуль engine"]
        journal_mod["модуль journal"]
        hotkey_mod["модуль hotkey"]
    end
    subgraph "Крейт win (только Windows)"
        console_mod["console::prepare_stdio / probe"]
        ipc_mod["ipc::post / spawn / Signal"]
        instance_mod["instance::acquire(LISTENER)"]
        inject_mod["inject::wait_for_release / force_release"]
        clipboard_mod["clipboard::WinClipboard"]
    end

    cargo --> main_rs
    main_rs --> record_rs
    main_rs --> config_mod
    main_rs --> engine_mod
    main_rs --> journal_mod
    main_rs --> hotkey_mod
    main_rs --> console_mod
    main_rs --> ipc_mod
    main_rs --> instance_mod
    main_rs --> inject_mod
    main_rs --> clipboard_mod
```

**Источники диаграмм**
- [main.rs:1-113](file://crates/app/src/main.rs#L1-L113)
- [Cargo.toml:1-21](file://crates/app/Cargo.toml#L1-L21)

**Источники раздела**
- [main.rs:1-113](file://crates/app/src/main.rs#L1-L113)
- [Cargo.toml:1-21](file://crates/app/Cargo.toml#L1-L21)

## Ключевые компоненты

### Структура `Options`

Каждый флаг — поле `Options`. Значения по умолчанию лежат в `Options::default()`.

| Поле | Тип | По умолчанию | Смысл |
|---|---|---|---|
| `config` | `Option<PathBuf>` | `None` | Явный путь к файлу конфигурации; переопределяет расположение по умолчанию. |
| `send` | `Option<String>` | `None` | Однократный инъектор: отправить спецификацию без правил. |
| `selftest` | `Option<String>` | `None` | Внедряет комбинацию в себя же; временно отключает `ignore_injected`. |
| `record` | `Option<RuleKind>` | `None` | Интерактивное поле записи: `hotkey` или `double_hotkey`. |
| `spy` | `bool` | `false` | Режим наблюдателя — показывает клавиши, доходящие до приложений, ничего не скрывая. |
| `spy_ms` | `u64` | `0` | Миллисекунды наблюдения в `--spy-keys`; `0` — до Ctrl+C. |
| `consume` | `bool` | `false` | Переопределяет `consume_hotkey` в памяти, никогда не трогая файл. |
| `signal` | `Option<String>` | `None` | IPC к работающему слушателю: `reload`, `takeover`, `pause` или `resume`. |
| `pause` | `Option<u32>` | `None` | Внутренний pid окна настройки, чей процесс должен держать перекодировку заглушённой. Имеет смысл только у слушателя; у отправителя, слежки и рекордеров отклоняется. |
| `count` | `u8` | `1` | Сколько раз отправить при самопроверке / отправке. |
| `gap_ms` | `u64` | `120` | Пауза между повторяющимися отправками. |
| `hold_ms` | `u64` | `40` | Время удержания клавиш при синтетической инъекции. |
| `linger_ms` | `u64` | `700` | Задержка перед выходом из самопроверки после отправки. |
| `settle_ms` | `u64` | `150` | Ожидание после Ctrl+V перед возвратом снимка буфера. |
| `help` | `bool` | `false` | Напечатать текст запуска и выйти. |
| `print_config` | `bool` | `false` | Напечатать разрешённый путь конфигурации и выйти. |
| `print_log` | `bool` | `false` | Напечатать путь журнала и выйти. |
| `init` | `bool` | `false` | Создать конфигурацию по умолчанию и напечатать путь. |

**Источники раздела**
- [main.rs:93-124](file://crates/app/src/main.rs#L93-L124)

## Обзор архитектуры

`main()` реализует строгую цепочку ранних выходов. Как только ветка вернула управление, ни одна последующая стадия не запускается — именно поэтому флаги `--send`, `--set-hotkey`, `--spy-keys`, `--consume`, `--signal` и `--pause` взаимоисключаемы на практике.

```mermaid
flowchart TD
    Start(["main()"]) --> Probe{"--stdio-probe ?"}
    Probe -->|Yes| ProbePrint["проверка обработчиков stdio<br/>запись .sandbox/probe-last.txt"]
    ProbePrint --> Success1([ExitCode::SUCCESS])
    Probe -->|No| Parse["parse_args()"]
    Parse --> ParseErr{"Err?"}
    ParseErr -->|Yes| UsageFail["eprintln(\"switch: <err>\\n\\n\" + usage())<br/>ExitCode::FAILURE"]
    ParseErr -->|No| Help{"opts.help ?"}
    Help -->|Yes| PrintHelp["print!(usage())<br/>ExitCode::SUCCESS"]
    Help -->|No| PrintCfg{"opts.print_config ?"}
    PrintCfg -->|Yes| Pcfg["println(config::locate(path))<br/>ExitCode::SUCCESS"]
    PrintCfg -->|No| PrintLog{"opts.print_log ?"}
    PrintLog -->|Yes| Plog["println(config::log_path(path))<br/>ExitCode::SUCCESS"]
    PrintLog -->|No| SignalCheck{"opts.signal ?"}
    SignalCheck -->|Yes| SendSig["send_signal(name)<br/>println(text) or eprintln(err)"]
    SendSig -->|Ok| SigOk([ExitCode::SUCCESS])
    SendSig -->|Err| SigErr([ExitCode::FAILURE])
    SigOk -->|No| InitCheck{"opts.init ?"}
    InitCheck -->|Yes| DoInit["config::load()<br/>eprintln created/warnings<br/>println path<br/>ExitCode::SUCCESS"]
    InitCheck -->|No| Load["config::load()"]
    Load --> LoadErr{"Err?"}
    LoadErr -->|Yes| LoadFail["eprintln(\"switch: {err}\")<br/>ExitCode::FAILURE"]
    LoadErr -->|No| Journal["Journal::open(resolve(dir, log_file))"]
    Journal --> JErr{"Err?"}
    JErr -->|Yes| JFail["eprintln(... журнал ...)<br/>ExitCode::FAILURE"]
    JErr -->|No| Run["run(loaded, journal, opts)"]
    Run --> Result{"Err?"}
    Result -->|Yes| Fail("journal.line(...) ExitCode::FAILURE")
    Result -->|No| Done([ExitCode::SUCCESS])
```

**Источники диаграмм**
- [main.rs:151-275](file://crates/app/src/main.rs#L151-L275)

## Подробный разбор компонентов

### Цепочка ранних выходов в `main()`

Цепочка идёт ровно в таком порядке, и каждая успешная ветка сразу завершает процесс:

1. **Проверка stdio** — если какой-то аргумент в точности равен `--stdio-probe`, вызывается `switch_win::console::probe()`, печатается `stdio: <line>`, пишется `.sandbox/probe-last.txt`, и возвращается `ExitCode::SUCCESS`. Это нужно потому, что у процесса Windows с подсистемой GUI стандартные потоки невалидны, и `prepare_stdio()` обязан отработать первым.
2. **Разбор** — `parse_args(std::env::args().skip(1))`. При ошибке печатает в stderr `switch: <err>`, следом `usage()` и возвращает `ExitCode::FAILURE`.
3. **Справка** — если `opts.help`, то `print!(usage())` и возврат `ExitCode::SUCCESS`.
4. **print-config** — если `opts.print_config`, то `println!("{}", config::locate(opts.config.as_deref()).display())` и выход. Никакой загрузки конфигурации не происходит.
5. **print-log** — если `opts.print_log`, то `println!("{}", config::log_path(opts.config.as_deref()).display())` и выход. Ни загрузки конфигурации, ни создания файла.
6. **signal** — если `opts.signal.is_some()`, вызывается `send_signal(name)` и немедленный возврат (при успехе печатается текст, при ошибке — `switch: <err>`). Больше ничего не выполняется.
7. **init** — если `opts.init`, то `config::load(opts.config.as_deref())` печатает диагностику в stderr (`конфиг создан значениями по умолчанию` или `конфиг уже был`, плюс предупреждения), затем `println!("{}", loaded.path.display())` уходит в stdout, и процесс завершается.
8. **Загрузка** — обычное `config::load()`.
9. **Журнал** — `Journal::open(resolve(&loaded.dir, &loaded.config.log_file), true)`, когда `log_file` непустой, иначе `Journal::console_only(true)`.
10. **run** — полный жизненный цикл слушателя/инъектора.

Из-за этой цепочки в режимах короткого возврата (help, print-config, print-log, signal, init) флаги `--send`, `--selftest`, `--set-hotkey`, `--set-double-hotkey`, `--spy-keys`, `--consume`, `--count`, `--gap-ms`, `--hold-ms`, `--linger-ms`, `--settle-ms` и `--pause` никогда не наблюдаются во время работы, хотя всё равно разбираются.

**Источники раздела**
- [main.rs:151-275](file://crates/app/src/main.rs#L151-L275)

### Справочник по флагам

#### `--config <path>`

- **Тип**: `PathBuf` (строковое значение обязательно).
- **По умолчанию**: `None` → конфигурация находится через `config::locate()`.
- **Поведение**: сохраняется в `opts.config` и передаётся дальше в `config::locate()`, `config::load()` и `config::log_path()`.
- **Взаимодействие**: используется каждым флагом, которому нужен путь к конфигурации. Также передаётся перезапускаемому дочернему процессу через `std::env::args_os().skip(1)` в `restart_self()`.

Пример: `switch --config C:\my\settings.json`

**Источники раздела**
- [main.rs:94](file://crates/app/src/main.rs#L94)
- [main.rs:331-345](file://crates/app/src/main.rs#L331-L345)

#### `--send <spec>`

- **Тип**: `String` (значение обязательно).
- **По умолчанию**: `None`.
- **Поведение**: **не** слушает ввод и не нуждается в правилах/действиях. Вызывает `Spec::parse(spec_raw)`, затем `start_injector(journal, spec, opts, false)`. Так как `exit_when_done = false`, поток-инъектор работает, но основной процесс продолжается как обычно — то есть принимающий внедрённое событие слушатель уже должен существовать.
- **Взаимодействие**: взаимоисключает с `--set-hotkey`, `--set-double-hotkey`, `--signal` и `--pause`; исключается проверкой spy и проверкой signal. Игнорируется в режимах короткого возврата.
- **Регулировка таймингов**: использует `--count`, `--gap-ms`, `--hold-ms`, `--linger-ms` внутри `start_injector` (см. ниже).

Пример: `switch --send "ctrl+shift"`

Типовая ловушка: запуск `--send` без работающего слушателя не даёт никакого видимого эффекта, кроме порождения потока.

**Источники раздела**
- [main.rs:95](file://crates/app/src/main.rs#L95)
- [main.rs:1913-1941](file://crates/app/src/main.rs#L1913-L1941)

#### `--selftest [spec]`

- **Тип**: `String` (значение обязательно; допускается пустая строка).
- **По умолчанию**: `None`.
- **Поведение**: входит в обычный поток `run()`, поэтому правила и действия подготавливаются и запускается настоящий слушатель. До старта инъектора `ignore_injected` принудительно ставится в `false`, если был `true`, что логируется как `selftest: ignore_injected временно выключен...`. Далее:
  - Если `spec.trim().is_empty()`, ищется первое правило с `kind == RuleKind::Hotkey`, с откатом на `rules.first()`.
  - Иначе разбирается `Spec::parse(spec_raw)`.
  - Вызывается `start_injector(Arc::clone(journal), spec, opts, true)` — обратите внимание: `exit_when_done = true`.
- **Поведение при выходе**: инъектор после всех отправок спит `--linger-ms` (по умолчанию 700 мс), затем вызывает `std::process::exit(0)`.
- **Взаимодействие**: взаимоисключает с `--set-hotkey`, `--set-double-hotkey`, `--signal`, `--pause`; исключается проверками spy/signal. Требует хотя бы одно правило, если спецификация не задана явно.

Примеры:
- `switch --selftest ""` — использовать комбинацию, записанную в конфигурации.
- `switch --selftest "rctrl" --count 2` — отправить дважды с паузой по умолчанию.

**Источники раздела**
- [main.rs:96](file://crates/app/src/main.rs#L96)
- [main.rs:1913-1941](file://crates/app/src/main.rs#L1913-L1941)

#### `--set-hotkey` / `--set-double-hotkey`

- **Тип**: булевые флаги.
- **По умолчанию**: `None`.
- **Поведение**: оба попадают в `opts.record`: `--set-hotkey → RuleKind::Hotkey`, `--set-double-hotkey → RuleKind::DoubleHotkey`. В `run()` любое значение `opts.record` вызывает немедленный `return record_and_save(loaded, journal, kind)` **до** всё остального (без глобального хука, без захвата единственного экземпляра, без обычной загрузки правил).
- **Внутри `record_and_save`**: печатает текущее значение (разобранную спецификацию или сырую форму `?`), показывает `prompt_for(kind)`, вызывает `record::record()`, проверяет через `Spec::parse`, при несовпадении печатает `record::hint()`, спрашивает через `ask_save()`, пишет через `config::set_hotkey()`, логирует в журнал и в конце вызывает `notify_reload(journal)`, чтобы работающий слушатель перезапустился.
- **Взаимодействие**: взаимоисключает с `--send` и `--selftest`; также взаимоисключает с `--init`.

Примеры:
- `switch --set-hotkey`
- `switch --set-double-hotkey`

**Источники раздела**
- [main.rs:98](file://crates/app/src/main.rs#L98)
- [main.rs:1623-1722](file://crates/app/src/main.rs#L1623-L1722)

#### `--spy-keys [--spy-ms <ms>]`

- **Тип**: булев флаг (`--spy-keys` или `--spy`); опциональное целое `--spy-ms`.
- **По умолчанию**: `spy = false`, `spy_ms = 0`.
- **Поведение**: в `run()` любое `opts.spy` даёт немедленный `return spy_keys(journal, opts)`. Создаются бэкенд и обработчик; каждое событие клавиатуры копируется в канал `mpsc`, и обработчик всегда возвращает `Control::Pass`. Цикл опрашивает через `recv_timeout`, печатая `+{at_ms}  {key}  вниз/вверх  синт.` и считая общее число событий. Логика таймаута:
  - Если `limit == 0` (`--spy-ms` отсутствует), используется искусственное ожидание в 3600 секунд (функционально — «до Ctrl+C»).
  - Иначе вычисляется `left = limit - elapsed`, цикл прерывается при `left <= 0`, между итерациями сон `min(200, left)` миллисекунд.
- **Взаимодействие**: взаимоисключает с `--send`, `--selftest`, `--set-hotkey`, `--set-double-hotkey`, `--consume`, `--signal` и `--pause`; `--spy-ms` требует `--spy-keys`.

Примеры:
- `switch --spy-keys`
- `switch --spy-keys --spy-ms 10000`

**Источники раздела**
- [main.rs:100-102](file://crates/app/src/main.rs#L100-L102)
- [main.rs:1744-1809](file://crates/app/src/main.rs#L1744-L1809)

#### `--consume`

- **Тип**: булев флаг.
- **По умолчанию**: `false`.
- **Поведение**: внутри `run()` (только обычный путь слушателя), если `opts.consume && rules.iter().any(|rule| !rule.consume)`, логируется `consume: включён ключом --consume, конфиг не меняем`, и каждое правило получает `consume = true` только в памяти. Файл никогда не трогается.
- **Взаимодействие**: взаимоисключает со spy, `--send`, `--selftest`, `--signal` и `--pause`. Полезно, когда в конфиге `consume_hotkey: false`, а перехват хочется проверить без правки файла.

Пример: `switch --consume`

**Источники раздела**
- [main.rs:105](file://crates/app/src/main.rs#L105)
- [main.rs:859-864](file://crates/app/src/main.rs#L859-L864)

#### `--count N`

- **Тип**: `u8`, получается из строки.
- **По умолчанию**: `1`.
- **Поведение**: ограничивается снизу единицей внутри `start_injector` через `opts.count.max(1)`, затем идёт цикл `0..count`. Для `i > 0` перед отправкой спит `gap_ms`.
- **Взаимодействие**: действует только в `--send` и `--selftest` (через `start_injector`). Везде игнорируется.

Пример: `switch --send "ctrl+shift" --count 2`

**Источники раздела**
- [main.rs:113](file://crates/app/src/main.rs#L113)
- [main.rs:1913-1941](file://crates/app/src/main.rs#L1913-L1941)

#### `--gap-ms`

- **Тип**: `u64`, получается из строки. Нормализованный ключ — `gapms`.
- **По умолчанию**: `120`.
- **Поведение**: сохраняется в `opts.gap_ms` и служит паузой между отправками в `start_injector`.

Пример: `switch --send "ctrl+shift" --gap-ms 200`

**Источники раздела**
- [main.rs:114](file://crates/app/src/main.rs#L114)
- [main.rs:2007](file://crates/app/src/main.rs#L2007)
- [main.rs:1913-1941](file://crates/app/src/main.rs#L1913-L1941)

#### `--hold-ms`

- **Тип**: `u64`, получается из строки. Нормализованный ключ — `holdms`.
- **По умолчанию**: `40`.
- **Поведение**: передаётся в `tap()` и используется внутри `run_recode()` (удержание при копировании/вставке), плюс пересылается в поток-воркер как `worker_hold` для синтетических `Ctrl+C`/`Ctrl+V`.

Пример: `switch --hold-ms 100`

**Источники раздела**
- [main.rs:115](file://crates/app/src/main.rs#L115)
- [main.rs:2008](file://crates/app/src/main.rs#L2008)
- [main.rs:1122-1142](file://crates/app/src/main.rs#L1122-L1142)

#### `--linger-ms`

- **Тип**: `u64`, получается из строки. Нормализованный ключ — `lingerms`.
- **По умолчанию**: `700`.
- **Поведение**: хранится в `opts.linger_ms`; после всех отправок в `start_injector`, если `exit_when_done` (то есть `--selftest`), спит это время и вызывает `std::process::exit(0)`.

Пример: `switch --selftest "rctrl" --linger-ms 1200`

**Источники раздела**
- [main.rs:116](file://crates/app/src/main.rs#L116)
- [main.rs:2010](file://crates/app/src/main.rs#L2010)
- [main.rs:1913-1941](file://crates/app/src/main.rs#L1913-L1941)

#### `--settle-ms`

- **Тип**: `u64`, получается из строки. Нормализованный ключ — `settlems`.
- **По умолчанию**: `150`.
- **Поведение**: передаётся в `run_recode()`, а затем в `recode_selection` как интервал перед восстановлением снимка буфера — даёт медленным приложениям время прочитать буфер обмена.

Пример: `switch --settle-ms 400`

**Источники раздела**
- [main.rs:119](file://crates/app/src/main.rs#L119)
- [main.rs:2009](file://crates/app/src/main.rs#L2009)
- [main.rs:1420-1423](file://crates/app/src/main.rs#L1420-L1423)

#### `--signal reload|takeover|pause|mute|resume`

- **Тип**: `String` (значение обязательно).
- **По умолчанию**: `None`.
- **Поведение**: если флаг задан, самым следующим шагом в `main()` идёт ветка сигнала. `send_signal()` переводит имя в нижний регистр и отображает `"reload"` → `Signal::Reload`, `"takeover"` → `Signal::Takeover`, `"pause"` и `"mute"` → `Signal::Mute`, `"resume"` → `Signal::Resume`; всё остальное возвращает `Err("--signal: ждали reload, takeover, pause (mute) или resume, получено {other:?}")`. При успехе печатает `сигнал {name} отправлен слушателю (pid {})`.

Значение `pid {}` приходит из `switch_win::ipc::post(signal)`, который находит целевое окно по классу `QEX.Switch.listener` и читает **pid процесса-слушателя** через `GetWindowThreadProcessId(hwnd, &mut listener_pid)`. Это число, стало быть, принадлежит *работающему слушателю*, а не процессу, где набран флаг. Так задумано: `post()` дополнительно передаёт собственный pid вызывающего в `lParam` сообщения (через `std::process::id()`), чтобы слушатель мог записать в журнал `ipc: пришёл сигнал {signal:?} от pid N` — в одном обмене возникают два разных id, исходящий `pid {}` и входящий `от pid N`.

При `--cfg(not(windows))` `send_signal` возвращает `Err("сигналы работающему слушателю пока умеет отправлять только Windows")`; это **не** паника — обычная строка `Result::Err`, которую `main()` показывает как `switch:` в stderr, а кодом выхода делает `FAILURE`.

Примечание: блок `usage()` перечисляет сигналы (`reload`, `takeover`, `pause`, `resume`). CLI-пауза отображается в `Signal::Mute`, а не в `Signal::Pause`: окно настройки пользуется `Pause` (имя сообщения `QEX.Switch.pause`) и ждёт, что слушатель следит за pid этого окна, а отправитель из командной строки умирает сразу — слежка за его pid сняла бы паузу через шаг опроса сторожа. Оба варианта приходят в одну и ту же машину `set_muted()` → `Engine::set_muted`, и `resume` (`QEX.Switch.resume`) отпускает любой. Сам по себе `--pause` — отдельный флаг, описанный ниже.

- **Взаимодействие**: взаимоисключает с любым другим выполняемым флагом (`--send`, `--selftest`, `--record`, `--spy`, `--consume`, `--init`, `--pause`).

Примеры:
- Windows: `switch --signal reload`
- Linux/macOS: тот же флаг, но возвращается строка ошибки (никакого исключения; печать в stderr и выход со `FAILURE`).

Типовые ловушки:
- Ожидание, что `--signal` заработает на платформах не-Windows. Это пустое действие, которое вместо работы печатает текст ошибки выше.
- Предположение, что `pid {}` — текущий процесс. Это pid слушателя. Расхождение с `std::process::id()` ожидаемо и правильно по замыслу, потому что отправитель и слушатель — разные процессы.

**Источники раздела**
- [main.rs:108](file://crates/app/src/main.rs#L108)
- [main.rs:676-692](file://crates/app/src/main.rs#L676-L692)
- [main.rs:2051-2059](file://crates/app/src/main.rs#L2051-L2059)
- [ipc.rs:61-71](file://crates/win/src/ipc.rs#L61-L71)
- [ipc.rs:78-92](file://crates/win/src/ipc.rs#L78-L92)
- [ipc.rs:360-384](file://crates/win/src/ipc.rs#L360-L384)

#### `--pause <pid>`

- **Тип**: `u32` (значение обязательно). Нормализованный ключ — `pause`.
- **По умолчанию**: `None`.
- **Поведение**: внутренне применяется к экземпляру слушателя. Когда задан, `set_muted(engine, journal, on, pid)` сохраняет pid в `MUTED_PID` и, если именно заглушает, запускает `spawn_watchdog`, который раз в секунду опрашивает `OpenProcess(pid)` (`WATCHDOG_STEP_MS = 1000`) и снимает заглушение, когда целевой процесс исчезает. Класс окна `QEX.Switch.pause` и сообщение `Signal::Pause` несут этот pid в `lParam`. Флаг сознательно ограничен слушателем: в сочетании с `--send`, `--selftest`, `--record`, `--spy` или `--signal` разбор `parse_args` отклоняет его со строкой `--pause работает только у слушателя`. Он же молча вычищается из списка аргументов, который `restart_self()` собирает перед перезапуском, и заменяется свежим pid из `muted`, чтобы новая копия родилась заглушённой корректно.

  `MUTE_FOREVER` (`u32::MAX`) — значение для паузы, у которой нет хозяина: его кладут и `--signal pause` (`Signal::Mute`), и слушатель, перезапущенный прямо во время паузы. Сторож для такого значения не заводится, а если нить уже жива — пропускает шаг проверки живости: просителя, который мог бы пережить паузу, тут нет по замыслу, и снимает её только `--signal resume` или перезапуск. Пришедшее после этого `Signal::Pause` перезаписывает `MUTED_PID` настоящим pid окна, и та же живая нить сторожа начинает за ним следить.
- **Взаимодействие**: взаимоисключает со всеми не-слушательскими режимами; всегда идёт в паре с pid.

Пример: `switch --pause 1234`

**Источники раздела**
- [main.rs:503](file://crates/app/src/main.rs#L503)
- [main.rs:112](file://crates/app/src/main.rs#L112)
- [main.rs:328-345](file://crates/app/src/main.rs#L328-L345)
- [main.rs:564-607](file://crates/app/src/main.rs#L564-L607)
- [main.rs:515-537](file://crates/app/src/main.rs#L515-L537)
- [main.rs:654-664](file://crates/app/src/main.rs#L654-L664)
- [main.rs:2063-2070](file://crates/app/src/main.rs#L2063-L2070)

#### `--print-config`

- **Тип**: булев флаг.
- **По умолчанию**: `false`.
- **Поведение**: печатает в stdout только `config::locate(opts.config.as_deref()).display()` и возвращает `SuccessCode::SUCCESS`. Без разбора конфигурации, без открытия журнала, без слушателя.

Пример: `switch --print-config`

**Источники раздела**
- [main.rs:121](file://crates/app/src/main.rs#L121)
- [main.rs:179-181](file://crates/app/src/main.rs#L179-L181)

#### `--print-log`

- **Тип**: булев флаг.
- **По умолчанию**: `false`.
- **Поведение**: печатает в stdout только `config::log_path(opts.config.as_deref()).display()` и возвращает `SuccessCode::SUCCESS`. Файл журнала не создаёт; задумано для оболочек вроде `switch.bat`, чтобы показать человеку, где читать.

Пример: `switch --print-log`

**Источники раздела**
- [main.rs:122](file://crates/app/src/main.rs#L122)
- [main.rs:185-187](file://crates/app/src/main.rs#L185-L187)

#### `--init`

- **Тип**: булев флаг.
- **По умолчанию**: `false`.
- **Поведение**: вызывает `config::load(opts.config.as_deref())`, которая создаёт файл по умолчанию, если его нет. Вся диагностика (создан файл или уже был, все `loaded.warnings`) идёт в stderr, а `println!("{}", loaded.path.display())` — в stdout, чтобы скрипты могли забрать путь однозначно. Затем возвращает `ExitCode::SUCCESS`.
- **Взаимодействие**: взаимоисключает с `--send`, `--selftest` и любым флагом записи хоткеев.

Пример: `switch --init`

**Источники раздела**
- [main.rs:123](file://crates/app/src/main.rs#L123)
- [main.rs:206-219](file://crates/app/src/main.rs#L206-L219)

#### `--help` / `-h`

- **Тип**: булев флаг (и `-h` тоже).
- **По умолчанию**: `false`.
- **Поведение**: в `main()` выполняется `print!(usage())` и возврат `ExitCode::SUCCESS`. Заметьте: справка обрабатывается **после** успешного разбора; текст готовит функция `usage()`.

Пример: `switch --help`

**Источники раздела**
- [main.rs:175-177](file://crates/app/src/main.rs#L175-L177)
- [main.rs:2075-2190](file://crates/app/src/main.rs#L2075-L2190)

### Разбор аргументов (`parse_args`)

`parse_args(args)` вручную проходит по `std::env::args().skip(1)`, чтобы значения после флага брались из того же итератора. Локально определены два помощника:

- `value(name)` — берёт следующий аргумент или выдаёт ошибку `<name> требует значение`.
- `number(name, raw)` — `raw.parse::<u64>().map_err(|_| format!("{name}: нужно целое число"))`.

Неизвестные аргументы дают `format!("неизвестный аргумент {arg:?}")` с точным набранным токеном (то есть регистр и дефисы сохраняются в тексте ошибки).

Нормализация: `flag_key(arg)` оставляет только буквенно-цифровые символы и переводит их в нижний регистр. Поэтому `--set-hotkey`, `--SetHotKey` и `--set_hotkey` идентичны, а дефисы не важны. Однако позиционные токены (те, что не начинаются с `-`) дают ошибку `ожидался ключ вида --help, получено {arg:?}` — голое имя файла это ошибка, а не тихо проглоченный аргумент.

Валидация (после цикла, по порядку):

| Проверка | Условие | Текст ошибки |
|---|---|---|
| Конфликты записи | `opts.record` + `opts.send` или `opts.selftest` | `--set-hotkey/--set-double-hotkey не совмещаются с --send и --selftest` |
| Конфликты init | `opts.init` + (`send` / `selftest` / `record`) | `--init не совмещается с --send, --selftest и записью хоткея` |
| Конфликты spy | `opts.spy` + (`send` / `selftest` / `record` / `consume`) | `--spy-keys не совмещается с --send, --selftest, записью хоткея и --consume` |
| Отдельный spy-ms | `opts.spy_ms > 0 && !opts.spy` | `--spy-ms работает только вместе с --spy-keys` |
| Конфликты signal | `opts.signal` + любой другой выполняемый флаг | `--signal не совмещается ни с одним другим действием` |
| Pause только для слушателя | `opts.pause.is_some()` + (`send` / `selftest` / `record` / `spy` / `signal`) | `--pause работает только у слушателя` |

**Источники раздела**
- [main.rs:1984-2073](file://crates/app/src/main.rs#L1984-L2073)

### Путь ошибки при неверных аргументах

Когда `main()` получает ошибку от `parse_args`, печатается:

```
switch: <err>

<usage text>
```

Всё это уходит в **stderr**, а процесс завершается кодом `ExitCode::FAILURE`. Пользователь получает конкретное сообщение плюс полный текст запуска — так неизвестные флаги легко обнаружить.

**Источники раздела**
- [main.rs:168-174](file://crates/app/src/main.rs#L168-L174)
- [main.rs:1984-2073](file://crates/app/src/main.rs#L1984-L2073)

### Машина таймингов инъекции (`start_injector` и `tap`)

И `--send`, и `--selftest` проходят через `start_injector(journal, spec, opts, exit_when_done)`:

```mermaid
flowchart TD
    A(["start_injector"]) --> B["concretize(&spec)"]
    B --> C{"make_injector() возвращает Some?"}
    C -->|No| D["строка журнала \"error: отправка клавиш на этой платформе недоступна\"<br/>spawn(empty thread)"]
    C -->|Yes| E["spawn(thread): сон 500 мс"]
    E --> F["цикл i в 0..count"]
    F --> G{"i > 0 ?"}
    G -->|Yes| H["сон gap_ms"]
    G -->|No| I["tap(backend, keys, hold)"]
    H --> I
    I --> J{"Err?"}
    J -->|Yes| K["строка журнала об ошибке ... break"]
    J -->|No| L{"i < count-1 ?"}
    L -->|Yes| F
    L -->|No| M{"exit_when_done ?"}
    M -->|Yes| N["сон linger_ms<br/>process.exit(0)"]
    M -->|No| O(["поток завершается"])
```

**Источники диаграмм**
- [main.rs:1913-1941](file://crates/app/src/main.rs#L1913-L1941)
- [main.rs:1944-1954](file://crates/app/src/main.rs#L1944-L1954)

`tap(backend, keys, hold_ms)` нажимает клавиши в порядке объявления, спит `hold_ms`, затем отпускает их в обратном порядке. Клавиши конкретизируются, чтобы стороны модификаторов стали точными (`Side::Any` разрешается в `Left`).

**Источники раздела**
- [main.rs:1913-1954](file://crates/app/src/main.rs#L1913-L1954)

### Текст `usage()`

`usage()` возвращает многострочную статическую строку, содержащую:

- Описание программы (`qexSwitcher — переключатель раскладки по горячим клавишам (аналог Punto Switcher)`).
- Секцию `Использование:` со списком канонических форм каждой комбинации флагов, включая `--gap-ms 120`, `--hold-ms 40`, `--linger-ms 700` и `--settle-ms 150` с фактическими значениями по умолчанию из `Options::default()`, а также `--signal reload`, `--signal takeover`, `--signal pause` и `--signal resume`.
- Заметки: о нечувствительности имён флагов, рабочем процессе записи, меню трея, порядке проверки перехвата через `--spy-keys`, ограничении второго экземпляра, консольном гейте, шагах 1.1–1.5 конвейера буфера обмена, восстановлении выделения, обосновании `--settle-ms`, формате и полях конфигурации (в том числе `log_file`, `log_max_bytes`, `caps_switches_layout`, `caps_hold_ms` и `recode_switches_layout`), а также о расположении журнала и конфигурации.

Ветка справки печатает её дословно через `print!(usage())`. Ветка ошибки встраивает её под `switch: <err>\n\n`.

**Источники раздела**
- [main.rs:2075-2190](file://crates/app/src/main.rs#L2075-L2190)

## Анализ зависимостей

Слой CLI зависит от библиотеки core в части конфигурации, движка, журнала и типов хоткеев и условно — от Windows-специфичного крейта.

```mermaid
graph LR
    subgraph "crates/app"
        app["switch-app (main.rs)"]
        rec["record.rs"]
    end
    subgraph "crates/core"
        cfg["config"]
        eng["engine"]
        jrn["journal"]
        hk["hotkey"]
        act["action"]
        clip["clipboard"]
        inp["input"]
    end
    subgraph "crates/win"
        win["windows hooks / IPC / instance / inject / clipboard / focus / vk"]
    end

    app --> cfg
    app --> eng
    app --> jrn
    app --> hk
    app --> act
    app --> clip
    app --> inp
    app --> win
    rec --> hk
    rec --> inp
    app -.cfg(windows).-> win
```

**Источники диаграмм**
- [main.rs:1-113](file://crates/app/src/main.rs#L1-L113)

Итоги связности:

- `main.rs` владеет всей плоскостью управления: разбор, оркестрация ранних выходов и распределение по рекордеру/слежке/инъектору/слушателю.
- Платформенный код закрыт гейтами `#[cfg(windows)]` и `#[cfg(not(windows))]`, в особенности это `send_signal`, `notify_reload`, `restart_self`, `make_backend`, `make_injector`, `make_clipboard` и `wait_hotkey_release`.
- Циклических зависимостей нет: `app` → `core` → `win` — и то только через гейт фич Windows.

**Источники раздела**
- [main.rs:1-113](file://crates/app/src/main.rs#L1-L113)
- [main.rs:676-692](file://crates/app/src/main.rs#L676-L692)

## Вопросы производительности

- **Ранние выходы**: help, print-config, print-log, signal и init полностью избегают дорогих путей `config::load()` и `Journal::open()`. Эти расходы несёт только полный путь слушателя.
- **Старт инъектора**: `start_injector` всегда спит 500 мс перед первой отправкой, чтобы целевое приложение успело подготовиться; это фиксированные издержки независимо от `--count`.
- **Баланс hold и gap**: увеличение `--hold-ms` удлиняет каждое синтетическое нажатие; увеличение `--gap-ms` растит задержку между повторами. `--hold-ms` настраивают для медленных приложений, теряющих быстрые синтетические отпускания.
- **Окно settle**: `--settle-ms` предотвращает гонку, когда приложение-получатель читает буфер обмена до завершения внедряемой вставки. Большие значения безопаснее для тяжёлых редакторов; меньшие делают инструмент отзывчивее на ощупь.
- **Задержка самопроверки**: `--linger-ms` откладывает выход после последней отправки, чтобы наблюдатели (и консоль) успели сбросить вывод.
- **Гранулярность опроса слежки**: цикл слежки ограничивает `recv_timeout` сверху 200 мс — это задаёт баланс отзывчивости и простоя CPU. Когда `--spy-ms` не задан, искусственный таймаут 3600 с держит цикл живым неограниченно.
- **Стоимость сторожа паузы**: сторож заглушения опрашивает `OpenProcess` раз в секунду (`WATCHDOG_STEP_MS = 1000`) — нагрузка ничтожная, но пауза гарантированно снимается, если окно настройки убили.

## Руководство по устранению неполадок

### Типовые ловушки и диагностика

| Симптом | Причина | Решение |
|---|---|---|
| `switch: незнакомый аргумент "--foo"` (плюс текст запуска) | Передан неизвестный флаг. Обратите внимание: токен печатается дословно. | Проверьте написание и помните, что дефисы на разбор не влияют. |
| `switch: --signal требует значение` | Отсутствует обязательное значение у `--signal`. | Добавьте имя: `reload`, `takeover`, `pause` (`mute`) или `resume`. |
| `switch: <name> требует значение` | Флаг, ожидающий значение, не получил его. | Укажите требуемое значение (все флаги, кроме булевых, требуют его). |
| `switch: несовместимые комбинации...` | Совмещены конфликтующие флаги. | Уберите конфликтующий флаг; см. таблицу взаимоисключений выше. |
| `switch: --pause работает только у слушателя` | `--pause` совмещён с не-слушательским режимом. | `--pause` запускайте только у слушателя; он не совмещается с `--send`, `--selftest`, `--set-hotkey`, `--spy-keys` или `--signal`. |
| `switch: сигналы работающему слушателю пока умеет отправлять только Windows` | `--signal` запущен на Linux/macOS. | Вместо этого перезапустите слушателя на целевой платформе; либо примите, что перезагрузку в процессе нужно делать вручную. |
| `второй экземпляр не запускаем: ...` | Мьютекс экземпляра уже держит другой слушатель. | Закройте существующий слушатель либо запустите режим, который намеренно делится (`--send`, `--spy-keys`, `--set-hotkey`). |
| `нет ни одного правила: задайте hotkey или double_hotkey в конфиге` | Слушатель стартовал без правил. | Сначала задайте `hotkey`/`double_hotkey` через `--set-hotkey`/`--set-double-hotkey`. |
| `самопроверка молчала бы и выглядела как сломанный хоткей` | `ignore_injected` блокирует собственную инъекцию. | Это ожидаемо; `--selftest` автоматически принудительно выключает `ignore_injected`. |
| Нет вывода от `--send` | Не работает слушатель, который принял бы внедрённое событие. | Отдельно запустите `switch.exe` (слушателя) либо используйте `--selftest`. |
| `перекодировка не удалась: буфер обмена на этой платформе ещё не подключён` | Не-Windows цель. | Запускайте на Windows, где API буфера обмена подключены. |
| `сигнал reload отправлен слушателю (pid 1234)`, но `std::process::id()` печатает другое | `pid {}` намеренно pid **слушателя**, его сообщает `ipc::post`, который получает значение через `GetWindowThreadProcessId`. Два процесса различаются по замыслу. | Это правильное поведение. Сравнивайте `pid {}` из вывода `--signal` с соответствующей строкой `ipc: пришёл сигнал ... от pid N` в журнале принимающего слушателя, а не с собственным id процесса. |

### Чек-лист проверки

1. Через `switch --print-config` убедитесь, где разрешается конфигурация.
2. Через `switch --print-log` узнайте путь журнала без запуска слушателя.
3. Через `switch --help` убедитесь в принятых формах всех флагов.
4. Для проверки перехвата запустите слушателя, затем выполните `switch --spy-keys` (можно `--spy-ms 5000`) и сравните, видны ли клавиши; отсутствие доказывает, что скрытие работает.
5. Для функциональной проверки используйте `switch --selftest "" --count 3 --gap-ms 100 --hold-ms 60 --linger-ms 500`.
6. Чтобы подтвердить перезагрузку на месте, выполните `switch --signal reload` и дождитесь и `сигнал reload отправлен слушателю (pid …)` в stdout, и парной строки `ipc: пришёл сигнал Reload от pid …` в журнале принявшего слушателя.

**Источники раздела**
- [main.rs:168-174](file://crates/app/src/main.rs#L168-L174)
- [main.rs:676-692](file://crates/app/src/main.rs#L676-L692)
- [main.rs:859-864](file://crates/app/src/main.rs#L859-L864)
- [main.rs:1744-1809](file://crates/app/src/main.rs#L1744-L1809)
- [main.rs:1913-1941](file://crates/app/src/main.rs#L1913-L1941)

## Заключение

CLI `switch` — небольшая продуманная панель управления вокруг `Options`, `parse_args()` и `usage()`. Философия дизайна держится на трёх идеях:

- **Явные короткие пути**: каждый режим на одну цель (help, print-config, print-log, signal, init) возвращает управление рано, исключая случайное пересечение с тяжёлым путём слушателя/инъекции.
- **Нормализованные имена флагов**: `flag_key()` делает дефисы, регистр и подчёркивания взаимозаменяемыми — меньше трения для пользователя, при этом исходный токен сохраняется в текстах ошибок.
- **Разделение инъекции и прослушивания**: `--send` обращается к существующему слушателю и не требует правил; `--selftest` становится собственным слушателем и временно отключает `ignore_injected`; `--set-hotkey` и `--set-double-hotkey` пишут на диск и уведомляют работающий слушатель перезагрузиться; `--signal` передаёт команду внешнему слушателю, не беря на себя ни одну из этих ролей.

Взаимодействия флагов обеспечиваются в двух местах: валидация в `parse_args()` блокирует противоречивые комбинации на этапе разбора, а цепочка ранних выходов `main()` — бессмысленные комбинации во время работы. Платформенные различия сосредоточены в гейтах `#[cfg(windows)]` / `#[cfg(not(windows))]`, сильнее всего вокруг `--signal` и конвейера буфера обмена/recode. Появление `--signal pause` / `--signal resume` и внутреннего флага `--pause <pid>` позволяет окну настройки временно приостанавливать обработку перекодировки, что комбинации `Ctrl+C`/`Ctrl+V`/стрелки, используемые для записи и выделения, не попадали в редактор под фокусом.
