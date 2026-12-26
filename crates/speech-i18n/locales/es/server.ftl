asr-windowed = transcripción por ventanas en la GPU ({ $speakers } { $speakers ->
    [one] hablante
   *[other] hablantes
})

## Separation, OCR, benchmark, casting library, cloud ASR and TTS

atomic-extract-separation-audio = extrayendo audio a 44,1k para la separación
atomic-separating = separando ({ $model })
atomic-separation-failed = separación: { $error }
ocr-detecting-burned-text = detectando texto incrustado ({ $model })
bench-stage = ⏱ { $name }: { $seconds } s | GPU ~{ $gpu_avg }% (pico { $gpu_max }%) | CPU ~{ $cpu_avg }% | VRAM { $vram } MB | límite: { $bound }
bench-total = ⏱ { $label } TOTAL: { $seconds } s
casting-no-casting-json = el proyecto no tiene casting.json (el casting no se ha ejecutado)
casting-profile-delete-failed = eliminando el perfil { $slug }: { $error }
casting-profile-not-found = no se encontró el perfil «{ $slug }»
cloud-asr-no-key = el ASR en la nube está activado, pero no hay clave de OpenRouter
cloud-asr-no-model = no hay ningún modelo STT de OpenRouter seleccionado en los ajustes
cloud-asr-failed = ASR en la nube: { $error }
cloud-asr-empty = el STT en la nube devolvió una transcripción vacía
cloud-tts-no-key = el TTS en la nube está activado, pero no hay clave de OpenRouter
cloud-tts-no-voice = no hay voz TTS en los ajustes (cada modelo tiene sus propias voces)
cloud-tts-failed = TTS en la nube: { $error }
cloud-tts-too-short = TTS en la nube: el audio es demasiado corto ({ $bytes } { $bytes ->
    [one] byte
   *[other] bytes
})
cloud-tts-read-wav = leyendo el wav de la nube: { $error }

## Shared messages, compositing, downloads, dub timing, endpoints, preview frame

common-read = leyendo { $path }: { $error }
common-parse = analizando { $path }: { $error }
common-ffmpeg-start = iniciando ffmpeg: { $error }
compose-summary = composición: títulos={ $titles } (bbox), desenfoque de { $boxes } { $boxes ->
    [one] caja
   *[other] cajas
}, sub_px={ $sub_px }
compose-taglines-no-mt = lemas: la traducción automática no está disponible ({ $error }) -> solo desenfoque
compose-taglines-translating = lemas: traduciendo los textos del rótulo
compose-taglines-failed = lemas: la traducción falló; solo desenfoque
downloads-interrupted = la descarga se interrumpió al cerrarse la aplicación; lo descargado se guardó en .part y se reanudará desde ahí
downloads-nothing-to-download = ninguno de los id seleccionados es un componente descargable
downloads-busy = ya hay una descarga en curso
downloads-thread-failed = el hilo de descarga no se inició: { $error }
downloads-panicked = la descarga se detuvo por un error interno: { $error }
timing-words-not-recognized = no se reconocieron los tiempos por palabra del doblaje en { $count } { $count ->
    [one] frase
   *[other] frases
} ({ $examples }); sus palabras se resaltan por longitud
openrouter-catalog-failed = catálogo de OpenRouter: { $error }
openrouter-empty-key = la clave está vacía
llm-server-no-address = no se ha indicado la dirección del servidor
llm-server-no-answer = el servidor { $base } no respondió: { $reason }
llm-server-status = { $endpoint } respondió { $status }
llm-server-not-json = { $endpoint } no devolvió JSON: { $error }
llm-server-not-model-list = { $endpoint } no devolvió una lista de modelos de OpenAI (falta el campo data)
remix-start = remezclando { $count } { $count ->
    [one] línea
   *[other] líneas
} → { $instruction }
remix-no-llm = remezcla: el LLM no está disponible: { $error }
remix-lines-changed = remezcla: las frases cambiaron mientras se hacía la remezcla; el proyecto no se modificó, vuelve a ejecutarla
frame-empty-ass = ASS vacío: { $error }
frame-read-preview = leyendo el fotograma de vista previa: { $error }
frame-read-source = leyendo el fotograma original: { $error }

## Glossary, hardware, job records, LLM providers

glossary-bad-format = format «{ $format }»: json o tsv
glossary-series-unreadable = no se puede leer el glosario de la serie: { $error }
glossary-no-text = el proyecto no tiene texto: el glosario se crea a partir del habla reconocida, primero analiza
glossary-lines = glosario: { $count } { $count ->
    [one] línea
   *[other] líneas
} de texto
glossary-no-llm = glosario: el LLM no está disponible: { $error }
glossary-failed = glosario: { $error }
glossary-proposed = glosario: { $count } { $count ->
    [one] entrada propuesta
   *[other] entradas propuestas
}
glossary-series-profile-missing = no se encontró el perfil de serie «{ $slug }»; su glosario no se aplicó
glossary-series-slug-unreadable = no se puede leer el glosario de la serie «{ $slug }»: { $error }
glossary-series-applied = glosario de la serie «{ $slug }»: { $count } { $count ->
    [one] entrada
   *[other] entradas
}, { $added } añadidas al proyecto
hw-no-nvidia = no hay GPU NVIDIA
jobs-serialize-record = serializando job.json: { $error }
jobs-record-missing = { $file } no está en { $dir }
llm-llama-server-missing = no se encontró llama-server ({ $path })
llm-gemma-missing = no se encontró el GGUF de Gemma ({ $path })
llm-mmproj-missing = no se encontró el proyector de visión de Gemma (mmproj) ({ $path })
llm-chat-client = cliente de chat: { $error }
llm-local-no-text-model = el servidor local ({ $url }) está elegido para la traducción, pero no hay modelo seleccionado
llm-local-no-vision-model = el servidor local ({ $url }) está elegido para visión, pero no hay modelo seleccionado
llm-local-client = cliente del servidor local: { $error }
llm-local-label = servidor local { $url } · { $model }
llm-openrouter-no-key = OpenRouter está elegido, pero no hay clave
llm-agent-no-vision = el agente conectado por MCP no mira imágenes; elija otro proveedor para ellas
llm-agent-label = Agente (MCP)
llm-agent-no-port = el puerto del servidor aún no se conoce; inténtelo de nuevo en un momento
llm-agent-absent = el modelo del estudio es el agente conectado (Ajustes → Modelos), pero ahora no hay ningún agente conectado: conéctalo (Ajustes → Agente) o elige otro modelo
llm-openrouter-no-text-model = OpenRouter está elegido para la traducción, pero no hay modelo seleccionado
llm-openrouter-no-vision-model = OpenRouter está elegido para visión, pero no hay modelo seleccionado
llm-openrouter-not-text = el modelo de OpenRouter { $model } no responde con texto; elige otro para la traducción
llm-openrouter-not-vision = el modelo de OpenRouter { $model } no acepta imágenes; elige un modelo de visión
llm-vision-missing = ninguno ({ $reason })
llm-pair = traducción: { $text }; visión: { $vision }

## Media tools and OCR

common-ffmpeg-exit = ffmpeg terminó con el código { $code }:
    { $tail }
media-ffprobe-start = ffprobe no se pudo iniciar: { $error }
media-ffprobe-exit = ffprobe terminó con el código { $code }: { $stderr }
media-ffprobe-no-streams = ffprobe: no hay streams
media-no-streams = la entrada no tiene ni pista de vídeo ni de audio
media-no-duration = no se pudo determinar la duración
media-no-wav = ffmpeg no creó el wav
media-ffmpeg-hung = ffmpeg no terminó en { $seconds } s y se detuvo (se colgó)
media-ffprobe-duration-exit = ffprobe duration terminó con el código { $code }
media-env-filter-script = script de filtro de envolvente: { $error }
media-no-sample-rate = { $path }: no se leyó la frecuencia de muestreo ({ $stderr })
ocr-no-blur = { $error }; sin desenfoque
ocr-models-missing = no se encontraron los modelos de OCR
ocr-detection-failed = la detección OCR falló ({ $error })
ocr-summary = OCR: { $regions } { $regions ->
    [one] región
   *[other] regiones
}, { $localize } para localizar, { $bands } { $bands ->
    [one] franja
   *[other] franjas
}, sub_y={ $sub_y }

## Hardware presets

common-write = escribiendo { $what }: { $error }
preset-rtx5090-title = RTX 5090 (32 GB)
preset-rtx4090-title = RTX 4090 (24 GB)
preset-top-subtitle = Máxima calidad: los mejores cuantizados en local
preset-gpu16-title = GPU de 16 GB
preset-gpu16-subtitle = Alta calidad (4080/4070 Ti y similares)
preset-gpu12-title = GPU de 12 GB
preset-gpu12-subtitle = Equilibrado (3060/4070 y similares)
preset-gpu8-title = GPU de 8 GB
preset-gpu8-subtitle = Económico: cuantizados ligeros (3060 Ti/4060)
preset-weak-nvidia-cloud-title = NVIDIA modesta + nube
preset-weak-nvidia-cloud-subtitle = Lo pesado (traducción/visión/voz) en OpenRouter, separación y ASR en tu GPU
preset-cloud-title = CPU + nube (sin NVIDIA)
preset-cloud-subtitle = Lo pesado en OpenRouter, lo local en el procesador; funciona sin tarjeta gráfica (se necesita clave)
preset-custom-title = Personalizado
preset-custom-subtitle = Ajustaré cada parámetro a mano
preset-reason-no-gpu = No se encontró GPU NVIDIA: modo «CPU + nube», lo pesado en OpenRouter y lo local en el procesador (más lento, pero funciona)
preset-reason-top-card = Se detectó { $gpu }: cuantizados máximos
preset-reason-by-vram = { $gpu } · { $vram } GB de VRAM: { $preset }
preset-reason-low-vram = { $gpu } · { $vram } GB de VRAM son pocos para modelos locales; la nube es más fiable
preset-unknown = preajuste desconocido: { $id }

## Service port, shortening, frontend, launch defaults

common-corrupt = { $path } está dañado: { $error }
common-create-dir = carpeta { $path }: { $error }
service-bad-port = { $value }: no es un número de puerto (se espera 1..65535)
service-exe-path = ruta del exe del servicio: { $error }
service-request-not-sent = la conexión se aceptó, pero la petición no se envió: { $error }
service-no-health-answer = la conexión se aceptó, pero /health no respondió: { $error }
service-not-http = la respuesta no es HTTP
service-health-status = un servidor HTTP; /health respondió { $code }
service-health-not-dub-studio = un servidor HTTP; /health no respondió con un cuerpo de Speech Studio
service-health-not-json = un servidor HTTP; /health no respondió con JSON
service-health-no-fields = /health se presenta como { $app }, pero sin los campos del servicio: { $error }
service-other-app = otra aplicación ({ $app })
service-health-no-app = un servidor HTTP; /health sin nombre de aplicación
service-port-reserved = el sistema no cede el puerto, aunque nadie acepta conexiones en él (puede estar en un rango reservado por Windows: { $command })
service-port-dub-studio = en él está Speech Studio { $version } ({ $executable })
service-port-other = otro proceso lo ocupa: { $what }
service-port-busy = El puerto 127.0.0.1:{ $port } lleva { $seconds } s ocupado: { $who }. Error: { $error }.

    Cierra el programa que lo ocupa o indica otro puerto con la variable de entorno { $env } (por ejemplo { $env }={ $other_port }).
shorten-line-done = acortando { $n }/{ $total }: { $from } -> { $to } caracteres
shorten-line-rejected = acortando { $n }/{ $total }: la respuesta no se aceptó ({ $reason })
shorten-line-no-answer = acortando { $n }/{ $total }: el LLM no respondió: { $error }
shorten-auto-start = { $count } { $count ->
    [one] frase no cabe
   *[other] frases no caben
} en su espacio; acorto la traducción y doblo solo esas
shorten-higgs-unloaded = Higgs se descargó mientras se acorta la traducción
shorten-auto-no-llm = se omitió acortar la traducción: el LLM no está disponible: { $error }
shorten-none-shortened = acortado: ninguna de las { $count } frases se acortó; quedan como se doblaron
shorten-done = se acortaron { $count } de { $total } { $total ->
    [one] frase
   *[other] frases
}
shorten-nothing = no hay nada que acortar: todas las frases caben en su espacio
shorten-no-llm = acortado: el LLM no está disponible: { $error }
shorten-start = acortando { $count } { $count ->
    [one] frase
   *[other] frases
}: { $provider }
shorten-all-failed = no se pudo acortar: el LLM no respondió a ninguna frase ({ $id }: { $error })
spa-not-built = el frontend no está compilado
settings-bad-speaker-count = speaker_count: se espera un número entero de 0 a { $max } (0 es automático)
settings-bad-vo-gain = vo_gain_db={ $value }: se espera un número de { $min } a { $max } dB
settings-bad-src-lang = src_lang={ $value }: no es un código de idioma ni "auto"
settings-bad-tgt-lang = tgt_lang={ $value }: no es un código de idioma
settings-bad-casting-ref = casting_ref={ $value }: no es el slug de un perfil de casting
settings-style-too-long = tr_style_custom tiene más de { $max } caracteres
settings-too-many-slots = { $name }: más de { $max } espacios
settings-unknown-field = campo de valores de inicio desconocido: { $key }
settings-read-failed = leyendo los valores de inicio: { $error }
settings-patch-not-object = el cuerpo de PATCH /settings/launch es un objeto de campos
settings-write-failed = guardando los valores de inicio: { $error }

