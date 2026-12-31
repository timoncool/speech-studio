# Сборка релиза и staging бандла

Релиз собирает один скрипт: `scripts/build-release.ps1` (PowerShell 5.1, файл в UTF-8 с BOM). Версия берётся из
`desktop/src-tauri/tauri.conf.json` и обязана совпадать с `version` в `desktop/src-tauri/Cargo.toml`.

`tauri.conf.json` держит `bundle.active` = false (обычный `tauri build` даёт только exe), а его
`beforeBundleCommand` падает с подсказкой для `tauri build --bundles …` и `tauri bundle`: установщик без
ресурсов staging не собрать. `tauri.bundle.conf.json` включает бандл и снимает эту заглушку.

```powershell
# проверка входов без сборки
scripts\build-release.ps1 -DryRun -ModelsSource "F:\AI\Speech Studio"
# тесты + фронт + staging, без tauri build
scripts\build-release.ps1 -StopAfterStaging -ModelsSource "F:\AI\Speech Studio"
# полный релиз (ключ и пароль — в окружении или в %USERPROFILE%\.tauri)
$env:TAURI_SIGNING_PRIVATE_KEY_PASSWORD = "..."
scripts\build-release.ps1 -ReleaseNotes "..." -ModelsSource "F:\AI\Speech Studio"
```

Что делает полный прогон:

1. Гейт: фронт (`npm ci` при отсутствии `node_modules`, `npm run test` если такой скрипт есть, `npm run build`),
   затем `cargo test --workspace` и `cargo test --manifest-path desktop/src-tauri/Cargo.toml`. Фронт идёт первым:
   оболочка вшивает `frontend/dist` при компиляции, а `dist` в git не лежит.
2. Staging в `desktop/src-tauri/staging/` (каталог генерируется, в git не попадает): `frontend/dist` и
   `models/higgs-engine` (только VC++-рантайм). Сервер встроен в
   exe оболочки, отдельный `speech-server.exe` в бандл не кладётся.
3. `tauri build --config tauri.bundle.conf.json` (он добавляет `bundle.resources` на staging, то же: `npm run bundle`
   в `desktop/`): NSIS с подписью
   обновлений из `TAURI_SIGNING_PRIVATE_KEY` / `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`. Обычная сборка и `tauri dev`
   идут по `tauri.conf.json` и staging не требуют. До замены файлов прошлого релиза скрипт проверяет подпись
   установщика офлайн через `speech-server` (`verify_windows_updater`).
4. `release/<версия>/`: `Speech.Studio_<версия>_x64-setup.exe` и `.sig`, портативный ZIP и
   `latest.json` (UTF-8 без BOM, `url` с точками вместо пробелов): платформы `windows-x86_64` (NSIS, запасная),
   `windows-x86_64-nsis` с подписью того же установщика. `SHA256SUMS.txt` — промежуточные контрольные суммы
   Windows для установщика и ZIP. MSI не собирается.

`models/higgs-engine` в git не лежит (gitignore): источник задаётся `-ModelsSource` (по умолчанию
корень репозитория). Модели, движки, CUDA и ffmpeg в бандл не входят, их качает «Первый запуск»
(`manifest()` в `speech-setup`, `delivery: Download`).

## Локальный одиночный exe для Windows x64

Отдельная цель потребляет **готовый проверенный staging** этой же версии (шаг 2 выше).
Она не собирает фронт заново, не требует ключа подписи, не запускает установщик, не создаёт
`latest.json` и не меняет список публичных пакетов или `SHA256SUMS.txt`.

```powershell
scripts\build-release.ps1 -Standalone -DryRun
scripts\build-release.ps1 -Standalone -StandaloneStaging 'F:\build tree\staging' -StandaloneVersion 0.6.0
```

По умолчанию источник — `desktop\src-tauri\staging`, версия — из конфигурации оболочки.
Пути staging и каталога сборки должны быть абсолютными, локальными, без перенаправлений.
Только дочерний `cargo build --release --locked --offline` получает `SPEECH_STANDALONE_STAGING`;
его отдельный target — `<CARGO_TARGET_DIR>\standalone\cargo` (без переменной базовый каталог —
`desktop\src-tauri\target`). Для обычной сборки не задавайте `SPEECH_STANDALONE_STAGING`.
Встроены только собранный интерфейс Vite и шесть проверенных DLL VC145. Нужны установленный WebView2
и, для работы моделей, обычная настройка «Первого запуска».

Результат — `<CARGO_TARGET_DIR>\standalone\Speech-Studio-<версия>-standalone-windows-x64.exe`.
До замены предыдущего файла скрипт сверяет его безоконную самопроверку с описью staging.
Ключ `--check-standalone-resources` проверяет байты в памяти без распаковки, сервера и окна;
успех — код 0 и JSON с полями `version`, `id` (SHA-256 описи с хешами файлов), `count`.
У обычной сборки этот ключ возвращает ошибку. Автономный тест маршрута:
`powershell.exe -NoProfile -NonInteractive -File scripts/test-windows-standalone.ps1`.

