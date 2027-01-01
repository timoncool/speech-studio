<div align="center">

<img src="frontend/public/favicon.svg" width="72" alt="Logo de Speech Studio"/>

# Speech Studio

**Estudio de voz con IA gratuito y sin conexión para Windows, macOS (Apple silicon) y Linux: pone voz a cualquier texto con voces clonadas e integradas y convierte grabaciones en texto con sus hablantes. El ruso, bien hecho: números en su caso, acentos, «ё» y homógrafos. 100% local, cero Python: una aplicación nativa (Rust + C++ sobre CUDA, Vulkan o Metal). Descarga los componentes que necesites.**

[![License](https://img.shields.io/github/license/timoncool/speech-studio?style=flat-square)](LICENSE)
[![Stars](https://img.shields.io/github/stars/timoncool/speech-studio?style=flat-square)](https://github.com/timoncool/speech-studio/stargazers)
[![Latest release](https://img.shields.io/github/v/release/timoncool/speech-studio?include_prereleases&style=flat-square)](https://github.com/timoncool/speech-studio/releases)
[![Downloads](https://img.shields.io/github/downloads/timoncool/speech-studio/total?style=flat-square)](https://github.com/timoncool/speech-studio/releases)
[![Last commit](https://img.shields.io/github/last-commit/timoncool/speech-studio?style=flat-square)](https://github.com/timoncool/speech-studio/commits)

[English](README.md) · [Русский](README.ru.md) · [中文](README.zh.md) · **Español** · [Português](README.pt.md) · [Français](README.fr.md) · [Türkçe](README.tr.md)

![Speech Studio: un diálogo con una voz para cada personaje](docs/screenshots/es-01-speech.webp)

</div>

## Qué es

**Speech Studio** tiene tres modos. **Speech** pone voz a un texto: una frase, un diálogo con una voz por personaje, un pódcast que te escribe el director o un libro entero desde EPUB, FB2, PDF o DOCX. **Listening** convierte una grabación, un vídeo o un enlace en texto con quién dijo qué y cuándo, lo edita por sus palabras, comprueba una locución contra el texto que debía decir y crea voces de la biblioteca a partir de sus hablantes. **Live** es una conversación por voz con un agente de IA conectado por MCP: dice cada frase en cuanto la escribe y te oye por el micrófono.

Todo funciona **en tu equipo**: sin nube ni suscripción; tus textos, grabaciones y huellas de voz no salen del ordenador. Si quieres una voz que tu tarjeta no puede ejecutar, también están las voces en la nube de **OpenRouter**, **Google Gemini**, **fal.ai** y **Runware**, cada una con su clave y una confirmación antes de la primera llamada; vienen desactivadas.

Es una **aplicación totalmente nativa**: sin Python embebido, sin torch, sin wheels de CUDA. Todo el estudio es **Rust + motores nativos C++ (GGUF/ONNX) sobre CUDA, Vulkan o Metal**. Los modelos, los motores, las bibliotecas de CUDA y VC++ y ffmpeg **los descarga la propia aplicación** en el primer inicio, y un modelo que ya tiene otro estudio del autor se toma de él en lugar de descargarlo otra vez. **La aplicación está hecha y probada para tarjetas NVIDIA**; para lo demás, mira *Qué se ejecuta dónde*.

## Para agentes de IA

Mientras Speech Studio está abierto, sirve MCP en `http://127.0.0.1:8797/mcp`: un agente como Claude Code, Claude Desktop, Cursor o Codex hace todo lo que hace la ventana con el mismo código: pone voz a un texto en un archivo con una sola llamada, crea y edita proyectos bloque a bloque, asigna voces a personajes, diseña una voz a partir de una descripción, transcribe y comprueba grabaciones y exporta audiolibros con capítulos y subtítulos. En Ajustes, **Agente (MCP)** muestra si hay un agente conectado y qué pegar en el cliente. Lo único que un agente no puede hacer es encender el micrófono: Live, una grabación y la prueba del micrófono solo empiezan con tu propio clic o tecla.

1. Instala el estudio desde la [última versión](https://github.com/timoncool/speech-studio/releases/latest) y ábrelo.
2. Conéctate a su servidor MCP:
   ```bash
   claude mcp add --transport http speech-studio http://127.0.0.1:8797/mcp
   ```
   Otros clientes: `{ "mcpServers": { "speech-studio": { "type": "streamable-http", "url": "http://127.0.0.1:8797/mcp" } } }`
3. Lee la habilidad que sirve el servidor (recurso `studio://skill`), el mismo texto que [docs/mcp-skill.md](docs/mcp-skill.md), y empieza por la herramienta `studio_status`.

En el mismo puerto el estudio habla la API de audio de OpenAI —`POST /v1/audio/speech`, `POST /v1/audio/transcriptions`, `GET /v1/models`—, así que las herramientas hechas para OpenAI locutan y transcriben a través de él, con el nombre de una voz de la biblioteca como `voice`. [llms.txt](llms.txt) dice lo mismo para las herramientas que lo buscan. Solo pueden conectarse los programas de este equipo.

## Qué puedes hacer con él

- **Un audiolibro** — suelta un EPUB o FB2: capítulos, personajes con sus voces, un M4B con capítulos y portada, volumen ACX comprobado.
- **Un pódcast o un diálogo** — el director escribe un pódcast sobre un tema para dos o tres voces, o pega líneas como «Ana: …»; la línea de tiempo muestra cada solapamiento.
- **Una locución para un vídeo** — pon voz a un guion o a subtítulos dentro de sus tiempos, añade música y sonidos en el editor de pistas y exporta al volumen del vídeo.
- **La transcripción de una entrevista o una clase** — quién dijo qué y cuándo, tiempos de cada palabra, subtítulos según las normas de las cadenas, la grabación editada por su texto.
- **La revisión de un doblaje** — superpón el guion a la grabación y verás cada palabra dicha mal u omitida.
- **Tu propia biblioteca de voces** — graba o importa voces, límpialas y crea voces a partir de los hablantes de una grabación.
- **Una voz para tu agente de IA** — habla con Claude Code o cualquier agente MCP en Live, o deja que locute y transcriba archivos por MCP o por la API compatible con OpenAI.

Ejemplos de todos los motores y voces, con los acentos rusos antes y después, en la [página del proyecto](https://timoncool.github.io/speech-studio/es.html).

## Tres modos

| Modo | Qué hace |
|------|--------------|
| 🔊 **Speech** | Texto, diálogo, pódcast o libro → bloques locutados con tomas, revisados de oído y exportados en WAV, FLAC, MP3, OGG, M4A o M4B con capítulos, subtítulos y texto sincronizado |
| 👂 **Listening** | Audio, vídeo o enlace → una transcripción con hablantes y tiempos por palabra, un reproductor karaoke, edición por texto, exportación a SRT, VTT, ASS, TXT o JSON y comparación con un texto de referencia |
| 🎙️ **Live** | Una conversación por voz con un agente de IA: el agente conectado por MCP dice cada frase en cuanto la escribe, usted responde al micrófono y se reconoce frase a frase, una frase dicha encima lo detiene; solo usted enciende el micrófono, pausa con M o Ctrl+Mayús+Espacio, un widget sobre todas las ventanas |

## Funciones

**Voces y motores**

- **Seis motores locales**: [Higgs Audio v3](https://huggingface.co/bosonai) (clonación, emociones y sonidos), **Fish Audio Drama 3** (la voz abierta más potente; entera en una tarjeta de 24 GB, desde 6 GB con sus expertos en la RAM), **Audio8 TTS** (habla natural en 23 idiomas, clonación o la voz propia del modelo), **Supertonic 3** (rápido, diez voces integradas), **Qwen3-TTS 1.7B** (nueve voces integradas, clonación, una instrucción por bloque) y **Qwen3-TTS con acento ruso**, la LoRA de siriusfreak aplicada al vuelo.
- **Motor por personaje y por bloque** sobre el del proyecto; un motor que no puede hablar con la voz elegida dice qué voz propia usará.
- **Biblioteca de voces**: un paquete de voces con un clic, 743 voces rusas del catálogo en la nube, grabación con micrófono, importación de archivos y ZIP, foto, género, edad, idioma, etiquetas y consentimiento; la transcripción de la referencia se reconoce una vez y se guarda.
- **Limpieza de referencias**: Mel-Band Roformer separa la voz de la música y **DPDFNet** quita el ruido con un control de intensidad para que la voz siga viva; el original se conserva.
- **El mejor fragmento de la referencia**: ventanas en las pausas entre palabras reconocidas, cada una con su duración, relación señal/ruido, saturación y pausa más larga.
- **Voz por descripción**: Qwen3-TTS VoiceDesign crea una voz a partir de «una anciana con voz suave y algo ronca…»: escucha varios candidatos y guarda uno en la biblioteca.

- **Voces en la nube** — OpenRouter, Google Gemini (peticiones en paralelo o Batch a mitad de precio), fal.ai y Runware, cada una con su clave y una confirmación antes de la primera llamada.

**Texto que suena bien**

- **Normalizador del ruso**: números en el caso y género correctos, fechas, horas, dinero, unidades, números romanos, marcas latinas y siglas.
- **Acentos, «ё» y homógrafos** con RUAccent: el modelo grande de homógrafos (big_poetry en int8, las mismas elecciones que fp32) elige por la frase; los dudosos se resaltan para ti y tus `+` se respetan.
- **Diccionario de pronunciación**: sustitución, regex y fonemas, con ámbito de proyecto, idioma, voz o motor, importación de Balabolka `.rex`/`.dic`/`.bxd` y prueba de oído desde el propio diccionario.
- **Marcado compatible con SpeechKit**: acento `+`, pausas `sil<[300]>` y `[pause 500ms]`, tempo `[rate:1.2]`, `**énfasis**`; lo que un motor ignora se marca, nunca se pierde en silencio.

- **Aún más texto bien leído** — un subconjunto de SSML, pistas de prosodia en color palabra por palabra, teléfonos, correos y códigos, un fragmento en otro idioma con la misma voz y una revisión del guion antes de locutar.

**Proyectos**

- **El texto como línea de tiempo**: bloques con hablantes, tomas (hasta cinco), control de obsoletos, deshacer y rehacer, arrastrar para reordenar, buscar y reemplazar con regex, notas y marcadores.
- **Control de calidad**: cada toma se reconoce de vuelta y se compara palabra a palabra, además de comprobar saturación, silencio, corte, chasquido final, frase repetida, cola larga, música o ruido en vez de voz y parecido con la voz de referencia; varias tomas con la mejor elegida.
- **Diálogos y pódcasts**: las líneas `Ana:` y `[Ana]` se vuelven personajes, el director escribe un pódcast sobre un tema para N hablantes, continúa un guion dentro de un proyecto abierto o reescribe las líneas seleccionadas, las pausas negativas crean interrupciones y la **línea de tiempo** muestra cada solapamiento con cortar, unir o mantener.
- **Audiolibros**: EPUB, FB2, PDF, DOCX, HTML, Markdown y TXT con vista previa de capítulos, reparto por el director, M4B con capítulos y portada, partes para libros largos y comprobación de volumen ACX.
- **Subtítulos como proyecto**: las líneas de SRT, VTT y ASS se locutan en su tiempo: el tempo se sube de antemano, una toma que no cabe se repite y después se acelera y se toma prestado el silencio previo.
- **Comprobación antes de exportar**: se listan los bloques sin audio, obsoletos, fallidos, con el archivo cambiado o más largos que su réplica; solo la duración puede dejarse pasar.
- **Volumen**: preajustes de vídeo (−14 LUFS), pódcast (−16 LUFS) y ACX con limitador true-peak, room tone y respiraciones entre bloques.
- **Archivo de proyecto**: `.speechproj` con texto, voces y audio lleva un proyecto a otro equipo.

- **Montaje** — un editor de pistas bajo el texto: mover, recortar, fundidos y volumen de cada clip, pistas de música y sonidos desde archivos o carpetas, o una canción hecha allí mismo en YuE2, MiniMax Music3 o ACE-Step Studio.
- **Exportación para cada uso** — un archivo por capítulo, una pista por personaje en un ZIP, una tabla CSV de réplicas, efectos de voz (radio, teléfono, megáfono), volumen parejo de los fragmentos, frecuencia y profundidad de bits, plantillas de nombres, un manifiesto SHA-256 y una nota de cómo se hizo.
- **Comparar y aprobar** — A/B de tomas, una comparación a ciegas de motores sobre el mismo texto, bloques aprobados que una nueva locución no toca, un semáforo de calidad y un informe del proyecto.
- **Libros y obras** — el estilo directo aparte del narrador, un reparto de personajes con voces elegidas para ellos, notas al pie limpiadas, los nombres del libro al diccionario, un proyecto actualizado desde un libro corregido sin perder lo ya locutado y un reproductor HTML del libro.

**Listening**

- El reconocimiento de voz usa el servidor compartido audio.cpp; su disponibilidad depende de la versión instalada.
- **Una pista para CrisperWhisper**: tema y grafías, más las correcciones que añadas.
- **Lote**: suelta varios archivos a la vez; cada uno pasa a ser una grabación en la cola de reconocimiento.
- **Un texto conocido sobre la grabación**: el texto de referencia toma el tiempo de cada palabra oída, frase a frase.
- **Voces desde hablantes**: una voz de biblioteca con las palabras más limpias de cada hablante.

- **Mientras hablas** — reconocimiento desde el micrófono frase a frase, una carpeta vigilada reconocida en segundo plano, reconocimiento rápido sin el editor.
- **El modelo adecuado por sí solo** — con el idioma en Auto, VoxLingua107 lo detecta y la grabación va a un reconocedor que lo conoce; el modelo elegido se descarga la primera vez que se usa.
- **Subtítulos según las normas de las cadenas** (Netflix, BBC y otras), quién habla cuánto, números en cifras al exportar.

**Live**

- **Una conversación por voz** — el agente conectado por MCP dice cada frase en cuanto la escribe; respondes al micrófono y se te reconoce frase a frase; una frase de dos palabras o más dicha encima del agente lo detiene, mientras que una tos, una risa o un «ajá» no; una línea escrita le llega como si la hubieras dicho.
- **Cambios al vuelo** — la voz del agente, el reconocedor, el idioma y el micrófono se cambian en mitad de la conversación, por ti o por el agente cuando se lo pides: el reconocedor cambia sin reiniciar nada, un micrófono o un idioma nuevos reinician el micrófono y, mientras carga el motor de la nueva voz, la ventana dice «Cargando la voz…».
- **Un ritmo natural** — una frase del agente se dice entera hasta 300 caracteres, una pausa que el motor deja dentro de una frase dura como mucho 0,6 s y cada frase suena una sola vez.
- **Solo tú enciendes el micrófono** — Live, una grabación en Listening, una grabación de voz y la prueba del micrófono solo empiezan con tu propio clic o tecla; un agente no tiene ninguna herramienta que encienda el micrófono, y la ventana no acepta sus clics en esos botones. La barra superior muestra «Micrófono encendido», para qué y desde hace cuánto, con una cruz que lo apaga; si no hay ninguna ventana del estudio abierta durante cinco segundos, el micrófono se apaga solo.
- **Micrófono y sonido** — pausa con M o Ctrl+Mayús+Espacio desde cualquier ventana (el agente calla y no te oye; mantener para hablar), la cruz termina la conversación y lo que el agente está diciendo, medidores de nivel, escucharte a ti mismo, prueba del altavoz y volumen del agente.
- **Roles: un entrenador para cualquier conversación** — elija a quién interpreta el agente: un entrevistador, un inversor, un cliente que quiere descuento, un escéptico, un jefe, un colega difícil, el público, un compañero de idioma, un oponente de debate. Un rol es una idea lista, no un marco: el agente puede cambiarlo, y entre los dos inventan los suyos hablando — una conversación difícil, un ejercicio de dicción o de idioma, una improvisación, una escena de teatro — y los guardan como archivo en la carpeta `roles`. Tras la conversación, el análisis del agente da su ritmo, pausas, muletillas y lo rápido que respondió, tres frases suyas, tres cosas que cambiar y un objetivo, comparado con su última vez en el mismo rol.
- **Cinco aspectos y un widget** — aura, onda, barras, radial y matriz, y un pequeño widget sobre todas las ventanas; Ctrl+3 abre Live.
- **Medido** — tu frase es texto 0,64–0,74 s después de que dejas de hablar (Parakeet en una RTX 4090), y el primer sonido de la respuesta llega entre 15 ms y 1 s después de que el agente la escribe, según el motor.

**En todas partes**

- **API compatible con OpenAI**, **MCP** con control de la ventana para agentes y un panel de asistente con un modelo de OpenRouter y las mismas herramientas.
- **Diagnóstico**: tarjeta gráfica, controlador, CUDA, bibliotecas, registros y un paquete para informes de errores sin claves.
- **Toda la aplicación en seis idiomas**, tema claro y oscuro, actualización automática y totalmente portátil.
- **El primer arranque pregunta solo lo que quieres** — voces, reconocimiento y extras; los motores, las bibliotecas y la versión para tu tarjeta llegan con ellos, una línea cada uno con su tamaño.
- **Paleta de comandos** (Ctrl+K), atajos propios, un modo simple y una pista «?» en cada control.

## Capturas

La pantalla de inicio: un texto, un libro, subtítulos o un guion de pódcast se convierten en proyecto:

![Pantalla de inicio de Speech Studio](docs/screenshots/es-08-home.webp)

Listening: transcripción con hablantes y tiempos por palabra, reproductor karaoke, edición por texto y exportación:

![Listening en Speech Studio](docs/screenshots/es-06-listening.webp)

Live: una conversación por voz con un agente de IA: lo que dijiste y lo que responde, cinco aspectos, pausa y fin de la conversación:

![Live en Speech Studio](docs/screenshots/es-11-live.webp)

## Requisitos

- **SO:** Windows 10 / 11 (x64); macOS 13 o posterior en Apple silicon y Linux x86-64 como compilaciones experimentales
- **GPU:** NVIDIA con 8 GB de VRAM o más. Las tarjetas desde Turing (GTX 16, RTX 20 y posteriores) con controlador 580 o posterior usan las compilaciones CUDA 13; GTX 900, GTX 10, Volta y los controladores 525–579 usan las compilaciones CUDA 12 de Higgs, Audio8, Supertonic, Parakeet, Nemotron, CrisperWhisper, la diarización, Qwen3-TTS, la separación y el director, y Parakeet Ultra por Vulkan. Drama 3 necesita CUDA 13: cabe entero en 24 GB; desde 6 GB sus expertos (18 GB) viven en la RAM, que entonces necesita 32 GB, y la VRAM que toma se elige en Ajustes (Auto o de 5 a 24 GB). Una tarjeta AMD o Intel usa las compilaciones Vulkan, un equipo sin tarjeta las de CPU y un Mac Metal (sin Drama 3); estas configuraciones no las ha probado el autor
- **WebView2**: viene en Windows 11; en Windows 10 lo descarga el instalador
- **Disco:** unos 9 GB para los modelos, motores y bibliotecas por defecto, más lo que añadas (Drama 3 ocupa 23 GB)

En un equipo con NVIDIA solo instalas a mano un **[controlador NVIDIA](https://www.nvidia.com/Download/index.aspx)** reciente.

## Inicio rápido

1. **Descarga** de la [última versión](https://github.com/timoncool/speech-studio/releases/latest): para Windows la portátil `Speech-Studio-<versión>-portable-windows-x64.zip` (descomprímela donde quieras) o el instalador `Speech.Studio_<versión>_x64-setup.exe`; para macOS `Speech-Studio-<versión>-macos-arm64.dmg`; para Linux `Speech-Studio-<versión>-linux-x86_64-experimental.AppImage` o `Speech-Studio-<versión>-linux-amd64-experimental.deb`.
2. **Ejecuta** `Speech Studio.exe` (Windows), Speech Studio desde Aplicaciones (macOS) o el AppImage (Linux).
3. En el panel **Primer inicio** pulsa **Descargar lo marcado**: la aplicación descarga una vez los modelos, motores y bibliotecas.
4. **Pega un texto** y pulsa **Crear**, o cambia a **Listening** y suelta una grabación.

> En Windows todo se descarga y vive **dentro de la carpeta de la aplicación**: modelos, cachés, voces y proyectos no van a ningún otro sitio. En Linux vive en `~/.local/share/speech-studio`, en macOS en `~/Library/Application Support/Speech Studio`.

Qué cambió y cuándo está en [CHANGELOG.md](CHANGELOG.md), y el botón de destellos de la parte superior lo muestra. Reglas para colaboradores y agentes de código: [AGENTS.md](AGENTS.md).

## Modelos y motores

- **Voz a partir de una muestra** — VoxCPM2 genera audio a 48 kHz. Prueba IndexTTS2 para chino e inglés y Mat-TTS v3 para ruso con acentos marcados.
- **Transcripción y dictado** — TinyASR usa audio.cpp. Elige uno de los 12 paquetes que incluya tu idioma. Para español, usa EN-ES-IT-PT.
- **Conversación por voz** — Haru 4B Q8 responde en tiempo real en modo experimental. SAVA detecta el fin de cada intervención.
- **Entrenamiento** — Entrenar una LoRA de VoxCPM2 requiere pesos Q8 específicos y voxr en Windows x64 con CUDA 13 y una GPU SM 89.

Speech Studio descarga los componentes necesarios para las funciones y los dispositivos elegidos. Los modelos, los motores y sus dependencias son distintos: instalar un modelo no siempre instala el entorno o códec compartido. Consulta el [catálogo de modelos y motores](MODELS.es.md#models-es) para ver fuentes, archivos, versiones compatibles y condiciones de uso.

## Solución de problemas

**El instalador se detiene en WebView2.** Instala WebView2 con el instalador [Evergreen Standalone x64](https://go.microsoft.com/fwlink/p/?LinkId=2124701) de Microsoft y ejecuta de nuevo el instalador de Speech Studio.

**Las descargas se atascan o fallan.** Los archivos grandes continúan donde se quedaron: pulsa el botón otra vez. Si Hugging Face o GitHub están bloqueados, configura un proxy en Ajustes → **Red**, o coloca los archivos de la tabla y pulsa **Importar de carpeta**.

**Un motor de voz habla de una tarjeta o controlador antiguos.** Las compilaciones CUDA 13 necesitan una tarjeta desde Turing (GTX 16, RTX 20 y posteriores) y el controlador 580 o posterior; GTX 900, GTX 10, Volta y los controladores 525–579 reciben solas las compilaciones CUDA 12. Drama 3 solo tiene compilación CUDA 13: en una tarjeta o un controlador más antiguos actualiza el controlador o usa otro motor o las voces en la nube.

**El reconocimiento no encuentra voz.** La grabación está por debajo del umbral de voz: bájalo en **Reconocimiento → Corte en las pausas**.

**Ajustes → Diagnóstico** reúne un paquete para informes de errores sin claves: adjúntalo a un [issue](https://github.com/timoncool/speech-studio/issues).

## Cómo funciona

Speech Studio usa una aplicación **Tauri 2 (Rust)**, `speech-server` (axum) local en `127.0.0.1:8797` y una interfaz React 19, Vite y Tailwind. Los crates de Dub forman parte de la aplicación. El reconocimiento sin conexión, incluido TinyASR, utiliza el servidor [timoncool/audio.cpp](https://github.com/timoncool/audio.cpp). Qwen3-TTS Base usa audio.cpp; CustomVoice y VoiceDesign usan [qwentts.cpp](https://github.com/timoncool/qwentts.cpp), y Drama 3 usa [drama-rs](https://github.com/timoncool/drama-rs). DPDFNet, RUAccent y WeSpeaker usan ONNX Runtime. BSRoformer.cpp y llama.cpp son servidores auxiliares; FFmpeg procesa el audio. No se necesita un proceso Python en ejecución.


### Compilar desde el código

```bash
git clone https://github.com/timoncool/speech-studio.git
cd speech-studio

cd frontend && npm install && npm run build && cd ..   # 1) SPA
cargo build --release -p speech-server                  # 2) servidor nativo (axum)
cd desktop && npm install && npx tauri build            # 3) shell de escritorio (Tauri)
```

Necesitas Node 20+, Rust (toolchain MSVC) y WebView2. Los motores no hace falta recompilarlos: la aplicación descarga binarios ya compilados. Los paquetes de la versión salen de `scripts/build-release.ps1` (Windows), `scripts/build-linux-docker.sh` (Linux, en un contenedor Ubuntu 22.04) y `scripts/build-release-macos.sh` (macOS, en un Mac con Apple silicon).

### Linux (experimental)

El .deb y el AppImage para Linux x86-64 son **experimentales**: el mismo código con las compilaciones Linux de los mismos motores, sin probar por el autor en un escritorio Linux real. Las correcciones son muy bienvenidas como pull requests. El controlador NVIDIA (580 o posterior para las compilaciones CUDA 13, 525 o posterior para las CUDA 12), `libgomp1` y `libssl3` vienen del sistema; los modelos y motores van a `~/.local/share/speech-studio`.

### macOS (experimental)

El .dmg para macOS 13 o posterior en Apple silicon también es **experimental**: las compilaciones macOS de los mismos motores sobre Metal, sin probar por el autor en un Mac real. Drama 3 no está allí: funciona solo en tarjetas NVIDIA. La aplicación está firmada ad hoc y sin notarizar, así que macOS detiene el primer inicio: ábrela una vez desde Ajustes del Sistema → Privacidad y seguridad → **Abrir igualmente**. Los modelos y motores van a `~/Library/Application Support/Speech Studio`.

## Estadísticas anónimas y novedades

La aplicación pide novedades al servidor del autor al iniciarse y luego cada hora; la petición no lleva ningún identificador. La pantalla del primer inicio tiene una casilla **Enviar estadísticas de uso anónimas**, marcada por defecto; el mismo interruptor está en Ajustes, junto a **Qué se envía**. Mientras está marcada, la aplicación envía el informe del día: un id de instalación aleatorio creado en este equipo, la versión, el SO, el idioma de la ventana, la tarjeta gráfica como fabricante, un rango de memoria de vídeo y si CUDA funciona, cuántas tareas terminaron, fallaron o se cancelaron, los modelos de cada etapa, los segundos de voz que dieron los motores locales y los segundos que trabajaron para ello, y por qué falló una tarea, en una línea sin rutas, nombres ni texto entre comillas (en una descarga fallida, el componente y el sitio del que venía). Nunca: textos, grabaciones, voces, nombres de archivo ni nada personal. `DO_NOT_TRACK=1` o `STUDIO_TELEMETRY=0` desactivan las estadísticas por completo.

## Más aplicaciones de IA portátiles

| Proyecto | Qué es |
|--------|----------|
| [Dub Studio](https://github.com/timoncool/dub-studio) | Doblaje de vídeo con IA: voces clonadas, subtítulos traducidos y texto en pantalla |
| [ACE-Step Studio](https://github.com/timoncool/ACE-Step-Studio) | Estudio de música con IA: canciones, voces, versiones y clips |
| [YuE2 Studio](https://github.com/timoncool/YuE2-Studio) | Generador de canciones con partitura editable |
| [MiniMax Music3 Studio](https://github.com/timoncool/MiniMax-Music3-Studio) | Estudio de música nativo local/nube con MiniMax Music 3 |
| [VideoSOS](https://github.com/timoncool/videosos) | Estudio de vídeo con IA |

## Contribuir y forks

Los colaboradores son muy bienvenidos: correcciones de las compilaciones **macOS y Linux**, **tarjetas AMD e Intel** sobre Vulkan y más idiomas de la interfaz (`frontend/src/locales/`, `crates/speech-i18n/locales/`): haz un fork y envía un pull request.

## Autores

- **Nerual Dreming** — [Telegram](https://t.me/nerual_dreming) | [X](https://x.com/nerualdreming) | [neuro-cartel.com](https://neuro-cartel.com) | fundador de [ArtGeneration.me](https://artgeneration.me)
- **Neuro-Soft** — [Telegram](https://t.me/neuroport) | aplicaciones de IA portátiles

## Créditos

- **[Boson AI](https://huggingface.co/bosonai)**: Higgs Audio v3, y **[drbaph / Higgs-Audio-v3-Studio](https://huggingface.co/drbaph/Higgs-Audio-v3-Studio)**: sus cuantizaciones GGUF.
- **[Fish Audio](https://fish.audio)**: Drama 3; **[apiplant/drama-q4](https://huggingface.co/apiplant/drama-q4)**: sus pesos Q4; **[drama-rs](https://github.com/timoncool/drama-rs)**: el motor Rust/CUDA.
- **[Equipo Qwen](https://huggingface.co/Qwen)**: Qwen3-TTS; **[ServeurpersoCom / qwentts.cpp](https://github.com/ServeurpersoCom/qwentts.cpp)** y **[Serveurperso/Qwen3-TTS-GGUF](https://huggingface.co/Serveurperso/Qwen3-TTS-GGUF)**: el motor C++ y las cuantizaciones GGUF; **[siriusfreak](https://huggingface.co/siriusfreak/qwen3-tts-12hz-1.7b-ru-stress-cf)**: la LoRA de acento ruso.
- **[Edge0](https://huggingface.co/Edge0/Audio8-TTS-Realistic-Air)**: Audio8 TTS Realistic-Air; **[Hansda/Audio8-TTS-Realistic-Air-GGUF](https://huggingface.co/Hansda/Audio8-TTS-Realistic-Air-GGUF)**: sus cuantizaciones GGUF.
- **[Supertone](https://huggingface.co/Supertone)**: Supertonic 3; **[askurios8/supertonic-3-int8](https://huggingface.co/askurios8/supertonic-3-int8)**: su exportación int8.
- **[RUAccent](https://huggingface.co/ruaccent)**: acentos, «ё» y homógrafos.
- **[NVIDIA](https://huggingface.co/nvidia)**: Parakeet-TDT, Nemotron 3.5 ASR y Nemotron 3 Diarization; el ONNX de la diarización, de [altunenes/parakeet-rs](https://github.com/altunenes/parakeet-rs).
- **[handy-computer / transcribe.cpp](https://github.com/handy-computer/transcribe.cpp)** — Versiones anteriores (GGUF: Parakeet-TDT, Parakeet Ultra, Nemotron 3.5, Silero VAD, VoxLingua107).
- **[Silero](https://github.com/snakers4/silero-vad)**: Silero VAD v6; **[Ceva-IP / DPDFNet](https://huggingface.co/Ceva-IP/DPDFNet)**: supresión de ruido.
- **[nyra health / CrisperWhisper 2.0 turbo](https://huggingface.co/nyralabs/CrisperWhisper2.0_turbo)**: reconocimiento Whisper con tiempos de palabra; **[0xShug0 / audio.cpp](https://github.com/0xShug0/audio.cpp)**: el motor en el que funcionan Higgs Audio v3, Audio8 TTS, Supertonic 3, Parakeet-TDT v3, Nemotron 3.5, CrisperWhisper y Nemotron 3 Diarization.
- **[chenmozhijin / BSRoformer.cpp](https://github.com/chenmozhijin/BSRoformer.cpp)** y **[GaboxR67](https://huggingface.co/GaboxR67)**: separación de voz.
- **[WeSpeaker](https://huggingface.co/Wespeaker/wespeaker-voxceleb-resnet34-LM)**: parecido de voz; **[Google Gemma](https://huggingface.co/google)** y **[llama.cpp](https://github.com/ggml-org/llama.cpp)**: el director.
- **[ONNX Runtime](https://github.com/microsoft/onnxruntime)**, **[FFmpeg](https://ffmpeg.org)**, **[Tauri](https://tauri.app)**, **[ort](https://github.com/pykeio/ort)** y las bibliotecas NVIDIA CUDA.

## Apoya al autor

Hago software libre e investigo en IA; casi todo lo que creo es gratuito. Las donaciones me permiten crear e investigar más.

<!-- donate:start -->
<p>
<a href="https://app.lava.top/products/b2b5622d-76aa-4f3f-a551-863974877dc5/46fa7e6f-7a34-4c7c-b171-fab47d03eae0?currency=USD"><img src=".github/donate/es-lava-button-82b8bb07.svg" alt="Desde cualquier país, incluida China. Donación única · Apoyo mensual. Visa · Mastercard · Apple Pay · PayPal · JCB · Diners Club · Discover · PIX · SEPA · iDEAL / Wero · Bancontact · MB WAY · Mir · SBP" width="450"></a>&nbsp;&nbsp;<a href="https://boosty.to/neuro_art"><img src=".github/donate/es-boosty-button-d84d1518.svg" alt="Desde Rusia, Bielorrusia o la CEI. Suscripción mensual. Visa / Mastercard desde cualquier país (USD, EUR) · tarjetas rusas (Mir) · SBP · SberPay" width="370"></a>
</p>
<p>
<a href="DONATE.es.md"><b>Todas las formas de apoyar, con instrucciones</b></a> · <a href="https://timoncool.github.io/speech-studio/donate.html">en el sitio</a>
</p>
<!-- donate:end -->

## Historial de estrellas

<a href="https://github.com/timoncool/speech-studio/stargazers">
 <picture>
   <source media="(prefers-color-scheme: dark)" srcset="docs/stars-dark.svg" />
   <source media="(prefers-color-scheme: light)" srcset="docs/stars-light.svg" />
   <img alt="Star History Chart" src="docs/stars-light.svg" />
 </picture>
</a>

## Licencia

El código de la aplicación es [MIT](LICENSE). Los modelos y otros componentes tienen sus propias [licencias y condiciones](MODELS.es.md#models-es).

<sub>texto a voz · clonación de voz · TTS en ruso · acentos · creador de audiolibros · pódcast · reconocimiento de voz · transcripción · diarización · sin conexión · local · código abierto · Windows · macOS · Linux</sub>
