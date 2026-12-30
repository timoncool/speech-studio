# TinyASR CPU — unpublished inputs

Use a clean, already local clone of https://github.com/dkaraush/tinyasr at
39021c5372df3d311c9968583c60331e03ab097b (0.1.0, edition 2024).
On each native host use a clean Rust toolchain, linker and Cargo home, without
parent workspaces, config overrides or target CPU tuning. Run from the studio:

    powershell -NoProfile -File scripts/build-tinyasr.ps1 -Checkout C:\src\tinyasr -TargetDir C:\build\tinyasr-new

On Unix use pwsh and absolute local paths. Use a fresh owner-controlled
directory outside the checkout. Use a byte-exact checkout (no CRLF conversion).
The recipe compares every copied Git blob with the pinned tree, including
files marked assume-unchanged. The build uses a separate source copy so
Cargo can generate its lockfile. Archive stdout JSON (rustc -vV, Cargo version,
arguments, length and SHA-256), linker/SDK versions and source copy together.
Repeat with those same tools, host and paths. The recipe is
`cargo rustc --lib --release --offline --features c-api --crate-type cdylib --target <host> --target-dir <new>`
(default std; upstream rlib/staticlib alone are insufficient). The recipe sets
`CARGO_ENCODED_RUSTFLAGS` to the single argument `-Ctarget-cpu=x86-64` on
x86_64 or `-Ctarget-cpu=generic` on arm64. The receipt records this flag,
the native triple and SHA-256 of the pinned header and GPL text. Compare
these with the archived checkout, not just the library's filename.
Only windows x86_64 MSVC tinyasr.dll, linux x86_64 GNU libtinyasr.so and
macOS arm64 libtinyasr.dylib are candidates, each separately. Inspect dependencies,
minimum OS/libc and baseline CPU instructions; reject any unreviewed dependency.
Check all seven streaming exports against include/tinyasr.h and call
tinyasr_version() == 10 and tinyasr_load with each approved pair on target.

Data: https://github.com/TelegramMessenger/TinyASR at
7a22af6ecb5b28aab96afb92be6b528b079a4d7d, models/ (compressed pins in
audio/tinyasr.rs). Start with en-ru-uk.tzf.gz + silero_vad.onnx.gz =
35,337,796 bytes plus runtime, private staging, retained generation and
decoded memory. Verify single-member gzip and independently record decoded
length and SHA-256, INT4 languages and Silero v5/v6 compatibility. No other
weights or Speech VAD. Keep gzip as direct signed files (extract none);
decode in memory, never use archive names as paths. Use three single-role
audio units (protocol tinyasr ABI 10 variant cpu, exact host builds):
model tinyasr-<group> (int4, tinyasr/<group>.tzf.gz) requires exact mandatory
releases of tinyasr-engine (engine, library, tinyasr/{release_id}/<library>)
and tinyasr-silero (data, vad, tinyasr/silero_vad.onnx.gz). All paths are
relative to models. Reuse file IDs for identical inputs across releases.
Only request the language unit. Each approved receipt binds an engine release,
host, library pin and the decoded pair. Keep previous approvals for rollback.
Content-addressed files under .speech-generations/tinyasr are shared; a
second offline language import needs only the missing files.
Install/hold/rollback as a
complete generation via component sessions, not a catalogue rollback.

Before entering any approval: confirm GPL-3.0-or-later for code, model GPL
terms and separate Silero redistribution rights. Supply license texts,
copyright and modification notices, corresponding source archives at the
same download location (both pinned trees, model source and build inputs
as required, tool versions, scripts and any patches), and document how to
retrieve them alongside the binaries. Resolve any missing rights or source
before distribution. Recipe output is not approval. Only the lead may add
reviewed receipts, transport proofs and signed releases after native tests.
