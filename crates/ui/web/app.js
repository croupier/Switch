/*
  Логика окна записи: две вкладки с одинаковой логикой, строка «сейчас установлено», крупный
  индикатор нажатого и три кнопки.

  Нажатия слушает сама страница: `KeyboardEvent.code` — это ФИЗИЧЕСКАЯ клавиша, она не зависит ни от
  раскладки, ни от Caps Lock, и сторона модификатора есть в её имени («ShiftLeft» / «ShiftRight»).
  Подписи капсов и итоговую строку просим у Rust (команда `codes_to_spec`), чтобы имена клавиш жили
  в одном месте — в ядре, где их уже покрывают тесты.

  Нативный хук в этом процессе не ставится вовсе: по замеру этапа Windows ни разу не вошла в
  процедуру такого хука, а работавший ниже слушатель тем временем глох.
*/

const invoke = window.__TAURI__.core.invoke;

const TAB_IDS = {
  hotkey: "tab-hotkey",
  "double-hotkey": "tab-double",
};

/* Подсказка отличается: двойной хоткей — это одна клавиша, а не сочетание. */
const HINTS = {
  hotkey: 'нажмите «Записать хоткей», затем клавишу или сочетание клавиш',
  "double-hotkey": 'нажмите «Записать хоткей», затем клавишу, которую будете нажимать дважды',
};

/* Текст, пока страница слушает нажатия. Про «держите» — способ добавить клавишу именно такой. */
const HINT_ARMED =
  "держите нажатые клавиши, отпустите — готово; Esc отменит, Backspace уберёт последнюю";

const MODIFIERS = new Set(["ctrl", "shift", "alt", "win"]);

const el = (id) => document.getElementById(id);
const nodes = {
  current: el("current"),
  hint: el("hint"),
  caps: el("caps"),
  status: el("status"),
  record: el("record"),
  save: el("save"),
  close: el("close"),
  confirm: el("confirm"),
  stay: el("stay"),
  leave: el("leave"),
  flagsStatus: el("flags-status"),
  autostartNote: el("autostart-note"),
};

/*
  Галочки: имя поля конфига → идентификатор разметки и ключ снимка (Rust отдаёт camelCase).
  Автозапуск стоит особняком: он живёт в реестре, а не в конфиге, и своей командой.
*/
const FLAGS = {
  caps_switches_layout: { id: "flag-caps", key: "capsSwitchesLayout" },
  recode_switches_layout: { id: "flag-recode", key: "recodeSwitchesLayout" },
  smart_replace: { id: "flag-smart", key: "smartReplace" },
  autostart: { id: "flag-autostart", key: "autostart" },
};
const flagInputs = Object.fromEntries(
  Object.entries(FLAGS).map(([name, spec]) => [name, el(spec.id)]),
);

/* Галки, чей запрос ещё в полёте: повторный клик не должен обогнать первый ответ. */
const flagPending = new Set();

/* Снимок конфига из Rust: { tab, path, hotkey, doubleHotkey, warnings }. */
let state = null;
let tab = "hotkey";

/*
  Что записано в этом окне по вкладкам. `null` — не записано, строка — готово к сохранению.
  Значение сравнивается со строкой из файла, поэтому «Сохранить» активна только при изменениях.
*/
const recorded = { hotkey: null, "double-hotkey": null };

/*
  Вкладка, на которой запись ещё не завершена (`null` — слушателей страницы нет), набор кодов, их
  подписи из ядра и промис последней подписи. `labels` держим специально: человек может отпустить
  клавиши раньше, чем Rust успеет ответить на последнее нажатие, и завершение обязано дождаться этот
  ответ, а не подписать пустоту.
*/
let armed = null;
let pressed = [];
let live = [];
let labels = Promise.resolve();
let asking = 0;

