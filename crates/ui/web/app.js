/*
  Логика окна записи: две вкладки с одинаковой логикой, строка «сейчас установлено», крупный
  индикатор нажатого и три кнопки.

  Данных с вебвью стороны нет намеренно: окно только показывает то, что отдаёт Rust, и просит его
  сохранить. Клавиатуру слушает нативный низкий хук, а не события страницы, — иначе комбинации вида
  «Win+…» и кнопки, которые перехватывает слушатель, до страницы бы не доходили. Пока запись не
  начата, хука нет вовсе: страница получает обычные клавиши (Esc закрывает окно).
*/

const invoke = window.__TAURI__.core.invoke;
const listen = window.__TAURI__.event.listen;

const TAB_IDS = {
  hotkey: "tab-hotkey",
  "double-hotkey": "tab-double",
};

/* Подсказка отличается: двойной хоткей — это одна клавиша, а не сочетание. */
const HINTS = {
  hotkey: 'нажмите «Записать», затем клавишу или сочетание клавиш',
  "double-hotkey": 'нажмите «Записать», затем клавишу, которую будете нажимать дважды',
};

/* Текст, пока хук слушает нажатия. Про «держите» — способ добавить клавишу именно такой. */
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
};

/* Снимок конфига из Rust: { tab, path, hotkey, doubleHotkey, warnings }. */
let state = null;
let tab = "hotkey";

/*
  Что записано в этом окне по вкладкам. `null` — не записано, строка — готово к сохранению.
  Значение сравнивается со строкой из файла, поэтому «Сохранить» активна только при изменениях.
*/
const recorded = { hotkey: null, "double-hotkey": null };

/*
  Вкладка, на которой запись не завершилась событием `record-done` (`null` — хук снят), и флаг
  «мы уже попросили прервать»: сигнал остановки асинхронный, и до него кнопка не должна ловить
  повторные клики.
*/
let armed = null;
let stopping = false;
let live = [];

function field() {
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
}

function renderCurrent() {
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

function renderActions() {
  const recording = armed !== null;
  nodes.record.textContent =
    armed === tab ? (stopping ? "Ждите" : "Стоп") : recording ? "Ждите" : "Записать";
  nodes.record.title = recording
    ? "прервать запись — набранное не сохраняется"
    : "начать запись: клавиши перехватываются, пока комбинация не готова";
  nodes.save.disabled = !dirty() || recording;
  nodes.save.title = recording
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
  renderCurrent();
  renderCaps();
  renderActions();
}

async function selectTab(next) {
  if (next === tab || !TAB_IDS[next]) return;
  if (armed !== null) await stopRecording();
  tab = next;
  setStatus("");
  render();
}

/* Кнопка «Записать» / «Стоп» и клик по индикатору. */
async function toggleRecording() {
  if (armed !== null) return stopRecording();
  armed = tab;
  stopping = false;
  live = [];
  setStatus("");
  render();
  try {
    await invoke("record_start", { kind: tab });
  } catch (error) {
    armed = null;
    stopping = false;
    setStatus(String(error), true);
    render();
  }
}

async function stopRecording() {
  if (armed === null || stopping) return;
  stopping = true;
  render();
  // Ответ команды тут не нужен: исход придёт событием `record-done`. Если вызов упал, клавиши
  // всё равно перехватываются, и повторный клик по «Стоп» — единственный выход, поэтому ждём.
  try {
    await invoke("record_stop", { kind: armed });
  } catch (error) {
    setStatus(String(error), true);
  }
}

/* Одно событие записи из Rust: { tab, event, key, combo }. */
function onNote(payload) {
  if (payload.tab !== armed) return;
  if (payload.event === "key") live.push(payload.key);
  else if (payload.event === "removed") live.pop();
  else if (payload.event === "capped") setStatus("максимум 4 клавиши — лишние игнорируем", true);
  renderCaps();
}

/* Итог записи: { tab, outcome, combo, error }. `aborted` — прервали мы (фокус, «Стоп», выход). */
function onDone(payload) {
  // Событие от уже забытой записи: игнорируем, иначе оно стёрло бы состояние новой.
  if (payload.tab !== armed) return;
  armed = null;
  stopping = false;
  live = [];
  if (payload.outcome === "done" && payload.tab !== tab) {
    // Записали, пока человек уже переключился на другую вкладку: значение помним, показывать нечего.
    recorded[payload.tab] = payload.combo;
    render();
    return;
  }
  switch (payload.outcome) {
    case "done":
      recorded[tab] = payload.combo;
      setStatus("");
      break;
    case "cancelled":
      setStatus("запись прервана (Esc)", true);
      break;
    case "aborted":
      // Rust обязан прислать причину: «запись прервана» без неё означает и «нажали Стоп», и
      // «окно ушло с переднего плана», и «сохранение раньше срока».
      setStatus(payload.error ? `запись прервана: ${payload.error}` : "запись прервана", true);
      break;
    case "timeout":
      // Rust различает «не нажимали» и «нам не отдали клавиатуру» — показываем его формулировку.
      setStatus(payload.error || "нажатий не было", true);
      break;
    default:
      setStatus(payload.error || "не удалось слушать клавиатуру", true);
  }
  render();
}

function showConfirm(show) {
  nodes.confirm.hidden = !show;
  (show ? nodes.stay : nodes.close).focus();
}

/* «Сохранить»: Rust пишет файл и поднимает слушателя, нам остаётся показать результат. */
async function save() {
  const spec = recorded[tab];
  if (spec === null) return;
  nodes.save.disabled = true;
  setStatus("сохраняем…");
  try {
    const result = await invoke("save", { kind: tab, spec });
    state = result.snapshot;
    recorded[tab] = null;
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

async function boot() {
  for (const [name, id] of Object.entries(TAB_IDS)) {
    el(id).addEventListener("click", () => selectTab(name));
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
  nodes.close.addEventListener("click", () => (dirty() ? showConfirm(true) : invoke("quit")));
  nodes.stay.addEventListener("click", () => showConfirm(false));
  nodes.leave.addEventListener("click", () => invoke("quit"));
  document.addEventListener("keydown", (event) => {
    if (event.key === "Escape") {
      event.preventDefault();
      if (!dirty()) invoke("quit");
      else showConfirm(true);
    }
  });

  await listen("record-note", (event) => onNote(event.payload));
  await listen("record-done", (event) => onDone(event.payload));

  try {
    state = await invoke("read_state");
    tab = TAB_IDS[state.tab] ? state.tab : "hotkey";
    render();
    // `--record`: окно открывается уже готовым слушать. Стартуем отсюда, а не из Rust, — хук
    // обязан встать после хуков содержимого страницы, иначе он не увидит нажатий. Задержка не
    // косметическая: замерено, что хук, поставленный в первые полсекунды после запуска окна, не
    // вызывается вообще, а поставленный через несколько секунд ловит всё.
    if (state.autoRecord) {
      await new Promise((done) => setTimeout(done, 1500));
      await toggleRecording();
    }
    if (state.warnings.length > 0) {
      setStatus(state.warnings.join(" · "), true);
    }
  } catch (error) {
    setStatus(String(error), true);
    nodes.hint.textContent = "не удалось прочитать настройки";
  }
}

boot();
