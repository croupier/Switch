# Инъекция синтетического ввода

<cite>
**Файлы, на которые ссылается этот документ**   
- [inject.rs](file://crates/win/src/inject.rs)
- [vk.rs](file://crates/win/src/vk.rs)
- [lib.rs](file://crates/win/src/lib.rs)
- [hook.rs](file://crates/win/src/hook.rs)
- [hotkey.rs](file://crates/core/src/hotkey.rs)
- [input.rs](file://crates/core/src/input.rs)
- [recode.rs](file://crates/core/src/recode.rs)
- [stub_main.rs](file://crates/stub/src/main.rs)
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
Этот документ описывает подсистему синтетического ввода, реализованную в `crates/win/src/inject.rs`. Она представляет сторону записи для клавиатурного хука, который работает на чтение (`crates/win/src/hook.rs`). Комментарий модуля прямо называет её назначение: синтетический ввод через `SendInput` нужен для (1) самопроверки хука и (2) рекодировки выделенного фрагмента текста обратно в контекст системного буфера обмена.

Подсистема даёт две публичные возможности:
- Нажимать и отпускать физические клавиши через операционную систему с помощью `SendInput`.
- Опрашивать, удерживает ли пользователь запрошенные клавиши физически, и при необходимости принудительно их отпускать.

## Структура проекта
Слой синтетического ввода лежит в `crates/win/src/` и реэкспортируется через `crates/win/src/lib.rs`: там `WindowsBackend::inject` связывается с `inject::send_keys`. Модель физической клавиши (`PhysicalKey`) определена в `crates/core/src/hotkey.rs`, тип ошибки (`BackendError`) — в `crates/core/src/input.rs`, а помощники сопоставления Virtual-Key живут в `crates/win/src/vk.rs`. Потребитель, который проверяет доставку нажатий от начала до конца, — `crates/stub/src/main.rs`.

```mermaid
graph TB
    subgraph "crates/win"
        WLIB["win/lib.rs"]
        INJECT["win/inject.rs"]
        VK["win/vk.rs"]
        HOOK["win/hook.rs"]
    end
    subgraph "crates/core"
        HOTKEY["core/hotkey.rs"]
        INPUT["core/input.rs"]
        CLIP["core/clipboard.rs"]
    end
    subgraph "crates/stub"
        STUB["stub/main.rs"]
    end
    WLIB --> INJECT
    INJECT --> VK
    INJECT --> HOTKEY
    INJECT --> INPUT
    HOOK --> HOTKEY
    HOOK --> INPUT
    CLIP --> RECODE["core/recode.rs"]
    STUB --> JOURNAL["core/journal.rs"]
```

**Источники диаграмм**
- [lib.rs:1-54](file://crates/win/src/lib.rs#L1-L54)
- [inject.rs:1-108](file://crates/win/src/inject.rs#L1-L108)
- [vk.rs:1-171](file://crates/win/src/vk.rs#L1-L171)
- [hotkey.rs:239-283](file://crates/core/src/hotkey.rs#L239-L283)
- [input.rs:1-59](file://crates/core/src/input.rs#L1-L59)

**Источники раздела**
- [lib.rs:1-54](file://crates/win/src/lib.rs#L1-L54)
- [inject.rs:1-108](file://crates/win/src/inject.rs#L1-L108)

## Основные компоненты
Подсистема синтетического ввода маленькая, но точная. Её поверхность состоит из:

| Функция | Краткая сигнатура | Ответственность |
|---|---|---|
| `send_keys` | `(keys: &[PhysicalKey], down: bool) -> Result<(), BackendError>` | Собрать структуры `KEYBDINPUT` и отправить их через `SendInput`. |
| `wait_for_release` | `(keys: &[PhysicalKey], timeout: Duration) -> Vec<PhysicalKey>` | Активным опросом ждать, пока все запрошенные клавиши физически отпустят; возвращает те, что ещё удерживаются. |
| `held_keys` | `(keys: &[PhysicalKey]) -> Vec<PhysicalKey>` | Вспомогательная фильтрация поверх `GetAsyncKeyState`; описывает инвариант скрытых клавиш. |
| `force_release` | `(keys: &[PhysicalKey]) -> Result<Vec<String>, BackendError>` | Синтезировать key-up для каждой ещё удерживаемой клавиши и вернуть их отображаемые имена. |

Все четыре функции объединяет один инвариант: **освобождением удерживаемых модификаторов занимается вызывающая сторона**. Если `wait_for_release` вернул непустой список, вызывающий код обязан позвать `force_release`, иначе эти модификаторы испортят последующие синтетические нажатия.

**Источники раздела**
- [inject.rs:17-108](file://crates/win/src/inject.rs#L17-L108)

## Обзор архитектуры
Поток инъекции соединяет высокоуровневую абстракцию бэкенда с прямыми вызовами Win32 API и остаётся ортогональным хуку на чтение.

```mermaid
sequenceDiagram
    participant Caller as "Вызывающий код (самопроверка / рекодировка)"
    participant WBackend as "WindowsBackend"
    participant Inject as "inject::send_keys"
    participant VK as "vk::encode"
    participant Win32 as "Win32 SendInput"
    Caller->>WBackend: inject(keys, down)
    WBackend->>Inject: send_keys(keys, down)
    loop per key
        Inject->>VK: encode(key)
        VK-->>Inject: (vk_code, extended)
        Inject->>Win32: MapVirtualKeyW(vk_code, MAPVK_VK_TO_VSC)
    end
    Inject->>Win32: SendInput(inputs)
    alt accepted count mismatch
        Inject-->>Caller: BackendError::Inject(...)
    else ok
        Inject-->>Caller: Ok(())
    end
```

**Источники диаграмм**
- [lib.rs (WindowsBackend):37-45](file://crates/win/src/lib.rs#L37-L45)
- [inject.rs:17-51](file://crates/win/src/inject.rs#L17-L51)
- [vk.rs (encode):101-136](file://crates/win/src/vk.rs#L101-L136)

## Подробный анализ компонентов

### `send_keys()` — сборка и отправка `SendInput`
`send_keys` реализует полный путь нажатия и отпускания:

1. Выделяет буфер `inputs` размером `keys.len()`.
2. Для каждой `PhysicalKey` вызывает `vk::encode` и получает `(vk_code, extended)`. При неудаче возвращает `BackendError::UnknownKey(key.display())`.
3. Вычисляет `scan` через `MapVirtualKeyW(vk_code, MAPVK_VK_TO_VSC)` с приведением к `u16`.
4. Собирает `KEYBD_EVENT_FLAGS` по умолчанию:
   - включает `KEYEVENTF_EXTENDEDKEY`, если клавиша помечена как расширенная,
   - включает `KEYEVENTF_KEYUP`, когда `down == false`.
5. Добавляет запись `INPUT { type: INPUT_KEYBOARD, ki: KEYBDINPUT {...} }` с `wVk`, `wScan`, `dwFlags`, обнулёнными `time` и `dwExtraInfo`.
6. Вызывает `SendInput(&inputs, size_of::<INPUT>() as i32)` и проверяет, что возвращённое число равно `inputs.len()`; при несовпадении возвращает `BackendError::Inject(format!(...))`, записывая и принятое, и ожидаемое количество.

Контракт функции перед вызывающей стороной: успешный возврат означает, что в очередь попали ровно `keys.len()` синтетических событий. `SendInput` умеет обрезать пакет, поэтому проверка длины — единственная страховка: частичный успех превращается в явную ошибку, а не молча игнорирует потерянные записи.

```mermaid
flowchart TD
    Start(["send_keys(entry)"]) --> Loop{"Для каждой PhysicalKey"}
    Loop --> Encode["vk::encode(key)"]
    Encode --> OkEnc{"Есть соответствие?"}
    OkEnc -->|No| ErrUnknown["Err BackendError::UnknownKey(display)"]
    OkEnc -->|Yes| Scan["MapVirtualKeyW(vk_code, MAPVK_VK_TO_VSC)"]
    Scan --> Flags["Собрать флаги:<br/>extended? EXTENDEDKEY : no<br/>down==false? KEYUP : no"]
    Flags --> Push["Push INPUT{INPUT_KEYBOARD, ki}"]
    Push --> More{"Ещё клавиши?"}
    More -->|Yes| Loop
    More -->|No| Call["SendInput(inputs)"]
    Call --> Count{"sent == inputs.len()?"}
    Count -->|No| ErrInject["Err BackendError::Inject(...)"]
    Count -->|Yes| Ok(["Ok(())"])
```

**Источники диаграмм**
- [inject.rs:17-51](file://crates/win/src/inject.rs#L17-L51)
- [vk.rs (encode):101-136](file://crates/win/src/vk.rs#L101-L136)

**Источники раздела**
- [inject.rs:17-51](file://crates/win/src/inject.rs#L17-L51)

### `wait_for_release()` — опрос с активным ожиданием
`wait_for_release` вычисляет `deadline = Instant::now() + timeout` и входит в цикл активного ожидания, опрашивая `held_keys(keys)`. Между итерациями спит `Duration::from_millis(10)`. Возвращает те из запрошенных клавиш, которые всё ещё физически удерживаются после дедлайна, либо пустой вектор, если всё отпустили раньше.

Документированное намерение даёт важную поведенческую гарантию: когда хоткей срабатывает, а модификатор ещё под пальцем, целевое окно может прочитать `Ctrl+Shift+C` (открыть меню) вместо `Ctrl+C`. Поэтому реализация проверяет ровно коды тех клавиш, что сработали: хоткей из `LCtrl+RCtrl` ждёт правый Ctrl отдельно от левого. Возврат остатка позволяет вызывающей стороне решить, принудительно ли отпускать.

```mermaid
flowchart TD
    Entry(["wait_for_release(keys, timeout)"]) --> Deadline["deadline = now + timeout"]
    Deadline --> Poll["held = held_keys(keys)"]
    Poll --> Empty{"held.empty или now >= deadline?"}
    Empty -->|Yes| ReturnHeld(["Вернуть held"])
    Empty -->|No| Sleep["sleep 10ms"]
    Sleep --> Poll
```

**Источники диаграмм**
- [inject.rs:61-70](file://crates/win/src/inject.rs#L61-L70)

**Источники раздела**
- [inject.rs:61-70](file://crates/win/src/inject.rs#L61-L70)

### `held_keys()` — вспомогательный фильтр поверх `GetAsyncKeyState`
`held_keys` — вспомогательный фильтр: для каждой клавиши читает `GetAsyncKeyState(code)`, трактует старший бит (`0x8000`) как «нажата в момент вызова» и возвращает только те клавиши, чьё нажатие действительно дошло до системы.

Два проектных решения заслуживают отдельного упоминания:

- **Инвариант скрытых нажатий.** Нажатия, скрытые нашим же хуком (`Control::Consume`), сюда НЕ попадают, и это намеренно — нам нужно отпустить ровно то, что способно испортить последующий синтетический `Ctrl+C`. Съеденная клавиша никогда не утекала в систему, значит отпускать нечего.
- **Область `unsafe`-блока.** Он нужен только вокруг только-читающего вызова `GetAsyncKeyState`, потому что это единственный прямой доступ к Windows API и он ничего не изменяет.

```mermaid
flowchart TD
    Entry(["held_keys(keys)"]) --> Iterate{"Для каждой клавиши"}
    Iterate --> Enc["vk::encode(key)"]
    Enc --> Has{"Есть соответствие?"}
    Has -->|No| Skip["пропуск"]
    Has -->|Yes| Get["GetAsyncKeyState(code)"]
    Get HighBit{"старший бит 0x8000 взведён?"}
    HighBit -->|Yes| Keep["клавишу оставить"]
    HighBit -->|No| Skip
    Keep --> More{"Ещё клавиши?"}
    Skip --> More
    More -->|Yes| Iterate
    More -->|No| Collect(["собрать отфильтрованный Vec"])
```

**Источники диаграмм**
- [inject.rs:78-87](file://crates/win/src/inject.rs#L78-L87)
- [vk.rs (encode):101-136](file://crates/win/src/vk.rs#L101-L136)

**Источники раздела**
- [inject.rs:78-87](file://crates/win/src/inject.rs#L78-L87)

### `force_release()` — безопасная очистка задержавшихся модификаторов
`force_release` реализует задокументированный контракт очистки:

1. Зовёт `held_keys(keys)`, чтобы узнать, что ещё физически удерживается.
2. Если ничего не удерживается, сразу возвращает `Ok(Vec::new())` — лишних key-up не будет.
3. Иначе вызывает `send_keys(&held, false)`, чтобы синтезировать key-up для каждой ещё удерживаемой физической клавиши.
4. Возвращает список отображаемых имён реально отпущенных клавиш — он нужен для журнала.

Документированный побочный эффект и его следствие: когда палец наконец естественно отпускает клавишу, приложение получает второй key-up для уже отпущенной клавиши. Windows считает такой дублирующий key-up пустой операцией, тогда как наше собственное ядро (движок) видит настоящее (несинтетическое) отпускание и просто убирает клавишу из своего списка удерживаемых. Проверка на практике, упомянутая в комментариях исходника: в `target/release/switch.log` от 2026-12-05 пять срабатываний с «still held LShift by timeout» не дали ни одного успеха, против шести успехов из семи среди отпущенных вовремя — то есть принудительное отпускание заметно повышает надёжность.

```mermaid
flowchart TD
    Entry(["force_release(keys)"]) --> Held["held = held_keys(keys)"]
    Held --> Any{"held пуст?"}
    Any -->|Yes| RetEmpty(["Ok([])"])
    Any -->|No| Up["send_keys(&held, false)"]
    Up --> OkUp{"успех?"}
    OkUp -->|No| Err["Err BackendError из send_keys"]
    OkUp -->|Yes| Names["преобразовано в key.display()"]
    Names --> RetNames(["Ok(names)"])
```

**Источники диаграмм**
- [inject.rs:101-108](file://crates/win/src/inject.rs#L101-L108)

**Источники раздела**
- [inject.rs:101-108](file://crates/win/src/inject.rs#L101-L108)

### Модель данных: `PhysicalKey`, `Side` и отображаемые имена
Подсистема синтетического ввода описывает физическую клавишу как `PhysicalKey { id: KeyId, side: Side }`. Отображаемое имя формирует `PhysicalKey::display`: он добавляет префикс `L` или `R` в зависимости от `Side::Left`/`Side::Right`, оставляет `Side::Any` без префикса, а затем приписывает `KeyId::name()`. Именованные клавиши дают канонические метки вроде `Space`, `Enter`, `Esc`, `Backspace`, `Del`, `Ins`, `Home`, `End`, `PgUp`, `PgDn`, `Up`, `Down`, `Left`, `Right`, `-`, `=`, `[`, `]`, `\`, `;`, `'`, `,`, `.`, `/`, `` ` ``, `CapsLock`, `PrtSc`, `Apps` и `NumEnter`.

Это важно для диагностики: и `BackendError::UnknownKey(key.display())`, и имена, возвращаемые `force_release`, строятся ровно на этих строках, поэтому строки журнала остаются разборными между перезапусками.

```mermaid
classDiagram
    class PhysicalKey {
        +KeyId id
        +Side side
        +display() String
    }
    class KeyId {
        <<enum>>
        +name() String
        +is_modifier() bool
    }
    class Side {
        <<enum>>
        Left
        Right
        Any
    }
    class Token {
        +KeyId id
        +Side side
        +matches(key) bool
        +display() String
    }
    PhysicalKey --> KeyId : "содержит"
    PhysicalKey --> Side : "имеет"
    Token --> KeyId : "ссылается"
    Token --> Side : "имеет"
```

**Источники диаграмм**
- [hotkey.rs:239-283](file://crates/core/src/hotkey.rs#L239-L283)
- [hotkey.rs (KeyId):53-82](file://crates/core/src/hotkey.rs#L53-L82)

**Источники раздела**
- [hotkey.rs:239-263](file://crates/core/src/hotkey.rs#L239-L263)
- [hotkey.rs (NamedKey):200-235](file://crates/core/src/hotkey.rs#L200-L235)

### Интеграция с хуком: `Control::Consume` и инвариант скрытых клавиш
Хук на чтение превращает сырые события `KBDLLHOOKSTRUCT` в значения `KeyEvent` и передаёт их обработчику. Когда обработчик возвращает `Control::Consume`, хук отдаёт `LRESULT(1)` и скрывает событие от системы. Поэтому `held_keys` и не видит съеденные нажатия: на уровне системы наблюдать нечего.

```mermaid
flowchart TD
    HW["Win32 WH_KEYBOARD_LL"] --> Proc["hook_proc"]
    Proc --> Decode["vk::decode(vkCode, LLKHF_EXTENDED)"]
    Decode --> Build["KeyEvent{key, down, injected, at_ms}"]
    Build --> Dispatch["dispatch -> handler(event)"]
    Dispatch --> Branch{"Control::Consume?"}
    Branch -->|Yes| Hide["return LRESULT(1)"]
    Branch -->|No| Next["CallNextHookEx(...)"]
```

**Источники диаграмм**
- [hook.rs (hook_proc):182-206](file://crates/win/src/hook.rs#L182-L206)

**Источники раздела**
- [hook.rs (hook_proc):182-206](file://crates/win/src/hook.rs#L182-L206)

### Проверка потребителем: stub
`crates/stub/src/main.rs` — потребитель, который проверяет, что получившееся нажатие дошло в целевой процесс. Он пишет строку с меткой времени, pid, правилом, спецификацией, клавишами и примечанием — либо в stdout, либо в файл из `--log`. В этом проекте путь синтетического ввода пользуется тем же набором переменных окружения, который читает stub, поэтому наличие строки в журнале stub подтверждает: синтетический `Ctrl+C` достиг целевого процесса.

**Источники раздела**
- [stub_main.rs (main):11-57](file://crates/stub/src/main.rs#L11-L57)

## Анализ зависимостей
Слой синтетического ввода зависит от трёх абстракций крейта core и одного модуля платформенного сопоставления.

```mermaid
graph LR
    Inject["inject.rs"] --> VKMod["vk.rs"]
    Inject --> Hotkey["hotkey.rs (PhysicalKey)"]
    Inject --> Input["input.rs (BackendError)"]
    Inject --> Win32["Win32 UI.Input"]
    WLib["win/lib.rs"] --> Inject
    Clip["core/clipboard.rs"] --> Recode
    Stub["stub/main.rs"] --> Journal["core/journal.rs"]
```

**Источники диаграмм**
- [inject.rs:1-15](file://crates/win/src/inject.rs#L1-L15)
- [lib.rs:1-54](file://crates/win/src/lib.rs#L1-L54)
- [clipboard.rs (recode_selection):270-374](file://crates/core/src/clipboard.rs#L270-L374)

**Источники раздела**
- [inject.rs:1-15](file://crates/win/src/inject.rs#L1-L15)
- [lib.rs:1-54](file://crates/win/src/lib.rs#L1-L54)

## Соображения производительности
- `send_keys` строит цикл без итераторов и заранее выделяет буфер `inputs` под `keys.len()`, поэтому в горячем пути нет перераспределений памяти.
- `wait_for_release` делает фиксированную паузу 10 мс между опросами: небольшая задержка в обмен на экономию CPU. Активное ожидание держит поток простым и не требует примитивов синхронизации; сверху оно ограничено строго `timeout`.
- `held_keys` отбраковывает клавиши, у которых `vk::encode` не дал результата, поэтому несопоставимые клавиши не попадают в опасный вызов `GetAsyncKeyState`.
- `force_release` выходит сразу, когда ничего не удерживается, — лишние пакеты `SendInput` и дубли key-up не создаются.

[Источники не нужны: раздел даёт общие рекомендации]

## Руководство по устранению неполадок
Частые сбои и способы их диагностировать.

| Сбой | Симптом | Корневая причина | Решение |
|---|---|---|---|
| `BackendError::Inject` — несовпадение | Ошибка содержит принятое и ожидаемое число событий. | `SendInput` обрезал пакет — часто из-за частых вызовов подряд или из-за античит-драйверов, перехватывающих инъекцию. | Реже звать функцию, собирать несколько клавиш в один пакет, проверять возвращённые счётчики. Разобраться со сторонним защитным ПО. |
| `BackendError::UnknownKey` | Ошибка называет конкретную физическую клавишу. | Некорректное или несопоставимое значение `PhysicalKey`; `vk::encode` вернул `None`. | Убедиться, что клавиша пришла из корректной спецификации конфига. Проверить, что отображаемые имена `PhysicalKey` проходят туда-обратно через `Spec::parse`. |
| Остаток после таймаута непустой | `wait_for_release` возвращает непустой список. | Пользователь так и не отпустил модификатор. | Звать `force_release(keys)` безусловно: пустой случай он обрабатывает безопасно. |
| Лишние key-up после естественного отпускания | Приложение игнорирует мнимый key-up. | `force_release` выдаёт синтетические key-up; Windows считает дубли пустой операцией, но наше ядро (движок) всё равно убирает клавишу из своего списка удерживаемых. Это задокументированный безвредный побочный эффект. | Правки не нужны; считайте лишние key-up известным артефактом. |
| Устаревшее состояние удержания | Вместо чистого `Ctrl+C` приходит `Ctrl+Shift+C` (открыть меню). | Модификатор, зажатый с прошлого срабатывания, просочился в следующий синтетический `Ctrl+C`. | Всегда ждать отпускания перед рекодировкой, затем принудительно отпускать. В `target/release/switch.log` от 2026-12-05 пять срабатываний с «still held LShift by timeout» не дали ни одного успеха против шести из семи среди отпущенных вовремя. |

**Источники раздела**
- [inject.rs:17-108](file://crates/win/src/inject.rs#L17-L108)

## Заключение
Подсистема синтетического ввода в `inject.rs` даёт узкий интерфейс с чёткими контрактами: нажимать и отпускать физические клавиши и безопасно убирать задержавшиеся модификаторы. Её корректность держится на двух гарантиях:

1. `send_keys` не признаёт частичную отправку успехом и возвращает `BackendError::Inject` с принятым и ожидаемым числом событий.
2. Освобождением удерживаемых модификаторов владеет вызывающая сторона: `wait_for_release` сообщает остаток, а `force_release` выполняет саму очистку, документируя побочный эффект с дублирующим key-up и обосновывая его необходимость данными журнала.

Вместе с `vk::encode` для разрешения Virtual-Key и `hook.rs` для инварианта скрытых клавиш эти части складываются в связный путь на стороне записи, дополняющий хук на чтение и делающий надёжной рекодировку выделенных фрагментов текста.

[Источники не нужны: раздел подводит итог без разбора конкретных файлов]
