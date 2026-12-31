"""Offline checks of the audio.cpp TinyASR source and generated catalogs."""

import contextlib
import copy
import hashlib
import importlib.util
import io
import json
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
SPEC = importlib.util.spec_from_file_location("tinyasr_catalog_generator", ROOT / "scripts/generate-tinyasr-catalog.py")
generator = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(generator)

REVISION = "56a6230b4e486b5cd00caff028644a8051bc3992"
RECORDS = [
    ("ar", 52739904, "f3b8db32a5f046f25a0fd754f1e303b42ca83bff40f8661c6e823fdb74c17b49"),
    ("en-es-it-pt", 41330560, "8542dcf93d0c1624d62c5489fe24d39032d8e7bc4675177db93003bd9cf607f8"),
    ("en-fa", 38902272, "b34547b93fa0729f698903958c410b41998d947e6802d1789e52036c8b2072a0"),
    ("en-km", 38901408, "55c39f65a9bcc55ebf64559169bb92c9b383f755a841052d84c2ace4dd301ff8"),
    ("en-ru-uk", 42735040, "fa6d7c140a25c94cab5e18c03753485dd247c9e77c0331978b0a4a6e646ae3ae"),
    ("fr-de", 41426176, "531bbff59b48f747bf30f3771423a16185d7aa09894966d718e95b6b51aa4efc"),
    ("hi-mr-ur", 47654208, "eaef8e1b6789168ac1a7a1386e279f655171438afe8d6eef29d13e1f0b882702"),
    ("id-ms", 41434144, "92f10269287fd6865509cabdaedeb6cbe336b3406f8a9a8a9c1d881c4bc42c30"),
    ("pl-cs-sk", 44258432, "dfd66eded3eb4d62a2a9ea92a26bad637c7dddc5e76f7b69ea75756ba0d9425f"),
    ("tr-az", 41433760, "d08f2d4c7c0fca0d816406f7fb4496f8bee32df1119bf405334b7c1e4b2d2079"),
    ("uz", 43682912, "db1e2ab23bf50f22837b8acb0e3c2ea97d41a10f71ec868f00b2465deff0ccd0"),
    ("zh", 54968032, "454eea47ce2dbbc803755cb979039c7aabccea8b41b76838354320cc6c434f7d"),
]
EXPECTED_LANGUAGES = {
    "tinyasr-ar": ["ar","ar-EG","ar-Levantine","ar-Gulf","ar-IQ","ar-MA","ar-DZ","ar-TN","ar-LY","ar-SD","ar-YE","ar-MR"],
    "tinyasr-en-es-it-pt": ["en","es","it","pt"],
    "tinyasr-en-fa": ["en","fa"],
    "tinyasr-en-km": ["en","km"],
    "tinyasr-en-ru-uk": ["en","ru","uk"],
    "tinyasr-fr-de": ["fr","de"],
    "tinyasr-hi-mr-ur": ["hi","hi-Deva","mr","mr-Deva","ur"],
    "tinyasr-id-ms": ["id","ms"],
    "tinyasr-pl-cs-sk": ["pl","cs","sk"],
    "tinyasr-tr-az": ["tr","az"],
    "tinyasr-uz": ["uz","uz-Latn","uz-Latin-Russian","uz-Cyrl","en"],
    "tinyasr-zh": ["zh","zh-Hans","zh-Hant"],
}