## Takes, translation, TTS text, MCP arguments

takes-delete-old = eliminando la toma anterior { $path }: { $error }
takes-missing = la toma { $take } no está en el historial de la frase { $line }
translate-no-vision = no se determinó el tipo de contenido: la visión no está disponible ({ $error })
translate-subs-already-translated = los subtítulos ya están en el idioma de destino -> sin traducción automática (solo voz)
translate-transcribe-only = transcribir: tgt=el texto original, sin traducción
translate-same-language = mismo idioma -> sin traducción automática (tgt=el original)
translate-no-llm = la traducción falló: el LLM no está disponible: { $error }
translate-ctx-pass = pasada de contexto: visión de composición/escena + traducción de la transcripción
translate-failed = la traducción falló: { $error }
translate-untranslated = la traducción falló: { $left } de { $total } { $total ->
    [one] línea
   *[other] líneas
} quedaron en el idioma original (detalles en el registro y en logs/llama-server.log)
translate-untranslated-auto = la traducción falló: { $left } de { $total } { $total ->
    [one] línea
   *[other] líneas
} quedaron en el idioma original; si el habla del vídeo ya está en el idioma de destino, indica el idioma original y no hará falta traducir (detalles en el registro y en logs/llama-server.log)
translate-done = traducción lista: { $done }/{ $total } líneas, títulos={ $titles }
translate-left-untranslated = { $left } de { $total } { $total ->
    [one] línea
   *[other] líneas
} quedaron en el idioma original (detalles en logs/llama-server.log)
translate-coverage-retry = cobertura de la traducción: { $count } { $count ->
    [one] línea
   *[other] líneas
} sin traducir; las vuelvo a traducir
translate-coverage-failed = cobertura de la traducción: la nueva traducción falló ({ $error })
translate-coverage-left = cobertura de la traducción: quedan { $count } sin traducir
tts-silent-after-cleanup = no queda habla tras limpiar el texto, así que silencio: { $count } { $count ->
    [one] frase
   *[other] frases
} ({ $lines })
mcp-bad-speaker-count = speaker_count: se espera un número entero de 0 a { $max }
mcp-speakers-without-diarize = speaker_count mayor que 1 no es compatible con diarize=false

## Routes: projects, voices, setup, translation, export, jobs, alignment

project-serialize = serializando project.json: { $error }
project-delete-failed = eliminando el proyecto { $path }: { $error }
setup-no-ids = ids está vacío
setup-fetching-missing = Descargando los modelos que faltan para esta función…
setup-diarization-missing = El modelo de diarización no se descargó ({ $error }); el análisis seguirá sin separar a los hablantes
setup-pick-model-files = Archivo(s) del modelo
setup-pick-models-folder = Carpeta con modelos listos
setup-no-folder = no existe la carpeta { $path }
voices-not-found = no se encontró la voz { $name } en voices/
voices-no-vocals = no hay voz para medir F0; primero analiza
voices-speakers-changed = voces por espacios: los hablantes cambiaron mientras se medía la voz; el proyecto no se modificó, ejecútalo de nuevo
analyze-args-not-object = argumentos de analyze: se esperaba un objeto
cost-analyze = OpenRouter: ${ $spent } gastados en el análisis (${ $total } usados en total)
cost-run = OpenRouter: ${ $spent } gastados en la ejecución (${ $total } usados en total)
translate-lines-to = Traduciendo { $count } { $count ->
    [one] línea
   *[other] líneas
} → { $lang }
translate-note = traducción: { $note }
translate-titles-failed = los títulos no se tradujeron ({ $error }); en el vídeo quedarán en el idioma original
translate-titles-error = traduciendo los títulos: { $error }
translate-lines-changed = traducción: las frases o los títulos cambiaron durante la traducción; el proyecto no se modificó, vuelve a traducir
common-pick-folder = Elige una carpeta
export-pick-folder = Dónde guardar los resultados
export-copy-failed = copiando a { $path }: { $error }
jobs-wait-not-number = wait: se esperaba un número de segundos
jobs-unknown-kind = tipo de tarea desconocido en job.json: { $kind }
jobs-not-resumable = una tarea { $kind } no se puede reanudar
align-no-source-text = alineación con el habla: las frases no tienen texto en el idioma original (los subtítulos se importaron en el idioma de destino)
align-no-vocals = alineación con el habla: el proyecto no tiene pista de voz; primero analiza
align-recognizing = alineación con el habla: reconociendo las palabras
align-recognition-failed = alineación con el habla: reconocimiento: { $error }
align-no-speech = alineación con el habla: no se reconoció habla; los tiempos no se cambiaron
align-mismatch = alineación con el habla: las frases no coincidieron con el habla ({ $share }% emparejado); los tiempos no se cambiaron
align-lines-changed = alineación con el habla: las frases cambiaron durante el reconocimiento; los tiempos no se cambiaron, vuelve a alinear
align-done = alineado con el habla: { $share }% de las frases por palabras, tiempos cambiados en { $changed }; desfase { $offset } s

## Analysis

analyze-serialize = serializando { $what }: { $error }
analyze-read-model = leyendo el modelo { $path }: { $error }
analyze-stage-cache-unreadable = no se puede leer la caché de la etapa { $stage } ({ $error }); se recalcula
analyze-checkpoint-not-saved = no se guardó el punto de control de la etapa { $stage }: { $error }
analyze-diarize-continuous = diarización: se esperan { $speakers } { $speakers ->
    [one] hablante
   *[other] hablantes
}, una pasada continua por toda la grabación sin reiniciar etiquetas en los límites de cada hora
analyze-diarize-fragments = diarización: se esperan { $speakers } { $speakers ->
    [one] hablante
   *[other] hablantes
}, emparejando voces entre fragmentos
analyze-wespeaker-needed = WeSpeaker es necesario para un número fijo de hablantes: { $error }
analyze-align-skipped = alineación con el habla omitida: los subtítulos están en el idioma de destino y el habla en el original
analyze-align-recognizing = alineando los subtítulos con el habla: reconociendo las palabras
analyze-align-recognition-failed = alineando los subtítulos: reconocimiento del habla: { $error }
analyze-align-no-speech = alineación con el habla: no se reconoció habla; se mantienen los tiempos del archivo
analyze-align-mismatch = los subtítulos no coincidieron con el habla ({ $share }% de las frases emparejadas); se mantienen los tiempos del archivo
analyze-align-done = subtítulos alineados con el habla: { $share }% de las frases por palabras, el resto desplazado con sus vecinas; desfase del archivo { $offset } s
analyze-more = { $count } más
analyze-window-plan = pista larga de { $duration } s: plan de { $windows } { $windows ->
    [one] ventana
   *[other] ventanas
} (la primera ~{ $first } s); el ASR por ventanas aún no está activo, se procesa de una vez
analyze-audio-cached = audio de la caché (la fuente no cambió); se omite ffmpeg
analyze-extracting-audio = extrayendo el audio (ffmpeg -> 16k mono)
analyze-stems-stale = los stems se hicieron con una extracción anterior; se separa de nuevo
analyze-separating = separando la voz ({ $model }): voz limpia para la diarización/ASR
analyze-separation-cached = separación de la caché (los stems ya están hechos)
analyze-separation-failed = la separación falló ({ $error }); diarización/ASR sobre el audio original
analyze-separator-missing = no se encontró { $model }; diarización/ASR sobre el audio original
analyze-diarizing = diarización ({ $model })
analyze-diarization-cached = diarización de la caché
analyze-diarization-count-failed = diarización con un número fijo de hablantes: { $error }
analyze-diarization-failed = la diarización falló ({ $error }); se sigue con un solo hablante
analyze-diarization-model-missing-count = no se encontró el modelo { $model }: no se puede aplicar el número fijo de hablantes
analyze-subs-no-diarization = subtítulos: sin diarización (todo el clip de una vez)
analyze-diarization-model-missing = no se encontró el modelo de diarización; se sigue con un solo hablante
analyze-fewer-speakers = se esperaban { $expected } { $expected ->
    [one] hablante
   *[other] hablantes
}, se distinguieron { $found }: no se añadieron las voces que faltan
analyze-speakers-matched = voces emparejadas entre fragmentos: { $speakers } { $speakers ->
    [one] hablante
   *[other] hablantes
}
analyze-transcript-cached = transcripción de la caché: { $segments } { $segments ->
    [one] segmento
   *[other] segmentos
}
analyze-read-subs = leyendo los subtítulos { $path }: { $error }
analyze-subs-empty = los subtítulos no se reconocieron o están vacíos: { $path }
analyze-subs-imported = subtítulos importados: { $lines } { $lines ->
    [one] frase
   *[other] frases
}, { $speakers } { $speakers ->
    [one] hablante
   *[other] hablantes
}
analyze-cloud-asr = transcribiendo en la nube (OpenRouter STT)
analyze-cloud-stt-failed = STT en la nube: { $error }
analyze-cloud-done = nube: { $lines } { $lines ->
    [one] frase
   *[other] frases
}, { $speakers } { $speakers ->
    [one] hablante
   *[other] hablantes
}
analyze-hallucination-filter = filtro de alucinaciones del ASR: { $error }
analyze-asr-language = Parakeet no transcribe «{ $lang }»: conoce 25 idiomas europeos. Elige CrisperWhisper en Ajustes → Modelos (99 idiomas); al elegir el idioma de origen en la ventana se cambia solo.
analyze-asr-no-words = El vídeo tiene { $speech } s de voz y Parakeet oyó { $words } palabras: solo conoce 25 idiomas europeos. Elige el idioma de origen en la ventana en lugar de Auto: para un idioma fuera de Europa el estudio cambia el reconocimiento a CrisperWhisper.
analyze-hidden-hallucinations = frases alucinadas del ASR ocultas (sin voz): { $count }: { $lines }
analyze-hidden-by-text = títulos y sonidos del ASR ocultos por su texto (hay sonido en el intervalo, la voz no está separada de la música): { $count }: { $lines }
analyze-voiced-suspects = parecen alucinaciones, pero hay voz; se mantienen marcadas: { $count }: { $lines }
analyze-merged-fragments = fusionando fragmentos: { $before } -> { $after } segmentos
analyze-characters-by-voice = personajes por voz: { $count }
analyze-segments-speakers = { $segments } { $segments ->
    [one] segmento
   *[other] segmentos
}, { $speakers } { $speakers ->
    [one] hablante
   *[other] hablantes
}
analyze-project-unparsable = no se puede analizar project.json ({ $error }): contiene el glosario del proyecto, así que el análisis se detuvo para no perderlo
analyze-glossary-fixed = glosario: { $count } { $count ->
    [one] error corregido
   *[other] errores corregidos
} en el reconocimiento de términos
analyze-no-speech-nodub = no hay segmentos de habla; se mantiene la pista original (nodub)
analyze-auto-nodub = auto: no hay habla apta para doblaje -> NODUB (el original + texto en pantalla localizado)
analyze-casting-style = descripciones de personajes del perfil de casting -> estilo de traducción ({ $chars } caract.)
analyze-empty-removed = segmentos sin palabras eliminados: { $count }
analyze-translation-cached = traducción de la caché
analyze-ocr-cached = detección de texto en pantalla de la caché
analyze-audio-no-ocr = modo audio: sin vídeo, no hace falta detectar texto en pantalla
analyze-ocr-off = la detección de texto incrustado está desactivada (la casilla)
analyze-content-type = tipo de contenido (auto): { $kind }
analyze-casting-cached = casting de la caché
analyze-casting-checkpoint = no se guardó el punto de control del casting: { $error }
analyze-profile-voices-missing = no se encontraron las voces del perfil en voices/ -> clon: { $voices }
analyze-profile-voices-applied = las voces del perfil se aplicaron al doblaje ({ $count } { $count ->
    [one] personaje
   *[other] personajes
})
analyze-audio-no-casting = modo audio: sin vídeo, no hace falta el casting de personajes
analyze-cache-not-saved = no se pudo guardar cache.json: { $error } (no es grave)

## Casting, recording, voice library