/*
  Поколение записи: растёт при каждом начале и каждом конце. `armed` — это имя вкладки, и после
  «Esc → Записать» оно повторяется, поэтому сравнения вкладки мало: итог предыдущей записи глушил
  бы только что начатую (пункт 2.20 аудита 2026-12-08).
*/
let recordGen = 0;

/* Столько клавиш принимает ядро (`hotkey::MAX_TOKENS`); пятую показываем, но в набор не берём. */
const MAX_KEYS = 4;

/*
  AltGr Chromium отдаёт парой: сначала фантомный «ControlLeft», через доли миллисекунды «AltRight» с
  `key === "AltGraph"`. Если Ctrl нажат только что и стоит последним — это фантом, убираем его.
*/
const PHANTOM_CTRL_MS = 60;
let lastCtrlAt = 0;

/*
  Группа модификатора по физической клавише. `getModifierState` отвечает только про группу целиком
  («держат ли вообще какой-нибудь Shift»), сторону она не различает — отсюда карта `code` → группа.

  Нужна для шага 2: Chromium на Windows теряет кейап второй клавиши того же типа
  (https://issues.chromium.org/40731126 — «there are mutiple "shift" keydown events but only one
  keyup event»). Живой след человека 2026-12-06 19:44:54 ровно это и показал: кейдаун ShiftLeft,
  кейдаун ShiftRight, кейап только ShiftLeft. Без сверки по состоянию список никогда не опустел бы,
  и набор не завершился бы.
*/
const MODIFIER_GROUPS = {
  ShiftLeft: "Shift",
  ShiftRight: "Shift",
  ControlLeft: "Control",
  ControlRight: "Control",
  AltLeft: "Alt",
  AltRight: "Alt",
  MetaLeft: "Meta",
  MetaRight: "Meta",
};

function modifierGroup(code) {
  return MODIFIER_GROUPS[code] ?? null;
}

function field() {
  /*
    Снимок мог не прийти вовсе: конфиг не прочитался, и тогда показывать нечего. Без этой проверки
    клик по вкладке или Esc ронял бы рендер `TypeError`'ом, и человек не получал бы ни ошибки, ни
    возможности что-либо исправить (пункт 2.20 аудита 2026-12-08).
  */
  if (state === null) return { empty: true, parses: false, display: "", stored: "" };
  return tab === "hotkey" ? state.hotkey : state.doubleHotkey;
}

/* То, что показываем крупно: живая запись важнее итога, итог важнее того, что лежит в файле. */
function shown() {
  if (armed === tab) return live.join("+");
  const mine = recorded[tab];
  if (mine !== null) return mine;
  return field().empty ? "" : field().display;
}

function dirty() {
  const mine = recorded[tab];
  return mine !== null && mine !== field().stored;
}

/* «LCtrl+Shift» → [["LCtrl", true], ["Shift", false]]: сторона и признак модификатора. */
function parts(combo) {
  return combo
    .split("+")
    .map((part) => part.trim())
    .filter(Boolean)
    .map((part) => {
      const bare = part.replace(/^[lr]/i, "").toLowerCase();
      return { text: part, modifier: MODIFIERS.has(bare) };
    });
}

function renderCaps() {
  nodes.caps.replaceChildren();
  nodes.caps.classList.toggle("armed", armed === tab);
  for (const [index, part] of parts(shown()).entries()) {
    if (index > 0) {
      const plus = document.createElement("span");
      plus.className = "plus";
      plus.textContent = "+";
      nodes.caps.append(plus);
    }
    const cap = document.createElement("span");
    cap.className = part.modifier ? "cap mod" : "cap";
    cap.textContent = part.text;
    nodes.caps.append(cap);
  }
  nodes.caps.setAttribute(
    "aria-label",
    armed === tab ? "идёт запись, нажатые клавиши" : "записанная комбинация",
  );
  // Поле кликабельно и делает то же, что кнопка, поэтому подсказка под курсором обязана называть
  // это действие: без неё капсулы читаются как обычное поле вывода.
  nodes.caps.title =
    armed === tab
      ? "идёт запись: держите клавиши, отпустите — готово; Esc отменит"
      : "Записать хоткей";
}

