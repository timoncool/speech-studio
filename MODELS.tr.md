<a id="models-tr"></a>
# Modeller ve motorlar

[README](README.tr.md) · [English](MODELS.md#models-en)

## Hangi modeli seçmeli?

- **Ses örneğinden konuşma** — VoxCPM2 48 kHz ses üretir. Çince ve İngilizce için IndexTTS2, vurgu işaretli Rusça için Mat-TTS v3 kullanabilirsiniz.
- **Deşifre ve dikte** — TinyASR, audio.cpp üzerinden çalışır. 12 paketten dilinizi içeren birini seçin. Türkçe için TR-AZ yeterli.
- **Sesli sohbet** — Haru 4B Q8 deneysel olarak akış halinde sesli yanıt verir. SAVA sözün bittiğini algılar.
- **Eğitim** — VoxCPM2 LoRA eğitimi için ayrı Q8 ağırlıkları ve voxr gerekir. Bu sürüm Windows x64, CUDA 13 ve SM 89 ekran kartı içindir.

**TinyASR · Dil paketleri**

AR · EN-ES-IT-PT · EN-FA · EN-KM · EN-RU-UK · FR-DE · HI-MR-UR · ID-MS · PL-CS-SK · TR-AZ · UZ · ZH

**Diğer konuşma tanıma modelleri**

Parakeet TDT v3 · Parakeet Ultra · GigaAM v4 · GigaAM Multilingual v2 · Nemotron 3.5 · Nemotron Labs Unified ASR 0.6B · Cohere Transcribe 2.0 / Nano · CrisperWhisper Turbo

**Kuruluma açık değil** — AmphionLive 9B FP8 ([components.json](docs/components/1/components.json), `amphionlive_9b_fp8`, `withdrawn`).

## Seslendirme ve telaffuz

Higgs Audio v3, Audio8, Drama 3, Supertonic 3 ve Qwen3-TTS seçenekleri de bulunur. Qwen3-TTS Base, audio.cpp kullanır. CustomVoice ve VoiceDesign ise qwentts.cpp ile çalışır. RUAccent2 Rusça metindeki vurguları belirler; tek başına ses üretmez.

[Dosyalar ve bağımlılıklar](MODELS.md#downloads) · [Lisanslar](MODELS.md#terms) · [Hız ölçümleri](MODELS.md#speed) (İngilizce)