casting-relabel = reetiquetado por voz: { $count } { $count ->
    [one] personaje
   *[other] personajes
} por voz (la diarización encontró { $found })
casting-skipped-no-speech = casting omitido: no hay segmentos de habla
casting-skipped-no-speakers = casting omitido: no hay hablantes
casting-speakers-ranked = personajes que hablan: { $count } (ordenados por tiempo de habla)
casting-faces-bound = caras vinculadas a hablantes: { $count } de { $total }
casting-bit-part-skipped = { $character }: el hablante { $speaker } tiene 1 frase y ni cara ni voz -> omitido (papel menor sin casting)
casting-character-face = { $character }: hablante { $speaker }, { $lines } { $lines ->
    [one] frase
   *[other] frases
}, { $seconds } s de habla, cara: sí
casting-character-no-face = { $character }: hablante { $speaker }, { $lines } { $lines ->
    [one] frase
   *[other] frases
}, { $seconds } s de habla, cara: no
casting-profile-other-type = el perfil es de otro tipo ({ $previous } ≠ { $current }); se omitió el emparejamiento cruzado
casting-cross-episode = entre episodios: nombres/voces trasladados: { $count }
casting-saved = casting.json listo: { $count } { $count ->
    [one] personaje
   *[other] personajes
}
casting-save-failed = no se pudo escribir casting.json: { $error }
casting-faces-collected = caras reunidas: { $faces } ({ $samples } muestras)
casting-face-clusters = identidades faciales (grupos por vector): { $count }
casting-anime-detector-missing = no se encontró el detector de anime ({ $path }); sin avatares
casting-anime-detector-failed = el detector de anime no se cargó: { $error }; sin avatares
casting-scrfd-missing = no se encontró SCRFD; sin avatares (casting por voz)
casting-scrfd-failed = SCRFD no se cargó: { $error }; sin avatares
casting-embedder-missing = no se encontró { $model } ({ $path }); avatares sin embedding
casting-embedder-failed = { $model } no se cargó: { $error }; avatares sin embedding
casting-no-frame = ffmpeg no extrajo el fotograma
casting-voice-no-vocals = embedding de voz omitido: no hay voz limpia
casting-voice-no-model = voz omitida: no está el modelo WeSpeaker ({ $path })
casting-voice-model-failed = WeSpeaker no se cargó: { $error }; voz omitida
casting-voice-trim-failed = muestra de voz { $speaker }: el recorte falló: { $error }
casting-voice-embedding-failed = voz { $speaker }: el embedding falló: { $error }
casting-voice-embeddings = embeddings de voz: { $count }
casting-applying-profile = aplicando el perfil de la biblioteca: { $slug }
casting-library-profile-missing = no se encontró el perfil de la biblioteca «{ $slug }»; no se aplicó nada
record-busy = Ya se está grabando
record-mic-not-found = No se encontró el micrófono «{ $name }»: está desconectado o se renombró; elige otro
record-no-mic = No se encontró ningún micrófono
record-mic-config = configuración del micrófono: { $error }
record-create-wav = creando el wav: { $error }
record-format-unsupported = el formato { $format } no es compatible
record-mic-open = abriendo el micrófono: { $error }
record-mic-start = iniciando el micrófono: { $error }
record-not-recording = No se está grabando
record-silent = El micrófono solo grabó silencio, así que la voz no se guardó: comprueba que el sistema deja a los programas usar el micrófono (Windows: Configuración → Privacidad y seguridad → Micrófono), que no está silenciado y que está elegido el micrófono correcto.
record-not-levelled = La voz se guardó tal como se grabó, sin igualar su volumen: { $error }. Sus clones pueden salir bajos; grábala de nuevo más cerca del micrófono o iguálala en la ficha de la voz.
voices-not-file-list = { $page }: no es una lista de archivos: { $error }
voices-list-endless = { $page }: la lista de archivos del dataset no termina
voices-too-large = { $url }: más de los { $size } bytes fijados
voices-size-mismatch = { $url }: llegaron { $got } bytes, se fijaron { $size }
voices-fetch-failed = La descarga falló ({ $tries } intentos): { $error }. Comprueba la red y pulsa de nuevo: seguirá desde donde se cortó.
cloud-no-model = Está elegido { $provider }, pero no un modelo de voz: elige uno en los ajustes del proyecto.
voices-sha-mismatch = { $url }: el SHA-256 { $got } no coincide con el fijado { $want }
voices-bad-name = nombre no válido
voices-not-in-dataset = la voz { $name } no está en el dataset { $dataset }
voices-bad-size = { $name }: el tamaño del catálogo no es válido
voices-no-sha = { $name }: no hay SHA-256 en el catálogo
voices-pack-downloading = descargando el paquete de voces
voices-pack-unpacking = descomprimiendo
voices-open-zip = abriendo el zip: { $error }
voices-create-file = creando { $name }: { $error }
voices-unpack-file = descomprimiendo { $name }: { $error }
voices-pack-done = listo: { $count } { $count ->
    [one] archivo
   *[other] archivos
}
voices-pack-taken = tomado de { $app }: { $count } { $count ->
    [one] archivo
   *[other] archivos
}

## Downloads by link

url-no-fetch = no existe la descarga { $id }
url-stopped = detenido
url-already-downloading = este enlace ya se está descargando: { $id }
url-probe-not-json = la respuesta de yt-dlp -J no es JSON: { $error }; { $stderr }
url-interrupted = la descarga se interrumpió al cerrarse el estudio; lo descargado está en su carpeta y se reanudará desde ahí
url-not-a-link = «{ $url }» no es un enlace: { $error }
url-not-http = «{ $url }» no es un enlace http(s)
url-bad-subs-lang = «{ $lang }» no es un código de idioma de subtítulos
url-cookies-not-file = { $path } no es un archivo cookies.txt de hasta 1 MB
url-cookies-empty-or-large = cookies.txt está vacío o supera 1 MB
url-thread-failed = el hilo de descarga no se inició: { $error }
url-cookies-gone = el cookies.txt de esta descarga desapareció de su carpeta; vuelve a iniciar la descarga con cookies
url-disk-space = se necesitan unos { $need } MB, hay { $free } MB libres
url-no-subs = el vídeo no tiene subtítulos «{ $lang }» subidos por personas (hay: { $have })
url-no-subs-none = el vídeo no tiene subtítulos «{ $lang }» subidos por personas (no hay ninguno)
url-no-media-file = yt-dlp terminó, pero no hay archivo de vídeo en { $path }: { $stderr }
url-subs-failed = los subtítulos «{ $lang }» no se descargaron ({ $code }): { $error }
url-ytdlp-start = iniciando yt-dlp: { $error }
url-ytdlp-wait = esperando a yt-dlp: { $error }
url-still-downloading = { $id } aún se está descargando
url-cancelled-removed = { $id } se canceló y lo descargado se eliminó: inicia una descarga nueva
url-still-stopping = { $id } aún se está deteniendo; vuelve a intentarlo en un par de segundos
url-cancel-first = { $id } aún se está descargando; cancélalo primero
url-no-subs-file = yt-dlp terminó sin archivo de subtítulos en { $path }: { $stderr }
url-no-parent = { $path } no tiene carpeta superior
url-subs-empty = los subtítulos { $path } no tienen ninguna frase
url-ytdlp-missing = el componente ytdlp no está descargado
url-bad-quality = calidad «{ $quality }»: best, 1080, 720, 480 o audio

## yt-dlp

ytdlp-update-missing = falta la actualización de yt-dlp { $version } ({ $path }); se usa la fijada { $pinned }
ytdlp-http-client = cliente HTTP: { $error }
ytdlp-tag-not-version = la versión de yt-dlp con la etiqueta «{ $tag }» no es una versión
ytdlp-no-checksum = { $url } no incluye { $file }
ytdlp-new-says = el nuevo yt-dlp { $tag } se presenta como «{ $said }»; se mantiene { $current }
ytdlp-new-failed = el nuevo yt-dlp { $tag } no se inició: { $error }; se mantiene { $current }
ytdlp-too-large = { $url }: más de { $limit } bytes
ytdlp-sha-mismatch = { $url }: el SHA-256 { $got } no coincide con SHA2-256SUMS { $want }
ytdlp-exit-code = código de salida { $code }: { $stderr }
ytdlp-component-missing = el componente ytdlp (yt-dlp y deno) no está descargado
ytdlp-no-ffmpeg = no hay ffmpeg: ni el componente ffmpeg ni ffmpeg.exe en el PATH
ytdlp-start = iniciando { $program }: { $error }
ytdlp-timeout = yt-dlp no respondió en { $seconds } s: { $stderr }
ytdlp-playlist = el enlace es una lista o un canal ({ $count } { $count ->
    [one] vídeo
   *[other] vídeos
}), no un solo vídeo
ytdlp-redirect-only = el enlace no tiene el vídeo en sí, solo otro enlace
ytdlp-live = una emisión en directo ({ $status })
ytdlp-thumbnail-not-image = la miniatura no es una imagen ({ $mime })
ytdlp-thumbnail-too-large = la miniatura supera los 4 MB
ytdlp-failed-silently = yt-dlp falló sin mensaje

## Render: voicing, QC, mix, mux