function renderCurrent() {
  // Снимок не пришёл вовсе — врать «ничего не записано» нельзя: человек обязан увидеть, что окно
  // не прочитало конфиг, а не что поля пусты.
  if (state === null) {
    nodes.current.classList.add("bad");
    nodes.current.classList.remove("none");
    nodes.current.textContent = "настройки не прочитаны";
    return;
  }
  const value = field();
  nodes.current.classList.toggle("bad", !value.parses);
  nodes.current.classList.toggle("none", value.empty);
  nodes.current.textContent = value.empty
    ? "ничего не записано"
    : value.parses
      ? value.display
      : `${value.display} (не читается)`;
}

function setStatus(text, warning = false) {
  nodes.status.textContent = text;
  nodes.status.classList.toggle("warn", warning);
}

function setFlagsStatus(text, warning = false) {
  nodes.flagsStatus.textContent = text;
  nodes.flagsStatus.classList.toggle("warn", warning);
}

/*
  Галочки рисуем по снимку, а не по памяти страницы: конфиг мог поменять трей или консоль, пока
  окно открыто. Автозапуск с `null` рисовать нечем — сборка не Windows или реестр не ответил;
  такую галку блокируем и показываем причину, а не врём «выключено».
*/
function renderFlags() {
  const flags = state?.flags ?? null;
  for (const [name, input] of Object.entries(flagInputs)) {
    const spec = FLAGS[name];
    const value = flags ? flags[spec.key] : null;
    const known = value !== null && value !== undefined;
    input.checked = known ? Boolean(value) : false;
    input.disabled = !known || flagPending.has(name);
    input.closest(".flag-row").classList.toggle("muted", !known);
  }
  const note = flags?.autostartNote ?? "";
  nodes.autostartNote.textContent = note;
  nodes.autostartNote.hidden = note === "";
}

/*
  Клик по галке применяется сразу: своей кнопки «Сохранить» у них нет. После ответа перечитываем
  диск — показать несохранённое состояние как сохранённое нельзя, а отказ ядра обязан вернуть
  галку в то, что действительно лежит в файле.
*/
async function onFlagChange(name) {
  const input = flagInputs[name];
  const want = input.checked;
  flagPending.add(name);
  renderFlags();
  setFlagsStatus("сохраняю…");
  try {
    const result =
      name === "autostart"
        ? await invoke("set_autostart", { on: want })
        : await invoke("set_flag", { name, value: want });
    state = result.snapshot;
    render();
    setFlagsStatus(result.applied, result.applied.startsWith("на лету"));
  } catch (error) {
    setFlagsStatus(String(error), true);
  } finally {
    flagPending.delete(name);
    await refreshState();
  }
}

function renderActions() {
  const recording = armed !== null;
  // Без снимка конфига записывать и сохранять нечем: окно не знает, что уже лежит в файле.
  const noState = state === null;
  nodes.record.textContent = recording ? "Отмена" : "Записать хоткей";
  nodes.record.disabled = noState;
  nodes.record.title = noState
    ? "настройки не прочитаны — записывать нечего"
    : recording
      ? "прервать запись — набранное не сохраняется"
      : "начать запись: страница слушает клавиши, пока комбинация не готова";
  nodes.save.disabled = noState || !dirty() || recording;
  nodes.save.title = noState
    ? "настройки не прочитаны — сохранять нечего"
    : recording
      ? "сначала завершите запись"
      : dirty()
        ? "записать в конфиг и применить к слушателю"
        : "нет изменений — сохранять нечего";
}

function render() {
  nodes.hint.textContent = armed === tab ? HINT_ARMED : HINTS[tab];
  for (const [name, id] of Object.entries(TAB_IDS)) {
    el(id).setAttribute("aria-selected", String(name === tab));
    el(id).tabIndex = name === tab ? 0 : -1;
  }
  // Панель называет выбранную вкладку: без этого экранно-ридер читает «панель» без имени.
  el("panel").setAttribute("aria-labelledby", TAB_IDS[tab]);
  renderCurrent();
  renderCaps();
  renderActions();
  renderFlags();
}

