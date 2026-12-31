"""Build an offline audio.json provider draft, not a signed catalogue or an API approval.

python scripts/generate-audiocpp-catalog.py --release gh-release.json --assets archives \
    --order 2 --output drafts/audio.json [--source previous/audio.json]
Input: gh api repos/timoncool/audio.cpp/releases/tags/server-<sha> (already saved).
Pass the draft to scripts/component-sources.ps1 with the other provider declarations.
"""

import argparse
import gzip
import hashlib
import io
import json
import re
import stat
import struct
import tarfile
import zipfile
import zlib
from copy import deepcopy
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
SOURCE = ROOT / "distribution/components-src/audio.json"
RELEASES = "https://github.com/timoncool/audio.cpp/releases"
NAMES = {
    f"audiocpp-server-{prefix}-{backend}-x64.{suffix}": (system, "x86_64", backend)
    for system, prefix, suffix in (("windows", "win", "zip"), ("linux", "linux", "tar.gz"))
    for backend in ("cpu", "cuda12", "cuda13", "vulkan")
}
NAMES["audiocpp-server-macos-arm64-metal.tar.gz"] = ("macos", "aarch64", "metal")
LIBRARY = {"windows": r".+\.dll", "linux": r".+\.so(?:\.[0-9]+)*", "macos": r".+\.dylib"}
CUDA = re.compile(rb"(?:cublas64_|cudart64_|libcublas\.so\.|libcudart\.so\.)(\d+)(?:\.dll|\x00)")


def require(valid, reason):
    if not valid:
        raise ValueError(reason)


def unique(pairs):
    result = {}
    for key, value in pairs:
        require(key not in result, f"duplicate key or identifier: {key}")
        result[key] = value
    return result


def local(path):
    """Do not follow a junction, symlink or UNC path to read or publish a draft."""
    require(not path.anchor.startswith(("\\\\", "//")), f"nonlocal path: {path}")
    for part in reversed((path, *path.parents)):
        try:
            info = part.lstat()
        except FileNotFoundError:
            continue
        require(not stat.S_ISLNK(info.st_mode) and not (
            getattr(info, "st_file_attributes", 0) & stat.FILE_ATTRIBUTE_REPARSE_POINT
        ), f"linked path: {part}")
    return path


def document(path):
    return json.loads(local(path).read_text(encoding="utf-8-sig"), object_pairs_hook=unique)


def binary(header, system, program, name):
    # File format, machine and image type are offline checks, not proof of ABI.
    valid = False
    if system == "windows" and header.startswith(b"MZ") and len(header) >= 64:
        pe = struct.unpack_from("<I", header, 60)[0]
        if 64 <= pe <= len(header) - 26 and header[pe:pe+6] == b"PE\0\0\x64\x86":
            flags, magic = struct.unpack_from("<HH", header, pe + 22)
            valid = magic == 0x20B and flags & 2 and bool(flags & 0x2000) != program
    if system == "linux" and len(header) >= 64 and header.startswith(b"\x7fELF\x02\x01\x01"):
        kind, machine = struct.unpack_from("<HH", header, 16)
        valid = machine == 62 and (kind == 3 or (program and kind == 2))
    if system == "macos" and len(header) >= 32:
        magic, cpu, _, kind = struct.unpack_from("<IIII", header)
        valid = magic == 0xFEEDFACF and cpu == 0x100000C and kind == (2 if program else 6)
    require(valid, f"wrong {system} binary architecture or image type: {name}")


def mac_floor(data):
    # arm64 LC_BUILD_VERSION: do not silently offer an iOS or newer macOS image.
    count, size = struct.unpack_from("<II", data, 16)
    offset, end = 32, 32 + size
    floor = None
    require(end <= len(data), "truncated Mach-O commands")
    for _ in range(count):
        require(offset + 8 <= end, "truncated Mach-O load command")
        command, length = struct.unpack_from("<II", data, offset)
        require(8 <= length <= end - offset, "invalid Mach-O load command")
        if command == 0x32:
            require(length >= 24 and floor is None, "invalid build version")
            platform, floor = struct.unpack_from("<II", data, offset + 8)
            require(platform == 1 and floor > 0, "expected macOS image")
        offset += length
    require(offset == end and floor is not None, "missing macOS deployment target")
    return floor


