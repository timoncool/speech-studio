"""Offline: python -I -B scripts/test-bsroformer-macos.py ARCHIVE ASSET_LIST [--draft DIR]

Inspect the original tar.xz, never execute or patch it. The signed Flat
installation includes five verified sibling copies as well as the six members.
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
UNIT = "bsroformer-engine-cpu"
FILE = UNIT + "-macos"
NAME = "BSRoformer-macos-arm64.tar.xz"
SHA = "d0fc45181d31dcceea99c3828378f4a7376e52e7fdbc43e29a07e806785b4c9a"
URL = "https://github.com/chenmozhijin/BSRoformer.cpp/releases/download/v0.1.0/" + NAME
CLI = "bs_roformer-cli"
ARCHIVE = "bsroformer-cpu/_engine.tar.xz"
MARKER = "bsroformer-cpu/" + CLI
FEATURE = "macos-15"
ALIASES = {f"libggml{s}.0.15.1.dylib": f"libggml{s}.0.dylib"
           for s in ("", "-base", "-blas", "-metal", "-cpu")}


def one(items, field, value):
    (match,) = [item for item in items if item[field] == value]
    return match


def read(path):
    return json.loads(path.read_bytes())


def members(blob):
    if len(blob) != 636996 or hashlib.sha256(blob).hexdigest() != SHA:
        raise ValueError("archive pin")
    files = {}
    with tarfile.open(fileobj=io.BytesIO(blob), mode="r:xz") as archive:
        for entry in archive:
            if (not entry.isfile() or entry.name in files or entry.name not in {CLI, *ALIASES}
                    or entry.mode != (0o755 if entry.name == CLI else 0o644)):
                raise ValueError(entry.name)
            files[entry.name] = archive.extractfile(entry).read()
    if set(files) != {CLI, *ALIASES}:
        raise ValueError("incomplete archive")
    return files


class MacPackage(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.blob = args.archive.read_bytes()
        cls.files = members(cls.blob)
        cls.source = read(ROOT / "distribution/components-src/runtime.json")
        cls.layout = read(ROOT / "crates/speech-setup/src/runtime-layouts.json")[UNIT + ":macos:aarch64:cpu"]

    def test_macho_loader_names(self):
        for name, data in self.files.items():
            magic, cpu, _, kind, count, length, *_ = struct.unpack_from("<8I", data)
            self.assertEqual((magic, cpu, kind), (0xFEEDFACF, 0x0100000C, 2 if name == CLI else 6))
            offset = 32
            minimum, install_name, flags = None, None, None
            loads, rpaths = set(), set()
            for _ in range(count):
                cmd, size = struct.unpack_from("<II", data, offset)
                if cmd == 0x32:  # LC_BUILD_VERSION
                    minimum = struct.unpack_from("<II", data, offset + 8)
                elif cmd in (0xC, 0xD, 0x8000001C, 0x80000018, 0x8000001F, 0x80000023):
                    start = offset + struct.unpack_from("<I", data, offset + 8)[0]
                    value = data[start:offset + size].split(b"\0")[0].decode()
                    if cmd == 0xD:
                        install_name = value
                    elif cmd == 0x8000001C:
                        rpaths.add(value)
                    elif not value.startswith(("/usr/lib/", "/System/Library/Frameworks/")):
                        loads.add(value)
                elif cmd == 0x1D:  # LC_CODE_SIGNATURE: linked ad hoc, not hardened runtime
                    base = struct.unpack_from("<I", data, offset + 8)[0]
                    magic, _, slots, slot, relative = struct.unpack_from(">5I", data, base)
                    self.assertEqual((magic, slots, slot), (0xFADE0CC0, 1, 0))
                    directory, _, _, flags = struct.unpack_from(">4I", data, base + relative)
                    self.assertEqual(directory, 0xFADE0C02)
                offset += size
            self.assertEqual(offset, 32 + length)
            self.assertEqual(minimum, (1, 15 << 16))
            self.assertEqual(flags, 0x20002)
            # No usable relative LC_RPATH. dub-sep uses libraries_beside, which
            # puts the CLI directory first in DYLD_LIBRARY_PATH.
            self.assertTrue(all(path.startswith("/Users/runner/work/BSRoformer.cpp/") for path in rpaths))
            aliases = {"@rpath/" + alias for alias in ALIASES.values()}
            self.assertTrue(loads <= aliases)
            if name == CLI:
                self.assertEqual(loads, aliases)
            else:
                self.assertEqual(install_name, "@rpath/" + ALIASES[name])

    def check_contract(self, doc):
        files = dict(self.files)
        files.update({alias: self.files[name] for name, alias in ALIASES.items()})
        roles = {p: "program" if p == CLI else p for p in sorted(files)}
        contents = [dict(path=p, role=role, bytes=len(files[p]), sha256=hashlib.sha256(files[p]).hexdigest())
                    for p, role in roles.items()]
        proof = dict(file_id=FILE, url=URL, bytes=len(self.blob), sha256=SHA, marker=MARKER, contents=contents)
        tree = dict(root="tools", path=ARCHIVE, extract="flat", marker=MARKER)
        self.assertEqual(one(self.source["proofs"], "file_id", FILE), proof)
        self.assertEqual(one(doc["files"], "file_id", FILE), dict(proof, role="archive", mirrors=[], **tree))
        host = dict(variant="bundle-cpu", os="macos", arch="aarch64", backend="cpu")
        self.assertEqual(self.layout, dict(host, unit=UNIT, protocol="bsroformer-cli", abi="cli-v1",
                                           roles=dict(archive=dict(tree, members=roles))))
        unit = one(doc["units"], "unit_id", UNIT)
        release = one(unit["releases"], "release_id", "v0.1.0")
        self.assertEqual((release["version"], release["protocol"], release["abi"]),
                         ("v0.1.0", "bsroformer-cli", "cli-v1"))
        self.assertEqual(release["builds"], [dict(host, roles=[dict(role="archive", file_id=FILE)],
                                                  needs=[], requirements=dict(features=[FEATURE]))])

    def test_source_and_import(self):
        self.assertEqual(one(read(args.assets), "name", NAME),
                         dict(name=NAME, size=len(self.blob), url=URL, digest="sha256:" + SHA))
        self.check_contract(self.source)
        binding = one(self.source["bindings"], "file_id", FILE)
        self.assertEqual((binding["alias"], binding["dest_rel"]), (UNIT + "@macos", "tools/" + ARCHIVE))
        if args.draft:
            coverage = read(args.draft / "coverage.json")
            record = one(coverage["bindings"], "key", f"macos:{UNIT}/tools/{ARCHIVE}")
            self.assertEqual((record["status"], record["file_id"]), ("confirmed", FILE))
            self.check_contract(read(args.draft / "components.draft.json")["packages"])

    def test_tampering(self):
        for blob in [self.blob[:-1], bytes([self.blob[0] ^ 1]) + self.blob[1:]]:
            with self.assertRaisesRegex(ValueError, "archive pin"):
                members(blob)
        for field, value in [("path", "../other"), ("role", "program"), ("sha256", "0" * 64), ("bytes", 1)]:
            doc = copy.deepcopy(self.source)
            archive = one(doc["files"], "file_id", FILE)
            one(archive["contents"], "path", "libggml.0.dylib")[field] = value
            with self.assertRaises(AssertionError):
                self.check_contract(doc)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("archive", type=Path)
    parser.add_argument("assets", type=Path)
    parser.add_argument("--draft", type=Path)
    args = parser.parse_args()
    unittest.main(argv=[__file__], verbosity=2)