render-input = entrada { $width }x{ $height } dur={ $duration }s
render-nodub-original = nodub: la pista de audio original
render-done-audio = listo (solo audio) -> { $path }
render-building-ass = generando el ASS (títulos + subtítulos doblados)
render-burning = incrustando los subtítulos + desenfoque (ffmpeg + libass, NVENC)
render-burn-off = subtítulos/títulos desactivados (subs.burn=off)
render-encode-cpu-mode = el estudio funciona en el procesador, así que el vídeo se codifica en el procesador (x264), más lento que en la tarjeta gráfica
render-encode-cpu-driver = el controlador NVIDIA { $have } es anterior a { $need }, que hace falta para codificar en la tarjeta gráfica, así que el vídeo se codifica en el procesador (x264), más lento. Actualiza el controlador desde el sitio de NVIDIA para codificar en la tarjeta
render-muxing = multiplexando vídeo + audio
render-track-dub = { $lang } (doblaje)
render-track-original = { $lang } (original)
render-two-tracks = dos pistas: { $dub } + { $original } -> { $container }
render-multitrack-failed = el multiplexado multipista falló ({ $error }) -> una pista
render-subtitle-tracks = subtítulos como pistas mkv: { $tracks }
render-subtitle-tracks-failed = subtítulos como pistas mkv: { $error }
render-mp4-companion-failed = no se generó el mp4 complementario ({ $error }); el reproductor abrirá el mkv (VLC funciona)
render-done = listo -> { $path }
render-dub-audio-done = el audio doblado está listo
render-synth-thread-ended = el hilo de síntesis terminó sin resultado
render-synth-timeout = { $engine }: la síntesis superó { $seconds } s; cancelada, el motor está libre
render-engine-stuck = { $engine }: la DLL no respondió a la cancelación. La renderización se detuvo tras { $seconds } s en total.
render-drama-previous-call = Drama 3 sigue ejecutando la síntesis anterior en la DLL. Espera a que termine o reinicia Speech Studio.
render-higgs-gpu-old = La voz local de Higgs no puede funcionar en { $card }: necesita una NVIDIA desde Turing (compute capability { $min }, GTX 16 y RTX 20 o más nuevas). Elige la voz «Google · directo» o «Mediante OpenRouter».
render-higgs-driver-old = La voz local de Higgs necesita el controlador NVIDIA { $min } o más nuevo, y este es anterior: { $card }. Actualiza el controlador o elige la voz «Google · directo» o «Mediante OpenRouter».
render-higgs-no-gpu = La voz local de Higgs necesita una tarjeta NVIDIA con CUDA y no se encontró ninguna ({ $card }). Elige la voz «Google · directo» o «Mediante OpenRouter».
render-higgs-model-missing = Higgs Audio v3 no está descargado ({ $path }): descárguelo en Ajustes → Modelos → Voz.
render-defect-runaway = desbocada
render-defect-cutoff = cortada
render-defect-silence = silencio
render-defect-hum = zumbido
render-recognition-no-answer = el reconocimiento no devolvió respuesta
render-second-pass-overflow = la segunda pasada de voz pidió un acortado que en ella está desactivado
render-no-translated-lines = no hay frases traducidas -> silencio, la pista original
render-takes-of-removed-lines = historiales de tomas de frases eliminadas borrados: { $count }
render-extracting-audio = extrayendo el audio (ffmpeg 44.1k estéreo)
render-separator-missing = no se encontró el motor de separación -> sin fondo (keep_music off)
render-ref-from-mix = la referencia del clon sale de la mezcla sin separar: en ella también suena el fondo original
render-emotion-ref-failed = segmento { $segment }: no se recortó la referencia emocional ({ $error }); se usa la referencia de identidad del hablante
render-cloud-voices = voces en la nube por hablante: { $voices }
render-synth-keys-reset = { $error }; las claves de síntesis empiezan de nuevo
render-synthesizing = sintetizando { $count } de { $total } { $total ->
    [one] segmento
   *[other] segmentos
}
render-voicing-cached = voz de la caché: { $count } { $count ->
    [one] segmento
   *[other] segmentos
}
render-cloud-tts-parallel = TTS en la nube: { $count } { $count ->
    [one] segmento
   *[other] segmentos
} en { $threads } hilos paralelos
render-cloud-tts-ready = TTS en la nube: síntesis previa lista ({ $count } { $count ->
    [one] segmento
   *[other] segmentos
})
render-takes-quarantined = { $error }; el historial de tomas de la frase { $line } se apartó en { $path } y empieza de nuevo
render-pinned-take = frase { $line }: suena la toma fijada; la nueva voz no la reemplaza
render-take-unpinned = frase { $line }: la toma se desfijó porque cambió el texto de la frase
render-selected-take = frase { $line }: suena la toma elegida { $take }; la nueva voz no la reemplaza
render-write-cloud-segment = escribiendo el seg{ $line } de la nube: { $error }
render-cloud-tts-failed = ⚠ segmento { $line }: el TTS en la nube falló ({ $error }); se mantiene el original
render-loading-higgs = cargando Higgs
render-failures-kept-generated = ⚠ segmento { $line }: { $attempts } fallos de síntesis ({ $error }); se usa la voz generada (rango { $range } dB)
render-failures-kept-original = ⚠ segmento { $line }: { $attempts } fallos/tiempos agotados de síntesis ({ $error }); se mantiene la frase original
render-regenerating = segmento { $line }: { $error }; regenerando ({ $attempt }/{ $attempts })
render-defects-kept-generated = ⚠ segmento { $line }: los { $attempts } intentos tienen un defecto ({ $defect }); se usa la voz generada (rango { $range } dB)
render-silent-kept-original = ⚠ segmento { $line }: { $attempts } intentos sin sonido; se usa el original
render-retry-alt-ref = otra referencia
render-retry-temperature = más temperatura
render-defect-regenerating = segmento { $line }: defecto de síntesis ({ $defect }); regenerando ({ $via } { $attempt }/{ $attempts })
render-write-segment = escribiendo seg{ $line }: { $error }
render-too-many-artifacts = TTS: demasiados artefactos de zumbido ({ $in_a_row } seguidos, { $retries } reintentos en total); regenerar no ayuda. Probablemente el problema es el equipo (modelo/VRAM) o los clips de referencia de voz. Detenido en el segmento { $line }.
render-multi-take = segmento { $line }: varias tomas; se eligió la más cercana al espacio (desviación de { $deviation } s)
render-stretch-over-cap = segmento { $line }: necesita estirarse x{ $needed } (espacio { $slot } s), tope x{ $cap }; el texto va más rápido de lo normal
render-lead-into-silence = empezar en el silencio: { $lines } frases empiezan antes, { $seconds } s en total, en lugar de acelerarse
render-silence-trimmed = recorte de silencio del TTS: { $seconds } s quitados de { $lines } { $lines ->
    [one] frase
   *[other] frases
} ({ $pauses } s de pausas); gracias al recorte la aceleración quedó dentro del tope en { $into_cap } { $into_cap ->
    [one] frase
   *[other] frases
}
render-fit-summary = ajuste: { $over }/{ $total } segmentos por encima del tope ({ $share }%)
render-fit-summary-drift = ajuste: { $over }/{ $total } segmentos por encima del tope ({ $share }%), sincronía recuperada en { $drift }
render-qc-start = QC: comprobando { $count } { $count ->
    [one] frase
   *[other] frases
} por transcripción
render-qc-unheard = QC: { $count } de { $total } frases no se comprobaron; el reconocimiento falló: { $reason }
render-qc-mismatch = QC: { $count } { $count ->
    [one] frase no coincide
   *[other] frases no coinciden
} con la traducción; se vuelve a sintetizar
render-qc-resynthesized = QC: segmento { $line } sintetizado de nuevo (intento { $attempt })
render-qc-unconfirmed = ⚠ QC: no se pudo confirmar el segmento { $line } («{ $text }»); revisa la frase a mano
render-qc-kept-mismatch = ⚠ QC: el segmento { $line } no coincide con el texto traducido; se mantiene la voz generada
render-qc-resynth-unheard = QC: { $count } { $count ->
    [one] frase sintetizada de nuevo no se comprobó
   *[other] frases sintetizadas de nuevo no se comprobaron
}; el reconocimiento falló: { $reason }
render-qc-summary = resultado de QC: { $fixed }/{ $total } corregidas, { $flagged } siguen marcadas, { $unheard } sin comprobar
render-qc-all-confirmed = QC: todas las frases se confirmaron por transcripción ✓
render-qc-rest-confirmed = QC: el resto de frases se confirmaron por transcripción
render-laying-out = colocando el doblaje en la línea de tiempo
render-peak-limiter = limitador de picos: { $lines } { $lines ->
    [one] frase
   *[other] frases
}, { $samples } muestras por encima del techo { $ceiling } bajadas sin recortar
render-tempo-fit = ajuste de tempo de toda la pista x{ $factor }
render-voiceover-envelope = voz superpuesta: el original a { $db } dB BAJO la traducción, completo en las pausas (envolvente dinámica, { $blocks } bloques)
render-voiceover-flat = voz superpuesta: la envolvente no está disponible -> atenuación plana
render-mix-no-ducking = mezcla: instrumental + voz doblada (ducking DESACTIVADO, fondo completo)
render-mix-ducking = mezcla: instrumental + voz doblada (ducking ACTIVADO, envolvente, { $blocks } bloques)
render-mix-sidechain = la envolvente no está disponible -> ducking por sidechain
render-mix-plain = el sidechain no está disponible -> mezcla directa
render-loudness-off = la igualación de volumen está desactivada: la mezcla tal cual
render-loudness-normalizing = normalizando el volumen (EBU R128, true peak)
render-loudnorm-skipped = loudnorm omitido ({ $error })
render-track-gain = ganancia de la pista { $db } dB
render-dub-timings-not-written = no se escribieron los tiempos del doblaje para los subtítulos: la colocación ({ $lines } frases, { $spans } tramos) no coincidió con los segmentos ({ $segments }); los subtítulos siguen los tiempos originales
render-dub-timing-mismatch = tiempos del doblaje: la frase { $line } de la vista de síntesis no coincide con el segmento n.º { $index } del proyecto
render-word-timings = tiempos por palabra de los subtítulos: reconociendo { $count } { $count ->
    [one] frase
   *[other] frases
} del doblaje
render-refs-unchecked = comprobación de referencias: { $count } { $count ->
    [one] candidata aceptada
   *[other] candidatas aceptadas
} sin comprobar; el reconocimiento falló: { $error }
render-refs-all-failed = ⚠ hablante { $speaker }: ninguna referencia candidata pasó la comprobación (se oye: «{ $heard }»); se toma la mejor por puntuación
render-speaker-ref-failed = referencia del hablante { $speaker }: { $error }
render-speaker-ref = referencia del hablante { $speaker }: «{ $text }» ({ $seconds } s, { $candidates } { $candidates ->
    [one] candidata
   *[other] candidatas
}, comprobación ok)
render-speaker-ref-unchecked = referencia del hablante { $speaker }: «{ $text }» ({ $seconds } s, { $candidates } { $candidates ->
    [one] candidata
   *[other] candidatas
}, comprobación ⚠ fallida)

## Setup: components

setup-comp-higgs-purpose = Da voz al texto, clona una voz a partir de una muestra corta y transmite emociones
setup-comp-higgs-engine-name = Motor de voz y reconocimiento (audio.cpp)
setup-comp-higgs-engine-purpose = El programa que ejecuta la locución de Higgs y el reconocimiento de CrisperWhisper y Nemotron 3.5
setup-comp-audiocpp-build-name = Motor audio.cpp: versión { $build }
setup-comp-audiocpp-build-purpose = El motor compilado para otro dispositivo: se descarga cuando la locución o el reconocimiento se cambian a él en Ajustes → Modelos
setup-comp-gemma-purpose = El director: escribe un pódcast sobre un tema y asigna voces a los personajes de un libro
setup-comp-gemma-q5-0-purpose = El asistente de guion, más preciso que q4_0
setup-comp-gemma-q6-k-purpose = El asistente de guion, aún más preciso
setup-comp-gemma-q8-0-purpose = El asistente de guion, el más preciso y el más pesado
setup-comp-parakeet-purpose = Reconoce el habla con el tiempo de cada palabra: comprueba las tomas de oído y transcribe grabaciones
setup-comp-higgs-q6-k-purpose = Voz: variante más ligera que Q8_0
setup-comp-higgs-q4-k-m-purpose = Voz: la variante más ligera
setup-comp-sortformer-name = Quién habla (hasta 8 voces)
setup-comp-sortformer-purpose = Distingue quién habla en una grabación
setup-comp-roformer-purpose = Separa la voz de la música: limpia la muestra de voz y la grabación antes del reconocimiento
setup-comp-roformer-q5-purpose = Separación de voz: variante más ligera que Q8_0
setup-comp-roformer-q4-purpose = Separación de voz: la variante más ligera
setup-comp-wespeaker-name = Similitud de voz (WeSpeaker)
setup-comp-wespeaker-purpose = Mide cuánto se parece una locución a su voz de referencia, para comprobar la locución
setup-comp-voice-gate-name = Puerta de voz (ReDimNet2-B3)
setup-comp-voice-gate-purpose = Reconoce tu propia voz para que una conversación en Live empiece solo cuando hablas tú
setup-comp-wake-word-name = Palabra de activación (PhoneticXeus)
setup-comp-wake-word-purpose = Reconocedor universal de fonemas: Live se activa con una frase que tú definas, en cualquier idioma
setup-comp-smart-turn-name = Fin de frase (Smart Turn v3.2)
setup-comp-smart-turn-purpose = Oye si terminaste una frase en Live, no solo que hiciste una pausa
live-turn-failed = Smart Turn no respondió; esta frase se cerró por la pausa: { $error }
live-turn-backend-busy = El reconocimiento en directo está usando el mismo servidor de audio.cpp
live-turn-downloading = Smart Turn se está descargando (32 MB); hasta entonces tus frases terminan por la pausa.
setup-comp-ruaccent-purpose = Marca el acento y la letra ё en textos rusos y distingue homógrafos por el contexto
setup-comp-ruaccent-omograph-big-name = Modelo grande de homógrafos de RUAccent
setup-comp-ruaccent-omograph-big-purpose = El modelo big_poetry de RUAccent en int8 para leer los homógrafos por su sentido (замо́к/за́мок, мука́/му́ка): acierta más que el tiny2 incluido (29 de 33 frente a 24 en las frases de prueba); una vez descargado se usa en su lugar
setup-comp-silero-vad-name = Silero VAD v6.2
setup-comp-silero-vad-purpose = Encuentra dónde hay voz en una grabación, para cortar una larga en las pausas y no a mitad de palabra al reconocerla (1,2 MB)
setup-comp-langid-purpose = Detecta el idioma de una grabación en «Auto» para que la reconozca un modelo que lo conoce (107 idiomas)
setup-comp-dpdfnet-name = Supresión de ruido DPDFNet
setup-comp-dpdfnet-purpose = Quita el ruido de las referencias de voz y las grabaciones, con un control de intensidad para que la voz no suene estéril (10,5 MB)
denoise-missing = El modelo de supresión de ruido DPDFNet no está descargado: descárgalo en Ajustes → Modelos.
setup-comp-bsroformer-engine-name = Motor de separación de voz (NVIDIA)
setup-comp-bsroformer-engine-purpose = El programa que separa la voz en la tarjeta gráfica
setup-comp-bsroformer-engine-cpu-name = Motor de separación de voz (procesador)
setup-comp-bsroformer-engine-cpu-purpose = Para un equipo sin NVIDIA: funciona en el procesador, más lento
setup-comp-llama-name = Servidor del asistente (llama.cpp)
setup-comp-llama-purpose = El programa que ejecuta Gemma para el asistente de guion
setup-llama-vulkan-glibc = El asistente usa la tarjeta mediante Vulkan: la versión CUDA de llama.cpp necesita glibc { $need } o posterior, este sistema tiene { $glibc }
setup-comp-onnxruntime-purpose = Necesario para reconocer el habla y los hablantes
setup-comp-onnxruntime-gpu-purpose = Para que el reconocimiento de voz y de hablantes use la tarjeta gráfica y no el procesador
setup-comp-ffmpeg-purpose = Lee y escribe audio y vídeo
setup-comp-ytdlp-name = Descarga por enlace (yt-dlp + deno)
setup-comp-ytdlp-purpose = Traer una grabación por enlace (YouTube y los demás sitios de yt-dlp)
setup-comp-cuda-runtime-purpose = Bibliotecas de NVIDIA que usan los motores en la tarjeta gráfica; no hace falta instalar CUDA aparte
setup-comp-cudnn-purpose = Necesario para el reconocimiento de voz y de hablantes en la tarjeta gráfica
setup-comp-vcruntime-purpose = Bibliotecas del sistema de Windows para los motores (incluidas)
setup-comp-nvidia-driver-name = Controlador NVIDIA
setup-comp-nvidia-driver-purpose = Necesario para usar la tarjeta gráfica; se instala desde el sitio de NVIDIA, no desde la app

## Setup: downloads and installation

