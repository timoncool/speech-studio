# Speech Studio: база зависимостей на 28.12.2026

**SHA: `375a06a5caeefd86ddd4f0eabb58d9a779b4dd39`.** Срез четырёх lock-файлов без обновления зависимостей.
Для сравнения взят снимок от 25.12.2026 (`4f7613f21991790ab01f1b8aed1662470e9fa239`).
«Кандидат» — столбец «Новая» того снимка, не результат нового обращения к реестру.
«Принято» означает, что версия уже есть в базе, а не что её проверили во время исполнения приложения.

## Четыре графа

| Граф и источник | 25.12 | После SPE-76-OWNER | На указанном SHA | Δ к 25.12 | Состав |
|---|---:|---:|---:|---:|---|
| R · [Cargo.lock](../../Cargo.lock) | 664 | 663 | 665 | +1 | 644 registry, 14 git, 7 локальных |
| T · [desktop/src-tauri/Cargo.lock](../../desktop/src-tauri/Cargo.lock) | 848 | 847 | 847 | −1 | 825 registry, 14 git, 8 локальных |
| F · [frontend/package-lock.json](../../frontend/package-lock.json) | 281 | — | 274 | −7 | 268 с integrity, 6 inBundle |
| D · [desktop/package-lock.json](../../desktop/package-lock.json) | 12 | — | 12 | 0 | 12 с integrity |

Промежуточные 663/847 — контрольные числа задания, не повторный замер старого SHA.
Относительно них R вырос на 2, T не изменился по размеру. Это не означает одинаковую дельту пакетов:
с 25.12 в R число registry изменилось с 643 до 644, в T — с 826 до 825; в обоих число git снизилось с 15 до 14, локальных стало на один больше.

- Cargo v4: посчитаны все `[[package]]`, не только пакеты текущей платформы. В R и T разрешаются соответственно 1979 и 2893 ссылки `dependencies` с учётом квалификаторов версии. Из `speech-server` в R и оболочки в T достижимы все записи lock, включая dev/target. Это не число компилируемых пакетов.
- Общих записей по имени, версии, источнику и checksum — 664. Только в R — `nix 0.32.0` от zip, только в T — 183 записи, включая `nix 0.31.4` от zip и os_info. Состав рёбер различается: например, dev-зависимости speech-setup есть только в R. Оболочка исключена из workspace и встраивает сервер по пути.
- npm v3: подсчёт по ключам `packages` без пустого корневого ключа, с вложенными копиями и платформенными вариантами. Метка `optional: true` у 68 записей F и 11 D. Шесть встроенных пакетов F не требуют отдельных архивов. Эти числа не описывают размер установки Windows.
- Версии проектов: workspace и шесть его пакетов 0.5.0, speech-ipa-proposal 0.1.0, Rust desktop и tauri.conf.json 0.6.0, оба private npm 0.3.5. Версия npm-проекта не задаёт версию продукта.

## Прямые зависимости crates.io

Сохранены все 73 имени снимка. Теперь 68 в R и 76 в T (включая 8 только в T).
Из прежних 73 изменились 15 lock-версий; из 30 прямых npm — 13.
Изменения требований показаны стрелкой; остальные требования приведены для текущей базы.
Исходный список владельцев не перечислял E:dev для tempfile; здесь учтена фактическая декларация.
В строке одного имени объединены все его декларации. Rust-алиасов нет.

| Код | Манифест |
|---|---|
| W | [Cargo.toml](../../Cargo.toml), `[workspace.dependencies]`; → указывает наследующих |
| S | [crates/speech-server/Cargo.toml](../../crates/speech-server/Cargo.toml) |
| X | [crates/speech-text/Cargo.toml](../../crates/speech-text/Cargo.toml) |
| Y | [crates/speech-sys/Cargo.toml](../../crates/speech-sys/Cargo.toml) |
| U | [crates/speech-setup/Cargo.toml](../../crates/speech-setup/Cargo.toml) |
| E | [crates/speech-engines/Cargo.toml](../../crates/speech-engines/Cargo.toml) |
| I | [crates/speech-i18n/Cargo.toml](../../crates/speech-i18n/Cargo.toml) |
| P | [crates/speech-ipa-proposal/Cargo.toml](../../crates/speech-ipa-proposal/Cargo.toml) |
| T | [desktop/src-tauri/Cargo.toml](../../desktop/src-tauri/Cargo.toml) |

