// Generates THIRD_PARTY_LICENSES.md from `cargo metadata` (Rust) and node_modules (npm,
// production dependencies of ui/). Run with `npm run licenses`. Built-ins only.
import { execFileSync } from "node:child_process";
import { existsSync, readFileSync, readdirSync, writeFileSync, statSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const root = resolve(dirname(fileURLToPath(import.meta.url)), "..");

function fail(msg) {
  console.error(`third-party: ${msg}`);
  process.exit(1);
}

const LICENSE_NAME = /^(licen[cs]e|copying|notice)([-._].*)?$/i;

function readTexts(dir) {
  let names;
  try {
    names = readdirSync(dir);
  } catch {
    return [];
  }
  const texts = [];
  for (const n of names.filter((n) => LICENSE_NAME.test(n)).sort()) {
    const p = join(dir, n);
    try {
      if (!statSync(p).isFile()) continue;
      const t = readFileSync(p, "utf8").replace(/^﻿/, "").replace(/\r\n?/g, "\n").trim();
      if (t) texts.push(t);
    } catch {
      /* unreadable file: ignore */
    }
  }
  return texts;
}

// ---- Rust ----
let meta;
try {
  const out = execFileSync(
    "cargo",
    ["metadata", "--format-version", "1", "--locked", "--filter-platform", "x86_64-pc-windows-msvc"],
    { cwd: root, maxBuffer: 512 * 1024 * 1024, encoding: "utf8", stdio: ["ignore", "pipe", "pipe"] },
  );
  meta = JSON.parse(out);
} catch (e) {
  fail(`cargo metadata failed: ${(e.stderr || e.message || e).toString().trim()}`);
}

const byId = new Map(meta.packages.map((p) => [p.id, p]));
const nodes = new Map(meta.resolve.nodes.map((n) => [n.id, n]));
const members = new Set(meta.workspace_members);
const seen = new Set();
const stack = [...meta.workspace_members];
while (stack.length) {
  const id = stack.pop();
  if (seen.has(id)) continue;
  seen.add(id);
  const node = nodes.get(id);
  if (!node) continue;
  for (const d of node.deps) {
    if (d.dep_kinds.some((k) => k.kind === null || k.kind === "build")) stack.push(d.pkg);
  }
}

const entries = []; // { name, version, license, source, texts }
for (const id of seen) {
  if (members.has(id)) continue;
  const p = byId.get(id);
  const dir = dirname(p.manifest_path);
  let texts = readTexts(dir);
  if (texts.length === 0 && p.license_file) {
    try {
      const t = readFileSync(join(dir, p.license_file), "utf8").replace(/\r\n?/g, "\n").trim();
      if (t) texts = [t];
    } catch {
      /* fall through */
    }
  }
  entries.push({ name: p.name, version: p.version, license: p.license || "(unspecified)", source: "crates.io", texts });
}
const crateCount = entries.length;

// ---- npm ----
const uiPkgPath = join(root, "ui", "package.json");
if (!existsSync(uiPkgPath)) fail("ui/package.json not found");
if (!existsSync(join(root, "node_modules")) && !existsSync(join(root, "ui", "node_modules"))) {
  fail("node_modules is missing; run `npm install` first");
}
const uiPkg = JSON.parse(readFileSync(uiPkgPath, "utf8"));

function resolvePkg(name, fromDirs) {
  for (const base of fromDirs) {
    const dir = join(base, "node_modules", name);
    if (existsSync(join(dir, "package.json"))) return dir;
  }
  return null;
}

const npmSeen = new Set();
function walk(name, chain, optional) {
  const dir = resolvePkg(name, chain);
  if (!dir) {
    if (!optional) fail(`npm package "${name}" is not installed; run \`npm install\``);
    return;
  }
  const pj = JSON.parse(readFileSync(join(dir, "package.json"), "utf8"));
  const key = `${pj.name}@${pj.version}`;
  if (npmSeen.has(key)) return;
  npmSeen.add(key);
  let lic = pj.license;
  if (lic && typeof lic === "object") lic = lic.type;
  if (!lic && Array.isArray(pj.licenses)) lic = pj.licenses.map((l) => l.type).join(" OR ");
  entries.push({
    name: pj.name,
    version: pj.version,
    license: lic || "(unspecified)",
    source: "npm",
    texts: readTexts(dir),
  });
  const next = [dir, ...chain];
  for (const dep of Object.keys(pj.dependencies || {})) walk(dep, next, false);
  for (const dep of Object.keys(pj.optionalDependencies || {})) walk(dep, next, true);
}
const start = [join(root, "ui"), root];
for (const dep of Object.keys(uiPkg.dependencies || {})) walk(dep, start, false);
const npmCount = npmSeen.size;

// ---- Output ----
const cmp = (a, b) => (a < b ? -1 : a > b ? 1 : 0);
entries.sort((a, b) => cmp(a.name, b.name) || cmp(a.version, b.version) || cmp(a.source, b.source));

const missing = [];
const groups = new Map(); // text -> entries
for (const e of entries) {
  const text = e.texts.length
    ? [...new Set(e.texts)].join("\n\n---\n\n")
    : `(license text not included in package; license: ${e.license})`;
  if (!e.texts.length) missing.push(`${e.name}@${e.version}`);
  if (!groups.has(text)) groups.set(text, []);
  groups.get(text).push(e);
}

function fence(text) {
  let n = 3;
  const runs = text.match(/`+/g) || [];
  for (const r of runs) n = Math.max(n, r.length + 1);
  return "`".repeat(n);
}

const lines = [];
lines.push("# Third-party licenses", "");
lines.push("This file is generated by `npm run licenses`. Do not edit it by hand.", "");
lines.push("Optimizer includes the open-source components listed below. Each is licensed under its own terms.", "");
lines.push("| Name | Version | License | Source |", "| --- | --- | --- | --- |");
for (const e of entries) {
  lines.push(`| ${e.name} | ${e.version} | ${e.license.replace(/\|/g, "\|")} | ${e.source} |`);
}
lines.push("");
const groupList = [...groups.entries()]
  .map(([text, es]) => ({ text, names: es.map((e) => `${e.name} ${e.version}`).sort(cmp) }))
  .sort((a, b) => cmp(a.names[0], b.names[0]) || cmp(a.text, b.text));
groupList.forEach((g, i) => {
  lines.push(`## License group ${i + 1}`, "");
  lines.push(`Applies to: ${g.names.join(", ")}`, "");
  const f = fence(g.text);
  lines.push(f, g.text, f, "");
});
writeFileSync(join(root, "THIRD_PARTY_LICENSES.md"), lines.join("\n"), "utf8");

// ---- Report ----
const permissive = /^(MIT|Apache-2\.0|BSD-[23]-Clause|ISC|Zlib|Unicode-3\.0|Unicode-DFS-2016|0BSD|CC0-1\.0|BSL-1\.0|Unlicense|MIT-0|BlueOak-1\.0\.0|WITH|LLVM-exception|OR|AND|\(|\)|\/)$/;
const flagged = entries.filter((e) => !e.license.split(/\s+|\//).filter(Boolean).every((t) => permissive.test(t.replace(/[()]/g, "")) || t === "(" || t === ")" || /^[()]+$/.test(t)));
console.log(`crates: ${crateCount}, npm packages: ${npmCount}, license groups: ${groupList.length}`);
console.log(`missing license text (${missing.length}): ${missing.join(", ") || "none"}`);
console.log(`non-permissive or unknown (${flagged.length}):`);
for (const e of flagged) console.log(`  ${e.name}@${e.version} [${e.source}] ${e.license}`);
