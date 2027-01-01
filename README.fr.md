<div align="center">

<img src="frontend/public/favicon.svg" width="72" alt="Logo de Speech Studio"/>

# Speech Studio

**Studio vocal IA gratuit et hors ligne pour Windows, macOS (Apple silicon) et Linux — fait parler n’importe quel texte avec des voix clonées ou intégrées et transforme les enregistrements en texte avec leurs locuteurs. Le russe comme il faut : nombres au bon cas, accents toniques, « ё » et homographes. 100 % local, zéro Python : une seule application native (Rust + C++ sur CUDA, Vulkan ou Metal). Téléchargez les composants selon vos besoins.**

[![License](https://img.shields.io/github/license/timoncool/speech-studio?style=flat-square)](LICENSE)
[![Stars](https://img.shields.io/github/stars/timoncool/speech-studio?style=flat-square)](https://github.com/timoncool/speech-studio/stargazers)
[![Latest release](https://img.shields.io/github/v/release/timoncool/speech-studio?include_prereleases&style=flat-square)](https://github.com/timoncool/speech-studio/releases)
[![Downloads](https://img.shields.io/github/downloads/timoncool/speech-studio/total?style=flat-square)](https://github.com/timoncool/speech-studio/releases)
[![Last commit](https://img.shields.io/github/last-commit/timoncool/speech-studio?style=flat-square)](https://github.com/timoncool/speech-studio/commits)

[English](README.md) · [Русский](README.ru.md) · [中文](README.zh.md) · [Español](README.es.md) · [Português](README.pt.md) · **Français** · [Türkçe](README.tr.md)

![Speech Studio — un dialogue avec une voix par personnage](docs/screenshots/fr-01-speech.webp)

</div>

## Ce que c’est

**Speech Studio** a trois modes. **Speech** fait parler un texte : une phrase, un dialogue avec une voix par personnage, un podcast que le réalisateur écrit pour vous ou un livre entier depuis EPUB, FB2, PDF ou DOCX. **Listening** transforme un enregistrement, une vidéo ou un lien en texte avec qui a dit quoi et quand, le monte par ses mots, vérifie un doublage contre le texte qu’il devait dire et crée des voix de bibliothèque à partir de ses locuteurs. **Live** est une conversation à voix haute avec un agent IA connecté par MCP : il dit chaque phrase dès qu’il l’écrit et vous entend au micro.

Tout tourne **sur votre machine** : ni cloud ni abonnement ; vos textes, enregistrements et empreintes vocales ne quittent pas l’ordinateur. Pour une voix que votre carte ne peut pas faire tourner, les voix cloud d’**OpenRouter**, **Google Gemini**, **fal.ai** et **Runware** sont là aussi, chacune avec sa clé et une confirmation avant le premier appel ; elles sont désactivées par défaut.

C’est une **application entièrement native** : ni Python embarqué, ni torch, ni wheels CUDA. Tout le studio est **Rust + moteurs natifs C++ (GGUF/ONNX) sur CUDA, Vulkan ou Metal**. Les modèles, les moteurs, les bibliothèques CUDA et VC++ et ffmpeg sont **téléchargés par l’application elle-même** au premier lancement, et un modèle qu’un autre studio de l’auteur possède déjà est repris au lieu d’être retéléchargé. **L’application est conçue et testée pour les cartes NVIDIA** ; pour le reste, voir *Ce qui tourne où*.

## Pour les agents IA

Tant que Speech Studio est ouvert, il sert MCP sur `http://127.0.0.1:8797/mcp` : un agent comme Claude Code, Claude Desktop, Cursor ou Codex fait tout ce que fait la fenêtre, avec le même code — fait parler un texte dans un fichier en un seul appel, crée et modifie des projets bloc par bloc, attribue des voix aux personnages, conçoit une voix d’après une description, transcrit et vérifie des enregistrements, exporte des livres audio avec chapitres et sous-titres. Dans Paramètres, **Agent IA (MCP)** indique si un agent est connecté et quoi coller dans le client. La seule chose qu’un agent ne peut pas faire, c’est allumer le micro : Live, un enregistrement et le test du micro ne démarrent que sur votre propre clic ou touche.

1. Installez le studio depuis la [dernière version](https://github.com/timoncool/speech-studio/releases/latest) et lancez-le.
2. Connectez-vous à son serveur MCP :
   ```bash
   claude mcp add --transport http speech-studio http://127.0.0.1:8797/mcp
   ```
   Autres clients : `{ "mcpServers": { "speech-studio": { "type": "streamable-http", "url": "http://127.0.0.1:8797/mcp" } } }`
3. Lisez la compétence servie par le serveur (ressource `studio://skill`), le même texte que [docs/mcp-skill.md](docs/mcp-skill.md), et commencez par l’outil `studio_status`.

Sur le même port, le studio parle l’API audio d’OpenAI — `POST /v1/audio/speech`, `POST /v1/audio/transcriptions`, `GET /v1/models` —, donc les outils écrits pour OpenAI parlent et transcrivent à travers lui, avec le nom d’une voix de la bibliothèque comme `voice`. [llms.txt](llms.txt) dit la même chose pour les outils qui le cherchent. Seuls les programmes de cet ordinateur peuvent se connecter.

## Ce que vous pouvez en faire

- **Un livre audio** — déposez un EPUB ou un FB2 : chapitres, personnages avec leurs voix, un M4B avec chapitres et couverture, volume ACX vérifié.
- **Un podcast ou un dialogue** — le réalisateur écrit un podcast sur un sujet pour deux ou trois voix, ou collez des lignes comme « Anne : … » ; la frise montre chaque chevauchement.
- **Une voix off pour une vidéo** — faites dire un script ou des sous-titres dans leurs temps, posez musique et sons dessous dans l’éditeur de pistes, exportez au volume de la vidéo.
- **La transcription d’une interview ou d’un cours** — qui a dit quoi et quand, le temps de chaque mot, des sous-titres selon les règles des diffuseurs, l’enregistrement monté par son texte.
- **La vérification d’un doublage** — posez le script sur l’enregistrement et voyez chaque mot mal dit ou sauté.
- **Votre propre bibliothèque de voix** — enregistrez ou importez des voix, nettoyez-les, créez des voix à partir des locuteurs d’un enregistrement.
- **Une voix pour votre agent IA** — parlez avec Claude Code ou tout agent MCP dans Live, ou laissez-le doubler et transcrire des fichiers par MCP ou par l’API compatible OpenAI.

Des exemples de tous les moteurs et voix, avec l’accentuation russe avant et après, sont sur la [page du projet](https://timoncool.github.io/speech-studio/fr.html).

## Trois modes

| Mode | Ce qu’il fait |
|------|--------------|
| 🔊 **Speech** | Texte, dialogue, podcast ou livre → blocs doublés avec prises, vérifiés à l’oreille, exportés en WAV, FLAC, MP3, OGG, M4A ou M4B avec chapitres, sous-titres et texte synchronisé |
| 👂 **Listening** | Audio, vidéo ou lien → une transcription avec locuteurs et temps par mot, un lecteur karaoké, le montage par le texte, l’export SRT, VTT, ASS, TXT ou JSON et la vérification contre un texte de référence |
| 🎙️ **Live** | Une conversation vocale avec un agent IA : l’agent connecté par MCP dit chaque phrase dès qu’il l’écrit, vous répondez au micro et êtes reconnu phrase par phrase, une phrase dite par-dessus l’arrête ; vous seul allumez le micro, pause avec M ou Ctrl+Maj+Espace, un widget au-dessus de toutes les fenêtres |

## Fonctionnalités

**Voix et moteurs**

- **Six moteurs locaux** — [Higgs Audio v3](https://huggingface.co/bosonai) (clonage, émotions et sons), **Fish Audio Drama 3** (la voix ouverte la plus forte ; entière sur une carte de 24 Go, dès 6 Go avec ses experts en mémoire vive), **Audio8 TTS** (parole naturelle en 23 langues, clonage ou la voix propre du modèle), **Supertonic 3** (rapide, dix voix intégrées), **Qwen3-TTS 1.7B** (neuf voix intégrées, clonage, une consigne par bloc) et **Qwen3-TTS avec l’accent tonique russe**, la LoRA de siriusfreak appliquée à la volée.
- **Moteur par personnage et par bloc** au-dessus de celui du projet ; un moteur qui ne peut pas parler avec la voix choisie dit quelle voix intégrée il prendra.
- **Bibliothèque de voix** — un pack de voix en un clic, 743 voix russes du catalogue cloud, enregistrement au micro, import de fichiers et de ZIP, photo, genre, âge, langue, tags et consentement ; la transcription de la référence est reconnue une fois et gardée.
- **Nettoyage d’une référence** — Mel-Band Roformer sépare la voix de la musique, **DPDFNet** retire le bruit avec un réglage d’intensité pour que la voix reste vivante ; l’original est conservé.
- **Le meilleur extrait d’une référence** — des fenêtres aux pauses entre les mots reconnus, chacune avec sa durée, son rapport signal/bruit, l’écrêtage et la plus longue pause.
- **Voix sur description** — Qwen3-TTS VoiceDesign crée une voix d’après « une vieille dame à la voix douce, un peu rauque… » : écoutez plusieurs candidats et gardez-en un dans la bibliothèque.

- **Voix dans le cloud** — OpenRouter, Google Gemini (requêtes en parallèle ou Batch à moitié prix), fal.ai et Runware, chacune avec sa clé et une confirmation avant le premier appel.

**Un texte qui sonne juste**

- **Normaliseur du russe** — nombres au bon cas et au bon genre, dates, heures, montants, unités, chiffres romains, marques latines et sigles.
- **Accents toniques, « ё » et homographes** par RUAccent — le grand modèle d’homographes (big_poetry en int8, les mêmes choix que le fp32) décide selon la phrase ; les cas douteux sont surlignés pour vous et vos `+` restent.
- **Dictionnaire de prononciation** — remplacement, regex et phonèmes, à l’échelle du projet, d’une langue, d’une voix ou d’un moteur, import des `.rex`/`.dic`/`.bxd` de Balabolka et écoute d’une règle directement depuis le dictionnaire.
- **Balisage compatible SpeechKit** — accent `+`, pauses `sil<[300]>` et `[pause 500ms]`, débit `[rate:1.2]`, `**emphase**` ; ce qu’un moteur ignore est signalé, jamais perdu en silence.

- **Encore plus de texte bien lu** — un sous-ensemble de SSML, des indications de prosodie en couleur mot par mot, téléphones, adresses e-mail et codes, un passage dans une autre langue avec la même voix et une vérification du script avant le doublage.

**Projets**

- **Le texte comme timeline** — blocs avec locuteurs, prises (jusqu’à cinq), suivi des blocs périmés, annuler et rétablir, glisser pour réordonner, rechercher et remplacer en regex, notes et marqueurs.
- **Contrôle qualité** — chaque prise est reconnue en retour et comparée mot à mot, plus des contrôles d’écrêtage, de silence, de coupure, de clic final, de phrase répétée, de longue traîne, de musique ou de bruit à la place de la voix et de ressemblance avec la voix de référence ; plusieurs prises avec la meilleure choisie.
- **Dialogues et podcasts** — les lignes `Anna:` et `[Anna]` deviennent des personnages, le réalisateur écrit un podcast sur un thème pour N locuteurs, poursuit un script dans un projet ouvert ou réécrit les répliques sélectionnées, les pauses négatives créent des interruptions et la **chronologie** montre chaque chevauchement avec couper, enchaîner ou garder.
- **Livres audio** — EPUB, FB2, PDF, DOCX, HTML, Markdown et TXT avec aperçu des chapitres, distribution par le réalisateur, M4B avec chapitres et couverture, découpage des longs livres et contrôle de volume ACX.
- **Sous-titres comme projet** — les répliques SRT, VTT et ASS sont doublées dans leur créneau : le débit est relevé d’avance, une prise trop longue est refaite, puis viennent l’accélération et l’emprunt du silence qui précède.
- **Vérification avant l’export** — les blocs sans audio, périmés, en échec, au fichier modifié ou plus longs que leur réplique sont listés avant l’export ; seule la durée peut être autorisée.
- **Volume** — préréglages vidéo (−14 LUFS), podcast (−16 LUFS) et ACX avec limiteur true-peak, room tone et respirations entre les blocs.
- **Fichier de projet** — `.speechproj` avec texte, voix et audio emporte un projet sur un autre ordinateur.

- **Montage** — un éditeur de pistes sous le texte : déplacer, rogner, fondus et volume de chaque clip, pistes de musique et de sons depuis des fichiers ou des dossiers, ou une chanson faite sur place dans YuE2, MiniMax Music3 ou ACE-Step Studio.
- **Un export pour chaque usage** — un fichier par chapitre, une piste par personnage dans un ZIP, un tableau CSV des répliques, des effets de voix (radio, téléphone, haut-parleur), un volume égal des morceaux, fréquence et profondeur de bits, des modèles de noms de fichiers, un manifeste SHA-256 et une note sur la façon dont c’est fait.
- **Comparer et valider** — A/B des prises, une comparaison à l’aveugle des moteurs sur le même texte, des blocs validés qu’un nouveau doublage ne touche pas, un feu de qualité et un rapport de projet.
- **Livres et pièces** — le discours direct à part de celui du narrateur, une distribution des personnages avec des voix choisies pour eux, les notes de bas de page nettoyées, les noms du livre dans le dictionnaire, un projet mis à jour depuis un livre corrigé sans perdre ce qui est doublé et un lecteur HTML du livre.

**Listening**

- La reconnaissance vocale utilise le serveur audio.cpp partagé ; sa disponibilité dépend de la version installée.
- **Un indice pour CrisperWhisper** — le sujet et l’orthographe des termes, plus vos corrections.
- **Lot** — déposez plusieurs fichiers d’un coup ; chacun devient un enregistrement dans la file de reconnaissance.
- **Un texte connu posé sur l’enregistrement** — le texte de référence prend le temps de chaque mot entendu, phrase après phrase.
- **Des voix à partir des locuteurs** — une voix de bibliothèque faite des mots les plus nets de chaque locuteur.

- **Pendant que vous parlez** — reconnaissance au micro phrase par phrase, un dossier surveillé reconnu en arrière-plan, une reconnaissance rapide sans l’éditeur.
- **Le bon modèle tout seul** — avec la langue sur Auto, VoxLingua107 la trouve et l’enregistrement va à un module qui la connaît ; le modèle choisi se télécharge à sa première utilisation.
- **Sous-titres selon les règles des diffuseurs** (Netflix, BBC et d’autres), qui parle combien, nombres en chiffres à l’export.

**Live**

- **Une conversation à voix haute** — l’agent connecté par MCP dit chaque phrase dès qu’il l’écrit ; vous répondez au micro et êtes reconnu phrase par phrase ; une phrase d’au moins deux mots dite par-dessus l’agent l’arrête, alors qu’une toux, un rire ou un « mm-hmm » non ; une ligne tapée lui parvient comme si vous l’aviez dite.
- **Des changements à la volée** — la voix de l’agent, le module de reconnaissance, la langue et le micro se changent en pleine conversation, par vous ou par l’agent à votre demande : le module de reconnaissance change sur place, un nouveau micro ou une nouvelle langue redémarrent le micro et, pendant que le moteur de la nouvelle voix se charge, la fenêtre affiche « Chargement de la voix… ».
- **Un rythme naturel** — une phrase de l’agent est dite en entier jusqu’à 300 caractères, une pause que le moteur laisse dans une phrase dure au plus 0,6 s et chaque phrase n’est entendue qu’une fois.
- **Vous seul allumez le micro** — Live, un enregistrement dans Listening, un enregistrement de voix et le test du micro ne démarrent que sur votre propre clic ou touche ; un agent n’a aucun outil qui allume le micro, et la fenêtre refuse ses clics sur ces boutons. La barre du haut affiche « Micro allumé », pour quoi et depuis combien de temps, avec une croix qui l’éteint ; sans aucune fenêtre du studio ouverte pendant cinq secondes, le micro s’éteint tout seul.
- **Micro et son** — pause avec M ou Ctrl+Maj+Espace depuis n’importe quelle fenêtre (l’agent se tait et ne vous entend pas ; maintenir pour parler), la croix termine la conversation et ce que dit l’agent, vumètres, vous réécouter, test du haut-parleur et volume de l’agent.
- **Rôles : un entraîneur pour toute conversation** — choisissez qui joue l'agent : un recruteur, un investisseur, un client qui veut une remise, un sceptique, un responsable, un collègue difficile, le public, un partenaire linguistique, un adversaire de débat. Un rôle est une idée toute prête, pas un cadre : l'agent peut le modifier, et vous inventez les vôtres ensemble en parlant — une conversation difficile, un exercice de diction ou de langue, une improvisation, une scène de théâtre — puis les gardez en fichier dans le dossier `roles`. Après la conversation, le bilan de l'agent donne votre débit, vos pauses, vos mots parasites et votre délai de réponse, trois de vos phrases, trois choses à changer et un objectif, comparés à votre dernière fois dans le même rôle.
- **Cinq vues et un widget** — aura, onde, barres, radial et matrice, et un petit widget au-dessus de toutes les fenêtres ; Ctrl+3 ouvre Live.
- **Mesuré** — votre phrase devient du texte 0,64–0,74 s après que vous vous êtes tu (Parakeet sur une RTX 4090), et le premier son de la réponse arrive entre 15 ms et 1 s après que l’agent l’a écrite, selon le moteur.

**Partout**

- **API compatible OpenAI**, **MCP** avec pilotage de la fenêtre pour les agents et un panneau d’assistant sur un modèle OpenRouter avec les mêmes outils.
- **Diagnostic** — carte graphique, pilote, CUDA, bibliothèques, journaux et un paquet pour rapport de bug sans clés.
- **Toute l’application en six langues**, thème clair et sombre, mise à jour automatique, entièrement portable.
- **Le premier lancement ne demande que ce que vous voulez** — voix, reconnaissance et extras ; les moteurs, les bibliothèques et la version pour votre carte viennent avec, une ligne chacun avec sa taille.
- **Palette de commandes** (Ctrl+K), vos propres raccourcis, un mode simple et une aide « ? » sur chaque élément.

## Captures d’écran

L’écran d’accueil — un texte, un livre, des sous-titres ou un script de podcast deviennent un projet :

![Écran d’accueil de Speech Studio](docs/screenshots/fr-08-home.webp)

Listening — transcription avec locuteurs et temps par mot, lecteur karaoké, montage par le texte et export :

![Listening dans Speech Studio](docs/screenshots/fr-06-listening.webp)

Live — une conversation vocale avec un agent IA : ce que vous avez dit et ce qu’il répond, cinq vues, pause et fin de la conversation :

![Live dans Speech Studio](docs/screenshots/fr-11-live.webp)

## Configuration requise

- **OS :** Windows 10 / 11 (x64) ; macOS 13 ou plus récent sur Apple silicon et Linux x86-64 en versions expérimentales
- **GPU :** NVIDIA avec 8 Go de VRAM ou plus. Les cartes à partir de Turing (GTX 16, RTX 20 et plus récentes) avec le pilote 580 ou plus récent prennent les builds CUDA 13 ; GTX 900, GTX 10, Volta et les pilotes 525–579 prennent les builds CUDA 12 de Higgs, Audio8, Supertonic, Parakeet, Nemotron, CrisperWhisper, la diarisation, Qwen3-TTS, la séparation et le réalisateur, et Parakeet Ultra passe par Vulkan. Drama 3 demande CUDA 13 : il tient entier dans 24 Go ; dès 6 Go ses experts (18 Go) restent en mémoire vive, qui doit alors faire 32 Go, et la VRAM qu’il prend se règle dans les Réglages (Auto ou de 5 à 24 Go). Une carte AMD ou Intel prend les builds Vulkan, un ordinateur sans carte ceux du CPU, un Mac Metal (sans Drama 3) ; ces configurations ne sont pas testées par l’auteur
- **WebView2** — préinstallé sur Windows 11 ; sur Windows 10, l’installateur le récupère
- **Disque :** environ 9 Go pour les modèles, moteurs et bibliothèques par défaut, plus ce que vous ajoutez (Drama 3 fait 23 Go)

Sur une machine NVIDIA, la seule chose à installer à la main est un **[pilote NVIDIA](https://www.nvidia.com/Download/index.aspx)** récent.

## Démarrage rapide

1. **Téléchargez** depuis la [dernière version](https://github.com/timoncool/speech-studio/releases/latest) : pour Windows la version portable `Speech-Studio-<version>-portable-windows-x64.zip` (à décompresser où vous voulez) ou l’installeur `Speech.Studio_<version>_x64-setup.exe` ; pour macOS `Speech-Studio-<version>-macos-arm64.dmg` ; pour Linux `Speech-Studio-<version>-linux-x86_64-experimental.AppImage` ou `Speech-Studio-<version>-linux-amd64-experimental.deb`.
2. **Lancez** `Speech Studio.exe` (Windows), Speech Studio depuis Applications (macOS) ou l’AppImage (Linux).
3. Dans le panneau **Premier lancement**, cliquez sur **Télécharger la sélection** — l’application récupère une fois les modèles, moteurs et bibliothèques.
4. **Collez un texte** et cliquez sur **Créer**, ou passez à **Listening** et déposez un enregistrement.

> Sous Windows, tout se télécharge et reste **dans le dossier de l’application** : modèles, caches, voix et projets ne vont nulle part ailleurs. Sous Linux, tout est dans `~/.local/share/speech-studio`, sous macOS dans `~/Library/Application Support/Speech Studio`.

Ce qui a changé et quand se trouve dans [CHANGELOG.md](CHANGELOG.md), et le bouton à étincelles en haut de l’application l’affiche. Règles pour les contributeurs et les agents de code : [AGENTS.md](AGENTS.md).

## Modèles et moteurs

- **Voix à partir d’un extrait** — VoxCPM2 produit un son à 48 kHz. Essayez IndexTTS2 pour le chinois et l’anglais, Mat-TTS v3 pour le russe avec accents toniques.
- **Transcription et dictée** — TinyASR utilise audio.cpp. Choisissez parmi les 12 packs celui qui couvre votre langue. Pour le français, prenez FR-DE.
- **Conversation vocale** — Haru 4B Q8 répond en continu en mode expérimental. SAVA détecte la fin de chaque prise de parole.
- **Entraînement** — L’entraînement d’une LoRA VoxCPM2 nécessite des poids Q8 dédiés et voxr sous Windows x64 avec CUDA 13 et un GPU SM 89.

Speech Studio télécharge les composants nécessaires aux fonctions et aux appareils choisis. Modèles, moteurs et dépendances sont distincts : installer un modèle n’installe pas toujours le moteur d’exécution ou le codec partagé. Consultez le [catalogue des modèles et moteurs](MODELS.fr.md#models-fr) pour les sources, fichiers, versions compatibles et conditions d’utilisation.

## Dépannage

**L’installateur s’arrête sur WebView2.** Installez WebView2 avec l’installateur [Evergreen Standalone x64](https://go.microsoft.com/fwlink/p/?LinkId=2124701) de Microsoft, puis relancez l’installateur de Speech Studio.

**Les téléchargements bloquent ou échouent.** Les gros fichiers reprennent là où ils s’étaient arrêtés : cliquez de nouveau. Si Hugging Face ou GitHub sont bloqués chez vous, réglez un proxy dans Paramètres → **Réseau**, ou placez les fichiers du tableau et cliquez sur **Importer d’un dossier**.

**Un moteur de voix parle d’une carte ou d’un pilote trop anciens.** Les builds CUDA 13 demandent une carte à partir de Turing (GTX 16, RTX 20 et plus récentes) et le pilote 580 ou plus récent ; GTX 900, GTX 10, Volta et les pilotes 525–579 reçoivent d’eux-mêmes les builds CUDA 12. Drama 3 n’a qu’un build CUDA 13 : sur une carte ou un pilote plus anciens, mettez à jour le pilote ou prenez un autre moteur ou les voix cloud.

**La reconnaissance ne trouve pas de parole.** L’enregistrement est sous le seuil de parole : baissez-le dans **Reconnaissance → Découpe aux pauses**.

**Paramètres → Diagnostic** rassemble un paquet pour rapport de bug sans clés : joignez-le à une [issue](https://github.com/timoncool/speech-studio/issues).

## Comment ça marche

Speech Studio utilise une application **Tauri 2 (Rust)**, `speech-server` (axum) local sur `127.0.0.1:8797` et une interface React 19, Vite et Tailwind. Les crates Dub font partie de l’application. La reconnaissance hors ligne, y compris TinyASR, utilise le serveur [timoncool/audio.cpp](https://github.com/timoncool/audio.cpp). Qwen3-TTS Base utilise audio.cpp ; CustomVoice et VoiceDesign utilisent [qwentts.cpp](https://github.com/timoncool/qwentts.cpp), et Drama 3 utilise [drama-rs](https://github.com/timoncool/drama-rs). DPDFNet, RUAccent et WeSpeaker utilisent ONNX Runtime. BSRoformer.cpp et llama.cpp sont des serveurs auxiliaires ; FFmpeg traite le son. Aucun processus Python n’est nécessaire à l’exécution.


### Compiler depuis les sources

```bash
git clone https://github.com/timoncool/speech-studio.git
cd speech-studio

cd frontend && npm install && npm run build && cd ..   # 1) SPA
cargo build --release -p speech-server                  # 2) serveur natif (axum)
cd desktop && npm install && npx tauri build            # 3) shell de bureau (Tauri)
```

Il faut Node 20+, Rust (chaîne MSVC) et WebView2. Les moteurs n’ont pas besoin d’être recompilés : l’application télécharge des binaires prêts. Les paquets de la version sortent de `scripts/build-release.ps1` (Windows), `scripts/build-linux-docker.sh` (Linux, dans un conteneur Ubuntu 22.04) et `scripts/build-release-macos.sh` (macOS, sur un Mac Apple silicon).

### Linux (expérimental)

Le .deb et l’AppImage pour Linux x86-64 sont **expérimentaux** : le même code avec les builds Linux des mêmes moteurs, non testés par l’auteur sur un vrai bureau Linux. Les corrections sont les bienvenues en pull request. Le pilote NVIDIA (580 ou plus récent pour les builds CUDA 13, 525 ou plus récent pour les builds CUDA 12), `libgomp1` et `libssl3` viennent du système ; modèles et moteurs vont dans `~/.local/share/speech-studio`.

### macOS (expérimental)

Le .dmg pour macOS 13 ou plus récent sur Apple silicon est lui aussi **expérimental** : les builds macOS des mêmes moteurs sur Metal, non testés par l’auteur sur un vrai Mac. Drama 3 n’y est pas proposé, il ne tourne que sur les cartes NVIDIA. L’application est signée ad hoc et non notariée, donc macOS bloque le premier lancement : ouvrez-la une fois depuis Réglages Système → Confidentialité et sécurité → **Ouvrir quand même**. Modèles et moteurs vont dans `~/Library/Application Support/Speech Studio`.

## Statistiques anonymes et actualités

L’application demande les actualités au serveur de l’auteur au démarrage puis toutes les heures ; la requête ne porte aucun identifiant. L’écran du premier lancement a une case **Envoyer des statistiques d’utilisation anonymes**, cochée par défaut ; le même interrupteur est dans les Paramètres, à côté de **Ce qui est envoyé**. Tant qu’elle est cochée, l’application envoie le rapport du jour : un identifiant d’installation aléatoire créé sur cet ordinateur, la version, l’OS, la langue de la fenêtre, la carte graphique comme constructeur, une tranche de mémoire vidéo et si CUDA fonctionne, combien de tâches ont abouti, échoué ou été annulées, les modèles de chaque étape, les secondes de voix produites par les moteurs locaux et les secondes de travail qu’elles leur ont demandé, et pourquoi une tâche a échoué, en une ligne sans chemins, noms ni texte entre guillemets (pour un téléchargement échoué, le composant et le site d’où il venait). Jamais : textes, enregistrements, voix, noms de fichiers ni rien de personnel. `DO_NOT_TRACK=1` ou `STUDIO_TELEMETRY=0` coupent entièrement les statistiques.

## Autres applications IA portables

| Projet | Ce que c’est |
|--------|----------|
| [Dub Studio](https://github.com/timoncool/dub-studio) | Doublage vidéo par IA : voix clonées, sous-titres traduits et texte à l’écran |
| [ACE-Step Studio](https://github.com/timoncool/ACE-Step-Studio) | Studio de musique IA — chansons, voix, reprises, clips |
| [YuE2 Studio](https://github.com/timoncool/YuE2-Studio) | Générateur de chansons avec partition modifiable |
| [MiniMax Music3 Studio](https://github.com/timoncool/MiniMax-Music3-Studio) | Studio de musique natif local/cloud avec MiniMax Music 3 |
| [VideoSOS](https://github.com/timoncool/videosos) | Studio vidéo IA |

## Contribuer et forks

Les contributeurs sont les bienvenus : corrections des builds **macOS et Linux**, **cartes AMD et Intel** sur Vulkan et nouvelles langues d’interface (`frontend/src/locales/`, `crates/speech-i18n/locales/`) — forkez et envoyez une pull request.

## Auteurs

- **Nerual Dreming** — [Telegram](https://t.me/nerual_dreming) | [X](https://x.com/nerualdreming) | [neuro-cartel.com](https://neuro-cartel.com) | fondateur d’[ArtGeneration.me](https://artgeneration.me)
- **Neuro-Soft** — [Telegram](https://t.me/neuroport) | applications IA portables

## Remerciements

- **[Boson AI](https://huggingface.co/bosonai)** — Higgs Audio v3, et **[drbaph / Higgs-Audio-v3-Studio](https://huggingface.co/drbaph/Higgs-Audio-v3-Studio)** — ses quantifications GGUF.
- **[Fish Audio](https://fish.audio)** — Drama 3 ; **[apiplant/drama-q4](https://huggingface.co/apiplant/drama-q4)** — ses poids Q4 ; **[drama-rs](https://github.com/timoncool/drama-rs)** — le moteur Rust/CUDA.
- **[Équipe Qwen](https://huggingface.co/Qwen)** — Qwen3-TTS ; **[ServeurpersoCom / qwentts.cpp](https://github.com/ServeurpersoCom/qwentts.cpp)** et **[Serveurperso/Qwen3-TTS-GGUF](https://huggingface.co/Serveurperso/Qwen3-TTS-GGUF)** — le moteur C++ et les quantifications GGUF ; **[siriusfreak](https://huggingface.co/siriusfreak/qwen3-tts-12hz-1.7b-ru-stress-cf)** — la LoRA d’accent tonique russe.
- **[Edge0](https://huggingface.co/Edge0/Audio8-TTS-Realistic-Air)** — Audio8 TTS Realistic-Air ; **[Hansda/Audio8-TTS-Realistic-Air-GGUF](https://huggingface.co/Hansda/Audio8-TTS-Realistic-Air-GGUF)** — ses quantifications GGUF.
- **[Supertone](https://huggingface.co/Supertone)** — Supertonic 3 ; **[askurios8/supertonic-3-int8](https://huggingface.co/askurios8/supertonic-3-int8)** — son export int8.
- **[RUAccent](https://huggingface.co/ruaccent)** — accents toniques, « ё » et homographes.
- **[NVIDIA](https://huggingface.co/nvidia)** — Parakeet-TDT, Nemotron 3.5 ASR et Nemotron 3 Diarization ; l’ONNX de la diarisation vient de [altunenes/parakeet-rs](https://github.com/altunenes/parakeet-rs).
- **[handy-computer / transcribe.cpp](https://github.com/handy-computer/transcribe.cpp)** — Versions précédentes (GGUF: Parakeet-TDT, Parakeet Ultra, Nemotron 3.5, Silero VAD, VoxLingua107).
- **[Silero](https://github.com/snakers4/silero-vad)** — Silero VAD v6 ; **[Ceva-IP / DPDFNet](https://huggingface.co/Ceva-IP/DPDFNet)** — réduction de bruit.
- **[nyra health / CrisperWhisper 2.0 turbo](https://huggingface.co/nyralabs/CrisperWhisper2.0_turbo)** — reconnaissance Whisper avec le temps des mots ; **[0xShug0 / audio.cpp](https://github.com/0xShug0/audio.cpp)** — le moteur où tournent Higgs Audio v3, Audio8 TTS, Supertonic 3, Parakeet-TDT v3, Nemotron 3.5, CrisperWhisper et Nemotron 3 Diarization.
- **[chenmozhijin / BSRoformer.cpp](https://github.com/chenmozhijin/BSRoformer.cpp)** et **[GaboxR67](https://huggingface.co/GaboxR67)** — séparation de la voix.
- **[WeSpeaker](https://huggingface.co/Wespeaker/wespeaker-voxceleb-resnet34-LM)** — ressemblance de voix ; **[Google Gemma](https://huggingface.co/google)** et **[llama.cpp](https://github.com/ggml-org/llama.cpp)** — le réalisateur.
- **[ONNX Runtime](https://github.com/microsoft/onnxruntime)**, **[FFmpeg](https://ffmpeg.org)**, **[Tauri](https://tauri.app)**, **[ort](https://github.com/pykeio/ort)** et les bibliothèques NVIDIA CUDA.

## Soutenir l’auteur

Je fais du logiciel libre et de la recherche en IA — presque tout ce que je crée est gratuit. Les dons me permettent de créer et de chercher davantage.

<!-- donate:start -->
<p>
<a href="https://app.lava.top/products/b2b5622d-76aa-4f3f-a551-863974877dc5/46fa7e6f-7a34-4c7c-b171-fab47d03eae0?currency=USD"><img src=".github/donate/fr-lava-button-870df423.svg" alt="Depuis tout pays, y compris la Chine. Don ponctuel · Soutien mensuel. Visa · Mastercard · Apple Pay · PayPal · JCB · Diners Club · Discover · PIX · SEPA · iDEAL / Wero · Bancontact · MB WAY · Mir · SBP" width="450"></a>&nbsp;&nbsp;<a href="https://boosty.to/neuro_art"><img src=".github/donate/fr-boosty-button-5053de79.svg" alt="Depuis la Russie, la Biélorussie ou la CEI. Abonnement mensuel. Visa / Mastercard depuis n'importe quel pays (USD, EUR) · cartes russes (Mir) · SBP · SberPay" width="370"></a>
</p>
<p>
<a href="DONATE.fr.md"><b>Toutes les façons de soutenir, avec les instructions</b></a> · <a href="https://timoncool.github.io/speech-studio/donate.html">sur le site</a>
</p>
<!-- donate:end -->

## Historique des étoiles

<a href="https://github.com/timoncool/speech-studio/stargazers">
 <picture>
   <source media="(prefers-color-scheme: dark)" srcset="docs/stars-dark.svg" />
   <source media="(prefers-color-scheme: light)" srcset="docs/stars-light.svg" />
   <img alt="Star History Chart" src="docs/stars-light.svg" />
 </picture>
</a>

## Licence

Le code de l’application est sous [MIT](LICENSE). Les modèles et autres composants ont leurs propres [licences et conditions](MODELS.fr.md#models-fr).

<sub>synthèse vocale · clonage de voix · TTS russe · accents toniques · création de livres audio · podcast · reconnaissance vocale · transcription · diarisation · hors ligne · local · open source · Windows · macOS · Linux</sub>