По умолчанию секция `[dependencies]`, все цели, стандартные features. Суффиксы
`:dev` и `:build` — `[dev-dependencies]` и `[build-dependencies]`; `−default` — `default-features = false`.
У libc для всех перечисленных владельцев секция `[target.'cfg(not(windows))'.dependencies]`,
у windows-sys — `[target.'cfg(windows)'.dependencies]`. У обоих владельцев windows-sys включены
`Win32_Foundation`, `Win32_Security`, `Win32_System_JobObjects`, `Win32_System_Threading`;
дополнительно у S — `Win32_System_Diagnostics_Debug`, `Win32_System_Kernel`, `Win32_System_LibraryLoader`.

Источник всех строк — `registry+https://github.com/rust-lang/crates.io-index`.
RT означает одну и ту же версию прямого ребра в R и T, T — только оболочку.
При нескольких версиях взята именно зависимость локального пакета: например, S → lopdf 0.47.0,
но pdf-extract → lopdf 0.42.0, а docx-rs → zip 8.6.0 не подменяет прямой zip 9.10.1.

| Имя | Где | Требование; features | Lock 25.12 | Lock сейчас | Кандидат 25.12 | Решение и причина |
|---|---|---|---|---|---|---|
| `anyhow` | W→S | `1` | 1.0.105 | RT 1.0.105 | 1.0.105 | Без смены: совпадает |
| `async-stream` | S | `0.3` | 0.3.6 | RT 0.3.6 | 0.3.6 | Без смены: совпадает |
| `audioadapter` | S | `5.0.0` | 5.0.0 | RT 5.0.0 | 5.0.0 | Без смены: совпадает |
| `audioadapter-buffers` | S | `5.2.0` | 5.2.0 | RT 5.2.0 | 5.2.0 | Без смены: совпадает |
| `axum` | S | `0.8; multipart` | 0.8.9 | RT 0.8.9 | 0.8.9 | Без смены: совпадает |
| `base64` | S | `0.23` | 0.23.1 | RT 0.23.1 | 0.23.1 | Без смены: совпадает |
| `blake3` | S, X | `1` | 1.8.9 | RT 1.8.9 | 1.8.9 | Без смены: совпадает |
| `chardetng` | S | `1` | 1.0.0 | RT 1.0.0 | 1.0.0 | Без смены: совпадает |
| `chrono` | S | `0.4; −default; clock, std` | 0.4.46 | RT 0.4.46 | 0.4.46 | Без смены: совпадает |
| `cpal` | S | `0.18` | 0.18.2 | RT 0.18.2 | 0.18.2 | Без смены: совпадает |
| `csv` | S | `1.4` | 1.4.0 | RT 1.4.0 | 1.4.0 | Без смены: совпадает |
| `docx-rs` | S | `0.4` | 0.4.22 | RT 0.4.22 | 0.4.22 | Без смены: совпадает |
| `ego-tree` | S | `0.11` | 0.11.1 | RT 0.11.1 | 0.11.1 | Без смены: совпадает |
| `encoding_rs` | S | `0.8` | 0.8.44 | RT 0.8.44 | 0.8.44 | Без смены: совпадает |
| `espeak-ng` | S | `0.2 → 0.4; bundled-data-{en,ru,cmn,es,pt,fr,de,it,ja,ko,ar,hi,tr,pl,uk}` | 0.2.0 | RT 0.4.0 | 0.4.0 | Принято с 15 словарями |
| `fancy-regex` | S, X | `0.20 → =0.20.2` | 0.20.2 | RT 0.20.2 | 0.22.0 | Пин: семантика ссылок и групп REX |
| `flate2` | S, U, X | `1` | 1.1.11 | RT 1.1.11 | 1.1.11 | Без смены: совпадает |
| `fluent-templates` | I, S | `0.15.1` | 0.15.1 | RT 0.15.1 | 0.15.1 | Без смены: совпадает |
| `fst` | S, X | `0.4` | 0.4.7 | RT 0.4.7 | 0.4.7 | Без смены: совпадает |
| `futures-util` | S | `0.3` | 0.3.34 | RT 0.3.34 | 0.3.34 | Без смены: совпадает |
| `hound` | S | `3` | 3.5.1 | RT 3.5.1 | 3.5.1 | Без смены: совпадает |
| `image` | S | `0.25; −default; png, jpeg` | 0.25.10 | RT 0.25.10 | 0.25.10 | Без смены: совпадает |
| `libc` | S, U, Y: не Windows | `0.2` | 0.2.191 | RT 0.2.192 | 0.2.192 | Принято в диапазоне |
| `libloading` | S | `0.9` | 0.9.1 | RT 0.9.1 | 0.9.1 | Без смены: совпадает |
| `lofty` | S | `0.25.4 → =0.25.5` | 0.25.5 | RT 0.25.5 | 0.26.0 | Пин: ложный ID3v2 внутри FLAC |
| `lopdf` | S | `0.47 → =0.47.0` | 0.47.0 | RT 0.47.0 | 0.48.0 | Пин: GoToR и вложенность закладок |
| `lzma-rust2` | S, U | `0.25 → 0.27; −default; std, optimization, xz` | 0.25.0 | RT 0.27.0 | 0.27.0 | Принято в обоих распаковщиках |
| `mime_guess` | S | `2` | 2.0.5 | RT 2.0.5 | 2.0.5 | Без смены: совпадает |
| `minisign-verify` | S | `=0.3.0 → =0.3.2` | 0.3.0 | RT 0.3.2 | 0.3.2 | Принят новый точный пин |
| `num-bigint` | S | `0.4` | 0.4.8 | RT 0.4.8 | 0.5.1 | Оставлено: общая 0.4 с dub-core |
| `num2words2-core` | S | `0.2` | транз. 0.2.0 | RT 0.2.0 | 0.3.0 (транз.) | Теперь прямая; общая 0.2 с dub-core |
| `nvml-wrapper` | S, Y | `0.13` | 0.13.0 | RT 0.13.0 | 0.13.0 | Без смены: совпадает |
| `ort` | S, X | `=2.0.0-rc.15; −default; load-dynamic, tracing, api-31, cuda` | 2.0.0-rc.15 | RT 2.0.0-rc.15 | 2.0.0-rc.15 | Без смены: совпадает |
| `pdf-extract` | S | `0.12` | 0.12.1 | RT 0.12.1 | 0.12.1 | Без смены: совпадает |
| `percent-encoding` | S | `2.3` | 2.3.2 | RT 2.3.2 | 2.3.2 | Без смены: совпадает |
| `pulldown-cmark` | S | `0.13; −default` | 0.13.6 | RT 0.13.6 | 0.13.6 | Без смены: совпадает |
| `rbook` | S | `0.7` | 0.7.13 | RT 0.7.13 | 0.7.13 | Без смены: совпадает |
| `realfft` | S | `3.5` | 3.5.1 | RT 3.5.1 | 3.5.1 | Без смены: совпадает |
| `regex` | S, X | `1` | 1.13.2 | RT 1.13.2 | 1.13.2 | Без смены: совпадает |
| `reqwest` | S, U | `0.13; −default; blocking, rustls, stream` | 0.13.5 | RT 0.13.5 | 0.13.5 | Без смены: совпадает |
| `rfd` | S, T | `0.18; −default; gtk3` | 0.18.0 | RT 0.18.0 | 0.18.0 | Без смены: совпадает |
| `roxmltree` | S | `0.21` | 0.21.2 | RT 0.21.3 | 0.21.3 | Принято в диапазоне |
| `rubato` | S | `5.0.1` | 5.1.0 | RT 5.1.1 | 5.1.1 | Принято в диапазоне |
| `rust-genai` | S | `=0.3.1; −default` | 0.3.1 | RT 0.3.1 | 0.3.1 | Без смены: совпадает |
| `safetensors` | S | `=0.8.0` | — | RT 0.8.0 | нет сведений о кандидате | Новая прямая; точный пин сервера |
| `scraper` | S | `0.29` | 0.29.0 | RT 0.29.0 | 0.29.0 | Без смены: совпадает |
| `serde` | W→E,S,U,Y,X; T | `1; derive` | 1.0.230 | RT 1.0.230 | 1.0.230 | Без смены: совпадает |
| `serde_json` | W→E,S,U,X; T | `1` | 1.0.157 | RT 1.0.157 | 1.0.157 | Без смены: совпадает |
| `sha2` | S, U, T, T:build | `0.11` | 0.11.3 | RT 0.11.3 | 0.11.3 | Без смены: совпадает |
| `subtle` | S | `2.6` | 2.6.1 | RT 2.6.1 | 2.6.1 | Без смены: совпадает |
| `sysinfo` | S, Y | `0.40` | 0.40.5 | RT 0.40.5 | 0.40.5 | Без смены: совпадает |
| `tar` | S, U | `0.4` | 0.4.46 | RT 0.4.47 | 0.4.47 | Принято в диапазоне |
| `tauri` | T | `2; features=[]` | 2.13.0 | T 2.13.1 | 2.13.1 | Принято в диапазоне |
| `tauri-build` | T:build | `2; features=[]` | 2.8.0 | T 2.8.1 | 2.8.1 | Принято в диапазоне |
| `tauri-plugin-autostart` | T | `2` | 2.7.0 | T 2.7.0 | 2.7.0 | Без смены: совпадает |
| `tauri-plugin-dialog` | T | `2` | 2.9.0 | T 2.9.0 | 2.9.0 | Без смены: совпадает |
| `tauri-plugin-global-shortcut` | T | `2` | 2.4.1 | T 2.4.1 | 2.4.1 | Без смены: совпадает |
| `tauri-plugin-opener` | T | `2` | 2.7.3 | T 2.7.3 | 2.7.3 | Без смены: совпадает |
| `tauri-plugin-single-instance` | T | `2` | 2.5.5 | T 2.5.5 | 2.5.5 | Без смены: совпадает |
| `tauri-plugin-updater` | T | `2` | 2.14.1 | T 2.14.1 | 2.14.1 | Без смены: совпадает |
| `tempfile` | S, X, E:dev, U:dev | `3` | 3.27.0 | RT 3.27.0 | 3.27.0 | Без смены: совпадает |
| `text2num` | S | `2.8` | 2.8.0 | RT 2.8.0 | 2.8.0 | Без смены: совпадает |
| `tokenizers` | S, X | `0.23; −default; onig` | 0.23.2 | RT 0.23.2 | 1.0.1 | Оставлено: 1.x без onig и get_offsets() |
| `tokio` | W→S | `1; full` | 1.54.1 | RT 1.55.0 | 1.55.0 | Принято в диапазоне |
| `tokio-stream` | S | `0.1` | 0.1.19 | RT 0.1.19 | 0.1.19 | Без смены: совпадает |
| `tower` | S | `0.5; util` | 0.5.3 | RT 0.5.3 | 0.5.3 | Без смены: совпадает |
| `tower-http` | S | `0.7; cors, fs` | 0.7.1 | RT 0.7.1 | 0.7.1 | Без смены: совпадает |
| `tracing` | W→S,U,Y | `0.1` | 0.1.44 | RT 0.1.45 | 0.1.45 | Принято в диапазоне |
| `tracing-subscriber` | W→S | `0.3; env-filter` | 0.3.23 | RT 0.3.24 | 0.3.24 | Принято в диапазоне |
| `trash` | S | `5` | 5.4.0 | RT 5.4.2 | 5.4.2 | Принято в диапазоне |
| `unicode-normalization` | S; P | `S: 0.1; P: =0.1.26` | 0.1.26 | RT 0.1.26 | 0.1.26 | Совпадает; добавлен пин P |
| `unicode-segmentation` | P | `=1.14.0` | — | RT 1.14.0 | нет сведений о кандидате | Новая прямая; точный пин P |
| `ureq` | S, U | `3.5; socks-proxy, platform-verifier` | 3.6.0 | RT 3.6.0 | 3.6.0 | Без смены: совпадает |
| `uuid` | S, X, U:dev | `1; v4` | 1.29.3 | RT 1.30.0 | 1.30.0 | Принято в диапазоне |
| `windows-sys` | S, Y: Windows | `0.61; Win32_* (см. ниже)` | 0.61.2 | RT 0.61.2 | 0.101.0 | Оставлено: другая линия FFI |
| `zip` | S, U | `9; −default; deflate` | 9.9.0 | RT 9.10.1 | 9.10.1 | Принято в диапазоне |

