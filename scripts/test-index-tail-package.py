"""Offline provider contract and optional streaming SHA-256 of local IndexTTS2 weights."""
import argparse
import copy
import hashlib
import io
import json
import sys
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
PROVIDER = ROOT / "distribution/components-src/profiles/audio/index_tail.json"
REVISION = "0dc9c9307387635eb7731ae879671026c6994824"
PATH = "IndexTTS2-GGUF/index-tts2-q8_0.gguf"
SHA256 = "a56e09f49fd39a894dfe1b065ab94884e9ed3515a92f75aff06fb6e6714b6b2c"
URL = f"https://huggingface.co/audio-cpp/audio.cpp-gguf/resolve/{REVISION}/{PATH}"
FILE_ID = "index-tts2-q8_0-weights"
UNIT = "index_tts2_q8_0"
SIZE = 3633895968


def unique_object(pairs):
    result = {}
    for key, value in pairs:
        if key in result:
            raise ValueError(f"duplicate JSON key: {key}")
        result[key] = value
    return result


def require(condition, message):
    if not condition:
        raise ValueError(message)


def validate(doc):
    require(type(doc) is dict and set(doc) == {"format", "stages", "files", "proofs", "units", "bindings", "extensions"}, "top-level fields")
    require(type(doc["format"]) is int and doc["format"] == 1, "format")
    require(doc["stages"] == ["tts"] and doc["extensions"] == [UNIT] and doc["bindings"] == [], "scope")
    files, proofs = doc["files"], doc["proofs"]
    require(type(files) is list and type(proofs) is list and all(type(x) is dict for x in files + proofs), "sources")
    require(all(f.get("role") == "weights" and f.get("root") == "models" and f.get("extract") == "none" for f in files), "file roles")
    by_id = {f.get("file_id"): f for f in files}
    proof_by_id = {p.get("file_id"): p for p in proofs}
    require(len(by_id) == len(files) and len(proof_by_id) == len(proofs) and set(by_id) == set(proof_by_id), "source identities")
    proof = {"file_id": FILE_ID, "url": URL, "bytes": SIZE, "sha256": SHA256, "marker": PATH}
    artifact = {**proof, "role": "weights", "root": "models", "path": PATH, "extract": "none"}
    require(by_id.get(FILE_ID) == artifact and proof_by_id.get(FILE_ID) == proof, "pinned source")
    require(type(by_id[FILE_ID]["bytes"]) is int and type(proof_by_id[FILE_ID]["bytes"]) is int, "size type")
    require(type(doc["units"]) is list, "units")
    units = [u for u in doc["units"] if type(u) is dict and u.get("unit_id") == UNIT]
    require(len(units) == 1 and len(doc["units"]) == 1, "unit identity")
    unit = units[0]
    require(unit.get("kind") == "model" and unit.get("family") == "audio", "unit owner")
    require(type(unit.get("label")) is dict and all(type(x) is str and x for x in unit["label"].values()), "labels")
    releases = unit.get("releases")
    require(type(releases) is list and all(type(r) is dict for r in releases), "releases")
    pinned = [r for r in releases if r.get("release_id") == REVISION]
    require(len(pinned) == 1, "pinned release")
    release = pinned[0]
    require(release.get("protocol") == "index_tts2" and release.get("abi") == "gguf", "protocol")
    builds = release.get("builds")
    require(type(builds) is list and all(type(b) is dict for b in builds), "builds")
    target = [b for b in builds if b.get("variant") == "q8_0" and b.get("os") == "any"
              and b.get("arch") == "any" and b.get("backend") == "any"]
    require(len(target) == 1 and target[0].get("needs") == []
            and target[0].get("roles") == [{"role": "weights", "file_id": FILE_ID}], "weights build")


def digest_stream(stream):
    digest, total = hashlib.sha256(), 0
    while chunk := stream.read(8 * 1024 * 1024):
        total += len(chunk)
        digest.update(chunk)
    return total, digest.hexdigest()


def verify_file(path):
    with path.open("rb") as stream:
        size, digest = digest_stream(stream)
    require(size == SIZE and digest == SHA256, f"verification failed: {path}")


class IndexPackage(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.provider = json.loads(PROVIDER.read_text(encoding="utf-8"), object_pairs_hook=unique_object)

    def test_provider(self):
        validate(self.provider)

    def test_future_release_does_not_break_the_pinned_contract(self):
        source = copy.deepcopy(self.provider)
        future = copy.deepcopy(source["units"][0]["releases"][0])
        future["release_id"] = "future-release"
        source["units"][0]["releases"].insert(0, future)
        validate(source)

    def test_rejects_meaningful_mutations(self):
        file = lambda d: next(x for x in d["files"] if x["file_id"] == FILE_ID)
        proof = lambda d: next(x for x in d["proofs"] if x["file_id"] == FILE_ID)
        unit = lambda d: next(x for x in d["units"] if x["unit_id"] == UNIT)
        release = lambda d: next(x for x in unit(d)["releases"] if x["release_id"] == REVISION)
        build = lambda d: next(x for x in release(d)["builds"] if x["variant"] == "q8_0")
        changes = [
            lambda d: file(d).__setitem__("sha256", "0" * 64),
            lambda d: (file(d).__setitem__("sha256", "0" * 64), proof(d).__setitem__("sha256", "0" * 64)),
            lambda d: (file(d).__setitem__("url", URL.replace(REVISION, "main")), proof(d).__setitem__("url", URL.replace(REVISION, "main"))),
            lambda d: file(d).__setitem__("bytes", SIZE + 1),
            lambda d: file(d).__setitem__("path", "IndexTTS2-GGUF/stubs/index-tts2-q8_0.gguf"),
            lambda d: file(d).__setitem__("role", "other"),
            lambda d: d["files"].append(copy.deepcopy(file(d))),
            lambda d: unit(d).__setitem__("family", "tts"),
            lambda d: release(d).__setitem__("protocol", "audio8"),
            lambda d: release(d).__setitem__("abi", "other"),
            lambda d: build(d).__setitem__("variant", "f16"),
            lambda d: build(d)["roles"][0].__setitem__("file_id", "other"),
            lambda d: d.__setitem__("bindings", [{"unit_id": UNIT}]),
            lambda d: d.__setitem__("stages", ["asr"]),
        ]
        for i, change in enumerate(changes):
            with self.subTest(mutation=i):
                altered = copy.deepcopy(self.provider)
                change(altered)
                with self.assertRaises(ValueError):
                    validate(altered)

    def test_duplicate_keys_and_streaming_hash(self):
        with self.assertRaises(ValueError):
            json.loads('{"format":1,"format":2}', object_pairs_hook=unique_object)
        self.assertEqual(digest_stream(io.BytesIO(b"abc")),
                         (3, "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--weights", type=Path, help="local GGUF to verify with streaming SHA-256")
    args = parser.parse_args()
    result = unittest.main(argv=[sys.argv[0]], verbosity=2, exit=False).result
    if not result.wasSuccessful():
        sys.exit(1)
    if args.weights is None:
        print("weights: not checked (no local path supplied)")
    else:
        try:
            verify_file(args.weights)
        except (OSError, ValueError) as error:
            print(f"weights: {error}", file=sys.stderr)
            sys.exit(1)
        print(f"weights: {SIZE} bytes and SHA-256 verified")