def inspect_archive(data, system, backend, requirements=None, *, tag=None):
    program = "audiocpp_server.exe" if system == "windows" else "audiocpp_server"
    members, glibc, cuda, mac = {}, set(), set(), set()
    sidecars = {"mat-server.txt", "LICENSE-onnxruntime", "ThirdPartyNotices.txt"}
    runtime = {"windows": "onnxruntime.dll", "linux": "libonnxruntime.so", "macos": "libonnxruntime.dylib"}[system]

    def inspect(name, size, stream):
        key = name.lower()
        require(re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9._-]{0,95}", name)
                and ".." not in name and not re.match(r"(?:con|prn|aux|nul|com\d|lpt\d)(?:\.|$)", key),
                f"unsafe member: {name!r}")
        require(key not in members and size > 0, f"duplicate or empty member: {name}")
        text = name in sidecars or name == "LICENSE"
        require(name == program or text or re.fullmatch(LIBRARY[system], key),
                f"unexpected {system} member: {name}")
        if text:
            require(size <= (127 if name == "mat-server.txt" else 16 * 1024 * 1024),
                    f"oversized document: {name}")
        if key.startswith(("ggml-cuda.", "libggml-cuda.")):
            require(backend.startswith("cuda"), f"unexpected CUDA module for {backend}")
        if key.startswith(("ggml-vulkan.", "libggml-vulkan.")):
            require(backend == "vulkan", f"unexpected Vulkan module for {backend}")
        digest = hashlib.sha256()
        total, tail = 0, b""
        document_bytes = bytearray()
        with stream:
            while chunk := stream.read(1024 * 1024):
                if text:
                    document_bytes.extend(chunk)
                elif not total:
                    binary(chunk, system, name == program, name)
                    if system == "macos":
                        mac.add(mac_floor(chunk))
                if not text and system == "linux":
                    # Conservative floor over the full set of linked ELF modules.
                    for version in re.findall(rb"GLIBC_(\d+\.\d+(?:\.\d+)?)\x00", tail + chunk):
                        glibc.add(tuple(map(int, version.split(b"."))))
                if key.startswith(("ggml-cuda.", "libggml-cuda.")):
                    for version in CUDA.findall(tail + chunk):
                        require(backend == "cuda" + version.decode(), f"CUDA version mismatch: {name}")
                        cuda.add(version)
                tail = chunk[-32:]
                total += len(chunk)
                digest.update(chunk)
        require(total == size, f"incomplete member: {name}")
        if text:
            document_text = document_bytes.decode("utf-8")
            require("\0" not in document_text and document_text.strip(), f"invalid document: {name}")
            if name == "mat-server.txt":
                match = re.fullmatch(r"mat_tts_v3 ([0-9a-f]{40}) (cpu|cuda|metal)\r?\n?", document_text)
                expected = "cuda" if backend.startswith("cuda") else "cpu" if backend == "vulkan" else backend
                require(match and match[2] == expected and match[1] != "0"*40
                        and (tag is None or match[1].startswith(tag.removeprefix("server-"))),
                        "Mat-TTS source or backend mismatch")
        members[key] = dict(path=name, role="program" if name == program else key,
                            bytes=total, sha256=digest.hexdigest())

    source = io.BytesIO(data)
    if system == "windows":
        with zipfile.ZipFile(source) as archive:
            end = len(data) - 22 - len(archive.comment)
            require(data[end:end+4] == b"PK\x05\x06" and data.startswith(b"PK\x03\x04"),
                    "unexpected ZIP prefix or trailer")
            for item in archive.infolist():
                mode = item.external_attr >> 16
                require(stat.S_IFMT(mode) in (0, stat.S_IFREG) and not item.external_attr & 0x410
                        and item.orig_filename == item.filename and not item.is_dir(),
                        f"non-regular ZIP member: {item.orig_filename!r}")
                inspect(item.filename, item.file_size, archive.open(item))
    else:
        with gzip.GzipFile(fileobj=source) as plain, tarfile.open(fileobj=plain, mode="r:") as archive:
            for item in archive:
                if item.isdir() and item.name == ".":
                    continue
                require(item.type in (tarfile.REGTYPE, tarfile.AREGTYPE) and not item.issparse(),
                        f"non-regular tar member: {item.name!r}")
                name = item.name.removeprefix("./")
                if name == program:
                    require(item.mode & 0o111, f"non-executable program: {name}")
                inspect(name, item.size, archive.extractfile(item))
            # tarfile can stop before either gzip's CRC or a malformed trailing entry.
            plain.seek(archive.offset)
            require(plain.read(1024) == bytes(1024), "missing tar terminator")
            while padding := plain.read(65536):
                require(not padding.strip(b"\0"), "unexpected data after tar terminator")
    require(program in members, f"missing {program}")
    paths = {entry["path"] for entry in members.values()}
    if paths & sidecars:
        require(sidecars | {runtime} <= paths, "incomplete Mat-TTS runtime or notices")
    req = {} if requirements is None else requirements
    if backend.startswith("cuda") or backend == "vulkan":
        name = "ggml-" + ("cuda" if backend.startswith("cuda") else backend)
        module = name + ".dll" if system == "windows" else "lib" + name + ".so"
        require(module in members, f"missing {module} for {backend}")
        if backend.startswith("cuda"):
            require(cuda, f"missing CUDA ABI evidence in {module}")
            req["min_driver"] = [525 if backend == "cuda12" else 580]
    if system == "linux":
        require(glibc, "no GLIBC version found")
        req["min_libc"] = list(max(glibc))
    if system == "macos":
        version = max(mac)
        fields = [version >> 16, (version >> 8) & 255, version & 255]
        while fields[-1] == 0:
            fields.pop()
        req["features"] = ["macos-" + ".".join(map(str, fields))]
    # New-Index in component-sources.ps1 uses Ordinal, not folded-case order.
    return sorted(members.values(), key=lambda entry: entry["path"])


