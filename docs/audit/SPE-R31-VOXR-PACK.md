# SPE-R31-VOXR-PACK — поставка voxr

**Заблокировано до упаковки.** Размер ZIP в байтах и SHA-256 ZIP не измерены:
архив не создан. Фактические SHA-256 `voxcpm_finetune.exe` и `voxcpm_clone.exe`
не сверены. В задании нет значений эталонных хэшей или ссылки на них.
Установка и синтез не запускались, WAV не получен.

## Поиск входов

В рабочем дереве команда ниже не вывела путей (код 1):

```powershell
rg --files --hidden --no-ignore scripts crates frontend docs -g 'voxcpm*.exe' -g '*voxcpm*.zip' -g 'provenance.json' -g 'report.json'
```

Проверка путей **из примера** штатного упаковщика (код 1):

```text
rg --files --hidden --no-ignore D:/voxr D:/work/build1/pair D:/audit -g 'voxcpm*.exe' -g 'provenance.json' -g 'report.json' -g 'voxcpm*.zip'
rg: D:/voxr: Не удается найти указанный файл. (os error 2)
rg: D:/work/build1/pair: Системе не удается найти указанный путь. (os error 3)
rg: D:/audit: Не удается найти указанный файл. (os error 2)
```

Это не исключает наличия сборки в другом каталоге. Другие пути поставщика
в задании не указаны.

## Штатная команда (не выполнена)

```powershell
./scripts/voxcpm-runner.ps1 -SourceRoot D:/voxr -OutputRoot D:/work/candidate1 -BuildRoot D:/work/build1/pair -ProvenanceSha256 $buildDigest -InventoryPath D:/audit/report.json -InventorySha256 $reportDigest
```

Для PowerShell 7.2+ нужны чистый checkout ml-rust/voxr 0.14.0 на
`6e48c3f1b66ce9106e6e885810d1b57304dd23e4`, пара EXE с `provenance.json`,
отчёт `voxcpm-environment-v1` о полных запусках обоих EXE на SM89
с динамическими зависимостями и соседний каталог `files/` с проверенными
DLL и правовыми документами. Переменные команды — независимо проверенные
SHA-256 provenance и отчёта соответственно, не хэши EXE. Двух EXE недостаточно:
`speech_setup::voxcpm_runner::bundle` также требует NOTICE.txt,
THIRD-PARTY-LICENSES.txt, voxr-license.txt и при включении DLL — CUDA-LICENSE.txt.

Список разрешённых команд не включает упаковщик, публикацию, запуск Speech
или EXE. Правила работника запрещают загрузки, сборку CUDA и запуск моделей.
Это ограничения до запуска, не ошибки упаковщика.

## Привязка и оставшаяся проверка

Статическая проверка: упаковщик выдаёт ZIP и `review.json`, но не публикует их.
Для поставки нужен доступный URL ZIP и запись из `review.archive` с размером,
SHA-256 и составом в подписанном каталоге для `voxcpm-runner`
(`trainer`, `voxr-voxcpm2`, `windows-x64-msvc-cuda13-sm89`, `cuda13-sm89`).
Новая запись не создана. Хэш ревизии исходников не заменяет SHA-256 архива.

По `scripts/component-sources.ps1:726–753` сборка должна указывать
`windows:x86_64:cuda13`, версию `0.14.0` (или ревизию `-rN`), проверенный
минимум драйвера в `requirements.min_driver`, пустой `needs` и одну роль.
Значение `requirements.training` для профиля:

```json
{
  "base_revision": "c4e9349121809f40e16d9d1a7e254eff5aa7b2b5",
  "quant": "q8_0",
  "resume_schema": 1,
  "outputs": ["lora-ab-qv-v1"]
}
```

Эта ревизия относится к модели, а не к сборке voxr. После упаковки
строку `[OK] candidate bytes=… sha256=…` нужно сверить с `archive.bytes`
и `archive.sha256` в `review.json`. Обе записи с ролью `program` в
`archive.contents` должны совпадать с независимыми эталонами по имени
и SHA-256; проверка двух разных хэшей в каталоге этого не доказывает.

В speech-server функция `offers_voxr` проверяет разрешение неотозванного
релиза, а `app/engine_setup.rs` при успехе предлагает runner вместе с
`voxcpm2-training-q8`. После публикации нужно установить оба компонента из
библиотеки на совместимом Windows x64 CUDA 13 SM89, проверить оба EXE в
`tools/voxcpm-runner/<SHA-256 ZIP>/` по составу архива, применить обученный
адаптер и подтвердить синтез через `voxcpm_clone.exe` с прослушиванием WAV.
Проверки TypeScript и diff не подтверждают ни один из этих этапов.