Числительные (PR-023): S теперь напрямую использует num2words2-core наряду с num-bigint.
Для num2words2-core в **прямой** таблице нет сведений о кандидате; 0.3.0 взята только из транзитивного приложения.
Оба пакета общие с dub-core, новых версий для этого ребра не появилось.
Ещё две новые прямые зависимости — safetensors и unicode-segmentation. Новое прямое ребро не обязательно добавляет узел.

### Локальные зависимости

Все в `[dependencies]`, без дополнительных features, без ограничения цели и без подмены имени.
Для локальных путей нет сведений о кандидате: это исходники того же SHA, не реестр.

| Пакет | Владелец → path | Lock | Решение |
|---|---|---|---|
| speech-server | T → `../../crates/speech-server` | T 0.5.0 | Встроенный сервер |
| speech-ipa-proposal | S → `../speech-ipa-proposal` | RT 0.1.0 | Новый член workspace |
| speech-text | S, E → `../speech-text` | RT 0.5.0 | Общая обработка текста |
| speech-i18n | S, X, U → `../speech-i18n` | RT 0.5.0 | Общие каталоги |
| speech-sys | S, X, U → `../speech-sys` | RT 0.5.0 | Общий системный слой |
| speech-setup | S → `../speech-setup` | RT 0.5.0 | Установка компонентов |
| speech-engines | S → `../speech-engines` | RT 0.5.0 | Общие описания движков |