def measure(folder, tag, asset):
    name = asset["name"]
    system, arch, backend = NAMES[name.replace("-x64-r2.zip", "-x64.zip")]
    url = f"{RELEASES}/download/{tag}/{name}"
    require(asset["browser_download_url"] == url and asset.get("state", "uploaded") == "uploaded",
            f"unexpected release URL or state: {name}")
    path = local(folder / name)
    require(path.is_file() and type(asset["size"]) is int and asset["size"] == path.stat().st_size > 0,
            f"missing or incorrect archive size: {name}")
    # Hash and inspect one immutable compressed snapshot. Members are streamed.
    data = path.read_bytes()
    digest = hashlib.sha256(data).hexdigest()
    require(len(data) == asset["size"] and asset["digest"] == "sha256:" + digest, f"bad archive pin: {name}")
    requirements = {}
    contents = inspect_archive(data, system, backend, requirements, tag=tag)
    # A provider ID must not overlap the legacy runtime_ids of higgs-engine.
    # compatible.rs maps bundle-<backend> to the existing audiocpp-<backend> slot.
    unit = "timoncool-audiocpp-" + backend
    file_id = f"{unit}-{tag}-{system}"
    slot = "audiocpp" if backend == "cuda13" else "audiocpp-" + backend
    base = f"modules/{unit}/{tag}/{system}-{arch}/{slot}"
    archive = "_server.zip" if system == "windows" else "_server.tar.gz"
    marker = base + "/" + next(m["path"] for m in contents if m["role"] == "program")
    file = dict(file_id=file_id, role="server", root="tools", path=f"{base}/{archive}", extract="flat",
                url=asset["browser_download_url"], mirrors=[], bytes=asset["size"], sha256=asset["digest"][7:],
                marker=marker, contents=contents)
    proof = dict(file_id=file_id, url=url, bytes=len(data), sha256=digest, marker=marker, contents=contents)
    build = dict(variant="bundle-" + backend, os=system, arch=arch, backend=backend,
                 roles=[dict(role="server", file_id=file_id)], needs=[])
    if requirements:
        build["requirements"] = requirements
    return unit, build, file, proof


