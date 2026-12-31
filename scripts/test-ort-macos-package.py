"""Offline: python -I -B scripts/test-ort-macos-package.py ARCHIVE.tgz [--draft OUTPUT_DIR]

Read the pinned Microsoft archive without extracting or loading its libraries.
The optional draft is the output of scripts/component-sources.ps1.
"""

import argparse
import copy
import hashlib
import io
import json
from pathlib import Path
import struct
import tarfile
import unittest


ROOT = Path(__file__).resolve().parents[1]
TREE = "onnxruntime-osx-arm64-1.31.1"
MARKER = f"{TREE}/lib/libonnxruntime.1.31.1.dylib"
ALIAS = f"{TREE}/lib/libonnxruntime.1.dylib"
FILE = "onnxruntime-macos-runtime"
KEY = "onnxruntime:macos:aarch64:cpu"
SHA = "2e1344a1926ee50eb25b38153cb6992c3567515aef0e677a1a520a1798896d6f"


def read_json(path):
    return json.loads(path.read_text(encoding="utf-8-sig"))


def one(rows, key, value):
    (match,) = [row for row in rows if row[key] == value]
    return match


def macho(data):
    """Thin arm64 MH_DYLIB: check deployment target and defined external symbols."""
    magic, cpu, _, kind, count, *_ = struct.unpack_from("<8I", data)
    if (magic, cpu, kind) != (0xFEEDFACF, 0x0100000C, 6):
        raise ValueError("not arm64 MH_DYLIB")
    offset = 32
    target, exports = None, set()
    for _ in range(count):
        cmd, length = struct.unpack_from("<II", data, offset)
        if cmd == 0x32:  # LC_BUILD_VERSION
            target = struct.unpack_from("<II", data, offset + 8)
        elif cmd == 2:  # LC_SYMTAB, nlist_64
            start, size, strings, _ = struct.unpack_from("<4I", data, offset + 8)
            for name, flags, *_ in struct.iter_unpack("<IBBHQ", data[start:start + 16 * size]):
                if flags == 0x0F:  # N_SECT | N_EXT
                    at = strings + name
                    exports.add(data[at:data.index(b"\0", at)])
        offset += length
    if target != (1, 14 << 16):  # PLATFORM_MACOS, minos 14.0.0
        raise ValueError("unexpected deployment target")
    return exports


def inspect(blob):
    if len(blob) != 36_936_435 or hashlib.sha256(blob).hexdigest() != SHA:
        raise ValueError("archive pin")
    files, links = {}, {}
    with tarfile.open(fileobj=io.BytesIO(blob), mode="r:gz") as archive:
        for entry in archive:
            if entry.isdir():
                continue
            if entry.issym():
                links[entry.name] = entry.linkname
            elif entry.isfile():
                files[entry.name] = archive.extractfile(entry).read()
            else:
                raise ValueError(entry.name)
    # The signed Tree installer materializes a sibling link as verified file bytes.
    if links != {ALIAS: "libonnxruntime.1.31.1.dylib"}:
        raise ValueError("unexpected link")
    files[ALIAS] = files[MARKER]
    return files