## Git: точные источники в R и T

У всех 14 пакетов совпадают `rev` манифеста и разрешённый commit обоих lock:
`git+https://github.com/<репозиторий>?rev=<rev>#<rev>`. Короткие SHA в последнем столбце — ориентиры снимка,
а не новые пины. У dub-studio сравнение с 99310336 не давало основания менять ветку.

| Пакет | Где; features | RT | Репозиторий | Полный rev | Сравнение с 25.12 и решение |
|---|---|---|---|---|---|
| `acpp-server` | S, U, E; langid | 2.0.0 | timoncool/dub-studio | `7abecbd2af248395c2e968c978eb64ead89c3b30` | Без смены: 7abecbd2, не HEAD 99310336 |
| `audio-post` | S | 0.1.0 | timoncool/YuE2-Studio | `ccd4e701b5dfa3331bc09963774ba36806fc89c9` | a9924fbe → ccd4e701 по пути audio-post; не HEAD 448e6c35 |
| `drama` | S | 2.0.0 | timoncool/dub-studio | `7abecbd2af248395c2e968c978eb64ead89c3b30` | Без смены: 7abecbd2, не HEAD 99310336 |
| `dub-asr` | S, U:dev; cuda | 2.0.0 | timoncool/dub-studio | `7abecbd2af248395c2e968c978eb64ead89c3b30` | Без смены: 7abecbd2, не HEAD 99310336 |
| `dub-captions` | S | 2.0.0 | timoncool/dub-studio | `7abecbd2af248395c2e968c978eb64ead89c3b30` | Без смены: 7abecbd2, не HEAD 99310336 |
| `dub-core` | W→S (ort), X (ort), U:dev (ort), Y (без доп. флагов) | 2.0.0 | timoncool/dub-studio | `7abecbd2af248395c2e968c978eb64ead89c3b30` | 7abecbd2 вместо c0cf7621 у X,Y; единый ID, не HEAD 99310336 |
| `dub-faces` | S | 2.0.0 | timoncool/dub-studio | `7abecbd2af248395c2e968c978eb64ead89c3b30` | Без смены: 7abecbd2, не HEAD 99310336 |
| `dub-llm` | S, U; S:dev с test-support | 2.0.0 | timoncool/dub-studio | `7abecbd2af248395c2e968c978eb64ead89c3b30` | Без смены: 7abecbd2, не HEAD 99310336 |
| `dub-sep` | S | 2.0.0 | timoncool/dub-studio | `7abecbd2af248395c2e968c978eb64ead89c3b30` | Без смены: 7abecbd2, не HEAD 99310336 |
| `dub-tcpp` | S, U, E | 2.0.0 | timoncool/dub-studio | `7abecbd2af248395c2e968c978eb64ead89c3b30` | Без смены: 7abecbd2, не HEAD 99310336 |
| `dub-translate` | S | 2.0.0 | timoncool/dub-studio | `7abecbd2af248395c2e968c978eb64ead89c3b30` | Без смены: 7abecbd2, не HEAD 99310336 |
| `studio-hub-client` | S, U | 0.1.0 | timoncool/studio-hub-client | `096595d4c4b9ac07dcc5221d79aaa41b4667c36e` | 365c2b75 у U → 096595d4 как у S; единый ID |
| `uccharan` | P; =1.2.2; −default | 1.2.2 | alexeydott/uccharan | `d9ca4bc84fd3495da21cfc37f867153e277841d6` | нет сведений о кандидате; новый пин P |
| `vs-providers` | S | 2.1.0 | timoncool/videosos | `03eabb3d4dbcaa345d81ce196e9c8b7ec7264c8a` | Оставлен 03eabb3d: 6766ad65 — другая ветка |

