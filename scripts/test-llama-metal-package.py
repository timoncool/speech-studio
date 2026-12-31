"""Offline checks for the pinned llama.cpp Metal archive and strict catalog import.

Run with: python -I -B scripts/test-llama-metal-package.py --archive PATH
"""

import argparse
import copy
import hashlib
import json
import os
import posixpath
import shutil
import struct
import subprocess
import sys
import tarfile
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
ARCHIVE = None
COMPONENT_SOURCES = ROOT / "scripts/component-sources.ps1"
CATALOG = ROOT / "distribution/components-src/analysis.json"
ARCHIVE_NAME = "llama-b13815-bin-macos-arm64.tar.gz"
ARCHIVE_BYTES = 17971710
ARCHIVE_SHA256 = "85c001c5f5dd957c597183fc436972e905a36fdd80bf6c7cf28655ac91af54c0"
FILE_ID = "ggml-llama-metal-macos"
UNIT_ID = "ggml-llama-metal"
PREFIX = "llama-b13815/"
EXPECTED_URL = f"https://github.com/ggml-org/llama.cpp/releases/download/b13815/{ARCHIVE_NAME}"


def digest_bytes(data):
    return hashlib.sha256(data).hexdigest()


def safe_member_name(name):
    if not isinstance(name, str) or not name or "\\" in name or name.startswith("/"):
        return False
    parts = name.rstrip("/").split("/")
    return all(part not in ("", ".", "..") for part in parts)


def validate_local_links(links, regular_names):
    """Validate archive-local sibling link chains without touching the host filesystem."""
    entries = set(regular_names) | set(links)
    for name, target in links.items():
        if not safe_member_name(name) or not isinstance(target, str) or not target or "\\" in target:
            raise ValueError(f"invalid archive link: {name!r} -> {target!r}")
        if target.startswith("/") or "/" in target or target in (".", ".."):
            raise ValueError(f"non-local archive link: {name} -> {target}")
        resolved = posixpath.normpath(posixpath.join(posixpath.dirname(name), target))
        if resolved not in entries or not resolved.startswith(PREFIX):
            raise ValueError(f"archive link target missing or escapes bundle: {name} -> {target}")
    for start in links:
        seen = set()
        current = start
        while current in links:
            if current in seen:
                raise ValueError(f"archive link cycle at {current}")
            seen.add(current)
            current = posixpath.normpath(posixpath.join(posixpath.dirname(current), links[current]))
        if current not in regular_names:
            raise ValueError(f"archive link does not resolve to a regular member: {start}")


def final_regular_target(name, links, regular):
    seen = set()
    current = name
    while current in links:
        if current in seen:
            raise ValueError(f"archive link cycle at {current}")
        seen.add(current)
        current = posixpath.normpath(posixpath.join(posixpath.dirname(current), links[current]))
    if current not in regular:
        raise ValueError(f"archive link target missing: {name}")
    return current


def macho_build_versions(data):
    """Read Mach-O load commands as data; never load or execute the object."""
    if len(data) < 32:
        raise ValueError("short Mach-O header")
    if data[:4] == b"\xcf\xfa\xed\xfe":
        endian = "<"
    elif data[:4] == b"\xfe\xed\xfa\xcf":
        endian = ">"
    else:
        raise ValueError("not a 64-bit Mach-O file")
    _, cpu, _, _, command_count, command_bytes, _, _ = struct.unpack_from(endian + "IiiIIIII", data)
    if cpu & 0xFFFFFFFF != 0x0100000C:
        raise ValueError("Mach-O is not arm64")
    if command_count > 65536 or command_bytes > len(data) - 32:
        raise ValueError("invalid Mach-O load command bounds")
    versions = []
    offset = 32
    end = offset + command_bytes
    for _ in range(command_count):
        if offset + 8 > end:
            raise ValueError("truncated Mach-O load command")
        command, command_size = struct.unpack_from(endian + "II", data, offset)
        if command_size < 8 or offset + command_size > end:
            raise ValueError("invalid Mach-O load command size")
        if command == 0x32:  # LC_BUILD_VERSION
            if command_size < 24:
                raise ValueError("short LC_BUILD_VERSION")
            _, _, platform, minimum, _, _ = struct.unpack_from(endian + "IIIIII", data, offset)
            versions.append((platform, minimum >> 16, (minimum >> 8) & 0xFF, minimum & 0xFF))
        offset += command_size
    return versions


