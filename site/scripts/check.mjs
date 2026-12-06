import { execFileSync } from "node:child_process";
import { existsSync, readFileSync, readdirSync } from "node:fs";
import { createRequire } from "node:module";
import { dirname, extname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const root = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const require = createRequire(join(root, "noop.js"));

// Точка входа локального CLI через его package.json: на Windows `npx` — это .cmd,
// а execFileSync без shell запускает только исполняемые файлы.
const localBin = (packageName) => {
  const packageDir = dirname(require.resolve(`${packageName}/package.json`));
  const bin = require(join(packageDir, "package.json")).bin;
  const entry = typeof bin === "string" ? bin : Object.values(bin)[0];
  return join(packageDir, entry);
};

const pages = readdirSync(root).filter((file) => file.endsWith(".html")).sort();

if (!pages.length) {
  console.error("Нет ни одной страницы в site/");
  process.exit(1);
}

// 1. dist собран и не тащит за собой node_modules.
for (const file of [...pages.map((page) => `dist/${page}`), "dist/assets/styles.css"]) {
  if (!existsSync(join(root, file))) {
    console.error(`Не хватает собранного файла: ${file}`);
    process.exit(1);
  }
}
if (existsSync(join(root, "dist", "node_modules"))) {
  console.error("В dist не должно быть node_modules");
  process.exit(1);
}

// 2. Валидность разметки.
execFileSync(process.execPath, [localBin("html-validate"), ...pages], { cwd: root, stdio: "inherit" });

// 3. Локальные ссылки и источники указывают на существующие файлы.
const missing = [];
for (const page of pages) {
  const html = readFileSync(join(root, page), "utf8");
  for (const match of html.matchAll(/(?:src|href)="(\.\/[^"#?]+)"/g)) {
    const target = match[1].split(/[?#]/)[0];
    if (!existsSync(join(root, target))) missing.push(`${page}: ${target}`);
  }
}

// 4. Шрифты, на которые ссылается src/input.css, реально лежат в assets/fonts.
for (const font of [
  "onest-cyrillic-wght-normal.woff2",
  "onest-latin-wght-normal.woff2",
  "unbounded-cyrillic-wght-normal.woff2",
  "unbounded-latin-wght-normal.woff2",
]) {
  if (!existsSync(join(root, "assets", "fonts", font))) missing.push(`font: ${font}`);
}

if (missing.length) {
  console.error("Нет локальных файлов:\n" + missing.join("\n"));
  process.exit(1);
}

// 5. Текстовые файлы исходников заканчиваются переводом строки.
const walk = (directory) => readdirSync(directory, { withFileTypes: true }).flatMap((entry) => {
  const path = join(directory, entry.name);
  if (path.includes(`${join(root, "node_modules")}`) || path.includes(`${join(root, ".tmp")}`) || path.includes(`${join(root, "dist")}`)) return [];
  return entry.isDirectory() ? walk(path) : [path];
});

const sourceFiles = walk(root).filter((path) =>
  [".html", ".css", ".js", ".mjs", ".json", ".xml", ".txt", ".webmanifest", ".svg"].includes(extname(path)),
);
for (const path of sourceFiles) {
  const content = readFileSync(path, "utf8");
  if (content && !content.endsWith("\n")) {
    console.error(`Нет перевода строки в конце файла: ${path}`);
    process.exit(1);
  }
}

console.log(`Проверено страниц: ${pages.length}, текстовых файлов: ${sourceFiles.length}.`);