### Обратные связи по обоим lock

- Один `dub-core 2.0.0` на 7abecbd2 в каждом графе. Старого ID c0cf7621 нет. Прямые родители: speech-server, speech-text, speech-sys, acpp-server, dub-asr, dub-captions, dub-faces, dub-llm, dub-sep, dub-translate; дополнительно speech-setup как dev в R.
- По одному `ort` и `ort-sys` версии 2.0.0-rc.15. К ort ведут speech-server, speech-text, dub-asr, dub-core, dub-faces и parakeet-rs, к ort-sys — только ort. Единственность Package ID не доказывает путь к загруженной DLL или поведение RUAccent и WeSpeaker.
- У studio-hub-client снимок различал источники 365c2b75 (setup) и 096595d4 (server). Сейчас обе ссылки ведут к одной записи 0.1.0 на 096595d4 в каждом lock; старого источника нет.
- После смены audio-post в обоих графах mp3lame-encoder 0.2.5 → 0.3.0 и mp3lame-sys 0.1.11 → 0.2.0, не 0.2.1. Это не проверка последнего буфера MP3.
- В T tauri-runtime 2.13.0 → 2.13.1, tauri-runtime-wry 2.13.0 → 2.14.0, tauri-macros и tauri-codegen 2.8.0 → 2.8.1, tauri-utils 2.11.0 → 2.11.1. При этом tauri-plugin остался 2.8.0.