setup-http-status = { $url }: estado { $status }
setup-write = escribiendo: { $error }
setup-not-zip = no es un zip: { $error }
setup-zip-entry = entrada del zip: { $error }
setup-open = abriendo { $path }: { $error }
setup-verifying = Comprobando el SHA-256 de { $file }…
setup-install-record = el registro de instalación: { $error }
setup-disk-space = no hay espacio suficiente: se necesitan { $need } GB, hay { $free } GB libres ({ $path })
setup-unknown-component = no existe el componente { $id }
setup-not-removable = { $id } no lo instala la aplicación
setup-component-busy = el componente se está descargando; pausa la descarga
setup-paused = la descarga está en pausa
setup-rate-limited = { $url }: el servidor lleva { $minutes } min respondiendo { $status }
setup-proxy-scheme = proxy { $proxy }: el esquema { $scheme } no sirve para descargas (http, https, socks4, socks5)
setup-proxy-no-host = proxy { $proxy }: falta el host
setup-proxy-no-port = proxy { $proxy }: falta el puerto
setup-proxy-credentials = proxy { $proxy }: las descargas de modelos (ureq) no pueden pasar al proxy ese usuario o contraseña: contiene / ? #, un espacio, caracteres no ASCII o (en SOCKS5) dos puntos en la contraseña; las peticiones a la nube por este proxy funcionan, para descargar hace falta una contraseña sin esos caracteres
setup-start-failed = { $url }: no se pudo empezar en { $retries } intentos: { $error }
setup-chunk-manifest = el manifiesto de fragmentos: { $error }
setup-range-incomplete = rango incompleto: { $got }/{ $want } bytes
setup-range-failed = rango { $start }-{ $end } tras { $retries } intentos: { $error }
setup-range-status = rango { $start }-{ $end }: estado { $status } (se esperaba 206)
setup-range-read = leyendo el rango: { $error }
setup-create = creando { $path }: { $error }
setup-read = leyendo: { $error }
setup-download-failed = { $url } tras { $retries } intentos: { $error }
setup-size-mismatch = { $file }: se descargaron { $got } bytes, se fijaron { $want }; el archivo se eliminó y el próximo intento empezará de cero
setup-hash-mismatch = { $file }: el SHA-256 { $got } no coincide con el fijado { $want }; el archivo se eliminó y el próximo intento empezará de cero
setup-unpacking = Descomprimiendo { $file }…
setup-rename = renombrando { $path }: { $error }
setup-waiting-other = Esperando otra descarga de los mismos componentes…
setup-delete = eliminando { $path }: { $error }
setup-downloading = Descargando los modelos…
setup-taken-from = { $file } tomado de { $app } sin descargarlo
setup-source-changed = { $url }: el servidor entrega { $got } bytes, se fijaron { $want }; la fuente cambió
setup-manifest-write = manifiesto { $path }: { $error }
setup-archive-no-files = el archivo { $path } no contiene los archivos necesarios
setup-wheel-not-zip = el wheel no es un zip: { $error }
setup-wheel-entry = entrada del wheel: { $error }
setup-archive-no-dll = el archivo { $path } no contiene bibliotecas
setup-unpack = descomprimiendo { $path }: { $error }
setup-finalize = finalizando { $path }: { $error }

## Settings applied after analysis

post-analyze-bad-vo-gain = vo_gain: se esperaba un número de dB, llegó { $value }
post-analyze-bad-flag = { $name }: se esperaba 0 o 1, llegó { $value }
post-analyze-bad-container = container: se esperaba mp4 o mkv, llegó { $value }
post-analyze-bad-voice-slots = voice_slots: se esperaba un objeto {"{"}male:[…], female:[…]{"}"}
post-analyze-edit-failed = el ajuste tras el análisis { $edit }: { $error }

## Messages of the engines and libraries: glossary, LLM, ASR, translation, separation, faces, TTS, captions, OCR

glossary-over-limit = el glosario tiene { $total } entradas, más de { $max }
glossary-empty-term = la entrada { $entry } no tiene término
glossary-field-too-long = entrada { $entry } («{ $term }»): un campo supera los { $max } caracteres
glossary-duplicate = el término «{ $term }» aparece dos veces (entradas { $first } y { $second })
glossary-tsv-keep = línea { $line }: keep vale «{ $value }»; se esperaba 1 o 0
glossary-tsv-empty-term = línea { $line }: falta el término
glossary-one-of = envía entradas o TSV, no ambos
glossary-nothing = nada que guardar: no hay entradas ni TSV
llm-spawn-failed = llama-server no se inició: { $error }
llm-gguf-missing = no se encontró el modelo GGUF ({ $path })
llm-log-file = registro de llama-server { $path }: { $error }
llm-exited-early = llama-server terminó antes de estar listo ({ $status }); stderr: { $stderr }
llm-not-ready = llama-server no arrancó en { $secs } s (puerto { $port }); stderr: { $stderr }
llm-no-gpu-device = la Gemma local necesita una tarjeta gráfica y la versión de llama.cpp no ve ninguna ({ $detail }). Elige un servidor local, OpenRouter o el agente para el asistente de guion en Ajustes → Modelos, o revisa el controlador de la tarjeta.
llm-http = la solicitud al modelo falló: { $error }
llm-api = API del modelo: { $error }
llm-rejected = la API del modelo rechazó la solicitud ({ $status }): { $body }
llm-empty-answer = el modelo { $model } devolvió una respuesta vacía (sin motivo)
llm-empty-answer-reason = el modelo { $model } devolvió una respuesta vacía (finish_reason={ $reason })
llm-cut-short = el modelo { $model } llegó al límite de { $max_tokens } { $max_tokens ->
    [one] token
   *[other] tokens
} (finish_reason=length): la respuesta está incompleta; probablemente gasta el presupuesto en razonar — elige un modelo sin razonamiento obligatorio
llm-prompt-cut = el servidor leyó solo { $read } { $read ->
    [one] token
   *[other] tokens
} de una solicitud de { $chars } { $chars ->
    [one] carácter
   *[other] caracteres
} y descartó el principio — su contexto es pequeño: aumenta num_ctx en Ollama o el Context Length del modelo en LM Studio
asr-engine = reconocimiento de voz: { $error }
asr-wav-read = no se pudo leer el wav { $path }: { $error }
asr-resample = remuestreo: { $error }
asr-speaker-count = el número de hablantes debe ser de 1 a { $max }
speakers-embedding = voz del hablante { $speaker }: { $error }
speakers-no-sample = hablante { $speaker }: no hay un fragmento de voz de al menos 0,3 segundos para comparar la voz
speakers-too-many-voices = número de hablantes indicado: { $given }, pero el fragmento tiene { $found } { $found ->
    [one] voz distinta
   *[other] voces distintas
}: no se pudieron unir con seguridad por la voz
speakers-bad-embedding = el modelo de voz devolvió rasgos de voz vacíos o no válidos
speakers-dimension-changed = cambió el tamaño de los rasgos de voz
speakers-more-voices = el fragmento tiene más voces que el número de hablantes indicado
speakers-unmatched = no se pudieron emparejar con fiabilidad las voces del fragmento con el número de hablantes indicado
translate-format-json = traducción: el modelo responde con un objeto JSON según el esquema ({ $model })
translate-format-json-probe = traducción: probando respuestas con esquema JSON ({ $model }); si lo rechaza, líneas numeradas
translate-format-numbered = traducción: líneas numeradas; el modelo { $model } no declara structured_outputs en el catálogo de OpenRouter
translate-schema-ignored = traducción: { $model } aceptó el esquema JSON pero respondió con líneas numeradas; a partir de ahora, líneas numeradas
translate-schema-ignored-server = traducción: el servidor aceptó el esquema JSON pero respondió con líneas numeradas; a partir de ahora, líneas numeradas
translate-schema-refused = traducción: { $model } rechazó las respuestas con esquema JSON ({ $status }: { $body }); a partir de ahora, líneas numeradas
translate-schema-refused-server = traducción: el servidor rechazó las respuestas con esquema JSON ({ $status }: { $body }); a partir de ahora, líneas numeradas
translate-line-flawed = traducción: la línea { $line } conserva una traducción con una observación: { $reason }
translate-line-failed = traducción: la línea { $line } no se tradujo: { $reason }
translate-line-reason = { $line }: { $reason }
translate-lines-rejected = traducción: { $bad } de { $total } { $total ->
    [one] línea
   *[other] líneas
} no pasaron la verificación ({ $reasons })
translate-batch-stopped = traducción: falló el bloque de líneas { $first }..{ $last } ({ $error }); la traducción se detuvo
translate-batch-failed = traducción: falló el bloque de líneas { $first }..{ $last } ({ $error })
translate-layout-no-vision = composición del fotograma: omitida (no hay un modelo de visión elegido o disponible)
translate-layout-not-needed = composición del fotograma: omitida (los subtítulos no se incrustan, no hace falta)
translate-layout = composición del fotograma: sub_style={ $sub_style } titles={ $titles } brands={ $brands }
translate-layout-failed = composición del fotograma: omitida ({ $error })
translate-scene-failed = contexto de la escena: omitido ({ $error })
translate-scene-no-vision = contexto de la escena: omitido (no hay un modelo de visión elegido o disponible)
translate-audio-failed = contexto de audio: omitido ({ $error })
translate-context-trimmed = traducción: el bloque de contexto de { $chars } { $chars ->
    [one] carácter
   *[other] caracteres
} se recorta a { $budget } (protección de n_ctx)
translate-names-skipped = traducción: se omite el glosario automático de nombres ({ $error })
translate-chunks = traducción: { $lines } { $lines ->
    [one] línea
   *[other] líneas
} -> { $chunks } { $chunks ->
    [one] bloque
   *[other] bloques
} (glosario: { $terms } { $terms ->
    [one] término
   *[other] términos
}, { $names } { $names ->
    [one] nombre
   *[other] nombres
})
translate-pass-done = traducción: listo, { $translated } traducidas ({ $flawed } con observación), { $untranslated } en el idioma original
glossary-pass = glosario: pasada del modelo { $pass }/{ $passes }
glossary-schema-refused = glosario: el servidor rechazó las respuestas con esquema JSON ({ $status }); se pide JSON como texto
content-type-decided = tipo de contenido: { $decided ->
    [anime] animación
   *[other] imagen real
} ({ $votes } { $votes ->
    [one] respuesta clara
   *[other] respuestas claras
} de { $frames } fotogramas)
line-missing = falta en la respuesta
line-cut = la respuesta se cortó por el límite de tokens
line-untranslated = no está en el idioma de destino
line-echo = repite el original
line-too-short = demasiado corta ({ $got } < { $min })
line-too-long = demasiado larga ({ $got } > { $max })
line-loop = se repite en bucle «{ $gram }»
line-term-missing = falta el término del glosario «{ $term }»
line-gender = el hablante habla de sí mismo en el otro género: «{ $form }»
line-latin = la palabra original «{ $word }» quedó sin traducir
translate-frame = extracción de un fotograma: { $error }
translate-audio = contexto de audio: { $error }
translate-empty = el modelo no tradujo ninguna de { $lines } { $lines ->
    [one] línea
   *[other] líneas
}; la última causa: { $reason }
translate-empty-no-reason = el modelo no tradujo ninguna de { $lines } { $lines ->
    [one] línea
   *[other] líneas
}
translate-contract = la respuesta del modelo: { $problem }
translate-contract-answer = la respuesta del modelo: { $problem }; la respuesta: { $answer }
answer-no-json-object = no contiene un objeto JSON
answer-not-json = no es un JSON válido ({ $error })
answer-no-terms = no contiene la lista terms
remix-failed = remix: { $error }
sep-engine-missing = no se encontró el motor de separación ({ $path })
sep-model-missing = no se encontró el modelo de separación ({ $path })
sep-spawn = inicio del motor de separación: { $error }
sep-engine-failed = el motor de separación falló (código { $code }): { $tail }
sep-fell-back-to-cpu = la versión de la separación de voz para la tarjeta gráfica no encontró la tarjeta y calculó en el procesador ({ $why }). Elige «CPU» o «Auto» para la limpieza de voz en Ajustes → Modelos o revisa el controlador de la tarjeta.
sep-engine-killed = el motor de separación se detuvo sin código de salida: { $tail }
sep-no-output = el motor de separación no creó la pista de voz ({ $path })
sep-audio-io = audio de la separación: { $error }
faces-model-missing = no se encontró el modelo ({ $path })
ffmpeg-exit = ffmpeg terminó con el código { $code }: { $tail }
ffmpeg-killed = ffmpeg se detuvo sin código de salida: { $tail }
onnx-runtime = el entorno ONNX: { $error }
onnx-runtime-load = el entorno ONNX { $file } no se cargó ({ $error }). Casi siempre lo impide un Microsoft Visual C++ antiguo: instala el Visual C++ 2015–2022 Redistributable (x64) actual de Microsoft y reinicia el estudio
files-error = archivos: { $error }
model-no-outputs = el modelo no devolvió salidas
faces-output-shape = { $model }: la salida del modelo tiene una forma inesperada { $shape }
faces-output-count = { $model }: se esperaban { $expected } salidas del modelo, llegaron { $got }
faces-crop-size = la incrustación facial espera un recorte alineado de 112x112, llegó { $width }x{ $height }
faces-sample-rate = el clip de voz debe ser de { $expected } Hz, es de { $got } Hz
faces-clip-too-short = el clip de voz es demasiado corto para analizarlo
captions-write-ass = escritura del archivo de subtítulos: { $error }
captions-filter-script = escritura del script de filtros de ffmpeg: { $error }
captions-ffmpeg-wait = espera de ffmpeg: { $error }
captions-ffmpeg-timeout = ffmpeg no terminó en { $secs } s y se detuvo (se colgó): { $tail }
captions-burn-failed = falló la incrustación de los subtítulos: { $tail }
captions-nvenc-driver-old = el controlador de NVIDIA es demasiado antiguo para codificar vídeo en la tarjeta gráfica (NVENC): hace falta la versión { $need } o posterior. Actualiza el controlador desde el sitio de NVIDIA y vuelve a renderizar
captions-frame-failed = falló el fotograma de vista previa: { $tail }
ocr-no-dictionary = el modelo de reconocimiento de texto no tiene diccionario de caracteres
ocr-internal = reconocimiento de texto: error interno ({ $error })
update-title = Actualización de Speech Studio
quit-title = ¿Cerrar Speech Studio?
quit-running = El estudio sigue trabajando: { $n } tarea(s) en cola o en curso. Si lo cierra ahora, se detendrán; las tomas ya hechas están guardadas y el resto se puede locutar después con «Locutar lo cambiado».
quit-button-close = Cerrar
quit-button-stay = No cerrar
update-open-page = Ya está disponible la versión { $version }. ¿Abrir la página de descarga?
update-install-now = Ya está disponible la versión { $version }. ¿Actualizar ahora? La aplicación se reiniciará.
update-button-open = Abrir
update-button-install = Actualizar
update-button-later = Más tarde
update-open-failed = No se pudo abrir { $url }: { $error }
update-failed = La actualización no se instaló: { $error }

