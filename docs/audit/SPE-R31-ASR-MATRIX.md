# SPE-R31 — TinyASR через audio.cpp

Аудит маршрутов по исходникам и проверка интерфейса с подменой API в Vitest.
Это не акустический тест: модели, GPU, микрофон и процесс распознавания не запускались.
Смена языка означает новый запуск, а не изменение уже распознанной записи.

| Вход | Выбран ru | После смены на uk | Автоопределение |
| --- | --- | --- | --- |
| Файл | ListeningHome → prepare → transcribe_snapshot → ready_engine | Для новой записи передаётся uk; ранее обработанная сохраняет свои настройки | При выборе TinyASR без профиля и auto сначала LANGID по записи, затем выбор пакета |
| Диктовка | record_api/dictation::local → choose_pack → transcribe | Следующий Start заново выбирает пакет; нет пакета — 409 dictation_tinyasr_pack | auto в tinyasr_options использует сообщённый язык интерфейса, это не детект речи |
| Live | validate_profile проверяет languages; TinyAsr получает язык сессии | Новая сессия принимает uk; подмена языка внутри сессии — language_changed | Профиль требует язык из пакета, не предлагает auto; без профиля используется язык закреплённого Choice |
| Quick | QuickListen → prepare с текущим config | Выбор uk разблокирует импорт, используется обновлённый config | Как у файла |
| Папка | WatchFolder → watchStart → watch.rs → transcribe_snapshot | Новый проход передаёт uk в настройки записей без строк; готовые строки не перезаписываются | Как у файла, для каждой новой записи |

В listening/jobs.rs ветка auto_tiny выполняет spoken_language по моно WAV 16 кГц
до выбора модели. В app/asr.rs для анализа берутся первые 30 секунд максимум;
при отсутствии результата задание требует язык, а не подставляет локаль.
Результат сохраняется в detected_lang. Для явного профиля список ограничен
языками выбранного пакета (например, en/ru/uk); auto в этот список не входит.

## Граница движка

В crates/speech-server/src/engines/tinyasr/choice.rs Choice проверяет язык,
релиз и поколение пакета и открывает acpp::tiny::Client. В engines/acpp/tiny.rs
ModelEntry::tinyasr получает GGUF, launch_bound запускает собственный сервер
audio.cpp. Offline и Streaming используют TranscribeRequest с явным language;
для Live фрагмент PCM записывается во временный WAV. В обоих случаях
transcribe_details_cancellable → POST /v1/audio/transcriptions/details
(crates/acpp-server/src/asr.rs). В этом пути нет отдельной библиотеки TinyASR,
загрузки её DLL или прямого C API. Проверена интеграция приложения, не состав бинарника.

## Дефект и регрессия

Quick и папка показывали предупреждение о несовместимом языке, но позволяли
начать обработку: routes.invalid проверял доступность маршрута, а не язык.
Теперь обе точки проверяют asrLanguageChoices отдельно от доступности модели.
Quick также проверяет язык при получении файла. Тесты asrLanguageChoices.test.tsx
восстанавливают be для пакета en/ru/uk, проверяют блокировку, затем ru → uk
и итоговый язык в watchStart. Автоматической замены языка нет.

## Команды и результаты

- `rg -n "transcribe_details_cancellable|/v1/audio/transcriptions" crates/acpp-server/src`:
  в asr.rs обнаружены метод клиента и адрес POST.
- `npm.cmd --prefix frontend test -- --pool=threads` — код 1.
  319 из 321 файлов прошли, 3941 тест прошёл, 1 пропущен, 6 упали.
  Файл с новыми тестами прошёл. Сбои в других наборах:
  actingEditorBridge — `Error: EPERM: operation not permitted, mkdtemp 'D:\Projects\TEMP\_as\tmp\acting-editor-XXXXXX'`;
  cueEdits — `TypeError: Cannot read properties of null (reading 'value')`
  и `TypeError: Cannot read properties of null (reading 'type')`.
- `frontend/node_modules/.bin/tsc.cmd -p frontend/tsconfig.app.json --incremental false`
  и `git diff --check` по отдельности — код 0, без вывода.
- `node "$env:AGENT_SUPERVISOR_ACCEPTANCE_CLI"` — код 1, `passed=false`,
  `spawn failed: spawn EPERM` на первом шаге, exit_code=null. До второго шага
  не дошёл. Запрос запуска с расширенными правами отклонён: `approval request failed`.
  Успех отдельных команд не означает прохождения обёртки приёмки.
