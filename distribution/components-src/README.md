# Локальная сверка состава Speech Studio

Из корня репозитория, Windows PowerShell 5.1 или PowerShell 7.2+; `input` и `review` — отдельные локальные папки.
SHA-256 берут из отдельно полученной контрольной суммы **исходных байтов**, не
из повторной сериализации JSON. Например, если в файле суммы только 64 цифры hex:

```powershell
$check = @{
    InventoryPath = 'input/audit.json'
    InventorySha256 = (Get-Content -LiteralPath 'input/audit.sha256' -Raw).Trim()
    SourcesDirectory = 'distribution/components-src'
    OutputDirectory = 'review/draft'
    Revision = 7
    UpdatedAt = '2026-12-01'
}
./scripts/component-sources.ps1 @check
./scripts/component-sources.ps1 @check -Strict
pwsh -NoProfile -File scripts/test-component-sources.ps1
```

Не помещайте ведомость, результаты или служебные данные в коммит. Не указывайте
выход внутри входов, установки или `docs/components`. Не используйте ссылки или
сетевые пути. Запускайте одного писателя в отдельной папке. Сначала проверяются
входы и готовятся все три файла; при ошибке замены скрипт возвращает прежние
файлы. Это не транзакция на случай отключения питания.

## Ведомость и покрытие

На входе UTF-8 JSON `speech-studio-audit-v1-not-installable`: метаданные
`date,speech_commit,source,catalogue,dub,schema_notes,selective_tests`, таблицы
`rows,non_filespec` и `counts`. Ключ строки — `platform:id`, ключ исходной связи
— `platform:id/dest_rel`, а не номер строки, basename или порядковый индекс.
В `counts` сверяются `rows,bindings,common_rows,total_markers`; для
`platforms.windows|linux|macos` — `rows,files` с добавлением всех строк `all`
на каждую ОС. В исходных связях такая строка считается один раз.
Ведомость может содержать конечное имя `.gitattributes` в пути файла или
маркера. Такая связь сохраняется с причиной `unsupported_path`. В именах
членов voice-pack для учёта допустимы буквы Unicode. Эти исключения не
распространяются на пути, маркеры и содержимое архивов в декларациях 04A.

* `inventory.json`: нормализованные строки, пути, роли смежных записей,
  исходные размеры, SHA-256, тип извлечения, маркеры, метки версий и признаки
  ошибок. Вместо исходного URL — его SHA-256. Происхождение: хеш ведомости,
  ревизия черновика и хеши прочитанных деклараций. Свободный текст, probe,
  переменные среды и локальные пути не копируются. Детали ищут в оригинале по
  хешу и ключу, в том числе после подтверждённой замены.
* `coverage.json`: `bindings` со статусом `confirmed`, `relocated`, `retired` либо `blocked`, причинами
  и обратной ссылкой на декларацию, файл, выпуск, вариант и legacy-ключ.
  `non_filespec` связывается по отсортированным платформам и id. Известные
  смежные роли — `accounted`, не пакеты. Неизвестный id или неполные пины
  членов voice-pack — `blocked`. `issues` содержит также ошибки файлов и
  выпусков без исходной связи. Для полной сверки проверьте
  `confirmed + relocated + retired + accounted + blocked == counts.bindings + counts.non_filespec`,
  отсутствие `blocked` и пустой `issues`. `artifacts` — число разных file_id,
  не сумма файлов по сборкам.
* `engine-upgrades.json` — декларация перехода с инвентаря от 25.12. Её SHA
  входит в проверяемые источники. Каждая запись сопоставляет старый SHA-256
  и платформу с новой поставкой в каталоге: 18 перемещений audio.cpp и
  llama.cpp, 7 замен старого ASR тем же audio.cpp, что выбран для этого
  устройства. Проверяются платформа, backend, ABI, точка запуска и сохранение
  моделей распознавания, определения языка и VAD. В `components` старого
  клиента такие замены не записываются. Путь и контрольная сумма новой
  поставки доступны в `bindings[].migration`.
  Отозванные выпуски без файлов и сборок остаются запретами для клиентов
  с закреплённой ревизией. Их идентификаторы и SHA-256 причин перечислены
  в `withdrawals` — это не разрешения на установку или публикацию весов.
  При изменении поставок обновите только соответствующие привязки, не меняйте
  инвентарь. Повторите `python -I -B scripts/test-engine-upgrades.py input/audit.json`.
