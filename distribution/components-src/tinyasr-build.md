# TinyASR CPU — release inputs, not a catalogue

Use [dkaraush/tinyasr at c2e03f26](https://github.com/dkaraush/tinyasr/tree/c2e03f26442ab2e4b9e14c3919a85eede2f86d84)
for both code and data. [pins.json](tinyasr/pins.json) records upstream files,
not approved binaries or a replacement for the signed component catalogue.
The build host needs only the local Git repository, Rust toolchain, linker
and export inspector. No model or library belongs in the Speech source tree.

## Offline native build

Before building, check the two bundled notices from the Speech root. This
works in a source archive with no Git metadata, toolchain or network:

```powershell
& ./scripts/build-tinyasr.ps1 -CheckNotices
& ./scripts/test-tinyasr-notices.ps1
```

The first command only reads inputs and prints the notice receipt. The second
also checks missing, altered and CRLF-converted copies in an isolated fixture.

From a local mirror with all objects present, use a fresh **local** checkout.
For example, in PowerShell:

```powershell
$rev = 'c2e03f26442ab2e4b9e14c3919a85eede2f86d84'
git clone --no-local --no-checkout --config core.autocrlf=false C:\mirror\tinyasr C:\src\tinyasr
git -C C:\src\tinyasr checkout --detach $rev
powershell -NoProfile -File scripts/build-tinyasr.ps1 -Checkout C:\src\tinyasr -TargetDir C:\build\tinyasr-new
```

On Unix use pwsh and absolute local paths. Use a new owner-controlled target
outside the checkout, no parent Cargo workspace, no Cargo configuration
overrides or target-specific tuning. Ignored files (even Cargo.lock), local
modifications and CRLF conversion invalidate the checkout. Every file copied
to the isolated build tree is compared to the raw Git blob, even if marked
assume-unchanged. The build can generate Cargo.lock there.

The pinned manifest is 0.1.0, edition 2024, default std. The recipe is
`cargo rustc --lib --release --offline --features c-api --crate-type cdylib --target <host> --target-dir <new>`.
The manifest's rlib/staticlib alone do not implement the packaging contract.
The sole encoded rustflag is `-Ctarget-cpu=x86-64` (x86_64) or
`-Ctarget-cpu=generic` (aarch64). Only these native hosts are candidates:

| Host | Output | Export inspector |
| --- | --- | --- |
| x86_64-pc-windows-msvc | tinyasr.dll | MSVC developer shell, dumpbin /EXPORTS |
| x86_64-unknown-linux-gnu | libtinyasr.so | GNU nm -D --defined-only --extern-only |
| aarch64-apple-darwin | libtinyasr.dylib | Apple nm -gU |

The script checks the pinned header, FFI definitions, version source and
**16 Speech imports** in the compiled export table without loading the binary.
Other upstream exports are not part of this contract. With prefix `tinyasr_`:

- Runtime: `version`, `load`, `free`, `lang_count`, `lang`, `set_threads`.
- File: `file_new`, `file_push`, `file_next`, `file_position`, `file_finish`, `file_free`.
- Stream: `session_new`, `session_push`, `session_finish`, `session_free`.

Archive stdout JSON, source copy, toolchain, linker/SDK versions, and build
paths together. Reproduce using the same host and inputs. Review dependencies,
minimum OS/libc and baseline instructions per host. Static checks do not replace
Speech's runtime API 10 check or the release lead's receipt and signature.

## Language packs and shared VAD

The 38 `models/*.tzf.gz` files and `models/silero_vad.onnx.gz` are
1,356,423,477 compressed bytes and 1,559,433,082 decoded bytes in total.
A single installation needs only the chosen pack, Silero and the native runtime.
Each URL identifies a file by full commit. `blob` is its Git object ID;
`bytes` and `sha256` describe the gzip, and `decoded_*` its single payload.
Never infer equivalence of two compressed files from their names. Compared
with the prior TelegramMessenger/TinyASR 7a22af6e compressed pins, these
15 groups differ in size and digest:

```text
ar  bg-sr-hr-bs-sl-mk  fa  hi-mr-ur  id-ms  kk-ky  ku  pl-cs-sk
tg  th-lo  tr-az  tt-ba  uz  vi  zh
```

The other 23 groups and Silero match. Do not mix an old digest with the new
source URL. Neither `tinylid.bin.gz` nor `tinypar.tpar.gz` is a pack dependency.

The pinned [model reader](https://github.com/dkaraush/tinyasr/blob/c2e03f26442ab2e4b9e14c3919a85eede2f86d84/src/model.rs)
reads little-endian TZF settings and a UTF-8 vocabulary. The recorded
`languages` preserve the exact `lang.K` order for `n_langs`, not merely the
filename. The static inventory checked INT4 tensors, vocabulary length against
decoder and joiner rows and the shared/per-language token ranges. There are
73 distinct primary codes and 94 exact codes. All filename groups are covered;
`uz` additionally includes English. For example, `zh` contains `zh-Hans`
and `zh-Hant`, not a literal `zh`. In [one_lang](https://github.com/dkaraush/tinyasr/blob/c2e03f26442ab2e4b9e14c3919a85eede2f86d84/src/lib.rs)
an exact match wins (ASCII case-insensitive; dash and underscore equivalent),
then a plain code matches the first corresponding variant. Never sort codes.

### Recheck the release inputs without building or loading anything

Run the following Python 3 snippet from the Speech root, with the local checkout
path as the first argument (`python -I -B -X utf8 - /path/to/tinyasr` with
the snippet on stdin, assertions enabled). It reads the pinned blobs, not
potentially converted worktree bytes. The gzip decoder verifies the trailer
and rejects any second member or trailing bytes.

```python
import hashlib, json, pathlib, re, subprocess, sys, zlib

pins = json.loads(pathlib.Path("distribution/components-src/tinyasr/pins.json").read_text(encoding="utf-8"))
def git(*args):
    return subprocess.check_output(["git", "-C", sys.argv[1], "--no-replace-objects", *args])
def sha(data):
    return hashlib.sha256(data).hexdigest()

rev = pins["commit"]
assert git("rev-parse", "HEAD").decode().strip() == rev == "c2e03f26442ab2e4b9e14c3919a85eede2f86d84"
assert sha(git("show", rev+":LICENSE")) == pins["licenses"]["license_sha256"]
assert sha(git("show", rev+":include/tinyasr.h")) == pins["header_sha256"]
tree = git("ls-tree", "-r", rev, "--", "models").decode()
blobs = {path: oid for oid, path in re.findall(r"100644 blob (\w+)\t(models/(?:[a-z-]+\.tzf|silero_vad\.onnx)\.gz)\n", tree)}
assert len(blobs) == len(pins["files"]) == 39
codes = set()
for f in pins["files"]:
    path = f["path"]
    assert blobs.pop(path) == f["blob"]
    assert f["url"] == f"https://raw.githubusercontent.com/dkaraush/tinyasr/{rev}/{path}"
    raw = git("cat-file", "blob", f["blob"])
    assert (len(raw), sha(raw)) == (f["bytes"], f["sha256"]), path
    d = zlib.decompressobj(31)
    data = d.decompress(raw) + d.flush()
    assert d.eof and not d.unused_data and not d.unconsumed_tail, path
    assert (len(data), sha(data)) == (f["decoded_bytes"], f["decoded_sha256"]), path
    if path == "models/silero_vad.onnx.gz":
        assert (f["unit"], f["type"], f["languages"], f["license"]) == ("tinyasr-silero", "vad", [], "MIT")
        continue
    group = path[7:-7]
    assert (f["unit"], f["type"], f["license"]) == ("tinyasr-"+group, "int4", "Apache-2.0")
    assert data[:4].decode() == f["format"] and re.fullmatch("TZF[3-7]", f["format"])
    pos = 4
    def take(n):
        global pos
        pos += n
        return data[pos-n:pos]
    def number(n=4):
        return int.from_bytes(take(n), "little")
    def string():
        return take(number(2)).decode()
    cfg = {string(): number() for _ in range(number())}
    text = {string(): string() for _ in range(number())}
    langs = [text[f"lang.{i}"] for i in range(cfg["n_langs"])]
    assert langs == f["languages"], path
    primary = {re.split("[-_]", c)[0] for c in langs}
    assert primary == set(group.split("-")) | ({"en"} if group == "uz" else set()), path
    codes.update(langs)
assert not blobs and len(codes) == 94
print("Verified 38 language packs and Silero VAD")
```

### Installation contract

Package gzip files directly (`extract: none`); verify both pins before use,
decode in memory, and never use embedded gzip filenames as paths. Use three
single-role audio units, protocol `tinyasr`, ABI `10`, variant `cpu`, exact host
builds. All destinations below are relative to models.

| Unit | Kind / role | Destination |
| --- | --- | --- |
| tinyasr-&lt;group&gt; | model / int4 | tinyasr/&lt;group&gt;.tzf.gz |
| tinyasr-silero | data / vad | tinyasr/silero_vad.onnx.gz |
| tinyasr-engine | engine / library | tinyasr/&lt;release_id&gt;/&lt;library&gt; |

Only request the language unit; require exact releases of both shared
dependencies. Reuse file IDs for identical inputs. Each approved receipt binds
the host, engine release, binary pin and decoded model/VAD pair. Keep previous
approvals for rollback. Content-addressed files under .speech-generations/tinyasr
are shared. Install, hold and roll back a complete generation via component
sessions, not a catalogue rollback.

## Licences and attribution

The build validates both [notice files](tinyasr/licenses/) before calling Git
or Cargo and again before delivery. Each successful build produces three
siblings in `<new>/<host>/release/`: the platform library listed above and
the following byte-for-byte originals:

| File | Applies to | Bytes | Git blob |
| --- | --- | ---: | --- |
| [TinyASR-Apache-2.0.txt](tinyasr/licenses/TinyASR-Apache-2.0.txt) | TinyASR code and language packs | 11358 | `d645695673349e3947e8e5ae42332d0ac3164cd7` |
| [Silero-VAD-MIT.txt](tinyasr/licenses/Silero-VAD-MIT.txt) | [Silero VAD](https://github.com/snakers4/silero-vad) | 1075 | `0bf5e90cac691b999d4a35044f97167d7bbbf0b9` |

Keep LF bytes, no BOM and no final newline on the MIT text. Do not pipe a
Git blob through shell text conversion. The build refuses occupied notice
paths and verifies both copies before emitting the final JSON. If interrupted
or unsuccessful, do not distribute the directory; use a fresh target.
Keep both files alongside the native library in the release bundle and carry
the applicable notice with separately distributed weights. The receipt's
`notices` entries bind filename, licence, source, Git blob, bytes and SHA-256.
They do not alter binaries, model bytes, model pins or installation roles.

The pinned [LICENSE](https://github.com/dkaraush/tinyasr/blob/c2e03f26442ab2e4b9e14c3919a85eede2f86d84/LICENSE)
and Cargo manifest are Apache-2.0. The [README](https://github.com/dkaraush/tinyasr/blob/c2e03f26442ab2e4b9e14c3919a85eede2f86d84/README.md#license)
explicitly includes the model files and separately identifies Silero VAD
as MIT. Preserve the Apache text and notices, document modifications, and
include the original Silero MIT copyright and permission notice with the VAD.
The pinned tree has no separate Silero licence file; the README attribution
is not that notice. Upstream credits YODAS v3 (ESPnet, CC BY 3.0) as training
data and kotib.ai for the Uzbek model. Neither credit changes the model pin.
Record the original source links with the distribution. Only the release lead
adds reviewed receipts, transport proofs and signed releases.
