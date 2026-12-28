// One-time, local migration with the same safeStorage API used by version 2.
// The desktop app does not load or bundle this script.
const { app, safeStorage } = require("electron");
const { spawnSync } = require("node:child_process");
const { existsSync, readFileSync, statSync } = require("node:fs");
const { homedir } = require("node:os");
const { isAbsolute, join } = require("node:path");

const data = process.env.TAKTGEBER_DATA || join(homedir(), ".taktgeber");
const binary = process.argv[2] ?? join(__dirname, "../src-tauri/target/release", process.platform === "win32" ? "archangel-protocol.exe" : "archangel-protocol");
app.setName("Branchbeat");
app.setPath("userData", process.env.TAKTGEBER_DATA ? join(data, "app") : join(app.getPath("appData"), "Taktgeber"));

function read(name) {
  const file = join(data, name);
  if (!existsSync(file)) return null;
  if (statSync(file).size > 2_000_000) throw Error();
  return safeStorage.decryptString(readFileSync(file));
}

function migrate() {
  if (!safeStorage.isEncryptionAvailable()) throw Error();
  if (process.platform === "linux" && safeStorage.getSelectedStorageBackend() === "basic_text") throw Error();
  const access = JSON.parse(read("access.bin") ?? "null");
  const github = read("github-app.bin");
  const child = spawnSync(binary, ["--import-v2"], {
    input: JSON.stringify({ access, github }), stdio: ["pipe", "ignore", "ignore"], windowsHide: true,
  });
  if (child.status !== 0) throw Error();
  console.log("Imported device credentials. The original files have been retained.");
  app.exit(0);
}

if (!app.requestSingleInstanceLock() || !isAbsolute(binary) || !existsSync(binary) || !statSync(binary).isFile()) {
  console.error("Quit both apps, then build version 3 here or supply the absolute path to its executable.");
  app.exit(1);
} else {
  app.whenReady().then(migrate).catch(() => {
    console.error("Import failed. Check the original profile, system keychain and version 3 build. Quit both apps first.");
    app.exit(1);
  });
}