def archive_snapshot(path):
    whole_hash = hashlib.sha256()
    with path.open("rb") as stream:
        for block in iter(lambda: stream.read(1024 * 1024), b""):
            whole_hash.update(block)
    regular = {}
    links = {}
    dirs = set()
    with tarfile.open(path, mode="r:gz") as archive:
        for member in archive.getmembers():
            name = member.name.rstrip("/")
            if not safe_member_name(member.name):
                raise ValueError(f"unsafe/out-of-root archive path: {member.name!r}")
            if member.isdir() and name == PREFIX.rstrip("/"):
                if name in dirs:
                    raise ValueError(f"duplicate archive member: {name}")
                dirs.add(name)
                continue
            if not member.name.startswith(PREFIX):
                raise ValueError(f"unsafe/out-of-root archive path: {member.name!r}")
            if name in regular or name in links or name in dirs:
                raise ValueError(f"duplicate archive member: {name}")
            if member.isdir():
                dirs.add(name)
                continue
            if member.issym() or member.islnk():
                links[name] = member.linkname
                continue
            if not member.isfile():
                raise ValueError(f"unsupported archive member type: {name}")
            source = archive.extractfile(member)
            if source is None:
                raise ValueError(f"cannot read regular archive member: {name}")
            member_hash = hashlib.sha256()
            actual_bytes = 0
            chunks = []
            for block in iter(lambda: source.read(1024 * 1024), b""):
                actual_bytes += len(block)
                member_hash.update(block)
                chunks.append(block)
            if actual_bytes != member.size:
                raise ValueError(f"archive size mismatch: {name}")
            regular[name] = {
                "bytes": actual_bytes,
                "sha256": member_hash.hexdigest(),
                "data": b"".join(chunks),
            }
    if dirs != {"llama-b13815"}:
        raise ValueError(f"unexpected archive directory entries: {sorted(dirs)}")
    validate_local_links(links, set(regular))
    members = dict(regular)
    for name in links:
        members[name] = regular[final_regular_target(name, links, regular)]
    return {
        "bytes": path.stat().st_size,
        "sha256": whole_hash.hexdigest(),
        "regular": regular,
        "links": links,
        "members": members,
    }


def assert_manifest_matches(file, snapshot):
    if file.get("bytes") != snapshot["bytes"] or file.get("sha256") != snapshot["sha256"]:
        raise ValueError("archive pin does not match actual local archive")
    expected = {}
    for item in file.get("contents", []):
        path = item.get("path")
        if not isinstance(path, str) or path in expected:
            raise ValueError("invalid/duplicate member pin in catalogue")
        expected[path] = item
    actual = {name[len(PREFIX):]: pin for name, pin in snapshot["members"].items()}
    if set(expected) != set(actual):
        raise ValueError("catalogue member names do not match archive")
    for name, pin in actual.items():
        item = expected[name]
        role = "license" if name == "LICENSE" else ("program" if name == "llama-server" else name.lower())
        if item != {"path": name, "role": role, "bytes": pin["bytes"], "sha256": pin["sha256"]}:
            raise ValueError(f"member pin/role or symlink target hash mismatch: {name}")
    if file.get("role") != "server" or file.get("root") != "tools" or file.get("extract") != "flat":
        raise ValueError("server package role/root/extract mismatch")
    if file.get("marker") != "modules/ggml-llama-metal/b13815/macos-aarch64/llama-cpu/llama-server":
        raise ValueError("server marker mismatch")
    if file.get("path") != "modules/ggml-llama-metal/b13815/macos-aarch64/llama-cpu/_server.tar.gz":
        raise ValueError("server archive path mismatch")
    if expected.get("llama-server", {}).get("role") != "program":
        raise ValueError("llama-server is not declared as Program")


def read_json(path):
    return json.loads(path.read_text(encoding="utf-8"))