function selectTab(next) {
  if (next === tab || !TAB_IDS[next]) return;
  // Прерываем запись, иначе слушатели останутся висеть на другой вкладке, а человек продолжит
  // набирать уже не то поле.
  const wasRecording = armed !== null;
  if (wasRecording) cancelRecording("смена вкладки");
  tab = next;
  // Причина прерывания дороже «чистого» кадра: без этой проверки она тут же стёрлась бы.
  if (!wasRecording) setStatus("");
  render();
}

/* Снять слушателей страницы: без них окно ведёт себя как обычная форма (Esc, таб, кнопки). */
function detachKeys() {
  document.removeEventListener("keydown", onPageKey, true);
  document.removeEventListener("keyup", onPageKey, true);
  window.removeEventListener("focus", onFocus);
}

/* Кнопка «Записать хоткей» / «Отмена» и клик по индикатору. */
function toggleRecording() {
  // Индикатор капсул кликабелен и зовёт то же самое, а кнопка при непрочитанном снимке выключена —
  // без этой проверки запись началась бы вслепую.
  if (state === null) return;
  if (armed !== null) return cancelRecording("кнопка «Отмена»");
  armed = tab;
  pressed = [];
  live = [];
  labels = Promise.resolve();
  asking += 1;
  recordGen += 1;
  setStatus("");
  render();
  document.addEventListener("keydown", onPageKey, true);
  document.addEventListener("keyup", onPageKey, true);
  window.addEventListener("focus", onFocus);
}

/* Общий выход из записи: слушатели сняты, состояние набранного забыто. */
function stopRecording(note, warning) {
  detachKeys();
  armed = null;
  pressed = [];
  live = [];
  asking += 1;
  recordGen += 1;
  if (note) setStatus(note, warning);
  render();
}

function cancelRecording(reason) {
  stopRecording(`запись прервана: ${reason}`, true);
}

/*
  Вернулись в окно. Если на наборе осталась клавиша, которую отпустили без нас (уходили с зажатым
  Shift), её нельзя продолжать помнить: следующая комбинация вышла бы на клавишу длиннее.

  Прерывать запись на уходе из окна специально НЕ станем: у WebView2 активация уходит на дочернее
  окно содержимого, и ложная «потеря фокуса» уже обрывала набор через полсекунды после старта (замер
  2026-12-06). А перехвата клавиатуры за окном больше нет, так что и опасаться нечего.
*/
function onFocus() {
  if (armed === null || pressed.length === 0) return;
  pressed = [];
  live = [];
  asking += 1;
  labels = Promise.resolve();
  setStatus("клавиши, отпущенные без окна, забыли — набирайте заново", true);
  render();
}

/*
  Подписи набранных клавиш просим у ядра (команда `codes_to_spec`): оно одно знает, как назвать
  клавишу, — тот же ответ попадёт в конфиг. Промис храним в `labels`, чтобы завершение записки
  подождало последний ответ: клавиши отпускают быстрее, чем приходит IPC.
*/
function refreshLabels() {
  const mine = ++asking;
  if (pressed.length === 0) {
    live = [];
    labels = Promise.resolve();
    renderCaps();
    return;
  }
  labels = invoke("codes_to_spec", { codes: pressed }).then(
    (spec) => {
      if (mine !== asking) return;
      live = spec.split("+");
      renderCaps();
    },
    (error) => {
      if (mine !== asking) return;
      /*
        Ядро остановилось на клавише с именем `code` — снимаем именно её, а не угадываем позицию.
        Раньше здесь стоял слепой `pressed.pop()` с переспросом: при отказе без единственного
        виновника («слишком длинная» комбинация) он снимал валидную клавишу, и набор сохранялся
        короче, чем показывал текст отказа (пункт 2.19 аудита 2026-12-08).
      */
      const culprit = error?.code;
      const at = typeof culprit === "string" ? pressed.lastIndexOf(culprit) : -1;
      if (at >= 0) pressed.splice(at, 1);
      setStatus(String(error?.message ?? error), true);
      if (at >= 0) {
        refreshLabels();
        return;
      }
      /*
        Виновника нет (пустая комбинация или слишком длинная) либо его в наборе уже не осталось:
        переспрашивать бессмысленно — ядро ответит то же самое, и вызов завернулся бы в цикл.
        Промис подписи закрываем успехом: `await labels` в завершении записи иначе упал бы на
        отвергнутом промисе, и комбинация никогда бы не стала готовой.
      */
      labels = Promise.resolve();
      renderCaps();
    },
  );
}