* `components.draft.json`: schema 1, product `speech-studio`, заданные
  `revision` (>0), `updated_at` (yyyy-MM-dd), старые `components` только как
  группы `files` по полным путям и, если есть подтверждения, `packages`
  формата 1. Все документы UTF-8 без BOM с LF, ключи и наборы упорядочены
  ordinal, выпуски — по убыванию числового order.

Обычный режим исключает неподтверждённые строки и выпуски целиком, распространяет
блокировку на обязательных потребителей и оставляет отчёт. Без деклараций
`components` пуст, `packages` отсутствует. Для Flat, Libs, Tree и Pick без декларации
отдельно указаны `missing_source` и `missing_contents`: одного пина архива
недостаточно без ведомости его членов. Строгий режим при любом блокере
завершается с ошибкой до записи. Неверный digest, структура, счётчики, опасные
пути, конфликты имён или версий — ошибка в обоих режимах.

## Декларации поставщиков

В корне читаются только `audio.json`, `tts.json`, `runtime.json`, `analysis.json`,
`tools.json`, `voices.json` непосредственно из SourcesDirectory (по умолчанию
эта папка). Один объект на файл, без дополнительных полей и повторных ключей.
Пример формы с условными пинами, не для установки:

```json
{
  "format": 1,
  "files": [{
    "file_id": "demo-win", "role": "bundle", "root": "tools", "path": "demo/app.zip",
    "url": "https://example.org/app.zip", "mirrors": [], "bytes": 120,
    "sha256": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
    "extract": "flat", "marker": "demo/app.exe",
    "contents": [{"path": "bin/app.exe", "role": "program", "bytes": 70,
      "sha256": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"}]
  }],
  "proofs": [{
    "file_id": "demo-win", "url": "https://example.org/app.zip", "bytes": 120,
    "sha256": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
    "marker": "demo/app.exe",
    "contents": [{"path": "bin/app.exe", "role": "program", "bytes": 70,
      "sha256": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"}]
  }],
  "units": [{
    "unit_id": "demo", "kind": "tool", "family": "demo",
    "label": {"en":"Tool","ru":"Утилита","zh":"工具","es":"Herramienta","pt":"Ferramenta","fr":"Outil"},
    "releases": [{
      "release_id":"r1", "version":"1.0", "order":1, "protocol":"cli1", "abi":"abi1",
      "builds": [{
        "variant":"standard", "os":"windows", "arch":"x86_64", "backend":"cpu",
        "requirements":{"features":["avx2"]},
        "roles":[{"role":"bundle","file_id":"demo-win"}], "needs":[]
      }]
    }]
  }],
  "bindings": [{
    "platform":"windows", "id":"demo", "dest_rel":"tools/demo/app.zip",
    "alias":"demo@windows", "unit_id":"demo", "release_id":"r1",
    "variant":"standard", "file_id":"demo-win"
  }]
}
```

### Фрагменты базовых моделей

Необязательный путь — `profiles/<семейство>/<slug>.json` внутри SourcesDirectory.
Например, `profiles/audio/haru.json` — такая же декларация format 1 с
`files, proofs, units, bindings`, где kind — model, family — audio, root — models.
Можно указать локальное поле `"stages":["duplex"]`, но не live. Оно не попадает
в каталог. Стадии не повторяются; предел допуска задаёт
`crates/speech-server/src/engines/profiles/slot_names.tsv` (44 строки, «-» запрещает
фрагмент). Допуск не регистрирует обработчик и не означает готовность модели.
Неизвестные имена, другой регистр, чужой владелец, ссылки, лишние уровни
и повторные ключи JSON останавливают сборку.

Read-Sources обходит документы в порядке Ordinal и проверяет их вместе
в памяти. Для каждого документа в provenance.sources и в проверяемом
TrustedSources ключ — относительный путь с /, значение — SHA-256 исходных
байтов. Корневые суммы сохраняются отдельно. Все выпуски unit, их роли,
файлы и доказательства держите в одной декларации. Общий codec объявите
один раз у владельца, в обеих сборках укажите needs с unit_id, release_id
и abi. Повторное объявление не заменяет первое даже при одинаковых байтах.
Для новых unit используйте extensions и пустые bindings, не дописывайте
строки аудита. Без подходящего Test-HostLayout выпуск блокируется, как
и при расхождении пинов: в обычном режиме он исключён, в Strict вывод
не меняется. Для отката соберите отдельный вход без фрагментов и проверьте
оставшиеся зависимости. Неподписанный пример — profiles-roundtrip.json
рядом с source-roundtrip.json.

### Правила сверки

