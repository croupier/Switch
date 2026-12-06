# Справочник команд CLI

<cite>
**Файлы, на которые ссылается этот документ**
- [main.rs](file://crates/app/src/main.rs)
- [record.rs](file://crates/app/src/record.rs)
- [Cargo.toml](file://crates/app/Cargo.toml)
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

Этот документ — полный справочник по каждому флагу командной строки, который отдаёт исполняемый файл `switch` (`crates/app/src/main.rs`, собирается под именем бинарника `switch` согласно `crates/app/Cargo.toml`). CLI управляет тем, как программа стартует: слушает ли она хоткеи, внедряет ли синтетические события клавиш в систему, записывает ли комбинацию интерактивно или общается с уже работающим слушателем.

Набор флагов задан структурой `Options` и её реализацией `Default` в `crates/app/src/main.rs`, разбирается `parse_args()` и печатается `usage()`. Каждый режим короткого возврата (help, print-config, print-log, signal, init) выходит из `main()` рано, до дорогих стадий загрузки и работы, поэтому флаги, влияющие лишь на тайминги инъекции, на этих путях недосягаемы.

## Структура проекта

CLI целиком живёт в одном исходном файле плюс маленький помощник интерактивной записи:

```mermaid
graph TB
    subgraph "Крейт switch-app"
        main_rs["crates/app/src/main.rs<br/>main(), Options, parse_args(), usage()"]
        record_rs["crates/app/src/record.rs<br/>record(), Recorded, Recorder"]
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
- [main.rs:1-200](file://crates/app/src/main.rs#L1-L200)
- [record.rs:1-60](file://crates/app/src/record.rs#L1-L60)
- [Cargo.toml:1-21](file://crates/app/Cargo.toml#L1-L21)

**Источники раздела**
- [main.rs:1-200](file://crates/app/src/main.rs#L1-L200)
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
| `signal` | `Option<String>` | `None` | IPC к работающему слушателю: `reload` или `takeover`. |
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
- [main.rs:45-125](file://crates/app/src/main.rs#L45-L125)

## Обзор архитектуры

`main()` реализует строгую цепочку ранних выходов. Как только ветка вернула управление, ни одна последующая стадия не запускается — именно поэтому флаги `--send`, `--set-hotkey`, `--spy-keys`, `--consume` и `--signal` взаимоисключаемы на практике.

```mermaid
flowchart TD
    Start(["main()"]) --> Probe{"--stdio-probe ?"}
    Probe -->|Yes| ProbePrint["проверка обработчиков stdio<br/>запись .sandbox/probe-last.txt"]
    ProbePrint --> Success1([ExitCode::SUCCESS])
    Probe -->|No| Parse["parse_args()"]
    Parse --> ParseErr{"Err?"}
    ParseErr -->|Yes| UsageFail["eprintln(\"switch: &lt;err&gt;\\n\\n\" + usage())<br/>ExitCode::FAILURE"]
    ParseErr -->|No| Help{"opts.help ?"}
    Help -->|Yes| PrintHelp["print!(usage())<br/>ExitCode::SUCCESS"]
    Help -->|No| PrintCfg{"opts.print_config ?"}
    PrintCfg -->|Yes| Pcfg["println(config::locate(path))<br/>ExitCode::SUCCESS"]
    PrintCfg -->|No| PrintLog{"opts.print_log ?"}
    PrintLog -->|Yes| Plog["println(config::log_path(path))<br/>ExitCode::SUCCESS"]
    Plog -->|No| SignalCheck{"opts.signal ?"}
    SignalCheck -->|Yes| SendSig["send_signal(name)<br/>println(text) or eprintln(err)"]
    SendSig -->|Ok| SigOk([ExitCode::SUCCESS])
    SendSig -->|Err| SigErr[ExitCode::FAILURE]
    SigOk -->|No| InitCheck{"opts.init ?"}
    InitCheck -->|Yes| DoInit["config::load()<br/>eprintln created/warnings<br/>println path<br/>ExitCode::SUCCESS"]
    InitCheck -->|No| Load["config::load()"]
    Load --> LoadErr{"Err?"}
    LoadErr -->|Yes| LoadFail["eprintln(\"switch: {err}\")<br/>ExitCode::FAILURE"]
    LoadErr -->|No| Journal["Journal::open(resolve(dir, log_file))"]
    Journal --> JErr{"Err?"}
    JErr -->|Yes| JFail["eprintln(... журна ...)<br/>ExitCode::FAILURE"]
    JErr -->|No| Run["run(loaded, journal, opts)"]
    Run --> Result{"Err?"}
    Result -->|Yes| Fail("journal.line(...) ExitCode::FAILURE")
    Result -->|No| Done([ExitCode::SUCCESS])
```

**Источники диаграмм**
- [main.rs:126-220](file://crates/app/src/main.rs#L126-L220)
- [main.rs:220-250](file://crates/app/src/main.rs#L220-L250)

## Подробный разбор компонентов

### Цепочка ранних выходов в `main()`

Цепочка идёт ровно в таком порядке, и каждая успешная ветка сразу завершает процесс:

1. **Проверка stdio** — если какой-то аргумент в точности равен `--stdio-probe`, вызывается `switch_win::console::probe()`, печатается `stdio: <line>`, пишется `.sandbox/probe-last.txt`, и возвращается `SUCCESS`. Это нужно потому, что у процесса Windows с подсистемой GUI стандартные потоки невалидны, и `prepare_stdio()` обязан отработать первым.
2. **Разбор** — `parse_args(std::env::args().skip(1))`. При ошибке печатает в stderr `switch: <err>`, следом `usage()` и возвращает `FAILURE`.
3. **Справка** — если `opts.help`, то `print!(usage())` и возврат `SUCCESS`.
4. **print-config** — если `opts.print_config`, то `println!("{}", config::locate(opts.config.as_deref()))` и выход. Никакой загрузки конфигурации не происходит.
5. **print-log** — если `opts.print_log`, то `println!("{}", config::log_path(opts.config.as_deref()).display())` и выход. Ни загрузки конфигурации, ни создания файла.
6. **signal** — если `opts.signal.is_some()`, вызывается `send_signal(name)` и немедленный возврат (при успехе печатается текст, при ошибке — `switch: <err>`). Больше ничего не выполняется.
7. **init** — если `opts.init`, то `config::load(opts.config.as_deref())` печатает диагностику в stderr (`конфиг создан значениями по умолчанию` или `конфиг уже был`, плюс предупреждения), затем `println!("{}", loaded.path.display())` уходит в stdout, и процесс завершается.
8. **Загрузка** — обычное `config::load`.
9. **Журнал** — `Journal::open(resolve(&loaded.dir, &loaded.config.log_file), true)`.
10. **run** — полный жизненный цикл слушателя/инъектора.

Из-за этой цепочки в режимах короткого возврата (help, print-config, print-log, signal, init) флаги `--send`, `--selftest`, `--set-hotkey`, `--set-double-hotkey`, `--spy-keys`, `--consume`, `--count`, `--gap-ms`, `--hold-ms`, `--linger-ms`, `--settle-ms` никогда не наблюдаются во время работы, хотя всё равно разбираются.

**Источники раздела**
- [main.rs:126-220](file://crates/app/src/main.rs#L126-L220)

### Справочник по флагам

#### `--config <path>`

- **Тип**: `PathBuf` (строковое значение обязательно).
- **По умолчанию**: `None` → конфигурация находится через `config::locate()`.
- **Поведение**: сохраняется в `opts.config` и передаётся дальше в `config::locate()`, `config::load()` и `config::log_path()`.
- **Взаимодействие**: используется каждым флагом, которому нужен путь к конфигурации. Также передаётся перезапускаемому дочернему процессу через `std::env::args_os().skip(1)` в `restart_self()`.

Пример: `switch --config C:\my\settings.json`

**Источники раздела**
- [main.rs:45-46](file://crates/app/src/main.rs#L45-L46)
- [main.rs:128-134](file://crates/app/src/main.rs#L128-L134)

#### `--send <spec>`

- **Тип**: `String` (значение обязательно).
- **По умолчанию**: `None`.
- **Поведение**: **не** слушает ввод и не нуждается в правилах/действиях. Вызывает `Spec::parse(spec_raw)`, затем `start_injector(journal, spec, opts, false)`. Так как `exit_when_done = false`, поток-инъектор работает, но основной процесс продолжается как обычно — то есть принимающий внедрённое событие слушатель уже должен существовать.
- **Взаимодействие**: взаимоисключает с `--set-hotkey`, `--set-double-hotkey`; исключается проверкой spy; исключается проверкой signal. Игнорируется в режимах короткого возврата.
- **Регулировка таймингов**: использует `--count`, `--gap-ms`, `--hold-ms`, `--linger-ms` внутри `start_injector` (см. ниже).

Пример: `switch --send "ctrl+shift"`

Типовая ловушка: запуск `--send` без работающего слушателя не даёт никакого видимого эффекта, кроме порождения потока.

**Источники раздела**
- [main.rs:46-46](file://crates/app/src/main.rs#L45-L46)
- [main.rs:340-352](file://crates/app/src/main.rs#L340-L352)
- [main.rs:380-390](file://crates/app/src/main.rs#L380-L390)
- [main.rs:1200-1235](file://crates/app/src/main.rs#L1200-L1235)

#### `--selftest [spec]`

- **Тип**: `String` (значение обязательно; допускается пустая строка).
- **По умолчанию**: `None`.
- **Поведение**: входит в обычный поток `run()`, поэтому правила и действия подготавливаются и запускается настоящий слушатель. До старта инъектора `ignore_injected` принудительно ставится в `false`, если был `true`, что логируется как `selftest: ignore_injected временно выключен...`. Далее:
  - Если `spec.trim().is_empty()`, ищется первое правило с `kind == RuleKind::Hotkey`, с откатом на `rules.first()`.
  - Иначе разбирается `Spec::parse(spec_raw)`.
  - Вызывается `start_injector(Arc::clone(journal), spec, opts, true)` — обратите внимание: `exit_when_done = true`.
- **Поведение при выходе**: инъектор после всех отправок спит `--linger-ms` (по умолчанию 700 мс), затем вызывает `std::process::exit(0)`.
- **Взаимодействие**: взаимоисключает с `--set-hotkey`, `--set-double-hotkey`; исключается проверками spy/signal. Требует хотя бы одно правило, если спецификация не задана явно.

Примеры:
- `switch --selftest ""` — использовать комбинацию, записанную в конфигурации.
- `switch --selftest "rctrl" --count 2` — отправить дважды с паузой по умолчанию.

**Источники раздела**
- [main.rs:47-47](file://crates/app/src/main.rs#L47-L47)
- [main.rs:552-570](file://crates/app/src/main.rs#L552-L570)
- [main.rs:1200-1235](file://crates/app/src/main.rs#L1200-L1235)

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
- [main.rs:48-49](file://crates/app/src/main.rs#L48-L49)
- [main.rs:300-310](file://crates/app/src/main.rs#L300-L310)
- [main.rs:895-1000](file://crates/app/src/main.rs#L895-L1000)

#### `--spy-keys [--spy-ms <ms>]`

- **Тип**: булев флаг (`--spy-keys` или `--spy`); опциональное целое `--spy-ms`.
- **По умолчанию**: `spy = false`, `spy_ms = 0`.
- **Поведение**: в `run()` любое `opts.spy` даёт немедленный `return spy_keys(journal, opts)`. Создаются бэкенд и обработчик; каждое событие клавиатуры копируется в канал `mpsc`, и обработчик всегда возвращает `Control::Pass`. Цикл опрашивает через `recv_timeout`, печатая `+{at_ms}  {key}  вниз/вверх  синт.` и считая общее число событий. Логика таймаута:
  - Если `limit == 0` (`--spy-ms` отсутствует), используется искусственное ожидание в 3600 секунд (функционально — «до Ctrl+C»).
  - Иначе вычисляется `left = limit - elapsed`, цикл прерывается при `left <= 0`, между итерациями сон `min(200, left)` миллисекунд.
- **Взаимодействие**: взаимоисключает с `--send`, `--selftest`, `--set-hotkey`, `--set-double-hotkey`, `--consume`; `--spy-ms` требует `--spy-keys`.

Примеры:
- `switch --spy-keys`
- `switch --spy-keys --spy-ms 10000`

**Источники раздела**
- [main.rs:50-53](file://crates/app/src/main.rs#L50-L53)
- [main.rs:310-318](file://crates/app/src/main.rs#L310-L318)
- [main.rs:1030-1140](file://crates/app/src/main.rs#L1030-L1140)

#### `--consume`

- **Тип**: булев флаг.
- **По умолчанию**: `false`.
- **Поведение**: внутри `run()` (только обычный путь слушателя), если `opts.consume && rules.iter().any(|rule| !rule.consume)`, логируется `consume: включён ключом --consume, конфиг не меняем`, и каждое правило получает `consume = true` только в памяти. Файл никогда не трогается. У одиночного правила этот флаг ничего не скрывает — его решение принимается на отпускании, журнал печатает для него `consume=нет (решение на отпускании)`.
- **Взаимодействие**: взаимоисключает со spy. Полезно, когда в конфиге `consume_hotkey: false`, а перехват хочется проверить без правки файла.

Пример: `switch --consume`

**Источники раздела**
- [main.rs:54-54](file://crates/app/src/main.rs#L54-L54)
- [main.rs:370-378](file://crates/app/src/main.rs#L370-L378)

#### `--count N`

- **Тип**: `u8`, получается из строки.
- **По умолчанию**: `1`.
- **Поведение**: ограничивается снизу единицей внутри `start_injector` через `opts.count.max(1)`, затем идёт цикл `0..count`. Для `i > 0` перед отправкой спит `gap_ms`.
- **Взаимодействие**: действует только в `--send` и `--selftest` (через `start_injector`). Везде игнорируется.

Пример: `switch --send "ctrl+shift" --count 2`

**Источники раздела**
- [main.rs:55-55](file://crates/app/src/main.rs#L55-L55)
- [main.rs:1200-1235](file://crates/app/src/main.rs#L1200-L1235)

#### `--gap-ms`

- **Тип**: `u64`, получается из строки.
- **По умолчанию**: `120`.
- **Поведение**: сохраняется в `opts.gap_ms` и служит паузой между отправками в `start_injector`.

Пример: `switch --send "ctrl+shift" --gap-ms 200`

**Источники раздела**
- [main.rs:56-56](file://crates/app/src/main.rs#L56-L56)
- [main.rs:1200-1235](file://crates/app/src/main.rs#L1200-L1235)

#### `--hold-ms`

- **Тип**: `u64`, получается из строки.
- **По умолчанию**: `40`.
- **Поведение**: передаётся в `tap()` и используется внутри `run_recode()` (удержание при копировании/вставке), плюс пересылается в поток-воркер как `worker_hold` для синтетических `Ctrl+C`/`Ctrl+V`.

Пример: `switch --hold-ms 100`

**Источники раздела**
- [main.rs:57-57](file://crates/app/src/main.rs#L57-L57)
- [main.rs:650-670](file://crates/app/src/main.rs#L650-L670)
- [main.rs:1200-1235](file://crates/app/src/main.rs#L1200-L1235)

#### `--linger-ms`

- **Тип**: `u64`, получается из строки.
- **По умолчанию**: `700`.
- **Поведение**: хранится в `opts.linger_ms`; после всех отправок в `start_injector`, если `exit_when_done` (то есть `--selftest`), спит это время и вызывает `std::process::exit(0)`.

Пример: `switch --selftest "rctrl" --linger-ms 1200`

**Источники раздела**
- [main.rs:58-58](file://crates/app/src/main.rs#L58-L58)
- [main.rs:1200-1235](file://crates/app/src/main.rs#L1200-L1235)

#### `--settle-ms`

- **Тип**: `u64`, получается из строки.
- **По умолчанию**: `150`.
- **Поведение**: передаётся в `run_recode()`, а затем в `recode_selection` как интервал перед восстановлением снимка буфера — даёт медленным приложениям время прочитать буфер обмена.

Пример: `switch --settle-ms 400`

**Источники раздела**
- [main.rs:59-61](file://crates/app/src/main.rs#L59-L61)
- [main.rs:820-850](file://crates/app/src/main.rs#L820-L850)

#### `--signal reload|takeover`

- **Тип**: `String` (значение обязательно).
- **По умолчанию**: `None`.
- **Поведение**: если флаг задан, самым следующим шагом в `main()` идёт ветка сигнала. `send_signal()` переводит имя в нижний регистр и отображает `"reload"` → `Signal::Reload`, `"takeover"` → `Signal::Takeover`; всё остальное возвращает `Err("--signal: ждали reload или takeover, получено {other:?}")`. При успехе печатает `сигнал {name} отправлен слушателю (pid {})`, где pid — идентификатор процесса слушателя: `ipc::post` определяет владельца найденного окна через `GetWindowThreadProcessId` и возвращает именно его, а не pid самого CLI. При `--cfg(not(windows))` `send_signal` возвращает `Err("сигналы работающему слушателю пока умеет отправлять только Windows")`.
- **Взаимодействие**: взаимоисключает с любым другим выполняемым флагом (`--send`, `--selftest`, `--record`, `--spy`, `--consume`, `--init`).

Примеры:
- Windows: `switch --signal reload`
- Linux/macOS: тот же флаг, но возвращается строка ошибки (никакого исключения; печать в stderr и выход со `FAILURE`).

Типовая ловушка: ожидание, что `--signal` заработает на платформах не-Windows.

**Источники раздела**
- [main.rs:52-52](file://crates/app/src/main.rs#L52-L52)
- [main.rs:220-250](file://crates/app/src/main.rs#L220-L250)
- [main.rs:270-295](file://crates/app/src/main.rs#L270-L295)

#### `--print-config`

- **Тип**: булев флаг.
- **По умолчанию**: `false`.
- **Поведение**: печатает в stdout только `config::locate(opts.config.as_deref()).display()` и возвращает `SUCCESS`. Без разбора конфигурации, без открытия журнала, без слушателя.

Пример: `switch --print-config`

**Источники раздела**
- [main.rs:62-62](file://crates/app/src/main.rs#L62-L62)
- [main.rs:134-139](file://crates/app/src/main.rs#L134-L139)

#### `--print-log`

- **Тип**: булев флаг.
- **По умолчанию**: `false`.
- **Поведение**: печатает в stdout только `config::log_path(opts.config.as_deref()).display()` и возвращает `SUCCESS`. Файл журнала не создаёт; задумано для оболочек вроде `switch.bat`, чтобы показать человеку, где читать.

Пример: `switch --print-log`

**Источники раздела**
- [main.rs:63-63](file://crates/app/src/main.rs#L63-L63)
- [main.rs:140-148](file://crates/app/src/main.rs#L140-L148)

#### `--init`

- **Тип**: булев флаг.
- **По умолчанию**: `false`.
- **Поведение**: вызывает `config::load(opts.config.as_deref())`, которая создаёт файл по умолчанию, если его нет. Вся диагностика (создан файл или уже был, все `loaded.warnings`) идёт в stderr, а `println!("{}", loaded.path.display())` — в stdout, чтобы скрипты могли забрать путь однозначно. Затем возвращает `SUCCESS`.
- **Взаимодействие**: взаимоисключает с `--send`, `--selftest` и любым флагом записи хоткеев.

Пример: `switch --init`

**Источники раздела**
- [main.rs:64-64](file://crates/app/src/main.rs#L64-L64)
- [main.rs:150-175](file://crates/app/src/main.rs#L150-L175)

#### `--help` / `-h`

- **Тип**: булев флаг (и `-h` тоже).
- **По умолчанию**: `false`.
- **Поведение**: в `main()` выполняется `print!(usage())` и возврат `SUCCESS`. Заметьте: справка обрабатывается **после** успешного разбора; текст готовит функция `usage()`.

Пример: `switch --help`

**Источники раздела**
- [main.rs:65-65](file://crates/app/src/main.rs#L65-L65)
- [main.rs:136-139](file://crates/app/src/main.rs#L136-L139)
- [main.rs:1260-1435](file://crates/app/src/main.rs#L1260-L1435)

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

**Источники раздела**
- [main.rs:1180-1260](file://crates/app/src/main.rs#L1180-L1260)
- [main.rs:1160-1180](file://crates/app/src/main.rs#L1160-L1180)

### Путь ошибки при неверных аргументах

Когда `main()` получает ошибку от `parse_args`, печатается:

```
switch: <err>

<usage text>
```

Всё это уходит в **stderr**, а процесс завершается кодом `ExitCode::FAILURE`. Пользователь получает конкретное сообщение плюс полный текст запуска — так неизвестные флаги легко обнаружить.

**Источники раздела**
- [main.rs:128-136](file://crates/app/src/main.rs#L128-L136)
- [main.rs:1180-1260](file://crates/app/src/main.rs#L1180-L1260)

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
- [main.rs:1200-1235](file://crates/app/src/main.rs#L1200-L1235)
- [main.rs:1237-1260](file://crates/app/src/main.rs#L1237-L1260)

`tap(backend, keys, hold_ms)` нажимает клавиши в порядке объявления, спит `hold_ms`, затем отпускает их в обратном порядке. Клавиши конкретизируются, чтобы стороны модификаторов стали точными (`Side::Any` разрешается в `Left`).

**Источники раздела**
- [main.rs:1200-1260](file://crates/app/src/main.rs#L1200-L1260)

### Текст `usage()`

`usage()` возвращает многострочную статическую строку, содержащую:

- Описание программы (`switch — переключатель раскладки, этап 1 (горячие клавиши)`).
- Секцию `Использование:` со списком канонических форм каждой комбинации флагов.
- Заметки: о нечувствительности имён флагов, рабочем процессе записи, меню трея, порядке проверки перехвата через `--spy-keys`, ограничении второго экземпляра, консольном гейте, шагах 1.1–1.5 конвейера буфера обмена, восстановлении выделения, обосновании `--settle-ms`, формате и полях конфигурации, а также о расположении журнала и конфигурации.

Ветка справки печатает её дословно через `print!(usage())`. Ветка ошибки встраивает её под `switch: <err>\n\n`.

**Источники раздела**
- [main.rs:1260-1435](file://crates/app/src/main.rs#L1260-L1435)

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
- [main.rs:1-40](file://crates/app/src/main.rs#L1-L40)
- [record.rs:20-40](file://crates/app/src/record.rs#L20-L40)

Итоги связности:

- `main.rs` владеет всей плоскостью управления: разбор, оркестрация ранних выходов и распределение по рекордеру/слежке/инъектору/слушателю.
- `record.rs` изолирован в интерактивную машину состояний записи.
- Платформенный код закрыт гейтами `#[cfg(windows)]` и `#[cfg(not(windows))]`, в особенности это `send_signal`, `notify_reload`, `restart_self`, `make_backend`, `make_injector`, `make_clipboard` и `wait_hotkey_release`.
- Циклических зависимостей нет: `app` → `core` → `win` — и то только через гейт фич Windows.

**Источники раздела**
- [main.rs:1-40](file://crates/app/src/main.rs#L1-L40)
- [main.rs:270-295](file://crates/app/src/main.rs#L270-L295)
- [main.rs:950-1010](file://crates/app/src/main.rs#L950-L1010)

## Вопросы производительности

- **Ранние выходы**: help, print-config, print-log, signal и init полностью избегают дорогих путей `config::load()` и `Journal::open()`. Эти расходы несёт только полный путь слушателя.
- **Старт инъектора**: `start_injector` всегда спит 500 мс перед первой отправкой, чтобы целевое приложение успело подготовиться; это фиксированные издержки независимо от `--count`.
- **Баланс hold и gap**: увеличение `--hold-ms` удлиняет каждое синтетическое нажатие; увеличение `--gap-ms` растит задержку между повторами. `--hold-ms` настраивают для медленных приложений, теряющих быстрые синтетические отпускания.
- **Окно settle**: `--settle-ms` предотвращает гонку, когда приложение-получатель читает буфер обмена до завершения внедряемой вставки. Большие значения безопаснее для тяжёлых редакторов; меньшие делают инструмент отзывчивее на ощупь.
- **Задержка самопроверки**: `--linger-ms` откладывает выход после последней отправки, чтобы наблюдатели (и консоль) успели сбросить вывод.
- **Гранулярность опроса слежки**: цикл слежки ограничивает `recv_timeout` сверху 200 мс — это задаёт баланс отзывчивости и простоя CPU. Когда `--spy-ms` не задан, искусственный таймаут 3600 с держит цикл живым неограниченно.

[Источники не нужны: раздел даёт общие рекомендации]

## Руководство по устранению неполадок

### Типовые ловушки и диагностика

| Симптом | Причина | Решение |
|---|---|---|
| `switch: незнакомый аргумент "--foo"` (плюс текст запуска) | Передан неизвестный флаг. Обратите внимание: токен печатается дословно. | Проверьте написание и помните, что дефисы на разбор не влияют. |
| `switch: --signal требует значение` | Отсутствует обязательное значение у `--signal`. | Добавьте имя: `reload` или `takeover`. |
| `switch: <name> требует значение` | Флаг, ожидающий значение, не получил его. | Укажите требуемое значение (все флаги, кроме булевых, требуют его). |
| `switch: несовместимые комбинации...` | Совмещены конфликтующие флаги. | Уберите конфликтующий флаг; см. таблицу взаимоисключений выше. |
| `switch: сигналы работающему слушателю пока умеет отправлять только Windows` | `--signal` запущен на Linux/macOS. | Вместо этого перезапустите слушателя на целевой платформе; либо примите, что перезагрузку в процессе нужно делать вручную. |
| `второй экземпляр не запускаем: ...` | Мьютекс экземпляра уже держит другой слушатель. | Закройте существующий слушатель либо запустите режим, который намеренно делится (`--send`, `--spy-keys`, `--set-hotkey`). |
| `нет ни одного правила: задайте hotkey или double_hotkey в конфиге` | Слушатель стартовал без правил. | Сначала задайте `hotkey`/`double_hotkey` через `--set-hotkey`/`--set-double-hotkey`. |
| `самопроверка молчала бы и выглядела как сломанный хоткей` | `ignore_injected` блокирует собственную инъекцию. | Это ожидаемо; `--selftest` автоматически принудительно выключает `ignore_injected`. |
| Нет вывода от `--send` | Не работает слушатель, который принял бы внедрённое событие. | Отдельно запустите `switch.exe` (слушателя) либо используйте `--selftest`. |
| `перекодировка не удалась: буфер обмена на этой платформе ещё не подключён` | Не-Windows цель. | Запускайте на Windows, где API буфера обмена подключены. |
| `симуляция Ctrl+C/Ctrl+V на этой платформе недоступна` | Не-Windows цель для конвейера recode. | То же, что выше. |
| `поток наблюдателя завершился паникой` | Паника потока-наблюдателя внутри `listen()`. | Перезапустите; изучите соседние строки журнала. |

### Чек-лист проверки

1. Через `switch --print-config` убедитесь, где разрешается конфигурация.
2. Через `switch --print-log` узнайте путь журнала без запуска слушателя.
3. Через `switch --help` убедитесь в принятых формах всех флагов.
4. Для проверки перехвата запустите слушателя, затем выполните `switch --spy-keys` (можно `--spy-ms 5000`) и сравните, видны ли клавиши; отсутствие доказывает, что скрытие работает.
5. Для функциональной проверки используйте `switch --selftest "" --count 3 --gap-ms 100 --hold-ms 60 --linger-ms 500`.

**Источники раздела**
- [main.rs:128-136](file://crates/app/src/main.rs#L128-L136)
- [main.rs:270-295](file://crates/app/src/main.rs#L270-L295)
- [main.rs:340-352](file://crates/app/src/main.rs#L340-L352)
- [main.rs:360-378](file://crates/app/src/main.rs#L360-L378)
- [main.rs:1030-1140](file://crates/app/src/main.rs#L1030-L1140)
- [main.rs:1200-1235](file://crates/app/src/main.rs#L1200-L1235)

## Заключение

CLI `switch` — небольшая продуманная панель управления вокруг `Options`, `parse_args()` и `usage()`. Философия дизайна держится на трёх идеях:

- **Явные короткие пути**: каждый режим на одну цель (help, print-config, print-log, signal, init) возвращает управление рано, исключая случайное пересечение с тяжёлым путём слушателя/инъекции.
- **Нормализованные имена флагов**: `flag_key()` делает дефисы, регистр и подчёркивания взаимозаменяемыми — меньше трения для пользователя, при этом исходный токен сохраняется в текстах ошибок.
- **Разделение инъекции и прослушивания**: `--send` обращается к существующему слушателю и не требует правил; `--selftest` становится собственным слушателем и временно отключает `ignore_injected`; `--set-hotkey` и `--set-double-hotkey` пишут на диск и уведомляют работающий слушатель перезагрузиться.

Взаимодействия флагов обеспечиваются в двух местах: валидация в `parse_args()` блокирует противоречивые комбинации на этапе разбора, а цепочка ранних выходов `main()` — бессмысленные комбинации во время работы. Платформенные различия сосредоточены в гейтах `#[cfg(windows)]` / `#[cfg(not(windows))]`, сильнее всего вокруг `--signal` и конвейера буфера обмена/recode.

[Источники не нужны: раздел обобщает без разбора конкретных файлов]
