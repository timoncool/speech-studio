<div align="center">

<img src="frontend/public/favicon.svg" width="72" alt="Logo do Speech Studio"/>

# Speech Studio

**Estúdio de voz com IA gratuito e offline para Windows, macOS (Apple silicon) e Linux — dá voz a qualquer texto com vozes clonadas e embutidas e transforma gravações em texto com quem fala. O russo feito direito: números no caso certo, acentos, «ё» e homógrafos. 100% local, zero Python: um aplicativo nativo (Rust + C++ sobre CUDA, Vulkan ou Metal). Baixe os componentes conforme necessário.**

[![License](https://img.shields.io/github/license/timoncool/speech-studio?style=flat-square)](LICENSE)
[![Stars](https://img.shields.io/github/stars/timoncool/speech-studio?style=flat-square)](https://github.com/timoncool/speech-studio/stargazers)
[![Latest release](https://img.shields.io/github/v/release/timoncool/speech-studio?include_prereleases&style=flat-square)](https://github.com/timoncool/speech-studio/releases)
[![Downloads](https://img.shields.io/github/downloads/timoncool/speech-studio/total?style=flat-square)](https://github.com/timoncool/speech-studio/releases)
[![Last commit](https://img.shields.io/github/last-commit/timoncool/speech-studio?style=flat-square)](https://github.com/timoncool/speech-studio/commits)

[English](README.md) · [Русский](README.ru.md) · [中文](README.zh.md) · [Español](README.es.md) · **Português** · [Français](README.fr.md) · [Türkçe](README.tr.md)

![Speech Studio — um diálogo com uma voz para cada personagem](docs/screenshots/pt-01-speech.webp)

</div>

## O que é

O **Speech Studio** tem três modos. **Speech** dá voz a um texto: uma frase, um diálogo com uma voz por personagem, um podcast que o diretor escreve para você ou um livro inteiro a partir de EPUB, FB2, PDF ou DOCX. **Listening** transforma uma gravação, um vídeo ou um link em texto com quem disse o quê e quando, edita pelas palavras, confere uma locução com o texto que ela deveria dizer e cria vozes da biblioteca a partir de quem fala. **Live** é uma conversa por voz com um agente de IA conectado por MCP: ele diz cada frase assim que a escreve e ouve você pelo microfone.

Tudo roda **na sua máquina**: sem nuvem e sem assinatura; seus textos, gravações e impressões de voz não saem do computador. Se quiser uma voz que sua placa não roda, há também as vozes na nuvem do **OpenRouter**, **Google Gemini**, **fal.ai** e **Runware**, cada uma com sua chave e uma confirmação antes da primeira chamada; vêm desligadas.

É um **aplicativo totalmente nativo**: sem Python embutido, sem torch, sem wheels de CUDA. O estúdio inteiro é **Rust + motores nativos C++ (GGUF/ONNX) sobre CUDA, Vulkan ou Metal**. Modelos, motores, as bibliotecas CUDA e VC++ e o ffmpeg **o próprio aplicativo baixa** na primeira execução, e um modelo que outro estúdio do autor já tem é aproveitado em vez de baixado de novo. **O aplicativo é feito e testado para placas NVIDIA**; para o resto, veja *O que roda onde*.

## Para agentes de IA

Enquanto o Speech Studio está aberto, ele serve MCP em `http://127.0.0.1:8797/mcp`: um agente como Claude Code, Claude Desktop, Cursor ou Codex faz tudo o que a janela faz, pelo mesmo código: dá voz a um texto em um arquivo com uma só chamada, cria e edita projetos bloco a bloco, distribui vozes entre personagens, cria uma voz a partir de uma descrição, transcreve e confere gravações e exporta audiolivros com capítulos e legendas. Em Configurações, **Agente (MCP)** mostra se há um agente conectado e o que colar no cliente. A única coisa que um agente não pode fazer é ligar o microfone: o Live, uma gravação e o teste do microfone só começam com o seu próprio clique ou tecla.

1. Instale o estúdio a partir da [versão mais recente](https://github.com/timoncool/speech-studio/releases/latest) e abra-o.
2. Conecte-se ao servidor MCP:
   ```bash
   claude mcp add --transport http speech-studio http://127.0.0.1:8797/mcp
   ```
   Outros clientes: `{ "mcpServers": { "speech-studio": { "type": "streamable-http", "url": "http://127.0.0.1:8797/mcp" } } }`
3. Leia a habilidade que o servidor oferece (recurso `studio://skill`), o mesmo texto de [docs/mcp-skill.md](docs/mcp-skill.md), e comece pela ferramenta `studio_status`.

Na mesma porta o estúdio fala a API de áudio da OpenAI — `POST /v1/audio/speech`, `POST /v1/audio/transcriptions`, `GET /v1/models` —, então ferramentas feitas para a OpenAI locutam e transcrevem por ele, com o nome de uma voz da biblioteca como `voice`. [llms.txt](llms.txt) diz o mesmo para ferramentas que o procuram. Só programas deste computador podem se conectar.

## O que dá para fazer com ele

- **Um audiolivro** — solte um EPUB ou FB2: capítulos, personagens com suas vozes, um M4B com capítulos e capa, volume ACX conferido.
- **Um podcast ou um diálogo** — o diretor escreve um podcast sobre um tema para duas ou três vozes, ou cole linhas como «Ana: …»; a linha do tempo mostra cada sobreposição.
- **Uma locução para um vídeo** — dê voz a um roteiro ou a legendas dentro dos seus tempos, coloque música e sons no editor de faixas e exporte no volume do vídeo.
- **A transcrição de uma entrevista ou aula** — quem disse o quê e quando, tempo de cada palavra, legendas pelas regras das emissoras, a gravação editada pelo texto.
- **A revisão de uma dublagem** — sobreponha o roteiro à gravação e veja cada palavra dita errada ou pulada.
- **Sua própria biblioteca de vozes** — grave ou importe vozes, limpe-as e crie vozes a partir de quem fala numa gravação.
- **Uma voz para o seu agente de IA** — converse com o Claude Code ou qualquer agente MCP no Live, ou deixe-o locutar e transcrever arquivos por MCP ou pela API compatível com OpenAI.

Exemplos de todos os motores e vozes, com a acentuação russa antes e depois, estão na [página do projeto](https://timoncool.github.io/speech-studio/pt.html).

## Três modos

| Modo | O que faz |
|------|--------------|
| 🔊 **Speech** | Texto, diálogo, podcast ou livro → blocos locutados com tomadas, revisados de ouvido e exportados em WAV, FLAC, MP3, OGG, M4A ou M4B com capítulos, legendas e texto sincronizado |
| 👂 **Listening** | Áudio, vídeo ou link → uma transcrição com falantes e tempos por palavra, um player karaokê, edição pelo texto, exportação para SRT, VTT, ASS, TXT ou JSON e conferência com um texto de referência |
| 🎙️ **Live** | Uma conversa por voz com um agente de IA: o agente conectado por MCP diz cada frase assim que a escreve, você responde ao microfone e é reconhecido frase a frase, uma frase dita por cima o interrompe; só você liga o microfone, pausa com M ou Ctrl+Shift+Espaço, um widget sobre todas as janelas |

## Recursos

**Vozes e motores**

- **Seis motores locais** — [Higgs Audio v3](https://huggingface.co/bosonai) (clonagem, emoções e sons), **Fish Audio Drama 3** (a voz aberta mais forte; inteira numa placa de 24 GB, a partir de 6 GB com os especialistas na RAM), **Audio8 TTS** (fala natural em 23 idiomas, clonagem ou a voz própria do modelo), **Supertonic 3** (rápido, dez vozes embutidas), **Qwen3-TTS 1.7B** (nove vozes embutidas, clonagem, uma instrução por bloco) e **Qwen3-TTS com acento russo**, a LoRA de siriusfreak aplicada na hora.
- **Motor por personagem e por bloco** sobre o do projeto; um motor que não fala com a voz escolhida diz qual voz própria vai usar.
- **Biblioteca de vozes** — um pacote de vozes com um clique, 743 vozes russas do catálogo na nuvem, gravação pelo microfone, importação de arquivos e ZIP, foto, gênero, idade, idioma, tags e consentimento; a transcrição da referência é reconhecida uma vez e guardada.
- **Limpeza da referência** — Mel-Band Roformer separa a voz da música e o **DPDFNet** remove o ruído com controle de intensidade, para a fala continuar viva; o original é guardado.
- **O melhor trecho da referência** — janelas nas pausas entre palavras reconhecidas, cada uma com duração, relação sinal/ruído, clipping e a pausa mais longa.
- **Voz por descrição** — o Qwen3-TTS VoiceDesign cria uma voz a partir de «uma senhora idosa de voz suave e um pouco rouca…»: ouça vários candidatos e guarde um na biblioteca.

- **Vozes na nuvem** — OpenRouter, Google Gemini (pedidos em paralelo ou Batch pela metade do preço), fal.ai e Runware, cada uma com sua chave e uma confirmação antes da primeira chamada.

**Texto que soa certo**

- **Normalizador do russo** — números no caso e gênero certos, datas, horas, dinheiro, unidades, números romanos, marcas latinas e siglas.
- **Acentos, «ё» e homógrafos** pelo RUAccent — o modelo grande de homógrafos (big_poetry em int8, as mesmas escolhas do fp32) decide pela frase; os duvidosos ficam destacados para você e seus `+` são mantidos.
- **Dicionário de pronúncia** — substituição, regex e fonemas, no escopo do projeto, idioma, voz ou motor, importação de Balabolka `.rex`/`.dic`/`.bxd` e teste de ouvido direto do dicionário.
- **Marcação compatível com o SpeechKit** — acento `+`, pausas `sil<[300]>` e `[pause 500ms]`, ritmo `[rate:1.2]`, `**ênfase**`; o que um motor ignora é marcado, nunca descartado em silêncio.

- **Ainda mais texto lido certo** — um subconjunto de SSML, dicas de prosódia em cor palavra por palavra, telefones, e-mails e códigos, um trecho em outro idioma com a mesma voz e uma revisão do roteiro antes da locução.

**Projetos**

- **O texto como linha do tempo** — blocos com falantes, tomadas (até cinco), controle de desatualizados, desfazer e refazer, arrastar para reordenar, buscar e substituir com regex, notas e marcadores.
- **Controle de qualidade** — cada tomada é reconhecida de volta e comparada palavra a palavra, além de checar clipping, silêncio, corte, estalo no fim, frase repetida, cauda longa, música ou ruído no lugar da fala e semelhança com a voz de referência; várias tomadas com a melhor escolhida.
- **Diálogos e podcasts** — linhas `Ana:` e `[Ana]` viram personagens, o diretor escreve um podcast sobre um tema para N falantes, continua um roteiro dentro de um projeto aberto ou reescreve as falas selecionadas, pausas negativas criam interrupções e a **linha do tempo** mostra cada sobreposição com cortar, juntar ou manter.
- **Audiolivros** — EPUB, FB2, PDF, DOCX, HTML, Markdown e TXT com prévia dos capítulos, elenco pelo diretor, M4B com capítulos e capa, partes para livros longos e checagem de volume ACX.
- **Legendas como projeto** — falas de SRT, VTT e ASS locutadas no seu tempo: o ritmo sobe antes, uma tomada que não cabe é refeita e depois vêm a aceleração e o empréstimo do silêncio anterior.
- **Checagem antes de exportar** — blocos sem áudio, desatualizados, com falha, com o arquivo alterado ou mais longos que a fala são listados antes da exportação; só a duração pode ser liberada.
- **Volume** — predefinições de vídeo (−14 LUFS), podcast (−16 LUFS) e ACX com limitador true-peak, room tone e respirações entre blocos.
- **Arquivo de projeto** — `.speechproj` com texto, vozes e áudio leva um projeto para outro computador.

- **Montagem** — um editor de faixas sob o texto: mover, aparar, fades e volume de cada clipe, faixas de música e sons de arquivos ou pastas, ou uma música feita ali mesmo no YuE2, MiniMax Music3 ou ACE-Step Studio.
- **Exportação para cada uso** — um arquivo por capítulo, uma faixa por personagem em um ZIP, uma tabela CSV de falas, efeitos de voz (rádio, telefone, alto-falante), volume uniforme dos trechos, taxa de amostragem e profundidade de bits, modelos de nomes de arquivo, um manifesto SHA-256 e uma nota de como foi feito.
- **Comparar e aprovar** — A/B de tomadas, uma comparação às cegas de motores no mesmo texto, blocos aprovados que uma nova locução não toca, um semáforo de qualidade e um relatório do projeto.
- **Livros e peças** — a fala direta separada da do narrador, um elenco de personagens com vozes escolhidas para eles, notas de rodapé limpas, os nomes do livro no dicionário, um projeto atualizado a partir de um livro corrigido sem perder o que já foi locutado e um player HTML do livro.

**Listening**

- O reconhecimento de fala usa o servidor compartilhado audio.cpp; a disponibilidade depende da versão instalada.
- **Uma dica para o CrisperWhisper** — tema e grafias, mais as correções que você adicionar.
- **Lote** — solte vários arquivos de uma vez; cada um vira uma gravação na fila de reconhecimento.
- **Um texto conhecido sobre a gravação** — o texto de referência recebe o tempo de cada palavra ouvida, frase por frase.
- **Vozes a partir dos falantes** — uma voz da biblioteca com as palavras mais limpas de cada falante.

- **Enquanto você fala** — reconhecimento pelo microfone frase a frase, uma pasta vigiada reconhecida em segundo plano, reconhecimento rápido sem o editor.
- **O modelo certo sozinho** — com o idioma em Auto, o VoxLingua107 o identifica e a gravação vai para um reconhecedor que o conhece; o modelo escolhido é baixado na primeira vez que é usado.
- **Legendas pelas regras das emissoras** (Netflix, BBC e outras), quem fala quanto, números em algarismos na exportação.

**Live**

- **Uma conversa por voz** — o agente conectado por MCP diz cada frase assim que a escreve; você responde ao microfone e é reconhecido frase a frase; uma frase de duas palavras ou mais dita por cima do agente o interrompe, enquanto uma tosse, uma risada ou um «aham» não; uma linha digitada chega a ele como se fosse dita.
- **Mudanças na hora** — a voz do agente, o reconhecedor, o idioma e o microfone mudam no meio da conversa, por você ou pelo agente a seu pedido: o reconhecedor troca na hora, um microfone ou idioma novo reinicia o microfone e, enquanto o motor da nova voz carrega, a janela mostra «Carregando a voz…».
- **Um ritmo natural** — uma frase do agente é dita inteira até 300 caracteres, uma pausa que o motor deixa dentro de uma frase dura no máximo 0,6 s e cada frase toca uma só vez.
- **Só você liga o microfone** — o Live, uma gravação no Listening, uma gravação de voz e o teste do microfone só começam com o seu próprio clique ou tecla; um agente não tem nenhuma ferramenta que ligue o microfone, e a janela não aceita os cliques dele nesses botões. A barra superior mostra «Microfone ligado», para quê e há quanto tempo, com um X que o desliga; sem nenhuma janela do estúdio aberta por cinco segundos, o microfone desliga sozinho.
- **Microfone e som** — pausa com M ou Ctrl+Shift+Espaço de qualquer janela (o agente se cala e não ouve você; segurar para falar), o X encerra a conversa e o que o agente está dizendo, medidores de nível, ouvir a si mesmo, teste do alto-falante e volume do agente.
- **Papéis: um treinador para qualquer conversa** — escolha quem o agente interpreta: um entrevistador, um investidor, um cliente que quer desconto, um cético, um chefe, um colega difícil, a plateia, um parceiro de idioma, um oponente de debate. Um papel é uma ideia pronta, não uma moldura: o agente pode mudá-lo, e vocês dois inventam os seus conversando — uma conversa difícil, um exercício de dicção ou de idioma, um improviso, uma cena de teatro — e guardam como arquivo na pasta `roles`. Depois da conversa, a análise do agente traz o seu ritmo, pausas, vícios de linguagem e a rapidez das respostas, três frases suas, três coisas a mudar e uma meta, em comparação com a última vez no mesmo papel.
- **Cinco visuais e um widget** — aura, onda, barras, radial e matriz, e um pequeno widget sobre todas as janelas; Ctrl+3 abre o Live.
- **Medido** — sua frase vira texto 0,64–0,74 s depois que você para de falar (Parakeet numa RTX 4090), e o primeiro som da resposta chega de 15 ms a 1 s depois que o agente a escreve, conforme o motor.

**Em todo lugar**

- **API compatível com a OpenAI**, **MCP** com controle da janela para agentes e um painel de assistente com um modelo do OpenRouter e as mesmas ferramentas.
- **Diagnóstico** — placa de vídeo, driver, CUDA, bibliotecas, logs e um pacote para relatar erros sem chaves.
- **O aplicativo inteiro em seis idiomas**, tema claro e escuro, atualização automática e totalmente portátil.
- **A primeira execução pergunta só o que você quer** — vozes, reconhecimento e extras; motores, bibliotecas e a versão para a sua placa vêm junto, uma linha cada com seu tamanho.
- **Paleta de comandos** (Ctrl+K), atalhos próprios, um modo simples e uma dica «?» em cada controle.

## Capturas de tela

A tela inicial — um texto, um livro, legendas ou um roteiro de podcast viram projeto:

![Tela inicial do Speech Studio](docs/screenshots/pt-08-home.webp)

Listening — transcrição com falantes e tempos por palavra, player karaokê, edição pelo texto e exportação:

![Listening no Speech Studio](docs/screenshots/pt-06-listening.webp)

Live — uma conversa por voz com um agente de IA: o que você disse e o que ele responde, cinco visuais, pausa e fim da conversa:

![Live no Speech Studio](docs/screenshots/pt-11-live.webp)

## Requisitos

- **SO:** Windows 10 / 11 (x64); macOS 13 ou mais novo em Apple silicon e Linux x86-64 como builds experimentais
- **GPU:** NVIDIA com 8 GB de VRAM ou mais. Placas a partir da Turing (GTX 16, RTX 20 e mais novas) com driver 580 ou mais novo rodam os builds CUDA 13; GTX 900, GTX 10, Volta e drivers 525–579 rodam os builds CUDA 12 do Higgs, Audio8, Supertonic, Parakeet, Nemotron, CrisperWhisper, diarização, Qwen3-TTS, separação e diretor, e o Parakeet Ultra pelo Vulkan. O Drama 3 precisa de CUDA 13: cabe inteiro em 24 GB; a partir de 6 GB os especialistas (18 GB) ficam na RAM, que então precisa de 32 GB, e a VRAM que ele usa é definida nas Configurações (Auto ou de 5 a 24 GB). Uma placa AMD ou Intel roda os builds Vulkan, um computador sem placa os de CPU, um Mac o Metal (sem Drama 3); essas configurações não são testadas pelo autor
- **WebView2** — já vem no Windows 11; no Windows 10 o instalador baixa
- **Disco:** cerca de 9 GB para os modelos, motores e bibliotecas padrão, mais o que você adicionar (o Drama 3 tem 23 GB)

Numa máquina NVIDIA, a única coisa instalada à mão é um **[driver NVIDIA](https://www.nvidia.com/Download/index.aspx)** recente.

## Início rápido

1. **Baixe** da [versão mais recente](https://github.com/timoncool/speech-studio/releases/latest): para Windows a portátil `Speech-Studio-<versão>-portable-windows-x64.zip` (descompacte onde quiser) ou o instalador `Speech.Studio_<versão>_x64-setup.exe`; para macOS `Speech-Studio-<versão>-macos-arm64.dmg`; para Linux `Speech-Studio-<versão>-linux-x86_64-experimental.AppImage` ou `Speech-Studio-<versão>-linux-amd64-experimental.deb`.
2. **Execute** `Speech Studio.exe` (Windows), o Speech Studio em Aplicativos (macOS) ou o AppImage (Linux).
3. No painel **Primeira execução** clique em **Baixar os marcados** — o aplicativo baixa uma vez os modelos, motores e bibliotecas.
4. **Cole um texto** e clique em **Criar**, ou mude para **Listening** e solte uma gravação.

> No Windows tudo é baixado e fica **dentro da pasta do aplicativo**: modelos, caches, vozes e projetos não vão para nenhum outro lugar. No Linux fica em `~/.local/share/speech-studio`, no macOS em `~/Library/Application Support/Speech Studio`.

O que mudou e quando está em [CHANGELOG.md](CHANGELOG.md), e o botão de brilhos no topo do aplicativo mostra isso. Regras para colaboradores e agentes de código: [AGENTS.md](AGENTS.md).

## Modelos e mecanismos

- **Voz a partir de uma amostra** — VoxCPM2 gera áudio a 48 kHz. Experimente IndexTTS2 para chinês e inglês e Mat-TTS v3 para russo com marcação de sílabas tônicas.
- **Transcrição e ditado** — TinyASR usa audio.cpp. Escolha um dos 12 pacotes que inclua seu idioma. Para português, use EN-ES-IT-PT.
- **Conversa por voz** — Haru 4B Q8 responde em fluxo contínuo no modo experimental. SAVA detecta o fim de cada fala.
- **Treinamento** — Treinar uma LoRA do VoxCPM2 exige pesos Q8 específicos e voxr no Windows x64 com CUDA 13 e uma GPU SM 89.

O Speech Studio baixa os componentes necessários para as funções e os dispositivos escolhidos. Modelos, mecanismos e dependências são distintos: instalar um modelo nem sempre instala o ambiente ou codec compartilhado. Consulte o [catálogo de modelos e mecanismos](MODELS.pt.md#models-pt) para ver fontes, arquivos, versões compatíveis e condições de uso.

## Solução de problemas

**O instalador para no WebView2.** Instale o WebView2 com o instalador [Evergreen Standalone x64](https://go.microsoft.com/fwlink/p/?LinkId=2124701) da Microsoft e rode de novo o instalador do Speech Studio.

**Os downloads travam ou falham.** Arquivos grandes continuam de onde pararam: clique de novo. Se o Hugging Face ou o GitHub estiverem bloqueados, configure um proxy em Configurações → **Rede**, ou coloque os arquivos da tabela no lugar e clique em **Importar da pasta**.

**Um motor de voz fala de placa ou driver antigos.** Os builds CUDA 13 precisam de uma placa a partir da Turing (GTX 16, RTX 20 e mais novas) e do driver 580 ou mais novo; GTX 900, GTX 10, Volta e drivers 525–579 recebem sozinhos os builds CUDA 12. O Drama 3 só tem build CUDA 13: numa placa ou num driver mais antigos, atualize o driver ou use outro motor ou as vozes na nuvem.

**O reconhecimento não encontra fala.** A gravação está abaixo do limiar de fala: reduza-o em **Reconhecimento → Corte nas pausas**.

**Configurações → Diagnóstico** junta um pacote para relatar erros sem chaves: anexe-o a uma [issue](https://github.com/timoncool/speech-studio/issues).

## Como funciona

O Speech Studio usa um aplicativo **Tauri 2 (Rust)**, `speech-server` (axum) local em `127.0.0.1:8797` e interface React 19, Vite e Tailwind. Os crates do Dub fazem parte do aplicativo. O reconhecimento offline, incluindo TinyASR, usa o servidor [timoncool/audio.cpp](https://github.com/timoncool/audio.cpp). Qwen3-TTS Base usa audio.cpp; CustomVoice e VoiceDesign usam [qwentts.cpp](https://github.com/timoncool/qwentts.cpp), e Drama 3 usa [drama-rs](https://github.com/timoncool/drama-rs). DPDFNet, RUAccent e WeSpeaker usam ONNX Runtime. BSRoformer.cpp e llama.cpp são servidores auxiliares; FFmpeg processa o áudio. Não é necessário um processo Python em execução.


### Compilar a partir do código

```bash
git clone https://github.com/timoncool/speech-studio.git
cd speech-studio

cd frontend && npm install && npm run build && cd ..   # 1) SPA
cargo build --release -p speech-server                  # 2) servidor nativo (axum)
cd desktop && npm install && npx tauri build            # 3) shell desktop (Tauri)
```

Precisa de Node 20+, Rust (toolchain MSVC) e WebView2. Os motores não precisam ser recompilados — o aplicativo baixa binários prontos. Os pacotes da versão saem de `scripts/build-release.ps1` (Windows), `scripts/build-linux-docker.sh` (Linux, num contêiner Ubuntu 22.04) e `scripts/build-release-macos.sh` (macOS, num Mac com Apple silicon).

### Linux (experimental)

O .deb e o AppImage para Linux x86-64 são **experimentais**: o mesmo código com os builds Linux dos mesmos motores, não testados pelo autor num desktop Linux real. Correções são muito bem-vindas como pull requests. O driver NVIDIA (580 ou mais novo para os builds CUDA 13, 525 ou mais novo para os CUDA 12), `libgomp1` e `libssl3` vêm do sistema; modelos e motores vão para `~/.local/share/speech-studio`.

### macOS (experimental)

O .dmg para macOS 13 ou mais novo em Apple silicon também é **experimental**: os builds macOS dos mesmos motores sobre Metal, não testados pelo autor num Mac real. O Drama 3 não é oferecido lá: ele roda só em placas NVIDIA. O aplicativo é assinado ad hoc e não notarizado, então o macOS barra a primeira execução: abra-o uma vez em Ajustes do Sistema → Privacidade e Segurança → **Abrir Mesmo Assim**. Modelos e motores vão para `~/Library/Application Support/Speech Studio`.

## Estatísticas anônimas e novidades

O aplicativo pede novidades ao servidor do autor ao iniciar e depois a cada hora; o pedido não leva nenhum identificador. A tela da primeira execução tem uma caixa **Enviar estatísticas de uso anônimas**, marcada por padrão; o mesmo interruptor fica em Configurações, ao lado de **O que é enviado**. Enquanto marcada, o aplicativo envia o relatório do dia: um id de instalação aleatório criado neste computador, a versão, o SO, o idioma da janela, a placa de vídeo como fabricante, uma faixa de memória de vídeo e se o CUDA funciona, quantas tarefas terminaram, falharam ou foram canceladas, os modelos de cada etapa, os segundos de fala que os motores locais geraram e os segundos que trabalharam para isso, e por que uma tarefa falhou, em uma linha sem caminhos, nomes nem texto entre aspas (num download que falhou, o componente e o site de onde vinha). Nunca: textos, gravações, vozes, nomes de arquivo ou nada pessoal. `DO_NOT_TRACK=1` ou `STUDIO_TELEMETRY=0` desligam as estatísticas por completo.

## Mais aplicativos de IA portáteis

| Projeto | O que é |
|--------|----------|
| [Dub Studio](https://github.com/timoncool/dub-studio) | Dublagem de vídeo com IA: vozes clonadas, legendas traduzidas e texto na tela |
| [ACE-Step Studio](https://github.com/timoncool/ACE-Step-Studio) | Estúdio de música com IA — músicas, vocais, covers e clipes |
| [YuE2 Studio](https://github.com/timoncool/YuE2-Studio) | Gerador de músicas com partitura editável |
| [MiniMax Music3 Studio](https://github.com/timoncool/MiniMax-Music3-Studio) | Estúdio de música nativo local/nuvem com MiniMax Music 3 |
| [VideoSOS](https://github.com/timoncool/videosos) | Estúdio de vídeo com IA |

## Contribuições e forks

Colaboradores são muito bem-vindos: correções dos builds **macOS e Linux**, **placas AMD e Intel** no Vulkan e mais idiomas da interface (`frontend/src/locales/`, `crates/speech-i18n/locales/`) — faça um fork e envie um pull request.

## Autores

- **Nerual Dreming** — [Telegram](https://t.me/nerual_dreming) | [X](https://x.com/nerualdreming) | [neuro-cartel.com](https://neuro-cartel.com) | fundador do [ArtGeneration.me](https://artgeneration.me)
- **Neuro-Soft** — [Telegram](https://t.me/neuroport) | aplicativos de IA portáteis

## Créditos

- **[Boson AI](https://huggingface.co/bosonai)** — Higgs Audio v3, e **[drbaph / Higgs-Audio-v3-Studio](https://huggingface.co/drbaph/Higgs-Audio-v3-Studio)** — suas quantizações GGUF.
- **[Fish Audio](https://fish.audio)** — Drama 3; **[apiplant/drama-q4](https://huggingface.co/apiplant/drama-q4)** — seus pesos Q4; **[drama-rs](https://github.com/timoncool/drama-rs)** — o motor Rust/CUDA.
- **[Equipe Qwen](https://huggingface.co/Qwen)** — Qwen3-TTS; **[ServeurpersoCom / qwentts.cpp](https://github.com/ServeurpersoCom/qwentts.cpp)** e **[Serveurperso/Qwen3-TTS-GGUF](https://huggingface.co/Serveurperso/Qwen3-TTS-GGUF)** — o motor C++ e as quantizações GGUF; **[siriusfreak](https://huggingface.co/siriusfreak/qwen3-tts-12hz-1.7b-ru-stress-cf)** — a LoRA de acento russo.
- **[Edge0](https://huggingface.co/Edge0/Audio8-TTS-Realistic-Air)** — Audio8 TTS Realistic-Air; **[Hansda/Audio8-TTS-Realistic-Air-GGUF](https://huggingface.co/Hansda/Audio8-TTS-Realistic-Air-GGUF)** — suas quantizações GGUF.
- **[Supertone](https://huggingface.co/Supertone)** — Supertonic 3; **[askurios8/supertonic-3-int8](https://huggingface.co/askurios8/supertonic-3-int8)** — sua exportação int8.
- **[RUAccent](https://huggingface.co/ruaccent)** — acentos, «ё» e homógrafos.
- **[NVIDIA](https://huggingface.co/nvidia)** — Parakeet-TDT, Nemotron 3.5 ASR e Nemotron 3 Diarization; o ONNX da diarização vem do [altunenes/parakeet-rs](https://github.com/altunenes/parakeet-rs).
- **[handy-computer / transcribe.cpp](https://github.com/handy-computer/transcribe.cpp)** — Versões anteriores (GGUF: Parakeet-TDT, Parakeet Ultra, Nemotron 3.5, Silero VAD, VoxLingua107).
- **[Silero](https://github.com/snakers4/silero-vad)** — Silero VAD v6; **[Ceva-IP / DPDFNet](https://huggingface.co/Ceva-IP/DPDFNet)** — supressão de ruído.
- **[nyra health / CrisperWhisper 2.0 turbo](https://huggingface.co/nyralabs/CrisperWhisper2.0_turbo)** — reconhecimento Whisper com o tempo das palavras; **[0xShug0 / audio.cpp](https://github.com/0xShug0/audio.cpp)** — o motor em que rodam o Higgs Audio v3, o Audio8 TTS, o Supertonic 3, o Parakeet-TDT v3, o Nemotron 3.5, o CrisperWhisper e o Nemotron 3 Diarization.
- **[chenmozhijin / BSRoformer.cpp](https://github.com/chenmozhijin/BSRoformer.cpp)** e **[GaboxR67](https://huggingface.co/GaboxR67)** — separação de voz.
- **[WeSpeaker](https://huggingface.co/Wespeaker/wespeaker-voxceleb-resnet34-LM)** — semelhança de voz; **[Google Gemma](https://huggingface.co/google)** e **[llama.cpp](https://github.com/ggml-org/llama.cpp)** — o diretor.
- **[ONNX Runtime](https://github.com/microsoft/onnxruntime)**, **[FFmpeg](https://ffmpeg.org)**, **[Tauri](https://tauri.app)**, **[ort](https://github.com/pykeio/ort)** e as bibliotecas NVIDIA CUDA.

## Apoie o autor

Eu faço software livre e pesquiso IA — quase tudo o que crio é gratuito. As doações me deixam criar e pesquisar mais.

<!-- donate:start -->
<p>
<a href="https://app.lava.top/products/b2b5622d-76aa-4f3f-a551-863974877dc5/46fa7e6f-7a34-4c7c-b171-fab47d03eae0?currency=USD"><img src=".github/donate/pt-lava-button-cffa4f84.svg" alt="De qualquer país, inclusive da China. Doação única · Apoio mensal. Visa · Mastercard · Apple Pay · PayPal · JCB · Diners Club · Discover · PIX · SEPA · iDEAL / Wero · Bancontact · MB WAY · Mir · SBP" width="450"></a>&nbsp;&nbsp;<a href="https://boosty.to/neuro_art"><img src=".github/donate/pt-boosty-button-e75673bb.svg" alt="Da Rússia, Belarus ou CEI. Assinatura mensal. Visa / Mastercard de qualquer país (USD, EUR) · cartões russos (Mir) · SBP · SberPay" width="370"></a>
</p>
<p>
<a href="DONATE.pt.md"><b>Todas as formas de apoiar, com instruções</b></a> · <a href="https://timoncool.github.io/speech-studio/donate.html">no site</a>
</p>
<!-- donate:end -->

## Histórico de estrelas

<a href="https://github.com/timoncool/speech-studio/stargazers">
 <picture>
   <source media="(prefers-color-scheme: dark)" srcset="docs/stars-dark.svg" />
   <source media="(prefers-color-scheme: light)" srcset="docs/stars-light.svg" />
   <img alt="Star History Chart" src="docs/stars-light.svg" />
 </picture>
</a>

## Licença

O código do aplicativo é [MIT](LICENSE). Modelos e outros componentes têm suas próprias [licenças e condições](MODELS.pt.md#models-pt).

<sub>texto para fala · clonagem de voz · TTS em russo · acentos · criador de audiolivros · podcast · reconhecimento de fala · transcrição · diarização · offline · local · código aberto · Windows · macOS · Linux</sub>
