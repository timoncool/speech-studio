# Транзитивные зависимости Rust: сверка на 28.12.2026

База проверки: `d8015f4b1556e7e01674c46639ce06566fa41bc5`. R — [workspace](../../Cargo.lock), T — [desktop](../../desktop/src-tauri/Cargo.lock). **Lock-файлы оставлены без изменений**: нет согласованного перечня замен Package ID и адресных команд пересчёта. Ниже — предложения, а не результат обновления.

Исходник: приложение Rust к `2026-12-25-deps.md` (SHA-256 `e81efda75269095cb28fa85a6f9ee4abfc8811167446ef52a343c88bbdd32308`, база `4f7613f21991790ab01f1b8aed1662470e9fa239`), его `rows.json` и секция `rs` в `snapshot.json`. Сопоставлены строки по имени, исходной версии и пределу, с объединением совпавших R и T. Это 195 RT и 51 T, а не 246 разных имён. В обеих сборках сохранилась соответствующая ветвь каждой исходной строки своего графа; смена ID показана отдельно.

| Состояние исходных строк | R | T (= все строки) |
| --- | ---: | ---: |
| Уже на новой версии среза | 27 | 32 |
| Обновлена частично: mp3lame-sys | 1 | 1 |
| Не менялись, предел выше закреплённой версии | 32 | 45 |
| Не менялись, ограничены родителем | 135 | 168 |
| Всего | 195 | 246 |

## Как читать сверку

- Для каждой записи взяты все обратные рёбра из секций `dependencies` соответствующего полного lock с учётом квалификаторов версии и источника. Диапазоны и условия — из записей локального sparse-индекса **версии родителя** и манифестов git/path. Для всех 644/825 реестровых ID в R/T есть локальные архивы, поля checksum совпали с индексом; признака yanked у этих ID нет. Байты архивов заново не хешировались.
- Имя слева и версия в R или T задают фактический `имя@версия` из `registry+https://github.com/rust-lang/crates.io-index`. Прочерк — нет именно этой ветви. Например, T-строка nix 0.31.4 не описывает 0.32.0 в R. Родители без префикса относятся ко всем графам строки, `R:` и `T:` — только к одному. У git после # дан префикс ревизии из lock; `speech-*` — локальные пакеты.
- У родителя после ID стоит требование Cargo. Знак × перед ним указывает, **кто не пускает версию из столбца «Новая»**. Через `/` перечислены подходящие декларации одного родителя. В скобках — target (выражение внутри cfg или triple), build, opt (необязательная зависимость; после двоеточия — объявленные переключатели), !default, +запрошенные features и as для alias. Для фонем указаны 15 языков проекта. Это условия рёбер, не утверждение об активации всех features или сборке всех платформ.
- «Было» — предел 25.12, «Новая» — опубликованный кандидат **того среза**; ∅ — нет его файла .crate в проверенном локальном кэше (76 строк). «Предел» — наибольшая версия до этого кандидата включительно по пересечению нынешних входящих требований. У RT результат одинаков для R и T. Предел не гарантирует разрешения новых дочерних зависимостей. У всех 45 неизменённых строк с повышенным пределом архив самого предельного кандидата есть. Из 54 первоначально допускавших повышение 9 уже исполнены; ещё 24 строки сдвинулись после смены родителей.
- «Предложить» — рассмотреть только переход из R/T к пределу в указанных графах. «Удержать» — не менять без смены отмеченного родителя. Если обновление требует связанного пакета или не хватает кэша, это указано в решении. Ни более поздние версии, ни иные кандидаты взамен отсутствующих не выбраны.

## Точечные предложения и ограничения

