# Ресурсы версии продукта и сте́мперы сборки

<cite>
**Файлы, на которые ссылается этот документ**
- [assets/version-info-build.rs](file://assets/version-info-build.rs)
- [assets/version-info.rc.in](file://assets/version-info.rc.in)
- [crates/app/build.rs](file://crates/app/build.rs)
- [crates/stub/build.rs](file://crates/stub/build.rs)
- [crates/app/Cargo.toml](file://crates/app/Cargo.toml)
- [crates/stub/Cargo.toml](file://crates/stub/Cargo.toml)
- [Cargo.toml](file://Cargo.toml)
</cite>

## Содержание
1. [Введение](#введение)
2. [Структура проекта](#структура-проекта)
3. [Основные компоненты](#основные-компоненты)
4. [Обзор архитектуры](#обзор-архитектуры)
5. [Подробный анализ компонентов](#подробный-анализ-компонентов)
6. [Анализ зависимостей](#анализ-зависимостей)
7. [Вопросы производительности](#вопросы-производительности)
8. [Руководство по устранению неполадок](#руководство-по-устранению-неполадок)
9. [Заключение](#заключение)

## Введение
Эта страница описывает, как `switch.exe` и `stub.exe` получают метаданные продукта Windows — в первую очередь строки `FileVersion`, `ProductName` и `ProductVersion`, которые показывают диалог «Свойства» в Проводнике и Windows Installer в списке «Программы и компоненты».

Вместо ручного редактирования ресурсных файлов и раскидывания версий по нескольким местам в проекте держат один источник истины: поле `version` уровня workspace в корневом Cargo-манифесте. Скрипт сборки каждого бинарника подключает общий генератор (`assets/version-info-build.rs`) и вызывает его с человекочитаемым именем и описанием. Генератор читает `CARGO_PKG_VERSION`, нормализует версию в два числовых формата, которые требует блок ресурсов версии Win32, рендерит шаблон `assets/version-info.rc.in`, компилирует результат `rc.exe` из Windows SDK и линкует полученный объект в целевой исполняемый файл.

Изменение профиля с LTO и одной кодоген-юнитом, упомянутое здесь, задокументировано в конфигурации release-профиля самого репозитория. К штемпелеванию ресурсов оно отношения не имеет, но оба влияют на итоговые бинарники, выпускаемые вместе со штемпелёванными продуктовыми файлами.

[Источники не нужны: раздел подводит итог без разбора конкретных файлов]

## Структура проекта
Ресурсы и сте́мперы продуктовых бинарников разделены по четырём зонам ответственности:

| Зона | Расположение | Ответственность |
|---|---|---|
| Шаблон ресурса | [assets/version-info.rc.in](file://assets/version-info.rc.in) | Определяет `VERSIONINFO`, ключи строковой таблицы (`FileDescription`, `FileVersion`, `ProductName`, `ProductVersion` и т. д.), блок русскоязычной локали `041904B0`, запись перевода и ID иконки. |
| Генератор ресурса | [assets/version-info-build.rs](file://assets/version-info-build.rs) | Читает `CARGO_PKG_VERSION`, преобразует её в квадруплеты `FILEVERSION` / `PRODUCTVERSION` и точечные строки, подставляет плейсхолдеры шаблона, пишет итоговый `.rc` и компилирует его через `embed-resource`. |
| Build-скрипты бинарников | [crates/app/build.rs](file://crates/app/build.rs), [crates/stub/build.rs](file://crates/stub/build.rs) | Подключают общий генератор под `#[cfg(windows)]` и вызывают `embed(name, description)` во время сборки Cargo. |
| Привязка зависимостей | [crates/app/Cargo.toml](file://crates/app/Cargo.toml), [crates/stub/Cargo.toml](file://crates/stub/Cargo.toml) | Добавляют `embed-resource` только для Windows-цели, чтобы не-Windows-сборки не страдали от отсутствия `rc.exe`. |
| Оптимизация release | [Cargo.toml](file://Cargo.toml) | Ставит `lto = "fat"` и `codegen-units = 1` в глобальном `[profile.release]`; тут же зафиксированы измеренные сокращения размера бинарников. |

```mermaid
graph TB
    Root["Корневой Cargo.toml<br/>workspace.package.version"]
    AppBuild["crates/app/build.rs"]
    StubBuild["crates/stub/build.rs"]
    Generator["assets/version-info-build.rs"]
    Template["assets/version-info.rc.in"]
    Icon["crates/ui/icons/icon.ico"]
    RCOut["OUT_DIR/name.rc"]
    Executable["switch.exe / stub.exe"]

    Root --> AppBuild
    Root --> StubBuild
    AppBuild --> Generator
    StubBuild --> Generator
    Generator --> Template
    Generator --> Icon
    Generator --> RCOut
    RCOut --> Executable
```

**Источники диаграммы**
- [crates/app/build.rs:1-9](file://crates/app/build.rs#L1-L9)
- [crates/stub/build.rs:1-9](file://crates/stub/build.rs#L1-L9)
- [assets/version-info-build.rs:1-51](file://assets/version-info-build.rs#L1-L51)
- [assets/version-info.rc.in:1-39](file://assets/version-info.rc.in#L1-L39)

**Источники раздела**
- [assets/version-info-build.rs:1-51](file://assets/version-info-build.rs#L1-L51)
- [assets/version-info.rc.in:1-39](file://assets/version-info.rc.in#L1-L39)
- [crates/app/build.rs:1-9](file://crates/app/build.rs#L1-L9)
- [crates/stub/build.rs:1-9](file://crates/stub/build.rs#L1-L9)
- [crates/app/Cargo.toml:1-25](file://crates/app/Cargo.toml#L1-L25)
- [crates/stub/Cargo.toml:1-18](file://crates/stub/Cargo.toml#L1-L18)
- [Cargo.toml:20-40](file://Cargo.toml#L20-L40)

## Основные компоненты

### Общий генератор: `assets/version-info-build.rs`
Генератор публикует одну функцию, которую используют все Windows-целевые исполняемые файлы с встроенными метаданными продукта. Его обязанности:

1. Зарегистрировать триггеры пересборки, чтобы Cargo пересобирал при изменении генератора, шаблона или иконки приложения.
2. Вывести корень репозитория из `CARGO_MANIFEST_DIR` и разрешить пути шаблона и иконки.
3. Прочитать `CARGO_PKG_VERSION` и отбросить пре-релизный суффикс перед преобразованием базовой версии в четыре целых компонента.
4. Отрендерить плейсхолдеры `@VERQUAD@`, `@VERSTR@`, `@NAME@`, `@DESC@` и `@ICON@` внутри `assets/version-info.rc.in`.
5. Записать сгенерированный `.rc` в `OUT_DIR` Cargo.
6. Скомпилировать его через `embed_resource::compile(...).manifest_optional()` и громогласно упасть, если `rc.exe` не смог создать ресурсный объект.

Компонент намеренно падает быстро, когда переменные окружения, шаблон или иконка недоступны. Это не даёт молча выпустить исполняемые файлы без ожидаемого блока ресурса.

```mermaid
flowchart TD
    Start(["вызов embed(name, desc)"]) --> SetRerun["Регистрация rerun-if-changed<br/>build.rs, шаблон, иконка"]
    SetRerun --> ResolvePaths["Разрешение корня крейта,<br/>шаблона и пути иконки"]
    ResolvePaths --> ReadTemplate["Чтение version-info.rc.in"]
    ReadTemplate --> NormalizeVersion["Нормализация CARGO_PKG_VERSION<br/>снять суффикс '-', дополнить до 4 частей"]
    NormalizeVersion --> SubstitutePlaceholders["Замена @VERQUAD@, @VERSTR@,<br/>@NAME@, @DESC@, @ICON@"]
    SubstitutePlaceholders --> WriteRC["Запись OUT_DIR/name.rc"]
    WriteRC --> CompileRC["embed-resource::compile<br/>manifest_optional()"]
    CompileRC --> Success(["Ресурс скомпилирован и слинкован"])
    NormalizeVersion --> NormalizeFail{"Версия корректна?"}
    NormalizeFail -->|No| Panic["panic! на отсутствующих данных"]
    ReadTemplate --> ReadFail{"Шаблон читается?"}
    ReadFail -->|No| Panic
    WriteRC --> WriteFail{"Путь доступен для записи?"}
    WriteFail -->|No| Panic
    CompileRC --> CompileFail{"rc.exe завершился успешно?"}
    CompileFail -->|No| Panic
```

**Источники диаграммы**
- [assets/version-info-build.rs:22-51](file://assets/version-info-build.rs#L22-L51)

**Источники раздела**
- [assets/version-info-build.rs:1-51](file://assets/version-info-build.rs#L1-L51)

### Шаблон версии: `assets/version-info.rc.in`
Шаблон — это определение ресурса Windows, в котором токены стандартных версионных строк заменяются значениями из генератора. Важные моменты дизайна:

- Файл начинается с `#pragma code_page(65001)`, чтобы UTF-8-метаданные, включая русские локализованные описания, попадали в исполняемый файл без искажений.
- Вместо опоры на `<windows.h>` в нём напрямую определён небольшой набор констант, который реально использует ресурсный компилятор: layout `%INCLUDE%` и каталога include Windows SDK в среде сборки не гарантированы.
- Основной ресурс — `1 VERSIONINFO` с совпадающими `FILEVERSION` и `PRODUCTVERSION`, взятыми из одного нормализованного списка квада.
- `StringFileInfo` содержит `CompanyName`, `FileDescription`, `FileVersion`, `InternalName`, `LegalCopyright`, `OriginalFilename`, `ProductName` и `ProductVersion`. И `FileVersion`, и `ProductVersion` получают одинаковое точечное представление — именно его Windows Installer показывает как установленную версию.
- Русскоязычный блок ключуется строкой `"041904B0"`; `VarFileInfo` переводит на кириллическую локаль `0x0419` и кодовую страницу `1200`.
- Ресурс иконки с ID `101` ссылается на канонизированный абсолютный путь к `icon.ico`. В комментарии отмечено, что Проводник предпочитает минимальный числовой ID иконки и считает её основной.

```mermaid
flowchart TD
    TemplateStart["version-info.rc.in загружен"] --> CodePage["#pragma code_page(65001)"]
    CodePage --> Constants["Определение VOS_NT_WINDOWS32,<br/>VFT_APP, VFT2_UNKNOWN"]
    Constants --> VersionInfo["1 VERSIONINFO"]
    VersionInfo --> FileProd["FILEVERSION / PRODUCTVERSION<br/>из @VERQUAD@"]
    FileProd --> StringBlock["Блок StringFileInfo"]
    StringBlock --> Keys["FileDescription<br/>FileVersion<br/>ProductName<br/>ProductVersion<br/>+ прочие поля"]
    StringBlock --> RU["BLOCK \"041904B0\""]
    RU --> VarInfo["VarFileInfo Translation"]
    VarInfo --> IconRes["ID 101 ICON"]
    IconRes --> TemplateEnd["Итоговый .rc выпущен"]
```

**Источники диаграммы**
- [assets/version-info.rc.in:1-39](file://assets/version-info.rc.in#L1-L39)

**Источники раздела**
- [assets/version-info.rc.in:1-39](file://assets/version-info.rc.in#L1-L39)

### Build-скрипты бинарников: `crates/app/build.rs` и `crates/stub/build.rs`
Оба скрипта следуют одному минимальному образцу:

- Подключают `../../assets/version-info-build.rs` при компиляции под `windows`.
- Определяют `fn main()`, который вызывает общую функцию `embed` под тем же платформенным cfg.
- Передают машинно-удобное внутреннее имя и человекочитаемое описание.

Разница между двумя бинарниками — только в идентификации, передаваемой генератору:

| Крейт | Генерируемый бинарник | Внутреннее имя | Описание |
|---|---|---|---|
| `switch-app` | `switch.exe` | `switch` | Слушатель и процесс трея прикладного слоя |
| `switch-stub` | `stub.exe` | `stub` | Заглушка действия, запускаемая правилами хоткеев |

Поскольку оба крейта делают `include!` одного и того же файла вместо дублирования логики, изменения генерации ресурсов применяются к исполняемым файлам согласованно.

```mermaid
sequenceDiagram
    participant Cargo as "Cargo build runner"
    participant AppBuild as "crates/app/build.rs"
    participant StubBuild as "crates/stub/build.rs"
    participant Gen as "assets/version-info-build.rs"
    participant Embed as "embed-resource crate"
    participant Rc as "Windows rc.exe"

    Cargo->>AppBuild: "Запуск build-скрипта (Windows)"
    AppBuild->>Gen: "include!(\"../../assets/version-info-build.rs\")"
    AppBuild->>Gen: "embed(\"switch\", ...)"
    Cargo->>StubBuild: "Запуск build-скрипта (Windows)"
    StubBuild->>Gen: "include!(\"../../assets/version-info-build.rs")
    StubBuild->>Gen: "embed(\"stub\", ...)"
    Gen->>Embed: "compile(out.rc, NONE)"
    Embed->>Rc: "Вызов ресурсного компилятора"
    Rc-->>Embed: "Ресурсный объект"
    Embed-->>AppBuild: "Встроенный ресурс готов"
    Embed-->>StubBuild: "Встроенный ресурс готов"
```

**Источники диаграммы**
- [crates/app/build.rs:1-9](file://crates/app/build.rs#L1-L9)
- [crates/stub/build.rs:1-9](file://crates/stub/build.rs#L1-L9)
- [assets/version-info-build.rs:45-51](file://assets/version-info-build.rs#L45-L51)

**Источники раздела**
- [crates/app/build.rs:1-9](file://crates/app/build.rs#L1-L9)
- [crates/stub/build.rs:1-9](file://crates/stub/build.rs#L1-L9)

### Условная привязка зависимостей
`embed-resource` добавляется в каждый крейт под `[target.'cfg(windows)'.build-dependencies]`. Это прячет требование за той же условной компиляцией, что и `include!`, поэтому сборка на Linux не падает из-за отсутствующего ресурсного компилятора.

Каждый крейт также явно объявляет имя бинарника, чтобы генерируемый `OUT_DIR/name.rc` совпадал с задуманным идентификатором вывода.

| Крейт | Путь манифеста | Условная build-зависимость | Объявленное имя бинарника |
|---|---|---|---|
| `switch-app` | [crates/app/Cargo.toml](file://crates/app/Cargo.toml) | `embed-resource.workspace = true` под Windows | `switch` |
| `switch-stub` | [crates/stub/Cargo.toml](file://crates/stub/Cargo.toml) | `embed-resource.workspace = true` под Windows | `stub` |

**Источники раздела**
- [crates/app/Cargo.toml:1-25](file://crates/app/Cargo.toml#L1-L25)
- [crates/stub/Cargo.toml:1-18](file://crates/stub/Cargo.toml#L1-L18)

## Обзор архитектуры
Во время сборки связь манифеста workspace, build-скриптов, общего генератора и версии времени выполнения — поток в одну сторону. Рантайм-фолбэка нет: блок `VERSIONINFO` становится частью скомпилированного исполняемого файла.

```mermaid
graph LR
    Workspace["Cargo.toml<br/>workspace.package.version"] --> Env["CARGO_PKG_VERSION"]
    AppManifest["crates/app/Cargo.toml"] --> AppBuildScript["crates/app/build.rs"]
    StubManifest["crates/stub/Cargo.toml"] --> StubBuildScript["crates/stub/build.rs"]
    AppBuildScript --> Generator
    StubBuildScript --> Generator
    Env --> Generator
    Template["assets/version-info.rc.in"] --> Generator
    Icon["crates/ui/icons/icon.ico"] --> Generator
    Generator --> GeneratedRC[".rc в OUT_DIR"]
    GeneratedRC --> EmbedLib["crate embed-resource"]
    EmbedLib --> SwitchExe["switch.exe"]
    EmbedLib --> StubExe["stub.exe"]
    SwitchExe --> Explorer["Свойства Проводника"]
    SwitchExe --> Programs["Программы и компоненты"]
    StubExe --> Explorer
    StubExe --> Programs
```

**Источники диаграммы**
- [Cargo.toml:10-16](file://Cargo.toml#L10-L16)
- [crates/app/build.rs:1-9](file://crates/app/build.rs#L1-L9)
- [crates/stub/build.rs:1-9](file://crates/stub/build.rs#L1-L9)
- [assets/version-info-build.rs:22-51](file://assets/version-info-build.rs#L22-L51)
- [assets/version-info.rc.in:1-39](file://assets/version-info.rc.in#L1-L39)

## Подробный анализ компонентов

### Алгоритм нормализации версии
Генератор выводит и числовой квад версии, и точечную строку из одной очищенной версии пакета. Пре-релизные идентификаторы вроде `-rc1` обязаны отбрасываться: `rc.exe` принимает только числовые версии.

```mermaid
flowchart TD
    Input["CARGO_PKG_VERSION"] --> SplitDash{"Содержит '-' ?"}
    SplitDash -->|Yes| Base["base = левая часть до '-'"]
    SplitDash -->|No| Base
    Base --> SplitDot["Разбить '.' на части"]
    SplitDot --> Pad["Дополнить '0' минимум до 4 частей"]
    Pad --> Quad["quad = первые 4 через ', '\""]
    Pad --> DotStr["str = первые 4 через '.'"]
    Quad --> EmitQuad["FILEVERSION / PRODUCTVERSION"]
    DotStr --> EmitStr["FileDescription / ProductVersion / OriginalFilename"]
```

**Источники диаграммы**
- [assets/version-info-build.rs:32-39](file://assets/version-info-build.rs#L32-L39)

**Источники раздела**
- [assets/version-info-build.rs:30-40](file://assets/version-info-build.rs#L30-L40)

### Подача данных Проводнику и установщику
Шаблон помещает и `FileVersion`, и `ProductVersion` в блок `StringFileInfo`. Это значит:

- На вкладке «Подробно» в Проводнике колонка `Версия файла` заполнена, а не ограничена голым именем исполняемого файла.
- Windows Installer опрашивает тот же ресурсный блок; `ProductVersion` — обычно именно то значение, которое потребляют установочные интерфейсы и списки удаления.
- `ProductName` равен `qexSwitcher`, а `InternalName` идентифицирует конкретный исполняемый файл (`switch` или `stub`).

Ресурс также задаёт `OriginalFilename` из подставленного имени плюс `.exe`, что может влиять на ассоциации файлов и поведение установщика.

**Источники раздела**
- [assets/version-info.rc.in:13-31](file://assets/version-info.rc.in#L13-L31)

### Профиль с LTO и одной кодоген-юнитом
Глобальный release-профиль применяет две стратегии компилятора, которые напрямую влияют на итоговые бинарники, выпускаемые рядом с заштемпелеванными ресурсами версии:

| Настройка | Значение | Зачем, по записи в манифесте |
|---|---|---|
| `lto` | `fat` | Единый кросс-крейтовый проход Link Time Optimization сокращает дублирующиеся межкрейтовые вызовы. |
| `codegen-units` | `1` | Заставляет использовать одну юнит кодогенерации, чтобы оптимизатор мог устранять дубликаты на всём графе линковки. |

Комментарий в самом репозитории фиксирует наблюдаемый результат: `switch.exe` и `stub.exe` уменьшаются, а релизные сборки длятся дольше интерактивных разработческих. Strip и смена стратегии паник намеренно исключены из этого профиля с явными комментариями, почему от них отказались.

Эти настройки применяются глобально к профилю, а не как override отдельного крейта, поэтому одинаково влияют на всех участников, собираемых в этом профиле. При этом штемпелевание ресурсов, описанное выше, по-прежнему закрыто `#[cfg(windows)]` и отдельными build-скриптами.

```mermaid
flowchart TD
    Profile["[profile.release]"] --> LTO["lto = \"fat\""]
    Profile --> Units["codegen-units = 1"]
    LTO --> Size["Меньшие кросс-крейтовые бинарники"]
    Units --> Size
    LTO --> Time["Более долгая компиляция"]
    Units --> Time
    Size --> Binaries["switch.exe, stub.exe + встроенные ресурсы"]
    Time --> Binaries
```

**Источники диаграммы**
- [Cargo.toml:20-36](file://Cargo.toml#L20-L36)

**Источники раздела**
- [Cargo.toml:20-36](file://Cargo.toml#L20-L36)

### Поверхность обработки ошибок
Генератор для состояний «среда сборки некорректна» использует паники, а не возвращаемые ошибки. Это намеренно: провалившаяся сборка ресурса должна помешать появлению частично сконфигурированного бинарника.

| Условие | Режим отказа | Вероятная причина |
|---|---|---|
| `CARGO_MANIFEST_DIR` отсутствует | Panic при разрешении путей | Вызов не из-под Cargo |
| `CARGO_PKG_VERSION` отсутствует | Panic при нормализации версии | Нет поля версии пакета |
| Шаблон не читается | Panic с путём шаблона | Неверное разрешение относительного пути |
| Выходной каталог недоступен для записи | Panic с разрешённым путём вывода | Ошибка прав или read-only OUT_DIR |
| `embed-resource::compile` падает | Panic с именем бинарника и ошибкой | `rc.exe` отсутствует, битый `.rc` или проблема пути SDK |

**Источники раздела**
- [assets/version-info-build.rs:22-51](file://assets/version-info-build.rs#L22-L51)

## Анализ зависимостей
Цепочка штемпелевания ресурсов опирается на четыре разных слоя: переменные окружения Cargo, манифесты workspace, общий модуль-генератор и Windows-инструментарий ресурсов.

```mermaid
graph TB
    subgraph "Слой workspace"
      WVersion["workspace.package.version"]
      WProfile["[profile.release]<br/>lto + codegen-units"]
    end

    subgraph "Конфигурация крейтов"
      AppManifest["crates/app/Cargo.toml"]
      StubManifest["crates/stub/Cargo.toml"]
    end

    subgraph "Build-скрипты"
      AppBuild["crates/app/build.rs"]
      StubBuild["crates/stub/build.rs"]
      Generator["assets/version-info-build.rs"]
    end

    subgraph "Ассеты ресурсов"
      Template["assets/version-info.rc.in"]
      Icon["crates/ui/icons/icon.ico"]
    end

    subgraph "Инструментарий"
      EmbedLib["crate embed-resource"]
      RC["Windows rc.exe"]
    end

    WVersion --> AppManifest
    WVersion --> StubManifest
    WProfile --> AppManifest
    WProfile --> StubManifest
    AppManifest --> AppBuild
    StubManifest --> StubBuild
    AppBuild --> Generator
    StubBuild --> Generator
    Generator --> Template
    Generator --> Icon
    Generator --> EmbedLib
    EmbedLib --> RC
```

**Источники диаграммы**
- [Cargo.toml:1-40](file://Cargo.toml#L1-L40)
- [crates/app/Cargo.toml:1-25](file://crates/app/Cargo.toml#L1-L25)
- [crates/stub/Cargo.toml:1-18](file://crates/stub/Cargo.toml#L1-L18)
- [assets/version-info-build.rs:1-51](file://assets/version-info-build.rs#L1-L51)

### Наблюдения о связности
- **Высокая связность (cohesion)**: вся подстановка метаданных живёт в одном модуле-генераторе; ни один build-скрипт не дублирует нормализацию версии.
- **Условная связанность**: каждое Windows-специфичное замечание — `include!`, вызов `embed` и зависимость `embed-resource` — защищено `#[cfg(windows)]`.
- **Внешняя связанность**: `embed-resource::compile` предполагает, что `rc.exe` есть в текущем PATH или в инструментарии, который крейт сам найдёт. Директивы пересборки генератора делают такой сбой видимым сразу на сборке, а не в рантайме.
- **Потенциальный риск циклов**: отсутствует. Build-скрипты подключают генератор текстуально; Cargo-импортов между ними нет.

**Источники раздела**
- [crates/app/build.rs:1-9](file://crates/app/build.rs#L1-L9)
- [crates/stub/build.rs:1-9](file://crates/stub/build.rs#L1-L9)
- [assets/version-info-build.rs:1-51](file://assets/version-info-build.rs#L1-L51)

## Вопросы производительности
В этой подсистеме два независимых решения по производительности.

### Генерация ресурса версии
Генератор делает лёгкий I/O один раз на цель:

1. Один раз перечитывает шаблон.
2. Делит и склеивает сегменты версии.
3. Ровно один раз пишет `.rc`-файл.
4. Один раз вызывает системный ресурсный компилятор.

Его директивы пересборки означают, что последующие сборки ничего не делают, пока не изменились `build.rs`, шаблон или иконка. Кэш-каталог или сверка хэшей не реализованы — при таком объёме работы это приемлемо.

### Оптимизация release
Глобальный release-профиль увеличивает время сборки ради измеримой выгоды в размере бинарников. Для постоянно работающего трей-приложения, распространяемого через Windows Installer, — это осознанный компромисс. Профиль не трогает стратегию паник, вырезание символов и opt-level сверх дефолтов, подразумеваемых `release`.

[Источники не нужны: раздел даёт общие рекомендации]

## Руководство по устранению неполадок

### `switch.exe` и `stub.exe` не показывают версию в Проводнике
Проверьте, удалось ли встроить ресурсный блок:

- Убедитесь, что Cargo задаёт `CARGO_PKG_VERSION`. При сборке workspace из корневого манифеста значение приходит из `workspace.package.version`.
- Проверьте, что сборка идёт под `cfg(windows)`. Если генератор подключён условно, но Cargo вызван без Windows-метаданных, блок версии не появится.
- Убедитесь, что путь шаблона разрешается относительно папки крейта, а не корня репозитория. Генератор вычисляет его через `CARGO_MANIFEST_DIR`, поэтому неожиданная рабочая директория не должна влиять.
- Проверьте наличие `crates/ui/icons/icon.ico`; нечитаемость вызывает ранний panic вместо частичного ресурса.

**Источники раздела**
- [assets/version-info-build.rs:22-31](file://assets/version-info-build.rs#L22-L31)
- [crates/app/build.rs:1-9](file://crates/app/build.rs#L1-L9)
- [crates/stub/build.rs:1-9](file://crates/stub/build.rs#L1-L9)

### `rc.exe` не найден или компиляция ресурса падает
Генератор вызывает `embed_resource::compile(...)` с `manifest_optional()`. Обычно это указывает на проблему настройки инструментария:

- Ресурсный компилятор Windows SDK недоступен.
- Среда сборки изменена так, что `PATH` не содержит ожидаемого bin-каталога SDK.
- Повреждённый или пустой `.rc`, записанный в `OUT_DIR`.
- Некорректный литерал в шаблоне ресурса, из-за чего `rc.exe` отвергает вход.

**Источники раздела**
- [assets/version-info-build.rs:45-51](file://assets/version-info-build.rs#L45-L51)

### Установленная версия отличается от версии в репозитории
`FileVersion` и `ProductVersion` обе происходят из одного точечного преобразования `CARGO_PKG_VERSION` без пре-релизного суффикса. Если после установки MSI версии разошлись, проверьте:

- Изменилась ли версия уровня workspace.
- Затронутые исполняемые файлы пересобраны с обновлёнными метаданными workspace.
- Не закешировал ли Windows Installer старый артефакт.
- Не выбрала ли команда сборки другой крейт, чей манифест переопределяет версию workspace.

**Источники раздела**
- [assets/version-info-build.rs:32-39](file://assets/version-info-build.rs#L32-L39)
- [assets/version-info.rc.in:13-31](file://assets/version-info.rc.in#L13-L31)
- [Cargo.toml:10-16](file://Cargo.toml#L10-L16)

### Долгая релизная сборка
`lto = "fat"` вместе с `codegen-units = 1` намеренно медленнее параллельной кодогенерации. Ожидайте более долгих релизных сборок `switch.exe` и `stub.exe` по сравнению с инкрементальными разработческими.

**Источники раздела**
- [Cargo.toml:20-36](file://Cargo.toml#L20-L36)

## Заключение
Проект централизует Windows-метаданные продукта в одном генераторе и одном шаблоне и подаёт их в `switch.exe` и `stub.exe` через идентичные build-скрипты. Поскольку `FileVersion` и `ProductVersion` берутся из одной нормализованной версии пакета, Проводник и Windows Installer видят согласованные редактируемые строки, а авторитетным источником остаётся одно поле Cargo workspace.

Генерация ресурса намеренно явная и fail-fast. Когда метаданные неполны или Windows SDK-инструментарий недоступен, сборка падает до появления бинарника без блока версии. Сопутствующий release-профиль оптимизирует итоговые бинарники независимо от штемпелевания ресурсов, обменивая более долгую линковку на меньшие, свободные от дубликатов исполняемые файлы — что подходит трей-приложению.
