# Конвейер сборки сайта и документации

<cite>
**Файлы, на которые ссылается этот документ**
- [.github/workflows/pages.yml](file://.github/workflows/pages.yml)
- [site/package.json](file://site/package.json)
- [site/scripts/build.mjs](file://site/scripts/build.mjs)
- [site/scripts/check.mjs](file://site/scripts/check.mjs)
- [site/scripts/serve.mjs](file://site/scripts/serve.mjs)
- [site/scripts/generate-brand.mjs](file://site/scripts/generate-brand.mjs)
- [site/.htmlvalidate.json](file://site/.htmlvalidate.json)
- [site/src/input.css](file://site/src/input.css)
- [site/index.html](file://site/index.html)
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

`site/` — это чисто статическая презентационная страница проекта QEX switcher, собранная средствами Node.js. GitHub Pages публикует её каталог `site/dist` через `.github/workflows/pages.yml`. Сайт не поставляет сервер выполнения: он состоит из `index.html`, CSS на базе Tailwind, небольшого клиентского JavaScript, файлов шрифтов и стандартных веб-метаданных.

Три особенности поведения заслуживают внимания прежде всего:

- Единственная зафиксированная в Git точка входа таблицы стилей — `site/src/input.css`; файл `site/assets/styles.css` появляется после сборки, но игнорируется Git.
- Сборка внедряет параметр запроса `?v=`, вычисленный из SHA-256 стилей, поэтому правка `input.css` инвалидирует кэшированную таблицу стилей без правки HTML.
- CI выполняет `npm ci` внутри `site/`, затем `npm run build` и `npm run check`. Упавшая проверка прерывает рабочий процесс до развёртывания.

## Структура проекта

```mermaid
graph TB
    Source["Зафиксированные в Git исходники сайта"] --> Index["site/index.html"]
    Source --> Styles["site/src/input.css"]
    Source --> Scripts["npm-скрипты сайта"]
    Source --> Metadata["sitemap.xml / manifest.webmanifest / robots.txt"]
    Source --> ClientJS["site/assets/site.js"]
    Source --> FontLicenses["fonts/*-OFL.txt"]
    GitIgnore["site/.gitignore"] -. игнорирует .-> Dist["site/dist"]
    GitIgnore -. игнорирует .-> StylesCSS["assets/styles.css"]
    GitIgnore -. игнорирует .-> Fonts["assets/fonts/*.woff2"]
    DevServer["scripts/serve.mjs"] -. читает источник напрямую .-> Index
    DevServer -. читает источник напрямую .-> ClientJS
    Build["scripts/build.mjs"] --> Dist
    Check["scripts/check.mjs"] --> Dist
    Check --> HtmlValidate["конфигурация html-validate"]
    CIBuild[".github/workflows/pages.yml"] --> NPMInstall["npm ci в site/"]
    CIBuild --> Build
    CIBuild --> Check
    CIBuild --> Pages["actions/upload-pages-artifact → dist/"]
```

**Источники диаграммы**
- [.github/workflows/pages.yml:1-66](file://.github/workflows/pages.yml#L1-L64)
- [site/scripts/build.mjs:1-75](file://site/scripts/build.mjs#L1-L75)
- [site/scripts/check.mjs:1-84](file://site/scripts/check.mjs#L1-L84)
- [site/scripts/serve.mjs:1-48](file://site/scripts/serve.mjs#L1-L48)
- [site/.gitignore:1-5](file://site/.gitignore#L1-L5)

### Раскладка исходников

| Расположение | Назначение |
|---|---|
| `site/index.html` | Одностраничная презентация; все ссылки `<link>` / `<script>` разрешаются относительно `site/`. |
| `site/src/input.css` | Точка входа Tailwind v4: импортирует фирменные токены, описания шрифтов, базовый слой и компонентные стили. |
| `site/assets/site.js` | Браузерный код: демонстрационный перекодировщик, появление секций при прокрутке и логика раскрытия FAQ. |
| `site/assets/fonts/*-OFL.txt` | Обязательные файлы лицензий шрифтов, копируемые в assets при разработке; сами файлы woff2 — артефакты сборки, исключаемые из Git. |
| `site/sitemap.xml` | Объявляет опубликованный URL главной страницы и дату последнего изменения. |
| `site/manifest.webmanifest` | Объявляет метаданные PWA: значки, область действия, цвет темы и цвет фона. |
| `site/robots.txt` | Разрешает всех поисковых пауков и ссылается на URL карты сайта. |
| `site/.htmlvalidate.json` | Расширяет рекомендуемый набор правил и настраивает правила inline-стилей, булевых атрибутов, допустимого содержимого, SRI и порядка заголовков. |
| `site/package.json` | Объявляет `"type": "module"` и `devDependencies`: Tailwind CLI, html-validate, Sharp и пакеты вариативных шрифтов. |
| `site/package-lock.json` | Детерминированная база установки; используется как ключ кэша зависимостей. |
| `site/.gitignore` | Исключает `node_modules/`, `.tmp/`, `dist/`, генерируемый `assets/styles.css` и скопированные `assets/fonts/*.woff2`. |

**Источники раздела**
- [site/package.json:1-19](file://site/package.json#L1-L19)
- [site/.gitignore:1-5](file://site/.gitignore#L1-L5)
- [site/.htmlvalidate.json:1-10](file://site/.htmlvalidate.json#L1-L10)
- [site/sitemap.xml:1-8](file://site/sitemap.xml#L1-L8)
- [site/manifest.webmanifest:1-15](file://site/manifest.webmanifest#L1-L15)
- [site/robots.txt:1-4](file://site/robots.txt#L1-L4)
- [site/src/input.css:1-60](file://site/src/input.css#L1-L60)
- [site/index.html:1-80](file://site/index.html#L1-L80)

## Основные компоненты

В сайте пять взаимодействующих частей:

| Компонент | Роль |
|---|---|
| `scripts/serve.mjs` | Локальный HTTP-сервер, читающий `site/` напрямую на loopback-адресе; полезен при разработке без сборки. |
| `scripts/build.mjs` | Компилирует CSS, копирует шрифты и лицензии, хеширует вывод, пишет `site/dist/` с внедрённой строкой запроса для стилей. |
| `scripts/check.mjs` | Проверяет собранные артефакты, валидность HTML, относительные ссылки, наличие обязательных шрифтов, завершающие переводы строк и запрещённые пути. |
| `scripts/generate-brand.mjs` | Растризует PNG-значки из геометрического SVG-фавикона с помощью Sharp. |
| `index.html` плюс `site/assets/site.js` | Только статическая разметка и лёгкая клиентская демо-логика. |

**Источники раздела**
- [site/scripts/serve.mjs:1-48](file://site/scripts/serve.mjs#L1-L48)
- [site/scripts/build.mjs:1-75](file://site/scripts/build.mjs#L1-L75)
- [site/scripts/check.mjs:1-84](file://site/scripts/check.mjs#L1-L84)
- [site/scripts/generate-brand.mjs:1-24](file://site/scripts/generate-brand.mjs#L1-L24)

## Обзор архитектуры

```mermaid
sequenceDiagram
    participant Author as "Разработчик"
    participant NPM as "npm run build"
    participant Build as "scripts/build.mjs"
    participant Tailwind as "@tailwindcss/cli"
    participant FS as "Файловая система"
    participant Check as "scripts/check.mjs"
    participant CI as ".github/workflows/pages.yml"
    participant Pages as "GitHub Pages"

    Author->>NPM: "npm run build"
    NPM->>Build: "node scripts/build.mjs"
    Build->>FS: "Создать или очистить dist/"
    Build->>Tailwind: "Скомпилировать src/input.css в assets/styles.css"
    Tailwind-->>FS: "Записать минифицированный CSS"
    Build->>FS: "Скопировать нужные подмножества woff2"
    Build->>FS: "Скопировать файлы лицензий OFL"
    Build->>FS: "Посчитать SHA-256 для styles.css"
    Build->>FS: "Записать index.html со строкой запроса ?v="
    Build->>FS: "Скопировать manifest.webmanifest, robots.txt, sitemap.xml"
    Author->>NPM: "npm run check"
    NPM->>Check: "Проверить dist/, ссылки, шрифты, переводы строк"
    Check-->>Author: "Код выхода: успех или провал"
    CI->>NPM: "npm ci"
    CI->>NPM: "npm run build"
    CI->>NPM: "npm run check"
    CI->>Pages: "Загрузить pages-артефакт из site/dist"
```

**Источники диаграммы**
- [.github/workflows/pages.yml:1-66](file://.github/workflows/pages.yml#L1-L64)
- [site/scripts/build.mjs:20-75](file://site/scripts/build.mjs#L20-L75)
- [site/scripts/check.mjs:24-84](file://site/scripts/check.mjs#L24-L84)

### Итог потока сборки

1. `scripts/build.mjs` находит бинарные точки входа пакетов через их `package.json`, поэтому не зависит от особенностей `npx` на разных платформах.
2. Tailwind компилирует `src/input.css` в `assets/styles.css` с минификацией.
3. Вариативные файлы woff2 для кириллицы и латиницы выбираются из каталога `files/` каждого шрифтового пакета; не подходящие варианты остаются неиспользованными.
4. Оба файла `LICENSE` копируются под именами `*-OFL.txt`.
5. 12-символьная строчная приставка SHA-256 добавляется к `href` таблицы стилей как `?v=`.
6. В `dist/` попадают только файлы `.html`, выбранные корневые файлы метаданных и всё дерево `assets/` целиком.

**Источники раздела**
- [site/scripts/build.mjs:10-75](file://site/scripts/build.mjs#L10-L75)
- [site/src/input.css:1-60](file://site/src/input.css#L1-L60)

## Подробный анализ компонентов

### Рабочий процесс GitHub Actions

`.github/workflows/pages.yml` объявляет `Deploy presentation site` и определяет две задачи, `build` и `deploy`, под одним общим блоком `permissions:` с правами `contents: read`, `pages: write` и `id-token: write`. Группа одновременности `pages` предотвращает параллельную загрузку артефактов, позволяя уже запущенным выполнениям остаться активными, а не быть отменёнными.

#### Политика триггеров

| Вид триггера | Когда срабатывает |
|---|---|
| `push` | При пушах в `master`, в `feat/site-landing` или в любую ветку, соответствующую шаблону `release/**`. |
| `workflow_dispatch` | Всякий раз, когда сопровождающий вручную запускает рабочий процесс во вкладке Actions. |

Список `on.push.branches` содержит три элемента:

- `master` — ветка по умолчанию; собирает и разворачивает.
- `feat/site-landing` — staging-ветка для предпросмотра сайта перед слиянием. Задача сборки здесь тоже запускается, хотя права развёртывания ограничены веткой по умолчанию. Её назначение — проверить, что подготовленные изменения проходят `npm ci`, `npm run build` и `npm run check`, производя корректный артефакт без публикации. После слияния этой ветки в `master` запись `feat/site-landing` больше не нужна и должна быть удалена из списка веток.
- `release/**` — каждая ветка с префиксом release запускает те же шаги сборки и проверки, поддерживая снимки документации по релизам.

#### Задача build

Задача `build` выполняется на `ubuntu-latest`, задаёт `timeout-minutes: 15`, получает репозиторий (checkout), устанавливает Node.js 22 с кэшированием npm по `site/package-lock.json`, затем выполняет три команды в `working-directory: site`: `npm ci --no-audit --no-fund`, `npm run build` и `npm run check`. После этого она настраивает GitHub Pages и загружает `site/dist` как upload-pages-artifact. Поскольку все предыдущие команды выполняются последовательно и останавливают задачу при ошибке, сломанная сборка никогда не приводит к загрузке устаревшего артефакта.

#### Задача deploy

Задача `deploy` зависит от `build`, нацелена на окружение `github-pages` (его URL публикуется через `${{ steps.deployment.outputs.page_url }}`) и выполняет `actions/deploy-pages@v4`. Она несёт явный условный страж:

```yaml
if: github.ref == 'refs/heads/master' || startsWith(github.ref, 'refs/heads/release/')
```

Без этого условия пуш в `feat/site-landing` дошёл бы до шага `deploy`, столкнулся бы с правилом защиты окружения `github-pages`, разрешающим публикацию только в ветке по умолчанию, и упал бы красным крестом на фактически пустом шаге. Выражение `if` полностью отключает задачу для не развёртываемых ссылок, поэтому рабочие процессы в feature-ветках всё равно завершаются успешно и дают полезный артефакт, даже когда развёртывание пропущено. В сочетании с `cancel-in-progress: false` параллельные работы в разных ветках не отменяют друг друга.

```mermaid
flowchart TD
    Push["Пуш в master / feat/site-landing / release/**"] --> Dispatch["Или workflow_dispatch"]
    Push --> Build["задача build"]
    Dispatch --> Build
    Build --> CI["npm ci в site/"]
    CI --> Bld["npm run build"]
    Bld --> Chk["npm run check"]
    Chk --> Upload["Загрузить артефакт site/dist"]
    Upload --> Deploy["задача deploy"]
    Deploy --> BranchCheck{"Ссылка равна master<br/>или начинается с refs/heads/release/?"}
    BranchCheck -->|Yes| Pages["Развернуть через actions/deploy-pages@v4"]
    BranchCheck -->|No| Skip["Молча пропустить деплой; артефакт остаётся доступным"]
```

**Источники диаграммы**
- [.github/workflows/pages.yml:1-66](file://.github/workflows/pages.yml#L1-L64)

**Источники раздела**
- [.github/workflows/pages.yml:1-66](file://.github/workflows/pages.yml#L1-L64)

### Скрипты и точки входа

`site/package.json` объявляет четыре скрипта при семантике модулей, совместимой с CommonJS, потому что файл задаёт `"type": "module"`.

| Скрипт | Команда | Основная ответственность |
|---|---|---|
| `dev` | `node scripts/serve.mjs` | Запустить dev-сервер на loopback-адресе, обслуживающий корень репозитория. |
| `build` | `node scripts/build.mjs` | Произвести полное пригодное к публикации дерево `dist/`. |
| `check` | `node scripts/check.mjs` | Требовать наличия сборки, исправности ссылок, шрифтов и форматирования. |
| `brand` | `node scripts/generate-brand.mjs` | Растрить `assets/favicon.svg` в четыре размера, на которые ссылается манифест. |

Пакет определяет только `devDependencies`; продуктовых зависимостей нет, конфигурации PostCSS тоже.

**Источники раздела**
- [site/package.json:1-19](file://site/package.json#L1-L19)

### Сервер разработки

`scripts/serve.mjs` создаёт обычный HTTP-сервер Node.js, привязанный к `127.0.0.1`. Его фактическое поведение:

- Порт берётся из `PORT` со значением по умолчанию `4174`.
- Запросы от корня, оканчивающиеся на `/`, разрешаются в `index.html`.
- Запросы без расширения получают `.html` перед поиском файла.
- Пути вне корня `site/` возвращают `404`.
- Каждый ответ использует `Cache-Control: no-store`.
- MIME-типы выбираются из фиксированной таблицы расширений, включающей `.webmanifest`, `.xml`, `.svg`, `.woff2` и расширения изображений.

Сервер подходит для правки `index.html`, `site/assets/site.js`, `site/src/input.css` и файлов ассетов. Он не компилирует CSS автоматически, поэтому изменения стилей требуют либо повторного запуска скрипта сборки, либо просмотра страницы после `npm run build`.

```mermaid
flowchart TD
    Request["Входящий HTTP-запрос"] --> Parse["Разобрать URL и нормализовать путь"]
    Parse --> TrailingSlash{"Путь заканчивается на '/'?"}
    TrailingSlash -->|Yes| AppendIndex["Добавить 'index.html'"]
    TrailingSlash -->|No| HasExt{"Есть известное расширение файла?"}
    AppendIndex --> HasExt
    HasExt -->|No| AppendHTML["Добавить '.html'"]
    HasExt -->|Yes| Lookup
    AppendHTML --> Lookup["Вычислить абсолютный путь внутри site/"]
    Lookup --> InsideRoot{"Внутри корня и обычный файл?"}
    InsideRoot -->|No| NotFound["Вернуть 404"]
    InsideRoot -->|Yes| Headers["Установить MIME-тип и Cache-Control: no-store"]
    Headers --> Stream["Направить поток файла в ответ"]
```

**Источники диаграммы**
- [site/scripts/serve.mjs:1-48](file://site/scripts/serve.mjs#L1-L48)

**Источники раздела**
- [site/scripts/serve.mjs:1-48](file://site/scripts/serve.mjs#L1-L48)

### Скрипт сборки

`scripts/build.mjs` выполняет шесть упорядоченных фаз.

#### Фаза 1 — Разрешение бинарных точек входа

Вместо предположения о доступности `npx` в Windows скрипт разрешает `${packageName}/package.json` и выбирает первую бинарную цель из этого манифеста. Это применяется и к `@tailwindcss/cli`, и к `html-validate`.

#### Фаза 2 — Компиляция Tailwind

Tailwind компилирует `site/src/input.css` в `site/assets/styles.css` с минификацией. Сгенерированный файл намеренно исключён из Git; его нужно перегенерировать перед публикацией.

#### Фаза 3 — Подмножества шрифтов и лицензии

Скрипт ожидает, что `node_modules/@fontsource-variable/onest/files` и `node_modules/@fontsource-variable/unbounded/files` содержат варианты woff2. Копируются только имена файлов, содержащие `cyrillic` или `latin`. Затем верхнеуровневый `LICENSE` каждого пакета копируется рядом со шрифтами как `onest-OFL.txt` или `unbounded-OFL.txt`.

Это соответствует `site/src/input.css`, где объявлены четыре описания `@font-face`, загружающие ровно эти четыре варианта.

#### Фаза 4 – Внедрение хеша таблицы стилей

Убедившись, что сгенерированная таблица стилей заканчивается переводом строки, скрипт считает полное значение SHA-256 и берёт первые двенадцать шестнадцатеричных символов. Это значение внедряется в скомпилированный HTML как параметр `?v=`, добавленный к исходному пути `./assets/styles.css`.

Поскольку параметр включается дословно, браузеры считают каждую отличную таблицу стилей отдельным ключом кэша. Правка исходника стилей перегенерирует параметр при следующей сборке без ручных правок HTML.

#### Фаза 5 – Перезапись HTML

Преобразуются только файлы с окончанием `.html`. Преобразование заменяет каждую ссылку `./assets/styles.css` на тот же путь с параметром версии. Весь остальной HTML пишется без изменений.

#### Фаза 6 – Сборка дерева вывода

Опубликованное дерево содержит:

| Шаблон пути | Правило |
|---|---|
| `*.html` | Копируются с внедрением параметра запроса для таблицы стилей. |
| `manifest.webmanifest` | Копируется дословно. |
| `robots.txt` | Копируется дословно. |
| `sitemap.xml` | Копируется дословно. |
| `.nojekyll` | Записывается пустым, чтобы отключить обработку Jekyll. |
| `CNAME` | Копируется, если присутствует. |
| `assets/*` | Рекурсивно копируется из исходников, включая генерируемый `styles.css`, скопированные шрифты и `site.js`. |

Любая будущая HTML-страница, положенная прямо в `site/`, автоматически включится в этот конвейер.

```mermaid
flowchart TD
    Start(["build.mjs"]) --> Clean["Удалить styles.css и dist/"]
    Clean --> Tailwind["Запустить @tailwindcss/cli для src/input.css"]
    Tailwind --> Fonts["Найти woff2-варианты в @fontsource-*/files"]
    Fonts --> CopyFonts["Скопировать подмножества cyrillic и latin"]
    CopyFonts --> CopyLicense["Скопировать LICENSE как *-OFL.txt"]
    CopyLicense --> Hash["SHA-256 сгенерированного styles.css"]
    Hash --> Transform["Переписать href './assets/styles.css' с ?v="]
    Transform --> WriteDist["Записать .html, метаданные и assets в dist/"]
    WriteDist --> End(["Пригодный к публикации site/dist"])
```

**Источники диаграммы**
- [site/scripts/build.mjs:20-75](file://site/scripts/build.mjs#L20-L75)

**Источники раздела**
- [site/scripts/build.mjs:1-75](file://site/scripts/build.mjs#L1-L75)
- [site/src/input.css:1-60](file://site/src/input.css#L1-L60)

### Скрипт проверок

`npm run check` последовательно требует выполнения этих условий:

1. **Поиск страниц.** Собираются все `.html` в `site/`. Если ни одного нет, процесс завершается с ошибкой.
2. **Наличие собранных артефактов.** Для каждой найденной страницы плюс `dist/assets/styles.css` соответствующая запись в `dist/` обязана существовать.
3. **Запрещённые node modules.** Если `dist/node_modules` существует, проверка немедленно падает.
4. **Валидация HTML.** Все найденные `.html` передаются в html-validate с конфигурацией из `site/.htmlvalidate.json`.
5. **Проверка относительных ресурсов.** Извлекаются каждый атрибут `src="./..."` и `href="./..."`, отбрасываются запрос и фрагмент, результат проверяется на файловой системе. Отсутствующие цели накапливаются и сообщаются разом как ошибки.
6. **Обязательные шрифты.** Ровно четыре конкретных базовых имени woff2 должны существовать под `assets/fonts/`. Их отсутствие попадает в список отсутствующих файлов, а не путается с HTML-ссылками.
7. **Политика завершающего перевода строки.** Скрипт обходит весь корень репозитория, исключая `node_modules`, `.tmp` и `dist`. Каждый файл с расширением `.html`, `.css`, `.js`, `.mjs`, `.json`, `.xml`, `.txt`, `.webmanifest` или `.svg` обязан заканчиваться переводом строки, если только он не пуст.

Проверка сознательно работает с уже собранным содержимым `dist/`, поэтому разработчики могут один раз выполнить `npm run build` и запускать дополнительные проверки независимо в рамках одного вызова рабочего процесса.

**Источники раздела**
- [site/scripts/check.mjs:1-84](file://site/scripts/check.mjs#L1-L84)
- [site/.htmlvalidate.json:1-10](file://site/.htmlvalidate.json#L1-L10)

### Генератор фирменных иконок

`scripts/generate-brand.mjs` считает `assets/favicon.svg` каноническим источником геометрии. Для каждого размера из `[96, 180, 192, 512]` он вызывает Sharp с `density: 384` и приводит результат к квадратному PNG перед записью под `site/assets/`.

Документированный замысел: вывод геометрического SVG должен оставаться одинаковым в Windows и CI, а более крупное изображение предпросмотра для соцсетей следует вместо этого создавать отдельно из снимка hero-секции, чтобы типографика и вёрстка совпадали с живой страницей.

Манифест требует `icon-192.png` и `icon-512.png`; генератор также выпускает меньшие размеры, нужные в других местах.

**Источники раздела**
- [site/scripts/generate-brand.mjs:1-24](file://site/scripts/generate-brand.mjs#L1-L24)
- [site/manifest.webmanifest:1-15](file://site/manifest.webmanifest#L1-L15)

### Презентационные ассеты

`index.html` загружает:

- `./assets/styles.css`
- `./assets/favicon.svg`
- `./assets/icon-180.png`
- `./manifest.webmanifest`
- `./assets/site.js`

Его метаданные Open Graph и Twitter указывают на `https://switcher.qex.su/` и ссылаются на размещённый `og-image.png` в `assets/`. Schema.org JSON-LD описывает проект как бесплатную утилиту для Windows под лицензией MIT, со ссылкой на исходный репозиторий и страницу последнего релиза.

`site/assets/site.js` реализует:

- Двунаправленную карту пар латинских и кириллических символов, зеркальную таблице перекодировки настольного ядра.
- Замена текста с учётом выделения или последнего слова.
- Отслеживание серии нажатий Shift-комбинации, имитирующее распознавание `LShift + RShift` в программе.
- Классы визуальной обратной связи, такие как `is-recoded`, и переключение нажатого состояния.
- Привязку демо: поле перекодировки, элемент статуса, кнопка и оба колпачка Shift.

Поскольку демо-данные лежат в клиентском JavaScript, добавление или изменение пар влияет на презентацию независимо от Rust-крейта.

**Источники раздела**
- [site/index.html:1-80](file://site/index.html#L1-L80)
- [site/assets/site.js:1-120](file://site/assets/site.js#L1-L120)

## Анализ зависимостей

```mermaid
graph LR
    NPMConfig["site/package.json"] --> Tailwind["@tailwindcss/cli"]
    NPMConfig --> HTMLValidate["html-validate"]
    NPMConfig --> OneVar["@fontsource-variable/onest"]
    NPMConfig --> UnboundVar["@fontsource-variable/unbounded"]
    NPMConfig --> Sharp["sharp"]
    BuildScript["scripts/build.mjs"] --> Tailwind
    BuildScript --> OneVar
    BuildScript --> UnboundVar
    CheckScript["scripts/check.mjs"] --> HTMLValidate
    GenerateBrand["scripts/generate-brand.mjs"] --> Sharp
    InputCSS["site/src/input.css"] --> OneFont["onest-*-normal.woff2"]
    InputCSS --> UnboundFont["unbounded-*-normal.woff2"]
    BuildOutput["site/dist"] --> GeneratedCSS["assets/styles.css?v=<hash>"]
    BuildOutput --> Manifest["manifest.webmanifest"]
    BuildOutput --> Robots["robots.txt"]
    BuildOutput --> Sitemap["sitemap.xml"]
    BuildOutput --> SiteJS["assets/site.js"]
```

**Источники диаграммы**
- [site/package.json:1-19](file://site/package.json#L1-L19)
- [site/scripts/build.mjs:1-75](file://site/scripts/build.mjs#L1-L75)
- [site/scripts/check.mjs:1-84](file://site/scripts/check.mjs#L1-L84)
- [site/scripts/generate-brand.mjs:1-24](file://site/scripts/generate-brand.mjs#L1-L24)
- [site/src/input.css:1-60](file://site/src/input.css#L1-L60)

Циклических импортов между npm-скриптами нет. Они не разделяют изменяемое состояние, кроме общей папки-корня `site/` и создаваемого каталога `site/dist/`. Единственная прямая связность между скриптами — общее ожидание расположения пакетов и путь к генерируемому `assets/styles.css`.

CI зависит от двух вышележащих слоёв:

- лок-файл `site/package-lock.json` и `cache-dependency-path: site/package-lock.json`;
- точный порядок npm-команд, выполняемых в `build` и `check`, обе запускаются в `working-directory: site`.

**Источники раздела**
- [site/package.json:1-19](file://site/package.json#L1-L19)
- [.github/workflows/pages.yml:1-66](file://.github/workflows/pages.yml#L1-L64)

## Вопросы производительности

Конвейер спроектирован ради детерминированной производительности маленького сайта, а не скорости инкрементальной пересборки.

| Поведение | Следствие |
|---|---|
| `rmSync(dist, { recursive: true })` | Каждая сборка создаёт чистый выходной каталог. Частично устаревшая сборка не может остаться на месте. |
| Полный SHA-256 по сгенерированному CSS | Хешируется вся таблица стилей независимо от того, какие правила изменились. Это ставит надёжность сброса кэша выше оптимизации частичного хеширования. |
| `createReadStream` в dev-сервере | Ответы с ассетами стримятся прямо в сокет без буферизации всего файла. |
| Нет шаблонизатора | HTML читается как текст, один раз заменяется и записывается обратно. |
| Минифицированный CSS | Публикуемый размер не включает комментарии и пробелы Tailwind. |
| Заранее отобранные варианты woff2 | В `assets/fonts/` копируются только подмножества для кириллицы и латиницы, поэтому полное содержимое шрифтовых пакетов в публикацию не попадает. |
| Настройка одновременности `commit-in-progress: false` | Отменённые выполнения рабочего процесса не перехватывают соседние запуски в других ветках, поэтому предпросмотры в `feat/site-landing` безопасно наблюдать. |

Если будущие сборки добавят много HTML-страниц, и `check.mjs`, и `build.mjs` обходят весь корень сайта полностью. На этот случай однократный скан `.html` в каждом скрипте позволил бы не повторять обход каталога.

[Источники не нужны: раздел даёт общие рекомендации]

## Руководство по устранению неполадок

### `npm run build` сообщает, что пакет шрифтов не найден

Скрипт сборки бросает ошибку, если `node_modules/@fontsource-variable/onest/files` или аналогичный каталог unbounded не существует. Установите зависимости внутри каталога `site/` перед сборкой:

```bash
cd site
npm ci
npm run build
```

Если подмножество одного языка отсутствует, но пакет на месте, убедитесь, что имя файла всё ещё содержит `cyrillic` или `latin`. Фильтр учитывает регистр.

**Источники раздела**
- [site/scripts/build.mjs:38-52](file://site/scripts/build.mjs#L38-L52)

### Стили изменились, но браузер по-прежнему показывает старый CSS

Убедитесь, что после правки `site/src/input.css` был запущен `npm run build`. Затем проверьте, что собранный URL содержит параметр версии, например `./assets/styles.css?v=...`. Если браузер агрессивно кэширует, очистите хранилище сайта или откройте окно инкогнито.

**Источники раздела**
- [site/scripts/build.mjs:54-68](file://site/scripts/build.mjs#L54-L68)

### `npm run check` завершается, не успев сообщить подробности

Несколько проверок выходят немедленно:

- Не найдено ни одного `.html`-файла.
- Отсутствует обязательная запись в `dist/`.
- Существует `dist/node_modules`.
- Отсутствует сгенерированный CSS.
- Отсутствует обязательное базовое имя шрифта.
- Отслеживаемый текстовый файл не заканчивается переводом строки.

Сканирование HTML-ссылок накапливает отсутствующие URL и сообщает их вместе, тогда как отказы по шрифтам и переводам строк завершают процесс раньше.

**Источники раздела**
- [site/scripts/check.mjs:14-84](file://site/scripts/check.mjs#L14-L84)

### Проверка ссылок проходит локально, но падает после переименования ресурса

Проверщик ссылок отбрасывает и строку запроса, и фрагмент перед проверкой существования. Ссылка вида `./assets/image.png?v=1` поэтому проверяет `./assets/image.png`. Переименование или перемещение базового ассета ломает такую форму немедленно.

**Источники раздела**
- [site/scripts/check.mjs:38-46](file://site/scripts/check.mjs#L38-L46)

### Не удаётся найти точку входа Tailwind CLI в Windows

И скрипт сборки, и скрипт проверок находят бинарные файлы, разрешая каталог пакета и читая его поле `bin`. Они не зависят от разрешения путей оболочкой. Если бинарник CLI был удалён из установленного пакета, переустановите зависимости и повторите попытку.

**Источники раздела**
- [site/scripts/build.mjs:17-24](file://site/scripts/build.mjs#L17-L24)
- [site/scripts/check.mjs:14-22](file://site/scripts/check.mjs#L14-L22)

### Сборка `feat/site-landing` проходит, но деплой оказывается пропущен

Это ожидаемо. Задача `deploy` несёт страж `if: github.ref == 'refs/heads/master' || startsWith(github.ref, 'refs/heads/release/')`. Feature-ветки вроде `feat/site-landing` не удовлетворяют ни одному условию, поэтому задача пропускается ещё до ограничения окружения `github-pages`. Без стража шаг выглядел бы как падение с красным крестом вместо молчаливого пропуска. Задача `build` при этом выполняется полностью, так что артефакты и логи `site/dist` доступны для проверки; именно ограничение ветки развёртывания делает ранний пропуск необходимым.

**Источники раздела**
- [.github/workflows/pages.yml:36-66](file://.github/workflows/pages.yml#L36-L64)

### Сборка GitHub Pages падает, хотя локальные проверки проходят

CI изолированно устанавливает зависимости через `npm ci`, затем собирает и проверяет внутри `site/` на Ubuntu. Убедитесь, что `npm ci --no-audit --no-fund` там завершается успешно, особенно если после ручной правки `package-lock.json` возник дрейф лок-файла. Также убедитесь, что `dist/` никогда не коммитится, поскольку CI всегда пересобирает его.

**Источники раздела**
- [.github/workflows/pages.yml:12-52](file://.github/workflows/pages.yml#L12-L52)

### Jekyll неожиданно обрабатывает сайт

Скрипт сборки записывает пустой `.nojekyll` в `site/dist` до копирования ассетов и HTML. Это мешает GitHub Pages пытаться рендерить каталог как сайт на Jekyll. Не удаляйте этот файл и не переопределяйте настроенный каталог сборки страниц иначе как `site/dist`.

**Источники раздела**
- [site/scripts/build.mjs:69-75](file://site/scripts/build.mjs#L69-L75)
- [.github/workflows/pages.yml:39-46](file://.github/workflows/pages.yml#L39-L46)

### `generate-brand.mjs` падает, потому что Sharp недоступен

Sharp объявлен как зависимость для разработки. Установите его явно в рабочем каталоге `site/`. Генератору также нужен `site/assets/favicon.svg`; если этот файл отсутствует, Sharp упадёт при растеризации запрошенных размеров.

**Источники раздела**
- [site/scripts/generate-brand.mjs:1-24](file://site/scripts/generate-brand.mjs#L1-L24)
- [site/package.json:11-18](file://site/package.json#L11-L18)

## Заключение

Проект сайта сознательно разделяет исходники для авторской правки и публикуемые выводы. Редактируемые входные файлы лежат в `site/` вне `dist/`; `npm run build` порождает `assets/styles.css`, копии шрифтов и итоговое дерево `dist/`. `npm run check` охраняет корректность, требуя собранные артефакты, валидность HTML, целостность относительных ссылок, наличие обязательных шрифтов и единообразные завершающие переводы строки во всех отслеживаемых текстовых исходниках.

CI в `.github/workflows/pages.yml` срабатывает на пуши в `master`, `feat/site-landing` и любую ветку по шаблону `release/**`, а также на `workflow_dispatch`. Задача `build` устанавливает зависимости в `site/`, компилирует сайт на Tailwind и проверяет его. Развёртывание делегировано задаче `deploy`, ограниченной окружением `github-pages` и защищённой условием `if: github.ref == 'refs/heads/master' \|\| startsWith(github.ref, 'refs/heads/release/')`, что исключает доступ не-веток по умолчанию к защищённому праву публикации. Ветка `feat/site-landing` существует специально для того, чтобы подготовленный сайт можно было собрать и проверить до слияния в `master`, и её запись в `on.push.branches` станет ненужной, как только feature-этап будет интегрирован туда.

Важнейший проектный контракт: любой новый файл `.html`, помещённый в корень сайта репозитория, автоматически подхватывается существующими конвейерами сборки и проверки, а параметр SHA-256 таблицы стилей гарантирует сброс кэша без ручных правок HTML.
