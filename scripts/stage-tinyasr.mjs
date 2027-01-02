// Bundle only the default offline language pack; the server checks it again against the signed catalogue.
import { createHash } from "node:crypto";
import { mkdir, readFile, writeFile } from "node:fs/promises";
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
  const response = await fetch("https://huggingface.co/amx-community/TinyASR-GGUF/resolve/" + revision + "/" + name);
  if (!response.ok) throw Error("TinyASR download: " + response.status);
  const bytes = Buffer.from(await response.arrayBuffer());
  if (!valid(bytes)) throw Error("TinyASR size or checksum mismatch");
  await mkdir(dir, { recursive: true });
  await writeFile(dest, bytes);
}
console.log("Verified " + name + " (" + pin[1] + " bytes)");