1. `files` и `units` — записи SPE-UP-04A, не команды. Общий файл или unit
   объявляют один раз на все семейства. Идентификаторы: до 96 символов
   `[a-z0-9._-]`, сначала буква или цифра, без `..` и конечной точки.
   Корни: models, tools, runtime, voice, training. Путь относительно корня,
   разделитель `/`, без переходов, имён устройств, специальных символов и
   Windows-коллизий, включая файл вместо каталога.
   Один и тот же логический путь может иметь разные file_id и SHA только
   на непересекающихся ОС. Для каждого файла учитываются все ссылки из сборок.
   Общая ОС (включая разные backend, arch и поколения), any или неизвестный
   потребитель — ошибка destination_conflict. Конфликт файла с каталогом
   запрещён и между платформами. Артефакт не подменяется соседним вариантом.
2. `proofs` в том же файле — **независимая** ведомость фактического артефакта
   от поставщика, не копия аудита. На каждый file_id нужны точный публичный
   HTTPS URL без credentials, query и fragment, ненулевой целый bytes и полный
   SHA-256 (64 строчные hex-цифры), marker и полный перечень contents. Все
   значения должны совпадать с files. Необязательные mirrors в files — только
   публичные HTTPS адреса того же пина. Для `none` contents пуст, marker равен
   path или null при отсутствии соответствующего маркера. Для `flat` и `libs`
   перечислите **всех** членов архива по точному path с role, bytes, sha256.
   Устанавливается basename рядом с архивом. Marker указывает установленный
   файл относительно root, а не имя в архиве. Все исходные markers.rel должны
   быть покрыты; expect > 0 совпадает с размером, 0 означает только присутствие.
   Роли членов уникальны (кроме пары voxr, описанной ниже), рядом с архивом резервируется также
   `<path>.json`. В Tree и Pick marker обязателен. Состав в files и proofs
   должен точно совпадать с локальным адаптером, включая регистр:
   * `runtime.json`: onnxruntime, ABI 1.31.1, вариант cpu, роль runtime,
     root runtime. Tree сохраняет весь путь library, например из `_ort.zip`
     на Windows x86_64 — `onnxruntime-win-x64-1.31.1/lib/onnxruntime.dll`.
     На Linux x86_64 и macOS arm64 используется `_ort.tgz` и точный путь
     соответствующей библиотеки из адаптера. Другой состав требует нового
     локального правила, а не удаления членов из доказательства.
   * `tools.json`: ffmpeg, ABI cli, вариант pair, роль archive, root tools.
     Pick выбирает только роли ffmpeg и ffprobe из `bin/` либо соответственно
     `video/` и `probe/`. В `ffmpeg/_ffmpeg.zip` на Windows оба имени с
     `.exe`, в `ffmpeg/_ffmpeg.tar.xz` на Linux оба без расширения.
     Устанавливаются рядом с архивом по basename.
     На macOS arm64 адаптер задаёт две роли одной сборки: video —
     `ffmpeg/_ffmpeg.zip` с членом ffmpeg и probe — `ffmpeg/_ffprobe.zip`
     с членом ffprobe. Даже при полном подтверждении это пока
     `split_pick_unsupported`: парсер требует оба имени в каждом Pick.
     Объединять архивы в фиктивный pin или менять способ извлечения нельзя.
   * `tools.json`: deno (deno/cli, cpu) — роль archive, Flat
     `yt-dlp/_deno.zip`, единственный член с ролью deno и путём `deno.exe`
     на Windows или `deno` на Linux и macOS. Для ytdlp (yt-dlp/cli, cpu)
     роль executable, none, путь `yt-dlp/yt-dlp.exe` или `yt-dlp/yt-dlp`
     соответственно. В обоих случаях root tools и обязателен marker.
3. `bindings`: по одной записи на исходную связь. Обязательны все восемь
   полей примера. Фактический путь равен dest_rel: runtime отображается в
   models/runtime, voice в models/voices, training в models/training,
   models и tools остаются одноимёнными. Платформа, variant и file_id
   однозначно называют сборку выпуска, роль совпадает с files; каждая роль
   имеет связь. Для mixed возможны разные units в одной строке.
   `all` соответствует any/any/any, только для model, data, adapter, recipe;
   иначе точные os, arch и backend (cpu+modules → cpu, metal/cpu-slot → metal).
   Обычный alias — id для all, иначе `id@platform`. Для higgs-engine это
   `audiocpp-<backend>@platform`, для qwen3-tts-cuda — qwen3-tts-cuda12 или
   qwen3-tts-cuda13 с платформой, для llama — llama на cuda13/metal, иначе
   llama-<backend> с платформой. Например, для строки `llama-cuda13` на Windows
   нужен lookup `llama` и ключ `llama@windows`; сборке `llama-cuda12` соответствует
   только `llama-cuda12@windows`, даже если у неё среди lookup есть `llama`.
   Только на macOS строка `llama-cpu` с lookup `llama` и backend `metal/cpu-slot`
   обозначает сборку `metal` с ключом `llama-metal@macos`. Имя слота не
   меняет backend сборки на CPU.
   Нет поиска по Single, basename или индексу.
