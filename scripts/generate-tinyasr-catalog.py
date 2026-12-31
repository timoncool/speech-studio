"""Generate the server and UI TinyASR tables from local release pins only."""

import argparse
from concurrent.futures import ThreadPoolExecutor
import hashlib
import subprocess
import zlib
import json
import re
import sys
from pathlib import Path
from urllib.parse import urlsplit

ROOT = Path(__file__).resolve().parents[1]
PINS = ROOT / "distribution/components-src/tinyasr/pins.json"
SERVER = ROOT / "crates/speech-server/src/components/families/audio/tinyasr/catalog.rs"
UI = ROOT / "frontend/src/lib/tinyAsrPackLanguages.json"

HEX64 = re.compile(r"[0-9a-f]{64}\Z")
HEX40 = re.compile(r"[0-9a-f]{40}\Z")
UNIT = re.compile(r"tinyasr-([a-z]{2,3}(?:-[a-z]{2,3})*)\Z")
LANGUAGE = re.compile(r"[a-z]{2,3}(?:[-_][^\W_]+)*\Z", re.UNICODE)
ROW_KEYS = {
    "blob", "bytes", "decoded_bytes", "decoded_sha256", "format", "languages",
    "license", "path", "sha256", "type", "unit", "url",
}
TOP_KEYS = {"repository", "commit", "api", "header_sha256", "exports", "licenses", "files"}
VAD_UNIT = "tinyasr-silero"
VAD_PATH = "models/silero_vad.onnx.gz"


def _object_without_duplicate_keys(pairs):
    result = {}
    for key, value in pairs:
        if key in result:
            raise ValueError(f"duplicate JSON key: {key}")
        result[key] = value
    return result


def load_pins(path=PINS):
    try:
        return json.loads(path.read_text(encoding="utf-8"), object_pairs_hook=_object_without_duplicate_keys)
    except (OSError, UnicodeError, json.JSONDecodeError, ValueError) as exc:
        raise ValueError(f"cannot read pinned catalog {path}: {exc}") from exc


def _need(condition, message):
    if not condition:
        raise ValueError(message)


def _valid_url(value, label):
    _need(isinstance(value, str), f"invalid {label}: expected URL string")
    parsed = urlsplit(value)
    _need(
        parsed.scheme == "https" and parsed.netloc and not parsed.username and not parsed.password
        and not parsed.query and not parsed.fragment,
        f"invalid {label}: expected an HTTPS URL without credentials/query/fragment",
    )
    return parsed


