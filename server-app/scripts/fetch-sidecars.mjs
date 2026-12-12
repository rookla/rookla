// Downloads and assembles the programs the server app bundles into
// src-tauri/sidecars/: PostgreSQL (theseus-rs/postgresql-binaries),
// LiveKit (livekit/livekit releases), rookla-server and the web client.
//
//   node scripts/fetch-sidecars.mjs [--debug] [--skip-server] [--skip-web]
//
// Downloads are cached in .cache/ and checked against the published
// SHA-256 sums. Needs `tar` (built into Windows 10+, macOS, Linux) and,
// on Linux/macOS, `unzip`.

import { createHash } from "node:crypto";
import { execFileSync, execSync } from "node:child_process";
import { cpSync, existsSync, mkdirSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const POSTGRES_VERSION = "18.7.0";
// The major version bundled before POSTGRES_VERSION's: clusters it created
// are migrated with pg_upgrade on first start (rookla-host pg_upgrade.rs),
// which downloads these binaries. When bumping POSTGRES_VERSION to a new
// major, set this to the release that was bundled until then.
const PREVIOUS_POSTGRES_VERSION = "17.12.0";
const LIVEKIT_VERSION = "1.13.11";

const here = dirname(fileURLToPath(import.meta.url));
const app = resolve(here, "..");
const repo = resolve(app, "..");
const cache = join(app, ".cache");
const out = join(app, "src-tauri", "sidecars");
const args = new Set(process.argv.slice(2));
const debug = args.has("--debug");

const platforms = {
  "win32-x64": { pg: "x86_64-pc-windows-msvc", livekit: "windows_amd64", archive: "zip", exe: ".exe" },
  "win32-arm64": { pg: "aarch64-pc-windows-msvc", livekit: "windows_arm64", archive: "zip", exe: ".exe" },
  "linux-x64": { pg: "x86_64-unknown-linux-gnu", livekit: "linux_amd64", archive: "tar.gz", exe: "" },
  "linux-arm64": { pg: "aarch64-unknown-linux-gnu", livekit: "linux_arm64", archive: "tar.gz", exe: "" },
  // LiveKit publishes no macOS builds: voice is off there.
  "darwin-x64": { pg: "x86_64-apple-darwin", livekit: null, archive: null, exe: "" },
  "darwin-arm64": { pg: "aarch64-apple-darwin", livekit: null, archive: null, exe: "" },
};
const platform = platforms[`${process.platform}-${process.arch}`];
if (!platform) throw new Error(`unsupported platform ${process.platform}-${process.arch}`);

function sha256(file) {
  return createHash("sha256").update(readFileSync(file)).digest("hex");
}

async function download(url, file) {
  if (existsSync(file)) return file;
  console.log(`downloading ${url}`);
  const res = await fetch(url, { redirect: "follow" });
  if (!res.ok) throw new Error(`${url}: HTTP ${res.status}`);
  mkdirSync(dirname(file), { recursive: true });
  writeFileSync(`${file}.part`, Buffer.from(await res.arrayBuffer()));
  rmSync(file, { force: true });
  cpSync(`${file}.part`, file);
  rmSync(`${file}.part`);
  return file;
}

async function text(url) {
  const res = await fetch(url, { redirect: "follow" });
  if (!res.ok) throw new Error(`${url}: HTTP ${res.status}`);
  return res.text();
}

function verify(file, expected) {
  const actual = sha256(file);
  if (actual !== expected.toLowerCase()) {
    rmSync(file, { force: true });
    throw new Error(`checksum mismatch for ${file}: ${actual} != ${expected}`);
  }
}

function extract(archive, dir) {
  rmSync(dir, { recursive: true, force: true });
  mkdirSync(dir, { recursive: true });
  if (archive.endsWith(".zip") && process.platform !== "win32") {
    execFileSync("unzip", ["-q", archive, "-d", dir], { stdio: "inherit" });
  } else {
    // On Windows use the system's bsdtar (handles .zip too), not a GNU
    // tar from Git that reads "D:" as a remote host.
    const tar = process.platform === "win32" ? join(process.env.SystemRoot ?? "C:\\Windows", "System32", "tar.exe") : "tar";
    execFileSync(tar, ["-xf", archive, "-C", dir], { stdio: "inherit" });
  }
}

async function postgres() {
  const name = `postgresql-${POSTGRES_VERSION}-${platform.pg}.tar.gz`;
  const base = `https://github.com/theseus-rs/postgresql-binaries/releases/download/${POSTGRES_VERSION}`;
  const file = await download(`${base}/${name}`, join(cache, name));
  const sum = (await text(`${base}/${name}.sha256`)).trim().split(/\s+/)[0];
  verify(file, sum);
  const tmp = join(cache, "pg-extract");
  extract(file, tmp);
  // The archive has one top-level folder.
  const top = readdirSync(tmp).map((d) => join(tmp, d)).find((d) => existsSync(join(d, "bin")));
  if (!top) throw new Error("unexpected PostgreSQL archive layout");
  const dest = join(out, "postgres");
  rmSync(dest, { recursive: true, force: true });
  // verbatimSymlinks: the Linux libraries are relative symlinks (libpq.so →
  // libpq.so.5.18); by default cpSync points them at the temporary folder
  // removed below (and ignores `dereference` for nested entries).
  for (const part of ["bin", "lib", "share"]) {
    if (existsSync(join(top, part))) cpSync(join(top, part), join(dest, part), { recursive: true, verbatimSymlinks: true });
  }
  rmSync(tmp, { recursive: true, force: true });
  // Not needed to run a database: PL/Python with its bundled Python,
  // static/import libraries, documentation.
  const unneeded = [
    (dir, f) => dir === "bin" && (f === "Lib" || f === "DLLs" || /^python\d*\.dll$/i.test(f)),
    (dir, f) => dir === "lib" && (/\.(a|lib)$/i.test(f) || /^plpython/i.test(f) || f === "pgxs"),
    (dir, f) => dir === "share" && f === "doc",
  ];
  for (const dir of ["bin", "lib", "share"]) {
    const path = join(dest, dir);
    if (!existsSync(path)) continue;
    for (const f of readdirSync(path)) {
      if (unneeded.some((test) => test(dir, f))) rmSync(join(path, f), { recursive: true, force: true });
    }
  }
  // Where the host gets the previous major's binaries for pg_upgrade.
  const previous = `postgresql-${PREVIOUS_POSTGRES_VERSION}-${platform.pg}.tar.gz`;
  const previousBase = `https://github.com/theseus-rs/postgresql-binaries/releases/download/${PREVIOUS_POSTGRES_VERSION}`;
  const previousSum = (await text(`${previousBase}/${previous}.sha256`)).trim().split(/\s+/)[0];
  if (!/^[0-9a-f]{64}$/i.test(previousSum)) throw new Error(`bad checksum for ${previous}`);
  const upgrade = { version: PREVIOUS_POSTGRES_VERSION, url: `${previousBase}/${previous}`, sha256: previousSum.toLowerCase() };
  writeFileSync(join(dest, "upgrade.json"), JSON.stringify(upgrade, null, 2) + "\n");
  console.log(`PostgreSQL ${POSTGRES_VERSION} → ${dest} (upgrades from ${PREVIOUS_POSTGRES_VERSION})`);
}

async function livekit() {
  const dest = join(out, "livekit");
  rmSync(dest, { recursive: true, force: true });
  if (!platform.livekit) {
    console.log("LiveKit: no build for this platform, voice will be unavailable");
    return;
  }
  const name = `livekit_${LIVEKIT_VERSION}_${platform.livekit}.${platform.archive}`;
  const base = `https://github.com/livekit/livekit/releases/download/v${LIVEKIT_VERSION}`;
  const file = await download(`${base}/${name}`, join(cache, name));
  const sums = await text(`${base}/checksums.txt`);
  const line = sums.split("\n").find((l) => l.trim().endsWith(name));
  if (!line) throw new Error(`no checksum for ${name}`);
  verify(file, line.trim().split(/\s+/)[0]);
  extract(file, dest);
  const exe = `livekit-server${platform.exe}`;
  if (!existsSync(join(dest, exe))) throw new Error(`${exe} not found in ${name}`);
  for (const f of readdirSync(dest)) if (f !== exe && !/^LICENSE/i.test(f)) rmSync(join(dest, f), { recursive: true, force: true });
  console.log(`LiveKit ${LIVEKIT_VERSION} → ${dest}`);
}

function server() {
  const profile = debug ? "debug" : "release";
  if (!args.has("--skip-server")) {
    const cargoArgs = ["build", "-p", "rookla-server", ...(debug ? [] : ["--release"])];
    execFileSync("cargo", cargoArgs, { cwd: repo, stdio: "inherit" });
  }
  const exe = `rookla-server${platform.exe}`;
  cpSync(join(repo, "target", profile, exe), join(out, exe));
  console.log(`rookla-server (${profile}) → ${join(out, exe)}`);
}

function web() {
  const client = join(repo, "client");
  if (!args.has("--skip-web")) {
    execSync("npm run build", { cwd: client, stdio: "inherit" });
  }
  const dest = join(out, "web");
  rmSync(dest, { recursive: true, force: true });
  cpSync(join(client, "dist"), dest, { recursive: true });
  console.log(`web client → ${dest}`);
}

mkdirSync(out, { recursive: true });
await postgres();
await livekit();
server();
web();