## Прямые зависимости npm

F — [frontend/package.json](../../frontend/package.json), D — [desktop/package.json](../../desktop/package.json).
`prod` означает `dependencies`, `dev` — `devDependencies`. Слева от стрелки в имени — ключ установки, справа — реальный пакет.
Источник для всех строк — `https://registry.npmjs.org/` из `resolved` соответствующего lock.
У корневых деклараций нет платформенного фильтра. В D все 11 optional-вариантов CLI привязаны точно к 2.13.1.

| Ключ → пакет | Где | Требование | Lock 25.12 | Lock сейчас | Кандидат 25.12 | Решение и причина |
|---|---|---|---|---|---|---|
| `@dnd-kit/core` | F:prod | `6.3.1` | 6.3.1 | F 6.3.1 | 6.3.1 | Без смены: совпадает |
| `@dnd-kit/sortable` | F:prod | `10.0.0` | 10.0.0 | F 10.0.0 | 10.0.0 | Без смены: совпадает |
| `@dnd-kit/utilities` | F:prod | `3.2.2` | 3.2.2 | F 3.2.2 | 3.2.2 | Без смены: совпадает |
| `@tailwindcss/vite` | F:prod | `^4.3.1` | 4.3.5 | F 4.3.5 | 4.3.5 | Без смены: совпадает |
| `i18next` | F:prod | `^27.1.0` | 27.2.11 | F 27.2.17 | 27.2.17 | Принято в диапазоне |
| `lucide-react` | F:prod | `^1.49.0` | 1.89.0 | F 1.96.0 | 1.96.0 | Принято в диапазоне |
| `modern-screenshot` | F:prod | `^4.7.0` | 4.7.0 | F 4.7.0 | 4.7.0 | Без смены: совпадает |
| `motion` | F:prod | `^14.11.1 → ^15.0.3` | 14.14.0 | F 15.0.3 | 15.0.3 | Принят новый диапазон 15.x |
| `react` | F:prod | `^19.3.0` | 19.3.1 | F 19.3.1 | 19.3.1 | Без смены: совпадает |
| `react-dom` | F:prod | `^19.3.0` | 19.3.1 | F 19.3.1 | 19.3.1 | Без смены: совпадает |
| `react-i18next` | F:prod | `^18.0.1` | 18.0.3 | F 18.0.5 | 18.0.5 | Принято в диапазоне |
| `siriwave` | F:prod | `^2.4.0` | 2.4.0 | F 2.4.0 | 2.4.0 | Без смены: совпадает |
| `tailwindcss` | F:prod | `^4.3.1` | 4.3.5 | F 4.3.5 | 4.3.5 | Без смены: совпадает |
| `zustand` | F:prod | `^5.0.14` | 5.1.0 | F 5.1.1 | 5.1.1 | Принято в диапазоне |
| `@eslint/js` | F:dev | `^10.0.1` | 10.0.1 | F 10.0.1 | 10.0.1 | Без смены: совпадает |
| `@types/node` | F:dev | `^24.19.0` | 24.19.5 | F 24.19.5 | 26.6.12 | Оставлено: API Node 24, не 26 |
| `@types/react` | F:dev | `^19.3.0` | 19.3.3 | F 19.3.4 | 19.3.4 | Принято в диапазоне |
| `@types/react-dom` | F:dev | `^19.3.0` | 19.3.0 | F 19.3.0 | 19.3.0 | Без смены: совпадает |
| `@typescript/native` → `typescript` | F:dev | `npm:typescript@^7.0.2` | 7.0.2 | F 7.1.2 | 7.1.2 | Принято: входит в peer estree |
| `@vitejs/plugin-react` | F:dev | `^6.0.1` | 6.3.1 | F 6.4.0 | 6.4.0 | Принято в диапазоне |
| `eslint` | F:dev | `^10.11.0` | 10.16.0 | F 10.17.0 | 10.17.0 | Принято в диапазоне |
| `eslint-plugin-react-hooks` | F:dev | `^7.1.1` | 7.1.1 | F 7.1.1 | 7.1.1 | Без смены: совпадает |
| `eslint-plugin-react-refresh` | F:dev | `^0.5.2` | 0.5.8 | F 0.5.8 | 0.5.8 | Без смены: совпадает |
| `globals` | F:dev | `^17.6.0` | 17.15.0 | F 17.15.1 | 17.15.1 | Принято в диапазоне |
| `happy-dom` | F:dev | `^21.0.4` | 21.0.4 | F 21.0.4 | 21.0.4 | Без смены: совпадает |
| `typescript` → `@typescript/typescript6` | F:dev | `npm:@typescript/typescript6@^6.0.2` | 6.0.2 | F 6.0.2 | 6.0.2 | Оставлено: peer typescript-eslint <6.1.0 |
| `typescript-eslint` | F:dev | `^8.71.0` | 8.75.0 | F 8.77.0 | 8.77.0 | Принято в диапазоне |
| `vite` | F:dev | `^8.3.1` | 8.4.2 | F 8.4.6 | 8.4.6 | Принято в диапазоне |
| `vitest` | F:dev | `^5.0.3` | 5.1.2 | F 5.1.2 | 5.1.2 | Без смены: совпадает |
| `@tauri-apps/cli` | D:dev | `^2` | 2.12.4 | D 2.13.1 | 2.13.1 | Принято с 11 вариантами |

