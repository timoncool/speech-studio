# SPE-R31-RELEASE — проверка доставки, 31.12.2026

**Выпуск не подтверждён.** База Speech Studio: `05030ee03a78fb756f3d9c738cfcb974934d15a0`. Подтверждённых публикаций в этой проверке нет. Это не означает, что файлов нет на GitHub. Сборку, упаковку, подписание и публикацию не выполняли.

## Speech Studio 0.7.0

Версия совпадает в `desktop/src-tauri/tauri.conf.json` и соседнем `Cargo.toml`. Это версия исходников, не свидетельство существования тега. По `scripts/build-release.ps1:97–99` и `scripts/check-release-sums.ps1:86–90` ожидаются следующие URL. Прочерк означает, что нет данных для проверки SHA-256.

| Файл и ожидаемый URL для v0.7.0 | SHA-256 |
|---|---|
| [Speech.Studio_0.7.0_x64-setup.exe](https://github.com/timoncool/speech-studio/releases/download/v0.7.0/Speech.Studio_0.7.0_x64-setup.exe) | — |
| [Speech-Studio-0.7.0-portable-windows-x64.zip](https://github.com/timoncool/speech-studio/releases/download/v0.7.0/Speech-Studio-0.7.0-portable-windows-x64.zip) | — |
| [Speech-Studio-0.7.0-linux-amd64-experimental.deb](https://github.com/timoncool/speech-studio/releases/download/v0.7.0/Speech-Studio-0.7.0-linux-amd64-experimental.deb) | — |
| [Speech-Studio-0.7.0-linux-x86_64-experimental.AppImage](https://github.com/timoncool/speech-studio/releases/download/v0.7.0/Speech-Studio-0.7.0-linux-x86_64-experimental.AppImage) | — |
| [Speech-Studio-0.7.0-macos-arm64.dmg](https://github.com/timoncool/speech-studio/releases/download/v0.7.0/Speech-Studio-0.7.0-macos-arm64.dmg) | — |
| [SHA256SUMS.txt](https://github.com/timoncool/speech-studio/releases/download/v0.7.0/SHA256SUMS.txt) | — |
| [Speech.Studio_0.7.0_x64-setup.exe.sig](https://github.com/timoncool/speech-studio/releases/download/v0.7.0/Speech.Studio_0.7.0_x64-setup.exe.sig) | — |
| [latest.json](https://github.com/timoncool/speech-studio/releases/download/v0.7.0/latest.json) | — |

Первые пять файлов входят в итоговый список сумм. Остальные три — служебные файлы сборки; отдельную публикацию подписи не подтверждали. Рабочий адрес обновлений: https://github.com/timoncool/speech-studio/releases/latest/download/latest.json .

## Отдельные пакеты audiocpp_server

Встроенные значения из `crates/acpp-server/src/asset.rs:129–187`, используемые в `crates/speech-setup/src/lib.rs:242–258,442–458,672–677`. Не использованы константы из модуля legacy. Размеры и суммы **ожидаемые**, а не измеренные по полученным файлам.

| Тег | Файл и URL | Байт | SHA-256 |
|---|---|---:|---|
| server-b257ecbf | [audiocpp-server-win-cuda13-x64.zip](https://github.com/timoncool/audio.cpp/releases/download/server-b257ecbf/audiocpp-server-win-cuda13-x64.zip) | 141810158 | `9aa6a886353169669c5c9d832ae9c0bcf414387208a4e8d7f027a6613e17a927` |
| server-b257ecbf | [audiocpp-server-win-cuda12-x64.zip](https://github.com/timoncool/audio.cpp/releases/download/server-b257ecbf/audiocpp-server-win-cuda12-x64.zip) | 189343484 | `17dd9fbdd60b1c1b9ced2109d88b8ad70bcbba6d0598a826fca00ef7f6c2a0e1` |
| server-b257ecbf | [audiocpp-server-win-vulkan-x64.zip](https://github.com/timoncool/audio.cpp/releases/download/server-b257ecbf/audiocpp-server-win-vulkan-x64.zip) | 40680890 | `74325ed6eaa0c2839c10cb27ac4ed98869eea16ba8bdbd6a0dfbb88cdc9b43fe` |
| server-b257ecbf | [audiocpp-server-win-cpu-x64.zip](https://github.com/timoncool/audio.cpp/releases/download/server-b257ecbf/audiocpp-server-win-cpu-x64.zip) | 23394709 | `3264e9ec94c41e85ca3733422c98e2a49152e79d8c15b3fb71278215d291b62e` |
| server-b257ecbf | [audiocpp-server-linux-cuda13-x64.tar.gz](https://github.com/timoncool/audio.cpp/releases/download/server-b257ecbf/audiocpp-server-linux-cuda13-x64.tar.gz) | 155960253 | `f28bb6537a3f5fbd5565258dd45ccc56a23c6d7618f447ae010777d68ee51e0c` |
| server-b257ecbf | [audiocpp-server-linux-cuda12-x64.tar.gz](https://github.com/timoncool/audio.cpp/releases/download/server-b257ecbf/audiocpp-server-linux-cuda12-x64.tar.gz) | 203802062 | `6a02cead788e4c1ce54b38fa428e9be529d09b978c5dee058370a4fd53bd2822` |
| server-b257ecbf | [audiocpp-server-linux-vulkan-x64.tar.gz](https://github.com/timoncool/audio.cpp/releases/download/server-b257ecbf/audiocpp-server-linux-vulkan-x64.tar.gz) | 54377753 | `447640c26e1a246bb88ac91a5c111c8a4acb779f673473802fd8c1104ee6a08b` |
| server-b257ecbf | [audiocpp-server-linux-cpu-x64.tar.gz](https://github.com/timoncool/audio.cpp/releases/download/server-b257ecbf/audiocpp-server-linux-cpu-x64.tar.gz) | 36823392 | `d5fdb22e1b069e8712705391af53d0364cf35d89aceb4f47a892d2b54595a43b` |
| server-6d6cb6a5 | [audiocpp-server-macos-arm64-metal.tar.gz](https://github.com/timoncool/audio.cpp/releases/download/server-6d6cb6a5/audiocpp-server-macos-arm64-metal.tar.gz) | 17535293 | `fa5afc009fbafb09c48bfc48b8e15a77256d52623d72bd855d0f0664ddb1f345` |

**Расхождение тегов:** Metal закреплён за server-6d6cb6a5, остальные восемь — за server-b257ecbf. Не считать Metal проверенным на b257ecbf. Для единого выпуска нужен результат CI на целевом теге либо подтверждение совместимости отдельной версии.

## Доказательства и ограничения

- `rg -n "version|endpoints|latest.json" desktop/src-tauri/tauri.conf.json` и `rg -n "version =" desktop/src-tauri/Cargo.toml` — код 0, соответственно `"version": "0.7.0"` и `version = "0.7.0"`.
- `rg -n "url:|size:|sha256:" crates/acpp-server/src/asset.rs -m 30` — код 0, девять полных наборов выше.
- `rg --files --hidden --no-ignore release -g "*.zip" -g "*.exe" -g "*.json" -g "*.txt" -g "*.dmg" -g "*.deb" -g "*.AppImage"` — код 1: `rg: release: IO error for operation on release: Не удается найти указанный файл. (os error 2)`.
- `rg --files --no-ignore "D:/Projects/TEMP/music-studios/speech-studio/release" -g "SHA256SUMS.txt" -g "latest.json" -g "*0.7.0*"` — код 1, без совпадений.
- Контракт работника исключает внешние запросы, скачивание, запуск релизных скриптов, установщиков и GPU. Нет ответов GitHub Releases, бинарных файлов для сверки, журнала установки и отката. Приёмка TypeScript и Git не проверяет доставку.

### Приёмка

| Команда PowerShell | Код | Вывод |
|---|---:|---|
| `node "$env:AGENT_SUPERVISOR_ACCEPTANCE_CLI"` | 1 | `"passed":false`, tsc app: `"exit_code":null`, `spawn failed: spawn EPERM`; остальные проверки не запущены |
| `frontend/node_modules/.bin/tsc.cmd -p frontend/tsconfig.app.json --incremental false` | 0 | без вывода |
| `frontend/node_modules/.bin/tsc.cmd -p frontend/tsconfig.node.json --incremental false` | 0 | без вывода |
| `git diff --check` | 0 | без вывода; новые неиндексированные файлы не проверяет |

Прямые проверки не заменяют успешный результат CLI.

## Что остаётся до допуска (не выполнялось)

1. По `audiocpp-server-release.md` и чек-листу совместимости проверить чистую ревизию studio, тег server-<sha8>, последовательные сборки Windows, затем Linux, Metal через `studio-macos-server.yml`. Проверить содержимое каждого архива в чистом каталоге: только сервер, нужные модули ggml и библиотеки платформы (Windows — варианты CPU, VC145 и vcomp140; Linux — libgomp). Не включать CUDA runtime, модели, логи и каталоги сборки. Проверить `--version`, `--list-devices`, baseline CPU, для Linux — режим 0755, RUNPATH и ldd, для Metal — Mach-O arm64 и ревизию. Сверить для обоих тегов `gh release view <тег> --repo timoncool/audio.cpp --json assets` с таблицей и SHA-256 фактических архивов.
2. Пройти сборочные проверки из `desktop/src-tauri/STAGING.md`. Сверить portable ZIP с exe, staging и portable.flag. После добавления Linux и macOS заменить промежуточные суммы Windows командой `scripts\check-release-sums.ps1 -ReleaseDir release\0.7.0 -Version 0.7.0 -Write` только в каталоге кандидата. Проверить чистую установку и запуск каждого пакета. Не публиковать до успешной проверки.
3. Для проверки публикации сохранить ответ `https://api.github.com/repos/timoncool/speech-studio/releases/tags/v0.7.0`, проверить публичный статус и URL. На заново полученных файлах выполнить `scripts\check-release-sums.ps1 -ReleaseDir release\0.7.0 -Version 0.7.0 -ReleaseJson release-v0.7.0.json` без записи: нужны пять совпадений имени, размера, digest и сумм из опубликованного файла.
4. На копии данных предыдущей подтверждённой версии проверить Windows-обновление: обе записи windows-x86_64 и windows-x86_64-nsis должны указывать на один EXE с одной действительной подписью. Проверить отказ при подмене, перезапуск и открытие проекта. Отдельно проверить восстановление прежнего приложения и данных из резервной копии, не предполагая автоматического понижения версии.
5. Для компонентов проверить update, прерывание до фиксации и rollback с повторным запуском и сверкой версии и хэша прежнего бинарника. По `docs/PORT-CONTRACT.md:128` откат каталога меняет только метаданные и не доказывает откат программы.