4. При несовпадении URL, размера, SHA, ошибке исходного пина (включая Mac
   Deno), match=wrong, другой контрольной сумме override, блокере строки или
   расхождении declared_bytes укажите дополнительно `replaces`: SHA-256 именно
   этой исходной ведомости. Это явное подтверждение дельты поставщиком вместе
   с независимым proof, не разрешение изменить путь, платформу или способ
   извлечения. Прежняя ошибка остаётся в findings, в coverage видна replacement.
5. Unit: kind model, engine, runtime, tool, trainer, adapter, recipe либо data;
   все шесть непустых label обязательны. Уникальны release_id, version без
   учёта регистра и целый неотрицательный order в unit. Нужны protocol, abi,
   непустые builds с уникальным кортежем variant/os/arch/backend.
   Необязательны withdrawn (boolean), reason (текст либо null); отозванный
   выпуск блокируется. requirements необязателен: features — уникальные id,
   min_driver и min_libc — непустые массивы u32. Только для trainer обязательна
   training с base_revision, quant, положительным resume_schema u32 и непустым
   набором outputs (id). roles непусты, без повторов. needs необязателен:
   `[{"unit_id":"rt","release_id":"r2","abi":"abi2","optional":false}]`.
   Одна зависимость на unit, по умолчанию обязательная. Зависимости задают
   только явные needs с точным выпуском и ABI. Необязательная связь не тянет
   пакет сама. `runtime_ids` — упорядоченные имена поиска компонента, в том
   числе его собственный id. Они сохраняются без сортировки и не создают
   ни зависимостей, ни разрешения подставить пин другой сборки.

### Новый unit без legacy-связи

В `analysis.json` добавьте на верхнем уровне `"extensions":["new-asr"]`,
а в `units` — запись с шестью label, kind model, family analysis и, например,
таким выпуском:

```json
{"release_id":"v1","version":"1.0","order":1,"protocol":"parakeet-tdt-v3","abi":"gguf",
 "builds":[{"variant":"q8_0","os":"any","arch":"any","backend":"any",
 "roles":[{"role":"weights","file_id":"new-asr-v1"}],"needs":[]}]}
```

В том же источнике нужны files и независимый proofs для new-asr-v1:
root models, extract none, path и marker `asr/new-asr/v1/model.gguf`, URL,
bytes и SHA-256. Следующий выпуск использует свой release_id, order, version,
file_id и путь. Обязательные зависимости указывают явно через needs.
Не добавляйте bindings или alias для расширения. В coverage.extensions
каждый выпуск связан со сборками и SHA-256 декларации; исходные counts и
legacy-группы не меняются. Ошибки расширений входят в issues и блокируют Strict.

В `voices.json` допустимы только данные official-voices (data/voices,
voices.json/v1, вариант official, any/any/any, роль voices, root voice,
path и marker voices.json, none, без зависимостей). Это не пользовательские
голоса. Смежные legacy-записи non_filespec, включая trainers и user-data,
учитываются отдельно, не становятся пакетами и не требуют фиктивных bindings.
Общий неподписанный пример результата — `crates/speech-server/tests/fixtures/components/source-roundtrip.json`.

### Независимые расширения audio.json

Один файл на сборку, без needs. В путях ниже M означает
`modules/<unit_id>/<release_id>`. Можно использовать новый id поставщика;
слот `audiocpp-<backend>` нельзя занимать другой сборкой.

* engine/audio, audiocpp/v1, вариант `bundle-<backend>`: роль server, root tools,
  flat, путь `M/<os>-<arch>/<папка>/_server.zip` на Windows, на остальных ОС
  имя архива `_server.tar.gz`. Для windows/linux x86_64 допустимы cpu, cuda12,
  cuda13 и vulkan; для macos aarch64 — metal. Папка — `audiocpp-<backend>`,
  для cuda13 — `audiocpp`. Marker указывает рядом с архивом на единственный
  program: `audiocpp_server.exe` на Windows, иначе `audiocpp_server`.
  В корне архива дополнительно допустимы LICENSE и библиотеки своей ОС
  (.dll, .so с необязательной числовой версией, .dylib); роль каждого такого
  файла — его имя в нижнем регистре.
