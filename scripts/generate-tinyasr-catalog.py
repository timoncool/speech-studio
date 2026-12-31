"""Generate TinyASR catalog tables from the audio component source."""

import argparse
import hashlib
import json
import re
import sys
import unicodedata
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
SOURCE = ROOT / "distribution/components-src/audio.json"
SERVER = ROOT / "crates/speech-server/src/components/families/audio/tinyasr/catalog.rs"
UI = ROOT / "frontend/src/lib/tinyAsrPackLanguages.json"

# Language tags are taken from the GGUF metadata; uz and zh also expose base tags.
LANGUAGES = {
    "ar": ["ar","ar-EG","ar-Levantine","ar-Gulf","ar-IQ","ar-MA","ar-DZ","ar-TN","ar-LY","ar-SD","ar-YE","ar-MR"],
    "en-es-it-pt": ["en","es","it","pt"],
    "en-fa": ["en","fa"],
    "en-km": ["en","km"],
    "en-ru-uk": ["en","ru","uk"],
    "fr-de": ["fr","de"],
    "hi-mr-ur": ["hi","hi-Deva","mr","mr-Deva","ur"],
    "id-ms": ["id","ms"],
    "pl-cs-sk": ["pl","cs","sk"],
    "tr-az": ["tr","az"],
    "uz": ["uz","uz-Latn","uz-Latin-Russian","uz-Cyrl","en"],
    "zh": ["zh","zh-Hans","zh-Hant"],
}
HEX40 = re.compile(r"[0-9a-f]{40}\Z")
HEX64 = re.compile(r"[0-9a-f]{64}\Z")
URL_PREFIX = "https://huggingface.co/amx-community/TinyASR-GGUF/resolve/"
REVISION = "56a6230b4e486b5cd00caff028644a8051bc3992"
PINS = {
    "ar": (52739904, "f3b8db32a5f046f25a0fd754f1e303b42ca83bff40f8661c6e823fdb74c17b49"),
    "en-es-it-pt": (41330560, "8542dcf93d0c1624d62c5489fe24d39032d8e7bc4675177db93003bd9cf607f8"),
    "en-fa": (38902272, "b34547b93fa0729f698903958c410b41998d947e6802d1789e52036c8b2072a0"),
    "en-km": (38901408, "55c39f65a9bcc55ebf64559169bb92c9b383f755a841052d84c2ace4dd301ff8"),
    "en-ru-uk": (42735040, "fa6d7c140a25c94cab5e18c03753485dd247c9e77c0331978b0a4a6e646ae3ae"),
    "fr-de": (41426176, "531bbff59b48f747bf30f3771423a16185d7aa09894966d718e95b6b51aa4efc"),
    "hi-mr-ur": (47654208, "eaef8e1b6789168ac1a7a1386e279f655171438afe8d6eef29d13e1f0b882702"),
    "id-ms": (41434144, "92f10269287fd6865509cabdaedeb6cbe336b3406f8a9a8a9c1d881c4bc42c30"),
    "pl-cs-sk": (44258432, "dfd66eded3eb4d62a2a9ea92a26bad637c7dddc5e76f7b69ea75756ba0d9425f"),
    "tr-az": (41433760, "d08f2d4c7c0fca0d816406f7fb4496f8bee32df1119bf405334b7c1e4b2d2079"),
    "uz": (43682912, "db1e2ab23bf50f22837b8acb0e3c2ea97d41a10f71ec868f00b2465deff0ccd0"),
    "zh": (54968032, "454eea47ce2dbbc803755cb979039c7aabccea8b41b76838354320cc6c434f7d"),
}


def need(condition, message):
    if not condition:
        raise ValueError(message)


def unique_object(pairs):
    result = {}
    for key, value in pairs:
        need(key not in result, f"duplicate JSON key: {key}")
        result[key] = value
    return result


def load_source(path):
    try:
        return json.loads(path.read_text(encoding="utf-8"), object_pairs_hook=unique_object)
    except (OSError, UnicodeError, json.JSONDecodeError, ValueError) as exc:
        raise ValueError(f"cannot read audio source {path}: {exc}") from exc