def validate_data(data):
    _need(isinstance(data, dict), "pins must be a JSON object")
    _need(set(data) == TOP_KEYS, "unexpected or missing top-level pin fields")
    _need(type(data["api"]) is int and data["api"] == 10, "expected integer pins API 10")
    commit = data["commit"]
    _need(isinstance(commit, str) and HEX40.fullmatch(commit), "expected a full lowercase source revision")
    _need(isinstance(data["header_sha256"], str) and HEX64.fullmatch(data["header_sha256"]), "invalid header SHA-256")

    _need(data["repository"] == "https://github.com/dkaraush/tinyasr", "unexpected source repository")
    repository = _valid_url(data["repository"], "repository")
    owner, repo = repository.path.strip("/").split("/", 1)
    raw_prefix = f"https://raw.githubusercontent.com/{owner}/{repo}/{commit}/"

    exports = data["exports"]
    _need(isinstance(exports, list) and exports and all(isinstance(x, str) and x for x in exports), "invalid exported symbol list")
    _need(len(exports) == len(set(exports)), "duplicate exported symbol")
    licenses = data["licenses"]
    _need(isinstance(licenses, dict), "invalid license metadata")
    _need(licenses.get("code_and_models") == "Apache-2.0" and licenses.get("silero_vad") == "MIT", "unexpected license metadata")
    for key in ("license_url", "evidence"):
        parsed = _valid_url(licenses.get(key), f"licenses.{key}")
        _need(parsed.netloc == "raw.githubusercontent.com" and parsed.path == f"/{owner}/{repo}/{commit}/" + ("LICENSE" if key == "license_url" else "README.md"),
              f"licenses.{key} does not match the pinned source revision")
    _need(isinstance(licenses.get("license_sha256"), str) and HEX64.fullmatch(licenses["license_sha256"]), "invalid license SHA-256")

    rows = data["files"]
    _need(isinstance(rows, list) and rows, "pins must contain file entries")
    seen = {key: set() for key in ("unit", "path", "url", "blob", "sha256", "decoded_sha256")}
    vad_count = 0
    model_count = 0
    for index, row in enumerate(rows):
        label = f"files[{index}]"
        _need(isinstance(row, dict) and set(row) == ROW_KEYS, f"{label}: unexpected or missing fields")
        unit = row["unit"]
        _need(isinstance(unit, str) and unit, f"{label}: invalid unit")
        for key in ("unit", "path", "url", "blob", "sha256", "decoded_sha256"):
            value = row[key]
            _need(isinstance(value, str) and value, f"{label}: invalid {key}")
            _need(value not in seen[key], f"duplicate {key} in pins: {value}")
            seen[key].add(value)
        _need(HEX40.fullmatch(row["blob"]), f"{label}: invalid Git blob ID")
        for key in ("sha256", "decoded_sha256"):
            _need(HEX64.fullmatch(row[key]), f"{label}: invalid {key}")
        for key in ("bytes", "decoded_bytes"):
            _need(type(row[key]) is int and row[key] > 0, f"{label}: invalid {key}")
        path = row["path"]
        _need(not path.startswith("/") and "\\" not in path and all(part not in ("", ".", "..") for part in path.split("/")),
              f"{label}: unsafe or non-canonical artifact path")
        _need(row["url"] == raw_prefix + path, f"{label}: archive URL does not match repository, revision, and path")
        tags = row["languages"]
        _need(isinstance(tags, list), f"{label}: languages must be a list")
        _need(all(isinstance(tag, str) and LANGUAGE.fullmatch(tag) for tag in tags), f"{label}: invalid language tag")
        _need(len(tags) == len(set(tags)), f"{label}: duplicate language tag")

        if unit == VAD_UNIT:
            vad_count += 1
            _need(row["type"] == "vad" and path == VAD_PATH and row["format"] == "onnx" and not tags,
                  f"{label}: inconsistent Silero VAD metadata")
            _need(row["license"] == "MIT", f"{label}: Silero VAD must retain its MIT license")
        else:
            model_count += 1
            match = UNIT.fullmatch(unit)
            _need(bool(match), f"{label}: invalid TinyASR model unit")
            _need(row["type"] == "int4" and row["format"] in {"TZF3", "TZF4", "TZF5", "TZF6", "TZF7"},
                  f"{label}: unsupported model type/format")
            _need(path == f"models/{match[1]}.tzf.gz", f"{label}: archive path does not match model unit")
            _need(bool(tags), f"{label}: model has no language tags")
            language_codes = {re.split("[-_]", tag, maxsplit=1)[0] for tag in tags}
            # The Uzbek tokenizer also exposes English; only the declared tags are valid.
            expected = set(match[1].split("-")) | ({"en"} if match[1] == "uz" else set())
            _need(expected == language_codes,
                  f"{label}: model unit languages do not match declared language tags")
            _need(row["license"] == "Apache-2.0", f"{label}: model must retain its Apache-2.0 license")
    _need(vad_count == 1, "expected exactly one Silero VAD entry")
    _need(model_count > 0, "expected at least one TinyASR model entry")
    return rows


def _model_languages(data, path):
    pos = 4

    def take(n):
        nonlocal pos
        pos += n
        _need(pos <= len(data), f"{path}: truncated TZF header")
        return data[pos - n:pos]

    def number(n=4):
        return int.from_bytes(take(n), "little")

    def string():
        return take(number(2)).decode("utf-8")

    config = {string(): number() for _ in range(number())}
    text = {string(): string() for _ in range(number())}
    return [text[f"lang.{i}"] for i in range(config["n_langs"])]


def check_archive(row, raw):
    path = row["path"]
    _need(len(raw) == row["bytes"] and hashlib.sha256(raw).hexdigest() == row["sha256"],
          f"{path}: archive digest or length mismatch")
    decoder = zlib.decompressobj(31)
    data = decoder.decompress(raw, row["decoded_bytes"] + 1)
    _need(decoder.eof and not decoder.unused_data and not decoder.unconsumed_tail,
          f"{path}: expected one complete gzip member")
    _need(len(data) == row["decoded_bytes"] and hashlib.sha256(data).hexdigest() == row["decoded_sha256"],
          f"{path}: decoded digest or length mismatch")
    if row["type"] == "int4":
        _need(data[:4] == row["format"].encode(), f"{path}: TZF version mismatch")
        _need(_model_languages(data, path) == row["languages"], f"{path}: language tags or order mismatch")


def verify_checkout(pins, checkout):
    """Verify the pinned Git tree, not local files altered by checkout filters."""
    def git(*args):
        return subprocess.check_output(["git", "-C", str(checkout), "--no-replace-objects", *args])

    rev = pins["commit"]
    _need(git("rev-parse", "HEAD").decode().strip() == rev, "wrong upstream revision")
    for path, digest in [("LICENSE", pins["licenses"]["license_sha256"]),
                         ("include/tinyasr.h", pins["header_sha256"])]:
        _need(hashlib.sha256(git("cat-file", "blob", f"{rev}:{path}")).hexdigest() == digest,
              f"{path}: wrong upstream file")
    tree = git("ls-tree", "-r", "-z", rev, "--", "models").decode()
    blobs = {path: oid for oid, path in re.findall(
        r"100644 blob ([a-f0-9]{40})\t(models/(?:[^/\0]+\.tzf|silero_vad\.onnx)\.gz)\0", tree)}
    _need(blobs == {row["path"]: row["blob"] for row in pins["files"]}, "model set or Git blob mismatch")

    def verify(row):
        check_archive(row, git("cat-file", "blob", row["blob"]))

    with ThreadPoolExecutor() as pool:
        list(pool.map(verify, pins["files"]))
    tags = {tag for row in pins["files"] for tag in row["languages"]}
    print(f"Verified {len(blobs) - 1} TinyASR packs, {len(tags)} language tags and Silero VAD at {rev}")


