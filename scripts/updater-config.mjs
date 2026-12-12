// Adds the updater's public key (env PUBKEY) to a tauri.updater.conf.json.
// The Tauri CLI checks the configured key when it signs updater bundles, so
// it must be in the config as well as compiled into the app.
//
//   PUBKEY=... node scripts/updater-config.mjs client/src-tauri/tauri.updater.conf.json
import { readFileSync, writeFileSync } from "node:fs";

const [file] = process.argv.slice(2);
const pubkey = process.env.PUBKEY?.trim();
if (!file || !pubkey) throw new Error("usage: PUBKEY=<key> node scripts/updater-config.mjs <config file>");

const config = JSON.parse(readFileSync(file, "utf8"));
config.plugins = { ...config.plugins, updater: { ...config.plugins?.updater, pubkey } };
writeFileSync(file, JSON.stringify(config, null, 2) + "\n");
console.log(`Updater public key written to ${file}.`);
