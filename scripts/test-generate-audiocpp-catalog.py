"""Offline archive and component-sources.ps1 integration tests (no server execution).

python -I -B scripts/test-generate-audiocpp-catalog.py --work path/to/proofs \
    [--real-assets path/to/archives --measurements path/to/acpp9.json [--release gh-release.json]]
A new subdirectory holds all inputs and output evidence for each run.
"""

import argparse
import hashlib
import io
import json
import runpy
import shutil
import stat
import struct
import subprocess
import sys
import tarfile
import tempfile
import unittest
import zipfile
from copy import deepcopy
from pathlib import Path

SCRIPT = Path(__file__).with_name("generate-audiocpp-catalog.py").resolve()
api = runpy.run_path(str(SCRIPT))
generate, inspect = api["generate"], api["inspect_archive"]
EMPTY = dict(format=1, units=[], files=[], proofs=[], bindings=[])
WIN = "audiocpp-server-win-cpu-x64.zip"
LINUX = "audiocpp-server-linux-cpu-x64.tar.gz"
MAC = "audiocpp-server-macos-arm64-metal.tar.gz"
EXE = "audiocpp_server.exe"
PROGRAM = "audiocpp_server"


def pe(dll=False):
    data = bytearray(b"MZ" + bytes(254))
    struct.pack_into("<I", data, 60, 128)
    struct.pack_into("<4sH", data, 128, b"PE\0\0", 0x8664)
    struct.pack_into("<HH", data, 150, 0x2022 if dll else 0x22, 0x20B)
    return bytes(data)


def elf(library=False):
    return b"\x7fELF\x02\x01\x01" + bytes(9) + struct.pack("<HH", 3 if library else 2, 62) + bytes(44) + b"GLIBC_2.35\x00"


def mach(library=False):
    return (struct.pack("<8I", 0xFEEDFACF, 0x100000C, 0, 6 if library else 2, 1, 24, 0, 0)
            + struct.pack("<6I", 0x32, 24, 1, 0x0D0300, 0, 0))


def zipped(*members):
    out = io.BytesIO()
    with zipfile.ZipFile(out, "w") as archive:
        for name, data in members:
            archive.writestr(name, data)
    return out.getvalue()


def tarred(*members):
    out = io.BytesIO()
    with tarfile.open(fileobj=out, mode="w:gz") as archive:
        for name, data in members:
            item = name if isinstance(name, tarfile.TarInfo) else tarfile.TarInfo(name)
            item.mode, item.size = 0o755, len(data)
            archive.addfile(item, io.BytesIO(data))
    return out.getvalue()


def release(tag, pins):
    return dict(tag_name=tag, assets=[
        dict(name=name, size=pin["size"], digest="sha256:" + pin["sha256"],
             browser_download_url=f"https://github.com/timoncool/audio.cpp/releases/download/{tag}/{name}")
        for name, pin in pins.items()
    ])


def write(path, data):
    path.parent.mkdir(parents=True, exist_ok=True)
    with path.open("x", encoding="utf-8") as stream:
        json.dump(data, stream, ensure_ascii=False)


def fixture(folder, tag, artifacts):
    folder.mkdir()
    pins = {}
    for name, data in artifacts.items():
        (folder / name).write_bytes(data)
        pins[name] = dict(size=len(data), sha256=hashlib.sha256(data).hexdigest())
    return release(tag, pins)