def fixture():
    source = {"format": 1, "units": [], "files": [], "proofs": []}
    for pack, size, digest in RECORDS:
        unit = "tinyasr-" + pack
        file_id = unit + "-q4_0"
        filename = file_id + ".gguf"
        path = "TinyASR-GGUF/" + filename
        url = "https://huggingface.co/amx-community/TinyASR-GGUF/resolve/" + REVISION + "/" + filename
        file = {"file_id": file_id, "url": url, "bytes": size, "sha256": digest, "marker": path,
                "contents": [], "role": "weights", "root": "models", "path": path,
                "mirrors": [], "extract": "none"}
        proof = {key: file[key] for key in ("file_id", "url", "bytes", "sha256", "marker")}
        build = {"variant": "q4_0", "os": "any", "arch": "any", "backend": "any",
                 "roles": [{"role": "weights", "file_id": file_id}], "needs": []}
        release = {"release_id": REVISION, "version": REVISION[:12], "order": 1,
                   "protocol": "tinyasr", "abi": "gguf", "builds": [build]}
        labels = {"en": "Speech recognition " + pack, "ru": "Распознавание речи " + pack,
                  "zh": "语音识别 " + pack, "es": "Reconocimiento de voz " + pack,
                  "fr": "Reconnaissance vocale " + pack, "pt": "Reconhecimento de fala " + pack}
        source["units"].append({"unit_id": unit, "kind": "model", "family": "audio",
                                "label": labels, "releases": [release]})
        source["files"].append(file)
        source["proofs"].append(proof)
    return source