class Package(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.blob = args.archive.read_bytes()
        cls.files = inspect(cls.blob)
        cls.source = read_json(ROOT / "distribution/components-src/runtime.json")
        cls.layout = read_json(ROOT / "crates/speech-setup/src/runtime-layouts.json")[KEY]

    def test_upstream(self):
        files = self.files
        self.assertEqual(files[f"{TREE}/VERSION_NUMBER"].strip(), b"1.31.1")
        self.assertEqual(files[f"{TREE}/GIT_COMMIT_ID"].strip(), b"41d4d61f14b9c1dd0b2ccda1e9b85dd415fd0496")
        self.assertIn(b"MIT License", files[f"{TREE}/LICENSE"])
        self.assertIn(b"THIRD PARTY SOFTWARE NOTICES", files[f"{TREE}/ThirdPartyNotices.txt"])
        self.assertIn(b"#define ORT_API_VERSION 31", files[f"{TREE}/include/onnxruntime_c_api.h"].splitlines())
        self.assertEqual(files[f"{TREE}/lib/libonnxruntime.dylib"], files[MARKER])
        exports = macho(files[MARKER])
        self.assertIn(b"_OrtGetApiBase", exports)
        self.assertIn(b"_OrtSessionOptionsAppendExecutionProvider_CPU", exports)
        self.assertIn(b"_RegisterCustomOps", macho(files[f"{TREE}/testdata/libcustom_op_library.dylib"]))

    def check_package(self, doc, layout):
        unit = one(doc["units"], "unit_id", "onnxruntime")
        release = one(unit["releases"], "release_id", "1.31.1")
        self.assertEqual((release["protocol"], release["abi"]), ("onnxruntime", "1.31.1"))
        build = one(release["builds"], "os", "macos")
        self.assertEqual(build, dict(variant="cpu", os="macos", arch="aarch64", backend="cpu",
                                     roles=[dict(role="runtime", file_id=FILE)], needs=[],
                                     requirements=dict(features=["macos-14"])))
        members = {path: "library" if path == MARKER else f"part-{i:04d}"
                   for i, path in enumerate(sorted(self.files))}
        tree = dict(root="runtime", path="_ort.tgz", extract="tree", marker=MARKER)
        self.assertEqual(layout, dict(unit="onnxruntime", os="macos", arch="aarch64", backend="cpu",
                                      variant="cpu", protocol="onnxruntime", abi="1.31.1",
                                      roles=dict(runtime=dict(**tree, members=members))))
        proof = dict(file_id=FILE, bytes=len(self.blob), sha256=SHA, marker=MARKER,
                     url=f"https://github.com/microsoft/onnxruntime/releases/download/v1.31.1/{TREE}.tgz",
                     contents=[dict(path=p, role=r, bytes=len(self.files[p]),
                                    sha256=hashlib.sha256(self.files[p]).hexdigest()) for p, r in members.items()])
        self.assertEqual(one(self.source["proofs"], "file_id", FILE), proof)
        self.assertEqual(one(doc["files"], "file_id", FILE),
                         dict(proof, role="runtime", mirrors=[], **tree))

    def test_contract(self):
        self.check_package(self.source, self.layout)
        binding = one(self.source["bindings"], "file_id", FILE)
        self.assertEqual(binding, dict(platform="macos", id="onnxruntime", dest_rel="models/runtime/_ort.tgz",
                                       alias="onnxruntime@macos", unit_id="onnxruntime", release_id="1.31.1",
                                       variant="cpu", file_id=FILE,
                                       replaces="6ffead3a7b96051beff287ae4c99c7453338cc8253b24041445027b9e3bfab15"))
        if args.draft:
            coverage = read_json(args.draft / "coverage.json")
            row = one(coverage["bindings"], "key", "macos:onnxruntime/models/runtime/_ort.tgz")
            self.assertEqual((row["status"], row["file_id"]), ("confirmed", FILE))
            self.check_package(read_json(args.draft / "components.draft.json")["packages"], self.layout)

    def test_replacements(self):
        with self.assertRaisesRegex(ValueError, "archive pin"):
            inspect(bytes([self.blob[0] ^ 1]) + self.blob[1:])
        for change in ("digest", "omission", "role", "feature"):
            with self.subTest(change=change):
                doc, layout = copy.deepcopy((self.source, self.layout))
                contents = one(doc["files"], "file_id", FILE)["contents"]
                if change == "digest":
                    one(contents, "path", ALIAS)["sha256"] = "0" * 64
                elif change == "omission":
                    contents.remove(one(contents, "path", f"{TREE}/ThirdPartyNotices.txt"))
                elif change == "role":
                    layout["roles"]["runtime"]["members"][ALIAS] = "library"
                else:
                    unit = one(doc["units"], "unit_id", "onnxruntime")
                    release = one(unit["releases"], "release_id", "1.31.1")
                    one(release["builds"], "os", "macos")["requirements"]["features"] = []
                with self.assertRaises(AssertionError):
                    self.check_package(doc, layout)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("archive", type=Path)
    parser.add_argument("--draft", type=Path)
    args = parser.parse_args()
    unittest.main(argv=[__file__], verbosity=2)