def generate(provider, release, assets, order):
    require(type(order) is int and 0 <= order < 2**64, "expected uint64 order")
    tag = release["tag_name"]
    require(re.fullmatch(r"server-[0-9a-f]{7,40}", tag) and not release.get("draft")
            and release.get("html_url", f"{RELEASES}/tag/{tag}") == f"{RELEASES}/tag/{tag}", "bad release")
    inputs = unique((asset["name"], asset) for asset in release["assets"])
    # A published Windows repack supersedes the earlier ZIP without changing its URL or digest.
    for name in NAMES:
        if name.endswith(".zip"):
            repacked = name[:-4] + "-r2.zip"
            if repacked in inputs:
                inputs[name] = inputs.pop(repacked)
    require(inputs and inputs.keys() <= NAMES.keys(), f"empty release or unsupported assets: {sorted(inputs.keys()-NAMES.keys())}")
    found = {p.name for p in local(assets).iterdir()}
    expected = {asset["name"] for asset in inputs.values()}
    require(expected <= found, f"missing or mis-cased assets: {sorted(expected-found)}")
    out = deepcopy(provider)
    require(out["format"] == 1 and isinstance(out["bindings"], list), "expected format 1 provider")
    extensions = out.setdefault("extensions", [])
    require(len(set(extensions)) == len(extensions), "duplicate extension")
    units = unique((u["unit_id"], u) for u in out["units"])
    files = unique((f["file_id"], f) for f in out["files"])
    proofs = unique((f["file_id"], f) for f in out["proofs"])
    require(files.keys() == proofs.keys(), "provider file/proof mismatch")
    groups = {}
    for name in sorted(inputs):
        unit, build, file, proof = measure(assets, tag, inputs[name])
        groups.setdefault(unit, []).append((build, file, proof))
    for uid, rows in groups.items():
        if uid not in units:
            label = "audio.cpp · " + uid.split("-")[-1].upper()
            units[uid] = dict(unit_id=uid, family="audio", kind="engine", releases=[],
                              label=dict.fromkeys(("en", "ru", "zh", "fr", "pt", "es"), label))
            out["units"].append(units[uid])
            extensions.append(uid)
        unit = units[uid]
        require(uid in extensions and unit["family"] == "audio" and unit["kind"] == "engine"
                and not any(binding["unit_id"] == uid for binding in out["bindings"]), f"reserved unit: {uid}")
        versions = unique((v["release_id"], v) for v in unit["releases"])
        new = dict(release_id=tag, version=tag, order=order, protocol="audiocpp", abi="v1",
                   builds=[row[0] for row in rows])
        if tag in versions:
            require(versions[tag] == new, f"conflicting release: {uid}/{tag}")
            for _, file, proof in rows:
                key = file["file_id"]
                require(files.get(key) == file and proofs.get(key) == proof, f"changed pin: {key}")
            continue
        require(all(v["version"].lower() != tag and v["order"] != order for v in versions.values()),
                f"version/order conflict: {uid}/{tag}")
        for _, file, proof in rows:
            key = file["file_id"]
            require(key not in files and all(f["path"].lower() != file["path"].lower() or f["root"] != "tools"
                                            for f in files.values()), f"occupied file: {key}")
            files[key] = file
            out["files"].append(file)
            out["proofs"].append(proof)
        unit["releases"].append(new)
    return out


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--release", type=Path, required=True)
    parser.add_argument("--assets", type=Path, required=True)
    parser.add_argument("--order", type=int, required=True)
    parser.add_argument("--source", type=Path, default=SOURCE)
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    try:
        dest = local(args.output).resolve()
        require(dest.name == "audio.json" and dest != args.source.resolve()
                and not dest.is_relative_to(SOURCE.parent) and not dest.is_relative_to(ROOT / "docs/components"),
                "choose a separate draft directory ending in audio.json")
        out = generate(document(args.source), document(args.release), args.assets, args.order)
        data = (json.dumps(out, ensure_ascii=False, indent=2, allow_nan=False) + "\n").encode()
        dest.parent.mkdir(parents=True, exist_ok=True)
        if dest.exists():
            require(dest.read_bytes() == data, f"refusing to overwrite {dest}")
        else:
            with dest.open("xb") as stream:
                stream.write(data)
    except (OSError, ValueError, TypeError, KeyError, tarfile.TarError, zipfile.BadZipFile, EOFError, zlib.error) as e:
        parser.error(str(e))
    print(f"Unsigned audio.cpp provider draft: {dest}")


if __name__ == "__main__":
    main()
