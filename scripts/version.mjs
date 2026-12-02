#!/usr/bin/env node
// One version for everything that ships: the Rust workspace (server,
// protocol, E2EE), the web client and the desktop app (tauri.conf.json
// reads it from client/package.json).
//
//   node scripts/version.mjs            prints the version
//   node scripts/version.mjs 0.2.0      sets it everywhere (and the lockfiles)
//   node scripts/version.mjs --check v0.2.0
//                                      fails unless every file has 0.2.0
//                                      (the release workflow runs this on tags)

import { execFileSync } from "node:child_process";
import { readFileSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const SEMVER = /^\d+\.\d+\.\d+(-[0-9A-Za-z.-]+)?$/;

const files = {
  workspace: join(root, "Cargo.toml"),
  desktop: join(root, "client/src-tauri/Cargo.toml"),
  pkg: join(root, "client/package.json"),
  lock: join(root, "client/package-lock.json"),
};

const read = (path) => readFileSync(path, "utf8");
// Keep the line endings the file has.
const write = (path, text) => writeFileSync(path, text);

/** The `version = "…"` line of a Cargo manifest section. */
function cargoVersion(text, section) {
  const start = text.indexOf(`[${section}]`);
  if (start < 0) throw new Error(`no [${section}] section`);
  const rest = text.slice(start);
  const m = /^version\s*=\s*"([^"]+)"/m.exec(rest.slice(0, nextSection(rest)));
  if (!m) throw new Error(`no version in [${section}]`);
  return m[1];
}

function nextSection(rest) {
  const i = rest.slice(1).search(/^\[/m);
  return i < 0 ? rest.length : i + 1;
}

function setCargoVersion(text, section, version) {
  const start = text.indexOf(`[${section}]`);
  const rest = text.slice(start);
  const end = nextSection(rest);
  const body = rest.slice(0, end).replace(/^version\s*=\s*"[^"]+"/m, `version = "${version}"`);
  return text.slice(0, start) + body + rest.slice(end);
}

function versions() {
  const lock = JSON.parse(read(files.lock));
  return {
    "Cargo.toml": cargoVersion(read(files.workspace), "workspace.package"),
    "client/src-tauri/Cargo.toml": cargoVersion(read(files.desktop), "package"),
    "client/package.json": JSON.parse(read(files.pkg)).version,
    "client/package-lock.json": lock.version,
    'client/package-lock.json packages[""]': lock.packages?.[""]?.version,
  };
}

function setJsonVersion(path, version, lock = false) {
  const text = read(path);
  const data = JSON.parse(text);
  data.version = version;
  if (lock && data.packages?.[""]) data.packages[""].version = version;
  const eol = text.includes("\r\n") ? "\r\n" : "\n";
  write(path, JSON.stringify(data, null, 2).replace(/\n/g, eol) + eol);
}

const [arg, value] = process.argv.slice(2);

if (!arg) {
  const all = versions();
  const unique = new Set(Object.values(all));
  if (unique.size !== 1) {
    console.error("Versions differ:", all);
    process.exit(1);
  }
  console.log([...unique][0]);
} else if (arg === "--check") {
  const want = (value ?? "").replace(/^refs\/tags\//, "").replace(/^v/, "");
  const wrong = Object.entries(versions()).filter(([, v]) => v !== want);
  if (!SEMVER.test(want) || wrong.length) {
    console.error(`Expected version ${want || "(none)"} everywhere; differs in:`, Object.fromEntries(wrong));
    process.exit(1);
  }
  console.log(`All versions are ${want}.`);
} else {
  const version = arg.replace(/^v/, "");
  if (!SEMVER.test(version)) {
    console.error(`Not a version: ${arg}`);
    process.exit(1);
  }
  write(files.workspace, setCargoVersion(read(files.workspace), "workspace.package", version));
  write(files.desktop, setCargoVersion(read(files.desktop), "package", version));
  setJsonVersion(files.pkg, version);
  setJsonVersion(files.lock, version, true);
  // Update the workspace crates' entries in both Cargo.lock files.
  execFileSync("cargo", ["update", "--workspace", "--offline"], { cwd: root, stdio: "inherit" });
  execFileSync("cargo", ["update", "--workspace", "--offline"], {
    cwd: join(root, "client/src-tauri"),
    stdio: "inherit",
  });
  console.log(`Version set to ${version}. Commit, then tag: git tag v${version} && git push --tags`);
}