/*
  Машина записи — ровно три шага, как их сформулировал человек 2026-12-06:

    1. снимаем кейдауны — в `pressed` попадает `event.code` каждой новой физической клавиши;
    2. сверяем с кейапами — кейап убирает СВОЙ `code` из списка;
    3. сохраняем — как только список опустел (все отпущены), набор готов.

  Порядок отпускания не важен: шаг 2 удаляет по `code`, а не последний элемент, поэтому
  «LShift, RShift, отпустил LShift, потом RShift» и обратный порядок дают один и тот же набор.

  Флаг `event.repeat` в решении не участвует. По спецификации UI Events повтор — это
  «long depression of any single key», то есть одна и та же клавиша; библиотека практики
  (keyboardjs, hotkeys-js, mousetrap) флаг не смотрит вовсе и ведёт список по `code`. А в WebView2
  он ведёт себя иначе, чем в Chrome: https://github.com/MicrosoftEdge/WebView2Feedback/issues/4810 —
  «the first bubble/capture handlers have `e.repeat` of `false` and then it gets set to true».
  Почему у человека терялся второй Shift — вот этого по документам утверждать не станем: у Blink
  флаг ставится из нативного KF_REPEAT по коду нажатия
  (https://chromium.googlesource.com/chromium/src/+/refs/heads/main/ui/events/win/events_win_utils.cc),
  а в открытых отчётах теряются в основном кейапы (https://issues.chromium.org/40731126). Разберёт
  след `key_trace` ниже: он пишет, что именно приносит страница.
*/
async function onPageKey(event) {
  // Страница не должна реагировать: Tab иначе уводит фокус, Backspace — править поле.
  event.preventDefault();
  event.stopPropagation();

  /*
    След каждого события в журнале окна. Нужно, чтобы различить два случая, которые по кадру
    окна неотличимы: клавишу вообще не принесли, и принесли, но мы её отбросили. Замер
    2026-12-06: пара «два Shift» даёт в итоге одну клавишу, а «LCtrl+LShift» — две.
  */
  invoke("key_trace", {
    kind: event.type,
    code: event.code,
    key: event.key,
    repeat: event.repeat,
  }).catch(() => {});

  if (event.type === "keydown") {
    if (event.key === "Escape") return cancelRecording("Esc");
    if (pressed.includes(event.code)) return; // шаг 1: клавишу уже держим — это автоповтор, не новое нажатие
    if (event.key === "Backspace") {
      if (pressed.length === 0) return cancelRecording("Backspace без набранных клавиш");
      pressed.pop();
      return refreshLabels();
    }
    if (pressed.length >= MAX_KEYS) {
      return setStatus(`максимум ${MAX_KEYS} клавиши — лишние игнорируем`, true);
    }
    if (event.code === "ControlLeft") lastCtrlAt = performance.now();
    pressed.push(event.code);
    if (
      event.code === "AltRight" &&
      event.key === "AltGraph" &&
      pressed[pressed.length - 2] === "ControlLeft" &&
      performance.now() - lastCtrlAt <= PHANTOM_CTRL_MS
    ) {
      // Фантомный Ctrl от AltGr: убираем его из набора; его отпускание не найдёт себя в списке
      // и пройдёт молча.
      pressed.splice(pressed.length - 2, 1);
    }
    return refreshLabels();
  }

  // Шаг 2: убираем отпущенную клавишу. В списке её может и не быть — фантомный Ctrl от AltGr мы
  // сами сняли на шаге 1, а бывает и обратный случай: кейап теряется целиком (MODIFIER_GROUPS).
  const at = pressed.indexOf(event.code);
  if (at >= 0) pressed.splice(at, 1);

  // Сверка по состоянию группы: если страница говорит, что ни одной клавиши этого типа уже не
  // держат, снимаем со счёта всю группу — иначе потерянный кейап оставил бы зависший набор.
  const group = modifierGroup(event.code);
  if (group && !event.getModifierState(group)) {
    pressed = pressed.filter((code) => modifierGroup(code) !== group);
  }
  if (pressed.length > 0) return renderCaps();

  // Все клавиши отпущены — комбинация готова. Ждём подпись последнего нажатия: человек отпускает
  // быстрее, чем приходит IPC, и без ожидания итогом стала бы комбинация на клавишу короче.
  const session = recordGen;
  await labels;
  // Сверяем поколение записи, а не вкладку: после «Esc → Записать» вкладка та же, а запись уже
  // другая, и старый фильтр её пропускал (пункт 2.20 аудита 2026-12-08).
  if (recordGen !== session) return;
  const ready = live.join("+");
  if (!ready) return stopRecording("ни одной поддерживаемой клавиши — не записываем", true);
  recorded[armed] = ready;
  stopRecording(`набрано: ${ready} — нажмите «Сохранить»`);
}

