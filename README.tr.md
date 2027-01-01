# Speech Studio

[English](README.md) · **Türkçe**

Windows, macOS ve Linux için yerel seslendirme, dikte ve kayıt deşifre uygulaması. Metni farklı seslerle okuyabilir, konuşmacıları ayırabilir ve sesli kitap hazırlayabilirsiniz.

## Kurulum

1. [Son sürümü indirin](https://github.com/timoncool/speech-studio/releases/latest). Windows x64 için kurulum dosyası veya taşınabilir ZIP, Linux x86-64 için AppImage veya DEB, Apple Silicon için DMG seçin. Linux ve macOS sürümleri deneyseldir.
2. İlk açılışta bileşen kontrolünün bitmesini bekleyin. Kullanacağınız özellikler için gereken paketleri indirin.
3. Seslendirme için metninizi girin. Bir kaydı yazıya çevirmek için dosyayı açıp konuşma dilini seçin.

## Modeller ve motorlar

- **Ses örneğinden konuşma** — VoxCPM2 48 kHz ses üretir. Çince ve İngilizce için IndexTTS2, vurgu işaretli Rusça için Mat-TTS v3 kullanabilirsiniz.
- **Deşifre ve dikte** — TinyASR, audio.cpp üzerinden çalışır. 12 paketten dilinizi içeren birini seçin. Türkçe için TR-AZ yeterli.
- **Sesli sohbet** — Haru 4B Q8 deneysel olarak akış halinde sesli yanıt verir. SAVA sözün bittiğini algılar.
- **Eğitim** — VoxCPM2 LoRA eğitimi için ayrı Q8 ağırlıkları ve voxr gerekir. Bu sürüm Windows x64, CUDA 13 ve SM 89 ekran kartı içindir.

[Model rehberi](MODELS.tr.md#models-tr) · [Araçlar](docs/tools/INDEX-tr.md) · [Sorun bildirin](https://github.com/timoncool/speech-studio/issues)

Uygulama [MIT](LICENSE) lisanslıdır. Modeller kendi lisanslarına tabidir.
