# SPE-R31 — AmphionLive 9B FP8

31.12.2026 · Базовый SHA Git: `069ad15cb6653d26acf3d05a8bf0132a3648ebdb`

**Готовый блок не найден.** Установка и загрузка в Speech не выполнялись.
Идентификатор релиза, имена и размеры весов, точные ревизии и SHA-256
дескриптора и его файлов неизвестны. Данные тестов не использовались.

## Где Speech открывает блок

- Логический путь в пакете: `models/amphionlive/amphionlive.bundle.json`.
- Путь при запуске относительно корня сессий Speech:
  `models/.speech-generations/amphionlive_9b_fp8/models/amphionlive/amphionlive.bundle.json`.
  Первый каталог после .speech-generations — идентификатор модели, не ключ
  поколения. Квитанция находится отдельно: `models/.speech-generations/<key>/receipt.json`.
  Простое копирование JSON в models не регистрирует пакет.
- Основание: crates/speech-server/src/app/component_sessions.rs:247–263,
  467, 488, 582–585, 1259–1266; crates/speech-server/src/engines/duplex.rs:228–229.

## Чего не хватает

1. Оригинального ASSETS v1 для amphionlive_9b_fp8 с непересекающимися
   thinker_root, perception_root, talker_root, ревизиями thinker, perception,
   talker и всеми файлами относительно каталога JSON. Для каждого нужны
   path, bytes и sha256, включая frontend_contract и WAV из voice_ref.
   Проверки загрузчика: crates/acpp-server/src/config.rs:229–268.
2. Подтверждения условий NVIDIA для конкретного релиза и права повторно
   использовать эталонный голос. Без привязки к реальным файлам разрешение
   на использование не подтверждено; это не вывод о запрете лицензии.
3. Проверенной описи с хешем самого JSON и подписанного пакета для
   cuda12 или cuda13. В crates/speech-server/src/components/amphion.rs:20–25
   производственный список approvals пуст; в components/families/audio.rs:92
   адаптер создаётся только для одобренных релизов. Проверка неизвестного
   релиза в amphion::check возвращает artifact_pins_unverified (по коду,
   не журнал запуска). Оснований менять проверку или добавлять релиз нет.

## Воспроизведение поиска (PowerShell)

Рабочий каталог: D:\Projects\TEMP\_as\worktrees\codex-1798704677009-9886a78d.
Искались также игнорируемые и скрытые файлы. Вывод ниже сокращён.

~~~text
rg -n -i "amphionlive\.bundle\.json" crates docs scripts frontend
[0] 6 совпадений: 3 в tests.rs, 2 в components/amphion.rs и 1 в acpp-server/src/config.rs
crates\acpp-server\src\config.rs:231:        let descriptor = package.pin("amphionlive.bundle.json")?;

rg --files --hidden --no-ignore -ig "**/amphionlive/**" -ig "amphionlive.bundle.json" . D:\Projects\TEMP\music-studios\speech-studio $env:SPEECH_STUDIO_MODELS_ROOT $env:SPEECH_STUDIO_ROOT
[1] нет вывода

rg --files --hidden --no-ignore -ig "**/amphionlive/**" -ig "amphionlive.bundle.json" . D:\Projects\TEMP\music-studios "$env:LOCALAPPDATA\Speech Studio" $env:SPEECH_STUDIO_MODELS_ROOT $env:SPEECH_STUDIO_ROOT
[1] rg: C:\Users\user\AppData\Local\Speech Studio: Не удается найти указанный файл. (os error 2)
~~~

Результат ограничен проверенными путями. Без описи нельзя отождествить
отдельные файлы вне каталога amphionlive с этим релизом.

## Приёмка

~~~text
node "$env:AGENT_SUPERVISOR_ACCEPTANCE_CLI"
[1] run=1, passed=false, tsc.cmd: exit_code=null, output_tail="spawn failed: spawn EPERM"
frontend/node_modules/.bin/tsc.cmd -p frontend/tsconfig.app.json --incremental false
[0] нет вывода
git diff --check
[0] нет вывода
~~~

Обе команды прошли отдельно в PowerShell. Это не подтверждает загрузку модели.