## Voice library
voice-missing = No hay ninguna voz llamada { $name }.
voice-transcribing = Reconociendo el texto de referencia de { $name }…
voice-no-speech = No se reconoció habla en { $name }: la grabación puede estar en silencio o ser solo música.
voice-clean-missing = Para limpiar la voz hacen falta el motor de separación de voz y su modelo: descárgalos en Ajustes → Modelos → Limpieza de voz, o usa la voz sin limpiar.
voice-cleaning = Limpiando { $name } de música y ruido…
voice-denoising = Quitando el ruido de { $name }…
voice-design-missing = El modelo Qwen3-TTS VoiceDesign no está descargado: descárgalo en Ajustes → Modelos.
voice-designing = Creando una voz a partir de la descripción: { $n } de { $total }
voice-design-gone = Estos candidatos ya no están: crea la voz de nuevo.
voice-design-empty = Describe la voz y escribe un texto de muestra.
voice-design-name = Voz diseñada
setup-comp-qwen3-tts-design-name = Qwen3-TTS VoiceDesign (diseño de voz)
setup-comp-qwen3-tts-design-purpose = Una voz a partir de una descripción — género, edad, timbre, manera: varios candidatos, el mejor se guarda en la biblioteca como referencia
voice-bad-audio = { $name } no es un archivo de sonido que admita el estudio: WAV, MP3, FLAC, M4A u OGG.
voice-default-name = Mi voz
voice-lang-needs-whisper = { $name } está en un idioma que Parakeet no conoce ({ $lang }): su texto lo reconoce CrisperWhisper. Descarga CrisperWhisper en Ajustes → Modelos → Reconocimiento de voz.
voice-no-words = { $name } aún no tiene tiempos de palabras: reconoce primero su texto de referencia.
voice-ref-original-missing = No hay una grabación original para esta voz.
voice-ref-source-changed = La grabación ha cambiado. Vuelve a buscar fragmentos de referencia.
voice-ref-selection-missing = La selección de referencia no está disponible o no hay un fragmento elegido.
voice-ref-incomplete-timed-window = Este corte no conserva completas las palabras con tiempos. Elige otro fragmento de referencia.
voice-ref-jev-progress = Jev escucha el fragmento { $current } de { $total }.

## Speech
tts-defective = La voz salió dañada en todos los intentos ({ $defects }): prueba otra voz, un texto más corto o una temperatura más baja.
speech-block-silent = En este bloque no hay nada que decir: solo pausas y marcas.
speech-synth-block = Locutando { $n } de { $total }: { $text }
speech-synth-all-failed = No se locutó ningún bloque: { $error }
speech-export-not-ready = { $count } bloques impiden la exportación (sin locutar, desactualizados, con el archivo de la toma perdido o cambiado, o más largos que su réplica): la comprobación previa los indica.
speech-export-empty = No hay nada que exportar: todos los bloques están vacíos u ocultos.
speech-export-block = Uniendo { $n } de { $total }…
speech-export-loudness = Ajustando el volumen al preajuste…
speech-name-template-same = La plantilla de nombre «{ $template }» da a los { $count } archivos el mismo nombre: añada {"{"}n{"}"} o {"{"}chapter{"}"}
speech-export-stems = Pistas por personaje: { $count }
speech-by-speaker = por personaje
speech-untitled = Sin título
speech-narrator = Narrador
speech-lines = Diálogos
speech-no-project = No existe el proyecto { $pid }.
media-loudnorm-silent = El audio está en silencio: no hay volumen que ajustar.
media-bad-format = { $format } no es un formato de exportación: WAV, FLAC, MP3, OGG o M4A.
speech-qc-block = Comprobando de oído { $n } de { $total }…
speech-qc-failed = La comprobación no pasó: se reconoció «{ $heard }». Escúchalo, elige otra toma o locútalo de nuevo.
stress-model-missing = El modelo de acentos rusos aún no está descargado: obtén RUAccent en Modelos
stress-failed = No se pudieron marcar los acentos: { $detail }
dict-bad-id = Una entrada del diccionario tiene un id vacío o repetido: { $id }
dict-bad-kind = Tipo de entrada desconocido: { $kind }
dict-empty-find = Una entrada del diccionario no indica qué buscar
dict-bad-pattern = El patrón de una entrada del diccionario tiene un error: { $detail }
dict-import-unknown = { $name } no es un diccionario de Balabolka (.dic, .rex o .bxd)
speech-engine-unknown = Motor de síntesis desconocido: { $engine }
speech-lang-unsupported = { $engine } no habla { $lang }: elige otro idioma o Automático en los ajustes del proyecto
speech-no-voice-blocks = Estos bloques no tienen voz y su motor solo habla con una voz de la biblioteca: { $blocks }. Elige una voz para el proyecto, el hablante o el bloque.
speech-no-voice-library-empty = Estos bloques no tienen voz y su motor solo habla con una voz de la biblioteca, que aún no tiene voces: { $blocks }. Añade una voz en la pestaña Voces (desde un archivo, una grabación o un paquete) o elige un motor con voces propias.
speech-unknown-voice-blocks = Estos bloques tienen una voz que no está en la biblioteca ni es una voz propia de su motor (a menudo una voz integrada de otro motor): { $blocks }. Elige una voz para el proyecto, el hablante o el bloque.
speechproj-not-a-package = No es un archivo de proyecto de Speech Studio (.speechproj)
speechproj-bad-path = El archivo de proyecto tiene una ruta fuera de su carpeta: { $path }
speechproj-bad-manifest = La descripción del archivo de proyecto está dañada: { $detail }
speechproj-too-new = El archivo de proyecto lo creó un Speech Studio más nuevo (formato { $version }, versión { $app }): actualiza el estudio
speechproj-engine-missing = El proyecto necesita el motor { $engine }, que este estudio no tiene
speechproj-asset-missing = Al archivo de proyecto le falta { $path }
speechproj-asset-damaged = { $path } en el archivo de proyecto está dañado (el tamaño o el SHA-256 no coinciden)
speech-subs-empty = No se encontraron líneas con tiempos en { $name } (se leen SRT, VTT y ASS)
book-unknown-format = { $name }: los libros se leen de EPUB, FB2, PDF, DOCX, HTML, MD y TXT
book-empty = No se encontró texto en { $name }
book-import-cancelled = Importación del libro cancelada
book-import-active = Esta importación de libro ya está en curso
book-import-missing = Esta importación de libro ya no está activa
book-import-committing = Ya se está guardando. Espera a que termine la importación
book-invalid-selection = Selecciona cada capítulo disponible una sola vez
book-no-spoken-text = Los capítulos seleccionados no tienen texto para locutar
book-damaged = El archivo del libro está dañado o no es lo que dice su nombre: { $detail }
speech-chapter-n = Capítulo { $n }
export-save-as = Guardar como
speech-qc-unlike = La voz de la toma no se parece a la referencia (similitud { $similarity }, se necesita 0,5 o más): locútala de nuevo o revisa la referencia
listen-speaker-n = Hablante { $n }
listen-no-source = el proyecto no tiene grabación
listen-whisper-missing = se eligió CrisperWhisper, pero no está instalado: descárgalo en Ajustes → Modelos
listen-live-downloading = descargando el reconocedor; el reconocimiento empezará en cuanto termine
say-hushed = la persona detuvo la voz en la ventana: espere su siguiente frase antes de seguir hablando
live-metrics-bad-range = No es un número de línea: { $value }
say-no-floor = Ahora nadie habla por encima del estudio: no hay nada tras lo que seguir
echo-guard-no-owner = La protección contra el eco por tu voz necesita tu voz grabada (Ajustes, filtro de voz): hasta entonces el estudio evita oírse a sí mismo solo por el volumen y por sus propias palabras
voice-gate-stale = Tu voz se grabó con una versión anterior y no se usa: grábala de nuevo (Ajustes, filtro de voz). Hasta entonces el filtro de voz deja pasar todas las frases
say-mic-off = el micrófono está apagado: la persona lo enciende en Live y entonces voice_listen la oye
mic-only-person = solo la persona enciende el micrófono, con su botón en el estudio
listen-gguf-missing = El modelo de reconocimiento «{ $engine }» no está descargado: descárgalo junto con el motor transcribe.cpp en Ajustes → Modelos.
listen-gguf-lang = El modelo «{ $engine }» no reconoce «{ $lang }»: elige otro modelo o CrisperWhisper.
listen-separate-missing = separar la voz requiere el motor y el modelo Roformer: descárgalos en Ajustes → Modelos
listen-diar-missing = detectar hablantes requiere el modelo de diarización: descárgalo en Ajustes → Modelos o indica un solo hablante
listen-step-audio = Preparando el audio
listen-step-separate = Separando la voz de la música y el ruido
listen-step-diarize = Buscando a los hablantes
listen-step-asr = Reconociendo el habla
listen-step-langid = Idioma de la grabación: { $lang }
listen-step-asr-piece = Reconociendo la voz: fragmento { $n } de { $total }
listen-step-denoise = Quitando el ruido
listen-no-speech = No se encontró voz en la grabación: si hay voz baja, reduce el umbral de voz (ahora { $threshold }) en Reconocimiento → Corte en las pausas.
listen-step-filter = Comprobando alucinaciones del reconocedor
listen-step-done = Listo: { $lines } líneas
listen-nothing-marked = no hay palabras marcadas para eliminar
listen-cut-everything = todas las palabras están marcadas: no quedaría nada
listen-step-cut = Cortando { $n } fragmentos
listen-cut-name = { $name } (editado)
listen-step-cut-done = La grabación editada está lista
listen-export-format = formato de transcripción desconocido { $format }
listen-not-media = { $file } no es un archivo de audio ni de vídeo
listen-not-recording = no se está grabando nada
listen-mic-name = Grabación { $time }
listen-mic-origin = micrófono
listen-empty = la transcripción no tiene líneas
listen-transcribe-first = primero reconoce la grabación
listen-align-no-text = Pega el texto que debería decir la grabación.
drama-needs-cuda = La voz Drama 3 necesita una tarjeta NVIDIA con CUDA y no se encontró ninguna ({ $card }). Elige Higgs.
drama-needs-vram = Drama 3 necesita una tarjeta gráfica de 6 GB o más, y esta tiene { $gb } GB ({ $card }). Elige Higgs.
drama-needs-ram = En una tarjeta de menos de 24 GB, Drama 3 guarda sus expertos (18 GB) en la RAM: necesita 32 GB de RAM, y este equipo tiene { $gb } GB. Elige Higgs.
render-drama-missing = Drama 3 está elegida pero no descargada por completo: descárgala en Modelos (voz) o elige Higgs.
render-drama-load-failed = cargando Drama 3: { $error }
render-drama-vram-limit-low = El límite de memoria de vídeo de Drama 3 ({ $gb } GB en Ajustes → Modelos) no deja sitio para su caché de expertos en este equipo: ponlo en Automático o súbelo ({ $error })
render-drama-vram-busy = Drama 3 no encontró sitio para su caché de expertos: otros programas ocupan la memoria de la tarjeta gráfica. Ciérralos y vuelve a locutar ({ $error })
render-loading-drama = cargando Drama 3
render-drama-no-ref-text = la referencia de voz no tiene transcripción, y Drama 3 no clona una voz sin ella
drama-voice-no-text = La voz «{ $name }» no tiene texto de referencia, y Drama 3 no clona una voz sin él: abra la voz en la «Biblioteca de voces» y escriba su «Texto de referencia» o pulse «Reconocer el texto de referencia».
drama-voice-no-piece = La voz «{ $name }» dura más de { $secs } s y no se encontró en ella un fragmento de hasta { $secs } s con palabras completas: abra la voz en la «Biblioteca de voces», pulse «Buscar los mejores fragmentos» y use uno, o recorte la referencia.
setup-comp-drama3-purpose = Fish Audio Drama 3: un segundo motor de voz con clonación expresiva; tarjetas gráficas desde 6 GB, con 32 GB de RAM en tarjetas de menos de 24 GB
drama-needs-voice = Drama 3 clona una voz a partir de su referencia: elige una voz para el bloque o el proyecto
setup-comp-parakeet-ultra-purpose = Reconocimiento de voz: versión afinada, con menos errores
setup-comp-transcribe-engine-purpose = El motor de reconocimiento transcribe.cpp en la GPU: Parakeet Ultra, la detección del idioma y Nemotron 3.5 en una conversación en vivo
setup-comp-transcribe-engine-cpu-purpose = El motor de reconocimiento transcribe.cpp en el procesador, para un ordenador sin NVIDIA: Parakeet Ultra, la detección del idioma y Nemotron 3.5 en una conversación en vivo, más lento
setup-comp-transcribe-engine-vulkan-purpose = El motor de reconocimiento transcribe.cpp en Vulkan, para una tarjeta AMD o Intel y una NVIDIA en la que no funciona CUDA 13: Parakeet Ultra, la detección del idioma y Nemotron 3.5 en una conversación en vivo
setup-comp-asr-gguf-nemotron-purpose = Nemotron 3.5: 28 idiomas con puntuación, entre ellos ruso, chino y japonés (NVIDIA)
render-defect-clipping = saturación
render-defect-click = un clic al final
director-failed = el modelo director no respondió: { $error }
director-not-json = el modelo director no respondió en la forma acordada: { $answer }
director-empty = el modelo director no escribió ninguna línea
director-not-verbatim = el modelo director cambió dos veces el texto del libro en la parte que empieza por «{ $start }»; márcala a mano
director-need-topic = hacen falta un tema y al menos dos hablantes con nombre
director-starting = Iniciando el modelo director
director-writing = { $model } escribe el guion
director-casting = Marcando hablantes: parte { $n } de { $total }
director-done = Listo
cloud-catalog-empty = el proveedor no listó ningún modelo de voz
cloud-unknown-model = { $provider } no tiene el modelo { $model } en el catálogo
cloud-no-schema = el modelo { $model } no tiene descripción de formulario
cloud-unknown-provider = { $provider } no es un proveedor en la nube aquí (fal, runware)
cloud-limit-unpriced = el límite diario de la nube para agentes es { $limit } USD y esta ejecución no tiene precio antes de ejecutarse
cloud-limit-reached = se alcanzó el límite diario de la nube para agentes: { $used } de { $limit } USD
cloud-no-key = se eligió { $provider }, pero no tiene clave: añádela en Ajustes, Nube
cloud-failed = { $provider }: { $error }
cloud-no-audio = el modelo en la nube respondió sin audio
cloud-no-text-field = el modelo { $model } no acepta texto
cloud-no-audio-field = el modelo { $model } no acepta un archivo de audio
cloud-key-one-line = la clave debe ser una línea no vacía
cloud-no-model-chosen = elige un modelo de { $provider } en los ajustes del proyecto
google-no-voice = elige una voz de Google Gemini en los ajustes del proyecto
google-batch-sending = Google Batch: enviando { $n } frases en un solo lote
google-batch-waiting = Google Batch: { $state }, { $done } de { $total } frases listas
google-batch-dead = el lote de Google Batch { $name } terminó { $state } sin resultados ({ $error }); al volver a locutar, las mismas frases van en un lote nuevo
google-batch-unknown = el lote de Google Batch { $name } se envió pero su respuesta se perdió y Google aún no lo lista; vuelva a locutar más tarde (registro { $journal })
google-batch-many = { $n } lotes de Google llevan el nombre { $name }; resuélvalos en Google AI Studio (registro { $journal })
google-batch-queue-full = la cola de Google Batch de este modelo está llena, no se creó nada; vuelva a intentarlo cuando termine el lote en curso: { $error }
google-batch-rejected = Google rechazó el lote: no se creó ni se pagó nada, es seguro volver a intentarlo: { $error }
google-batch-no-row = el resultado del lote no tiene línea para esta frase
google-retry = Google: falló { $what } (intento { $attempt } de { $of }), de nuevo en { $secs } s: { $error }
google-read-failed = Google: { $what } falló { $attempts } veces seguidas: { $error }
google-phrase-failed = Google no locutó esta frase: { $error }
google-direct-sending = Google Gemini: { $n } frases, { $threads } solicitudes a la vez
google-direct-progress = Google Gemini: { $done } de { $total } frases
google-err-prepayment = se agotó el prepago de la API de Google Gemini: recarga el proyecto de la clave en Google AI Studio y vuelve a iniciar la locución
google-err-cap = el proyecto de la clave de Google alcanzó su límite de gasto: súbelo en Google AI Studio o espera al mes siguiente
google-err-key = Google no aceptó la clave: revísala en Ajustes → Nube
google-err-access = la clave de Google no tiene acceso a este modelo: revisa el proyecto de la clave en Google AI Studio o elige otro modelo
google-err-rate = Google limitó la frecuencia de solicitudes: reduce las solicitudes simultáneas en los ajustes o inténtalo más tarde
google-err-filter = Google se negó a locutar esta frase por sus normas de contenido: reformúlala o locútala con otro motor
chat-empty = escribe un mensaje al asistente
chat-no-model = elige el modelo del asistente
chat-too-many-turns = el asistente dio { $turns } pasos y se detuvo; di si debe continuar
assistant-no-agent = el asistente es el agente conectado, pero ahora no hay ninguno: conecta uno (Ajustes, Agente) o elige un modelo de OpenRouter como asistente
assistant-no-answer = el agente no respondió en { $minutes } min
dict-try-local-only = la prueba de oído funciona con los motores de este ordenador (Higgs, Drama 3); el motor en la nube del proyecto se paga en cada ejecución
dict-try-empty = escribe una frase para probar
dict-try-before = Prueba de oído: tal como está escrito
dict-try-after = Prueba de oído: con la regla
speech-part-n = parte { $n }
speech-export-encoding = Codificando la parte { $n } de { $total }

