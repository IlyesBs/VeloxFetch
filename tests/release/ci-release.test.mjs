// scripts/ci-release.sh (the Build workflow's publishing step) against a stand-in `gh` and `git`: nothing reaches GitHub.
import { test } from "node:test";
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import crypto from "node:crypto";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..", "..");
const V = fs.readFileSync(path.join(ROOT, "Cargo.toml"), "utf8").match(/^version = "([^"]+)"/m)[1];
const skip = process.platform !== "linux" && "the workflow publishes from Linux";
const SHA = "a".repeat(40);

const BUILT = {
  "VeloxFetch-windows-x64-main": [`VeloxFetch_${V}_x64-setup.exe`, "VeloxFetch-portable.zip"],
  "VeloxFetch-linux-x64-main": [`VeloxFetch_${V}_amd64.deb`, `VeloxFetch-${V}-1.x86_64.rpm`, `VeloxFetch_${V}_amd64.AppImage`],
};
const RELEASED = [
  `VeloxFetch-${V}-Windows-Setup.exe`, `VeloxFetch-${V}-Windows-Portable.zip`, `VeloxFetch-${V}-Linux-Ubuntu-Debian.deb`,
  `VeloxFetch-${V}-Linux-Fedora-openSUSE.rpm`, `VeloxFetch-${V}-Linux-Any.AppImage`,
].sort();

/** `keys`: the trusted update keys of the project the script runs in (a small copy of it). */
function setup(t, keys = "velox-update-key-v1 " + "a".repeat(64) + "\n") {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "velox-ci-release-"));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  for (const [system, names] of Object.entries(BUILT)) {
    const d = path.join(dir, "artifacts", system);
    fs.mkdirSync(d, { recursive: true });
    const sums = names.map((n) => {
      const body = `${system} ${n}`;
      fs.writeFileSync(path.join(d, n), body);
      return `${crypto.createHash("sha256").update(body).digest("hex")}  ${n}\n`;
    });
    fs.writeFileSync(path.join(d, "SHA256SUMS.txt"), sums.join(""));
  }
  const project = path.join(dir, "checkout");
  for (const f of ["scripts/ci-release.sh", "scripts/update-key.mjs", "Cargo.toml"]) fs.cpSync(path.join(ROOT, f), path.join(project, f));
  fs.mkdirSync(path.join(project, "apps/desktop/src-tauri"), { recursive: true });
  fs.writeFileSync(path.join(project, "apps/desktop/src-tauri/update-keys.txt"), keys);
  const bin = path.join(dir, "bin");
  fs.mkdirSync(bin);
  // The stand-in answers from variables and writes down every call.
  fs.writeFileSync(path.join(bin, "gh"), `#!/usr/bin/env bash
printf '%s\\n' "$*" >> "$LOG"
case "$1 $2" in
  "api "*) case "$FAKE" in published) exit 0 ;; down) echo "gh: HTTP 500" >&2; exit 1 ;; *) echo "gh: Not Found (HTTP 404)" >&2; exit 1 ;; esac ;;
  "release view") case "$*" in *isDraft*) [ -n "$DRAFT_BY" ] && echo "$DRAFT_BY" || exit 1 ;; *) (cd "$OUT" && stat -c '%n %s' -- * | { [ "$FAKE" = short ] && tail -n +2 || cat; }) ;; esac ;;
  "release create") while [ $# -gt 0 ]; do [ "$1" = --notes-file ] && cp "$2" "$LOG.notes"; shift; done ;;
esac
exit 0
`, { mode: 0o755 });
  fs.writeFileSync(path.join(bin, "git"), `#!/usr/bin/env bash\n[ -z "$TAG_SHA" ] || printf '%s\\trefs/tags/v${V}\\n' "$TAG_SHA"\n`, { mode: 0o755 });
  const log = path.join(dir, "log");
  const out = path.join(dir, "out");
  const run = (args, env = {}) => spawnSync("bash", [path.join(project, "scripts", "ci-release.sh"), ...args], {
    encoding: "utf8",
    env: { PATH: `${bin}:${process.env.PATH}`, HOME: dir, LOG: log, OUT: out, FAKE: "", DRAFT_BY: "", TAG_SHA: "", GITHUB_REPOSITORY: "o/r", GITHUB_SHA: SHA, ...env },
  });
  const calls = () => (fs.existsSync(log) ? fs.readFileSync(log, "utf8") : "");
  return { dir, out, run, calls, log, artifacts: path.join(dir, "artifacts") };
}

test("a version not published yet may be built; a published one, a taken tag or no answer stops the run", { skip }, (t) => {
  const s = setup(t, "velox-update-key-v1 " + "a".repeat(64) + "\n");
  const bare = setup(t, "# no key\n").run(["check"]);
  assert.notEqual(bare.status, 0);
  assert.match(bare.stderr, /could never update themselves/);
  const ok = s.run(["check"]);
  assert.equal(ok.status, 0, ok.stderr);
  assert.equal(ok.stdout.trim(), V);
  assert.equal(s.run(["check"], { TAG_SHA: SHA }).status, 0, "the tag of this very commit");
  for (const [env, why] of [[{ FAKE: "published" }, /already published/], [{ TAG_SHA: "b".repeat(40) }, /another commit/], [{ FAKE: "down" }, /could not ask GitHub/]]) {
    const r = s.run(["check"], env);
    assert.notEqual(r.status, 0);
    assert.match(r.stderr, why);
  }
});