def pin(row, prefix=""):
    size, digest = row[prefix + "bytes"], row[prefix + "sha256"]
    if type(size) is not int or size <= 0 or not isinstance(digest, str) or not HEX64.fullmatch(digest):
        raise ValueError(f"invalid {prefix}pin for {row['unit']}")
    return f'Pin({size}, "{digest}")'


def languages(row):
    # Tokenizer variants (sr_latn, no-Bokmål, uz-Latin-Russian, ...) share a UI code.
    tags = row["languages"]
    if not isinstance(tags, list) or not tags or len(tags) != len(set(tags)):
        raise ValueError(f"empty or duplicate language tags for {row['unit']}")
    codes = list(dict.fromkeys(re.split("[-_]", tag, maxsplit=1)[0] for tag in tags))
    if not all(re.fullmatch("[a-z]{2,3}", code) for code in codes):
        raise ValueError(f"invalid language codes for {row['unit']}")
    if row["unit"] == "tinyasr-en-ru-uk" and "ru" in codes:
        codes.insert(0, codes.pop(codes.index("ru")))  # Existing Speech display order.
    return codes


def generate(data):
    rows = validate_data(data)
    commit = data["commit"]
    vad = None
    packs, decoded, support = [], [], {}
    for row in sorted(rows, key=lambda item: item["unit"]):
        unit = row["unit"]
        if unit == VAD_UNIT:
            vad = row
            continue
        match = UNIT.fullmatch(unit)
        name = match[1] + ".tzf.gz"
        support[unit] = languages(row)
        packs.append(f'    ("{unit}", "{name}", {pin(row)}),')
        decoded.append(f'        "{unit}" => Some({pin(row, "decoded_")}),')

    entries = [(unit, json.dumps(codes)) for unit, codes in support.items()]
    ui = "{\n" + ",\n".join(f'  "{unit}": {codes}' for unit, codes in entries) + "\n}\n"
    rust = "\n".join([
        "// Generated by scripts/generate-tinyasr-catalog.py; do not edit.",
        f"// TinyASR source: {commit}",
        "use super::Pin;",
        "",
        "#[rustfmt::skip]",
        f"pub(crate) const VAD: Pin = {pin(vad)};",
        "#[rustfmt::skip]",
        f'pub(crate) const DECODED_VAD: Pin = {pin(vad, "decoded_")};',
        "",
        "#[rustfmt::skip]",
        "pub(crate) const PACKS: &[(&str, &str, Pin)] = &[",
        *packs,
        "];",
        "",
        "pub(crate) fn languages_for(unit: &str) -> &'static [&'static str] {",
        "    match unit {",
        *(f'        "{unit}" => &{codes},' for unit, codes in entries),
        "        _ => &[],",
        "    }",
        "}",
        "",
        "#[rustfmt::skip]",
        "pub(crate) fn decoded_model(unit: &str) -> Option<Pin> {",
        "    match unit {",
        *decoded,
        "        _ => None,",
        "    }",
        "}",
        "",
    ])
    return {SERVER: rust.encode(), UI: ui.encode()}


def check_outputs(outputs):
    stale = False
    for path, content in outputs.items():
        if not path.is_file() or path.read_bytes() != content:
            try:
                shown = path.relative_to(ROOT)
            except ValueError:
                shown = path
            print(f"Missing or stale: {shown}", file=sys.stderr)
            stale = True
    return stale


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check", action="store_true", help="reject missing or stale outputs without writing")
    parser.add_argument("--upstream", type=Path, help="verify the local Git checkout and every compressed and decoded pin")
    args = parser.parse_args(argv)
    try:
        pins = load_pins(PINS)
        outputs = generate(pins)
        if args.upstream:
            verify_checkout(pins, args.upstream)
    except (KeyError, TypeError, ValueError, OSError, OverflowError, zlib.error, subprocess.CalledProcessError) as exc:
        print(f"Invalid TinyASR release pins: {exc}", file=sys.stderr)
        return 2
    if args.check:
        return int(check_outputs(outputs))
    for path, content in outputs.items():
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(content)
    return 0


if __name__ == "__main__":
    sys.exit(main())