def one(items, key, value):
    matches = [item for item in items if isinstance(item, dict) and item.get(key) == value]
    need(len(matches) == 1, f"expected exactly one {key}={value}, found {len(matches)}")
    return matches[0]


def fields(value, required, optional, label):
    need(isinstance(value, dict) and set(required) <= set(value) and set(value) <= set(required) | set(optional),
         f"{label}: unexpected or missing fields")


def valid_text(value):
    return (isinstance(value, str) and bool(value) and value.strip() == value
            and not any(unicodedata.category(char) == "Cc" for char in value))


def validate_data(data):
    need(isinstance(data, dict), "source must be an object")
    for key in ("units", "files", "proofs"):
        need(isinstance(data.get(key), list), f"source {key} must be a list")

    units = data["units"]
    expected = {"tinyasr-" + pack for pack in LANGUAGES}
    actual = [item.get("unit_id") for item in units if isinstance(item, dict)
              and isinstance(item.get("unit_id"), str) and item["unit_id"].startswith("tinyasr-")]
    need(len(actual) == len(expected) and set(actual) == expected, "TinyASR unit set is incomplete, duplicated or unexpected")
    rows = []
    for pack in sorted(LANGUAGES):
        unit_id = "tinyasr-" + pack
        unit = one(units, "unit_id", unit_id)
        fields(unit, ("unit_id", "kind", "family", "label", "releases"), (), unit_id)
        need(unit.get("family") == "audio" and unit.get("kind") == "model", f"{unit_id}: invalid unit type")
        labels = unit["label"]
        fields(labels, ("en", "ru", "zh", "es", "fr", "pt"), (), f"{unit_id} label")
        need(all(valid_text(value) for value in labels.values()), f"{unit_id}: invalid label text")
        releases = unit.get("releases")
        need(isinstance(releases, list) and len(releases) == 1 and isinstance(releases[0], dict),
             f"{unit_id}: expected one release")
        release = releases[0]
        fields(release, ("release_id", "version", "order", "protocol", "abi", "builds"),
               ("withdrawn", "reason"), f"{unit_id} release")
        need("reason" not in release or release["reason"] is None or valid_text(release["reason"]),
             f"{unit_id}: invalid release reason")
        rev = release.get("release_id")
        need(isinstance(rev, str) and HEX40.fullmatch(rev) and rev == REVISION, f"{unit_id}: invalid revision")
        need("withdrawn" not in release or release["withdrawn"] is False, f"{unit_id}: release is withdrawn or invalid")
        need(release.get("version") == rev[:12] and type(release.get("order")) is int and release["order"] == 1,
             f"{unit_id}: invalid version or order")
        need(release.get("protocol") == "tinyasr" and release.get("abi") == "gguf", f"{unit_id}: invalid protocol or ABI")
        builds = release.get("builds")
        need(isinstance(builds, list) and len(builds) == 1 and isinstance(builds[0], dict),
             f"{unit_id}: expected one build")
        build = builds[0]
        fields(build, ("variant", "os", "arch", "backend", "roles", "needs"), ("requirements",), f"{unit_id} build")
        need(all(build.get(key) == value for key, value in
                 (("variant", "q4_0"), ("os", "any"), ("arch", "any"), ("backend", "any"), ("needs", []))),
             f"{unit_id}: invalid build")
        if "requirements" in build:
            requirements = build["requirements"]
            fields(requirements, (), ("features", "min_driver", "min_libc", "training"), f"{unit_id} requirements")
            need(("features" not in requirements or requirements["features"] == [])
                 and all(name not in requirements or requirements[name] is None
                         for name in ("min_driver", "min_libc", "training")),
                 f"{unit_id}: unexpected build requirements")
        file_id = unit_id + "-q4_0"
        need(build.get("roles") == [{"role": "weights", "file_id": file_id}], f"{unit_id}: invalid roles")
        file = one(data["files"], "file_id", file_id)
        proof = one(data["proofs"], "file_id", file_id)
        fields(file, ("file_id", "role", "root", "path", "url", "extract", "bytes", "sha256", "marker"),
               ("contents", "mirrors"), f"{unit_id} file")
        fields(proof, ("file_id", "url", "bytes", "sha256", "marker"), ("contents",), f"{unit_id} proof")
        filename = file_id + ".gguf"
        path = "TinyASR-GGUF/" + filename
        url = URL_PREFIX + rev + "/" + filename
        need(all(file.get(key) == value for key, value in
                 (("role", "weights"), ("root", "models"), ("path", path), ("marker", path),
                  ("url", url), ("extract", "none")))
             and all(key not in file or file[key] == [] for key in ("contents", "mirrors")),
             f"{unit_id}: invalid file metadata")
        size, digest = file.get("bytes"), file.get("sha256")
        need(type(size) is int and size > 0 and isinstance(digest, str) and HEX64.fullmatch(digest),
             f"{unit_id}: invalid file size or SHA-256")
        need((size, digest) == PINS[pack], f"{unit_id}: unexpected pinned weight")
        need(all(proof.get(key) == file.get(key) for key in ("file_id", "url", "bytes", "sha256", "marker"))
             and type(proof.get("bytes")) is int and ("contents" not in proof or proof["contents"] == []),
             f"{unit_id}: proof mismatch")
        rows.append((unit_id, path, size, digest, LANGUAGES[pack]))
    return rows


