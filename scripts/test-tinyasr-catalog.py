"""Offline regression tests for release pin validation and generated-table parity."""

import copy
import gzip
import hashlib
import contextlib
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


class CatalogPinTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.data = generator.load_pins(ROOT / "distribution/components-src/tinyasr/pins.json")
        cls.server = ROOT / "crates/speech-server/src/components/families/audio/tinyasr/catalog.rs"
        cls.ui = ROOT / "frontend/src/lib/tinyAsrPackLanguages.json"
        cls.expected = {cls.server: cls.server.read_bytes(), cls.ui: cls.ui.read_bytes()}

    def reject(self, mutate, phrase=None):
        data = copy.deepcopy(self.data)
        mutate(data)
        if phrase:
            with self.assertRaisesRegex(ValueError, phrase):
                generator.generate(data)
        else:
            with self.assertRaises(ValueError):
                generator.generate(data)

    def test_real_pins_generate_both_existing_outputs_byte_for_byte(self):
        self.assertEqual(generator.generate(self.data), self.expected)
        original_tags = {row["unit"]: row["languages"] for row in self.data["files"] if row["type"] == "int4"}
        generated = json.loads(self.expected[self.ui].decode("utf-8"))
        self.assertEqual(set(generated), set(original_tags))
        self.assertIn("sr_latn", original_tags["tinyasr-bg-sr-hr-bs-sl-mk"])
        self.assertIn("ku-Sorani", original_tags["tinyasr-ku"])

    def test_verify_archive_requires_a_single_member_and_both_real_hashes(self):
        data = b"demo"
        raw = gzip.compress(data)
        row = dict(path="example", type="vad", decoded_bytes=len(data), decoded_sha256=hashlib.sha256(data).hexdigest(),
                   bytes=len(raw), sha256=hashlib.sha256(raw).hexdigest())
        generator.check_archive(row, raw)
        for key in ("sha256", "decoded_sha256"):
            with self.subTest(key=key), self.assertRaisesRegex(ValueError, "digest"):
                generator.check_archive(dict(row, **{key: "1" * 64}), raw)
        for broken in (raw + raw, raw + b"extra", raw[:-3]):
            with self.assertRaisesRegex(ValueError, "one complete gzip"):
                generator.check_archive(dict(row, bytes=len(broken), sha256=hashlib.sha256(broken).hexdigest()), broken)

    def test_api_requires_exact_integer_version(self):
        for value in (9, 10.0, True, "10"):
            with self.subTest(api=value):
                self.reject(lambda data, value=value: data.__setitem__("api", value), "API 10")

    def test_duplicate_json_object_key_is_not_silently_collapsed(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "duplicate.json"
            path.write_text('{"api":10,"api":10}', encoding="utf-8")
            with self.assertRaisesRegex(ValueError, "duplicate JSON key: api"):
                generator.load_pins(path)

    def test_duplicate_unit_and_duplicate_model_are_rejected(self):
        self.reject(lambda data: data["files"].append(copy.deepcopy(data["files"][0])), "duplicate unit")
        self.reject(lambda data: data["files"][0].pop("decoded_sha256"), "unexpected or missing fields")

    def test_missing_model_is_detected_against_both_frozen_outputs_without_writing(self):
        data = copy.deepcopy(self.data)
        missing_unit = next(row["unit"] for row in data["files"] if row["type"] == "int4")
        data["files"] = [row for row in data["files"] if row["unit"] != missing_unit]
        with tempfile.TemporaryDirectory() as tmp:
            output_root = Path(tmp)
            pins = output_root / "pins.json"
            server = output_root / "catalog.rs"
            ui = output_root / "tinyAsrPackLanguages.json"
            pins.write_text(json.dumps(data), encoding="utf-8")
            server.write_bytes(self.expected[self.server])
            ui.write_bytes(self.expected[self.ui])
            before = {server: server.read_bytes(), ui: ui.read_bytes()}
            old_paths = (generator.PINS, generator.SERVER, generator.UI)
            generator.PINS, generator.SERVER, generator.UI = pins, server, ui
            try:
                with contextlib.redirect_stderr(io.StringIO()) as messages:
                    self.assertEqual(generator.main(["--check"]), 1)
            finally:
                generator.PINS, generator.SERVER, generator.UI = old_paths
            self.assertEqual(messages.getvalue().count("Missing or stale:"), 2)
            self.assertEqual(before, {server: server.read_bytes(), ui: ui.read_bytes()})

    def test_archive_path_and_url_are_bound_to_repository_revision_and_unit(self):
        self.reject(lambda data: data["files"][0].__setitem__("path", "models/../spoof.tzf.gz"), "unsafe or non-canonical")
        self.reject(lambda data: data["files"][0].__setitem__("path", "models/other.tzf.gz"), "URL does not match")
        self.reject(lambda data: data["files"][0].__setitem__("url", "https://example.invalid/weights.tzf.gz"), "URL does not match")
        self.reject(lambda data: data["files"][0].__setitem__("unit", "tinyasr-xx"), "archive path does not match")

    def test_archive_and_decoded_file_pins_are_both_required_and_typed(self):
        self.reject(lambda data: data["files"][0].__setitem__("sha256", "0" * 63), "invalid sha256")
        self.reject(lambda data: data["files"][0].__setitem__("decoded_sha256", "not-a-digest"), "invalid decoded_sha256")
        self.reject(lambda data: data["files"][0].__setitem__("bytes", True), "invalid bytes")
        self.reject(lambda data: data["files"][0].__setitem__("decoded_bytes", 0), "invalid decoded_bytes")
        self.reject(lambda data: data["files"][0].__setitem__("blob", "f" * 39), "invalid Git blob ID")

    def test_language_tags_and_license_labels_are_checked_without_fixed_catalog(self):
        self.reject(lambda data: data["files"][0].__setitem__("languages", ["am", "am"]), "duplicate language tag")
        self.reject(lambda data: data["files"][0].__setitem__("languages", ["am-"]), "invalid language tag")
        self.reject(lambda data: data["files"][0].__setitem__("languages", ["en"]), "unit languages do not match")
        self.reject(lambda data: data["files"][0]["languages"].append("zz"), "unit languages do not match")
        self.reject(lambda data: data["files"][0].__setitem__("license", "MIT"), "model must retain")
        self.reject(lambda data: data["files"][0].__setitem__("format", "onnx"), "unsupported model type/format")

    def test_vad_entry_cannot_be_missing_or_mislabeled(self):
        data = copy.deepcopy(self.data)
        data["files"] = [row for row in data["files"] if row["unit"] != generator.VAD_UNIT]
        with self.assertRaisesRegex(ValueError, "exactly one Silero VAD"):
            generator.generate(data)
        self.reject(lambda data: next(row for row in data["files"] if row["unit"] == generator.VAD_UNIT).__setitem__("format", "TZF7"), "Silero VAD metadata")

    def test_check_mode_is_read_only_and_fails_if_either_derived_output_is_stale(self):
        with tempfile.TemporaryDirectory() as tmp:
            output_root = Path(tmp)
            server = output_root / "catalog.rs"
            ui = output_root / "tinyAsrPackLanguages.json"
            server.write_bytes(self.expected[self.server])
            ui.write_bytes(self.expected[self.ui])
            outputs = generator.generate(self.data)
            self.assertFalse(generator.check_outputs({server: outputs[self.server], ui: outputs[self.ui]}))
            ui.write_bytes(b"stale")
            before = {server: server.read_bytes(), ui: ui.read_bytes()}
            with contextlib.redirect_stderr(io.StringIO()) as messages:
                self.assertTrue(generator.check_outputs({server: outputs[self.server], ui: outputs[self.ui]}))
            self.assertEqual(messages.getvalue().count("Missing or stale:"), 1)
            self.assertEqual(before, {server: server.read_bytes(), ui: ui.read_bytes()})


if __name__ == "__main__":
    unittest.main(verbosity=2)