### Peer и алиасы

В F четыре копии @typescript-eslint/typescript-estree 8.75.0 из снимка заменены одной 8.77.0.
Её optional peer `@typescript/native` требует `npm:typescript@>=7.1.0-dev.20261009.1 || >=7.1.0-beta <7.1.0-dev`.
Старый 7.0.2 не подходил, текущий 7.1.2 подходит. Независимо от него `typescript` разрешён в
`@typescript/typescript6 6.0.2`, что удовлетворяет `>=4.8.4 <6.1.0` у typescript-eslint.
Обёртка объявляет `tsc6` и зависит от `@typescript/old → npm:typescript@^6` (6.0.3).
И native, и old объявляют `tsc`; по lock нельзя установить, какой из них запустит сборка.

В F для 58 peer-рёбер найдены подходящие версии, ещё 30 отсутствующих помечены optional.
Неразрешённых обязательных peer по lock не найдено. В D peer-рёбер нет.

| Родитель F | Отсутствующие optional peer |
|---|---|
| @typescript-eslint/typescript-estree | tsrs |
| @vitejs/plugin-react | @rolldown/plugin-babel, babel-plugin-react-compiler, oxc-transform-react |
| @vitest/mocker | msw |
| framer-motion, motion | remix у каждого |
| vite | @vitejs/devtools, esbuild, less, sass, sass-embedded, stylus, sugarss, terser, tsx, yaml |
| vitest | @edge-runtime/vm, @opentelemetry/api, @vitest/browser-playwright, @vitest/browser-preview, @vitest/browser-webdriverio, @vitest/coverage-istanbul, @vitest/coverage-v8, @vitest/ui, jsdom |
| ws | bufferutil, utf-8-validate |
| zustand | immer, use-sync-external-store |