function showConfirm(show) {
  nodes.confirm.hidden = !show;
  (show ? nodes.stay : nodes.close).focus();
}

/* «Сохранить»: Rust пишет файл и поднимает слушателя, нам остаётся показать результат. */
async function save() {
  const spec = recorded[tab];
  if (spec === null) return;
  /*
    Вкладку фиксируем до ожидания: пока идёт IPC, человек может щёлкнуть другую вкладку, и старый
    код гасил `recorded` уже НЕСЁЙ вкладки — её незаписанный набор пропадал молча (пункт 2.20
    аудита 2026-12-08).
  */
  const savedTab = tab;
  nodes.save.disabled = true;
  setStatus("сохраняем…");
  try {
    const result = await invoke("save", { kind: savedTab, spec });
    state = result.snapshot;
    recorded[savedTab] = null;
    const parts = [`настройка сохранена (${spec})`, result.applied];
    if (result.advice) parts.push(result.advice);
    const bad = result.applied.startsWith("на лету") || Boolean(result.advice);
    setStatus(parts.join(" · "), bad);
    render();
  } catch (error) {
    setStatus(String(error), true);
    render();
  }
}

/*
  Заново читаем настройки с диска и обновляем кадр. Требование человека 2026-12-06: «при каждом
  сохранении состояние настроек должно обновляться», и то же самое про перечитывание — «сейчас
  установлено» обязано показывать диск, а не снимок со старта окна: значение пока окно открыто
  меняют другая вкладка, сохранение из этого окна или консоль. Вызываемся с `save` (там снимок
  приходит вместе с ответом) и с фокуса окна.

  Строку состояния не трогаем, если на вкладке уже лежит несохранённый набор: «набрано: … — нажмите
  «Сохранить»» важнее служебной ошибки чтения.
*/
async function refreshState() {
  try {
    state = await invoke("read_state");
    render();
  } catch (error) {
    if (recorded[tab] === null) setStatus(String(error), true);
  }
}