class Provider(unittest.TestCase):
    def setUp(self):
        self.root = work / self._testMethodName
        self.root.mkdir()

    def strict(self, provider):
        # No synthetic legacy rows for extensions. Use the real importer, not
        # an approximation of Test-HostLayout, and compare the emitted pins.
        path = self.root / "providers/audio.json"
        write(path, provider)
        audit = self.root / "input/audit.json"
        platforms = {os: dict(rows=0, files=0) for os in ("windows", "linux", "macos")}
        write(audit, dict(format="speech-studio-audit-v1-not-installable", date="2026-12-01",
                          speech_commit="a"*40, source="fixture", catalogue={}, dub={}, schema_notes=[],
                          selective_tests=[], rows=[], non_filespec=[],
                          counts=dict(rows=0, bindings=0, common_rows=0, total_markers=0, platforms=platforms)))
        output = self.root / "draft"
        command = [shutil.which("pwsh") or "powershell", "-NoProfile", "-NonInteractive", "-File",
                   str(SCRIPT.with_name("component-sources.ps1")), "-InventoryPath", str(audit),
                   "-InventorySha256", hashlib.sha256(audit.read_bytes()).hexdigest(),
                   "-OutputDirectory", str(output), "-SourcesDirectory", str(path.parent),
                   "-Revision", "7", "-UpdatedAt", "2026-12-01", "-Strict"]
        subprocess.run(command, check=True)
        coverage = api["document"](output / "coverage.json")
        draft = api["document"](output / "components.draft.json")
        self.assertEqual(draft["components"], {})
        self.assertEqual(len(coverage["extensions"]), sum(len(u["releases"]) for u in provider["units"]))
        self.assertTrue(all(x["status"] == "confirmed" for x in coverage["extensions"]))
        self.assertEqual({f["file_id"]: f for f in draft["packages"]["files"]},
                         {f["file_id"]: f for f in provider["files"]})

    def test_mat_server_sidecars(self):
        assets = self.root / "mat"
        notices = [("LICENSE-onnxruntime", b"license"), ("ThirdPartyNotices.txt", b"notices")]
        def metadata(backend):
            return ("mat-server.txt", f"mat_tts_v3 {'a'*40} {backend}\n".encode())
        items = [(EXE, pe()), ("onnxruntime.dll", pe(True)), *notices, metadata("cpu")]
        archives = {
            WIN: zipped(*items),
            LINUX: tarred((PROGRAM, elf()), ("libonnxruntime.so", elf(True)), *notices, metadata("cpu")),
            MAC: tarred((PROGRAM, mach()), ("libonnxruntime.dylib", mach(True)), *notices, metadata("metal")),
        }
        provider = generate(EMPTY, fixture(assets, "server-aaaaaaaa", archives), assets, 2)
        self.strict(provider)
        for bad in [items[:-1], items[:1] + items[2:], items[:-1] + [metadata("cuda")],
                    items[:-1] + [("mat-server.txt", b"wrong")], items + [("extra.txt", b"extra")],
                    items[:2] + [("LICENSE-onnxruntime", b"\xff")] + items[3:]]:
            with self.assertRaises(ValueError):
                inspect(zipped(*bad), "windows", "cpu")
        with self.assertRaises(ValueError):
            generate(EMPTY, fixture(self.root / "wrong", "server-bbbbbbbb", archives), self.root / "wrong", 2)

    def test_all_hosts_and_two_versions(self):
        assets = self.root / "first"
        artifacts = {}
        for name, (system, arch, backend) in api["NAMES"].items():
            if system == "windows":
                lib, image = "Mixed.DLL", pe(True)
                if backend.startswith("cuda"):
                    lib, image = "ggml-cuda.dll", image + f"cublas64_{backend[-2:]}.dll".encode()
                elif backend == "vulkan":
                    lib = "ggml-vulkan.dll"
                artifacts[name] = zipped((EXE, pe() + backend.encode()), (lib, image))
            elif system == "linux":
                lib, image = "./libggml.so.0.12", elf(True)
                if backend.startswith("cuda"):
                    lib, image = "libggml-cuda.so", image + f"libcublas.so.{backend[-2:]}\x00".encode()
                elif backend == "vulkan":
                    lib = "libggml-vulkan.so"
                artifacts[name] = tarred(("./" + PROGRAM, elf() + backend.encode()), (lib, image))
            else:
                artifacts[name] = tarred(("./LICENSE", b"license"), ("./" + PROGRAM, mach()), ("lib.dylib", mach(True)))
        self.assertEqual(len(artifacts), 9)
        original = fixture(assets, "server-11111111", artifacts)
        first = generate(EMPTY, original, assets, 1)
        self.assertEqual(len(first["extensions"]), 5)
        self.assertEqual(len(first["files"]), 9)
        self.assertTrue(all(not name.startswith("audiocpp-") for name in first["extensions"]))
        self.assertEqual(first, generate(first, original, assets, 1))
        original["assets"].reverse()
        self.assertEqual(first, generate(EMPTY, original, assets, 1))
        newer = fixture(self.root / "second", "server-22222222", {WIN: zipped((EXE, pe() + b"new"))})
        second = generate(first, newer, self.root / "second", 2)
        self.assertEqual(second["files"][:9], first["files"])
        self.assertEqual(second["extensions"], first["extensions"])
        self.assertEqual(len(second["files"]), 10)
        self.assertEqual(len({f["path"] for f in second["files"]}), 10)
        self.assertEqual(second, generate(second, newer, self.root / "second", 2))
        self.assertEqual(second["files"][-1]["marker"],
                         "modules/timoncool-audiocpp-cpu/server-22222222/windows-x86_64/audiocpp-cpu/" + EXE)
        with self.assertRaises(ValueError):
            generate(first, newer, self.root / "second", 1)
        broken = deepcopy(first)
        broken["proofs"][0]["sha256"] = "0" * 64
        with self.assertRaises(ValueError):
            generate(broken, original, assets, 1)
        self.strict(second)

    def test_release_not_trusted_by_name(self):
        assets = self.root / "archives"
        valid = fixture(assets, "server-a1234567", {WIN: zipped((EXE, pe()))})
        for key, value in [("size", 7), ("name", WIN.upper()), ("digest", "sha256:" + "0"*64),
                           ("browser_download_url", "https://example.invalid/" + WIN), ("state", "pending")]:
            bad = deepcopy(valid)
            bad["assets"][0][key] = value
            with self.subTest(key=key), self.assertRaises(ValueError):
                generate(EMPTY, bad, assets, 1)
        for bad in [dict(valid, assets=[]), dict(valid, draft=True), dict(valid, tag_name="../outside"),
                    dict(valid, assets=valid["assets"] * 2), dict(valid, tag_name="server-a1234568")]:
            with self.assertRaises(ValueError):
                generate(EMPTY, bad, assets, 1)
        path = self.root / "release.json"
        write(path, valid)
        source = self.root / "source/audio.json"
        write(source, EMPTY)
        before = source.read_bytes()
        result = subprocess.run([sys.executable, "-I", "-B", "-X", "utf8", str(SCRIPT), "--release", str(path),
                                 "--source", str(source), "--assets", str(assets), "--order", "1", "--output", str(source)],
                                capture_output=True)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn(b"separate draft", result.stderr)
        self.assertEqual(before, source.read_bytes())

    def test_reject_nonflat_duplicate_linked_and_foreign_members(self):
        link = zipfile.ZipInfo("bad.dll")
        link.external_attr = (stat.S_IFLNK | 0o777) << 16
        for name in ["../bad.dll", "folder/lib.dll", r".\bad.dll", "C:bad.dll", "nul.dll", "LICENSE ",
                     "extra.exe", "lib.so", "lib.dylib", EXE.upper(), link]:
            with self.subTest(name=name), self.assertRaises(ValueError):
                inspect(zipped((EXE, pe()), (name, pe(True))), "windows", "cpu")
        for members in [[("a.dll", pe(True))], [(EXE, pe()), ("a.dll", pe(True)), ("A.DLL", pe(True))],
                        [(EXE, elf())], [(EXE, pe(True))], [(EXE, pe()), ("lib.dll", pe())],
                        [(EXE, pe()), ("ggml-vulkan.dll", pe(True))]]:
            with self.assertRaises(ValueError):
                inspect(zipped(*members), "windows", "cpu")
        with self.assertRaises(ValueError):
            inspect(zipped((EXE, pe()), ("ggml-cuda.dll", pe(True) + b"cublas64_13.dll")), "windows", "cuda12")
        for kind in [tarfile.SYMTYPE, tarfile.LNKTYPE, tarfile.FIFOTYPE]:
            link = tarfile.TarInfo("lib.so")
            link.type, link.linkname = kind, PROGRAM
            with self.assertRaises(ValueError):
                inspect(tarred((PROGRAM, elf()), (link, b"")), "linux", "cpu")
        for name, data in [("lib.so.12.a", elf(True)), ("../lib.so", elf(True)), ("lib.so", mach(True)),
                           ("./" + PROGRAM, elf())]:
            with self.assertRaises(ValueError):
                inspect(tarred((PROGRAM, elf()), (name, data)), "linux", "cpu")
        with self.assertRaises(ValueError):
            inspect(tarred((PROGRAM, elf())), "macos", "metal")
        for system, header, offset, machine in [
            ("windows", pe(), 132, 0xAA64), ("linux", elf(), 18, 183), ("macos", mach(), 4, 0x01000007),
        ]:
            wrong = bytearray(header)
            struct.pack_into("<I" if system == "macos" else "<H", wrong, offset, machine)
            data = zipped((EXE, wrong)) if system == "windows" else tarred((PROGRAM, wrong))
            with self.subTest(system=system), self.assertRaisesRegex(ValueError, "architecture"):
                inspect(data, system, "metal" if system == "macos" else "cpu")

    def test_backend_and_host_evidence(self):
        for backend in ("vulkan", "cuda12", "cuda13"):
            with self.subTest(backend=backend), self.assertRaisesRegex(ValueError, "missing"):
                inspect(zipped((EXE, pe())), "windows", backend)
        with self.assertRaisesRegex(ValueError, "ABI evidence"):
            inspect(zipped((EXE, pe()), ("ggml-cuda.dll", pe(True))), "windows", "cuda13")
        with self.assertRaisesRegex(ValueError, "macOS image"):
            inspect(tarred((PROGRAM, mach()[:40] + struct.pack("<I", 2) + mach()[44:])), "macos", "metal")
        req = {}
        inspect(tarred((PROGRAM, elf()), ("lib.so", elf(True) + b"GLIBC_2.38\x00")), "linux", "cpu", req)
        self.assertEqual(req, {"min_libc": [2, 38]})

    def test_archive_integrity_after_outer_pin(self):
        archive = bytearray(zipped((EXE, pe())))
        archive[archive.index(b"MZ") + 5] ^= 1
        with self.assertRaises(zipfile.BadZipFile):
            inspect(archive, "windows", "cpu")
        archive = bytearray(tarred((PROGRAM, elf())))
        archive[-8] ^= 1
        with self.assertRaises(OSError):
            inspect(archive, "linux", "cpu")

    def test_original_windows_zips(self):
        if not args.real_assets:
            self.skipTest("supply --real-assets and --measurements for the four 9ffd5b13 release archives")
        pins = {name: pin for name, pin in api["document"](args.measurements).items() if name.endswith(".zip")}
        self.assertEqual(len(pins), 4)
        # Reconstruct only the release *shape* from an independent offline measurement.
        # This is a test fixture, not a live GitHub receipt.
        metadata = self.root / "release-fixture.json"
        write(metadata, release("server-9ffd5b13", pins))
        source = self.root / "original.json"
        original = dict(EMPTY, notes="preserved")
        write(source, original)
        out = self.root / "merged/audio.json"
        subprocess.run([sys.executable, "-I", "-B", "-X", "utf8", str(SCRIPT), "--release", str(metadata),
                        "--assets", str(args.real_assets), "--order", "1", "--output", str(out),
                        "--source", str(source)], check=True)
        merged = api["document"](out)
        delta = deepcopy(EMPTY)
        for field in ("units", "proofs", "files", "extensions"):
            count = len(original.get(field, []))
            self.assertEqual(merged[field][:count], original.get(field, []))
            delta[field] = merged[field][count:]
        self.assertEqual(merged["bindings"], original["bindings"])
        self.assertEqual(len(delta["files"]), 4)
        for file in delta["files"]:
            pin = pins[file["url"].split("/")[-1]]
            self.assertEqual({(m["path"], m["bytes"], m["sha256"]) for m in file["contents"]},
                             {(m["name"], m["size"], m["sha256"]) for m in pin["members"]})
        self.assertEqual(merged["notes"], original["notes"])
        self.strict(delta)

    def test_published_assets(self):
        if not args.release:
            self.skipTest("supply the original gh api --release, assets and measurements")
        metadata = api["document"](args.release)
        pins = api["document"](args.measurements)
        self.assertEqual({a["name"] for a in metadata["assets"]}, set(pins))
        self.assertEqual(set(pins), set(api["NAMES"]))
        provider = generate(EMPTY, metadata, args.real_assets, 1)
        self.assertEqual(len(provider["files"]), len(pins))
        for file in provider["files"]:
            pin = pins[file["url"].split("/")[-1]]
            self.assertEqual((file["bytes"], file["sha256"]), (pin["size"], pin["sha256"]))
            self.assertEqual({(m["path"], m["bytes"], m["sha256"]) for m in file["contents"]},
                             {(m["name"].removeprefix("./"), m["size"], m["sha256"]) for m in pin["members"]})
        if metadata["tag_name"] == "server-9ffd5b13":
            for unit in provider["units"]:
                for build in unit["releases"][0]["builds"]:
                    requirements = build.get("requirements", {})
                    if build["os"] == "macos":
                        self.assertEqual(requirements["features"], ["macos-13.3"])
                    elif build["os"] == "linux":
                        self.assertEqual(requirements["min_libc"], [2, 35])
                    if build["backend"].startswith("cuda"):
                        self.assertEqual(requirements["min_driver"], [525 if build["backend"] == "cuda12" else 580])
        self.strict(provider)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--work", type=Path, required=True)
    parser.add_argument("--real-assets", type=Path)
    parser.add_argument("--measurements", type=Path)
    parser.add_argument("--release", type=Path)
    args = parser.parse_args()
    if bool(args.real_assets) != bool(args.measurements) or (args.release and not args.real_assets):
        parser.error("supply both --real-assets and --measurements")
    args.work.mkdir(parents=True, exist_ok=True)
    work = Path(tempfile.mkdtemp(prefix="acpp-", dir=args.work.resolve()))
    print("Evidence:", work, flush=True)
    unittest.main(argv=[sys.argv[0]], verbosity=2)
