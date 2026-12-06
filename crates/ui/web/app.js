/*
  Логика окна записи: две вкладки с одинаковой логикой, строка «сейчас установлено», крупный
  индикатор нажатого и две кнопки.

  Данных с вебвью стороны нет намеренно: окно только показывает то, что отдаёт Rust, и просит его
  сохранить. Клавиатуру слушает нативный низкий хук (следующий шаг), а не события страницы, —
  иначе комбинации вида «Win+…» и кнопки, которые перехватывает слушатель, до страницы бы не
  доходили.
*/

const invoke = window.__TAURI__.core.invoke;

const TAB_IDS = {
  hotkey: "tab-hotkey",
  "double-hotkey": "tab-double",
};

/* Подсказка отличается: двойной хоткей — это одна клавиша, а не сочетание. */
const HINTS = {
  hotkey: "нажмите клавишу или сочетание клавиш",
  "double-hotkey": "нажмите клавишу, которую будете нажимать дважды",
};

const MODIFIERS = new Set(["ctrl", "shift", "alt", "win"]);

const el = (id) => document.getElementById(id);
const nodes = {
  current: el("current"),
  hint: el("hint"),
  caps: el("caps"),
  status: el("status"),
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
  Что записано в этом окне по вкладкам. Пока клавиши слушает нативный хук, здесь пусто, и окно
  показывает значение из файла. `null` — не записано, строка — готово к сохранению.
*/
const recorded = { hotkey: null, "double-hotkey": null };

function field() {
  return tab === "hotkey" ? state.hotkey : state.doubleHotkey;
}

/* То, что показываем крупно: своя запись важнее того, что лежит в файле. */
function shown() {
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
  nodes.save.disabled = !dirty();
  nodes.save.title = dirty()
    ? "записать в конфиг и применить к слушателю"
    : "нет изменений — сохранять нечего";
}

function render() {
  nodes.hint.textContent = HINTS[tab];
  for (const [name, id] of Object.entries(TAB_IDS)) {
    el(id).setAttribute("aria-selected", String(name === tab));
    el(id).tabIndex = name === tab ? 0 : -1;
  }
  renderCurrent();
  renderCaps();
  renderActions();
}

function selectTab(next) {
  if (next === tab || !TAB_IDS[next]) return;
  tab = next;
  setStatus("");
  render();
}

function showConfirm(show) {
  nodes.confirm.hidden = !show;
  (show ? nodes.stay : nodes.close).focus();
}

async function boot() {
  for (const [name, id] of Object.entries(TAB_IDS)) {
    el(id).addEventListener("click", () => selectTab(name));
  }
  nodes.close.addEventListener("click", () => (dirty() ? showConfirm(true) : invoke("quit")));
  nodes.stay.addEventListener("click", () => showConfirm(false));
  nodes.leave.addEventListener("click", () => invoke("quit"));
  document.addEventListener("keydown", (event) => {
    if (event.key === "Escape") {
      event.preventDefault();
      dirty() ? showConfirm(true) : invoke("quit");
    }
  });

  try {
    state = await invoke("read_state");
    tab = TAB_IDS[state.tab] ? state.tab : "hotkey";
    render();
    if (state.warnings.length > 0) {
      setStatus(state.warnings.join(" · "), true);
    }
  } catch (error) {
    setStatus(String(error), true);
    nodes.hint.textContent = "не удалось прочитать настройки";
  }
}

boot();