async function boot() {
  /*
    Стрелки по вкладкам: `role="tablist"` обещает их штатно, но без обработчика Tab обходил обе
    кнопки, и переключить вкладку с клавиатуры было нельзя (пункт 15 раздела 3 аудита 2026-12-08).
  */
  const tabOrder = Object.keys(TAB_IDS);
  for (const [name, id] of Object.entries(TAB_IDS)) {
    el(id).addEventListener("click", () => selectTab(name));
    el(id).addEventListener("keydown", (event) => {
      // Во время записи стрелки принадлежат рекордеру: они уходят в набор, а не в переключение.
      if (armed !== null) return;
      const step = { ArrowLeft: -1, ArrowRight: 1 }[event.key];
      const edge = event.key === "Home" ? 0 : event.key === "End" ? tabOrder.length - 1 : null;
      if (step === undefined && edge === null) return;
      event.preventDefault();
      const next = edge ?? (tabOrder.indexOf(name) + step + tabOrder.length) % tabOrder.length;
      selectTab(tabOrder[next]);
      el(TAB_IDS[tabOrder[next]]).focus();
    });
  }
  nodes.record.addEventListener("click", toggleRecording);
  nodes.caps.addEventListener("click", toggleRecording);
  nodes.caps.addEventListener("keydown", (event) => {
    if (event.key === "Enter" || event.key === " ") {
      event.preventDefault();
      toggleRecording();
    }
  });
  nodes.save.addEventListener("click", save);
  for (const [name, input] of Object.entries(flagInputs)) {
    input.addEventListener("change", () => onFlagChange(name));
  }
  // Конфиг перечитываем каждый раз, когда окно снова у фокуса, — см. [`refreshState`].
  window.addEventListener("focus", refreshState);
  nodes.close.addEventListener("click", () => (dirty() ? showConfirm(true) : invoke("quit")));
  nodes.stay.addEventListener("click", () => showConfirm(false));
  nodes.leave.addEventListener("click", () => invoke("quit"));
  document.addEventListener("keydown", (event) => {
    // Во время записи Escape принадлежит индикатору: он отменяет набор, а не закрывает окно.
    if (event.key !== "Escape" || armed !== null) return;
    event.preventDefault();
    // Открытый слой закрывает Escape тем же, что кнопка «Продолжить запись»: иначе клавиша была
    // мёртвой (пункт 15 раздела 3 аудита 2026-12-08) — окно не уходило и слой не снимался.
    if (!nodes.confirm.hidden) return showConfirm(false);
    if (!dirty()) invoke("quit");
    else showConfirm(true);
  });

  /*
    Вторая копия `switch-ui.exe` (пункт меню трея, ручной запуск) не поднимает второе окно, а
    передаёт запрос работающему этому. Раньше аргументы терялись молча: окно поднималось и
    оставалось на прежней вкладке — человек видел «ничего не произошло» (пункт 2.17 аудита
    2026-12-08).
  */
  window.__TAURI__.event.listen("ui:settings-request", (event) => {
    const request = event.payload ?? {};
    selectTab(request.double ? "double-hotkey" : "hotkey");
    // При смене вкладки `selectTab` прерывает запись, поэтому после него набора уже нет; проверка
    // нужна для случая, когда вкладка не менялась и запись идёт.
    if (request.record && armed === null) toggleRecording();
  });

  try {
    state = await invoke("read_state");
    tab = TAB_IDS[state.tab] ? state.tab : "hotkey";
    render();
    // `--record`: окно сразу готово слушать. Слушатели страницы ставятся здесь же, поэтому ждать
    // ничего не нужно — достаточно, чтобы окно было активно.
    if (state.autoRecord) toggleRecording();
    if (state.warnings.length > 0) {
      setStatus(state.warnings.join(" · "), true);
    }
  } catch (error) {
    // Кадр рисуем и без снимка: иначе поле комбинации осталось бы каким нашло разметка, а кнопки
    // — активными, и человек нажал бы «Записать» в окне, которое не прочитало конфиг.
    render();
    nodes.hint.textContent = "не удалось прочитать настройки";
    setStatus(String(error), true);
  }
}

boot();