render-supertonic-missing = Supertonic 3 está elegido pero no descargado: descárgalo en Modelos (locución) o elige otro motor.
render-supertonic-load-failed = Supertonic 3 no se cargó: { $error }
render-audio8-missing = Audio8 TTS está elegido pero no descargado: descárgalo en Modelos (locución) o elige otro motor.
render-audio8-load-failed = Audio8 TTS no se cargó: { $error }
render-audio8-model-missing = Audio8 TTS no está descargado ({ $path }): descárgalo en Ajustes → Modelos → Voz.
render-audio8-needs-voice = Audio8 no habla con su propia voz en esta versión del motor: elija una voz para el papel (un clon) u otro motor de voz.
setup-comp-audio8-purpose = Voz multilingüe compacta con clonación zero-shot; un motor de locución alternativo.
speech-voice-not-preset = La voz «{ $voice }» es de la biblioteca y { $engine } solo habla con sus propias voces: elige una de ellas para el proyecto, el hablante o el bloque.
speech-voice-preset-needed = Este motor necesita una de sus propias voces.
setup-comp-supertonic3-purpose = Supertonic 3: locución rápida con diez voces listas y 31 idiomas, sin clonación
render-qwen-missing = Qwen3-TTS está elegido pero no descargado del todo (el motor o los pesos de la cuantización elegida): descárgalo en Modelos (locución) o elige otro motor.
render-qwen-load-failed = Qwen3-TTS no se cargó: { $error }
setup-comp-qwen3-tts-purpose = Qwen3-TTS 1.7B: nueve voces listas (CustomVoice) y clonación de voces de la biblioteca (Base), diez idiomas con ruso, audio en streaming
render-qwen-clone-missing = La clonación de voz en Qwen3-TTS usa el modelo Base de la cuantización elegida y faltan sus archivos: vuelve a descargar Qwen3-TTS en Modelos o elige una voz propia del modelo.
render-qwen-stress-missing = Qwen3-TTS con acentuación rusa está elegido pero no se ha descargado entero (el motor, el modelo Base de la cuantización elegida o el adaptador de acentuación): descárguelo en Modelos (locución) o elija otro motor.
render-qwen-stress-needs-voice = Qwen3-TTS con acentuación rusa solo clona una voz: elija una voz de la biblioteca para el bloque o el proyecto.
setup-comp-qwen3-tts-ru-stress-name = Acentuación rusa para Qwen3-TTS
setup-comp-qwen3-tts-ru-stress-purpose = Un adaptador LoRA para Qwen3-TTS Base (siriusfreak): la voz clonada sigue las marcas de acento que pone el estudio, el 96 % de las palabras frente al 17 % sin él
setup-comp-qwen3-tts-engine-name = Motor de Qwen3-TTS
setup-comp-qwen3-tts-engine-purpose = El programa y el códec de audio que comparten todas las cuantizaciones de Qwen3-TTS
project-missing = el proyecto { $pid } ya no existe: se eliminó o aún no se ha creado
media-bad-rate = { $rate } Hz no sirve para { $format }
media-bad-bits = { $bits } bits no sirve para { $format } (WAV: 16, 24, 32; FLAC: 16, 24)
media-bad-kbps = { $kbps } kbps no sirve para { $format } (MP3, OGG, M4A: de 64 a 320)
speech-own-ref-missing = falta el archivo de referencia propio { $file } en la carpeta refs del proyecto: vuelve a subirlo
speech-own-ref-no-file = no llegó el archivo de referencia
speech-recording-edited = El bloque cambió en otra ventana mientras se importaba la grabación: no se ha guardado nada. Inténtalo de nuevo.
speech-recording-no-text = No se pudo reconocer ninguna palabra en la grabación y el bloque se quedaría sin texto: no se guardó nada. Graba con más claridad o escribe el texto antes.
speech-no-block = el proyecto no tiene el bloque { $id }
director-no-tags = { $engine } no lee etiquetas de expresión: no hay nada que añadir
director-enriching = El director coloca etiquetas: parte { $n } de { $total }
speaker-too-little = el hablante «{ $name }» habla demasiado poco para recordar su voz: hacen falta al menos 2 segundos
book-name-note = un nombre del libro: pon la marca de acento + y márcalo al revisarlo de oído
director-punctuating = El director puntúa: parte { $n } de { $total }
director-rewriting = El director reescribe: parte { $n } de { $total }
director-no-instruction = Diga cómo reescribir los bloques: más corto, más formal, con otro chiste.
director-nothing-written = El proyecto aún no tiene texto: el director continúa un guion ya empezado.
tracks-empty-folder = La carpeta { $path } no tiene archivos de sonido
tracks-not-audio = { $path } no es un archivo de sonido ni una carpeta
tracks-no-track = El proyecto no tiene la pista { $track }
tracks-stem = pista
tracks-no-files = No se eligió ningún archivo de sonido
music-no-job = { $studio } no inició ninguna tarea de canción
music-no-song = { $studio } no entregó ninguna canción
music-unknown = No existe el estudio musical { $studio }
music-asking = Enviando a { $studio }…
music-making = { $studio } está haciendo la canción: { $detail }
music-placing = Colocando la canción en la pista…
music-track = Música
listen-export-rules = No hay reglas de subtítulos «{ $rules }»; hay: { $known }
itn-no-lang = No sé escribir números en cifras para { $lang }: solo ru, en, es, fr, pt, de, it, nl, da
listen-whisper-for-lang = Parakeet no conoce { $lang }: hace falta CrisperWhisper y no está instalado; descárguelo en Ajustes → Modelos o elija un reconocedor en la nube
listen-live-name = el reconocimiento en vivo
listen-live-no-vad = El reconocimiento en vivo necesita Silero VAD: descárguelo en Ajustes → Modelos
listen-live-broke = El reconocimiento en vivo se interrumpió: la grabación se guardó, reconózcala como siempre
watch-no-folder = No existe la carpeta { $folder }
watch-no-formats = Elija al menos un formato
watch-bad-format = No hay formato { $format }; hay: { $known }
watch-broke = El trabajo con la carpeta se interrumpió: inícielo de nuevo, no se pierde lo hecho
watch-busy = La grabación ya se está reconociendo en otra tarea ({ $kind }); se intentará en la siguiente vuelta
speech-corpus-name = Frases difíciles — prueba del motor
speech-corpus-unknown = No existe el conjunto de frases { $corpus }. Solo existe ru_hard.
speech-text-required = La solicitud no trajo el nuevo texto del proyecto.
speech-split-unknown = No existe el modo de división { $split }: paragraphs, blank o lines.
speech-qc-defects = Defecto de sonido: { $list }. Escúchela, elija otra toma o vuelva a locutarla.
qc-issue-click = un clic al final
qc-issue-clipping = saturación
qc-issue-cutoff = cortada
qc-issue-gap = un corte en medio
qc-issue-garbled = revoltijo en vez del texto
qc-issue-hum = zumbido
qc-issue-noise = música o ruido en lugar de voz
qc-issue-repeat = frase repetida
qc-issue-runaway = el modelo no paró
qc-issue-silence = silencio
qc-issue-stretched = una palabra alargada
qc-issue-tail = sonido tras la última palabra
qc-issue-whistle = silbido
speech-ab-two = Una comparación a ciegas necesita exactamente dos motores.
speech-ab-engine = El motor { $engine } no sirve para comparar: hace falta un motor local conocido (los de la nube cuestan dinero).
speech-ab-side = Locutando la variante { $n } de 2…
speech-fix-no-take = El bloque no tiene una toma que reparar: locútelo primero.
speech-fix-changed = El bloque cambió mientras se preparaba la reparación: la toma quedó como estaba, vuelve a repararla.
speech-fix-sentence = Volviendo a locutar la frase { $n }…
speech-restore-gone = El proyecto no está en la papelera: se vació o el proyecto se borró en otro sitio.
speech-restore-finder = En macOS el proyecto borrado se recupera desde la Papelera en Finder: selecciónalo allí y elige «Devolver».
speech-restore-exists = El proyecto ya está en su sitio.
speak-aloud-no-window = No hay dónde decirlo en voz alta: la ventana de Speech Studio no está abierta. Ábrela y el sonido saldrá del estudio mientras se locuta la frase.
say-session-name = Conversación { $time }
talk-widget-title = Speech Studio Live
say-no-session = No hay ninguna sesión de voz «{ $session }»: inicia una nueva.
listen-live-not-running = El reconocimiento en vivo no está activo: primero enciende el micrófono en Live.
listen-live-engine = El reconocedor «{ $engine }» no sirve para reconocer en vivo: usa parakeet, nemotron o whisper.
say-no-text = El texto está vacío: escribe qué decirle al agente.
record-test-other = Hay otra grabación en curso, no una prueba de micrófono.
record-test-none = Todavía no se ha probado el micrófono.
voice-gate-too-short = La grabación es demasiado corta para aprender tu voz: repite la frase.
voice-gate-not-heard = No pude distinguir tu voz: di la frase con claridad e inténtalo de nuevo.
setup-comp-crisperwhisper-purpose = Reconocimiento de voz en 99 idiomas con marcas de tiempo, más allá de los 25 europeos de Parakeet. Licencia: nyra health Non-Commercial (LICENSE.md junto a los pesos)
acpp-no-server = El motor audio.cpp no está instalado ({ $path }): descárgalo en Ajustes → Modelos
acpp-no-libraries = El motor audio.cpp no puede arrancar: faltan sus bibliotecas CUDA ({ $files }). Descárgalas en Ajustes → Modelos
acpp-no-cuda-build = Está elegida la tarjeta gráfica (CUDA), pero este ordenador no tiene una tarjeta NVIDIA en la que funcione el motor audio.cpp: necesita Maxwell o posterior con el controlador 525 o más nuevo. Elige Vulkan o el procesador en Ajustes → Modelos
acpp-no-model = El modelo «{ $model }» del motor audio.cpp no está descargado: descárgalo en Ajustes → Modelos
acpp-error = motor audio.cpp: { $error }
acpp-out-of-memory = Al motor audio.cpp le faltó memoria de vídeo: elige una cuantización de Higgs más ligera en Ajustes → Modelos, acorta el bloque o cierra los programas que usan la tarjeta ({ $error })
acpp-no-device = Este equipo no tiene el dispositivo elegido para el motor audio.cpp: elige otro dispositivo para la locución o el reconocimiento en Ajustes → Modelos ({ $error })
acpp-unload-not-started = El motor audio.cpp no liberó la memoria del modelo anterior: puede que otro modelo no se cargue ({ $error })
update-reason-transcribe-own-ggml = El reconocimiento ya no falla tras la locución con Qwen3-TTS: las bibliotecas del motor tienen nombres propios
update-reason-newer = Una versión más reciente
bench-no-timings = Aún no hay mediciones: mantenga primero una conversación en Live y mida después.
bench-set-empty = { $path } no tiene frases.
bench-no-asr-set = La medición del reconocimiento necesita su conjunto: { $path } — una lista de {"{"}"audio": archivo, "text": lo que dice, "lang": su idioma{"}"}.
bench-kind = La medición no tiene el tipo «{ $kind }»: latency, floor o asr.
role-not-object = Un rol se escribe como un objeto con campos: al menos un nombre.
role-no-name = El rol no tiene nombre: póngale uno.
role-bad-id = «{ $id }» no puede ser el identificador de un rol: hasta 40 letras latinas minúsculas, cifras, _ y -.
role-unknown = No hay ningún rol «{ $id }» en la carpeta de roles.
role-none = No hay ningún rol elegido: elija uno primero en Live.
role-review-no-lines = Con este rol aún no se ha oído nada de la persona: mantenga primero la conversación y pida después su análisis.