1. Для `cc 1.16.0` нужен `find-msvc-tools ^0.1.18`; для `ctor 1.0.15` — `link-section ^0.19.5` (включая UEFI); для `zune-jpeg 0.5.19` — `zune-core ^0.5.6`. У `google-cloud-gax 1.16.0` нижняя граница `google-cloud-wkt ^1.12.0`. Проверять такие пары вместе.
2. `thiserror 2.0.24` требует `thiserror-impl =2.0.24`, не отделять макрос от родителя и не трогать 1.0.69. В локальном кэше есть и 2.0.25 обоих пакетов — вне среза. `aws-lc-rs 1.20.0` меняет требование non-fips к `aws-lc-sys` на `^0.48.0`; у `moxcms 0.8.2` меняется ветка `pxfm` на `^0.2.1`. Эти переходы требуют отдельной сверки дочернего графа, а не принудительной замены sys или pxfm. Для pxfm нет архива 0.2.4.
3. **Неполный offline-кэш.** Нет `mp3lame-sys-0.2.1.crate`, хотя новый encoder допускает этот патч. Для `jni 0.22.5` отсутствуют `jni-macros =0.22.5` и Windows-ветка `windows-link ^0.100` (0.101 не подходит). Для `google-cloud-auth 1.20.0` нет `jsonwebtoken ^12` при сохранении опционального ребра из lock; также нужны `base16ct ^1.0.0` и `google-cloud-gax ^1.16.0`. Не считать эти предложения воспроизводимыми офлайн. Наличие остальных архивов само по себе не проверяет весь будущий граф.
4. **Уже выполнено.** `dub-captions → ab_glyph 0.2.33 → owned_ttf_parser 0.25.3` убрало отозванную 0.25.1. Другой пакет, `ttf-parser 0.25.1`, нужен и `lopdf 0.42.0`, и `owned_ttf_parser 0.25.3` по `^0.25.1`. [RUSTSEC-2026-0192](https://rustsec.org/advisories/RUSTSEC-2026-0192) — отсутствие поддержки, не yanked и не заключение об уязвимости. У eSpeak 0.4 сменились 15 словарей и фонемы; у audio-post — обе ступени LAME. В Wasm общая группа сменилась согласованно: например, `wasm-bindgen-futures 0.4.81` требует `js-sys =0.3.108` и `wasm-bindgen =0.2.131`.

## 246 исходных строк

### С повышением в исходных диапазонах (1–54)

| № | Граф | Исходный ID | Было | Новая | R | T | Предел | Решение | Непосредственные родители и требования |
| ---: | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| 1 | RT | `ab_glyph@0.2.32` | 0.2.33 | 0.2.33 | 0.2.33 | 0.2.33 | 0.2.33 | Шрифты: исполнено | `dub-captions@2.0.0#7abecbd2 ^0.2` |
| 2 | T | `async-io@2.6.0` | 2.7.0 | 2.7.0 | — | 2.6.0 | 2.7.0 | Предложить | `async-process@2.6.0 ^2.3.0`<br>`async-signal@0.2.15 ^2.0.0 [unix]`<br>`zbus@5.19.0 ^2.3.2 [opt:async-io,default,vsock]` |
| 3 | RT | `autocfg@1.5.1` | 1.5.2 | 1.5.2 | 1.5.1 | 1.5.1 | 1.5.2 | Предложить | `bigdecimal@0.4.11 ^1 [build]`<br>`eyre@0.6.14 ^1.0 [build]`<br>`indexmap@1.9.3 ^1 [build]`<br>`matrixmultiply@0.3.11 ^1 [build]`<br>`num-traits@0.2.19 ^1 [build]`<br>T: `async-io@2.6.0 ^1 [build]`<br>T: `memoffset@0.9.1 ^1 [build]` |
| 4 | RT | `aws-lc-rs@1.19.0` | 1.20.0 | 1.20.0 | 1.19.0 | 1.19.0 | 1.20.0 | Вместе с aws-lc-sys | `google-cloud-auth@1.19.0 ^1.17.0 [opt:default-idtoken-backend; !default]`<br>`jsonwebtoken@11.1.0 ^1.15.0 [opt:aws_lc_rs]`<br>`quinn-proto@0.11.19 ^1.9 [opt:aws-lc-rs,aws-lc-rs-fips,rustls-aws-lc-rs; !default]`<br>`rustls-webpki@0.103.17 ^1.18 [opt:aws-lc-rs,aws-lc-rs-fips,aws-lc-rs-unstable; !default]`<br>`rustls@0.23.48 ^1.18 [opt:aws_lc_rs; !default]` |
| 5 | RT | `block-buffer@0.12.2` | 0.12.3 | 0.12.3 | 0.12.2 | 0.12.2 | 0.12.3 | Предложить | `digest@0.11.3 ^0.12 [opt:block-api]` |
| 6 | T | `brotli@9.1.5` | 9.1.6 | 9.1.6 | — | 9.1.5 | 9.1.6 | Предложить | `tauri-codegen@2.8.1 ^9 [opt:compression; !default; +std]`<br>`tauri-utils@2.11.1 ^9 [opt:compression; !default; +std]` |
| 7 | T | `cargo-platform@0.3.3` | 0.3.5 | 0.3.5 | — | 0.3.3 | 0.3.5 | Предложить | `cargo_metadata@0.23.1 ^0.3.0` |
| 8 | RT | `cc@1.13.0` | 1.16.0 | 1.16.0 | 1.13.0 | 1.13.0 | 1.16.0 | Вместе с find-msvc-tools | `aws-lc-sys@0.47.0 ^1.2.41 [build; +parallel]`<br>`blake3@1.8.9 ^1.1.12 [build]`<br>`cmake@0.1.58 ^1.2.46`<br>`iana-time-zone-haiku@0.1.2 ^1.0.79 [build]`<br>`mp3lame-sys@0.2.0 ^1.0.77 [build]`<br>`onig_sys@69.9.3 ^1.0 [build]`<br>`ring@0.17.14 ^1.2.8 [build; !default]`<br>T: `embed-resource@3.0.12 ^1.2`<br>T: `objc2-exception-helper@0.1.1 ^1.0.80 [build]`<br>T: `vswhom-sys@0.1.3 ^1.0 [build; target_os = windows]` |
| 9 | RT | `cipher@0.5.2` | 0.5.3 | 0.5.3 | 0.5.2 | 0.5.2 | 0.5.3 | Предложить | `aes@0.9.4 ^0.5`<br>`cbc@0.2.1 ^0.5.2`<br>`ecb@0.2.1 ^0.5` |
| 10 | T | `cookie@0.18.3` | 0.18.4 | 0.18.4 | — | 0.18.3 | 0.18.4 | Предложить | `tauri-runtime@2.13.1 ^0.18`<br>`tauri@2.13.1 ^0.18`<br>`wry@0.58.2 ^0.18` |
| 11 | T | `ctor@1.0.14` | 1.0.15 | 1.0.15 | — | 1.0.14 | 1.0.15 | Вместе с link-section | `tauri-utils@2.11.1 ^1.0 [!default]` |
| 12 | T | `dom_query@0.30.0` | 0.30.1 | 0.30.1 | — | 0.30.0 | 0.30.1 | Предложить | `tauri-utils@2.11.1 ^0.30 [opt:html-manipulation-2; !default]`<br>`wry@0.58.2 ^0.30.0 [target_os = android; !default]` |
| 13 | T | `erased-serde@0.4.11` | 0.4.12 | 0.4.12 | — | 0.4.11 | 0.4.12 | Предложить | `serde-untagged@0.1.9 ^0.4.2 [!default; +alloc]` |
| 14 | T | `field-offset@0.3.6` | 0.3.7 | 0.3.7 | — | 0.3.6 | 0.3.7 | Предложить | `gtk@0.19.0 ^0.3` |
| 15 | RT | `find-msvc-tools@0.1.17` | 0.1.18 | 0.1.18 | 0.1.17 | 0.1.17 | 0.1.18 | Предложить | `cc@1.13.0 ^0.1.17` |
| 16 | RT | `fraction@0.17.0` | 0.17.1 | 0.17.1 | 0.17.0 | 0.17.0 | 0.17.1 | Предложить | `jsonschema-value@0.58.6 ^0.17 [!default; +with-bigint]`<br>`jsonschema@0.58.6 ^0.17 [!default; +with-bigint]` |
| 17 | RT | `google-cloud-auth@1.19.0` | 1.20.0 | 1.20.0 | 1.19.0 | 1.19.0 | 1.20.0 | Стоп: нет jsonwebtoken 12 | `rust-genai@0.3.1 ^1.3` |
| 18 | RT | `google-cloud-gax@1.15.0` | 1.16.0 | 1.16.0 | 1.15.0 | 1.15.0 | 1.16.0 | Вместе с google-cloud-wkt | `google-cloud-auth@1.19.0 ^1.15.0 [!default]` |
| 19 | RT | `google-cloud-wkt@1.11.0` | 1.12.0 | 1.12.0 | 1.11.0 | 1.11.0 | 1.12.0 | Предложить | `google-cloud-gax@1.15.0 ^1.8.0 [!default; as wkt]`<br>`google-cloud-rpc@1.6.0 ^1.6.0 [!default; as wkt]` |
| 20 | RT | `httpdate@1.0.3` | 1.0.4 | 1.0.4 | 1.0.3 | 1.0.3 | 1.0.4 | Предложить | `hyper@1.13.1 ^1.0 [opt:server]`<br>`rust-genai@0.3.1 ^1.0`<br>`tower-http@0.7.1 ^1.0 [opt:fs]` |
| 21 | RT | `hyper-rustls@0.27.10` | 0.27.11 | 0.27.11 | 0.27.10 | 0.27.10 | 0.27.11 | Предложить | `reqwest@0.12.28 ^0.27.0 [not(target_arch = wasm32); opt:__rustls; !default; +http1,tls12]`<br>`reqwest@0.13.5 ^0.27.0 [not(all(target_arch = wasm32, any(target_os = unknown, target_os = none))); opt:__rustls; !default; +http1,tls12]` |
| 22 | RT | `indexmap@2.14.2` | 2.15.0 | 2.15.0 | 2.14.2 | 2.14.2 | 2.15.0 | Предложить | `lopdf@0.42.0 ^2.2.3`<br>`lopdf@0.47.0 ^2.14`<br>`rbook@0.7.13 ^2.14.2`<br>`serde_json@1.0.157 ^2.2.3 [opt:preserve_order; !default]`<br>`serde_with@3.25.0 ^2.0 [opt:indexmap_2; !default; +serde; as indexmap_2]`<br>`toml_edit@0.25.21+spec-1.1.0 ^2.13.0 [+std]`<br>`toml@1.2.3+spec-1.1.0 ^2.13.0 [opt:preserve_order; !default]`<br>`zip@8.6.0 ^2`<br>`zip@9.10.1 ^2`<br>T: `plist@1.10.5 ^2.14.0` |
| 23 | RT | `jni@0.22.4` | 0.22.5 | 0.22.5 | 0.22.4 | 0.22.4 | 0.22.5 | Стоп: нет macros и windows-link 0.100 | `cpal@0.18.2 ^0.22 [target_os = android]`<br>`rustls-platform-verifier@0.7.1 ^0.22 [target_os = android; !default] / ^0.22.4 [opt:docsrs; !default]` |
| 24 | RT | `jobserver@0.1.35` | 0.1.36 | 0.1.36 | 0.1.35 | 0.1.35 | 0.1.36 | Предложить | `cc@1.13.0 ^0.1.32 [opt:parallel; !default]` |
| 25 | T | `link-section@0.19.4` | 0.19.5 | 0.19.5 | — | 0.19.4 | 0.19.5 | Предложить | `ctor@1.0.14 ^0.19.4 [target_os = uefi; !default] / ^0.19.4 [opt:priority; !default]` |
| 26 | RT | `mio@1.2.5` | 1.2.6 | 1.2.6 | 1.2.5 | 1.2.5 | 1.2.6 | Предложить | `tokio@1.55.0 ^1.2.5 [opt:io-uring,net,process,signal; !default] / ^1.2.5 [all(tokio_unstable, target_os = linux); opt:io-uring,net,process,signal; !default; +os-poll,os-ext]` |
| 27 | RT | `moxcms@0.8.1` | 0.8.2 | 0.9.3 ∅ | 0.8.1 | 0.8.1 | 0.8.2 | Только 0.8 + смена pxfm | `image@0.25.10 ×^0.8.0` |
| 28 | T | `muda@0.22.2` | 0.22.3 | 0.22.3 | — | 0.22.2 | 0.22.3 | Предложить | `tauri@2.13.1 ^0.22 [any(target_os = linux, target_os = dragonfly, target_os = freebsd, target_os = openbsd, target_os = netbsd, target_os = windows, target_os = macos); !default; +serde,gtk3]`<br>`tray-icon@0.27.0 ^0.22 [!default]` |
| 29 | T | `ordered-stream@0.2.0` | 0.2.1 | 0.2.1 | — | 0.2.0 | 0.2.1 | Предложить | `zbus@5.19.0 ^0.2` |
| 30 | RT | `owned_ttf_parser@0.25.1` | 0.25.3 | 0.25.3 | 0.25.3 | 0.25.3 | 0.25.3 | Шрифты: 0.25.1 yanked | `ab_glyph@0.2.33 ^0.25.3 [!default]` |
| 31 | RT | `pastey@0.2.3` | 0.2.4 | 0.2.4 | 0.2.3 | 0.2.3 | 0.2.4 | Предложить | `macro_rules_attribute@0.2.3 ^0.2.3` |
| 32 | T | `plist@1.10.5` | 1.11.0 | 1.11.0 | — | 1.10.5 | 1.11.0 | Предложить | `tauri-codegen@2.8.1 ^1 [target_os = macos]`<br>`tauri-plugin@2.8.0 ^1 [target_os = macos; opt:build]`<br>`tauri-utils@2.11.1 ^1`<br>`tauri@2.13.1 ^1 [target_os = macos]` |
| 33 | RT | `rangemap@1.9.0` | 1.10.0 | 1.10.0 | 1.9.0 | 1.9.0 | 1.10.0 | Предложить | `lopdf@0.42.0 ^1.5`<br>`lopdf@0.47.0 ^1.7` |
| 34 | RT | `rustc-hash@2.1.4` | 2.1.5 | 2.1.5 | 2.1.4 | 2.1.4 | 2.1.5 | Предложить | `fluent-bundle@0.16.0 ^2.1`<br>`quinn-proto@0.11.19 ^2`<br>`quinn@0.11.12 ^2`<br>`selectors@0.41.0 ^2.1.1`<br>`type-map@0.5.1 ^2` |
| 35 | RT | `rustix@1.1.6` | 1.1.7 | 1.1.7 | 1.1.6 | 1.1.6 | 1.1.7 | Предложить | `tempfile@3.27.0 ^1.1.4 [any(unix, target_os = wasi); +fs]`<br>`xattr@1.7.0 ^1.1.6 [any(target_os = android, target_os = linux, target_os = macos, target_os = hurd); !default; +fs,std]`<br>T: `async-io@2.6.0 ^1.0.7 [!default; +fs,net,std]`<br>T: `async-process@2.6.0 ^1.0 [unix; !default; +std,fs,process]`<br>T: `async-signal@0.2.15 ^1.0.7 [unix; !default; +process,std]`<br>T: `gethostname@1.1.0 ^1.0.3 [not(windows); !default; +system]`<br>T: `polling@3.12.0 ^1.0.5 [any(unix, target_os = fuchsia, target_os = vxworks); !default; +event,fs,pipe,process,std,time]`<br>T: `x11rb@0.13.2 ^1.0 [!default; +std,event,fs,net,system]`<br>T: `zbus@5.19.0 ^1.1.2 [unix; !default; +net,process,std]` |
| 36 | RT | `rustls@0.23.48` | 0.23.49 | 0.23.49 | 0.23.48 | 0.23.48 | 0.23.49 | Предложить | `google-cloud-auth@1.19.0 ^0.23.38 [!default; +logging,std,tls12]`<br>`hyper-rustls@0.27.10 ^0.23 [!default]`<br>`quinn-proto@0.11.19 ^0.23.5 [opt:rustls-aws-lc-rs,rustls-ring; !default; +std]`<br>`quinn@0.11.12 ^0.23.5 [opt:__rustls-post-quantum-test,rustls-aws-lc-rs,rustls-aws-lc-rs-fips,rustls-ring; !default; +std]`<br>`reqwest@0.12.28 ^0.23.4 [not(target_arch = wasm32); opt:__rustls; !default; +std,tls12]`<br>`reqwest@0.13.5 ^0.23.4 [not(all(target_arch = wasm32, any(target_os = unknown, target_os = none))); opt:__rustls,default-tls,http3; !default; +std,tls12]`<br>`rustls-platform-verifier@0.7.1 ^0.23.27 [!default; +std]`<br>`tokio-rustls@0.26.6 ^0.23.27 [!default; +std]`<br>`tokio-tungstenite@0.28.0 ^0.23.0 [opt:__rustls-tls; !default]`<br>`tungstenite@0.28.0 ^0.23.0 [opt:__rustls-tls; !default; +std]`<br>`ureq@3.6.0 ^0.23.48 [opt:default,rustls-no-provider; !default; +logging,std,tls12]`<br>T: `tauri-plugin-updater@2.14.1 ^0.23 [opt:rustls-tls; !default; +ring]` |
| 37 | RT | `siphasher@1.0.5` | 1.0.6 | 1.0.6 | 1.0.5 | 1.0.5 | 1.0.6 | Предложить | `phf_shared@0.13.1 ^1.0`<br>`phf_shared@0.14.0 ^1.0` |
| 38 | RT | `smallvec@1.16.6` | 1.16.7 | 2.0.0 ∅ | 1.16.6 | 1.16.6 | 1.16.7 | Только ветка 1.x | `cfg-expr@0.20.11 ×^1.15`<br>`cssparser@0.38.0 ×^1.0`<br>`docx-rs@0.4.22 ×^1.15`<br>`fluent-bundle@0.16.0 ×^1.13`<br>`hyper@1.13.1 ×^1.12 [opt:client,server; +const_generics,const_new]`<br>`icu_normalizer@2.4.0 ×^1.10.0 [!default]`<br>`idna@1.1.0 ×^1.13.1 [+const_generics]`<br>`ort@2.0.0-rc.15 ×^1.15 [!default; +const_generics]`<br>`parking_lot_core@0.9.12 ×^1.6.1`<br>`selectors@0.41.0 ×^1.0`<br>`tracing-subscriber@0.3.24 ×^1.9.0 [opt:default]`<br>`unicode-normalization-alignments@0.1.12 ×^1.0`<br>T: `gio@0.22.11 ×^1`<br>T: `glib@0.22.11 ×^1.15 [+union,const_generics,const_new]` |
| 39 | RT | `socket2@0.6.5` | 0.6.7 | 0.6.7 | 0.6.5 | 0.6.5 | 0.6.7 | Предложить | `hyper-util@0.1.22 ^0.6 [not(any(target_family = wasm, target_os = fuchsia)); opt:client-legacy; +all]`<br>`quinn-udp@0.5.16 >=0.5, <0.7 [not(all(target_family = wasm, target_os = unknown))]`<br>`quinn@0.11.12 >=0.5, <0.7 [not(all(target_family = wasm, target_os = unknown))]`<br>`tokio@1.55.0 ^0.6.3 [any(not(target_family = wasm), target_os = emscripten, all(target_os = wasi, not(target_env = p1))); opt:net; +all]` |
| 40 | T | `tauri-codegen@2.8.0` | 2.8.1 | 2.8.1 | — | 2.8.1 | 2.8.1 | Tauri: исполнено | `tauri-macros@2.8.1 ~2.8.1` |
| 41 | T | `tauri-macros@2.8.0` | 2.8.1 | 2.8.1 | — | 2.8.1 | 2.8.1 | Tauri: исполнено | `tauri@2.13.1 ~2.8.1` |
| 42 | T | `tauri-plugin@2.8.0` | 2.8.1 | 2.8.1 | — | 2.8.0 | 2.8.1 | Отдельно от tauri-build | `tauri-plugin-autostart@2.7.0 ^2.7.1 [build; +build]`<br>`tauri-plugin-dialog@2.9.0 ^2.8 [build; +build]`<br>`tauri-plugin-fs@2.8.0 ^2.8 [build; +build]`<br>`tauri-plugin-global-shortcut@2.4.1 ^2.7.1 [build; +build]`<br>`tauri-plugin-opener@2.7.3 ^2.7.1 [build; +build]`<br>`tauri-plugin-updater@2.14.1 ^2.7.1 [build; +build]` |
| 43 | T | `tauri-runtime@2.13.0` | 2.13.1 | 2.13.1 | — | 2.13.1 | 2.13.1 | Tauri: исполнено | `tauri-runtime-wry@2.14.0 ~2.13.1`<br>`tauri@2.13.1 ~2.13.1` |
| 44 | T | `tauri-utils@2.11.0` | 2.11.1 | 2.11.1 | — | 2.11.1 | 2.11.1 | Tauri: исполнено | `tauri-build@2.8.1 ~2.11.1 [+build-2,resources]`<br>`tauri-codegen@2.8.1 ~2.11.1 [+build-2]`<br>`tauri-macros@2.8.1 ~2.11.1`<br>`tauri-plugin-fs@2.8.0 ^2.11 [build]`<br>`tauri-plugin@2.8.0 ~2.11.0 [opt:build; +build-2]`<br>`tauri-runtime-wry@2.14.0 ~2.11.1`<br>`tauri-runtime@2.13.1 ~2.11.1`<br>`tauri@2.13.1 ~2.11.1 [+resources] / ~2.11.1 [build; +build-2]` |
| 45 | RT | `thiserror@2.0.21` | 2.0.24 | 2.0.24 | 2.0.21 | 2.0.21 | 2.0.24 | Вместе с thiserror-impl | `acpp-server@2.0.0#7abecbd2 ^2`<br>`docx-rs@0.4.22 ^2.0`<br>`drama@2.0.0#7abecbd2 ^2`<br>`dub-asr@2.0.0#7abecbd2 ^2`<br>`dub-captions@2.0.0#7abecbd2 ^2`<br>`dub-faces@2.0.0#7abecbd2 ^2`<br>`dub-llm@2.0.0#7abecbd2 ^2`<br>`dub-sep@2.0.0#7abecbd2 ^2`<br>`dub-translate@2.0.0#7abecbd2 ^2`<br>`fluent-syntax@0.12.0 ^2.0`<br>`fluent-templates@0.15.1 ^2`<br>`google-cloud-auth@1.19.0 ^2.0.12 [!default]`<br>`google-cloud-gax@1.15.0 ^2.0.12 [!default]`<br>`google-cloud-wkt@1.11.0 ^2.0.12 [!default]`<br>`jni@0.22.4 ^2`<br>`lopdf@0.42.0 ^2.0.3`<br>`lopdf@0.47.0 ^2.0`<br>`quinn-proto@0.11.19 ^2.0.3`<br>`quinn@0.11.12 ^2.0.3`<br>`rbook@0.7.13 ^2.0.21`<br>`rust-genai@0.3.1 ^2.0`<br>`tokenizers@0.23.2 ^2`<br>`tungstenite@0.28.0 ^2.0.7`<br>`vs-providers@2.1.0#03eabb3d ^2`<br>T: `auto-launch@0.6.1 ^2`<br>T: `cargo_metadata@0.23.1 ^2.0.12`<br>T: `global-hotkey@0.8.0 ^2`<br>T: `json-patch@5.0.0 ^2`<br>T: `muda@0.22.2 ^2`<br>T: `osakit@0.3.1 ^2`<br>T: `redox_users@0.5.3 ^2.0`<br>T: `smappservice-rs@0.1.3 ^2.0.12`<br>T: `tauri-codegen@2.8.1 ^2`<br>T: `tauri-plugin-autostart@2.7.0 ^2`<br>T: `tauri-plugin-dialog@2.9.0 ^2`<br>T: `tauri-plugin-fs@2.8.0 ^2`<br>T: `tauri-plugin-global-shortcut@2.4.1 ^2`<br>T: `tauri-plugin-opener@2.7.3 ^2`<br>T: `tauri-plugin-single-instance@2.5.5 ^2`<br>T: `tauri-plugin-updater@2.14.1 ^2`<br>T: `tauri-runtime@2.13.1 ^2`<br>T: `tauri-utils@2.11.1 ^2`<br>T: `tauri@2.13.1 ^2`<br>T: `tray-icon@0.27.0 ^2`<br>T: `webview2-com-sys@0.39.1 ^2 [build]`<br>T: `wry@0.58.2 ^2.0` |
| 46 | RT | `toml_edit@0.25.21+spec-1.1.0` | 0.25.22+spec-1.1.0 | 0.25.22+spec-1.1.0 | 0.25.21+spec-1.1.0 | 0.25.21+spec-1.1.0 | 0.25.22+spec-1.1.0 | Предложить | `proc-macro-crate@3.5.0 ^0.25.0 [!default; +parse]` |
| 47 | RT | `tracing-attributes@0.1.31` | 0.1.32 | 0.1.32 | 0.1.32 | 0.1.32 | 0.1.32 | Tracing: исполнено | `tracing@0.1.45 ^0.1.32 [opt:attributes]` |
| 48 | RT | `tracing-core@0.1.36` | 0.1.37 | 0.1.37 | 0.1.36 | 0.1.36 | 0.1.37 | Предложить | `tracing-log@0.2.0 ^0.1.28`<br>`tracing-subscriber@0.3.24 ^0.1.35 [!default]`<br>`tracing@0.1.45 ^0.1.36 [!default]` |
| 49 | RT | `version-compare@0.2.1` | 0.2.2 | 0.2.2 | 0.2.1 | 0.2.1 | 0.2.2 | Предложить | `system-deps@9.0.1 ^0.2`<br>T: `system-deps@7.0.8 ^0.2` |
| 50 | RT | `wasm-bindgen-futures@0.4.80` | 0.4.81 | 0.4.81 | 0.4.81 | 0.4.81 | 0.4.81 | Wasm: исполнено | `reqwest@0.12.28 ^0.4.18 [target_arch = wasm32]`<br>`reqwest@0.13.5 ^0.4.18 [all(target_arch = wasm32, any(target_os = unknown, target_os = none))]`<br>`rfd@0.18.0 ^0.4.19 [target_family = wasm]`<br>`wasm-streams@0.4.2 ^0.4.45`<br>`wasm-streams@0.5.0 ^0.4.58` |
| 51 | RT | `web-sys@0.3.107` | 0.3.108 | 0.3.108 | 0.3.108 | 0.3.108 | 0.3.108 | Wasm: исполнено | `cpal@0.18.2 ^0.3 [all(target_arch = wasm32, target_os = unknown); +AudioContext,AudioContextOptions,AudioBuffer,AudioBufferSourceNode,AudioNode,AudioDestinationNode,Window,AudioContextState]`<br>`reqwest@0.12.28 ^0.3.28 [target_arch = wasm32; +AbortController,AbortSignal,Headers,Request,RequestInit,RequestMode,Response,Window,FormData,Blob,BlobPropertyBag,ServiceWorkerGlobalScope,RequestCredentials,File,ReadableStream,RequestCache]`<br>`reqwest@0.13.5 ^0.3.28 [all(target_arch = wasm32, any(target_os = unknown, target_os = none)); +AbortController,AbortSignal,Headers,Request,RequestInit,RequestMode,Response,Window,FormData,Blob,BlobPropertyBag,ServiceWorkerGlobalScope,RequestCredentials,File,ReadableStream,ReferrerPolicy,RequestCache]`<br>`rfd@0.18.0 ^0.3.46 [target_family = wasm; +Document,Element,HtmlInputElement,HtmlButtonElement,HtmlAnchorElement,Window,Navigator,UserActivation,File,FileList,FileReader,Blob,BlobPropertyBag,Url]`<br>`wasm-streams@0.4.2 ^0.3.72 [+AbortSignal,QueuingStrategy,ReadableStream,ReadableStreamType,ReadableWritablePair,ReadableStreamByobReader,ReadableStreamReaderMode,ReadableStreamReadResult,ReadableStreamByobRequest,ReadableStreamDefaultReader,ReadableByteStreamController,ReadableStreamGetReaderOptions,ReadableStreamDefaultController,StreamPipeOptions,TransformStream,TransformStreamDefaultController,Transformer,UnderlyingSink,UnderlyingSource,WritableStream,WritableStreamDefaultController,WritableStreamDefaultWriter]`<br>`wasm-streams@0.5.0 ^0.3.85 [+AbortSignal,QueuingStrategy,ReadableStream,ReadableStreamType,ReadableWritablePair,ReadableStreamByobReader,ReadableStreamReaderMode,ReadableStreamReadResult,ReadableStreamByobRequest,ReadableStreamDefaultReader,ReadableByteStreamController,ReadableStreamGetReaderOptions,ReadableStreamDefaultController,StreamPipeOptions,TransformStream,TransformStreamDefaultController,Transformer,UnderlyingSink,UnderlyingSource,WritableStream,WritableStreamDefaultController,WritableStreamDefaultWriter]` |
| 52 | RT | `zlib-rs@0.6.9` | 0.6.10 | 0.6.10 | 0.6.9 | 0.6.9 | 0.6.10 | Предложить | `flate2@1.1.11 ^0.6.7 [opt:zlib-rs; !default; +rust-allocator]` |
| 53 | RT | `zune-core@0.5.4` | 0.5.6 | 0.5.6 | 0.5.4 | 0.5.4 | 0.5.6 | Предложить | `image@0.25.10 ^0.5.0 [opt:jpeg; !default]`<br>`zune-jpeg@0.5.15 ^0.5.1` |
| 54 | RT | `zune-jpeg@0.5.15` | 0.5.19 | 0.5.19 | 0.5.15 | 0.5.15 | 0.5.19 | Вместе с zune-core | `image@0.25.10 ^0.5.5 [opt:jpeg]`<br>`tiff@0.11.3 ^0.5.1 [opt:jpeg]` |

### С исходным ограничением (55–246)

| № | Граф | Исходный ID | Было | Новая | R | T | Предел | Решение | Непосредственные родители и требования |
| ---: | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| 55 | RT | `aes@0.8.4` | 0.8.4 | 0.9.4 | 0.8.4 | 0.8.4 | 0.8.4 | Удержать: × | `lopdf@0.42.0 ×^0.8.4` |
| 56 | RT | `alloc-no-stdlib@2.0.4` | 2.0.4 | 3.0.0 | 2.0.4 | 2.0.4 | 2.0.4 | Удержать: × | `alloc-stdlib@0.2.4 ×>=2.0.4, <3.0.0`<br>`brotli-decompressor@5.0.3 ×>=2.0.4, <3` |
| 57 | RT | `alloc-stdlib@0.2.4` | 0.2.4 | 0.3.0 | 0.2.4 | 0.2.4 | 0.2.4 | Удержать: × | `brotli-decompressor@5.0.3 ×>=0.2.2, <0.3 [opt:std,unsafe]` |
| 58 | RT | `allocator-api2@0.2.22` | 0.2.22 | 0.4.0 ∅ | 0.2.22 | 0.2.22 | 0.2.22 | Удержать: × | `hashbrown@0.16.1 ×^0.2.9 [opt:default; !default; +alloc]`<br>`hashbrown@0.17.2 ×^0.2.9 [opt:default; !default; +alloc]` |
| 59 | RT | `alsa@0.11.0` | 0.11.0 | 0.12.2 ∅ | 0.11.0 | 0.11.0 | 0.11.0 | Удержать: × | `cpal@0.18.2 ×^0.11 [any(target_os = linux, target_os = dragonfly, target_os = freebsd, target_os = netbsd)]` |
| 60 | RT | `alsa-sys@0.4.0` | 0.4.0 | 0.6.1 ∅ | 0.4.0 | 0.4.0 | 0.4.0 | Удержать: × | `alsa@0.11.0 ×^0.4.0` |
| 61 | RT | `aws-lc-sys@0.47.0` | 0.47.0 | 0.48.0 | 0.47.0 | 0.47.0 | 0.47.0 | × до смены aws-lc-rs | `aws-lc-rs@1.19.0 ×^0.47.0 [opt:non-fips,default; !default]` |
| 62 | RT | `base64@0.13.1` | 0.13.1 | 0.23.1 | 0.13.1 | 0.13.1 | 0.13.1 | Удержать: × | `spm_precompiled@0.1.4 ×^0.13` |
| 63 | RT | `base64@0.22.1` | 0.22.1 | 0.23.1 | 0.22.1 | 0.22.1 | 0.22.1 | Удержать: × | `docx-rs@0.4.22 ×^0.22.1`<br>`jsonwebtoken@11.1.0 ×^0.22`<br>`reqwest@0.12.28 ×^0.22`<br>`rust-genai-types@0.3.1 ×^0.22`<br>`rust-genai@0.3.1 ×^0.22` |
| 64 | T | `base64@0.21.7` | 0.21.7 | 0.23.1 | — | 0.21.7 | 0.21.7 | Удержать: × | `swift-rs@1.0.9 ×^0.21.0` |
| 65 | RT | `bit-set@0.8.0` | 0.8.0 | 0.11.1 | 0.8.0 | 0.8.0 | 0.8.0 | Удержать: × | `fancy-regex@0.19.2 ×^0.8 [!default]`<br>`fancy-regex@0.20.2 ×^0.8 [!default]` |
| 66 | RT | `bit-vec@0.8.0` | 0.8.0 | 0.10.2 | 0.8.0 | 0.8.0 | 0.8.0 | Удержать: × | `bit-set@0.8.0 ×^0.8.0 [!default]` |
| 67 | RT | `bitflags@1.3.2` | 1.3.2 | 2.13.2 | 1.3.2 | 1.3.2 | 1.3.2 | Удержать: × | `text2num@2.8.0 ×^1.3` |
| 68 | RT | `block-buffer@0.10.4` | 0.10.4 | 0.12.3 | 0.10.4 | 0.10.4 | 0.10.4 | Удержать: × | `digest@0.10.7 ×^0.10 [opt:core-api]` |
| 69 | RT | `block-padding@0.3.3` | 0.3.3 | 0.4.2 | 0.3.3 | 0.3.3 | 0.3.3 | Удержать: × | `inout@0.1.4 ×^0.3 [opt:std]` |
| 70 | RT | `brotli-decompressor@5.0.3` | 5.0.3 | 6.4.2 | 5.0.3 | 5.0.3 | 5.0.3 | Удержать: × | `lopdf@0.47.0 ×^5.0` |
| 71 | RT | `cbc@0.1.2` | 0.1.2 | 0.2.1 | 0.1.2 | 0.1.2 | 0.1.2 | Удержать: × | `lopdf@0.42.0 ×^0.1.2` |
| 72 | T | `cfb@0.14.0` | 0.14.0 | 0.17.0 ∅ | — | 0.14.0 | 0.14.0 | Удержать: × | `infer@0.22.0 ×^0.14 [opt:std]` |
| 73 | RT | `cipher@0.4.4` | 0.4.4 | 0.5.3 | 0.4.4 | 0.4.4 | 0.4.4 | Удержать: × | `aes@0.8.4 ×^0.4.2`<br>`cbc@0.1.2 ×^0.4.2`<br>`ecb@0.1.2 ×^0.4.4` |
| 74 | RT | `color_quant@1.1.0` | 1.1.0 | 2.0.0 ∅ | 1.1.0 | 1.1.0 | 1.1.0 | Удержать: × | `gif@0.14.2 ×^1.1 [opt:color_quant,default]`<br>`image@0.25.10 ×^1.1 [opt:color_quant,gif]` |
| 75 | RT | `compact_str@0.9.1` | 0.9.1 | 0.10.0 ∅ | 0.9.1 | 0.9.1 | 0.9.1 | Удержать: × | `tokenizers@0.23.2 ×^0.9 [+serde]` |
| 76 | RT | `cpufeatures@0.2.17` | 0.2.17 | 0.3.2 | 0.2.17 | 0.2.17 | 0.2.17 | Удержать: × | `aes@0.8.4 ×^0.2 [any(target_arch = aarch64, target_arch = x86_64, target_arch = x86)]`<br>`sha1@0.10.7 ×^0.2 [any(target_arch = aarch64, target_arch = x86, target_arch = x86_64)]`<br>`sha2@0.10.9 ×^0.2 [any(target_arch = aarch64, target_arch = x86_64, target_arch = x86)]` |
| 77 | RT | `crypto-common@0.1.7` | 0.1.7 | 0.2.2 | 0.1.7 | 0.1.7 | 0.1.7 | Удержать: × | `cipher@0.4.4 ×^0.1.6`<br>`digest@0.10.7 ×^0.1.3` |
| 78 | RT | `daachorse@3.0.3` | 3.0.3 | 5.1.0 ∅ | 3.0.3 | 3.0.3 | 3.0.3 | Удержать: × | `text2num@2.8.0 ×^3`<br>`tokenizers@0.23.2 ×^3.0.0` |
| 79 | RT | `darling@0.20.11` | 0.20.11 | 0.24.1 | 0.20.11 | 0.20.11 | 0.20.11 | Удержать: × | `derive_builder_core@0.20.2 ×^0.20.10`<br>`wrapcenum-derive@0.4.1 ×^0.20` |
| 80 | RT | `darling_core@0.20.11` | 0.20.11 | 0.24.1 | 0.20.11 | 0.20.11 | 0.20.11 | Удержать: × | `darling_macro@0.20.11 ×=0.20.11`<br>`darling@0.20.11 ×=0.20.11` |
| 81 | RT | `darling_macro@0.20.11` | 0.20.11 | 0.24.1 | 0.20.11 | 0.20.11 | 0.20.11 | Удержать: × | `darling@0.20.11 ×=0.20.11` |
| 82 | RT | `digest@0.10.7` | 0.10.7 | 0.11.3 | 0.10.7 | 0.10.7 | 0.10.7 | Удержать: × | `md-5@0.10.6 ×^0.10.7`<br>`sha1@0.10.7 ×^0.10.7`<br>`sha2@0.10.9 ×^0.10.7` |
| 83 | T | `dirs@6.0.0` | 6.0.0 | 7.0.0 | — | 6.0.0 | 6.0.0 | Удержать: × | `auto-launch@0.6.1 ×^6 [not(target_os = windows)]` |
| 84 | T | `dlopen2@0.8.2` | 0.8.2 | 0.9.0 ∅ | — | 0.8.2 | 0.8.2 | Удержать: × | `tao@0.38.0 ×^0.8.0 [any(target_os = linux, target_os = dragonfly, target_os = freebsd, target_os = openbsd, target_os = netbsd)]` |
| 85 | T | `dlopen2_derive@0.4.3` | 0.4.3 | 0.5.0 ∅ | — | 0.4.3 | 0.4.3 | Удержать: × | `dlopen2@0.8.2 ×^0.4 [opt:derive]` |
| 86 | RT | `dtoa-short@0.3.5` | 0.3.5 | 0.4.0 ∅ | 0.3.5 | 0.3.5 | 0.3.5 | Удержать: × | `cssparser@0.38.0 ×^0.3` |
| 87 | RT | `ecb@0.1.2` | 0.1.2 | 0.2.1 | 0.1.2 | 0.1.2 | 0.1.2 | Удержать: × | `lopdf@0.42.0 ×^0.1.2` |
| 88 | RT | `email_address@0.2.10` | 0.2.10 | 0.3.1 ∅ | 0.2.10 | 0.2.10 | 0.2.10 | Удержать: × | `jsonschema@0.58.6 ×^0.2.9` |
| 89 | RT | `espeak-ng-data-dict-ar@0.2.0` | 0.2.0 | 0.3.0 | 0.3.0 | 0.3.0 | 0.3.0 | eSpeak: исполнено | `espeak-ng@0.4.0 ^0.3.0 [opt:bundled-data-ar]` |
| 90 | RT | `espeak-ng-data-dict-cmn@0.2.0` | 0.2.0 | 0.3.0 | 0.3.0 | 0.3.0 | 0.3.0 | eSpeak: исполнено | `espeak-ng@0.4.0 ^0.3.0 [opt:bundled-data-cmn]` |
| 91 | RT | `espeak-ng-data-dict-de@0.2.0` | 0.2.0 | 0.3.0 | 0.3.0 | 0.3.0 | 0.3.0 | eSpeak: исполнено | `espeak-ng@0.4.0 ^0.3.0 [opt:bundled-data-de]` |
| 92 | RT | `espeak-ng-data-dict-en@0.2.0` | 0.2.0 | 0.3.0 | 0.3.0 | 0.3.0 | 0.3.0 | eSpeak: исполнено | `espeak-ng@0.4.0 ^0.3.0 [opt:bundled-data-en]` |
| 93 | RT | `espeak-ng-data-dict-es@0.2.0` | 0.2.0 | 0.3.0 | 0.3.0 | 0.3.0 | 0.3.0 | eSpeak: исполнено | `espeak-ng@0.4.0 ^0.3.0 [opt:bundled-data-es]` |
| 94 | RT | `espeak-ng-data-dict-fr@0.2.0` | 0.2.0 | 0.3.0 | 0.3.0 | 0.3.0 | 0.3.0 | eSpeak: исполнено | `espeak-ng@0.4.0 ^0.3.0 [opt:bundled-data-fr]` |
| 95 | RT | `espeak-ng-data-dict-hi@0.2.0` | 0.2.0 | 0.3.0 | 0.3.0 | 0.3.0 | 0.3.0 | eSpeak: исполнено | `espeak-ng@0.4.0 ^0.3.0 [opt:bundled-data-hi]` |
| 96 | RT | `espeak-ng-data-dict-it@0.2.0` | 0.2.0 | 0.3.0 | 0.3.0 | 0.3.0 | 0.3.0 | eSpeak: исполнено | `espeak-ng@0.4.0 ^0.3.0 [opt:bundled-data-it]` |
| 97 | RT | `espeak-ng-data-dict-ja@0.2.0` | 0.2.0 | 0.3.0 | 0.3.0 | 0.3.0 | 0.3.0 | eSpeak: исполнено | `espeak-ng@0.4.0 ^0.3.0 [opt:bundled-data-ja]` |
| 98 | RT | `espeak-ng-data-dict-ko@0.2.0` | 0.2.0 | 0.3.0 | 0.3.0 | 0.3.0 | 0.3.0 | eSpeak: исполнено | `espeak-ng@0.4.0 ^0.3.0 [opt:bundled-data-ko]` |
| 99 | RT | `espeak-ng-data-dict-pl@0.2.0` | 0.2.0 | 0.3.0 | 0.3.0 | 0.3.0 | 0.3.0 | eSpeak: исполнено | `espeak-ng@0.4.0 ^0.3.0 [opt:bundled-data-pl]` |
| 100 | RT | `espeak-ng-data-dict-pt@0.2.0` | 0.2.0 | 0.3.0 | 0.3.0 | 0.3.0 | 0.3.0 | eSpeak: исполнено | `espeak-ng@0.4.0 ^0.3.0 [opt:bundled-data-pt]` |
| 101 | RT | `espeak-ng-data-dict-ru@0.2.0` | 0.2.0 | 0.3.0 | 0.3.0 | 0.3.0 | 0.3.0 | eSpeak: исполнено | `espeak-ng@0.4.0 ^0.3.0 [opt:bundled-data,bundled-data-ru]` |
| 102 | RT | `espeak-ng-data-dict-tr@0.2.0` | 0.2.0 | 0.3.0 | 0.3.0 | 0.3.0 | 0.3.0 | eSpeak: исполнено | `espeak-ng@0.4.0 ^0.3.0 [opt:bundled-data-tr]` |
| 103 | RT | `espeak-ng-data-dict-uk@0.2.0` | 0.2.0 | 0.3.0 | 0.3.0 | 0.3.0 | 0.3.0 | eSpeak: исполнено | `espeak-ng@0.4.0 ^0.3.0 [opt:bundled-data-uk]` |
| 104 | RT | `espeak-ng-data-phonemes@0.2.0` | 0.2.0 | 0.3.0 | 0.3.0 | 0.3.0 | 0.3.0 | eSpeak: исполнено | `espeak-ng@0.4.0 ^0.3.0 [opt:bundled-data-{ar,cmn,de,en,es,fr,hi,it,ja,ko,pl,pt,ru,tr,uk}]` |
| 105 | RT | `euclid@0.20.14` | 0.20.14 | 0.22.14 | 0.20.14 | 0.20.14 | 0.20.14 | Удержать: × | `pdf-extract@0.12.1 ×^0.20.5` |
| 106 | RT | `fancy-regex@0.19.2` | 0.19.2 | 0.22.0 | 0.19.2 | 0.19.2 | 0.19.2 | Удержать: × | `jsonschema@0.58.6 ×^0.19` |
| 107 | RT | `fax@0.2.7` | 0.2.7 | 0.3.0 ∅ | 0.2.7 | 0.2.7 | 0.2.7 | Удержать: × | `tiff@0.11.3 ×^0.2.6 [opt:fax; as fax34]` |
| 108 | RT | `fluent-langneg@0.13.1` | 0.13.1 | 0.14.2 ∅ | 0.13.1 | 0.13.1 | 0.13.1 | Удержать: × | `fluent-bundle@0.16.0 ×^0.13`<br>`fluent-templates@0.15.1 ×^0.13` |
| 109 | RT | `flume@0.11.1` | 0.11.1 | 0.12.0 ∅ | 0.11.1 | 0.11.1 | 0.11.1 | Удержать: × | `fluent-template-macros@0.15.1 ×^0.11 [opt:ignore; !default]`<br>`fluent-templates@0.15.1 ×^0.11 [opt:ignore; !default]` |
| 110 | RT | `generic-array@0.14.7` | 0.14.7 | 1.4.5 ∅ | 0.14.7 | 0.14.7 | 0.14.7 | Удержать: × | `block-buffer@0.10.4 ×^0.14`<br>`block-padding@0.3.3 ×^0.14`<br>`crypto-common@0.1.7 ×=0.14.7 [+more_lengths]`<br>`inout@0.1.4 ×^0.14` |
| 111 | RT | `getrandom@0.2.17` | 0.2.17 | 0.4.4 | 0.2.17 | 0.2.17 | 0.2.17 | Удержать: × | `jsonwebtoken@11.1.0 ×^0.2 [target_arch = wasm32]`<br>`rand_core@0.6.4 ×^0.2 [opt:std]`<br>`ring@0.17.14 ×^0.2.10` |
| 112 | RT | `getrandom@0.3.4` | 0.3.4 | 0.4.4 | 0.3.4 | 0.3.4 | 0.3.4 | Удержать: × | `jsonschema-value@0.58.6 ×^0.3.4 [target_arch = wasm32; +wasm_js]`<br>`jsonschema@0.58.6 ×^0.3.4 [target_arch = wasm32; +wasm_js]`<br>`rand_core@0.9.5 ×^0.3.0 [opt:os_rng]`<br>`referencing@0.58.6 ×^0.3.4 [target_arch = wasm32; +wasm_js]`<br>`tokenizers@0.23.2 ×^0.3`<br>R: `ahash@0.8.17 >=0.3.1, <0.5 [opt:runtime-rng]`<br>R: `tempfile@3.27.0 >=0.3.0, <0.5 [any(unix, windows, target_os = wasi); opt:default; !default]`<br>T: `tauri@2.13.1 ×^0.3` |
| 113 | T | `global-hotkey@0.8.0` | 0.8.0 | 0.11.0 ∅ | — | 0.8.0 | 0.8.0 | Удержать: × | `tauri-plugin-global-shortcut@2.4.1 ×^0.8 [not(any(target_os = android, target_os = ios)); +serde]` |
| 114 | RT | `hashbrown@0.12.3` | 0.12.3 | 0.17.2 | 0.12.3 | 0.12.3 | 0.12.3 | Удержать: × | `indexmap@1.9.3 ×^0.12 [!default; +raw]` |
| 115 | T | `hermit-abi@0.5.3` | 0.5.3 | 0.6.0 ∅ | — | 0.5.3 | 0.5.3 | Удержать: × | `polling@3.12.0 ×^0.5.0 [target_os = hermit]` |
| 116 | RT | `http-range-header@0.4.2` | 0.4.2 | 1.1.0 ∅ | 0.4.2 | 0.4.2 | 0.4.2 | Удержать: × | `tower-http@0.7.1 ×^0.4.2 [opt:fs]` |
| 117 | RT | `indexmap@1.9.3` | 1.9.3 | 2.15.0 | 1.9.3 | 1.9.3 | 1.9.3 | Удержать: × | `serde_with@3.25.0 ×^1.8 [opt:indexmap,indexmap_1; !default; +serde-1; as indexmap_1]`<br>T: `schemars@0.8.22 ×^1.2 [opt:indexmap1,preserve_order; +serde-1]` |
| 118 | RT | `inout@0.1.4` | 0.1.4 | 0.2.6 | 0.1.4 | 0.1.4 | 0.1.4 | Удержать: × | `cipher@0.4.4 ×^0.1` |
| 119 | RT | `itertools@0.14.0` | 0.14.0 | 0.16.0 ∅ | 0.14.0 | 0.14.0 | 0.14.0 | Удержать: × | `rayon-cond@0.4.0 ×^0.14`<br>`tokenizers@0.23.2 ×^0.14` |
| 120 | RT | `jiff@0.2.46` | 0.2.46 | 1.1.1 | 0.2.46 | 0.2.46 | 0.2.46 | Удержать: × | `google-cloud-auth@1.19.0 ×^0.2.32 [!default; +std]`<br>`serde_with@3.25.0 ×^0.2.0 [opt:jiff_0_2; !default; as jiff_0_2]` |
| 121 | RT | `jiff-core@0.1.8` | 0.1.8 | 1.1.1 | 0.1.8 | 0.1.8 | 0.1.8 | Удержать: × | `jiff-static@0.2.46 ×^0.1.8 [as jcore]`<br>`jiff@0.2.46 ×^0.1.8 [!default; as jcore]` |
| 122 | RT | `jiff-static@0.2.46` | 0.2.46 | 1.1.1 | 0.2.46 | 0.2.46 | 0.2.46 | Удержать: × | `jiff@0.2.46 ×=0.2.46 [any()] / ×^0.2 [opt:static-tz]` |
| 123 | RT | `jiff-tzdb@0.1.10` | 0.1.10 | 1.0.0 | 0.1.10 | 0.1.10 | 0.1.10 | Удержать: × | `jiff-tzdb-platform@0.1.3 ×^0.1.4` |
| 124 | RT | `jiff-tzdb-platform@0.1.3` | 0.1.3 | 1.0.0 | 0.1.3 | 0.1.3 | 0.1.3 | Удержать: × | `jiff@0.2.46 ×^0.1.3 [any(windows, target_family = wasm); opt:tzdb-bundle-platform]` |
| 125 | T | `jni@0.21.1` | 0.21.1 | 0.22.5 | — | 0.21.1 | 0.21.1 | Удержать: × | `tao@0.38.0 ×^0.21 [target_os = android]`<br>`tauri-runtime-wry@2.14.0 ×^0.21 [target_os = android]`<br>`tauri-runtime@2.13.1 ×^0.21 [target_os = android]`<br>`tauri@2.13.1 ×^0.21 [target_os = android]`<br>`wry@0.58.2 ×^0.21 [target_os = android]` |
| 126 | RT | `jni-macros@0.22.4` | 0.22.4 | 0.22.5 ∅ | 0.22.4 | 0.22.4 | 0.22.4 | × до смены jni | `jni@0.22.4 ×=0.22.4` |
| 127 | RT | `jni-sys@0.3.1` | 0.3.1 | 0.4.1 | 0.3.1 | 0.3.1 | 0.3.1 | Удержать: × | `ndk-sys@0.6.0+11769913 ×^0.3.0`<br>`ndk@0.9.0 ×^0.3`<br>T: `jni@0.21.1 ×^0.3.0` |
| 128 | RT | `js-sys@0.3.107` | 0.3.107 | 0.3.108 | 0.3.108 | 0.3.108 | 0.3.108 | Wasm: исполнено | `cpal@0.18.2 ^0.3 [all(target_arch = wasm32, target_os = unknown)]`<br>`getrandom@0.2.17 ^0.3 [all(any(target_arch = wasm32, target_arch = wasm64), target_os = unknown); opt:js]`<br>`getrandom@0.3.4 ^0.3.77 [all(target_arch = wasm32, any(target_os = unknown, target_os = none), target_feature = atomics); opt:wasm_js; !default]`<br>`getrandom@0.4.4 ^0.3.77 [all(target_family = wasm, any(target_os = unknown, target_os = none), target_feature = atomics); opt:wasm_js; !default]`<br>`iana-time-zone@0.1.65 ^0.3.66 [all(target_arch = wasm32, target_os = unknown)]`<br>`jsonwebtoken@11.1.0 ^0.3 [target_arch = wasm32]`<br>`reqwest@0.12.28 ^0.3.77 [target_arch = wasm32]`<br>`reqwest@0.13.5 ^0.3.77 [all(target_arch = wasm32, any(target_os = unknown, target_os = none))]`<br>`rfd@0.18.0 ^0.3.46 [target_family = wasm]`<br>`uuid@1.30.0 ^0.3 [all(target_family = wasm, any(target_os = unknown, target_os = none), target_feature = atomics); opt:js; !default]`<br>`wasm-bindgen-futures@0.4.81 =0.3.108 [!default]`<br>`wasm-streams@0.4.2 ^0.3.72`<br>`wasm-streams@0.5.0 ^0.3.85`<br>`web-sys@0.3.108 =0.3.108 [!default]`<br>`web-time@1.1.0 ^0.3.20 [all(target_family = wasm, target_os = unknown)]` |
| 129 | T | `json-patch@5.0.0` | 5.0.0 | 6.0.0 ∅ | — | 5.0.0 | 5.0.0 | Удержать: × | `tauri-build@2.8.1 ×^5`<br>`tauri-codegen@2.8.1 ×^5`<br>`tauri-utils@2.11.1 ×^5.0` |
| 130 | RT | `jsonschema@0.58.6` | 0.58.6 | 0.67.0 ∅ | 0.58.6 | 0.58.6 | 0.58.6 | Удержать: × | `vs-providers@2.1.0#03eabb3d ×^0.58 [!default]` |
| 131 | RT | `jsonschema-regex@0.58.6` | 0.58.6 | 0.67.0 ∅ | 0.58.6 | 0.58.6 | 0.58.6 | Удержать: × | `jsonschema@0.58.6 ×^0.58.6` |
| 132 | RT | `jsonschema-value@0.58.6` | 0.58.6 | 0.67.0 ∅ | 0.58.6 | 0.58.6 | 0.58.6 | Удержать: × | `jsonschema@0.58.6 ×^0.58.6` |
| 133 | RT | `jsonwebtoken@11.1.0` | 11.1.0 | 12.0.0 ∅ | 11.1.0 | 11.1.0 | 11.1.0 | Удержать: × | `google-cloud-auth@1.19.0 ×^11 [opt:idtoken,jsonwebtoken; !default]` |
| 134 | T | `keyboard-types@0.7.0` | 0.7.0 | 0.8.3 | — | 0.7.0 | 0.7.0 | Удержать: × | `global-hotkey@0.8.0 ×^0.7` |
| 135 | RT | `libloading@0.8.9` | 0.8.9 | 0.9.1 | 0.8.9 | 0.8.9 | 0.8.9 | Удержать: × | `nvml-wrapper-sys@0.10.0 ×^0.8.1`<br>`nvml-wrapper@0.13.0 ×^0.8.1` |
| 136 | T | `libredox@0.1.25` | 0.1.25 | 0.2.3 ∅ | — | 0.1.25 | 0.1.25 | Удержать: × | `redox_users@0.5.3 ×^0.1.3 [!default; +std,call]` |
| 137 | RT | `lock_api@0.4.14` | 0.4.14 | 0.5.0 ∅ | 0.4.14 | 0.4.14 | 0.4.14 | Удержать: × | `parking_lot@0.12.5 ×^0.4.14`<br>`spin@0.9.9 ×^0.4 [opt:lock_api; as lock_api_crate]` |
| 138 | RT | `lofty_attr@0.13.0` | 0.13.0 | 0.14.0 | 0.13.0 | 0.13.0 | 0.13.0 | Удержать: × | `lofty@0.25.5 ×^0.13.0` |
| 139 | RT | `lopdf@0.42.0` | 0.42.0 | 0.48.0 | 0.42.0 | 0.42.0 | 0.42.0 | Удержать: × | `pdf-extract@0.12.1 ×^0.42 [!default; +wasm_js]` |
| 140 | RT | `mach2@0.6.0` | 0.6.0 | 0.8.1 ∅ | 0.6.0 | 0.6.0 | 0.6.0 | Удержать: × | `cpal@0.18.2 ×^0.6 [target_vendor = apple]` |
| 141 | RT | `matchit@0.8.4` | 0.8.4 | 0.9.2 ∅ | 0.8.4 | 0.8.4 | 0.8.4 | Удержать: × | `axum@0.8.9 ×=0.8.4` |
| 142 | RT | `md-5@0.10.6` | 0.10.6 | 0.11.0 | 0.10.6 | 0.10.6 | 0.10.6 | Удержать: × | `lopdf@0.42.0 ×^0.10` |
| 143 | RT | `miniz_oxide@0.8.9` | 0.8.9 | 0.9.1 | 0.8.9 | 0.8.9 | 0.8.9 | Удержать: × | `png@0.18.1 ×^0.8 [+simd]` |
| 144 | RT | `monostate@0.1.18` | 0.1.18 | 1.0.3 ∅ | 0.1.18 | 0.1.18 | 0.1.18 | Удержать: × | `tokenizers@0.23.2 ×^0.1.12` |
| 145 | RT | `monostate-impl@0.1.18` | 0.1.18 | 1.0.3 ∅ | 0.1.18 | 0.1.18 | 0.1.18 | Удержать: × | `monostate@0.1.18 ×=0.1.18` |
| 146 | RT | `mp3lame-encoder@0.2.5` | 0.2.5 | 0.3.0 | 0.3.0 | 0.3.0 | 0.3.0 | Аудио: исполнено | `audio-post@0.1.0#ccd4e701 ^0.3.0` |
| 147 | RT | `mp3lame-sys@0.1.11` | 0.1.11 | 0.2.1 ∅ | 0.2.0 | 0.2.0 | 0.2.1 | Аудио; нет архива 0.2.1 | `mp3lame-encoder@0.3.0 ^0.2 [!default]` |
| 148 | T | `nix@0.31.4` | 0.31.4 | 0.32.0 | — | 0.31.4 | 0.31.4 | Удержать: × | `os_info@3.15.0 ×^0.31 [any(target_os = aix, target_os = dragonfly, target_os = freebsd, target_os = illumos, target_os = linux, target_os = macos, target_os = netbsd, target_os = openbsd, target_os = cygwin, target_os = hurd); +feature]`<br>`zip@9.10.1 >=0.30.0, <0.33.0 [any(target_os = macos, target_os = freebsd, target_os = openbsd, target_os = netbsd, target_os = dragonfly); !default; +fs]` |
| 149 | RT | `nom@7.1.3` | 7.1.3 | 8.0.0 | 7.1.3 | 7.1.3 | 7.1.3 | Удержать: × | `spm_precompiled@0.1.4 ×^7.1.1` |
| 150 | RT | `num-derive@0.4.2` | 0.4.2 | 0.5.1 ∅ | 0.4.2 | 0.4.2 | 0.4.2 | Удержать: × | `cpal@0.18.2 ×^0.4 [target_os = android]` |
| 151 | RT | `num2words2-core@0.2.0` | 0.2.0 | 0.3.0 ∅ | 0.2.0 | 0.2.0 | 0.2.0 | Прямая и dub-core: × | `dub-core@2.0.0#7abecbd2 ×^0.2`<br>`speech-server@0.5.0 ×^0.2` |
| 152 | RT | `parakeet-rs@0.4.4` | 0.4.4 | 0.5.0 ∅ | 0.4.4 | 0.4.4 | 0.4.4 | Удержать: × | `dub-asr@2.0.0#7abecbd2 ×=0.4.4 [!default; +sortformer,load-dynamic,api-31]` |
| 153 | RT | `parking_lot@0.12.5` | 0.12.5 | 0.13.0 ∅ | 0.12.5 | 0.12.5 | 0.12.5 | Удержать: × | `referencing@0.58.6 ×^0.12.3`<br>`string_cache@0.11.0 ×^0.12`<br>T: `tao@0.38.0 ×^0.12 [any(target_os = linux, target_os = dragonfly, target_os = freebsd, target_os = openbsd, target_os = netbsd)] / ×^0.12 [target_os = windows]` |
| 154 | RT | `parking_lot_core@0.9.12` | 0.9.12 | 0.10.0 ∅ | 0.9.12 | 0.9.12 | 0.9.12 | Удержать: × | `parking_lot@0.12.5 ×^0.9.12` |
| 155 | RT | `phf@0.13.1` | 0.13.1 | 0.14.0 | 0.13.1 | 0.13.1 | 0.13.1 | Удержать: × | `text2num@2.8.0 ×^0.13 [!default; +macros]` |
| 156 | RT | `phf_generator@0.13.1` | 0.13.1 | 0.14.0 | 0.13.1 | 0.13.1 | 0.13.1 | Удержать: × | `phf_macros@0.13.1 ×^0.13.1` |
| 157 | RT | `phf_macros@0.13.1` | 0.13.1 | 0.14.0 | 0.13.1 | 0.13.1 | 0.13.1 | Удержать: × | `phf@0.13.1 ×^0.13.1 [opt:macros]` |
| 158 | RT | `phf_shared@0.13.1` | 0.13.1 | 0.14.0 | 0.13.1 | 0.13.1 | 0.13.1 | Удержать: × | `phf_generator@0.13.1 ×^0.13.1 [!default]`<br>`phf_macros@0.13.1 ×^0.13.1 [!default]`<br>`phf@0.13.1 ×^0.13.1 [!default]` |
| 159 | RT | `pom@1.1.0` | 1.1.0 | 3.4.0 ∅ | 1.1.0 | 1.1.0 | 1.1.0 | Удержать: × | `adobe-cmap-parser@0.4.1 ×^1.0.1`<br>`type1-encoding-parser@0.1.1 ×^1.0.1` |
| 160 | RT | `postscript@0.14.1` | 0.14.1 | 0.27.0 ∅ | 0.14.1 | 0.14.1 | 0.14.1 | Удержать: × | `pdf-extract@0.12.1 ×^0.14` |
| 161 | RT | `pxfm@0.1.30` | 0.1.30 | 0.2.4 ∅ | 0.1.30 | 0.1.30 | 0.1.30 | × до смены moxcms | `moxcms@0.8.1 ×^0.1.1` |
| 162 | RT | `quick-xml@0.41.0` | 0.41.0 | 0.43.0 ∅ | 0.41.0 | 0.41.0 | 0.41.0 | Удержать: × | `docx-rs@0.4.22 ×^0.41 [!default; +encoding]` |
| 163 | RT | `quick-xml@0.42.0` | 0.42.0 | 0.43.0 ∅ | 0.42.0 | 0.42.0 | 0.42.0 | Удержать: × | `rbook@0.7.13 ×^0.42.0 [+escape-html]`<br>T: `plist@1.10.5 ×^0.42.0 [as quick_xml]` |
| 164 | RT | `quinn-udp@0.5.16` | 0.5.16 | 0.6.3 ∅ | 0.5.16 | 0.5.16 | 0.5.16 | Удержать: × | `quinn@0.11.12 ×^0.5 [!default; +tracing; as udp]` |
| 165 | RT | `r-efi@5.3.0` | 5.3.0 | 7.2.0 | 5.3.0 | 5.3.0 | 5.3.0 | Удержать: × | `getrandom@0.3.4 ×^5.1 [all(target_os = uefi, getrandom_backend = efi_rng); !default]` |
| 166 | RT | `rand@0.9.5` | 0.9.5 | 0.10.5 | 0.9.5 | 0.9.5 | 0.9.5 | Удержать: × | `tokenizers@0.23.2 ×^0.9`<br>`tungstenite@0.28.0 ×^0.9.0` |
| 167 | RT | `rand_chacha@0.9.0` | 0.9.0 | 0.10.1 | 0.9.0 | 0.9.0 | 0.9.0 | Удержать: × | `rand@0.9.5 ×^0.9.0 [opt:std_rng; !default]` |
| 168 | RT | `rand_core@0.6.4` | 0.6.4 | 0.10.1 | 0.6.4 | 0.6.4 | 0.6.4 | Удержать: × | `signature@2.2.0 ×^0.6.4 [opt; !default]` |
| 169 | RT | `rand_core@0.9.5` | 0.9.5 | 0.10.1 | 0.9.5 | 0.9.5 | 0.9.5 | Удержать: × | `rand_chacha@0.9.0 ×^0.9.0`<br>`rand@0.9.5 ×^0.9.0 [!default]` |
| 170 | RT | `redox_syscall@0.5.18` | 0.5.18 | 0.10.0 ∅ | 0.5.18 | 0.5.18 | 0.5.18 | Удержать: × | `parking_lot_core@0.9.12 ×^0.5 [target_os = redox]` |
| 171 | RT | `referencing@0.58.6` | 0.58.6 | 0.67.0 ∅ | 0.58.6 | 0.58.6 | 0.58.6 | Удержать: × | `jsonschema@0.58.6 ×^0.58.6` |
| 172 | RT | `reqwest@0.12.28` | 0.12.28 | 0.13.5 | 0.12.28 | 0.12.28 | 0.12.28 | Удержать: × | `rust-genai@0.3.1 ×^0.12 [!default; +json,stream,rustls-tls-native-roots]` |
| 173 | RT | `schemars@0.9.0` | 0.9.0 | 1.2.3 | 0.9.0 | 0.9.0 | 0.9.0 | Удержать: × | `serde_with@3.25.0 ×^0.9.0 [opt:schemars_0_9; !default; as schemars_0_9]` |
| 174 | T | `schemars@0.8.22` | 0.8.22 | 1.2.3 | — | 0.8.22 | 0.8.22 | Удержать: × | `tauri-plugin-fs@2.8.0 ×^0.8 [build]`<br>`tauri-plugin-opener@2.7.3 ×^0.8 [build]`<br>`tauri-plugin@2.8.0 ×^0.8.22 [opt:build; +preserve_order]`<br>`tauri-utils@2.11.1 ×^0.8.22 [opt:schema; +url,uuid1]` |
| 175 | T | `schemars_derive@0.8.22` | 0.8.22 | 1.2.3 | — | 0.8.22 | 0.8.22 | Удержать: × | `schemars@0.8.22 ×=0.8.22 [opt:derive]` |
| 176 | RT | `selectors@0.41.0` | 0.41.0 | 0.44.0 ∅ | 0.41.0 | 0.41.0 | 0.41.0 | Удержать: × | `scraper@0.29.0 ×^0.41.0`<br>T: `dom_query@0.30.0 ×^0.41.0` |
| 177 | T | `serde_derive_internals@0.29.1` | 0.29.1 | 0.30.0 | — | 0.29.1 | 0.29.1 | Удержать: × | `schemars_derive@0.8.22 ×^0.29` |
| 178 | RT | `servo_arc@0.5.0` | 0.5.0 | 0.7.0 ∅ | 0.5.0 | 0.5.0 | 0.5.0 | Удержать: × | `selectors@0.41.0 ×^0.5.0` |
| 179 | RT | `sha1@0.10.7` | 0.10.7 | 0.11.0 | 0.10.7 | 0.10.7 | 0.10.7 | Удержать: × | `tungstenite@0.28.0 ×^0.10 [opt:handshake]` |
| 180 | RT | `sha2@0.10.9` | 0.10.9 | 0.11.3 | 0.10.9 | 0.10.9 | 0.10.9 | Удержать: × | `lopdf@0.42.0 ×^0.10.8` |
| 181 | RT | `signature@2.2.0` | 2.2.0 | 3.0.0 | 2.2.0 | 2.2.0 | 2.2.0 | Удержать: × | `jsonwebtoken@11.1.0 ×^2.2.0 [+std]` |
| 182 | RT | `spin@0.9.9` | 0.9.9 | 0.12.3 ∅ | 0.9.9 | 0.9.9 | 0.9.9 | Удержать: × | `flume@0.11.1 ×^0.9.8 [+mutex; as spin1]`<br>`multer@3.1.0 ×^0.9 [!default; +spin_mutex]` |
| 183 | RT | `syn@2.0.119` | 2.0.119 | 3.0.10 | 2.0.119 | 2.0.119 | 2.0.119 | Удержать: × | `async-stream-impl@0.3.6 ×^2.0.2 [+full,visit-mut]`<br>`darling_core@0.20.11 ×^2.0.15 [+full,extra-traits]`<br>`darling_macro@0.20.11 ×^2.0.15`<br>`derive_builder_core@0.20.2 ×^2.0.15 [+full,extra-traits]`<br>`derive_builder_macro@0.20.2 ×^2.0.15 [+full,extra-traits]`<br>`derive_more-impl@2.1.1 ×^2.0.45`<br>`fluent-template-macros@0.15.1 ×^2.0 [+full]`<br>`jiff-static@0.2.46 ×^2.0.98`<br>`jni-macros@0.22.4 ×^2.0 [+full]`<br>`jni-sys-macros@0.4.1 ×^2 [+full]`<br>`monostate-impl@0.1.18 ×^2.0.59 [!default; +parsing,proc-macro]`<br>`num_enum_derive@0.7.6 ×^2 [+derive,extra-traits,parsing]`<br>`num-derive@0.4.2 ×^2.0.5`<br>`phf_macros@0.13.1 ×^2 [+full]`<br>`phf_macros@0.14.0 ×^2 [+full]`<br>`strum_macros@0.28.0 ×^2.0 [+parsing]`<br>`thiserror-impl@1.0.69 ×^2.0.87`<br>`unic-langid-macros-impl@0.9.6 ×^2.0 [!default; +parsing,proc-macro]`<br>`visibility@0.1.1 ×^2.0.0 [+full]`<br>`windows-implement@0.60.2 ×^2.0 [!default; +parsing,proc-macro,printing,full,clone-impls]`<br>`windows-interface@0.59.3 ×^2.0 [!default; +parsing,proc-macro,printing,full,clone-impls]`<br>`wrapcenum-derive@0.4.1 ×^2.0`<br>`zerocopy-derive@0.8.66 ×^2.0.46 [+full]`<br>`zeroize_derive@1.5.0 ×^2 [+full,extra-traits,visit]`<br>T: `dlopen2_derive@0.4.3 ×^2.0 [+extra-traits]`<br>T: `enumflags2_derive@0.7.12 ×^2.0 [!default; +parsing,printing,derive,proc-macro]`<br>T: `schemars_derive@0.8.22 ×^2.0 [+extra-traits]`<br>T: `serde_derive_internals@0.29.1 ×^2.0.46 [!default; +clone-impls,derive,parsing,printing]`<br>T: `serialize-to-javascript-impl@0.1.2 ×^2`<br>T: `tao-macros@0.1.4 ×^2 [+full]`<br>T: `tauri-codegen@2.8.1 ×^2`<br>T: `tauri-macros@2.8.1 ×^2 [+full]`<br>T: `webview2-com-macros@0.8.1 ×^2.0 [+full]` |
| 184 | RT | `system-deps@9.0.1` | 9.0.1 | 10.0.0 ∅ | 9.0.1 | 9.0.1 | 9.0.1 | Удержать: × | `atk-sys@0.19.0 ×^9 [build]`<br>`cairo-sys-rs@0.22.9 ×^9 [build]`<br>`gdk-pixbuf-sys@0.22.9 ×^9 [build]`<br>`gdk-sys@0.19.0 ×^9 [build]`<br>`gio-sys@0.22.11 ×^9 [build]`<br>`glib-sys@0.22.11 ×^9 [build]`<br>`gobject-sys@0.22.9 ×^9 [build]`<br>`gtk-sys@0.19.0 ×^9 [build]`<br>`pango-sys@0.22.11 ×^9 [build]`<br>T: `gdkwayland-sys@0.19.0 ×^9 [build]`<br>T: `gdkx11-sys@0.19.0 ×^9 [build]`<br>T: `javascriptcore-rs-sys@2.1.0 ×^9 [build]`<br>T: `webkit2gtk-sys@3.1.0 ×^9 [build]` |
| 185 | T | `system-deps@7.0.8` | 7.0.8 | 10.0.0 ∅ | — | 7.0.8 | 7.0.8 | Удержать: × | `soup3-sys@0.9.0 ×^7 [build]` |
| 186 | RT | `target-lexicon@0.13.5` | 0.13.5 | 0.13.6 ∅ | 0.13.5 | 0.13.5 | 0.13.5 | Удержать: × | `cfg-expr@0.20.11 ×=0.13.5 [opt:targets]` |
| 187 | T | `tauri-runtime-wry@2.13.0` | 2.13.0 | 2.14.0 | — | 2.14.0 | 2.14.0 | Tauri: исполнено | `tauri@2.13.1 ~2.14.0 [opt:wry; !default]` |
| 188 | RT | `thiserror@1.0.69` | 1.0.69 | 2.0.24 | 1.0.69 | 1.0.69 | 1.0.69 | Удержать: × | `espeak-ng@0.4.0 ×^1.0.69`<br>`ndk@0.9.0 ×^1.0.23`<br>`nvml-wrapper@0.13.0 ×^1.0`<br>T: `jni@0.21.1 ×^1.0.20` |
| 189 | RT | `thiserror-impl@1.0.69` | 1.0.69 | 2.0.24 | 1.0.69 | 1.0.69 | 1.0.69 | Удержать: × | `thiserror@1.0.69 ×=1.0.69` |
| 190 | RT | `thiserror-impl@2.0.21` | 2.0.21 | 2.0.24 | 2.0.21 | 2.0.21 | 2.0.21 | × до смены thiserror | `thiserror@2.0.21 ×=2.0.21` |
| 191 | RT | `tokio-tungstenite@0.28.0` | 0.28.0 | 0.30.0 ∅ | 0.28.0 | 0.28.0 | 0.28.0 | Удержать: × | `rust-genai@0.3.1 ×^0.28 [+rustls-tls-native-roots]` |
| 192 | RT | `tower-http@0.6.11` | 0.6.11 | 0.7.1 | 0.6.11 | 0.6.11 | 0.6.11 | Удержать: × | `reqwest@0.12.28 ×^0.6.8 [not(target_arch = wasm32); !default; +follow-redirect]`<br>`reqwest@0.13.5 ×^0.6.8 [not(all(target_arch = wasm32, any(target_os = unknown, target_os = none))); !default; +follow-redirect]` |
| 193 | T | `tray-icon@0.27.0` | 0.27.0 | 0.29.0 ∅ | — | 0.27.0 | 0.27.0 | Удержать: × | `tauri@2.13.1 ×^0.27 [any(target_os = linux, target_os = dragonfly, target_os = freebsd, target_os = openbsd, target_os = netbsd, target_os = windows, target_os = macos); opt:tray-icon; !default; +serde,libappindicator]` |
| 194 | RT | `tungstenite@0.28.0` | 0.28.0 | 0.30.0 ∅ | 0.28.0 | 0.28.0 | 0.28.0 | Удержать: × | `tokio-tungstenite@0.28.0 ×^0.28.0 [!default]` |
| 195 | RT | `typed-path@0.12.4` | 0.12.4 | 0.13.0 | 0.12.4 | 0.12.4 | 0.12.4 | Удержать: × | `zip@8.6.0 ×^0.12` |
| 196 | RT | `untrusted@0.7.1` | 0.7.1 | 0.9.0 | 0.7.1 | 0.7.1 | 0.7.1 | Удержать: × | `aws-lc-rs@1.19.0 ×^0.7.1 [opt:ring-io,ring-sig-verify]` |
| 197 | RT | `walkdir@2.5.1` | 2.5.1 | 3.1.1 ∅ | 2.5.1 | 2.5.1 | 2.5.1 | Удержать: × | `ignore@0.4.35 ×^2.4.0`<br>`jni@0.22.4 ×^2 [build]`<br>T: `jni@0.21.1 ×^2 [build]`<br>T: `tauri-build@2.8.1 ×^2`<br>T: `tauri-codegen@2.8.1 ×^2`<br>T: `tauri-plugin@2.8.0 ×^2 [opt:build]`<br>T: `tauri-utils@2.11.1 ×^2 [opt:resources]` |
| 198 | RT | `wasi@0.11.1+wasi-snapshot-preview1` | 0.11.1+wasi-snapshot-preview1 | 0.14.7+wasi-0.2.4 ∅ | 0.11.1+wasi-snapshot-preview1 | 0.11.1+wasi-snapshot-preview1 | 0.11.1+wasi-snapshot-preview1 | Удержать: × | `getrandom@0.2.17 ×^0.11 [target_os = wasi; !default]`<br>`mio@1.2.5 ×^0.11.0 [target_os = wasi]` |
| 199 | RT | `wasip2@1.0.4+wasi-0.2.12` | 1.0.4+wasi-0.2.12 | 2.0.2+wasi-0.2.12 ∅ | 1.0.4+wasi-0.2.12 | 1.0.4+wasi-0.2.12 | 1.0.4+wasi-0.2.12 | Удержать: × | `getrandom@0.3.4 ×^1 [all(target_arch = wasm32, target_os = wasi, target_env = p2); !default]` |
| 200 | RT | `wasm-bindgen@0.2.130` | 0.2.130 | 0.2.131 | 0.2.131 | 0.2.131 | 0.2.131 | Wasm: исполнено | `getrandom@0.2.17 ^0.2.62 [all(any(target_arch = wasm32, target_arch = wasm64), target_os = unknown); opt:js; !default]`<br>`getrandom@0.3.4 ^0.2.98 [all(target_arch = wasm32, any(target_os = unknown, target_os = none)); opt:wasm_js; !default]`<br>`getrandom@0.4.4 ^0.2.98 [all(target_family = wasm, any(target_os = unknown, target_os = none)); opt:wasm_js; !default]`<br>`iana-time-zone@0.1.65 ^0.2.89 [all(target_arch = wasm32, target_os = unknown)]`<br>`js-sys@0.3.108 =0.2.131 [!default]`<br>`reqwest@0.12.28 ^0.2.89 [target_arch = wasm32]`<br>`reqwest@0.13.5 ^0.2.89 [all(target_arch = wasm32, any(target_os = unknown, target_os = none))]`<br>`rfd@0.18.0 ^0.2.69 [target_family = wasm]`<br>`uuid@1.30.0 ^0.2 [all(target_family = wasm, any(target_os = unknown, target_os = none)); opt:js; !default]`<br>`wasm-bindgen-futures@0.4.81 =0.2.131 [!default]`<br>`wasm-streams@0.4.2 ^0.2.95`<br>`wasm-streams@0.5.0 ^0.2.108`<br>`web-sys@0.3.108 =0.2.131 [!default]`<br>`web-time@1.1.0 ^0.2.70 [all(target_family = wasm, target_os = unknown); !default]` |
| 201 | RT | `wasm-bindgen-macro@0.2.130` | 0.2.130 | 0.2.131 | 0.2.131 | 0.2.131 | 0.2.131 | Wasm: исполнено | `wasm-bindgen@0.2.131 =0.2.131` |
| 202 | RT | `wasm-bindgen-macro-support@0.2.130` | 0.2.130 | 0.2.131 | 0.2.131 | 0.2.131 | 0.2.131 | Wasm: исполнено | `wasm-bindgen-macro@0.2.131 =0.2.131` |
| 203 | RT | `wasm-bindgen-shared@0.2.130` | 0.2.130 | 0.2.131 | 0.2.131 | 0.2.131 | 0.2.131 | Wasm: исполнено | `wasm-bindgen-macro-support@0.2.131 =0.2.131`<br>`wasm-bindgen@0.2.131 =0.2.131` |
| 204 | RT | `wasm-streams@0.4.2` | 0.4.2 | 0.7.1 ∅ | 0.4.2 | 0.4.2 | 0.4.2 | Удержать: × | `reqwest@0.12.28 ×^0.4 [target_arch = wasm32; opt:stream]` |
| 205 | RT | `wasm-streams@0.5.0` | 0.5.0 | 0.7.1 ∅ | 0.5.0 | 0.5.0 | 0.5.0 | Удержать: × | `reqwest@0.13.5 ×^0.5 [all(target_arch = wasm32, any(target_os = unknown, target_os = none)); opt:stream]` |
| 206 | RT | `weezl@0.1.12` | 0.1.12 | 0.2.1 | 0.1.12 | 0.1.12 | 0.1.12 | Удержать: × | `gif@0.14.2 ×^0.1.10`<br>`lopdf@0.42.0 ×^0.1`<br>`tiff@0.11.3 ×^0.1.10 [opt:lzw]` |
| 207 | T | `window-vibrancy@0.8.1` | 0.8.1 | 0.9.0 ∅ | — | 0.8.1 | 0.8.1 | Удержать: × | `tauri@2.13.1 ×^0.8.1 [target_os = macos] / ×^0.8.1 [windows]` |
| 208 | RT | `windows@0.62.2` | 0.62.2 | 0.101.0 ∅ | 0.62.2 | 0.62.2 | 0.62.2 | Удержать: × | `cpal@0.18.2 ×^0.62 [target_os = windows; +Win32_Media,Win32_Media_Audio,Win32_Foundation,Win32_Devices_Properties,Win32_Media_KernelStreaming,Win32_System_Com_StructuredStorage,Win32_System_Threading,Win32_System_Performance,Win32_Security,Win32_System_SystemServices,Win32_System_Variant,Win32_Media_Multimedia,Win32_UI_Shell_PropertiesSystem]`<br>`sysinfo@0.40.5 ×>=0.62, <0.63 [windows; opt:component,disk,gpu,network,system,user]`<br>`trash@5.4.2 ×^0.62 [windows; +Win32_Foundation,Win32_Storage_EnhancedStorage,Win32_System_Com_StructuredStorage,Win32_System_Variant,Win32_System_SystemServices,Win32_UI_Shell_PropertiesSystem]`<br>T: `tao@0.38.0 ×^0.62 [target_os = windows; +Win32_Devices_HumanInterfaceDevice,Win32_Foundation,Win32_Globalization,Win32_Graphics_Dwm,Win32_Graphics_Gdi,Win32_System_Com,Win32_System_Com_StructuredStorage,Win32_System_DataExchange,Win32_System_Diagnostics_Debug,Win32_System_LibraryLoader,Win32_System_Memory,Win32_System_Ole,Win32_System_Registry,Win32_System_SystemServices,Win32_System_Threading,Win32_System_WindowsProgramming,Win32_System_SystemInformation,Win32_UI_Accessibility,Win32_UI_Controls,Win32_UI_HiDpi,Win32_UI_Input_Ime,Win32_UI_Input_KeyboardAndMouse,Win32_UI_Input_Pointer,Win32_UI_Input_Touch,Win32_UI_Shell,Win32_UI_TextServices,Win32_UI_WindowsAndMessaging]`<br>T: `tauri-plugin-opener@2.7.3 ×^0.62 [windows; +Win32_Foundation,Win32_UI_Shell_Common,Win32_UI_WindowsAndMessaging,Win32_System_Com,Win32_System_Registry,Win32_Storage_FileSystem]`<br>T: `tauri-runtime-wry@2.14.0 ×^0.62 [windows; +Win32_Foundation,Win32_Graphics_Dwm,Win32_UI_WindowsAndMessaging]`<br>T: `tauri-runtime@2.13.1 ×^0.62 [windows; +Win32_Foundation,Win32_System_WinRT]`<br>T: `tauri@2.13.1 ×^0.62 [windows; +Win32_Foundation,Win32_UI,Win32_UI_WindowsAndMessaging,Win32_System_LibraryLoader,Win32_Graphics_Gdi]`<br>T: `webview2-com-sys@0.39.1 ×^0.62 [+Win32_Foundation,Win32_Globalization,Win32_System_Com,Win32_System_Ole,Win32_System_Variant,Win32_System_WinRT,Win32_UI_WindowsAndMessaging]`<br>T: `webview2-com@0.39.1 ×^0.62 [+Win32_Foundation,Win32_Globalization,Win32_System_Com,Win32_System_Ole,Win32_System_Variant,Win32_System_WinRT,Win32_UI_WindowsAndMessaging]`<br>T: `wry@0.58.2 ×^0.62 [target_os = windows; +Win32_Foundation,Win32_Graphics_Gdi,Win32_System_Com,Win32_System_Com_StructuredStorage,Win32_System_LibraryLoader,Win32_System_Ole,Win32_System_SystemInformation,Win32_System_SystemServices,Win32_UI_Shell,Win32_UI_WindowsAndMessaging,Win32_Globalization,Win32_UI_HiDpi,Win32_UI_Input,Win32_UI_Input_KeyboardAndMouse]` |
| 209 | RT | `windows_aarch64_gnullvm@0.52.6` | 0.52.6 | 0.53.1 | 0.52.6 | 0.52.6 | 0.52.6 | Удержать: × | `windows-targets@0.52.6 ×^0.52.6 [aarch64-pc-windows-gnullvm]` |
| 210 | T | `windows_aarch64_gnullvm@0.42.2` | 0.42.2 | 0.53.1 | — | 0.42.2 | 0.42.2 | Удержать: × | `windows-targets@0.42.2 ×^0.42.2 [aarch64-pc-windows-gnullvm]` |
| 211 | RT | `windows_aarch64_msvc@0.52.6` | 0.52.6 | 0.53.1 | 0.52.6 | 0.52.6 | 0.52.6 | Удержать: × | `windows-targets@0.52.6 ×^0.52.6 [all(target_arch = aarch64, target_env = msvc, not(windows_raw_dylib))]` |
| 212 | T | `windows_aarch64_msvc@0.42.2` | 0.42.2 | 0.53.1 | — | 0.42.2 | 0.42.2 | Удержать: × | `windows-targets@0.42.2 ×^0.42.2 [aarch64-pc-windows-msvc] / ×^0.42.2 [aarch64-uwp-windows-msvc]` |
| 213 | RT | `windows_i686_gnu@0.52.6` | 0.52.6 | 0.53.1 | 0.52.6 | 0.52.6 | 0.52.6 | Удержать: × | `windows-targets@0.52.6 ×^0.52.6 [all(target_arch = x86, target_env = gnu, not(target_abi = llvm), not(windows_raw_dylib))]` |
| 214 | T | `windows_i686_gnu@0.42.2` | 0.42.2 | 0.53.1 | — | 0.42.2 | 0.42.2 | Удержать: × | `windows-targets@0.42.2 ×^0.42.2 [i686-pc-windows-gnu] / ×^0.42.2 [i686-uwp-windows-gnu]` |
| 215 | RT | `windows_i686_gnullvm@0.52.6` | 0.52.6 | 0.53.1 | 0.52.6 | 0.52.6 | 0.52.6 | Удержать: × | `windows-targets@0.52.6 ×^0.52.6 [i686-pc-windows-gnullvm]` |
| 216 | RT | `windows_i686_msvc@0.52.6` | 0.52.6 | 0.53.1 | 0.52.6 | 0.52.6 | 0.52.6 | Удержать: × | `windows-targets@0.52.6 ×^0.52.6 [all(target_arch = x86, target_env = msvc, not(windows_raw_dylib))]` |
| 217 | T | `windows_i686_msvc@0.42.2` | 0.42.2 | 0.53.1 | — | 0.42.2 | 0.42.2 | Удержать: × | `windows-targets@0.42.2 ×^0.42.2 [i686-pc-windows-msvc] / ×^0.42.2 [i686-uwp-windows-msvc]` |
| 218 | RT | `windows_x86_64_gnu@0.52.6` | 0.52.6 | 0.53.1 | 0.52.6 | 0.52.6 | 0.52.6 | Удержать: × | `windows-targets@0.52.6 ×^0.52.6 [all(target_arch = x86_64, target_env = gnu, not(target_abi = llvm), not(windows_raw_dylib))]` |
| 219 | T | `windows_x86_64_gnu@0.42.2` | 0.42.2 | 0.53.1 | — | 0.42.2 | 0.42.2 | Удержать: × | `windows-targets@0.42.2 ×^0.42.2 [x86_64-pc-windows-gnu] / ×^0.42.2 [x86_64-uwp-windows-gnu]` |
| 220 | RT | `windows_x86_64_gnullvm@0.52.6` | 0.52.6 | 0.53.1 | 0.52.6 | 0.52.6 | 0.52.6 | Удержать: × | `windows-targets@0.52.6 ×^0.52.6 [x86_64-pc-windows-gnullvm]` |
| 221 | T | `windows_x86_64_gnullvm@0.42.2` | 0.42.2 | 0.53.1 | — | 0.42.2 | 0.42.2 | Удержать: × | `windows-targets@0.42.2 ×^0.42.2 [x86_64-pc-windows-gnullvm]` |
| 222 | RT | `windows_x86_64_msvc@0.52.6` | 0.52.6 | 0.53.1 | 0.52.6 | 0.52.6 | 0.52.6 | Удержать: × | `windows-targets@0.52.6 ×^0.52.6 [all(any(target_arch = x86_64, target_arch = arm64ec), target_env = msvc, not(windows_raw_dylib))]` |
| 223 | T | `windows_x86_64_msvc@0.42.2` | 0.42.2 | 0.53.1 | — | 0.42.2 | 0.42.2 | Удержать: × | `windows-targets@0.42.2 ×^0.42.2 [x86_64-pc-windows-msvc] / ×^0.42.2 [x86_64-uwp-windows-msvc]` |
| 224 | RT | `windows-collections@0.3.2` | 0.3.2 | 0.101.0 ∅ | 0.3.2 | 0.3.2 | 0.3.2 | Удержать: × | `windows@0.62.2 ×^0.3.2 [!default]` |
| 225 | RT | `windows-core@0.62.2` | 0.62.2 | 0.101.0 ∅ | 0.62.2 | 0.62.2 | 0.62.2 | Удержать: × | `cpal@0.18.2 ×^0.62 [target_os = windows]`<br>`iana-time-zone@0.1.65 ×>=0.56, <=0.62 [target_os = windows]`<br>`windows-collections@0.3.2 ×^0.62.2 [!default]`<br>`windows-future@0.3.2 ×^0.62.2 [!default]`<br>`windows-numerics@0.3.1 ×^0.62.2 [!default]`<br>`windows@0.62.2 ×^0.62.2 [!default]`<br>T: `tao@0.38.0 ×^0.62 [target_os = windows]`<br>T: `webview2-com-sys@0.39.1 ×^0.62`<br>T: `webview2-com@0.39.1 ×^0.62`<br>T: `wry@0.58.2 ×^0.62 [target_os = windows]` |
| 226 | RT | `windows-future@0.3.2` | 0.3.2 | 0.101.0 ∅ | 0.3.2 | 0.3.2 | 0.3.2 | Удержать: × | `windows@0.62.2 ×^0.3.2 [!default]` |
| 227 | RT | `windows-implement@0.60.2` | 0.60.2 | 0.101.0 ∅ | 0.60.2 | 0.60.2 | 0.60.2 | Удержать: × | `windows-core@0.62.2 ×^0.60.2 [!default]` |
| 228 | RT | `windows-interface@0.59.3` | 0.59.3 | 0.101.0 ∅ | 0.59.3 | 0.59.3 | 0.59.3 | Удержать: × | `windows-core@0.62.2 ×^0.59.3 [!default]` |
| 229 | RT | `windows-link@0.2.1` | 0.2.1 | 0.101.0 | 0.2.1 | 0.2.1 | 0.2.1 | Удержать: × | `chrono@0.4.46 ×^0.2 [windows; opt:winapi]`<br>`jiff@0.2.46 ×^0.2.1 [windows; opt:tz-system]`<br>`jiff@1.1.1 ×^0.2.1 [windows; opt:tz-system]`<br>`jni@0.22.4 ×^0.2 [windows]`<br>`libloading@0.8.9 ×^0.2 [windows]`<br>`libloading@0.9.1 ×^0.2 [windows]`<br>`parking_lot_core@0.9.12 ×^0.2.0 [windows]`<br>`windows-core@0.62.2 ×^0.2.1 [!default]`<br>`windows-future@0.3.2 ×^0.2.1 [!default]`<br>`windows-numerics@0.3.1 ×^0.2.1 [!default]`<br>`windows-registry@0.6.1 ×^0.2.1 [!default]`<br>`windows-result@0.4.1 ×^0.2.1 [!default]`<br>`windows-strings@0.5.1 ×^0.2.1 [!default]`<br>`windows-sys@0.61.2 ×^0.2.1 [!default]`<br>`windows-threading@0.2.1 ×^0.2.1 [!default]`<br>T: `gethostname@1.1.0 ×^0.2.1 [windows]`<br>T: `windows-version@0.1.7 ×^0.2.1 [!default]` |
| 230 | RT | `windows-numerics@0.3.1` | 0.3.1 | 0.101.0 ∅ | 0.3.1 | 0.3.1 | 0.3.1 | Удержать: × | `windows@0.62.2 ×^0.3.1 [!default]` |
| 231 | RT | `windows-registry@0.6.1` | 0.6.1 | 0.101.0 | 0.6.1 | 0.6.1 | 0.6.1 | Удержать: × | `machine-uid@0.6.0 ×^0.6.1 [windows]`<br>T: `auto-launch@0.6.1 ×>=0.5, <=0.6 [windows]` |
| 232 | RT | `windows-result@0.4.1` | 0.4.1 | 0.101.0 | 0.4.1 | 0.4.1 | 0.4.1 | Удержать: × | `windows-core@0.62.2 ×^0.4.1 [!default]`<br>`windows-registry@0.6.1 ×^0.4.1 [!default]` |
| 233 | RT | `windows-strings@0.5.1` | 0.5.1 | 0.101.0 | 0.5.1 | 0.5.1 | 0.5.1 | Удержать: × | `windows-core@0.62.2 ×^0.5.1 [!default]`<br>`windows-registry@0.6.1 ×^0.5.1 [!default]` |
| 234 | RT | `windows-sys@0.52.0` | 0.52.0 | 0.101.0 | 0.52.0 | 0.52.0 | 0.52.0 | Удержать: × | `ring@0.17.14 ×^0.52 [all(all(target_arch = aarch64, target_endian = little), target_os = windows); +Win32_Foundation,Win32_System_Threading]` |
| 235 | T | `windows-sys@0.45.0` | 0.45.0 | 0.101.0 | — | 0.45.0 | 0.45.0 | Удержать: × | `jni@0.21.1 ×^0.45.0 [windows; +Win32_Globalization]` |
| 236 | T | `windows-sys@0.59.0` | 0.59.0 | 0.101.0 | — | 0.59.0 | 0.59.0 | Удержать: × | `global-hotkey@0.8.0 ×^0.59 [target_os = windows; +Win32_UI_WindowsAndMessaging,Win32_Foundation,Win32_System_SystemServices,Win32_Graphics_Gdi,Win32_UI_Shell,Win32_UI_Input_KeyboardAndMouse]` |
| 237 | RT | `windows-targets@0.52.6` | 0.52.6 | 0.53.5 | 0.52.6 | 0.52.6 | 0.52.6 | Удержать: × | `windows-sys@0.52.0 ×^0.52.0`<br>T: `windows-sys@0.59.0 ×^0.52.6` |
| 238 | T | `windows-targets@0.42.2` | 0.42.2 | 0.53.5 | — | 0.42.2 | 0.42.2 | Удержать: × | `windows-sys@0.45.0 ×^0.42.1 [not(windows_raw_dylib)]` |
| 239 | RT | `windows-threading@0.2.1` | 0.2.1 | 0.101.0 ∅ | 0.2.1 | 0.2.1 | 0.2.1 | Удержать: × | `windows-future@0.3.2 ×^0.2.1 [!default]` |
| 240 | T | `windows-version@0.1.7` | 0.1.7 | 0.101.0 ∅ | — | 0.1.7 | 0.1.7 | Удержать: × | `tao@0.38.0 ×^0.1 [target_os = windows]`<br>`window-vibrancy@0.8.1 ×^0.1 [target_os = windows]`<br>`wry@0.58.2 ×^0.1 [target_os = windows]` |
| 241 | RT | `wit-bindgen@0.57.1` | 0.57.1 | 0.64.1 ∅ | 0.57.1 | 0.57.1 | 0.57.1 | Удержать: × | `wasip2@1.0.4+wasi-0.2.12 ×^0.57.1 [!default]` |
| 242 | T | `x11rb@0.13.2` | 0.13.2 | 0.14.0 ∅ | — | 0.13.2 | 0.13.2 | Удержать: × | `global-hotkey@0.8.0 ×^0.13.1 [any(target_os = linux, target_os = dragonfly, target_os = freebsd, target_os = openbsd, target_os = netbsd); +xkb]` |
| 243 | T | `x11rb-protocol@0.13.2` | 0.13.2 | 0.14.0 ∅ | — | 0.13.2 | 0.13.2 | Удержать: × | `x11rb@0.13.2 ×^0.13.2 [!default; +std]` |
| 244 | T | `zbus@5.19.0` | 5.19.0 | 6.8.0 ∅ | — | 5.19.0 | 5.19.0 | Удержать: × | `tauri-plugin-opener@2.7.3 ×^5.9 [any(target_os = linux, target_os = dragonfly, target_os = freebsd, target_os = netbsd, target_os = openbsd)]`<br>`tauri-plugin-single-instance@2.5.5 ×^5.9 [target_os = linux]` |
| 245 | T | `zbus_macros@5.19.0` | 5.19.0 | 6.8.0 ∅ | — | 5.19.0 | 5.19.0 | Удержать: × | `zbus@5.19.0 ×^5.19.0` |
| 246 | RT | `zip@8.6.0` | 8.6.0 | 9.10.1 | 8.6.0 | 8.6.0 | 8.6.0 | Удержать: × | `docx-rs@0.4.22 ×^8.6.0 [!default; +deflate]` |

## Исчезнувшие и новые Package ID

Полная разность множеств ID между снимком и базой проверки, включая прямые, git и локальные пакеты. Смена версии — один исчезнувший и один новый ID, не два независимых решения. В последнем столбце номер отсылает к родителям и решению выше.

| Граф | Узлов 25.12 | Исчезло | Появилось | Сейчас | Реестр / git / path | Рёбер сейчас |
| --- | ---: | ---: | ---: | ---: | --- | ---: |
| R | 664 | 45 | 46 | 665 | 644 / 14 / 7 | 1979 |
| T | 848 | 54 | 53 | 847 | 825 / 14 / 8 | 2893 |

| Граф | Исчез | Появился | Связь |
| --- | --- | --- | --- |
| RT | `ab_glyph@0.2.32` | `ab_glyph@0.2.33` | № 1 |
| RT | `audio-post@0.1.0#a9924fbe` | `audio-post@0.1.0#ccd4e701` | git, от speech-server |
| RT | `autotools@0.2.7` | — | снят с прежним mp3lame-sys |
| RT | `dub-core@2.0.0#c0cf7621` | — | остался #7abecbd2 |
| RT | `espeak-ng@0.2.0` | `espeak-ng@0.4.0` | прямая |
| RT | `espeak-ng-data-dict-ar@0.2.0` | `espeak-ng-data-dict-ar@0.3.0` | № 89 |
| RT | `espeak-ng-data-dict-cmn@0.2.0` | `espeak-ng-data-dict-cmn@0.3.0` | № 90 |
| RT | `espeak-ng-data-dict-de@0.2.0` | `espeak-ng-data-dict-de@0.3.0` | № 91 |
| RT | `espeak-ng-data-dict-en@0.2.0` | `espeak-ng-data-dict-en@0.3.0` | № 92 |
| RT | `espeak-ng-data-dict-es@0.2.0` | `espeak-ng-data-dict-es@0.3.0` | № 93 |
| RT | `espeak-ng-data-dict-fr@0.2.0` | `espeak-ng-data-dict-fr@0.3.0` | № 94 |
| RT | `espeak-ng-data-dict-hi@0.2.0` | `espeak-ng-data-dict-hi@0.3.0` | № 95 |
| RT | `espeak-ng-data-dict-it@0.2.0` | `espeak-ng-data-dict-it@0.3.0` | № 96 |
| RT | `espeak-ng-data-dict-ja@0.2.0` | `espeak-ng-data-dict-ja@0.3.0` | № 97 |
| RT | `espeak-ng-data-dict-ko@0.2.0` | `espeak-ng-data-dict-ko@0.3.0` | № 98 |
| RT | `espeak-ng-data-dict-pl@0.2.0` | `espeak-ng-data-dict-pl@0.3.0` | № 99 |
| RT | `espeak-ng-data-dict-pt@0.2.0` | `espeak-ng-data-dict-pt@0.3.0` | № 100 |
| RT | `espeak-ng-data-dict-ru@0.2.0` | `espeak-ng-data-dict-ru@0.3.0` | № 101 |
| RT | `espeak-ng-data-dict-tr@0.2.0` | `espeak-ng-data-dict-tr@0.3.0` | № 102 |
| RT | `espeak-ng-data-dict-uk@0.2.0` | `espeak-ng-data-dict-uk@0.3.0` | № 103 |
| RT | `espeak-ng-data-phonemes@0.2.0` | `espeak-ng-data-phonemes@0.3.0` | № 104 |
| RT | — | `hashbrown@0.16.1` | safetensors ^0.16 (+serde) |
| RT | `js-sys@0.3.107` | `js-sys@0.3.108` | № 128 |
| RT | `libc@0.2.191` | `libc@0.2.192` | прямая |
| RT | `lzma-rust2@0.25.0` | `lzma-rust2@0.27.0` | прямая |
| RT | `minisign-verify@0.3.0` | `minisign-verify@0.3.2` | прямая |
| RT | `mp3lame-encoder@0.2.5` | `mp3lame-encoder@0.3.0` | № 146 |
| RT | `mp3lame-sys@0.1.11` | `mp3lame-sys@0.2.0` | № 148 |
| T | `nix@0.32.0` | — | в R остался 0.32.0; T см. № 148 |
| RT | `owned_ttf_parser@0.25.1` | `owned_ttf_parser@0.25.3` | № 30 |
| RT | `roxmltree@0.21.2` | `roxmltree@0.21.3` | прямая |
| RT | `rubato@5.1.0` | `rubato@5.1.1` | прямая |
| RT | — | `safetensors@0.8.0` | speech-server =0.8.0 |
| T | `softbuffer@0.4.8` | — | снят с прежним tauri-runtime-wry |
| RT | — | `speech-ipa-proposal@0.1.0` | локальный, от speech-server |
| RT | `studio-hub-client@0.1.0#365c2b75` | — | остался #096595d4 |
| RT | `tar@0.4.46` | `tar@0.4.47` | прямая |
| T | `tauri@2.13.0` | `tauri@2.13.1` | прямая |
| T | `tauri-build@2.8.0` | `tauri-build@2.8.1` | прямая |
| T | `tauri-codegen@2.8.0` | `tauri-codegen@2.8.1` | № 40 |
| T | `tauri-macros@2.8.0` | `tauri-macros@2.8.1` | № 41 |
| T | `tauri-runtime@2.13.0` | `tauri-runtime@2.13.1` | № 43 |
| T | `tauri-runtime-wry@2.13.0` | `tauri-runtime-wry@2.14.0` | № 187 |
| T | `tauri-utils@2.11.0` | `tauri-utils@2.11.1` | № 44 |
| RT | `tokio@1.54.1` | `tokio@1.55.0` | прямая |
| RT | `tracing@0.1.44` | `tracing@0.1.45` | прямая |
| RT | `tracing-attributes@0.1.31` | `tracing-attributes@0.1.32` | № 47 |
| RT | `tracing-subscriber@0.3.23` | `tracing-subscriber@0.3.24` | прямая |
| RT | `trash@5.4.0` | `trash@5.4.2` | прямая |
| RT | — | `uccharan@1.2.2#d9ca4bc8` | speech-ipa-proposal =1.2.2, !default |
| RT | `uuid@1.29.3` | `uuid@1.30.0` | прямая |
| RT | `wasm-bindgen@0.2.130` | `wasm-bindgen@0.2.131` | № 200 |
| RT | `wasm-bindgen-futures@0.4.80` | `wasm-bindgen-futures@0.4.81` | № 50 |
| RT | `wasm-bindgen-macro@0.2.130` | `wasm-bindgen-macro@0.2.131` | № 201 |
| RT | `wasm-bindgen-macro-support@0.2.130` | `wasm-bindgen-macro-support@0.2.131` | № 202 |
| RT | `wasm-bindgen-shared@0.2.130` | `wasm-bindgen-shared@0.2.131` | № 203 |
| RT | `web-sys@0.3.107` | `web-sys@0.3.108` | № 51 |
| RT | `zip@9.9.0` | `zip@9.10.1` | прямая |

## Чем отличаются полные графы

В текущих lock 664 общих ID, **только R** — `nix@0.32.0`, **только T** — 183 ID. Сравнение множеств дочерних ID у каждого общего родителя даёт 13 различий. В таблице ниже приведены только отличающиеся рёбра, не полное содержимое секций.

| Общий родитель | Только в R | Только в T | Условие |
| --- | --- | --- | --- |
| ahash 0.8.17 | getrandom 0.3.4 | — | optional `>=0.3.1, <0.5`; в обоих есть 0.4.4 (в частности wasm32, `^0.4 +wasm_js`) |
| bitflags 2.13.2 | — | serde_core 1.0.230 | optional ^1.0.228 |
| cairo-sys-rs 0.22.9 | — | glib-sys 0.22.11 | optional ^0.22.0 |
| ndk 0.9.0 | — | raw-window-handle 0.6.2 | optional rwh_06 ^0.6 |
| objc2 0.6.5 | — | objc2-exception-helper 0.1.1 | optional ^0.1.1 |
| objc2-app-kit 0.3.2 | — | objc2-core-foundation 0.3.2, objc2-quartz-core 0.3.2 | optional ^0.3.2; второй только Apple |
| semver 1.0.28 | — | serde_core, serde 1.0.230 | optional ^1.0.220; serde_core под именем serde, собственно serde под `cfg(any())` |
| speech-engines 0.5.0 | tempfile 3.27.0 | — | dev ^3 |
| speech-setup 0.5.0 | dub-asr, dub-core 2.0.0 #7abecbd2, tempfile 3.27.0, uuid 1.30.0 | — | dev: cuda, ort, ^3 и ^1 +v4 соответственно |
| tempfile 3.27.0 | getrandom 0.3.4 | getrandom 0.4.4 | optional `>=0.3.0, <0.5` на Unix, Windows, WASI |
| url 2.5.9 | — | serde_derive 1.0.230 | optional ^1.0 |
| uuid 1.30.0 | — | serde_core 1.0.230 | optional ^1.0.221 |
| zip 9.10.1 | nix 0.32.0, windows-sys 0.61.2 | nix 0.31.4, windows-sys 0.101.0 | macOS/BSD и Windows соответственно; диапазоны ниже |

### Ветки, которые нельзя объединять по имени

- **Архивы.** В R/T `docx-rs 0.4.22` удерживает zip 8.6.0, а server/setup используют ^9 без default, с deflate. К zip 9.10.1 также ведут rbook 0.7.13 (^9.5.1) и только в T tauri-plugin-updater 2.14.1 (^9). На macOS, FreeBSD, OpenBSD, NetBSD и DragonFly zip 9 принимает nix `>=0.30.0, <0.33.0` с fs; в T ограничение os_info ^0.31 позволяет разделить 0.31.4 с zip. В R это отдельная 0.32.0.
- **Windows.** От zip 9 идёт `windows-sys >=0.60.0, <0.102.0`. Только в T есть 0.101.0: её также берут async-signal 0.2.15 и polling 3.12.0 (^0.101), dirs-sys 0.5.0 (>=0.59.0). Это не миграция server/sys: в R/T прямые ^0.61 для Job Objects и загрузки DLL остаются на 0.61.2, как и dub-sep ^0.61. Старые 0.52.0 (ring, little-endian Windows ARM64), 0.45.0 (jni 0.21.1, T) и 0.59.0 (global-hotkey, T) и их windows-targets нельзя свести к одной версии по выводу для хоста.
- **PDF и числа.** В R/T прямая `lopdf =0.47.0` закреплена из-за GoToR и вложенных закладок, `pdf-extract 0.12.1 → lopdf ^0.42` сохраняет 0.42.0 с wasm_js. Для `num-bigint 0.4.8` server, dub-core, num2words2-core и bigdecimal требуют ^0.4, fraction ^0.4.8, num ^0.4.5 и num-rational ^0.4.0. Версия 0.5.1 не подходит. У num2words2-core теперь есть и прямой родитель server.
- **Токенизация.** В обоих графах `tokenizers 0.23.2` нужен server/text (^0.23) и parakeet-rs 0.4.4 (^0.23.2), везде без default с onig. Версия 1.0.1 не предоставляет onig и прежний get_offsets. `fancy-regex =0.20.2` в server/text не заменяет ^0.19 от jsonschema.
- **Оболочка.** Только T: tauri 2.13.1 требует build ^2.8.1, macros ~2.8.1, runtime ~2.13.1, runtime-wry ~2.14.0, utils ~2.11.1. Поэтому старый предел 2.13.0 для runtime-wry уже неприменим. Общий вспомогательный tauri-plugin всё ещё 2.8.0; не путать его с tauri-build 2.8.1. У rfd в server и desktop сохранены `default-features=false, gtk3`.
- **Git и ONNX.** В R/T единственный `dub-core@2.0.0` из `https://github.com/timoncool/dub-studio?rev=7abecbd2af248395c2e968c978eb64ead89c3b30`. Второго ID с c0cf7621 нет. В каждом lock по одному `ort` и `ort-sys` 2.0.0-rc.15 (точное требование ort к sys). Server/text запрашивают load-dynamic, tracing, api-31, cuda без default. Это не доказывает путь загруженной DLL, единственность состояния в процессе или исправление #76.

### Контроль

Cargo и rustc 1.100.0, Windows. Для каждого манифеста отдельно выполнены `cargo tree --locked --offline --manifest-path <манифест> --duplicates` и тот же вызов с `-i dub-core` вместо `--duplicates`. В R 49, в T 63 разных имени в заголовках дубликатов; повторные строки одного ID не считались отдельными версиями. В обоих обратных деревьях один корень dub-core 2.0.0 #7abecbd2. Вывод ограничен хостом: например, 0.52.0 windows-sys есть в обоих lock, но не в этих заголовках. Проверка дерева не заменяет сборку для иных targets, запуск движков или тесты новых версий.