class CatalogTests(unittest.TestCase):
    def setUp(self):
        self.data = fixture()

    def reject(self, mutate):
        data = copy.deepcopy(self.data)
        mutate(data)
        with self.assertRaises(ValueError):
            generator.generate(data)

    def test_fixture_generates_both_shipped_outputs_and_check_is_read_only(self):
        with tempfile.TemporaryDirectory() as tmp:
            source = Path(tmp) / "audio.json"
            source.write_text(json.dumps(self.data), encoding="utf-8")
            loaded = generator.load_source(source)
            outputs = generator.generate(loaded)
            self.assertEqual(json.loads(outputs[generator.UI]), EXPECTED_LANGUAGES)
            for path, content in outputs.items():
                self.assertEqual(path.read_bytes(), content, str(path))
            self.assertEqual(generator.main(["--source", str(source), "--check"]), 0)
            old = generator.UI
            generator.UI = Path(tmp) / "missing.json"
            try:
                with contextlib.redirect_stderr(io.StringIO()) as messages:
                    self.assertEqual(generator.main(["--source", str(source), "--check"]), 1)
                self.assertIn("Missing or stale:", messages.getvalue())
                self.assertFalse(generator.UI.exists())
            finally:
                generator.UI = old

    def test_check_rejects_each_stale_existing_output_without_writing(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            source = root / "audio.json"
            source.write_text(json.dumps(self.data), encoding="utf-8")
            original = generator.SERVER, generator.UI
            generator.SERVER, generator.UI = root / "catalog.rs", root / "languages.json"
            try:
                outputs = generator.generate(self.data)
                for stale_path in outputs:
                    with self.subTest(path=stale_path):
                        for path, content in outputs.items():
                            path.write_bytes(content)
                        stale_path.write_bytes(b"stale existing file")
                        before = {path: path.read_bytes() for path in outputs}
                        with contextlib.redirect_stderr(io.StringIO()) as messages:
                            self.assertEqual(generator.main(["--source", str(source), "--check"]), 1)
                        self.assertEqual(messages.getvalue().count("Missing or stale:"), 1)
                        self.assertEqual(before, {path: path.read_bytes() for path in outputs})
            finally:
                generator.SERVER, generator.UI = original

    def test_order_and_unrelated_components_do_not_affect_output(self):
        expected = generator.generate(self.data)
        for key in ("units", "files", "proofs"):
            self.data[key].reverse()
            self.data[key].append({"unrelated": "value"})
        self.assertEqual(generator.generate(self.data), expected)

    def test_missing_duplicate_and_unexpected_units_are_rejected(self):
        self.reject(lambda data: data["units"].pop())
        self.reject(lambda data: data["units"].append(copy.deepcopy(data["units"][0])))
        self.reject(lambda data: data["units"][0].__setitem__("unit_id", "tinyasr-unknown"))
        for key in ("files", "proofs"):
            with self.subTest(key=key):
                self.reject(lambda data, key=key: data[key].pop(0))
                self.reject(lambda data, key=key: data[key].append(copy.deepcopy(data[key][0])))

    def test_unit_release_and_build_contract(self):
        cases = [
            ("unit", "family", "analysis"), ("unit", "kind", "engine"),
            ("release", "release_id", "A" * 40), ("release", "release_id", "a" * 39),
            ("release", "version", "wrong"), ("release", "order", True),
            ("release", "order", 2), ("release", "protocol", "other"), ("release", "abi", "other"),
            ("release", "withdrawn", True), ("release", "withdrawn", "false"), ("release", "withdrawn", None),
            ("build", "variant", "q8_0"), ("build", "os", "windows"), ("build", "arch", "x64"),
            ("build", "backend", "cpu"), ("build", "needs", ["other"]),
            ("build", "roles", []), ("build", "roles", [{"role": "engine", "file_id": "other"}]),
        ]
        for level, key, value in cases:
            with self.subTest(level=level, key=key, value=value):
                def mutate(data):
                    unit = data["units"][0]
                    release = unit["releases"][0]
                    build = release["builds"][0]
                    {"unit": unit, "release": release, "build": build}[level][key] = value
                self.reject(mutate)
        self.reject(lambda data: data["units"][0]["releases"].append(copy.deepcopy(data["units"][0]["releases"][0])))
        self.reject(lambda data: data["units"][0]["releases"][0]["builds"].clear())
        self.data["units"][0]["releases"][0]["withdrawn"] = False
        generator.generate(self.data)

    def test_consistent_substitution_of_revision_and_weight_pins_is_rejected(self):
        for index in range(len(RECORDS)):
            with self.subTest(index=index, substitution="revision"):
                def substitute_revision(data):
                    revision = "a" * 40
                    release = data["units"][index]["releases"][0]
                    release["release_id"] = revision
                    release["version"] = revision[:12]
                    for section in ("files", "proofs"):
                        data[section][index]["url"] = data[section][index]["url"].replace(REVISION, revision)
                self.reject(substitute_revision)
            for key, value in (("sha256", "a" * 64), ("bytes", 1234)):
                with self.subTest(index=index, substitution=key):
                    def substitute_pin(data):
                        for section in ("files", "proofs"):
                            data[section][index][key] = value
                    self.reject(substitute_pin)

    def test_proof_contents_may_be_omitted_or_empty(self):
        expected = generator.generate(self.data)
        for proof in self.data["proofs"]:
            proof["contents"] = []
        self.assertEqual(generator.generate(self.data), expected)
        self.data["proofs"][0]["contents"] = None
        with self.assertRaises(ValueError):
            generator.generate(self.data)

    def test_direct_files_may_omit_contents_and_mirrors(self):
        expected = generator.generate(self.data)
        for file in self.data["files"]:
            file.pop("contents")
            file.pop("mirrors")
        self.assertEqual(generator.generate(self.data), expected)
        with tempfile.TemporaryDirectory() as tmp:
            source = Path(tmp) / "audio.json"
            source.write_text(json.dumps(self.data), encoding="utf-8")
            self.assertEqual(generator.main(["--source", str(source), "--check"]), 0)
        for key in ("contents", "mirrors"):
            for value in (None, {}, "", ["unexpected"]):
                with self.subTest(key=key, value=value):
                    data = copy.deepcopy(self.data)
                    data["files"][0][key] = value
                    with self.assertRaises(ValueError):
                        generator.generate(data)

    def test_build_requirements_cannot_restrict_any_pack(self):
        expected = generator.generate(self.data)
        for index in range(len(RECORDS)):
            for value in ({}, {"features": []}, {"features": [], "min_driver": None, "min_libc": None, "training": None}):
                with self.subTest(index=index, unrestricted=value):
                    data = copy.deepcopy(self.data)
                    data["units"][index]["releases"][0]["builds"][0]["requirements"] = value
                    self.assertEqual(generator.generate(data), expected)
            for value in ({"features": ["avx512"]}, {"features": None}, {"features": {}},
                          {"min_driver": [525]}, {"min_libc": [2, 35]}, {"training": {}},
                          {"other": []}, None, [], "invalid"):
                with self.subTest(index=index, requirements=value):
                    data = copy.deepcopy(self.data)
                    data["units"][index]["releases"][0]["builds"][0]["requirements"] = value
                    with self.assertRaisesRegex(ValueError, "requirements"):
                        generator.generate(data)

    def test_selected_unit_labels_follow_shared_schema(self):
        for index in range(len(RECORDS)):
            for invalid in (None, {}, {"en": "English"},
                            dict(self.data["units"][index]["label"], extra="extra")):
                with self.subTest(index=index, labels=invalid):
                    data = copy.deepcopy(self.data)
                    data["units"][index]["label"] = invalid
                    with self.assertRaises(ValueError):
                        generator.generate(data)
            for language in ("en", "ru", "zh", "es", "fr", "pt"):
                for value in ("", " leading", "trailing ", "a\nb", "a\x7fb", None, 12):
                    with self.subTest(index=index, language=language, value=value):
                        data = copy.deepcopy(self.data)
                        data["units"][index]["label"][language] = value
                        with self.assertRaises(ValueError):
                            generator.generate(data)
            data = copy.deepcopy(self.data)
            del data["units"][index]["label"]
            with self.assertRaises(ValueError):
                generator.generate(data)

    def test_unknown_fields_on_selected_objects_are_rejected(self):
        for index in range(len(RECORDS)):
            for section in ("unit", "release", "build", "role", "file", "proof"):
                with self.subTest(index=index, section=section):
                    data = copy.deepcopy(self.data)
                    unit = data["units"][index]
                    release = unit["releases"][0]
                    build = release["builds"][0]
                    target = {"unit": unit, "release": release, "build": build, "role": build["roles"][0],
                              "file": data["files"][index], "proof": data["proofs"][index]}[section]
                    target["unexpected"] = True
                    with self.assertRaises(ValueError):
                        generator.generate(data)

    def test_file_and_proof_contract(self):
        cases = [
            ("file_id", "other"), ("role", "engine"), ("root", "other"), ("path", "../escape.gguf"),
            ("marker", "../escape.gguf"), ("url", "https://example.invalid/model.gguf"),
            ("extract", "gzip"), ("contents", ["extra"]), ("mirrors", ["other"]),
            ("bytes", True), ("bytes", 0), ("sha256", "A" * 64), ("sha256", "f" * 63),
        ]
        for key, value in cases:
            with self.subTest(key=key, value=value):
                self.reject(lambda data, key=key, value=value: data["files"][0].__setitem__(key, value))
        for key, value in (("bytes", 1), ("sha256", "a" * 64), ("url", "wrong"), ("marker", "wrong"),
                           ("file_id", "wrong"), ("contents", ["extra"])):
            with self.subTest(proof=key):
                self.reject(lambda data, key=key, value=value: data["proofs"][0].__setitem__(key, value))

    def test_duplicate_json_key_is_rejected(self):
        with tempfile.TemporaryDirectory() as tmp:
            source = Path(tmp) / "audio.json"
            source.write_text('{"units": [], "units": []}', encoding="utf-8")
            with self.assertRaisesRegex(ValueError, "duplicate JSON key"):
                generator.load_source(source)

    def test_weight_verification_streams_and_rejects_missing_or_modified_files(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            rows = []
            for index, (unit, path, _, _, tags) in enumerate(generator.validate_data(self.data)):
                content = ("weight-" + str(index)).encode()
                rows.append((unit, path, len(content), hashlib.sha256(content).hexdigest(), tags))
                (root / Path(path).name).write_bytes(content)
            generator.verify_weights(rows, root)
            first = root / Path(self.data["files"][0]["path"]).name
            first.write_bytes(b"modified")
            with self.assertRaisesRegex(ValueError, "size or SHA-256 mismatch"):
                generator.verify_weights(rows, root)
            first.unlink()
            with self.assertRaises(OSError):
                generator.verify_weights(rows, root)


if __name__ == "__main__":
    unittest.main(verbosity=2)