При запуске используются `%LOCALAPPDATA%\Speech Studio Standalone\generations\<id>` для
проверенных ресурсов и постоянный соседний `data` для проектов, моделей, профиля и временных файлов.
Повреждённое поколение не перезаписывается: восстановленная копия получает числовой суффикс.
Копии CRT для маркеров «Первого запуска» в `data\models\higgs-engine` не служат эталоном для загрузки.
Соседние с exe ресурсы, `portable.flag` и `SPEECH_STUDIO_ROOT` эту раскладку не меняют.
Автообновление здесь не запускается. Если порт занят, закройте другую студию либо задайте
`SPEECH_STUDIO_PORT`: одиночная сборка не подключается к чужому серверу.

## Раскладка и данные

Установщик и портативный zip кладут ресурсы рядом с `Speech-Studio.exe`. Оболочка
(`desktop/src-tauri/src/layout.rs`) выбирает каталог данных (`models`, `workspace`, `voices`,
`tools`, профиль WebView2, `temp`):

- рядом с exe, если туда можно писать (проверяется реальной записью);
- иначе `%LOCALAPPDATA%\Speech Studio`; поставляемые ресурсы копируются туда при старте;
- портативная копия (файл `portable.flag` рядом с exe) запасного пути не имеет: недоступная для записи папка — ошибка.

`TEMP`/`TMP` процесса переводятся в `<каталог данных>\temp`, `WEBVIEW2_USER_DATA_FOLDER` — в
`<каталог данных>\webview-data` (если не задан). Автообновление ставит на лету только копию из NSIS-установщика и в ту же
папку (`/D=`); портатив и копия из MSI (msiexec не принимает `/D=`) только открывают страницу релиза.

## NSIS

`installer-english.nsh` и `installer-russian.nsh` — языковые файлы установщика (английский и русский) с понятной
ошибкой WebView2; `installer-hooks.nsi` — пустые хуки установки и удаления.

## Проверка комплекта бандла

В `<ModelsSource>\models\higgs-engine` нужны шесть DLL из одного комплекта VC145 x64 версии 14.52.37029.0:
`CONCRT140.dll`, `MSVCP140.dll`, `MSVCP140_1.dll`, `MSVCP140_ATOMIC_WAIT.dll`, `VCRUNTIME140.dll`, `VCRUNTIME140_1.dll`
из `VC/Redist/MSVC/14.52.37025/x64/Microsoft.VC145.CRT` и `VCOMP140.DLL` из соседнего `Microsoft.VC145.OpenMP`.
`onnxruntime_providers_cuda.dll` напрямую импортирует `MSVCP140_ATOMIC_WAIT.dll`. Системные копии не учитываются:
«Первый запуск» не скачивает компоненты `Bundled`.

`build-release.ps1` сверяет размер и SHA-256 каждого файла до чтения ключей (включая `-DryRun`) и у копий
в staging до упаковки. При обновлении берите весь проверенный комплект CRT и OpenMP из Build Tools,
обновляйте размеры и SHA-256 в `$bundledRuntime` одновременно с суммой `vcruntime.size` в `manifest()`
крейта `speech-setup` (сейчас 1 187 464 байта). Не вычисляйте эталон по проверяемому каталогу.

После копирования скрипт также проверяет наличие файлов по манифесту, в том числе при `-StopAfterStaging`.
Эту проверку без скачивания можно повторить из корня репозитория для staging или распакованного портатива.
Она не проверяет содержимое DLL: у этих маркеров `expect: 0`.

```powershell
scripts\Invoke-SpeechSetupGate.ps1 -Gate Release -StagingRoot .\desktop\src-tauri\staging
# Команды гейта при SPEECH_RELEASE_STAGING = абсолютный путь к корню staging:
cargo test --locked -p speech-setup --lib -- --ignored --exact --list tests::the_release_staging_carries_every_bundled_file
cargo test --locked -p speech-setup --lib -- --ignored --exact tests::the_release_staging_carries_every_bundled_file
```

## Проверка импортов DLL с загрузкой архивов

Отдельная ручная проверка после смены версий движков или CUDA **скачивает компоненты целиком**
(один drama3 — более 22 ГБ). Она не входит в сборку. Передайте отдельный пустой или ещё не созданный каталог.
`--offline` у Cargo не запрещает загрузки внутри теста.

```powershell
scripts\check-dll-imports.ps1 -StagingRoot D:\scratch\speech-imports
# Команды гейта при SPEECH_DLL_STAGING = абсолютный путь к пустому каталогу:
cargo test --locked -p speech-setup --lib -- --ignored --exact --list dll_imports::tests::downloaded_runtime_can_be_loaded
cargo test --locked -p speech-setup --lib -- --ignored --exact dll_imports::tests::downloaded_runtime_can_be_loaded --nocapture
```

Оба гейта требуют ровно одного совпадения в списке и одного успешно выполненного теста с указанным именем.
Самопроверка `scripts\test-setup-gate.ps1 -TargetDir <каталог сборки Cargo>` работает офлайн: для тяжёлого
теста она запрашивает только список, а выполнение имитирует.
