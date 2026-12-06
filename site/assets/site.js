/*
 * Поведение лендинга: появление секций, один открытый вопрос FAQ и живое демо перекодировки.
 * Демо повторяет семантику ядра: серия нажатий живёт до момента, когда не осталось зажатых клавиш,
 * и посторонняя клавиша внутри серии дисквалифицирует её. Таблица пар — из crates/core/src/recode.rs.
 */

(() => {
  "use strict";

  /* -------------------------------------------------- таблицы перекодировки */

  // Пары «английский символ : русский» для одной физической клавиши; замена ищется в обе стороны.
  const PAIRS = [
    ["a", "ф"], ["b", "и"], ["c", "с"], ["d", "в"], ["e", "у"], ["f", "а"], ["g", "п"],
    ["h", "р"], ["i", "ш"], ["j", "о"], ["k", "л"], ["l", "д"], ["m", "ь"], ["n", "т"],
    ["o", "щ"], ["p", "з"], ["q", "й"], ["r", "к"], ["s", "ы"], ["t", "е"], ["u", "г"],
    ["v", "м"], ["w", "ц"], ["x", "ч"], ["y", "н"], ["z", "я"],
    ["A", "Ф"], ["B", "И"], ["C", "С"], ["D", "В"], ["E", "У"], ["F", "А"], ["G", "П"],
    ["H", "Р"], ["I", "Ш"], ["J", "О"], ["K", "Л"], ["L", "Д"], ["M", "Ь"], ["N", "Т"],
    ["O", "Щ"], ["P", "З"], ["Q", "Й"], ["R", "К"], ["S", "Ы"], ["T", "Е"], ["U", "Г"],
    ["V", "М"], ["W", "Ц"], ["X", "Ч"], ["Y", "Н"], ["Z", "Я"],
    [";", "ж"], [":", "Ж"], [",", "б"], ["<", "Б"], [".", "ю"], [">", "Ю"],
    ["`", "ё"], ["~", "Ё"], ["[", "х"], ["{", "Х"], ["\\", "ъ"], ["|", "Ъ"],
    ["'", "э"], ['"', "Э"],
  ];

  const MAP = new Map();
  for (const [en, ru] of PAIRS) {
    MAP.set(en, ru);
    MAP.set(ru, en);
  }

  const recode = (text) => Array.from(text, (ch) => MAP.get(ch) || ch).join("");

  /* -------------------------------------------------- демо */

  const field = document.getElementById("demo-text");
  const status = document.getElementById("demo-status");
  const button = document.getElementById("demo-button");
  const capLeft = document.querySelector('[data-key="lshift"]');
  const capRight = document.querySelector('[data-key="rshift"]');

  if (field && status && button && capLeft && capRight) {
    // Состояние серии: какие Shift удерживаются, были ли оба и вмешивалась ли посторонняя клавиша.
    const held = new Set();
    let seen = new Set();
    let foreign = false;

    const side = (event) => (event.location === 2 ? "rshift" : "lshift");
    const isRuleKey = (event) => event.key === "Shift";

    const paintCaps = () => {
      capLeft.classList.toggle("is-pressed", held.has("lshift"));
      capRight.classList.toggle("is-pressed", held.has("rshift"));
    };

    const flash = () => {
      field.classList.add("is-recoded");
      window.setTimeout(() => field.classList.remove("is-recoded"), 420);
    };

    // Как в программе: выделение меняем целиком, без выделения — последнее набранное слово.
    const recodeTarget = (reason) => {
      const start = field.selectionStart;
      const end = field.selectionEnd;
      const hasSelection = end > start;
      let from = start;
      let to = end;

      if (!hasSelection) {
        const before = field.value.slice(0, start);
        const word = before.match(/[\p{L}\p{M}'`-]+$/u);
        if (!word) {
          status.textContent = "Нет выделения и предыдущего слова — перекодировать нечего.";
          return;
        }
        from = start - word[0].length;
        to = start;
      }

      const source = field.value.slice(from, to);
      const result = recode(source);
      field.setRangeText(result, from, to, "preserve");
      // Возврат выделения: после замены те же символы остаются выделенными, чтобы нажать хоткей ещё раз.
      field.setSelectionRange(from, from + result.length);
      field.focus();
      flash();
      status.textContent =
        `${reason}: «${source}» → «${result}»` +
        (hasSelection ? " (по выделению)" : " (последнее слово)");
    };

    const finishSeries = () => {
      const complete = seen.has("lshift") && seen.has("rshift");
      const fired = complete && !foreign;
      held.clear();
      seen = new Set();
      foreign = false;
      paintCaps();
      if (fired) {
        recodeTarget("Хоткей LShift+RShift отпущен");
      } else if (complete) {
        status.textContent =
          "В серии была посторонняя клавиша — qexSwitcher не вмешивается.";
      }
    };

    field.addEventListener("keydown", (event) => {
      if (isRuleKey(event)) {
        held.add(side(event));
        seen.add(side(event));
        paintCaps();
      } else if (event.key !== "Control" && event.key !== "Alt" && event.key !== "Meta") {
        // Стрелки, буквы, Backspace — всё, что не входит в комбинацию, дисквалифицирует серию.
        foreign = true;
      }
    });

    field.addEventListener("keyup", (event) => {
      if (!isRuleKey(event)) return;
      held.delete(side(event));
      if (held.size === 0) finishSeries();
      else paintCaps();
    });

    field.addEventListener("blur", () => {
      held.clear();
      seen = new Set();
      foreign = false;
      paintCaps();
    });

    button.addEventListener("click", () => recodeTarget("Кнопка"));

    status.textContent = "Курсор в поле: наберите слово и отпустите оба Shift.";
  }

  /* -------------------------------------------------- появление секций */

  const revealables = document.querySelectorAll(".reveal");
  if ("IntersectionObserver" in window && revealables.length) {
    const observer = new IntersectionObserver(
      (entries) => {
        for (const entry of entries) {
          if (entry.isIntersecting) {
            entry.target.classList.add("is-visible");
            observer.unobserve(entry.target);
          }
        }
      },
      { rootMargin: "0px 0px -12% 0px", threshold: 0.12 },
    );
    revealables.forEach((node) => observer.observe(node));
  } else {
    revealables.forEach((node) => node.classList.add("is-visible"));
  }

  /* -------------------------------------------------- FAQ: один открытый вопрос */

  const items = document.querySelectorAll("details[data-faq-item]");
  items.forEach((item) => {
    item.addEventListener("toggle", () => {
      if (!item.open) return;
      items.forEach((other) => {
        if (other !== item) other.open = false;
      });
    });
  });
})();
