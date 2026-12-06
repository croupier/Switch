import { mkdirSync, rmSync, writeFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { execFileSync } from "node:child_process";
import { cpSync, existsSync } from "node:fs";
import sharp from "sharp";

// Обложка для соцсетей (1200×630) рисуем не в sharp: здесь нужны фирменные переменные шрифты
// и та же типографика, что на страницах. Поэтому — временная HTML-страница и headless Chrome,
// а sharp только проверяет итоговый размер.
const root = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const tmp = join(root, ".tmp");
const page = join(tmp, "og.html");
const out = join(root, "assets", "og-image.png");

const chromeCandidates = [
  process.env.CHROME,
  "C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe",
  "C:\\Program Files (x86)\\Google\\Chrome\\Application\\chrome.exe",
  "C:\\Program Files (x86)\\Microsoft\\Edge\\Application\\msedge.exe",
].filter(Boolean);

const chrome = chromeCandidates.find((candidate) => existsSync(candidate));
if (!chrome) {
  throw new Error("Не найден Chrome или Edge: задайте переменную окружения CHROME");
}

const font = (family, file, range) => `
@font-face {
  font-family: "${family}";
  src: url("../assets/fonts/${file}") format("woff2-variations");
  font-weight: 200 900;
  unicode-range: ${range};
}`;

const cyrillic = "U+0301, U+0400-045F, U+0490-0491, U+04B0-04B1, U+2116";
const latin = "U+0000-00FF, U+0131, U+0152-0153, U+02BB-02BC, U+02C6, U+02DA, U+02DC, U+2000-206F, U+2192";

mkdirSync(tmp, { recursive: true });
rmSync(out, { force: true });

writeFileSync(
  page,
  `<!DOCTYPE html>
<html lang="ru">
<head>
<meta charset="utf-8">
<style>
${font("Onest Variable", "onest-cyrillic-wght-normal.woff2", cyrillic)}
${font("Onest Variable", "onest-latin-wght-normal.woff2", latin)}
${font("Unbounded Variable", "unbounded-cyrillic-wght-normal.woff2", cyrillic)}
${font("Unbounded Variable", "unbounded-latin-wght-normal.woff2", latin)}

* { margin: 0; box-sizing: border-box; }

body {
  width: 1200px;
  height: 630px;
  overflow: hidden;
  background: #10171c;
  background-image:
    linear-gradient(rgba(124, 231, 178, 0.05) 1px, transparent 1px),
    linear-gradient(90deg, rgba(124, 231, 178, 0.05) 1px, transparent 1px),
    radial-gradient(circle at 82% 18%, rgba(124, 231, 178, 0.22), transparent 22rem),
    radial-gradient(circle at 6% 88%, rgba(15, 122, 85, 0.3), transparent 26rem);
  color: #f4f2ea;
  font-family: "Onest Variable", sans-serif;
}

.wrap { height: 630px; padding: 54px 64px; display: flex; flex-direction: column; }

.brand { display: flex; align-items: center; gap: 14px; font-size: 22px; letter-spacing: 0.12em; }

.mark {
  width: 44px; height: 44px; border-radius: 12px; background: #7ce7b2; color: #10171c;
  display: flex; align-items: center; justify-content: center;
  font-family: "Unbounded Variable", sans-serif; font-weight: 700; font-size: 22px; letter-spacing: 0;
}

.brand span.product { color: rgba(124, 231, 178, 0.85); letter-spacing: 0.04em; }

h1 {
  margin-top: auto;
  font-family: "Unbounded Variable", sans-serif;
  font-size: 56px; line-height: 1.14; font-weight: 700; max-width: 1010px;
}

h1 em { font-style: normal; color: #7ce7b2; }

p.lead { margin-top: 22px; font-size: 25px; line-height: 1.45; color: rgba(244, 242, 234, 0.78); max-width: 860px; }

.keys { margin-top: auto; display: flex; align-items: center; gap: 16px; font-size: 22px; color: rgba(244, 242, 234, 0.7); }

.cap {
  display: inline-flex; align-items: center; justify-content: center; height: 54px; padding: 0 18px;
  border-radius: 13px; font-family: "Unbounded Variable", sans-serif; font-weight: 600; font-size: 21px;
  background: linear-gradient(180deg, #1a242c, #131c23); color: #f4f2ea;
  box-shadow: inset 0 1px 0 rgba(255, 255, 255, 0.12), 0 4px 0 #06090b;
}

.cap.mint { background: linear-gradient(180deg, #9bf0c6, #7ce7b2); color: #10171c; box-shadow: inset 0 1px 0 rgba(255, 255, 255, 0.6), 0 4px 0 #2fae7c; }

.foot { margin-top: 26px; display: flex; align-items: center; gap: 18px; font-size: 20px; color: rgba(244, 242, 234, 0.5); }
.foot b { color: #7ce7b2; font-weight: 600; }
</style>
</head>
<body>
<div class="wrap">
  <div class="brand"><div class="mark">Q</div>QEX<span class="product">· qexSwitcher</span></div>
  <h1>Набрали <em>ghbdtn</em>? Хоткей — и там <em>привет</em></h1>
  <p class="lead">Аналог Punto Switcher на Rust: срабатывает на отпускании клавиш, чинит выделение
     или последнее слово, возвращает буфер обмена. Один файл, живёт в трее.</p>
  <div class="keys"><span class="cap">LShift</span><span class="cap mint">+</span><span class="cap">RShift</span>отпустили — и готово</div>
  <div class="foot"><b>Windows 10–11</b>без установки · открытый код под MIT · switcher.qex.su</div>
</div>
</body>
</html>
`,
  "utf8",
);

execFileSync(chrome, [
  "--headless=new",
  "--disable-gpu",
  "--hide-scrollbars",
  "--force-device-scale-factor=1",
  "--window-size=1200,630",
  "--virtual-time-budget=6000",
  `--screenshot=${out}`,
  pathToFileURL(page).href,
]);

const meta = await sharp(out).metadata();
if (meta.width !== 1200 || meta.height !== 630) {
  throw new Error(`Обложка вышла ${meta.width}×${meta.height}, ожидалось 1200×630`);
}

console.log(`Обложка: ${out} (${meta.width}×${meta.height})`);