render-voxcpm-missing = VoxCPM2 está elegido pero no descargado: descárgalo en Modelos (locución) o elige otro motor.
render-voxcpm-load-failed = VoxCPM2 no se cargó: { $error }
render-voxcpm-model-missing = VoxCPM2 no está descargado ({ $path }): descárgalo en Ajustes → Modelos → Voz.
render-voxcpm-needs-voice = VoxCPM2 clona una voz: asigna una voz al papel (un clon) o elige otro motor de voz.
setup-comp-voxcpm-purpose = Voz multilingüe sin tokenizador (30 idiomas) con clonación a partir de una referencia corta, salida a 48 kHz; un motor de locución alternativo.
render-voxcpm-lora-missing = El adaptador LoRA elegido para VoxCPM2 no sirve ({ $path }): indica en Ajustes -> Modelos -> Voz una carpeta con lora_weights.safetensors y lora_config.json, o ponlo en none.

speech-fragment-no-take = El bloque no tiene toma donde poner la frase: locútalo primero.
speech-fragment-checking = Revisando la toma de oído para encontrar sus palabras…
speech-fragment-voicing = Locutando la frase…
speech-fragment-no-words = La toma no tiene tiempos de palabra para colocar la frase: revísala de oído primero y vuelve a locutar la frase.
speech-fragment-empty = La frase está vacía.
speech-fragment-bad-range = Selecciona una frase en el texto del bloque.
higgs-merge-storage-busy = Espera a que termine el traslado o la fusión de modelos e inténtalo de nuevo.
higgs-merge-invalid-quant = Cuantización no válida.
higgs-merge-invalid-name = Nombre de modelo no válido.
higgs-merge-name-taken = Ya existe un modelo Higgs llamado «{ $name }». Elige otro nombre.
higgs-merge-invalid-scale = La escala debe estar entre -2 y 2.
higgs-merge-invalid-mode = Modo de combinación no válido.
higgs-merge-local-path = Se requiere una ruta local absoluta.
higgs-merge-relative-path = No se permiten componentes de ruta relativos.
higgs-merge-device-path = No se permiten rutas de dispositivos ni nombres reservados.
higgs-merge-adapter-path = Se requiere una carpeta LoRA o un archivo .safetensors o .gguf.
higgs-merge-base = Leyendo el modelo base
higgs-merge-adapter = Leyendo el adaptador LoRA
higgs-merge-binding = Comprobando la correspondencia de tensores
higgs-merge-merge = Fusionando los pesos del modelo
higgs-merge-publish = Guardando el modelo fusionado
higgs-merge-invalid = No se puede iniciar la fusión de Higgs. { $detail }
higgs-merge-failed = La fusión de Higgs falló en { $stage }: { $detail }
higgs-merge-pick-file = Elegir un archivo de modelo o adaptador
higgs-merge-file-filter = Archivos GGUF y safetensors

render-higgs-model-custom-missing = El modelo Higgs elegido en Ajustes -> Modelos -> Voz no sirve ({ $path }): la carpeta necesita un .gguf, config.json y tokenizer.json, o none para volver a los cuantos descargados.
setup-comp-fish-audio-purpose = Síntesis por lotes nativa en CUDA con caché opcional de códigos de referencia (Fish Audio Research License).
setup-comp-qwen-audio-jev-purpose = Preguntas sobre audio, clasificación y puntuaciones (CC BY-NC-SA 4.0).
audio-tools-missing = Instala { $model } en Ajustes → Modelos.
audio-tools-fish-cuda = Los lotes nativos de Fish Audio necesitan una compilación CUDA.
audio-tools-fish-invalid = Introduce entre uno y cuatro textos no vacíos de hasta 1200 caracteres cada uno.
audio-tools-question-invalid = Introduce una pregunta de hasta 600 caracteres.
audio-tools-criteria-invalid = Introduce entre 2 y { $max } etiquetas o niveles distintos de hasta 120 caracteres.
audio-tools-fish-transcript = Añade una transcripción a la referencia de voz { $name } antes de usarla en Fish Audio.
audio-tools-form-invalid = Envía un archivo de audio y sus ajustes de análisis.
audio-tools-duration = Usa una grabación de hasta 60 segundos.
audio-tools-no-decision = El modelo no devolvió una decisión sobre el audio.
audio-tools-event-too-large = Un evento de audio.cpp superó el límite de respuesta.
audio-tools-stream-incomplete = El flujo de audio.cpp terminó antes de completarse.
director-review-changed = El proyecto o sus tomas han cambiado. Actualiza la comparación o el informe.
director-review-no-reference = Aprueba una toma guardada antes de comparar.
director-review-no-candidate = Elige otra toma guardada para comparar.
speech-unlink-previous = Desactiva el ajuste al bloque anterior antes de subir una muestra propia.
director-review-match-unavailable = Usa un bloque contiguo del mismo capítulo con la misma voz de Drama 3 e idioma. Elige una toma vigente sin recortes, errores ni ajustes, dentro del límite de referencia (hasta 12 segundos).
director-review-request = Elige bloques existentes y empalmes adyacentes. Se admite un umbral de 0 a 100 % y hasta 16 empalmes.
director-review-preparing = Preparando el montaje de voces
director-review-listening = Evaluando empalmes con Jev Tiny

director-annotations-mark-invalid = Elige un intervalo válido dentro de un capítulo y un objetivo de ritmo válido.
director-annotations-reference-invalid = Elige una referencia aprobada y guardada con tiempos de palabras.
director-annotations-mark-overlap = Este objetivo de ritmo coincide con otra marca. Edita la marca existente.
director-annotations-issue-missing = La incidencia ya no existe.
director-annotations-status-invalid = Elige un estado de revisión válido.
director-review-baseline-audio = El audio de la versión de referencia no está disponible o ha cambiado.
director-annotations-join-invalid = Elige un empalme adyacente del capítulo de la marca para la pausa intencional.
director-review-context-long = La comparación con las frases vecinas supera cinco minutos. Compara solo la frase.

speech-fragment-shared-word = La comprobación oyó los caracteres seleccionados como una sola palabra: selecciona la palabra entera.
speech-fragment-context = La lectura de la frase depende del texto que la rodea: vuelve a locutar el bloque entero.
speech-fragment-stale = La toma se locutó para otro texto: vuelve a locutar el bloque primero.
speech-take-limit = Se ha alcanzado el límite de numeración de tomas de este bloque.
speech-fragment-edited = El bloque cambió en otra ventana mientras se locutaba la frase: no se cambió nada. Vuelve a locutar la frase.

llm-unreachable = no hay conexión con { $host }: comprueba la conexión a internet o configura un proxy en Ajustes → Red ({ $error })

voice-transfer-language = Elige un idioma de destino compatible con Qwen3-TTS.

voice-transfer-text = Escribe una muestra con letras o números de hasta { $max } caracteres.

voice-transfer-model = Instala el modelo de clonación Qwen3-TTS Base para la cuantización seleccionada en Ajustes → Modelos.

voice-transfer-preparing = Preparando la voz de origen

voice-transfer-generating = Generando voz en el idioma de destino

voice-transfer-finishing = Preparando el audio para escucharlo

voice-transfer-gone = Esta muestra ya no está disponible. Genérala de nuevo.

voice-transfer-name = Escribe un nombre con al menos una letra o un número.

voice-transfer-name-taken = Ya existe una voz llamada «{ $name }». Elige otro nombre.

setup-comp-asr-gguf-gigaam-v4-purpose = GigaAM v4: ruso con puntuación, el más preciso en habla rusa (Sber)

setup-comp-asr-gguf-gigaam-multilingual-purpose = GigaAM Multilingual v2: 21 idiomas con puntuación, entre ellos ruso y los de Asia Central y el Cáucaso (Sber)