test("the release holds every system's package, the same five files as v2.0.1", { skip }, (t) => {
  const s = setup(t);
  const r = s.run(["collect", s.artifacts, s.out]);
  assert.equal(r.status, 0, r.stderr);
  assert.deepEqual(fs.readdirSync(s.out).sort(), RELEASED);
  // Each is the right system's file.
  for (const n of RELEASED) assert.match(fs.readFileSync(path.join(s.out, n), "utf8"), n.includes("Windows") ? /^VeloxFetch-windows-x64-main / : /^VeloxFetch-linux-x64-main /, n);
});

test("a missing system or a damaged file: no release", { skip }, (t) => {
  const s = setup(t);
  fs.appendFileSync(path.join(s.artifacts, "VeloxFetch-linux-x64-main", `VeloxFetch_${V}_amd64.deb`), "x");
  assert.match(s.run(["collect", s.artifacts, s.out]).stderr, /damaged/);
  const s2 = setup(t);
  fs.rmSync(path.join(s2.artifacts, "VeloxFetch-windows-x64-main"), { recursive: true });
  assert.match(s2.run(["collect", s2.artifacts, s2.out]).stderr, /setup\.exe was not built/);
});

test("filled as a draft, checked, then made public as the latest", { skip }, (t) => {
  const s = setup(t);
  s.run(["collect", s.artifacts, s.out]);
  const r = s.run(["publish", s.out], { RELEASE_NOTES: "New: `$(touch hacked)` & more" });
  assert.equal(r.status, 0, r.stderr);
  const calls = s.calls();
  assert.match(calls, new RegExp(`release create v${V} .*--draft --target ${SHA} .*--generate-notes`));
  assert.ok(calls.indexOf("release create") < calls.indexOf("--draft=false --latest"));
  const notes = fs.readFileSync(`${s.log}.notes`, "utf8");
  assert.ok(notes.includes("\nNew: `$(touch hacked)` & more\n"), "the typed text is text, never a command");
  assert.ok(!fs.existsSync(path.join(ROOT, "hacked")));
  for (const n of RELEASED) assert.ok(notes.includes(`\`${n}\``), `the table names ${n}`);
});

test("an incomplete draft is never made public; only the workflow's own leftover draft is replaced", { skip }, (t) => {
  const s = setup(t);
  s.run(["collect", s.artifacts, s.out]);
  const short = s.run(["publish", s.out], { FAKE: "short" });
  assert.notEqual(short.status, 0);
  assert.doesNotMatch(s.calls(), /--draft=false/);
  assert.match(s.run(["publish", s.out], { DRAFT_BY: "someone" }).stderr, /made by someone/);
  assert.doesNotMatch(s.calls(), /release delete/);
  assert.equal(s.run(["publish", s.out], { DRAFT_BY: "github-actions[bot]" }).status, 0);
  assert.match(s.calls(), /release delete/);
});

test("the list installed copies update from: signed with the release's own names, or said loudly that it is not", { skip }, (t) => {
  const s = setup(t);
  s.run(["collect", s.artifacts, s.out]);
  const none = s.run(["sign", s.out]);
  assert.equal(none.status, 0);
  assert.match(none.stdout, /::warning::This release is NOT signed/);
  assert.deepEqual(fs.readdirSync(s.out).sort(), RELEASED);
  // A throwaway key, as the owner's tool makes it, in a copy of the project that trusts it.
  const proj = path.join(s.dir, "project");
  for (const f of ["scripts/ci-release.sh", "scripts/update-key.mjs", "Cargo.toml"]) fs.cpSync(path.join(ROOT, f), path.join(proj, f));
  const keys = path.join(proj, "apps", "desktop", "src-tauri", "update-keys.txt");
  fs.mkdirSync(path.dirname(keys), { recursive: true });
  const pass = "a throwaway passphrase";
  const keyFile = path.join(s.dir, "key.json");
  const made = spawnSync("python3", ["-I", path.join(ROOT, "tests/release/pty-run.py"), pass, "60", "node", path.join(proj, "scripts/update-key.mjs"), "generate", "--out", keyFile], { encoding: "utf8" });
  assert.equal(made.status, 0, made.stdout);
  const env = { PATH: process.env.PATH, GITHUB_REPOSITORY: "o/r", GITHUB_SHA: SHA, GITHUB_ACTIONS: "true", UPDATE_SIGNING_KEY: fs.readFileSync(keyFile, "utf8"), UPDATE_SIGNING_PASSPHRASE: pass };
  const sign = (extra = {}) => spawnSync("bash", [path.join(proj, "scripts/ci-release.sh"), "sign", s.out], { encoding: "utf8", env: { ...env, ...extra } });
  const r = sign();
  assert.equal(r.status, 0, r.stderr);
  const doc = JSON.parse(fs.readFileSync(path.join(s.out, "latest.json"), "utf8"));
  assert.equal(doc.version, V);
  assert.deepEqual(doc.packages.map((p) => p.target), ["linux-x86_64-appimage", "linux-x86_64-deb", "linux-x86_64-rpm", "windows-x86_64-nsis"]);
  for (const p of doc.packages) assert.equal(p.url, `https://github.com/IlyesBs/VeloxFetch/releases/download/v${V}/${p.name}`);
  for (const out of [r.stdout, r.stderr]) assert.ok(!out.includes(pass) && !out.includes("ciphertext"), "no secret in the log");
  // A wrong passphrase, or outside GitHub: nothing is signed.
  fs.rmSync(path.join(s.out, "latest.json.sig"));
  assert.notEqual(sign({ UPDATE_SIGNING_PASSPHRASE: "another passphrase!!" }).status, 0);
  assert.notEqual(sign({ GITHUB_ACTIONS: "" }).status, 0);
  assert.ok(!fs.existsSync(path.join(s.out, "latest.json.sig")));
});
