// Bundle only the default offline language pack; the server checks it again against the signed catalogue.
import { createHash } from "node:crypto";
import { mkdir, readFile, rename, mkdtemp, rm } from "node:fs/promises";
import { execFileSync } from "node:child_process";
import { join } from "node:path";
import { fileURLToPath } from "node:url";

const source = fileURLToPath(new URL("../crates/speech-server/src/components/families/audio/tinyasr", import.meta.url));
const meta = await readFile(source + ".rs", "utf8");
const revision = meta.match(/FIRST_REVISION: &str = "([a-f0-9]{40})"/)?.[1];
const unit = meta.match(/FILE_MODEL: &str = "([a-z0-9-]+)"/)?.[1];
const row = (await readFile(join(source, "catalog.rs"), "utf8")).split("\n").find(line => line.includes('("' + unit + '",'));
const pin = row?.match(/Pin\((\d+), "([a-f0-9]{64})"\)/);
if (!revision || !unit || !pin || !process.argv[2]) throw Error("Missing TinyASR staging root or pin");
const name = unit + "-q4_0.gguf";
const dir = join(process.argv[2], "starter", "models", "TinyASR-GGUF");
const dest = join(dir, name);
const valid = bytes => bytes.length === Number(pin[1]) && createHash("sha256").update(bytes).digest("hex") === pin[2];
const current = await readFile(dest).catch(e => { if (e.code !== "ENOENT") throw e; });
if (!current || !valid(current)) {
  await mkdir(dir, { recursive: true });
  const stage = await mkdtemp(join(dir, ".hf-"));
  try {
    execFileSync(process.platform === "win32" ? "python" : "python3", [
      "-B", fileURLToPath(new URL("./hf_asset.py", import.meta.url)), revision, name, stage
    ], { stdio: "inherit" });
    const file = join(stage, name);
    if (!valid(await readFile(file))) throw Error("TinyASR size or checksum mismatch");
    await rename(file, dest);
  } finally {
    await rm(stage, { recursive: true, force: true });
  }
}
console.log("Verified " + name + " (" + pin[1] + " bytes)");
