# Локальная сверка состава Speech Studio

Из корня репозитория, PowerShell 7.2+; `input` и `review` — отдельные локальные папки.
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
* `coverage.json`: `bindings` со статусом `confirmed` либо `blocked`, причинами
  и обратной ссылкой на декларацию, файл, выпуск, вариант и legacy-ключ.
  `non_filespec` связывается по отсортированным платформам и id. Известные
  смежные роли — `accounted`, не пакеты. Неизвестный id или неполные пины
  членов voice-pack — `blocked`. `issues` содержит также ошибки файлов и
  выпусков без исходной связи. Для полной сверки проверьте
  `confirmed + accounted + blocked == counts.bindings + counts.non_filespec`,
  отсутствие `blocked` и пустой `issues`. `artifacts` — число разных file_id,
  не сумма файлов по сборкам.
* `components.draft.json`: schema 1, product `speech-studio`, заданные
  `revision` (>0), `updated_at` (yyyy-MM-dd), старые `components` только как
  группы `files` по полным путям и, если есть подтверждения, `packages`
  формата 1. Все документы UTF-8 без BOM с LF, ключи и наборы упорядочены
  ordinal, выпуски — по убыванию числового order.

Обычный режим исключает неподтверждённые строки и выпуски целиком, распространяет
блокировку на обязательных потребителей и оставляет отчёт. Без деклараций
`components` пуст, `packages` отсутствует. Для Flat и Libs без декларации
отдельно указаны `missing_source` и `missing_contents`: одного пина архива
недостаточно без ведомости его членов. Строгий режим при любом блокере
завершается с ошибкой до записи. Неверный digest, структура, счётчики, опасные
пути, конфликты имён или версий — ошибка в обоих режимах.

## Декларации поставщиков

Читаются только `audio.json`, `tts.json`, `runtime.json`, `analysis.json`,
`tools.json`, `training.json` непосредственно из SourcesDirectory (по умолчанию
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

### Правила сверки

1. `files` и `units` — записи SPE-UP-04A, не команды. Общий файл или unit
   объявляют один раз на все семейства. Идентификаторы: до 96 символов
   `[a-z0-9._-]`, сначала буква или цифра, без `..` и конечной точки.
   Корни: models, tools, runtime, voice, training. Путь относительно корня,
   разделитель `/`, без переходов, имён устройств, специальных символов и
   Windows-коллизий, включая файл вместо каталога. Разные сборки с одинаковым
   путём не могут писать разные файлы: используйте один file_id для идентичного
   артефакта. Запрещено автоматически подставлять pin из другой сборки.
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
   Tree и Pick остаются в аудите, не подменяются flat.
3. `bindings`: по одной записи на исходную связь. Обязательны все восемь
   полей примера. `root/path` равен dest_rel. Платформа, variant и file_id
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

Тест проверяет и присутствующие декларации на структуру, доказательства и
внутренние ссылки. Полная сверка с оригиналом требует отдельного запуска с
ведомостью. Декларации сами по себе не доказывают подлинность байтов. Скрипт
не читает бинарники, не проверяет локальные адаптеры хоста, не обращается к
сети, ключам или действующей паре каталога. До выпуска в SPE-UP-05B отдельно
проверяются фактическая пара, совместимость и побайтовые SHA-256. Черновик
не подписан и не предназначен для публикации.