def verify_weights(rows, weights_dir):
    root = weights_dir.resolve(strict=True)
    need(root.is_dir(), f"{weights_dir}: not a directory")
    for unit, path, size, digest, _ in rows:
        candidate = (root / Path(path).name).resolve(strict=True)
        need(candidate.parent == root, f"{unit}: weight file escapes directory")
        actual_size = 0
        actual_hash = hashlib.sha256()
        with candidate.open("rb") as stream:
            while chunk := stream.read(1024 * 1024):
                actual_size += len(chunk)
                actual_hash.update(chunk)
        need(actual_size == size and actual_hash.hexdigest() == digest, f"{unit}: weight size or SHA-256 mismatch")


def generate(data):
    rows = validate_data(data)
    entries = [(unit, json.dumps(tags, ensure_ascii=False)) for unit, _, _, _, tags in rows]
    ui = "{\n" + ",\n".join(f'  "{unit}": {tags}' for unit, tags in entries) + "\n}\n"
    rust = "\n".join([
        "// Generated by scripts/generate-tinyasr-catalog.py; do not edit.",
        "use super::Pin;",
        "",
        "#[rustfmt::skip]",
        "pub(crate) const PACKS: &[(&str, &str, Pin)] = &[",
        *(f'    ("{unit}", "{path}", Pin({size}, "{digest}")),' for unit, path, size, digest, _ in rows),
        "];",
        "",
        "pub(crate) fn languages_for(unit: &str) -> &'static [&'static str] {",
        "    match unit {",
        *(f'        "{unit}" => &{tags},' for unit, tags in entries),
        "        _ => &[],",
        "    }",
        "}",
        "",
    ])
    return {SERVER: rust.encode("utf-8"), UI: ui.encode("utf-8")}


def check_outputs(outputs):
    stale = False
    for path, content in outputs.items():
        if not path.is_file() or path.read_bytes() != content:
            print(f"Missing or stale: {path}", file=sys.stderr)
            stale = True
    return stale


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--source", type=Path, default=SOURCE)
    parser.add_argument("--weights-dir", type=Path, help="directory containing the GGUF files")
    parser.add_argument("--check", action="store_true", help="check generated tables without writing")
    args = parser.parse_args(argv)
    try:
        data = load_source(args.source)
        outputs = generate(data)
        if args.weights_dir is not None:
            verify_weights(validate_data(data), args.weights_dir)
        if args.check:
            return int(check_outputs(outputs))
        for path, content in outputs.items():
            path.write_bytes(content)
        return 0
    except (KeyError, TypeError, ValueError, OSError) as exc:
        print(f"Invalid TinyASR catalog: {exc}", file=sys.stderr)
        return 2


if __name__ == "__main__":
    sys.exit(main())
