# SPE-R31 — короткие профили MCP (#89)

Проверка по коду маршрута, тестовым запросам в `mcp.rs` и конфигурациям панели
агента. Внешние клиенты не запускались. Профиль сокращает контекст, а не
разграничивает доступ: тот же клиент может явно запросить `full`.

## Что получает клиент

| Адрес | До настройки | После записи двух наборов и выбора desk-1 |
| --- | --- | --- |
| `/mcp` | full | studio_guide, editor_state |
| `/mcp?profile=desk-1` | HTTP 400 | studio_guide, editor_state (база full) |
| `/mcp?profile=desk-2` | HTTP 400 | say_state (база live) |
| `/mcp?profile=full` | весь реестр | весь реестр, включая studio_batch |
| `/mcp?profile=live` | 12 команд | те же 12 команд |

Сценарий — `custom_profiles_follow_one_request_and_one_root`. Сервер выбирает
профиль заново для каждого запроса. База не добавляет команды к списку автора.
`tools/list` и `tools/call` используют один фильтр; скрытая команда даёт
JSON-RPC -32602. В собственный набор нельзя включить `studio_batch`.
Неизвестный, пустой или повторный параметр profile не открывает полный список.

## Клиенты

| Клиент | Что копирует панель | Состав команд |
| --- | --- | --- |
| Claude Code | HTTP в mcpServers или `claude mcp add --transport http speech-studio "<URL>"` | По URL; страница разговора закрепляет live |
| Cursor | mcpServers → speech-studio → url | По URL, без локального списка |
| OpenCode V2 | Удалённый сервер и permissions | deny для speech-studio_*, затем ask только для команд выбранного набора |

Просмотр профиля в редакторе не переключает адрес подключения. При смене
умолчания обычный URL остаётся прежним. В OpenCode правила в уже скопированном
файле статичны: после изменения состава скопируйте настройки заново.
Закреплённый адрес следует за правками своего набора, но не за сменой умолчания.

## Встроенные короткие наборы

- live (12): studio_status, say_voice, say_voice_set, voices_list, engines_list,
  say_start, say_text, say_state, say_stop, say_continue, voice_floor, say_silence.
- Остальные четыре включают общие команды заданий: studio_status, studio_wait,
  job_get, job_cancel, models_status.
- transcription (19): задания и projects_list, listen_create_from_file, listen_get,
  listen_update, listen_transcribe, listen_audio, listen_stats, listen_speakers_match,
  listen_speaker_remember, listen_cut, listen_check, listen_align, listen_subtitle_rules, listen_export.
- voice-lab (19): задания и voices_list, voice_import, voice_card_set, voice_sample,
  voice_transcribe, voice_transcript_set, voice_clean, voice_denoise, voice_level,
  voice_restore, voice_ref_candidates, voice_ref_apply, models_download, engines_list.
- Для audiobook и podcast общие команды производства: voices_list, engines_list,
  engine_tags, projects_list, project_get, project_update, text_prepare, project_lint,
  project_synth, project_quality, project_check_takes, block_fix, project_export_check,
  project_export, project_exports, project_export_save.
- audiobook (32): задания, производство и book_preview, book_chapter,
  project_create_from_book, project_cast_characters, project_auto_cast, text_stress,
  dictionary_get, dictionary_set, project_dictionary_get, project_dictionary_set,
  project_dictionary_counts.
- podcast (24): задания, производство и podcast_write, project_create, project_timeline.

## Вывод

До первой записи сервер разрешал публично кэшировать полный список на обычном
URL пять минут. Клиент мог показывать уже недоступные команды после выбора
короткого набора. Теперь только явный full получает публичный TTL. Регрессия
проверяет метаданные до первой записи и закреплённый full после неё.

Редактор пропускал встроенные в текст абсолютные пути, команды вида pwsh.exe
и переменные вида %ПАПКА%, которые затем отклонял сервер. Добавлена проверка
до отправки. Тест панели также сравнивает настройки трёх клиентов при выборе
собственного набора и правила OpenCode при возврате к live.
