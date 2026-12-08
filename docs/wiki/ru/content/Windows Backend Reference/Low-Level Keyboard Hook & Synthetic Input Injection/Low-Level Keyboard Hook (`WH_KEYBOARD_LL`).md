# Низкоуровневый хук клавиатуры (`WH_KEYBOARD_LL`)

<cite>
**Файлы, на которые ссылается этот документ**   
- [hook.rs](file://crates/win/src/hook.rs)
- [input.rs](file://crates/core/src/input.rs)
- [vk.rs](file://crates/win/src/vk.rs)
- [lib.rs](file://crates/win/src/lib.rs)
- [engine.rs](file://crates/core/src/engine.rs)
- [journal.rs](file://crates/core/src/journal.rs)
- [inject.rs](file://crates/win/src/inject.rs)
</cite>

## Содержание
1. [Введение](#введение)
2. [Структура проекта](#структура-проекта)
3. [Основные компоненты](#основные-компоненты)
4. [Обзор архитектуры](#обзор-архитектуры)
5. [Подробный анализ компонентов](#подробный-анализ-компонентов)
6. [Анализ зависимостей](#анализ-зависимостей)
7. [Соображения производительности](#соображения-производительности)
8. [Руководство по устранению неполадок](#руководство-по-устранению-неполадок)
9. [Заключение](#заключение)

## Введение

Документ описывает подсистему низкоуровневого хука клавиатуры — перехват нажатий в Windows. В центре — один модуль, `crates/win/src/hook.rs`, и опорные типы, от которых он зависит. Цель — сделать заметными проектные решения: почему выбран глобальный низкоуровневый хук вместо классического API `RegisterHotKey`, как статика обеспечивает владение на уровне процесса, как потоки договариваются с циклом сообщений и почему критическая секция настолько мала, что горячий путь никогда не блокируется движком правил.

Знать Windows заранее не нужно. Специфичные концепции (хуки, циклы сообщений, сообщения потока) объясняются по месту там, где они важны для реализации на Rust.

## Структура проекта

Подсистема живёт в крейте `win` — он даёт Windows-реализацию платформенно-независимого трейта `InputBackend` из `switch_core`. Релевантные файлы образуют небольшой граф:

- `crates/win/src/hook.rs` — бэкенд `KeyboardHook` со статиками (`HANDLER`, `HOOK_THREAD`) и точками входа `listen`, `quit`, `pump_messages`, `dispatch` и `hook_proc`.
- `crates/core/src/input.rs` — типы `KeyEvent`, `Control`, `EventHandler`, `BackendError`, трейт `InputBackend` и помощник монотонных часов `now_ms()`.
- `crates/win/src/vk.rs` — преобразование между физическими именами клавиш (с различением левой/правой) и virtual-key кодами Windows.
- `crates/win/src/lib.rs` — реэкспортирует `KeyboardHook`, оборачивает его в `WindowsBackend` и добавляет `stop_listen()`, которая пересылает вызов в `hook::quit()`.
- `crates/core/src/engine.rs` — дорогой движок сопоставления правил, который вызывает обработчик; именно его хук сознательно держит вне критической секции.
- `crates/core/src/journal.rs` — журнал событий, куда пишутся ошибки вроде `BackendError::Listen`.
- `crates/win/src/inject.rs` — путь синтетического ввода через `SendInput`; скрытые нажатия сюда намеренно не доходят.

```mermaid
graph TB
    subgraph "Крейт win"
        WIN_LIB["win/src/lib.rs<br/>WindowsBackend"]
        HOOK["win/src/hook.rs<br/>KeyboardHook, HANDLER, HOOK_THREAD"]
        VK["win/src/vk.rs<br/>decode / encode"]
        INJECT["win/src/inject.rs<br/>SendInput"]
    end

    subgraph "Крейт core"
        INPUT["core/src/input.rs<br/>KeyEvent, Control, EventHandler,<br/>BackendError, InputBackend"]
        ENGINE["core/src/engine.rs<br/>Engine, Rule, Outcome"]
        JOURNAL["core/src/journal.rs<br/>Journal"]
    end

    WIN_LIB --> HOOK
    WIN_LIB --> INJECT
    HOOK --> INPUT
    HOOK --> VK
    INPUT --> ENGINE
    JOURNAL --> HOOK
    INJECT --> VK
```

**Источники диаграммы**
- [hook.rs:1-162](file://crates/win/src/hook.rs#L1-L162)
- [input.rs:1-59](file://crates/core/src/input.rs#L1-L59)
- [vk.rs:1-171](file://crates/win/src/vk.rs#L1-L171)
- [lib.rs:1-54](file://crates/win/src/lib.rs#L1-L54)
- [engine.rs:8-197](file://crates/core/src/engine.rs#L8-L197)
- [journal.rs:38-124](file://crates/core/src/journal.rs#L38-L124)
- [inject.rs:17-51](file://crates/win/src/inject.rs#L17-L51)

**Источники раздела**
- [hook.rs:1-162](file://crates/win/src/hook.rs#L1-L162)
- [input.rs:1-59](file://crates/core/src/input.rs#L1-L59)
- [lib.rs:1-54](file://crates/win/src/lib.rs#L1-L54)

## Основные компоненты

### `KeyboardHook` — ручка нулевого размера

`KeyboardHook` объявлен с `#[derive(Default)]` и не содержит полей. Его единственная обязанность — реализовать `InputBackend::listen`. Юнит-ручка тривиально создаётся и клонируется, не владея нативными ресурсами; вся настоящая работа — глобальный хук и цикл сообщений — скрыта за двумя статиками уровня процесса.

### Статики-владельцы

Жизненным циклом хука управляют две статки:

| Статика | Тип | Назначение | Семантика владения |
|---|---|---|---|
| `HANDLER` | `Mutex<Option<EventHandler>>` | Хранит ровно один пользовательский обработчик событий | Гарантирует не больше одного активного обработчика (а значит, и хука) на процесс; начальное значение — `None` |
| `HOOK_THREAD` | `AtomicU32` | id потока с циклом сообщений | Атомарное чтение/запись из любого потока; `0` означает «активного хука нет» |

Так как `HANDLER` — это `Mutex<Option<...>>`, первый вызов `listen()` перезаписывает всё, что лежало раньше, включая висячее значение после предыдущей остановки. Это гарантирует единственность.

### `KeyEvent`, `Control`, `EventHandler`, `BackendError`

Эти типы живут в `switch_core` и общие для платформенных слоёв и движка правил:

- `KeyEvent { key, down, injected, at_ms }` — метаданные сырого нажатия. `injected` помечает события из синтетического ввода (`SendInput`).
- `Control { Pass, Consume, Stop }` — три исхода, которые может вернуть обработчик.
- `EventHandler = Arc<Mutex<dyn FnMut(KeyEvent) -> Control + Send>>` — владеемое замыкание, вызываемое между потоками и возвращающее `Control`.
- `BackendError` — тип ошибок `InputBackend`; `Listen(String)` несёт строку ошибки Win32, когда подписка не удалась.

`now_ms()` отдаёт монотонные миллисекунды с момента старта процесса, отсчитываемые от лениво инициализируемого `Instant`.

**Источники раздела**
- [hook.rs:141-162](file://crates/win/src/hook.rs#L141-L162)
- [input.rs:8-59](file://crates/core/src/input.rs#L8-L59)

## Обзор архитектуры

Подсистема состоит из четырёх взаимодействующих частей: ОС ставит низкоуровневый хук поверх очереди сообщений каждого приложения, процедура хука декодирует данные в `KeyEvent`, `dispatch` направляет его пользовательскому обработчику (то есть `Engine`), а обработчик отвечает `Control`: скрыть клавишу, пропустить дальше или остановить поток хука.

```mermaid
sequenceDiagram
    participant OS as "Очередь сообщений Windows"
    participant Hook as "hook_proc (C ABI)"
    participant Dispatch as "dispatch (статический мьютекс)"
    participant Engine as "Engine::on_key (сопоставление правил)"
    participant Pump as "pump_messages (цикл GetMessageW)"

    OS->>Hook: WH_KEYBOARD_LL notification
    Hook->>Hook: vk::decode(vkCode, LLKHF_EXTENDED)
    alt decode returns None
        Hook->>OS: CallNextHookEx
    else decode returns KeyEvent
        Hook->>Dispatch: dispatch(event)
        Dispatch->>Engine: on_event(event)
        Engine-->>Dispatch: Control
        opt Control == Consume
            Dispatch-->>Hook: LRESULT(1)
            Hook->>OS: CallNextHookEx suppressed
        opt Control == Stop
            Dispatch-->>Hook: LRESULT(1)
            Hook->>OS: PostQuitMessage(0)
            Hook->>OS: CallNextHookEx suppressed
        end
        opt Control == Pass
            Hook->>OS: CallNextHookEx
        end
    end
    Pump->>OS: GetMessageW
    OS-->>Pump: MSG or 0 (WM_QUIT)
    opt got <= 0
        Pump->>OS: UnhookWindowsHookEx
        Pump-->>Pump: HOOK_THREAD = 0
    end
```

**Источники диаграммы**
- [hook.rs:73-162](file://crates/win/src/hook.rs#L73-L162)
- [input.rs:1-59](file://crates/core/src/input.rs#L1-L59)
- [engine.rs:278-482](file://crates/core/src/engine.rs#L278-L482)

## Подробный анализ компонентов

### Обоснование выбора `WH_KEYBOARD_LL`

Комментарий модуля прямо называет причину выбора низкоуровневого хука. `RegisterHotKey` не различает левые и правые модификаторы, не выражает поведение двойного нажатия и доставляет события только внутри оконной процедуры. Зато `WH_KEYBOARD_LL` срабатывает синхронно в цикле сообщений вызывающего процесса, полностью открывая левые/правые клавиши-модификаторы (они приходят как разные virtual-key коды) и позволяя детектить двойные нажатия и глобально скрывать нажатия.

**Источники раздела**
- [hook.rs:1-15](file://crates/win/src/hook.rs#L1-L15)

### Структура `KeyboardHook` и `InputBackend::listen`

`KeyboardHook` реализует `InputBackend::listen` в четыре шага:

1. Захватить лок `HANDLER` и записать `Some(on_event)` — предыдущий обработчик замещается, поэтому хук на процесс остаётся единственный.
2. Вызвать `pump_messages()` в текущем потоке. Вызов блокируется до остановки хука.
3. После возврата снова захватить лок `HANDLER` и вернуть туда `None`.
4. Вернуть исходный `Result` из `pump_messages`.

Оттенки порядка важны: если `pump_messages` паникует, шаг 3 не выполняется и `HANDLER` остаётся `Some(...)`. На всех не-панических путях — и при успехе, и при ошибке — очистка отрабатывает, потому что стоит в `listen()` после вызова. Пропустит её лишь отравленный мьютекс `HANDLER`, поэтому сброс и написан как `if let Ok(mut guard)`.

**Источники раздела**
- [hook.rs:43-61](file://crates/win/src/hook.rs#L43-L61)

### Приоритет прослушивания: `raise_priority()`

Нить слушателя (`tap`) большую часть жизни висит в `GetMessageW` и не берёт CPU — замер стенда 2026-12-08 даёт 0 с за 8.5 ч работы. При жёстком дефиците ОЗУ это стоит хука: балансировщик памяти срезает рабочий набор процесса, страницы кода уходят в файл подкачки, и первое нажатие превращается в серию жёстких фолатов. Колбэк `WH_KEYBOARD_LL` обязан вернуть управление за `LowLevelHooksTimeout`; не успел — Windows **молча снимает хук**. Снаружи это выглядит как «программа перестала реагировать на клавиши»: иконка в трее живая, а события не доходят ни до одиночного хоткея, ни до двойного нажатия, ни до переключения раскладки Caps Lock, потому что всё это висит на одном хуке.

Отвечает за это `switch_win::hook::raise_priority()` ([hook.rs:89-143](file://crates/win/src/hook.rs#L89-L143)) — нить `tap` вызывает её перед `backend.listen()` ([main.rs:1141-1155](file://crates/app/src/main.rs#L1141-L1155)). Функция делает три Win32-вызова и одно чтение реестра, а каждый результат отдаёт отдельной строкой журнала с префиксом `приоритет:`:

1. `SetPriorityClass(GetCurrentProcess(), HIGH_PRIORITY_CLASS)` — класс процесса High.
2. `SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST)` — приоритет нити хука Highest. Порядок принципиален: вызов действует на нить, которая его сделала, поэтому он стоит именно внутри нити слушателя, а не в `main`.
3. `SetProcessWorkingSetSizeEx(WS_MIN = 12 МБ, WS_MAX = 192 МБ, QUOTA_LIMITS_HARDWS_MIN_ENABLE)` — системе нельзя опустить рабочий набор ниже 12 МБ.
4. Чтение `HKCU\Control Panel\Desktop\LowLevelHooksTimeout` (`hooks_timeout_note()`: сначала `REG_DWORD`, затем `REG_SZ`) — фактический лимит времени колбэка пишется в журнал; если параметра нет, печатается «действуют системные 300 мс».

Граница закрепления односторонняя: `QUOTA_LIMITS_HARDWS_MIN_ENABLE` мешает системе сжимать набор самой, по нехватке памяти, а прямой приказ сжать работает поверх него. Замер 2026-12-08 (стенд `app\switch.exe`, md5 `f22a8f999ec2be2801248010fd0bbf98`, pid 20128) проверяет это явно: в журнале четыре строки `приоритет:` с «ошибка 0», процесс — класс High, рабочий набор 13.18 МБ при закреплённом минимуме 12 МБ, 9 потоков, в HKCU лежит `LowLevelHooksTimeout = 3000 мс`; после `EmptyWorkingSet` рабочий набор упал с 13.13 МБ до 1.91 МБ, и слушатель выжил. Хук на приоритетной нити получает события — selftest в новой консоли дал строку `gate: пропуск срабатывания — класс окна CASCADIA_HOSTING_WINDOW_CLASS · pid 25012 · процесс windowsterminal.exe`.

Цена размена — закреплённые 12 МБ, которые не отдадут другим при дефиците памяти.

**Источники раздела**
- [hook.rs (raise_priority):89-143](file://crates/win/src/hook.rs#L89-L143)
- [hook.rs (hooks_timeout_note):145-188](file://crates/win/src/hook.rs#L145-L188)
- [main.rs (нить tap):1141-1155](file://crates/app/src/main.rs#L1141-L1155)

### Семантика владения в статиках

**`HANDLER` — ровно один обработчик.** `Mutex<Option<EventHandler>>` обеспечивает взаимную блокировку и единственность. Поле обёрнуто в `Option`, поэтому `None` — и начальное, и конечное состояние. Любое чтение под лока обязано учитывать отравение: путь pump использует `expect`, а `dispatch` при неудачном захвате явно уходит в `Pass`, чтобы паника не убила хук.

**`HOOK_THREAD` — цель для `quit()`.** Поток цикла сообщений фиксируется сразу после установки хука через `GetCurrentThreadId()`. `quit()` читает с порядком `SeqCst` и при ненулевом id постит `WM_QUIT` этому потоку через `PostThreadMessageW`. Промежуточный id обязателен: `PostQuitMessage` (да и прямая отправка `WM_QUIT`) должен выполняться «изнутри» принимающего потока, а `quit()` часто зовут из главного, консольного или любого другого контекста. `PostThreadMessageW` обходит это ограничение целиком.

`quit()` документально безопасен и без активного хука: при `id == 0` это пустой вызов. Поэтому места вызова (например, `stop_listen()` в `win/lib.rs`, которой консольная запись будит спящий цикл сообщений) пишутся без лишней координации.

**Источники раздела**
- [hook.rs:21-71](file://crates/win/src/hook.rs#L21-L71)
- [lib.rs:47-54](file://crates/win/src/lib.rs#L47-L54)

### `pump_messages()` — разбор по шагам

`pump_messages()` — `unsafe fn`, в руках которого установка хука и весь цикл сообщений:

1. **Хэндл модуля.** `GetModuleHandleW(None)` берёт хэндл текущего исполняемого модуля. Он нужен, потому что `SetWindowsHookExW` ожидает хэндл модуля, когда колбэк хука живёт в другой DLL — здесь колбэк является указателем C-ABI-функции из того же образа процесса. Сбой всплывает как `BackendError::Listen(e.to_string())`.
2. **Установка хука.** `SetWindowsHookExW(WH_KEYBOARD_LL, Some(hook_proc), Some(module.into()), 0)` регистрирует низкоуровневый хук клавиатуры глобально (id потока `0`). Сбой снова даёт `BackendError::Listen`.
3. **Фиксация потока.** `HOOK_THREAD.store(GetCurrentThreadId(), Ordering::SeqCst)` закрепляет id текущего потока, чтобы `quit()` позже мог в него попасть, а `PUMP_FROM` запоминает миг установки. Если `SetWindowsHookExW` отказал, функция выходит до этой строки: в `HOOK_THREAD` остаётся `0`, записанный прошлым чистым запуском, поэтому `quit()` молча ничего не делает.
4. **Цикл сообщений.** Повторять `GetMessageW(&mut msg, None, 0, 0)`. Результат `0` — это доставленный `WM_QUIT`, цикл выходит с `PUMP_EXIT = 1`. Отрицательный код — настоящая ошибка: выход с `PUMP_EXIT = 2` и кодом Windows в `PUMP_ERR`.
5. **Трансляция и разбор.** Каждая итерация вызывает `TranslateMessage` (чтобы из пар нажатие/отпускание появился `WM_CHAR`) и затем `DispatchMessageW` — для собственных оконных сообщений потока. Отсюда `hook_proc` не вызывается: система зовёт её на каждое нажатие, пока хук стоит, и этот цикл на это не влияет.
6. **Очистка.** На выходе `PUMP_TO` запоминает миг выхода, `UnhookWindowsHookEx(hook)` снимает хук, а `HOOK_THREAD.store(0, Ordering::SeqCst)` обнуляет страж, чтобы следующий `listen()` стартовал чисто. Лишь `PUMP_EXIT = 2` превращает возврат в `BackendError::Listen`, иначе `pump_messages` отдаёт `Ok(())`.

Цепочка проброса ошибок важна: любой сорванный до цикла Win32-вызов коротко уходит в `BackendError::Listen` с человекочитаемой строкой из `e.to_string()`. Эти строки поднимаются наверх к вызывающему коду и обычно записываются слоем журнала.

```mermaid
flowchart TD
    Start(["вход pump_messages"]) --> Mod["GetModuleHandleW(None)<br/>ошибка -> BackendError::Listen"]
    Mod --> Install{"SetWindowsHookExW удалась?"}
    Install -->|No| Err["Вернуть BackendError::Listen"]
    Install -->|Yes| Store["HOOK_THREAD = GetCurrentThreadId()"]
    Store --> Loop["цикл GetMessageW"]
    Loop --> Got{"got <= 0 ?"}
    Got -->|No| Translate["TranslateMessage + DispatchMessageW"]
    Translate --> Loop
    Got -->|Yes| Cleanup["UnhookWindowsHookEx + HOOK_THREAD = 0"]
    Cleanup --> Ok(["Ok(())"])
    Err --> End(["выход"])
    Ok --> End
```

**Источники диаграммы**
- [hook.rs:73-121](file://crates/win/src/hook.rs#L73-L121)

**Источники раздела**
- [hook.rs:73-121](file://crates/win/src/hook.rs#L73-L121)

### `dispatch()` — против взаимных блокировок за счёт короткой критической секции

`dispatch` намеренно построен вокруг трёхступенчатого захвата локов:

1. **Внешний лок — `HANDLER.lock()`.** Мьютекс отравлен — вернуть `Control::Pass` вместо паники. Так хук устойчив к непредвиденным обрывам в других местах.
2. **Клон guard, чтобы сразу отпустить.** Внутренний `Arc<Mutex<dyn FnMut(...)>>` клонируется из `MutexGuard`, затем guard удаляется. Дальше внешний лок `HANDLER` удерживается лишь на пару обращений — гораздо меньше, чем живёт замыкание-обработчик.
3. **Внутренний лок — `handler.lock()`.** Только теперь захватывается собственный `Mutex` замыкания, map даёт изменяемый guard, и вызывается `on_event(event)`.

Итог: дорогой движок правил (внутри `Engine::on_key`, который обходит массивы `Rule`, проверяет вооружённость, считает таймстампы относительно `STALE_GAP_MS` и может двигать записи `held`) выполняется *без* удержания мьютекса статики `HANDLER`. Движок работает на потоке хука во время разбора сообщений, и долгий лок `HANDLER` сериализовал бы каждое следующее нажатие и грозил взаимной блокировкой, если бы пользовательский обработчик сам читал состояние хука. Ранний клон `Arc` и удалённый `MutexGuard` сокращают горячий путь до константного поиска плюс безусловный вызов функции.

Если отравлен сам внутренний `handler.lock()`, `.unwrap_or(Control::Pass)` выбирает сквозной режим вместо падения хука.

```mermaid
flowchart TD
    Entry(["dispatch(event)"]) --> Lock["HANDLER.lock()"]
    Lock --> Poison{"Лок успешен?"}
    Poison -->|No| Pass["вернуть Control::Pass"]
    Poison -->|Yes| Clone["guard.clone()"]
    Clone --> HasHandler{"Some(handler)?"}
    HasHandler -->|No| DropG["drop(guard)"]
    HasHandler -->|Yes| DropG
    DropG --> Inner["handler.lock()"]
    Inner --> InnerOk{"Лок успешен?"}
    InnerOk -->|No| Pass2["вернуть Control::Pass"]
    InnerOk -->|Yes| Call["on_event(event)"]
    Call --> Result["Вернуть Control из обработчика"]
```

**Источники диаграммы**
- [hook.rs:123-137](file://crates/win/src/hook.rs#L123-L137)

**Источники раздела**
- [hook.rs:123-137](file://crates/win/src/hook.rs#L123-L137)
- [engine.rs (on_key):268-466](file://crates/core/src/engine.rs#L268-L466)

### `hook_proc` — точка входа C ABI

`hook_proc` объявлена как `unsafe extern "system" fn`, чтобы соответствовать C ABI Windows. Принимает `code`, `wparam` и `lparam`.

- При `HC_ACTION = 0` данные — `KBDLLHOOKSTRUCT` по указателю `lparam.0`. Они перезанимаются как `&*(lparam.0 as *const KBDLLHOOKSTRUCT)`.
- Перевод virtual-кода идёт через `vk::decode(vkCode, LLKHF_EXTENDED)`. Флаг extended отличает Enter на цифровом блоке от обычного Enter, а константы `VK_*` (`VK_LSHIFT`, `VK_RSHIFT`, `VK_LCONTROL`, `VK_RCONTROL`, `VK_LMENU`, `VK_RMENU`, `VK_LWIN`, `VK_RWIN`) дают информацию о стороне, недоступную `RegisterHotKey`.
- `KeyEvent` собирается из `key`, `down: !LLKHF_UP`, `injected: LLKHF_INJECTED` и `at_ms: now_ms()`. `down` — логическое отрицание флага `LLKHF_UP`: нажатие даёт `down = true`, отпускание — `down = false`.
- Если `vk::decode` вернул `None`, процедура уходит прямо в `CallNextHookEx`.

Ветвление по результату `dispatch(event)`:

| Возвращаемое значение | Поведение |
|---|---|
| `Control::Pass` | Ничего дополнительно; в конце сквозной проход в `CallNextHookEx` |
| `Control::Consume` | Сразу вернуть `LRESULT(1)`, скрыв событие от последующих обработчиков |
| `Control::Stop` | `PostQuitMessage(0)`, затем вернуть `LRESULT(1)` — цикл `pump_messages` выходит, хук снимается |

`LRESULT(1)` — стандартное соглашение Win32 про «я обработал это». Возврат `CallNextHookEx` передаёт событие дальше.

```mermaid
flowchart TD
    Entry(["hook_proc(code, w, l)"]) --> CodeCheck{"code == HC_ACTION ?"}
    CodeCheck -->|No| Next["CallNextHookEx(None, code, w, l)"]
    CodeCheck -->|Yes| Decode["vk::decode(vkCode, LLKHF_EXTENDED)"]
    Decode --> Decoded{"Some(key)?"}
    Decoded -->|No| Next
    Decoded -->|Yes| Build["Собрать KeyEvent { key, down=!LLKHF_UP,<br/>injected=LLKHF_INJECTED, at_ms=now_ms() }"]
    Build --> Dispatch["dispatch(event)"]
    Dispatch --> Match{"Control"}
    Match -->|Pass| Next
    Match -->|Consume| Ret1["return LRESULT(1)"]
    Match -->|Stop| Quit["PostQuitMessage(0)"]
    Quit --> Ret1
    Next --> End(["колбэк возвращается"])
```

**Источники диаграммы**
- [hook.rs:139-162](file://crates/win/src/hook.rs#L139-L162)
- [vk.rs (decode):42-64](file://crates/win/src/vk.rs#L42-L64)

### Диаграмма переходов состояний — установка → цикл → dispatch → consume/stop → очистка

```mermaid
stateDiagram-v2
    [*] --> Idle : "старт процесса"
    Idle --> Installing : "listen() => SetWindowsHookExW"
    Installing --> Looping : "HOOK_THREAD сохранён"
    Installing --> Failed : "BackendError::Listen"
    Failed --> Idle
    Looping --> Dispatch : "GetMessageW вернул WM_KEYDOWN"
    Dispatch --> Looping : "Control::Pass"
    Dispatch --> Looping : "Control::Consume"
    Dispatch --> Cleaning : "Control::Stop"
    Cleaning --> Idle : "UnhookWindowsHookEx + HOOK_THREAD = 0"
    Looping --> Cleaning : "получен WM_QUIT"
    note right of Looping
        WM_QUIT arrives either via
        quit() -> PostThreadMessageW
        or dispatch -> Control::Stop -> PostQuitMessage
    end note
```

### Таймлайн — поток хука против главного потока

```mermaid
timeline
    title Hook Thread vs Main Thread Timeline
    section listen() (caller thread)
        t1 : HANDLER = Some(on_event)
        t2 : pump_messages() called<br/>blocks on GetMessageW
    section hook thread
        t3 : GetModuleHandleW + SetWindowsHookExW
        t4 : HOOK_THREAD = GetCurrentThreadId()
        t5 : GetMessageW blocks
    section consumer presses key
        t6 : OS delivers to hook thread
        t7 : hook_proc decodes KeyEvent
        t8 : dispatch -> Engine::on_key
    section stop_listen() (any thread)
        t9 : HOOK_THREAD.load() != 0
        t10 : PostThreadMessageW(WM_QUIT)
    section hook thread resumes
        t11 : GetMessageW returns 0
        t12 : UnhookWindowsHookEx
        t13 : HOOK_THREAD = 0
        t14 : pump_messages returns, listen() cleans HANDLER
```

**Источники диаграммы**
- [hook.rs:43-162](file://crates/win/src/hook.rs#L43-L162)
- [lib.rs:37-54](file://crates/win/src/lib.rs#L37-L54)

## Анализ зависимостей

Модуль хука импортирует компактный набор зависимостей, поэтому связность низкая.

```mermaid
graph LR
    H["hook.rs"] --> I["input.rs<br/>BackendError, Control,<br/>EventHandler, KeyEvent, now_ms"]
    H --> V["vk.rs<br/>decode"]
    H --> WAM["Win32 UI/MsgBox:<br/>WH_KEYBOARD_LL, SetWindowsHookExW,<br/>GetMessageW, DispatchMessageW,<br/>UnhookWindowsHookEx,<br/>CallNextHookEx, PostQuitMessage,<br/>PostThreadMessageW, KBDLLHOOKSTRUCT,<br/>WM_QUIT, LLKHF_*, MSG"]
    H --> FFI["Win32 Foundation:<br/>LPARAM, LRESULT, WPARAM"]
    H --> GL["Win32 LibraryLoader:<br/>GetModuleHandleW"]
    H --> GT["Win32 Threading:<br/>GetCurrentThreadId"]

    E["engine.rs"] --> I
    E --> HK["hotkey.rs<br/>PhysicalKey, Spec, KeyId"]
    I --> HK
    V --> HK
```

**Источники диаграммы**
- [hook.rs:6-19](file://crates/win/src/hook.rs#L6-L19)
- [input.rs:9-59](file://crates/core/src/input.rs#L9-L59)
- [vk.rs:1-171](file://crates/win/src/vk.rs#L1-L171)
- [engine.rs:1-6](file://crates/core/src/engine.rs#L1-L6)

### Наблюдения о связности и сплочённости

- **Слабая внешняя связность**: `hook.rs` зависит только от `crate::vk` и типов ввода `switch_core`. Про `Engine` он напрямую ничего не знает; зависимость течёт опосредованно — через тип замыкания `EventHandler`.
- **Высокая внутренняя сплочённость**: всё изменение состояния хука сосредоточено вокруг двух статик, а весь контроль над циклом сообщений живёт внутри `pump_messages`.
- **Косвенная связность через `Engine`**: движок правил виден только как обобщённый трейт-объект `FnMut`. Поэтому горячий путь остаётся константным по размеру, а между `win` и `core` нет циклов компиляции дальше общей границы трейта.

**Источники раздела**
- [hook.rs:6-19](file://crates/win/src/hook.rs#L6-L19)
- [lib.rs:1-54](file://crates/win/src/lib.rs#L1-L54)

## Соображения производительности

Несколько свойств дизайна напрямую влияют на производительность:

- **Критическая секция ограничена константным временем.** Пока выполняется обработчик, удерживается только внутренний мьютекс `handler` — он захвачен *после* освобождения внешнего лока `HANDLER`. `now_ms()` опирается на `OnceLock<Instant>` (одна инициализация, последующие чтения дешёвы), поэтому весь путь dispatch — фактически O(1).
- **Колбэк хука минимален.** `hook_proc` делает лишь приведение указателя, сопоставление с проверкой границ по фиксированным диапазонам `VK_*`, `Option::map` для сборки `KeyEvent` и вызов функции. Кроме самого значения `KeyEvent` на горячем пути аллокаций в куче нет.
- **Монотонный источник меток времени.** `now_ms()` использует `Instant::elapsed().as_millis()` — нечувствителен к подстройке часов и согласуется с проверкой устаревания `STALE_GAP_MS` в `Engine`. Окна двойного нажатия остаются точными независимо от смены системного времени.
- **Поиск по таблице extended.** `vk::is_extended` использует маленький зашитый срез (`EXTENDED_VKS`) — скорости хватает на каждое нажатие.
- **Диапазоны в `decode`.** `vk::decode` опирается на диапазоны (`0x41..=0x5A`, `0x30..=0x39` и т.д.) вместо линейных переборов, поэтому декодирование дешёвое.

[Источники не нужны: раздел даёт общие рекомендации]

## Руководство по устранению неполадок

### Хук молча не устанавливается при ограниченных правах

`SetWindowsHookExW` падает, когда процессу не хватает уровня целостности или межпроцессную инъекцию блокирует запрос UAC. Тогда ошибка всплывает как `BackendError::Listen(error_string)`. Так как `listen()` пишет `HANDLER = Some(...)` *до* вызова `pump_messages()`, сорванная установка хука тоже доходит до пост-возвратной очистки: сброс `HANDLER = None` стоит после вызова и выполняется и на пути `Ok`, и на пути `Err`. Пропускает его лишь отравленный мьютекс, поэтому сброс и написан как `if let Ok(mut guard)`.

Что наблюдается на практике: нажатий нет совсем, а `listen()` возвращает `Err(BackendError::Listen(_))`. Вызвавший код пишет ошибку в журнал через `Journal::line`, поэтому в строке журнала оказывается текст `BackendError::Listen` и человекочитаемая ошибка Win32 — обычно она указывает на нехватку повышений прав или ограничения песочницы.

**Источники раздела**
- [hook.rs:52-88](file://crates/win/src/hook.rs#L52-L88)
- [input.rs:29-41](file://crates/core/src/input.rs#L29-L41)
- [journal.rs:109-124](file://crates/core/src/journal.rs#L109-L124)

### Что означают ошибки `BackendError::Listen` в журнале

`BackendError::Listen(String)` — единственный канал, которым сбои Win32 покидают `unsafe`-границу `pump_messages`. Строка приходит из `e.to_string()` по исходному значению ошибки `windows-rs`. Обычно в ней названо упавшее Win32 API (например, `SetWindowsHookExW`). Потребителям стоит показывать её дословно в логах или статус-интерфейсе: для проблем с установкой хука это единственная доступная диагностика.

**Источники раздела**
- [hook.rs:73-85](file://crates/win/src/hook.rs#L73-L85)
- [input.rs (BackendError):29-41](file://crates/core/src/input.rs#L29-L41)

### Цикл сообщений виснет, когда `WM_QUIT` не доходит до потока хука

Частый симптом — `listen()` виснет навсегда. Корень в том, что `getmessagew` блокируется до прихода сообщения в очередь потока-слушателя. `WM_QUIT` доставляется двумя разными путями:

1. `quit()` (из любого потока) → `PostThreadMessageW(HOOK_THREAD, WM_QUIT, …)` — так делает `stop_listen()` в `win/lib.rs`, прежде всего для консольной записи, где новые события разбудить сон не смогут.
2. `hook_proc` при `Control::Stop` → `PostQuitMessage(0)` — нормальное завершение со стороны движка правил.

Если не сработал ни один путь, цикл стоит. Что смотреть при отладке:

- `HOOK_THREAD` ненулевой в момент запрошенного quit; при `0` `quit()` молча ничего не делает.
- `PostThreadMessageW` завершился успехом — посмотреть ошибку, которую обёртка `let _ = ...` сейчас выбрасывает.
- Какой-то путь действительно способен вернуть `Control::Stop` — если правила только `Pass`/`Consume`, завершение возможно лишь через `quit()`.

```mermaid
flowchart TD
    Blocked(["pump_messages заблокирован на GetMessageW"]) --> WhoCalled{"Кто хочет остановить?"}
    WhoCalled -->|"Любой поток"<br/>stop_listen"| QT["quit(): HOOK_THREAD.load()<br/>шлёт WM_QUIT"]
    WhoCalled -->|"Внутри потока хука"<br/>Control::Stop"| PQ["hook_proc: PostQuitMessage(0)"]
    QT --> Got{"WM_QUIT получен?"}
    PQ --> Got
    Got -->|No| Investigate["Проверить: HOOK_THREAD == 0?<br/>PostThreadMessageW проигнорирован?"]
    Got -->|Yes| Resume["GetMessageW возвращает <= 0"]
    Resume --> Unhook["UnhookWindowsHookEx + HOOK_THREAD = 0"]
    Unhook --> Done(["listen() returns Ok(())"])
```

**Источники диаграммы**
- [hook.rs:63-71](file://crates/win/src/hook.rs#L63-L71)
- [lib.rs (stop_listen):47-54](file://crates/win/src/lib.rs#L47-L54)

### Скрытые нажатия в путях синтетического ввода

Когда правило отвечает `Control::Consume`, хук возвращает `LRESULT(1)` без вызова `CallNextHookEx`. Событие исчезает из системного конвейера сообщений. Синтетический ввод (`SendInput` в `inject.rs`) подсовывается системе под хуком и всё равно доходит до `hook_proc` — помеченный через `LLKHF_INJECTED`; а спрятанное хуком нажатие не появляется в асинхронном состоянии клавиш. Поэтому скрытое хуком нажатие не дойдёт до приложений, а синтетический путь свои нажатия всё равно доставит. В `inject.rs` явно отмечено, что скрытые нажатия невидимы опросам вида `GetAsyncKeyState`, — это правильное поведение: освобождать нужно ровно те клавиши, что физически попали в систему, а не спрятанные.

Это разделение — и причина, по которой `Engine::on_key` игнорирует внедрённые события при выставленном `ignore_injected`: иначе синтетическая Ctrl+C была бы принята за пользовательскую последовательность сочетания.

**Источники раздела**
- [hook.rs:139-162](file://crates/win/src/hook.rs#L139-L162)
- [inject.rs:72-87](file://crates/win/src/inject.rs#L72-L87)
- [engine.rs:278-284](file://crates/core/src/engine.rs#L278-L284)

## Заключение

Подсистема низкоуровневого хука клавиатуры построена вокруг нескольких осознанных ограничений. Выбор `WH_KEYBOARD_LL` вместо `RegisterHotKey` даёт различение левых/правых модификаторов и глобальную доставку событий ценой общепроцессного колбэка и отдельного потока цикла сообщений. Плату аккуратно закрывают две статки: `HANDLER` держит единственный активный обработчик на процесс, `HOOK_THREAD` позволяет корректно выключать хук из чужого потока. Ключевая идея производительности — трёхступенчатый захват локов в `dispatch`: критическая секция сжимается до константного времени, и дорогой матчинг правил `Engine::on_key` не сериализует горячий путь и не грозит взаимной блокировкой. Перечисление `Control` задаёт единый контракт для ОС, движка правил и вызывающего кода, а канал ошибок `Listen` — единственную диагностику сбоев установки хука, что делает отладку посильной и без глубокого доступа к Win32.

[Источники не нужны: раздел подводит итог без анализа конкретных файлов]
