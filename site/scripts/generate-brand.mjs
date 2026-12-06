import { mkdirSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import sharp from "sharp";

const root = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const assets = join(root, "assets");
const mark = join(assets, "favicon.svg");

// Разметка чисто геометрическая, поэтому растеризация одинакова предсказуема и на Windows, и на CI.
// og-image.png собирается отдельно — со скриншота героя, чтобы типографика была та же, что на странице.
const sizes = [
  ["icon-96.png", 96],
  ["icon-180.png", 180],
  ["icon-192.png", 192],
  ["icon-512.png", 512],
];

mkdirSync(assets, { recursive: true });

for (const [name, size] of sizes) {
  await sharp(mark, { density: 384 }).resize(size, size).png().toFile(join(assets, name));
  console.log(`${name}: ${size}x${size}`);
}
