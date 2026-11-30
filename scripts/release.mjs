// Builds, signs and publishes a SaveFileManager release that installed apps
// can update to.
//
// Usage (PowerShell):
//   $env:TAURI_SIGNING_PRIVATE_KEY_PASSWORD = "<key password>"
//   npm run release -- "What changed in this version"
//
// Before running: bump "version" in src-tauri/tauri.conf.json, package.json and
// src-tauri/Cargo.toml, and commit everything.
//
// The private key is read from %USERPROFILE%\.tauri\savefilemanager.key unless
// TAURI_SIGNING_PRIVATE_KEY is already set. Never commit that key.

import { execFileSync } from "node:child_process";
import { existsSync, readFileSync, writeFileSync } from "node:fs";
import { homedir } from "node:os";
import { join } from "node:path";

const REPO = "Rokziell/savefilemanager";
const root = join(import.meta.dirname, "..");

function run(cmd, args, opts = {}) {
  // npm is a .cmd script on Windows and needs a shell; everything else runs
  // directly, so arguments with spaces (title, notes) reach it intact.
  const shell = cmd === "npm" && process.platform === "win32";
  return execFileSync(cmd, args, { cwd: root, stdio: "inherit", shell, ...opts });
}
function output(cmd, args) {
  return execFileSync(cmd, args, { cwd: root, encoding: "utf8" }).trim();
}
function fail(msg) {
  console.error(`\nRelease stopped: ${msg}`);
  process.exit(1);
}

const notes = process.argv.slice(2).join(" ").trim();
if (!notes) fail('give release notes, e.g. npm run release -- "Fixed X, added Y"');

const version = JSON.parse(readFileSync(join(root, "src-tauri/tauri.conf.json"), "utf8")).version;
const tag = `v${version}`;

if (output("git", ["status", "--porcelain"])) fail("commit your changes first (git status is not clean).");
if (output("git", ["tag", "--list", tag])) fail(`tag ${tag} already exists. Bump the version first.`);
try {
  output("gh", ["release", "view", tag, "--repo", REPO]);
  fail(`release ${tag} already exists on GitHub. Bump the version first.`);
} catch {
  /* not found: good */
}

if (!process.env.TAURI_SIGNING_PRIVATE_KEY) {
  const keyPath = join(homedir(), ".tauri", "savefilemanager.key");
  if (!existsSync(keyPath)) fail(`signing key not found at ${keyPath}.`);
  process.env.TAURI_SIGNING_PRIVATE_KEY = keyPath;
}
if (process.env.TAURI_SIGNING_PRIVATE_KEY_PASSWORD === undefined)
  fail("set TAURI_SIGNING_PRIVATE_KEY_PASSWORD to the signing key's password.");

console.log(`\nBuilding SaveFileManager ${version}…\n`);
run("npm", ["run", "tauri", "build"]);

const bundle = join(root, "src-tauri/target/release/bundle");
const setup = `SaveFileManager_${version}_x64-setup.exe`;
const msi = `SaveFileManager_${version}_x64_en-US.msi`;
const setupPath = join(bundle, "nsis", setup);
const msiPath = join(bundle, "msi", msi);
for (const p of [setupPath, `${setupPath}.sig`, msiPath])
  if (!existsSync(p)) fail(`expected build output is missing: ${p}`);

// The updater downloads this file from the latest release to learn about new versions.
const latest = {
  version,
  notes,
  pub_date: new Date().toISOString(),
  platforms: {
    "windows-x86_64": {
      signature: readFileSync(`${setupPath}.sig`, "utf8").trim(),
      url: `https://github.com/${REPO}/releases/download/${tag}/${setup}`,
    },
  },
};
const latestPath = join(bundle, "latest.json");
writeFileSync(latestPath, JSON.stringify(latest, null, 2));

run("git", ["push", "origin", "HEAD"]);
run("gh", [
  "release", "create", tag, setupPath, msiPath, latestPath,
  "--repo", REPO, "--target", output("git", ["rev-parse", "HEAD"]),
  "--title", `SaveFileManager ${version}`, "--notes", notes,
]);
console.log(`\nPublished ${tag}. Installed apps will offer this update on their next start.`);