* model/audio, audio8/gguf, portable-q8_0, any/any/any: роль weights, root
  models, none, path и marker `M/audio8/Audio8-TTS-Realistic-Air-Q8_0.gguf`.

### Отдельная пара voxr

В tools.json расширение voxcpm-runner — trainer/tools, voxr-voxcpm2,
ABI windows-x64-msvc-cuda13-sm89, версия 0.14.0 или 0.14.0-rN (N от 1).
Только cuda13-sm89, windows/x86_64/cuda13, без needs, с min_driver и training:
`{"base_revision":"c4e9349121809f40e16d9d1a7e254eff5aa7b2b5","quant":"q8_0","resume_schema":1,"outputs":["lora-ab-qv-v1"]}`.
Единственная роль bundle, root tools, flat. Из одного проверенного отчёта
PACK берут SHA-256 архива H, file_id `voxcpm-<H>`, путь
`voxcpm-runner/<H>/voxcpm-runner-0.14.0-6e48c3f1b66ce9106e6e885810d1b57304dd23e4-windows-x64-msvc-cuda13-sm89.zip`
и marker `voxcpm-runner/<H>/voxcpm_finetune.exe`. В корне архива:

* program — voxcpm_finetune.exe и voxcpm_clone.exe с разными SHA-256;
* notice — NOTICE.txt и необязательный voxr-notice.txt;
* license — THIRD-PARTY-LICENSES.txt и voxr-license.txt;
* library — только cudart64_13.dll, curand64_10.dll, cusolver64_12.dll,
  cusparse64_12.dll, nvjitlink_130_0.dll, nvrtc64_130_0.dll,
  nvrtc-builtins64_133.dll (без учёта регистра). Только при наличии DLL
  обязательна ещё одна license — CUDA-LICENSE.txt.

Клиент разрешает повторение ролей только у этой проверенной пары и только с точным составом.
Strict не заменяет проверку клиентом.
Скрипт не читает review.json и не подтверждает происхождение сборки,
фактические зависимости, драйвер или SM.

Для отдельной связи ведомости voxcpm2-training-q8 в tts.json проверяется
один прямой файл VoxCPM2-Q8_0.gguf (root models или training, marker равен
path), 2814248320 байт, SHA-256
`73c9c5c8a079f77fdda474b865b81b15f450b72a2dfd37a4c1dffc99dfcd9b68`,
URL `https://huggingface.co/ml-rust/VoxCPM2-Q8_0-GGUF/resolve/c4e9349121809f40e16d9d1a7e254eff5aa7b2b5/VoxCPM2-Q8_0.gguf`.
Зеркала не заменяют основной URL. Это не веса audio.cpp и не часть архива.

Тест проверяет и присутствующие декларации на структуру, доказательства и
внутренние ссылки. Полная сверка с оригиналом требует отдельного запуска с
ведомостью. Декларации сами по себе не доказывают подлинность байтов. Скрипт
не читает бинарники, не проверяет локальные адаптеры хоста, не обращается к
сети, ключам или действующей паре каталога. До выпуска в SPE-UP-05B отдельно
проверяются фактическая пара, совместимость и побайтовые SHA-256. Черновик
не подписан и не предназначен для публикации.

### Группировка в Speech Studio

Единственный источник обновлений — подписанный components.json. До подписания новой ревизии в корень документа можно добавить listing. Ключ — существующий unit_id или ключ компонента установки. Например:

    "listing": {
      "example-unit": {
        "section": "asr",
        "family": "Example",
        "title": {"ru":"Example Mini","en":"Example Mini"},
        "purpose": {"ru":"Расшифровка записей","en":"Transcribe recordings"},
        "hidden": false
      }
    }

Значения section: tts, asr, live, text, diar, sep, mt, engines, tools. Для движков платформа и доступные варианты определяются по совместимым сборкам packages. Выбор актуальной версии — по order, не по имени файла. Не дублируйте версии в title. Без listing используются метки и маршруты этой же ревизии. hidden скрывает необязательную неустановленную позицию, но не удаляет пользовательские файлы и не отменяет обязательные зависимости. Для снятия релиза используйте механизм withdrawn. listing не заменяет публикацию пакета с поддерживаемым протоколом, файлами и зависимостями.
