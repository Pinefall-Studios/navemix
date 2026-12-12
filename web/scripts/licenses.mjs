import { copyFileSync, readFileSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { dirname, join } from "node:path";

// Vite copies the font license from public/. Keep the other notices alongside it.
copyFileSync("../LICENSE", "dist/LICENSE.txt");
const require = createRequire(import.meta.url);
const dom = require.resolve("react-dom");
const entries = [
  ["React", require.resolve("react")],
  ["React DOM", dom],
  ["Scheduler", createRequire(dom).resolve("scheduler")],
];

// Group packages with identical notices, retaining changes on dependency upgrades.
const notices = new Map();
for (const [name, entry] of entries) {
  const text = readFileSync(join(dirname(entry), "LICENSE"), "utf8");
  if (!notices.has(text)) notices.set(text, []);
  notices.get(text).push(name);
}
const sections = Array.from(notices, ([text, names]) => names.join(", ") + "\n\n" + text);
writeFileSync("dist/THIRD-PARTY-NOTICES.txt", sections.join("\n\n"));