def strict_import(provider, root, strict=True):
    provider_dir = root / "providers"
    provider_dir.mkdir(parents=True, exist_ok=True)
    provider_path = provider_dir / "analysis.json"
    provider_path.write_text(json.dumps(provider, ensure_ascii=False), encoding="utf-8")
    audit_path = root / "input" / "audit.json"
    audit_path.parent.mkdir(parents=True, exist_ok=True)
    platforms = {os_name: dict(rows=0, files=0) for os_name in ("windows", "linux", "macos")}
    audit = dict(
        format="speech-studio-audit-v1-not-installable", date="2026-12-01", speech_commit="a" * 40,
        source="fixture", catalogue={}, dub={}, schema_notes=[], selective_tests=[], rows=[], non_filespec=[],
        counts=dict(rows=0, bindings=0, common_rows=0, total_markers=0, platforms=platforms),
    )
    audit_path.write_text(json.dumps(audit), encoding="utf-8")
    output = root / "draft"
    script = COMPONENT_SOURCES
    shell = shutil.which("pwsh") or shutil.which("powershell")
    if shell is None:
        raise RuntimeError("PowerShell is required for the strict source importer test")
    command = [
        shell, "-NoProfile", "-NonInteractive", "-File", str(script),
        "-InventoryPath", str(audit_path), "-InventorySha256", digest_bytes(audit_path.read_bytes()),
        "-OutputDirectory", str(output), "-SourcesDirectory", str(provider_dir),
        "-Revision", "7", "-UpdatedAt", "2026-12-01",
    ]
    if strict:
        command.append("-Strict")
    return subprocess.run(command, capture_output=True, text=True, encoding="utf-8", errors="replace"), output


class LlamaMetalPackageTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.data = read_json(CATALOG)
        cls.file = next(row for row in cls.data["files"] if row["file_id"] == FILE_ID)
        cls.unit = next(row for row in cls.data["units"] if row["unit_id"] == UNIT_ID)
        cls.snapshot = archive_snapshot(ARCHIVE)

    def test_archive_pin_matches_fixed_digest_and_all_regular_and_symlink_members(self):
        self.assertEqual(self.file["url"], EXPECTED_URL)
        self.assertEqual((self.snapshot["bytes"], self.snapshot["sha256"]),
                         (ARCHIVE_BYTES, ARCHIVE_SHA256))
        self.assert_manifest(self.file)
        self.assertEqual(len(self.snapshot["regular"]), 43)
        self.assertEqual(len(self.snapshot["links"]), 18)
        self.assertEqual(len(self.snapshot["members"]), len(self.file["contents"]))

    def assert_manifest(self, file):
        assert_manifest_matches(file, self.snapshot)

    def test_bundle_metadata_is_the_standalone_macos_arm64_metal_slot(self):
        self.assertIn(UNIT_ID, self.data["extensions"])
        self.assertEqual(self.unit["kind"], "engine")
        self.assertEqual(self.unit["family"], "analysis")
        self.assertEqual(set(self.unit["label"]), {"en", "ru", "zh", "fr", "pt", "es"})
        self.assertEqual(len(self.unit["releases"]), 1)
        release = self.unit["releases"][0]
        self.assertEqual((release["release_id"], release["version"], release["order"],
                          release["protocol"], release["abi"]),
                         ("b13815", "b13815", 1, "llama-server", "openai-v1"))
        self.assertEqual(release["builds"], [{
            "variant": "bundle-metal", "os": "macos", "arch": "aarch64", "backend": "metal",
            "roles": [{"role": "server", "file_id": FILE_ID}], "needs": [],
            "requirements": {"features": ["macos-13.3"]},
        }])
        self.assertFalse(any(row.get("unit_id") == "ggml-llama-metal-binding" for row in self.data["units"]))

    def test_program_and_declared_macos_requirement_are_proven_by_macho_load_commands(self):
        server = self.snapshot["regular"][PREFIX + "llama-server"]["data"]
        versions = macho_build_versions(server)
        self.assertIn((1, 13, 3, 0), versions)
        self.assertEqual(self.unit["releases"][0]["builds"][0]["requirements"]["features"], ["macos-13.3"])
        declared = {name[len(PREFIX):] for name in self.snapshot["regular"]
                    if name.endswith(".dylib") or name == PREFIX + "llama-server"}
        self.assertEqual(len(declared), 18)
        for name in declared:
            actual = self.snapshot["members"].get(PREFIX + name)
            self.assertIsNotNone(actual, name)
            self.assertEqual(macho_build_versions(actual["data"]), [(1, 13, 3, 0)], name)

    def test_catalogue_substitution_is_detected_against_the_actual_archive(self):
        damaged = copy.deepcopy(self.file)
        damaged["sha256"] = "0" * 64
        with self.assertRaisesRegex(ValueError, "archive pin"):
            self.assert_manifest(damaged)
        damaged = copy.deepcopy(self.file)
        damaged["contents"][0]["sha256"] = "0" * 64
        with self.assertRaisesRegex(ValueError, "member pin/role"):
            self.assert_manifest(damaged)
        damaged = copy.deepcopy(self.file)
        link = next(row for row in damaged["contents"] if row["path"] == "libggml.1.dylib")
        link["sha256"] = "0" * 64
        with self.assertRaisesRegex(ValueError, "symlink target hash mismatch"):
            self.assert_manifest(damaged)
        damaged = copy.deepcopy(self.file)
        damaged["contents"].pop()
        with self.assertRaisesRegex(ValueError, "member names"):
            self.assert_manifest(damaged)

    def test_archive_links_are_local_sibling_chains_and_escape_substitutions_fail(self):
        self.assertEqual(len(self.snapshot["links"]), 18)
        self.assertFalse(safe_member_name(PREFIX + "../escape"))
        self.assertFalse(safe_member_name("/outside"))
        with self.assertRaisesRegex(ValueError, "non-local"):
            validate_local_links({PREFIX + "libggml.dylib": "../../outside.dylib"}, set(self.snapshot["regular"]))
        with self.assertRaisesRegex(ValueError, "target missing"):
            validate_local_links({PREFIX + "libggml.dylib": "missing.dylib"}, set(self.snapshot["regular"]))
        with self.assertRaisesRegex(ValueError, "cycle"):
            validate_local_links({PREFIX + "a": "b", PREFIX + "b": "a"}, set())

    def test_strict_component_source_import_accepts_real_metal_provider(self):
        proof = next(row for row in self.data["proofs"] if row["file_id"] == FILE_ID)
        provider = {"format": self.data["format"], "files": [self.file], "units": [self.unit],
                    "proofs": [proof], "bindings": [], "extensions": [UNIT_ID]}
        with tempfile.TemporaryDirectory(prefix="strict-metal-") as folder:
            process, output = strict_import(provider, Path(folder))
            if process.returncode != 0:
                diagnostic, diagnostic_output = strict_import(provider, Path(folder) / "diagnostic", strict=False)
                coverage_path = diagnostic_output / "coverage.json"
                detail = read_json(coverage_path) if coverage_path.is_file() else None
                self.fail(process.stdout + process.stderr + "\nnon-strict diagnostic=" + json.dumps(detail, ensure_ascii=False))
            coverage = read_json(output / "coverage.json")
            draft = read_json(output / "components.draft.json")
            self.assertEqual(draft["components"], {})
            self.assertEqual(len(coverage["extensions"]), 1)
            self.assertEqual(coverage["extensions"][0]["status"], "confirmed")
            self.assertEqual(draft["packages"]["files"], [self.file])

    def test_strict_import_still_rejects_a_substituted_server_marker(self):
        proof = next(row for row in self.data["proofs"] if row["file_id"] == FILE_ID)
        provider = {"format": self.data["format"], "files": [copy.deepcopy(self.file)],
                    "units": [self.unit], "proofs": [proof], "bindings": [], "extensions": [UNIT_ID]}
        provider["files"][0]["marker"] = "modules/ggml-llama-metal/b13815/macos-aarch64/llama-cpu/other"
        with tempfile.TemporaryDirectory(prefix="strict-metal-bad-") as folder:
            process, _ = strict_import(provider, Path(folder))
        self.assertNotEqual(process.returncode, 0, process.stdout + process.stderr)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--archive", type=Path, required=True,
                        help="path to the locally provided llama b13815 macOS arm64 tar.gz")
    args = parser.parse_args()
    ARCHIVE = args.archive.resolve()
    if not ARCHIVE.is_file():
        parser.error(f"archive does not exist: {ARCHIVE}")
    if not COMPONENT_SOURCES.is_file():
        parser.error(f"component source importer does not exist: {COMPONENT_SOURCES}")
    unittest.main(argv=[sys.argv[0]], verbosity=2)
