#!/usr/bin/env node
// One version for everything that ships: the Rust workspace (server,
// protocol, E2EE, host), the web client, the desktop app and the server
// app (their tauri.conf.json read it from package.json).
//
//   node scripts/version.mjs            prints the version (of the apps; the
//                                      website may still link the last full
//                                      release)
//   node scripts/version.mjs 0.2.0      sets it everywhere (and the lockfiles)
//   node scripts/version.mjs 0.2.0 --keep-website
//                                      the same, but the website keeps its links
//                                      (a release of the Windows server app
//                                      only, docs/RELEASING.md)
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
  serverApp: join(root, "server-app/src-tauri/Cargo.toml"),
  serverAppPkg: join(root, "server-app/package.json"),
  serverAppLock: join(root, "server-app/package-lock.json"),
};

// The website links the release's files by name (its CSP doesn't allow
// asking the GitHub API for the latest release).
const websites = ["website/index.html", "website/de/index.html"];
const DOWNLOAD = /releases\/download\/v([^/"]+)\/([^"]+)/g;
const LEAD = /(<p class="lead">\s*Rookla )([^\s·<]+)/g;

/** The one version a website page links, or a description of the mix. */
function websiteVersion(text) {
  const found = new Set();
  for (const [, tag, file] of text.matchAll(DOWNLOAD)) {
    found.add(file.includes(tag) ? tag : `${tag} (file ${file})`);
  }
  for (const [, , version] of text.matchAll(LEAD)) found.add(version);
  return found.size === 1 ? [...found][0] : `mixed: ${[...found].join(", ") || "none"}`;
}

function setWebsiteVersion(text, version) {
  return text
    .replace(DOWNLOAD, (_, tag, file) => `releases/download/v${version}/${file.split(tag).join(version)}`)
    .replace(LEAD, `$1${version}`);
}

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

function versions({ website = true } = {}) {
  const lock = JSON.parse(read(files.lock));
  return {
    "Cargo.toml": cargoVersion(read(files.workspace), "workspace.package"),
    "client/src-tauri/Cargo.toml": cargoVersion(read(files.desktop), "package"),
    "client/package.json": JSON.parse(read(files.pkg)).version,
    "client/package-lock.json": lock.version,
    'client/package-lock.json packages[""]': lock.packages?.[""]?.version,
    "server-app/src-tauri/Cargo.toml": cargoVersion(read(files.serverApp), "package"),
    "server-app/package.json": JSON.parse(read(files.serverAppPkg)).version,
    "server-app/package-lock.json": JSON.parse(read(files.serverAppLock)).version,
    ...(website
      ? Object.fromEntries(websites.map((page) => [page, websiteVersion(read(join(root, page)))]))
      : {}),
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
  const all = versions({ website: false });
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
  write(files.serverApp, setCargoVersion(read(files.serverApp), "package", version));
  setJsonVersion(files.serverAppPkg, version);
  setJsonVersion(files.serverAppLock, version, true);
  for (const page of value === "--keep-website" ? [] : websites) {
    const path = join(root, page);
    write(path, setWebsiteVersion(read(path), version));
  }
  // Update the workspace crates' entries in the Cargo.lock files.
  execFileSync("cargo", ["update", "--workspace", "--offline"], { cwd: root, stdio: "inherit" });
  for (const dir of ["client/src-tauri", "server-app/src-tauri"]) {
    execFileSync("cargo", ["update", "--workspace", "--offline"], { cwd: join(root, dir), stdio: "inherit" });
  }
  console.log(`Version set to ${version}. Commit, then tag: git tag v${version} && git push --tags`);
}