### Отозванные и неподдерживаемые пакеты

- **Yanked по снимку:** owned_ttf_parser 0.25.1 больше нет в R и T. Теперь dub-captions → ab_glyph 0.2.33 (было 0.2.32) → owned_ttf_parser 0.25.3.
- **Без поддержки:** другой пакет, ttf-parser 0.25.1 (RUSTSEC-2026-0192), остался в обоих lock через owned_ttf_parser и lopdf 0.42.0. Это не сообщение о подтверждённой уязвимости.
- В обоих npm lock нет поля deprecated с предупреждением. Новые отзывы, состояние реестров и содержимое архивов по сети не проверялись.

## Как воспроизвести проверку

Проба в чистом отдельном worktree на Windows, команды из корня. До npm проверены каталоги от корня диска
до worktree, frontend и desktop: без ReparsePoint, каталогов node_modules и dist не было.
Для повтора нужен такой же изолированный checkout: npm ci удаляет дерево установки.
Нужны локальные кэши Cargo (включая git) и npm для целевой платформы.
Не заменять недостающие архивы другими версиями. Сверять R/T и F/D попарно на одном SHA,
без одновременной перезаписи lock другими задачами.

| Локальная проба | Код | Результат |
|---|---:|---|
| `rustc --version` | 0 | rustc 1.100.0 (0ef1bc386 2026-11-09) |
| `cargo --version` | 0 | cargo 1.100.0 (3acc79c0c 2026-11-05) |
| `node --version` | 0 | v24.22.3 |
| `npm.cmd --version` | 0 | 11.19.1 |
| `cargo tree --locked --offline --manifest-path Cargo.toml --depth 0` | 0 | 7 членов workspace |
| `cargo tree --locked --offline --manifest-path desktop/src-tauri/Cargo.toml --depth 0` | 0 | speech-studio-desktop 0.6.0 |

CI задаёт stable MSVC и Node 24, macOS — stable и Node 24, без фиксации патча.
Rust/Cargo 1.101.0 — ориентир stable из снимка, не результат локального запуска.
Отдельная сверка main с Node 24.24.0 / npm 11.21.3 этой пробой не покрыта. Node 26 и npm 12 не использовались.

### Приёмка на хосте

Ниже порядок отдельных проверок, **не результаты прогона**. Первые четыре команды проверяют обратные деревья
для целевой платформы, затем собираются workspace и интерфейс. Обычная сборка Tauri без
`SPEECH_STANDALONE_STAGING` требует `frontend/dist` из той же рабочей копии
(`tsc -b && vite build`), не готовый каталог из другого checkout.

```powershell
cargo tree --locked --offline --manifest-path Cargo.toml -i dub-core
cargo tree --locked --offline --manifest-path desktop/src-tauri/Cargo.toml -i dub-core
cargo tree --locked --offline --manifest-path Cargo.toml -i ort
cargo tree --locked --offline --manifest-path desktop/src-tauri/Cargo.toml -i ort
cargo build --locked --offline --target-dir F:/AI/hf-work/speech-targets/jobs --workspace
npm.cmd --prefix frontend ci --offline --no-audit --no-fund
npm.cmd --prefix desktop ci --offline --no-audit --no-fund
npm.cmd --prefix frontend run build
cargo build --locked --offline --target-dir F:/AI/hf-work/speech-targets/jobs --manifest-path desktop/src-tauri/Cargo.toml
git diff --exit-code -- Cargo.lock desktop/src-tauri/Cargo.lock frontend/package-lock.json desktop/package-lock.json
```

Критерий: код 0 у каждой команды и пустой diff всех четырёх lock после обеих сборок.
До этого полнота offline-кэша и неизменность lock после сборок не доказаны.
Даже успешная проверка Windows не подтверждает кэш или работоспособность других ОС и архитектур.
