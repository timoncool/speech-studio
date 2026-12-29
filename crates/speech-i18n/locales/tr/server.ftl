asr-windowed = GPU üzerinde pencereler hâlinde yazıya dökülüyor ({ $speakers } { $speakers ->
    [one] konuşmacı
   *[other] konuşmacı
})

atomic-extract-separation-audio = ayrıştırma için 44,1 kHz ses çıkarılıyor
atomic-separating = ayrıştırılıyor ({ $model })
atomic-separation-failed = ayrıştırma: { $error }
ocr-detecting-burned-text = görüntüye gömülü yazılar algılanıyor ({ $model })
bench-stage = ⏱ { $name }: { $seconds } sn | GPU ~%{ $gpu_avg } (en yüksek %{ $gpu_max }) | CPU ~%{ $cpu_avg } | VRAM { $vram } MB | sınırlayan etken: { $bound }
bench-total = ⏱ { $label } TOPLAM: { $seconds } sn
casting-no-casting-json = projede casting.json yok (rol dağılımı yapılmadı)
casting-profile-delete-failed = { $slug } profili silinirken hata oluştu: { $error }
casting-profile-not-found = “{ $slug }” profili bulunamadı
cloud-asr-no-key = bulutta konuşma tanıma açık ancak OpenRouter anahtarı girilmedi
cloud-asr-no-model = ayarlarda OpenRouter STT modeli seçilmedi
cloud-asr-failed = bulutta konuşma tanıma: { $error }
cloud-asr-empty = bulut STT hizmeti boş bir döküm döndürdü
cloud-tts-no-key = bulutta seslendirme açık ancak OpenRouter anahtarı girilmedi
cloud-tts-no-voice = ayarlarda TTS sesi seçilmedi (her modelin kendi sesleri vardır)
cloud-tts-failed = bulutta seslendirme: { $error }
cloud-tts-too-short = bulutta seslendirme: ses çok kısa ({ $bytes } { $bytes ->
    [one] bayt
   *[other] bayt
})
cloud-tts-read-wav = buluttan gelen WAV dosyası okunurken hata oluştu: { $error }

common-read = { $path } okunamadı: { $error }
common-parse = { $path } ayrıştırılamadı: { $error }
common-ffmpeg-start = ffmpeg başlatılamadı: { $error }
compose-summary = birleştirme: başlıklar={ $titles } (bbox), bulanıklaştırılacak { $boxes } { $boxes ->
    [one] alan
   *[other] alan
}, sub_px={ $sub_px }
compose-taglines-no-mt = tanıtım yazıları: makine çevirisi kullanılamıyor ({ $error }) → yalnızca bulanıklaştırma
compose-taglines-translating = tanıtım yazıları: başlık kartındaki metin çevriliyor
compose-taglines-failed = tanıtım yazıları: çeviri başarısız oldu; yalnızca bulanıklaştırma uygulanacak
downloads-interrupted = uygulama kapanınca indirme durdu; indirilen kısım .part dosyasında saklanıyor, indirme kaldığı yerden devam edecek
downloads-nothing-to-download = seçilen kimliklerin hiçbiri indirilebilir bir bileşene ait değil
downloads-busy = başka bir indirme işlemi sürüyor
downloads-thread-failed = indirme iş parçacığı başlatılamadı: { $error }
downloads-panicked = bir iç hata nedeniyle indirme durdu: { $error }
timing-words-not-recognized = dublajda { $count } { $count ->
    [one] satır
   *[other] satır
} için sözcük zamanları belirlenemedi ({ $examples }); sözcükler uzunluklarına göre vurgulanacak
openrouter-catalog-failed = OpenRouter kataloğu: { $error }
openrouter-empty-key = anahtar boş
llm-server-no-address = sunucu adresi belirtilmedi
llm-server-no-answer = { $base } sunucusu yanıt vermedi: { $reason }
llm-server-status = { $endpoint } şu durum kodunu döndürdü: { $status }
llm-server-not-json = { $endpoint } JSON döndürmedi: { $error }
llm-server-not-model-list = { $endpoint } OpenAI biçiminde bir model listesi döndürmedi (data alanı yok)
remix-start = { $count } { $count ->
    [one] satır
   *[other] satır
} yeniden düzenleniyor → { $instruction }
remix-no-llm = yeniden düzenleme: dil modeli kullanılamıyor: { $error }
remix-lines-changed = yeniden düzenleme sırasında satırlar değişti; projeye dokunulmadı, işlemi yeniden başlatın
frame-empty-ass = boş ASS dosyası: { $error }
frame-read-preview = önizleme karesi okunamadı: { $error }
frame-read-source = kaynak kare okunamadı: { $error }

glossary-bad-format = “{ $format }” geçersiz: json veya tsv kullanın
glossary-series-unreadable = dizinin terim sözlüğü okunamıyor: { $error }
glossary-no-text = projede metin yok: terim sözlüğü tanınan konuşmadan oluşturulur, önce analiz yapın
glossary-lines = terim sözlüğü: { $count } { $count ->
    [one] satır
   *[other] satır
} metin
glossary-no-llm = terim sözlüğü: dil modeli kullanılamıyor: { $error }
glossary-failed = terim sözlüğü: { $error }
glossary-proposed = terim sözlüğü: { $count } { $count ->
    [one] madde
   *[other] madde
} önerildi
glossary-series-profile-missing = “{ $slug }” dizi profili bulunamadı; terim sözlüğü uygulanmadı
glossary-series-slug-unreadable = “{ $slug }” dizisinin terim sözlüğü okunamıyor: { $error }
glossary-series-applied = “{ $slug }” dizisinin terim sözlüğü: { $count } { $count ->
    [one] madde
   *[other] madde
}, projeye eklenen: { $added }
hw-no-nvidia = NVIDIA GPU yok
jobs-serialize-record = job.json serileştirilemedi: { $error }
jobs-record-missing = { $dir } klasöründe { $file } yok
llm-llama-server-missing = llama-server bulunamadı ({ $path })
llm-gemma-missing = Gemma GGUF dosyası bulunamadı ({ $path })
llm-mmproj-missing = Gemma görsel izdüşüm modeli (mmproj) bulunamadı ({ $path })
llm-chat-client = sohbet istemcisi: { $error }
llm-local-no-text-model = çeviri için yerel sunucu ({ $url }) seçildi ancak model seçilmedi
llm-local-no-vision-model = görsel analiz için yerel sunucu ({ $url }) seçildi ancak model seçilmedi
llm-local-client = yerel sunucu istemcisi: { $error }
llm-local-label = yerel sunucu { $url } · { $model }
llm-openrouter-no-key = OpenRouter seçildi ancak anahtar girilmedi
llm-agent-no-vision = MCP üzerinden bağlanan ajan görselleri inceleyemiyor; görseller için başka bir sağlayıcı seçin
llm-agent-label = Ajan (MCP)
llm-agent-no-port = sunucunun bağlantı noktası henüz bilinmiyor; biraz sonra yeniden deneyin
llm-agent-absent = stüdyo modeli olarak bağlı ajan seçildi (Ayarlar → Modeller) ancak şu anda bağlı ajan yok. Bir ajan bağlayın (Ayarlar → Ajan) veya başka bir model seçin
llm-openrouter-no-text-model = çeviri için OpenRouter seçildi ancak model seçilmedi
llm-openrouter-no-vision-model = görsel analiz için OpenRouter seçildi ancak model seçilmedi
llm-openrouter-not-text = OpenRouter modeli { $model } metinle yanıt vermiyor; çeviri için başka bir model seçin
llm-openrouter-not-vision = OpenRouter modeli { $model } görsel kabul etmiyor; görselleri destekleyen bir model seçin
llm-vision-missing = yok ({ $reason })
llm-pair = çeviri: { $text }; görsel analiz: { $vision }

common-ffmpeg-exit = ffmpeg çıkış kodu { $code }:
    { $tail }
media-ffprobe-start = ffprobe başlatılamadı: { $error }
media-ffprobe-exit = ffprobe şu kodla kapandı: { $code }: { $stderr }
media-ffprobe-no-streams = ffprobe: akış yok
media-no-streams = girdide ne video ne de ses akışı var
media-no-duration = süre belirlenemedi
media-no-wav = ffmpeg WAV dosyasını oluşturmadı
media-ffmpeg-hung = ffmpeg { $seconds } saniyede tamamlanmadı ve sonlandırıldı (yanıt vermiyordu)
media-ffprobe-duration-exit = süre ölçümünde ffprobe çıkış kodu: { $code }
media-env-filter-script = ses zarfı filtresi betiği: { $error }
media-no-sample-rate = { $path }: örnekleme hızı okunamadı ({ $stderr })
ocr-no-blur = { $error }; bulanıklaştırma yapılmayacak
ocr-models-missing = OCR modelleri bulunamadı
ocr-detection-failed = OCR ile metin algılanamadı ({ $error })
ocr-summary = OCR: { $regions } { $regions ->
    [one] bölge
   *[other] bölge
}, yerelleştirilecek: { $localize }, { $bands } { $bands ->
    [one] şerit aralığı
   *[other] şerit aralığı
}, sub_y={ $sub_y }

common-write = { $what } yazılamadı: { $error }
preset-rtx5090-title = RTX 5090 (32 GB)
preset-rtx4090-title = RTX 4090 (24 GB)
preset-top-subtitle = En yüksek kalite: yerel olarak en yüksek hassasiyetli niceleme sürümleri
preset-gpu16-title = 16 GB GPU
preset-gpu16-subtitle = Yüksek kalite (4080/4070 Ti ve benzerleri)
preset-gpu12-title = 12 GB GPU
preset-gpu12-subtitle = Dengeli (3060/4070 ve benzerleri)
preset-gpu8-title = 8 GB GPU
preset-gpu8-subtitle = Ekonomik: hafif niceleme sürümleri (3060 Ti/4060)
preset-weak-nvidia-cloud-title = Düşük güçlü NVIDIA + bulut
preset-weak-nvidia-cloud-subtitle = Ağır işler (çeviri, görsel analiz, seslendirme) OpenRouter üzerinde, ayrıştırma ve konuşma tanıma GPU üzerinde
preset-cloud-title = CPU + bulut (NVIDIA yok)
preset-cloud-subtitle = Ağır işler OpenRouter üzerinde, yerel işler işlemcide yürütülür. Ekran kartı olmadan çalışır (anahtar gerekir)
preset-custom-title = Özel
preset-custom-subtitle = Tüm parametreleri kendim ayarlayacağım
preset-reason-no-gpu = NVIDIA GPU bulunamadığı için “CPU + bulut” modu seçildi: ağır işler OpenRouter üzerinde, yerel işler işlemcide yürütülür (daha yavaş da olsa çalışır)
preset-reason-top-card = { $gpu } algılandı: en yüksek hassasiyetli niceleme sürümleri
preset-reason-by-vram = { $gpu } · { $vram } GB VRAM: { $preset }
preset-reason-low-vram = { $gpu } · { $vram } GB VRAM yerel modeller için az; bulut daha güvenilir
preset-unknown = bilinmeyen hazır ayar: { $id }

common-corrupt = { $path } bozuk: { $error }
common-create-dir = klasör { $path }: { $error }
service-bad-port = { $value }: geçersiz bağlantı noktası numarası (1..65535 aralığında olmalı)
service-exe-path = hizmetin exe dosyasının yolu: { $error }
service-request-not-sent = bağlantı kabul edildi ancak istek gönderilemedi: { $error }
service-no-health-answer = bağlantı kabul edildi ancak /health yanıt vermedi: { $error }
service-not-http = yanıt HTTP biçiminde değil
service-health-status = HTTP sunucusu; /health yanıt kodu: { $code }
service-health-not-dub-studio = HTTP sunucusu; /health yanıtının gövdesi Speech Studio biçiminde değil
service-health-not-json = HTTP sunucusu; /health JSON döndürmedi
service-health-no-fields = /health uygulama adını { $app } olarak bildiriyor ancak hizmet alanları eksik: { $error }
service-other-app = başka bir uygulama ({ $app })
service-health-no-app = HTTP sunucusu; /health yanıtında uygulama adı yok
service-port-reserved = bağlantı kabul eden bir işlem olmadığı hâlde sistem bağlantı noktasını kullandırmıyor (Windows tarafından ayrılmış bir aralıkta olabilir: { $command })
service-port-dub-studio = bu bağlantı noktasını Speech Studio { $version } kullanıyor ({ $executable })
service-port-other = başka bir işlem kullanıyor: { $what }
service-port-busy = 127.0.0.1:{ $port } bağlantı noktası { $seconds } saniyedir meşgul: { $who }. Hata: { $error }.

    Bağlantı noktasını kullanan programı kapatın veya { $env } ortam değişkeniyle başka bir bağlantı noktası belirleyin (örneğin { $env }={ $other_port }).
shorten-line-done = kısaltma { $n }/{ $total }: { $from } → { $to } karakter
shorten-line-rejected = kısaltma { $n }/{ $total }: yanıt kabul edilmedi ({ $reason })
shorten-line-no-answer = kısaltma { $n }/{ $total }: dil modeli yanıt vermedi: { $error }
shorten-auto-start = { $count } { $count ->
    [one] satır
   *[other] satır
} ayrılan süreye sığmıyor; yalnızca bu satırların çevirisi kısaltılıp yeniden seslendirilecek
shorten-higgs-unloaded = çeviri kısaltılırken Higgs bellekten çıkarıldı
shorten-auto-no-llm = çeviriyi kısaltma adımı atlandı, dil modeli kullanılamıyor: { $error }
shorten-none-shortened = kısaltma: { $count } satırın hiçbiri kısalmadı; mevcut seslendirmeler korunuyor
shorten-done = toplam { $total } { $total ->
    [one] satır
   *[other] satır
} içinden { $count } tanesi kısaltıldı
shorten-nothing = kısaltılacak satır yok: tüm satırlar ayrılan süreye sığıyor
shorten-no-llm = kısaltma: dil modeli kullanılamıyor: { $error }
shorten-start = { $count } { $count ->
    [one] satır
   *[other] satır
} kısaltılıyor: { $provider }
shorten-all-failed = kısaltma başarısız oldu: dil modeli hiçbir satıra yanıt vermedi ({ $id }: { $error })
spa-not-built = kullanıcı arayüzü derlenmemiş
settings-bad-speaker-count = speaker_count: 0 ile { $max } arasında bir tam sayı bekleniyor (0 otomatik demektir)
settings-bad-vo-gain = vo_gain_db={ $value }: { $min } ile { $max } dB arasında bir sayı bekleniyor
settings-bad-src-lang = src_lang={ $value }: dil kodu veya "auto" olmalı
settings-bad-tgt-lang = tgt_lang={ $value }: geçerli bir dil kodu değil
settings-bad-casting-ref = casting_ref={ $value }: geçerli bir rol dağılımı profili kısa adı değil
settings-style-too-long = tr_style_custom alanı { $max } karakterden uzun
settings-too-many-slots = { $name }: yuva sayısı { $max } sınırını aşıyor
settings-unknown-field = bilinmeyen varsayılan başlatma ayarı: { $key }
settings-read-failed = varsayılan başlatma ayarları okunamadı: { $error }
settings-patch-not-object = PATCH /settings/launch isteğinin gövdesi alanlardan oluşan bir nesne olmalıdır
settings-write-failed = varsayılan başlatma ayarları yazılamadı: { $error }

takes-delete-old = eski kayıt silinemedi ({ $path }): { $error }
takes-missing = { $line } numaralı satırın geçmişinde { $take } kaydı yok
translate-no-vision = içerik türü belirlenemedi: görsel analiz kullanılamıyor ({ $error })
translate-subs-already-translated = altyazılar zaten hedef dilde → makine çevirisi yapılmayacak (yalnızca seslendirme)
translate-transcribe-only = yazıya dökme: tgt=kaynak metin, çeviri yok
translate-same-language = diller aynı → makine çevirisi yapılmayacak (tgt=kaynak)
translate-no-llm = çeviri başarısız oldu, dil modeli kullanılamıyor: { $error }
translate-ctx-pass = bağlam aşaması: görüntü düzeni ve sahne analizi + konuşma dökümünün çevirisi
translate-failed = çeviri başarısız oldu: { $error }
translate-untranslated = çeviri başarısız oldu: toplam { $total } { $total ->
    [one] satır
   *[other] satır
} içinde kaynak dilde kalan satır sayısı: { $left } (ayrıntılar günlükte ve logs/llama-server.log dosyasında)
translate-untranslated-auto = çeviri başarısız oldu: toplam { $total } { $total ->
    [one] satır
   *[other] satır
} içinde kaynak dilde kalan satır sayısı: { $left }. Videodaki konuşma zaten hedef dildeyse özgün dili belirtin, böylece çeviri gerekmez (ayrıntılar günlükte ve logs/llama-server.log dosyasında)
translate-done = çeviri hazır: { $done }/{ $total } satır, başlıklar={ $titles }
translate-left-untranslated = toplam { $total } { $total ->
    [one] satır
   *[other] satır
} içinde kaynak dilde kalan satır sayısı: { $left } (ayrıntılar logs/llama-server.log dosyasında)
translate-coverage-retry = çeviri kapsamı: { $count } { $count ->
    [one] satır
   *[other] satır
} çevrilmedi; bu satırlar yeniden çevriliyor
translate-coverage-failed = çeviri kapsamı: yeniden çeviri başarısız oldu ({ $error })
translate-coverage-left = çeviri kapsamı: çevrilmeden kalan satır sayısı: { $count }
tts-silent-after-cleanup = metin temizlendikten sonra okunacak bir şey kalmadığı için { $count } { $count ->
    [one] satır
   *[other] satır
} sessiz bırakıldı ({ $lines })
mcp-bad-speaker-count = speaker_count: 0 ile { $max } arasında bir tam sayı bekleniyor
mcp-speakers-without-diarize = diarize=false iken speaker_count 1 değerini aşamaz

project-serialize = project.json serileştirilemedi: { $error }
project-delete-failed = { $path } projesi silinemedi: { $error }
setup-no-ids = ids boş
setup-fetching-missing = Bu özellik için gereken eksik modeller indiriliyor…
setup-diarization-missing = Konuşmacı ayrımı modeli indirilemedi ({ $error }); analiz konuşmacılar ayırt edilmeden devam ediyor
setup-pick-model-files = Model dosyaları
setup-pick-models-folder = Hazır modellerin bulunduğu klasör
setup-no-folder = { $path } klasörü yok
voices-not-found = voices/ klasöründe { $name } sesi bulunamadı
voices-no-vocals = F0 ölçümü için vokal yok; önce analiz yapın
voices-speakers-changed = yuvalara göre ses atama: ses ölçümü sırasında konuşmacılar değişti; projeye dokunulmadı, işlemi yeniden başlatın
analyze-args-not-object = analyze parametreleri için bir nesne bekleniyor
cost-analyze = OpenRouter: analiz için ${ $spent } harcandı (toplam ${ $total })
cost-run = OpenRouter: bu işlem için ${ $spent } harcandı (toplam ${ $total })
translate-lines-to = { $count } { $count ->
    [one] satır
   *[other] satır
} çevriliyor → { $lang }
translate-note = çeviri: { $note }
translate-titles-failed = başlıklar çevrilemedi ({ $error }); videoda kaynak dilde kalacaklar
translate-titles-error = başlıklar çevrilemedi: { $error }
translate-lines-changed = çeviri sırasında satırlar veya başlıklar değişti; projeye dokunulmadı, çeviriyi yeniden başlatın
export-pick-folder = Sonuçların kaydedileceği konum
export-copy-failed = { $path } konumuna kopyalanamadı: { $error }
jobs-wait-not-number = wait: saniye cinsinden bir sayı bekleniyor
jobs-unknown-kind = job.json içinde bilinmeyen görev türü: { $kind }
jobs-not-resumable = { $kind } türündeki görev sürdürülemez
align-no-source-text = konuşmayla hizalama: satırlarda özgün dilde metin yok (altyazılar hedef dilde içe aktarıldı)
align-no-vocals = konuşmayla hizalama: projede vokal kanalı yok; önce analiz yapın
align-recognizing = konuşmayla hizalama: sözcükler tanınıyor
align-recognition-failed = konuşmayla hizalama: tanıma hatası: { $error }
align-no-speech = konuşmayla hizalama: konuşma algılanmadı; zamanlama değiştirilmedi
align-mismatch = konuşmayla hizalama: satırlar konuşmayla uyuşmadı (eşleşme oranı %{ $share }); zamanlama değiştirilmedi
align-lines-changed = konuşmayla hizalama: tanıma sırasında satırlar değişti; zamanlama değiştirilmedi, hizalamayı yeniden başlatın
align-done = konuşmayla hizalandı: satırların %{ $share } kadarı sözcüklere göre hizalandı, zamanlaması değişen satır sayısı: { $changed }; kaydırma: { $offset } sn

analyze-serialize = { $what } serileştirilemedi: { $error }
analyze-read-model = { $path } model dosyası okunamadı: { $error }
analyze-stage-cache-unreadable = { $stage } aşamasının önbelleği okunamıyor ({ $error }); yeniden hesaplanıyor
analyze-checkpoint-not-saved = { $stage } aşamasının denetim noktası kaydedilemedi: { $error }
analyze-diarize-continuous = konuşmacı ayrımı: { $speakers } { $speakers ->
    [one] konuşmacı
   *[other] konuşmacı
} bekleniyor; etiketler saat başlarında sıfırlanmadan tüm kayıt tek seferde işleniyor
analyze-diarize-fragments = konuşmacı ayrımı: { $speakers } { $speakers ->
    [one] konuşmacı
   *[other] konuşmacı
} bekleniyor; farklı parçalardaki sesler eşleştiriliyor
analyze-wespeaker-needed = konuşmacı sayısı belirtildiğinde WeSpeaker gerekir: { $error }
analyze-align-skipped = konuşmayla hizalama atlandı: altyazılar hedef dilde, konuşma ise özgün dilde
analyze-align-recognizing = altyazılar konuşmayla hizalanıyor: sözcükler tanınıyor
analyze-align-recognition-failed = altyazı hizalama: konuşma tanıma hatası: { $error }
analyze-align-no-speech = konuşmayla hizalama: konuşma algılanmadı; dosyadaki zamanlama korunuyor
analyze-align-mismatch = altyazılar konuşmayla uyuşmadı (satırların %{ $share } kadarı eşleşti); dosyadaki zamanlama korunuyor
analyze-align-done = altyazılar konuşmayla hizalandı: satırların %{ $share } kadarı sözcüklere göre hizalandı, kalanlar komşu satırlarla birlikte kaydırıldı; dosya kayması: { $offset } sn
analyze-more = { $count } tane daha
analyze-window-plan = { $duration } saniyelik uzun ses kaydı: { $windows } { $windows ->
    [one] pencere
   *[other] pencere
} planlandı (ilki yaklaşık { $first } sn); pencereli konuşma tanıma henüz etkin değil, kayıt tek parça olarak işleniyor
analyze-audio-cached = ses önbellekten alındı (kaynak değişmedi); ffmpeg atlanıyor
analyze-extracting-audio = ses çıkarılıyor (ffmpeg → 16 kHz mono)
analyze-stems-stale = ayrılmış kanallar daha önce çıkarılan sesten oluşturulmuş; yeniden ayrıştırılıyor
analyze-separating = konuşmacı ayrımı ve konuşma tanıma için vokal ayrıştırılıyor ({ $model })
analyze-separation-cached = ayrıştırma sonucu önbellekten alındı (kanallar zaten hazır)
analyze-separation-failed = ayrıştırma başarısız oldu ({ $error }); konuşmacı ayrımı ve konuşma tanıma ham sesle yapılacak
analyze-separator-missing = { $model } bulunamadı; konuşmacı ayrımı ve konuşma tanıma ham sesle yapılacak
analyze-diarizing = konuşmacılar ayırt ediliyor ({ $model })
analyze-diarization-cached = konuşmacı ayrımı sonucu önbellekten alındı
analyze-diarization-count-failed = belirtilen sayıda konuşmacıyı ayırt etme hatası: { $error }
analyze-diarization-failed = konuşmacılar ayırt edilemedi ({ $error }); tek konuşmacıyla devam ediliyor
analyze-diarization-model-missing-count = { $model } modeli bulunamadı: belirtilen konuşmacı sayısı uygulanamıyor
analyze-subs-no-diarization = altyazılar: konuşmacı ayrımı yok (klibin tamamı tek parça)
analyze-diarization-model-missing = konuşmacı ayrımı modeli bulunamadı; tek konuşmacıyla devam ediliyor
analyze-fewer-speakers = { $expected } { $expected ->
    [one] konuşmacı
   *[other] konuşmacı
} bekleniyordu, { $found } kişi ayırt edildi; eksik sesler eklenmedi
analyze-speakers-matched = parçalar arasında sesler eşleştirildi: { $speakers } { $speakers ->
    [one] konuşmacı
   *[other] konuşmacı
}
analyze-transcript-cached = döküm önbellekten alındı: { $segments } { $segments ->
    [one] kesit
   *[other] kesit
}
analyze-read-subs = { $path } altyazı dosyası okunamadı: { $error }
analyze-subs-empty = altyazı dosyası tanınmıyor veya boş: { $path }
analyze-subs-imported = altyazılar içe aktarıldı: { $lines } { $lines ->
    [one] satır
   *[other] satır
}, { $speakers } { $speakers ->
    [one] konuşmacı
   *[other] konuşmacı
}
analyze-cloud-asr = bulutta yazıya dökülüyor (OpenRouter STT)
analyze-cloud-stt-failed = bulut STT hizmeti: { $error }
analyze-cloud-done = bulut: { $lines } { $lines ->
    [one] satır
   *[other] satır
}, { $speakers } { $speakers ->
    [one] konuşmacı
   *[other] konuşmacı
}
analyze-hallucination-filter = konuşma tanımada uydurma metin filtresi: { $error }
analyze-asr-language = Parakeet “{ $lang }” dilini yazıya dökemiyor; yalnızca 25 Avrupa dilini destekliyor. Ayarlar → Modeller bölümünde CrisperWhisper modelini seçin (99 dil). Pencerede kaynak dili seçerseniz model otomatik olarak değişir.
analyze-asr-no-words = Videoda { $speech } saniye konuşma var ve Parakeet yalnızca { $words } sözcük tanıdı. Parakeet sadece 25 Avrupa dilini destekler. Pencerede Otomatik yerine kaynak dili seçin. Avrupa dışındaki bir dil için stüdyo konuşma tanımada CrisperWhisper modeline geçer.
analyze-hidden-hallucinations = konuşma olmadığı hâlde tanıma modelinin ürettiği satırlar gizlendi: { $count }: { $lines }
analyze-hidden-by-text = tanıma sonucundaki başlıklar ve sesler metinlerine göre gizlendi (bu aralıkta ses var, insan sesi müzikten ayrılmadı): { $count }: { $lines }
analyze-voiced-suspects = uydurma metne benziyor ancak konuşma duyulduğu için işaretlenerek korundu: { $count }: { $lines }
analyze-merged-fragments = parçalar birleştiriliyor: { $before } → { $after } kesit
analyze-characters-by-voice = sese göre belirlenen karakter sayısı: { $count }
analyze-segments-speakers = { $segments } { $segments ->
    [one] kesit
   *[other] kesit
}, { $speakers } { $speakers ->
    [one] konuşmacı
   *[other] konuşmacı
}
analyze-project-unparsable = project.json ayrıştırılamadı ({ $error }); dosyadaki proje terim sözlüğünü korumak için analiz durduruldu
analyze-glossary-fixed = terim sözlüğü: { $count } { $count ->
    [one] terim tanıma hatası
   *[other] terim tanıma hatası
} düzeltildi
analyze-no-speech-nodub = konuşma kesiti yok; özgün ses kanalı korunuyor (nodub)
analyze-auto-nodub = otomatik: dublaj gerektiren konuşma yok → NODUB (özgün ses + yerelleştirilmiş ekran yazıları)
analyze-casting-style = rol dağılımı profilindeki karakter açıklamaları → çeviri tarzı ({ $chars } karakter)
analyze-empty-removed = sözcük içermeyen kesitler kaldırıldı: { $count }
analyze-translation-cached = çeviri önbellekten alındı
analyze-ocr-cached = ekran yazısı algılama sonucu önbellekten alındı
analyze-audio-no-ocr = ses modu: video olmadığı için ekran yazısı algılamaya gerek yok
analyze-ocr-off = görüntüye gömülü yazıları algılama kapalı (onay kutusu işaretli değil)
analyze-content-type = içerik türü (otomatik): { $kind }
analyze-casting-cached = rol dağılımı önbellekten alındı
analyze-casting-checkpoint = rol dağılımı denetim noktası kaydedilemedi: { $error }
analyze-profile-voices-missing = profil sesleri voices/ klasöründe bulunamadı → klonlanacak: { $voices }
analyze-profile-voices-applied = profilden aktarılan sesler dublaja uygulandı ({ $count } { $count ->
    [one] karakter
   *[other] karakter
})
analyze-audio-no-casting = ses modu: video olmadığı için karakterlere rol dağıtmak gerekmiyor
analyze-cache-not-saved = cache.json kaydedilemedi: { $error } (kritik değil)

casting-relabel = sese göre yeniden etiketleme: { $count } { $count ->
    [one] karakter
   *[other] karakter
} belirlendi (konuşmacı ayrımında bulunan: { $found })
casting-skipped-no-speech = rol dağılımı atlandı: konuşma kesiti yok
casting-skipped-no-speakers = rol dağılımı atlandı: konuşmacı yok
casting-speakers-ranked = konuşan karakterler: { $count } (konuşma süresine göre sıralı)
casting-faces-bound = konuşmacılarla eşleştirilen yüzler: { $count }/{ $total }
casting-bit-part-skipped = { $character }: konuşmacı { $speaker } için tek satır var, yüz ve ses yok → atlandı (küçük bir rol)
casting-character-face = { $character }: konuşmacı { $speaker }, { $lines } { $lines ->
    [one] satır
   *[other] satır
}, { $seconds } sn konuşma, yüz: var
casting-character-no-face = { $character }: konuşmacı { $speaker }, { $lines } { $lines ->
    [one] satır
   *[other] satır
}, { $seconds } sn konuşma, yüz: yok
casting-profile-other-type = profil türü farklı ({ $previous } ≠ { $current }); çapraz eşleştirme atlandı
casting-cross-episode = bölümler arasında aktarılan ad ve ses sayısı: { $count }
casting-saved = casting.json hazır: { $count } { $count ->
    [one] karakter
   *[other] karakter
}
casting-save-failed = casting.json yazılamadı: { $error }
casting-faces-collected = toplanan yüzler: { $faces } ({ $samples } örnek)
casting-face-clusters = farklı yüzler (vektör kümeleri): { $count }
casting-anime-detector-missing = anime algılayıcısı bulunamadı ({ $path }); avatar oluşturulmayacak
casting-anime-detector-failed = anime algılayıcısı yüklenemedi: { $error }; avatar oluşturulmayacak
casting-scrfd-missing = SCRFD bulunamadı; avatar oluşturulmayacak (sese göre rol dağılımı)
casting-scrfd-failed = SCRFD yüklenemedi: { $error }; avatar oluşturulmayacak
casting-embedder-missing = { $model } bulunamadı ({ $path }); avatarlar özellik vektörü olmadan oluşturulacak
casting-embedder-failed = { $model } yüklenemedi: { $error }; avatarlar özellik vektörü olmadan oluşturulacak
casting-no-frame = ffmpeg kareyi çıkaramadı
casting-voice-no-vocals = ses vektörü oluşturulmadı: temiz vokal yok
casting-voice-no-model = ses analizi atlandı: WeSpeaker modeli yok ({ $path })
casting-voice-model-failed = WeSpeaker yüklenemedi: { $error }; ses analizi atlandı
casting-voice-trim-failed = konuşmacı { $speaker } için ses örneği kırpılamadı: { $error }
casting-voice-embedding-failed = konuşmacı { $speaker } için ses vektörü oluşturulamadı: { $error }
casting-voice-embeddings = ses vektörleri: { $count }
casting-applying-profile = kütüphane profili uygulanıyor: { $slug }
casting-library-profile-missing = “{ $slug }” kütüphane profili bulunamadı; hiçbir değişiklik uygulanmadı
record-busy = Kayıt zaten sürüyor
record-mic-not-found = “{ $name }” mikrofonu bulunamadı: bağlantısı kesilmiş veya adı değişmiş. Başka bir mikrofon seçin
record-no-mic = Mikrofon bulunamadı
record-mic-config = mikrofon yapılandırması: { $error }
record-create-wav = WAV dosyası oluşturulamadı: { $error }
record-format-unsupported = { $format } biçimi desteklenmiyor
record-mic-open = mikrofon açılamadı: { $error }
record-mic-start = mikrofon başlatılamadı: { $error }
record-not-recording = Şu anda kayıt yapılmıyor
record-silent = Mikrofon yalnızca sessizlik kaydettiği için ses saklanmadı. Sistemin uygulamalara mikrofon erişimi verdiğini (Windows: Ayarlar → Gizlilik ve güvenlik → Mikrofon), mikrofonun sessize alınmadığını ve doğru mikrofonu seçtiğinizi kontrol edin.
record-not-levelled = Ses, düzeyi dengelenmeden kaydedildiği hâliyle saklandı: { $error }. Klonların sesi kısık çıkabilir. Mikrofona daha yakın konuşarak yeniden kaydedin veya ses kartındaki düzey dengeleme seçeneğini kullanın.
voices-not-file-list = { $page }: dosya listesi değil: { $error }
voices-list-endless = { $page }: veri kümesinin dosya listesi sona ermiyor
voices-too-large = { $url }: belirlenen { $size } bayt sınırı aşıldı
voices-size-mismatch = { $url }: { $got } bayt alındı, beklenen { $size } bayt
voices-fetch-failed = İndirme başarısız oldu ({ $tries } deneme): { $error }. Ağ bağlantısını kontrol edip düğmeye yeniden basın. İndirme kaldığı yerden devam eder.
cloud-no-model = { $provider } seçildi ancak seslendirme modeli seçilmedi. Proje ayarlarından bir model seçin.
voices-sha-mismatch = { $url }: SHA-256 değeri { $got }, beklenen { $want } değeriyle eşleşmiyor
voices-bad-name = geçersiz ad
voices-not-in-dataset = { $dataset } veri kümesinde { $name } sesi yok
voices-bad-size = { $name }: katalogdaki boyut geçersiz
voices-no-sha = { $name }: katalogda SHA-256 değeri yok
voices-pack-downloading = ses paketi indiriliyor
voices-pack-unpacking = arşivden çıkarılıyor
voices-open-zip = ZIP dosyası açılamadı: { $error }
voices-create-file = { $name } oluşturulamadı: { $error }
voices-unpack-file = { $name } arşivden çıkarılamadı: { $error }
voices-pack-done = tamamlandı: { $count } { $count ->
    [one] dosya
   *[other] dosya
}
voices-pack-taken = { $app } uygulamasından { $count } { $count ->
    [one] dosya
   *[other] dosya
} alındı

url-no-fetch = { $id } kimlikli indirme yok
url-stopped = durduruldu
url-already-downloading = bu bağlantıdan zaten indiriliyor: { $id }
url-probe-not-json = yt-dlp -J yanıtı JSON değil: { $error }; { $stderr }
url-interrupted = stüdyo kapanınca indirme durdu; indirilen kısım kendi klasöründe, indirme kaldığı yerden devam edecek
url-not-a-link = “{ $url }” bir bağlantı değil: { $error }
url-not-http = “{ $url }” bir http(s) bağlantısı değil
url-bad-subs-lang = “{ $lang }” bir altyazı dil kodu değil
url-cookies-not-file = { $path } en fazla 1 MB boyutunda bir cookies.txt dosyası değil
url-cookies-empty-or-large = cookies.txt boş veya 1 MB boyutunu aşıyor
url-thread-failed = indirme iş parçacığı başlatılamadı: { $error }
url-cookies-gone = bu indirmenin klasöründe cookies.txt artık yok; indirmeyi çerezlerle yeniden başlatın
url-disk-space = yaklaşık { $need } MB gerekiyor, boş alan { $free } MB
url-no-subs = videoda “{ $lang }” dilinde elle hazırlanmış altyazı yok (mevcut diller: { $have })
url-no-subs-none = videoda “{ $lang }” dilinde elle hazırlanmış altyazı yok (hiçbir dilde yok)
url-no-media-file = yt-dlp tamamlandı ancak { $path } klasöründe video dosyası yok: { $stderr }
url-subs-failed = “{ $lang }” dilindeki altyazılar indirilemedi ({ $code }): { $error }
url-ytdlp-start = yt-dlp başlatılamadı: { $error }
url-ytdlp-wait = yt-dlp beklenirken hata oluştu: { $error }
url-still-downloading = { $id } hâlâ indiriliyor
url-cancelled-removed = { $id } iptal edildi ve indirilen kısım silindi; yeni bir indirme başlatın
url-still-stopping = { $id } hâlâ durduruluyor; birkaç saniye sonra yeniden deneyin
url-cancel-first = { $id } hâlâ indiriliyor; önce indirmeyi iptal edin
url-no-subs-file = yt-dlp tamamlandı ancak { $path } klasöründe altyazı dosyası yok: { $stderr }
url-no-parent = { $path } için üst klasör yok
url-subs-empty = { $path } altyazı dosyasında hiç satır yok
url-ytdlp-missing = ytdlp bileşeni indirilmedi
url-bad-quality = “{ $quality }” geçersiz kalite değeri: best, 1080, 720, 480 veya audio kullanın

ytdlp-update-missing = yt-dlp { $version } güncellemesi ({ $path }) eksik; sabitlenen { $pinned } sürümü çalıştırılıyor
ytdlp-http-client = HTTP istemcisi: { $error }
ytdlp-tag-not-version = yt-dlp yayınının “{ $tag }” etiketi geçerli bir sürüm numarası değil
ytdlp-no-checksum = { $url } adresinde { $file } yok
ytdlp-new-says = yeni yt-dlp { $tag } sürümünü “{ $said }” olarak bildiriyor; { $current } korunuyor
ytdlp-new-failed = yeni yt-dlp { $tag } başlatılamadı: { $error }; { $current } korunuyor
ytdlp-too-large = { $url }: { $limit } bayttan büyük
ytdlp-sha-mismatch = { $url }: SHA-256 değeri { $got }, SHA2-256SUMS içindeki { $want } değeriyle eşleşmiyor
ytdlp-exit-code = çıkış kodu { $code }: { $stderr }
ytdlp-component-missing = ytdlp bileşeni (yt-dlp ve deno) indirilmedi
ytdlp-no-ffmpeg = ffmpeg bulunamadı: ffmpeg bileşeni yok, PATH içinde de ffmpeg.exe yok
ytdlp-start = { $program } başlatılamadı: { $error }
ytdlp-timeout = yt-dlp { $seconds } saniye içinde yanıt vermedi: { $stderr }
ytdlp-playlist = bağlantı tek bir videoya değil, bir oynatma listesine veya kanala ait ({ $count } { $count ->
    [one] video
   *[other] video
})
ytdlp-redirect-only = bağlantının kendisinde video yok, yalnızca başka bir bağlantıya yönlendiriyor
ytdlp-live = canlı yayın ({ $status })
ytdlp-thumbnail-not-image = küçük resim bir görüntü dosyası değil ({ $mime })
ytdlp-thumbnail-too-large = küçük resim 4 MB sınırını aşıyor
ytdlp-failed-silently = yt-dlp hata iletisi vermeden başarısız oldu

render-input = girdi { $width }×{ $height } süre={ $duration } sn
render-nodub-original = nodub: özgün ses kanalı
render-done-audio = tamamlandı (yalnızca ses) → { $path }
render-building-ass = ASS dosyası oluşturuluyor (başlıklar + dublaj altyazıları)
render-burning = altyazılar görüntüye gömülüyor ve bulanıklaştırma uygulanıyor (ffmpeg + libass, NVENC)
render-burn-off = altyazılar ve başlıklar kapalı (subs.burn=off)
render-encode-cpu-mode = stüdyo işlemcide çalıştığı için video da işlemcide kodlanıyor (x264); bu işlem ekran kartına göre daha yavaş
render-encode-cpu-driver = NVIDIA sürücüsü ({ $have }), ekran kartında kodlama için gereken { $need } sürümünden eski. Video işlemcide (x264) daha yavaş kodlanıyor. Ekran kartında kodlamak için sürücüyü NVIDIA sitesinden güncelleyin
render-muxing = video ve ses birleştiriliyor
render-track-dub = { $lang } (dublaj)
render-track-original = { $lang } (özgün)
render-two-tracks = iki ses kanalı: { $dub } + { $original } → { $container }
render-multitrack-failed = birden fazla ses kanalı birleştirilemedi ({ $error }) → tek kanal
render-subtitle-tracks = MKV kanalları olarak altyazılar: { $tracks }
render-subtitle-tracks-failed = altyazılar MKV kanalı olarak eklenemedi: { $error }
render-mp4-companion-failed = ek MP4 dosyası oluşturulamadı ({ $error }); oynatıcı MKV dosyasını açacak (VLC ile çalışır)
render-done = tamamlandı → { $path }
render-dub-audio-done = dublaj sesi hazır
render-synth-thread-ended = sentez iş parçacığı sonuç vermeden sona erdi
render-synth-timeout = { $engine }: sentez { $seconds } saniyeyi aştığı için zaman aşımına uğradı ve iptal edildi; motor serbest
render-engine-stuck = { $engine }: { $seconds } saniyeden uzun süredir sentez iptal edilemiyor; çıktı oluşturma durduruldu (motor DLL içinde takıldı)
render-higgs-gpu-old = Yerel Higgs sesi { $card } ile çalışamaz. Turing veya daha yeni bir NVIDIA kartı gerekir (hesaplama yeteneği { $min }, GTX 16 ve RTX 20 veya üzeri). “Google · doğrudan” veya “OpenRouter” sesini seçin.
render-higgs-driver-old = Yerel Higgs sesi için NVIDIA sürücüsünün { $min } veya daha yeni bir sürümü gerekir. Mevcut sürüm daha eski: { $card }. Sürücüyü güncelleyin veya “Google · doğrudan” ya da “OpenRouter” sesini seçin.
render-higgs-no-gpu = Yerel Higgs sesi için CUDA destekli bir NVIDIA kartı gerekiyor ancak bulunamadı ({ $card }). “Google · doğrudan” veya “OpenRouter” sesini seçin.
render-higgs-model-missing = Higgs Audio v3 indirilmedi ({ $path }). Ayarlar → Modeller → Seslendirme bölümünden indirin.
render-defect-runaway = durmadan konuşma
render-defect-cutoff = yarıda kesilme
render-defect-silence = sessizlik
render-defect-hum = uğultu
render-recognition-no-answer = konuşma tanıma yanıt vermedi
render-second-pass-overflow = ikinci seslendirme turunda kısaltma istendi ancak bu turda kısaltma kapalı
render-no-translated-lines = çevrilmiş satır yok → dublaj sessiz, özgün kanal korunuyor
render-takes-of-removed-lines = silinen satırların kayıt geçmişleri temizlendi: { $count }
render-extracting-audio = ses çıkarılıyor (ffmpeg 44,1 kHz stereo)
render-separator-missing = ayrıştırma motoru bulunamadı → arka plan sesi yok (keep_music kapalı)
render-ref-from-mix = klonlama örneği ayrıştırılmamış miksten alındı; özgün arka plan sesi de duyuluyor
render-emotion-ref-failed = kesit { $segment }: duygu örneği kesilemedi ({ $error }); konuşmacının kimlik örneği kullanılıyor
render-cloud-voices = konuşmacıya göre bulut sesleri: { $voices }
render-synth-keys-reset = { $error }; sentez anahtarları sıfırlanıyor
render-synthesizing = toplam { $total } { $total ->
    [one] kesit
   *[other] kesit
} içinde sentezlenen: { $count }
render-voicing-cached = seslendirme önbellekten alındı: { $count } { $count ->
    [one] kesit
   *[other] kesit
}
render-cloud-tts-parallel = bulutta seslendirme: { $count } { $count ->
    [one] kesit
   *[other] kesit
}, { $threads } paralel iş parçacığı
render-cloud-tts-ready = bulutta seslendirme: ön sentez hazır ({ $count } { $count ->
    [one] kesit
   *[other] kesit
})
render-takes-quarantined = { $error }; { $line } numaralı satırın kayıt geçmişi { $path } konumuna ayrıldı ve yeni bir geçmiş başlatıldı
render-pinned-take = satır { $line }: sabitlenmiş kayıt çalınacak; yeni seslendirme bunun yerini almayacak
render-take-unpinned = satır { $line }: metin değiştiği için kaydın sabitlemesi kaldırıldı
render-selected-take = satır { $line }: seçilen { $take } kaydı çalınacak; yeni seslendirme bunun yerini almayacak
render-write-cloud-segment = buluttan gelen seg{ $line } yazılamadı: { $error }
render-cloud-tts-failed = ⚠ kesit { $line }: bulutta seslendirme başarısız oldu ({ $error }); özgün ses korunuyor
render-loading-higgs = Higgs yükleniyor
render-failures-kept-generated = ⚠ kesit { $line }: { $attempts } sentez denemesi başarısız oldu ({ $error }); üretilen seslendirme kullanılıyor (aralık { $range } dB)
render-failures-kept-original = ⚠ kesit { $line }: { $attempts } sentez denemesi başarısız oldu veya zaman aşımına uğradı ({ $error }); özgün satır korunuyor
render-regenerating = kesit { $line }: { $error }; yeniden üretiliyor ({ $attempt }/{ $attempts })
render-defects-kept-generated = ⚠ kesit { $line }: { $attempts } denemenin tamamında kusur var ({ $defect }); üretilen seslendirme kullanılıyor (aralık { $range } dB)
render-silent-kept-original = ⚠ kesit { $line }: { $attempts } denemede de ses çıkmadı; özgün ses kullanılıyor
render-retry-alt-ref = başka bir referans
render-retry-temperature = daha yüksek sıcaklık
render-defect-regenerating = kesit { $line }: sentez kusuru ({ $defect }); yeniden üretiliyor ({ $via } { $attempt }/{ $attempts })
render-write-segment = seg{ $line } yazılamadı: { $error }
render-too-many-artifacts = TTS: çok fazla uğultu var (art arda { $in_a_row }, toplam { $retries } tekrar); yeniden üretmek işe yaramıyor. Sorun muhtemelen yapılandırmada (model/VRAM) veya referans ses örneklerinde. İşlem { $line } numaralı kesitte durduruldu.
render-multi-take = kesit { $line }: birden çok kayıt arasından ayrılan süreye en yakın olanı seçildi (fark { $deviation } sn)
render-stretch-over-cap = kesit { $line }: { $slot } saniyeye sığması için x{ $needed } hız gerekiyor, sınır x{ $cap }; metin normalden hızlı okunuyor
render-lead-into-silence = sessizlikten yararlanıldı: hızlandırmak yerine { $lines } { $lines ->
    [one] satır
   *[other] satır
} toplam { $seconds } sn erken başlatıldı
render-silence-trimmed = TTS sessizliği kırpıldı: { $lines } { $lines ->
    [one] satır
   *[other] satır
} üzerinden { $seconds } sn çıkarıldı (bunun { $pauses } saniyesi duraklamaydı); { $into_cap } { $into_cap ->
    [one] satır
   *[other] satır
} için gereken hızlandırma sınırın altına indi
render-fit-summary = süreye sığdırma: { $over }/{ $total } kesit sınırı aşıyor (%{ $share })
render-fit-summary-drift = süreye sığdırma: { $over }/{ $total } kesit sınırı aşıyor (%{ $share }), yeniden eşzamanlanan: { $drift }
render-qc-start = kalite kontrolü: { $count } { $count ->
    [one] satır
   *[other] satır
} yazıya dökülerek denetleniyor
render-qc-unheard = kalite kontrolü: { $count }/{ $total } satır denetlenemedi; konuşma tanıma başarısız oldu: { $reason }
render-qc-mismatch = kalite kontrolü: { $count } { $count ->
    [one] satır
   *[other] satır
} çeviriyle uyuşmuyor; yeniden sentezleniyor
render-qc-resynthesized = kalite kontrolü: { $line } numaralı kesit yeniden sentezlendi (deneme { $attempt })
render-qc-unconfirmed = ⚠ kalite kontrolü: { $line } numaralı kesit (“{ $text }”) doğrulanamadı; satırı kendiniz kontrol edin
render-qc-kept-mismatch = ⚠ kalite kontrolü: { $line } numaralı kesit çeviriyle uyuşmuyor; üretilen seslendirme korunuyor
render-qc-resynth-unheard = kalite kontrolü: yeniden sentezlenen { $count } { $count ->
    [one] satır
   *[other] satır
} denetlenemedi; konuşma tanıma başarısız oldu: { $reason }
render-qc-summary = kalite kontrolü sonucu: { $fixed }/{ $total } düzeltildi, { $flagged } hâlâ işaretli, { $unheard } denetlenmedi
render-qc-all-confirmed = kalite kontrolü: tüm satırlar yazıya dökülerek doğrulandı ✓
render-qc-rest-confirmed = kalite kontrolü: diğer satırlar yazıya dökülerek doğrulandı
render-laying-out = dublaj zaman çizelgesine yerleştiriliyor
render-peak-limiter = tepe sınırlayıcı: { $lines } { $lines ->
    [one] satır
   *[other] satır
} içinde { $ceiling } eşiğini aşan { $samples } örneğin düzeyi kırpılma olmadan düşürüldü
render-tempo-fit = tüm kanal için tempo ayarı x{ $factor }
render-voiceover-envelope = üst ses: özgün ses çevirinin { $db } dB altında, duraklamalarda tam düzeyde (dinamik zarf, { $blocks } blok)
render-voiceover-flat = üst ses: ses zarfı kullanılamıyor → sabit düzeyde kısma
render-mix-no-ducking = miks: enstrümantal kanal + dublaj vokalleri (otomatik kısma kapalı, arka plan tam düzeyde)
render-mix-ducking = miks: enstrümantal kanal + dublaj vokalleri (otomatik kısma açık, zarf, { $blocks } blok)
render-mix-sidechain = ses zarfı kullanılamıyor → yan zincirle otomatik kısma
render-mix-plain = yan zincir kullanılamıyor → basit miks
render-loudness-off = ses düzeyi dengeleme kapalı: miks olduğu gibi bırakılıyor
render-loudness-normalizing = algılanan ses düzeyi normalleştiriliyor (EBU R128, gerçek tepe)
render-loudnorm-skipped = loudnorm atlandı ({ $error })
render-track-gain = kanal kazancı { $db } dB
render-dub-timings-not-written = altyazılar için dublaj zamanları yazılmadı: yerleşim ({ $lines } satır, { $spans } aralık) kesitlerle ({ $segments }) uyuşmadı; altyazılar özgün zamanlamayı izleyecek
render-dub-timing-mismatch = dublaj zamanlaması: sentez görünümündeki { $line } numaralı satır projenin #{ $index } kesitiyle uyuşmuyor
render-word-timings = altyazı sözcük zamanları: dublajdan { $count } { $count ->
    [one] satır
   *[other] satır
} tanınıyor
render-refs-unchecked = referans kontrolü: { $count } { $count ->
    [one] aday
   *[other] aday
} denetlenmeden kabul edildi; konuşma tanıma başarısız oldu: { $error }
render-refs-all-failed = ⚠ konuşmacı { $speaker }: hiçbir referans adayı kontrolden geçmedi (duyulan: “{ $heard }”); en yüksek puanlı aday seçiliyor
render-speaker-ref-failed = konuşmacı { $speaker } için referans: { $error }
render-speaker-ref = konuşmacı { $speaker } için referans: “{ $text }” ({ $seconds } sn, { $candidates } { $candidates ->
    [one] aday
   *[other] aday
}, kontrol başarılı)
render-speaker-ref-unchecked = konuşmacı { $speaker } için referans: “{ $text }” ({ $seconds } sn, { $candidates } { $candidates ->
    [one] aday
   *[other] aday
}, kontrol ⚠ başarısız)

setup-comp-higgs-purpose = Metni seslendirir, kısa bir örnekten ses klonlar ve duyguyu aktarır
setup-comp-higgs-engine-name = Seslendirme ve konuşma tanıma motoru (audio.cpp)
setup-comp-higgs-engine-purpose = Seslendirme için Higgs, konuşma tanıma için CrisperWhisper ve Nemotron 3.5 modellerini çalıştıran program
setup-comp-audiocpp-build-name = audio.cpp motoru: { $build } derlemesi
setup-comp-audiocpp-build-purpose = Başka bir aygıt için derlenen motor. Ayarlar → Modeller bölümünde seslendirme veya tanıma için o aygıt seçildiğinde indirilir
setup-comp-gemma-purpose = Yönetmen: verilen konuda podcast metni yazar ve kitaptaki karakterlere ses atar
setup-comp-gemma-q5-0-purpose = Senaryo asistanı, q4_0 sürümünden daha isabetli
setup-comp-gemma-q6-k-purpose = Senaryo asistanı, daha da isabetli
setup-comp-gemma-q8-0-purpose = Senaryo asistanı, en isabetli ve en fazla kaynak gerektiren sürüm
setup-comp-parakeet-purpose = Her sözcüğün zamanını belirleyerek konuşmayı tanır. Kayıtları dinleyerek denetlemek ve yazıya dökmek için kullanılır
setup-comp-higgs-q6-k-purpose = Seslendirme — Q8_0 sürümünden daha hafif
setup-comp-higgs-q4-k-m-purpose = Seslendirme — en hafif sürüm
setup-comp-sortformer-name = Kim konuşuyor? (en fazla 8 ses)
setup-comp-sortformer-purpose = Kayıtta kimin konuştuğunu ayırt eder
setup-comp-roformer-purpose = İnsan sesini müzikten ayırır; ses örneklerini ve tanıma öncesinde kayıtları temizler
setup-comp-roformer-q5-purpose = Ses ayrıştırma — Q8_0 sürümünden daha hafif
setup-comp-roformer-q4-purpose = Ses ayrıştırma — en hafif sürüm
setup-comp-wespeaker-name = Ses benzerliği (WeSpeaker)
setup-comp-wespeaker-purpose = Seslendirmeyi denetlemek için üretilen sesin referans sese ne kadar benzediğini ölçer
setup-comp-voice-gate-name = Ses filtresi (ReDimNet2-B3)
setup-comp-voice-gate-purpose = Canlı modda sohbetin yalnızca siz konuştuğunuzda başlaması için sesinizi tanır
setup-comp-wake-word-name = Uyandırma sözcüğü (PhoneticXeus)
setup-comp-wake-word-purpose = Belirlediğiniz ifadeyle herhangi bir dilde Canlı modu etkinleştiren evrensel konuşma sesi tanıyıcısı
setup-comp-smart-turn-name = İfade sonu (Smart Turn v3.2)
setup-comp-smart-turn-purpose = Canlı modda yalnızca durakladığınızı mı yoksa sözünüzü bitirdiğinizi mi anlar
live-turn-failed = Smart Turn yanıt vermedi, bu ifadenin sonu duraklamaya göre belirlendi: { $error }
live-turn-downloading = Smart Turn indiriliyor (32 MB). İndirme bitene kadar ifadelerinizin sonu duraklamalara göre belirlenecek.
setup-comp-ruaccent-purpose = Rusça metne vurgu işaretleri ve ё harfini ekler, yazılışı aynı olan sözcükleri bağlama göre ayırt eder
setup-comp-ruaccent-omograph-big-name = Büyük RUAccent eş yazımlı sözcük modeli
setup-comp-ruaccent-omograph-big-purpose = Eş yazımlı sözcükleri (замо́к/за́мок, мука́/му́ка) anlama göre okuyan int8 biçimindeki RUAccent big_poetry modeli. Yerleşik tiny2 modelinden daha isabetlidir (33 test cümlesinde 24 yerine 29 doğru yanıt). İndirildiğinde tiny2 yerine kullanılır
setup-comp-silero-vad-name = Silero VAD v6.2
setup-comp-silero-vad-purpose = Kayıttaki konuşmayı bulur. Böylece uzun kayıtlar tanıma için sözcüklerin ortasından değil, duraklamalardan bölünür (1,2 MB)
setup-comp-langid-purpose = Dil seçimi Otomatik olduğunda kaydın dilini belirleyerek o dili destekleyen bir modelle tanınmasını sağlar (107 dil)
setup-comp-dpdfnet-name = DPDFNet gürültü bastırma
setup-comp-dpdfnet-purpose = Referans seslerden ve kayıtlardan gürültüyü giderir. Konuşmanın doğallığını korumak için etki düzeyi ayarlanabilir (10,5 MB)
denoise-missing = DPDFNet gürültü bastırma modeli indirilmedi. Ayarlar → Modeller bölümünden indirin.
setup-comp-bsroformer-engine-name = Ses ayrıştırma motoru (NVIDIA)
setup-comp-bsroformer-engine-purpose = İnsan sesini ekran kartında ayrıştıran program
setup-comp-bsroformer-engine-cpu-name = Ses ayrıştırma motoru (işlemci)
setup-comp-bsroformer-engine-cpu-purpose = NVIDIA kartı olmayan bilgisayarlar için işlemcide çalışır, daha yavaştır
setup-comp-llama-name = Asistan sunucusu (llama.cpp)
setup-comp-llama-purpose = Senaryo asistanı için Gemma modelini çalıştıran program
setup-llama-vulkan-glibc = Asistan ekran kartında Vulkan üzerinden çalışıyor: llama.cpp CUDA derlemesi glibc { $need } veya daha yeni bir sürüm gerektiriyor, bu sistemde glibc { $glibc } var
setup-comp-onnxruntime-purpose = Konuşma ve konuşmacı tanıma için gereklidir
setup-comp-onnxruntime-gpu-purpose = Konuşma ve konuşmacı tanımanın işlemci yerine ekran kartında çalışmasını sağlar
setup-comp-ffmpeg-purpose = Ses ve video okur ve yazar
setup-comp-ytdlp-name = Bağlantıdan indirme (yt-dlp + deno)
setup-comp-ytdlp-purpose = Bağlantıdan kayıt indirir (YouTube ve yt-dlp tarafından desteklenen diğer siteler)
setup-comp-cuda-runtime-purpose = Motorların ekran kartında kullandığı NVIDIA kitaplıkları. Ayrıca CUDA kurulması gerekmez
setup-comp-cudnn-purpose = Ekran kartında konuşma ve konuşmacı tanıma için gereklidir
setup-comp-vcruntime-purpose = Motorlar için Windows sistem kitaplıkları (dâhil)
setup-comp-nvidia-driver-name = NVIDIA sürücüsü
setup-comp-nvidia-driver-purpose = Ekran kartında çalışmak için gereklidir. Uygulama tarafından yüklenmez, NVIDIA sitesinden kurulmalıdır

setup-http-status = { $url }: durum { $status }
setup-write = yazma hatası: { $error }
setup-not-zip = ZIP dosyası değil: { $error }
setup-zip-entry = ZIP girdisi: { $error }
setup-open = { $path } açılamadı: { $error }
setup-verifying = { $file } dosyasının SHA-256 değeri doğrulanıyor…
setup-install-record = kurulum kaydı: { $error }
setup-disk-space = yeterli alan yok: { $need } GB gerekiyor, boş alan { $free } GB ({ $path })
setup-unknown-component = { $id } bileşeni yok
setup-not-removable = { $id } uygulama tarafından yüklenen bir bileşen değil
setup-component-busy = bileşen şu anda indiriliyor; indirmeyi duraklatın
setup-paused = indirme duraklatıldı
setup-rate-limited = { $url }: sunucu { $minutes } dakikadır { $status } yanıtını veriyor
setup-proxy-scheme = vekil sunucu { $proxy }: { $scheme } şeması indirmeye uygun değil (http, https, socks4, socks5)
setup-proxy-no-host = vekil sunucu { $proxy }: ana makine yok
setup-proxy-no-port = vekil sunucu { $proxy }: bağlantı noktası yok
setup-proxy-credentials = vekil sunucu { $proxy }: model indirme aracı (ureq) bu kullanıcı adını veya parolayı vekil sunucuya iletemiyor. Bilgilerde / ? #, boşluk, ASCII dışı karakter veya SOCKS5 için parolada iki nokta var. Bulut istekleri bu sunucu üzerinden çalışır ancak indirme için bu karakterleri içermeyen bir parola gerekir
setup-start-failed = { $url }: { $retries } denemede başlatılamadı: { $error }
setup-chunk-manifest = parça bildirimi: { $error }
setup-range-incomplete = eksik aralık: { $got }/{ $want } bayt
setup-range-failed = { $start }-{ $end } aralığı, { $retries } denemeden sonra: { $error }
setup-range-status = { $start }-{ $end } aralığı: durum { $status } (206 bekleniyordu)
setup-range-read = aralık okunamadı: { $error }
setup-create = { $path } oluşturulamadı: { $error }
setup-read = okuma hatası: { $error }
setup-download-failed = { $url }, { $retries } denemeden sonra: { $error }
setup-size-mismatch = { $file }: { $got } bayt indirildi, beklenen { $want } bayt; dosya silindi, bir sonraki denemede baştan indirilecek
setup-hash-mismatch = { $file }: SHA-256 değeri { $got }, beklenen { $want } değeriyle eşleşmiyor; dosya silindi, bir sonraki denemede baştan indirilecek
setup-unpacking = { $file } arşivden çıkarılıyor…
setup-rename = { $path } yeniden adlandırılamadı: { $error }
setup-waiting-other = Aynı bileşenlerin diğer indirme işleminin bitmesi bekleniyor…
setup-delete = { $path } silinemedi: { $error }
setup-downloading = Modeller indiriliyor…
setup-taken-from = { $file } indirilmek yerine { $app } uygulamasından alındı
setup-source-changed = { $url }: sunucu { $got } bayt sunuyor, beklenen { $want } bayt; kaynak değişti
setup-manifest-write = bildirim dosyası { $path }: { $error }
setup-archive-no-files = { $path } arşivinde gerekli dosyaların hiçbiri yok
setup-wheel-not-zip = wheel dosyası ZIP biçiminde değil: { $error }
setup-wheel-entry = wheel girdisi: { $error }
setup-archive-no-dll = { $path } arşivinde kitaplık yok
setup-unpack = { $path } arşivden çıkarılamadı: { $error }
setup-finalize = { $path } için işlem tamamlanamadı: { $error }

post-analyze-bad-vo-gain = vo_gain: dB cinsinden bir sayı bekleniyordu, gelen değer: { $value }
post-analyze-bad-flag = { $name }: 0 veya 1 bekleniyordu, gelen değer: { $value }
post-analyze-bad-container = container: mp4 veya mkv bekleniyordu, gelen değer: { $value }
post-analyze-bad-voice-slots = voice_slots: {"{"}male:[…], female:[…]{"}"} biçiminde bir nesne bekleniyordu
post-analyze-edit-failed = analiz sonrası ayar { $edit }: { $error }

glossary-over-limit = terim sözlüğündeki { $total } madde, { $max } sınırını aşıyor
glossary-empty-term = { $entry } numaralı maddede terim yok
glossary-field-too-long = madde { $entry } (“{ $term }”): bir alan { $max } karakterden uzun
glossary-duplicate = “{ $term }” terimi iki kez girilmiş (maddeler: { $first } ve { $second })
glossary-tsv-keep = satır { $line }: keep değeri “{ $value }”, 1 veya 0 bekleniyordu
glossary-tsv-empty-term = { $line } numaralı satırda terim yok
glossary-one-of = entries veya TSV gönderin, ikisini birden göndermeyin
glossary-nothing = kaydedilecek bir şey yok: ne madde ne de TSV var
llm-spawn-failed = llama-server başlatılamadı: { $error }
llm-gguf-missing = GGUF modeli bulunamadı ({ $path })
llm-log-file = llama-server günlüğü { $path }: { $error }
llm-exited-early = llama-server hazır olmadan kapandı ({ $status }); stderr: { $stderr }
llm-not-ready = llama-server { $secs } saniye içinde hazır olmadı (bağlantı noktası { $port }); stderr: { $stderr }
llm-no-gpu-device = Yerel Gemma için ekran kartı gerekiyor ancak llama.cpp derlemesi kart algılamadı ({ $detail }). Ayarlar → Modeller bölümünde senaryo asistanı için yerel sunucu, OpenRouter veya ajan seçin ya da ekran kartı sürücüsünü kontrol edin.
llm-http = modele gönderilen istek başarısız oldu: { $error }
llm-api = model API’si: { $error }
llm-unreachable = { $host } adresine bağlanılamadı: internet bağlantısını kontrol edin veya Ayarlar → Ağ bölümünde bir vekil sunucu belirleyin ({ $error })
llm-rejected = model API’si isteği reddetti ({ $status }): { $body }
llm-empty-answer = { $model } modeli boş yanıt verdi (neden belirtilmedi)
llm-empty-answer-reason = { $model } modeli boş yanıt verdi (finish_reason={ $reason })
llm-cut-short = { $model } modeli { $max_tokens } { $max_tokens ->
    [one] belirteç
   *[other] belirteç
} sınırına ulaştı (finish_reason=length): yanıt eksik. Muhtemelen bütçeyi akıl yürütmeye harcıyor; zorunlu düşünme aşaması olmayan bir model seçin
llm-prompt-cut = sunucu { $chars } { $chars ->
    [one] karakter
   *[other] karakter
} uzunluğundaki isteğin yalnızca { $read } { $read ->
    [one] belirteç
   *[other] belirteç
} kadarını okudu ve başlangıcını attı. Bağlam çok küçük: Ollama’da num_ctx veya LM Studio’da modelin Context Length değerini artırın
asr-engine = konuşma tanıma: { $error }
asr-wav-read = { $path } WAV dosyası okunamadı: { $error }
asr-resample = yeniden örnekleme: { $error }
asr-speaker-count = konuşmacı sayısı 1 ile { $max } arasında olmalıdır
speakers-embedding = konuşmacı { $speaker } için ses: { $error }
speakers-no-sample = konuşmacı { $speaker }: sesi eşleştirmek için en az 0,3 saniyelik bir konuşma parçası yok
speakers-too-many-voices = { $given } { $given ->
    [one] konuşmacı
   *[other] konuşmacı
} belirtildi ancak parçada { $found } { $found ->
    [one] farklı ses
   *[other] farklı ses
} var; seslere göre güvenilir bir birleştirme yapılamadı
speakers-bad-embedding = ses modeli boş veya geçersiz ses özellikleri döndürdü
speakers-dimension-changed = ses özelliklerinin boyutu değişti
speakers-more-voices = parçadaki farklı ses sayısı belirtilen konuşmacı sayısından fazla
speakers-unmatched = parçadaki sesler belirtilen konuşmacı sayısıyla güvenilir biçimde eşleştirilemedi
translate-format-json = çeviri: model şemaya uygun bir JSON nesnesiyle yanıt veriyor ({ $model })
translate-format-json-probe = çeviri: JSON şemasına uygun yanıtlar deneniyor ({ $model }); reddedilirse numaralı satırlar kullanılacak
translate-format-numbered = çeviri: numaralı satırlar kullanılıyor; { $model } modeli OpenRouter kataloğunda structured_outputs desteği bildirmiyor
translate-schema-ignored = çeviri: { $model } JSON şemasını kabul etti ancak numaralı satırlarla yanıt verdi; bundan sonra numaralı satırlar kullanılacak
translate-schema-ignored-server = çeviri: sunucu JSON şemasını kabul etti ancak numaralı satırlarla yanıt verdi; bundan sonra numaralı satırlar kullanılacak
translate-schema-refused = çeviri: { $model } JSON şemasına uygun yanıt vermeyi reddetti ({ $status }: { $body }); bundan sonra numaralı satırlar kullanılacak
translate-schema-refused-server = çeviri: sunucu JSON şemasına uygun yanıt vermeyi reddetti ({ $status }: { $body }); bundan sonra numaralı satırlar kullanılacak
translate-line-flawed = çeviri: { $line } numaralı satırın çevirisi şu notla korunuyor: { $reason }
translate-line-failed = çeviri: { $line } numaralı satır çevrilmedi: { $reason }
translate-line-reason = { $line }: { $reason }
translate-lines-rejected = çeviri: toplam { $total } { $total ->
    [one] satır
   *[other] satır
} içinde kontrolden geçemeyen satır sayısı: { $bad } ({ $reasons })
translate-batch-stopped = çeviri: { $first }..{ $last } satır grubu çevrilemedi ({ $error }); çeviri durduruldu
translate-batch-failed = çeviri: { $first }..{ $last } satır grubu çevrilemedi ({ $error })
translate-layout-no-vision = kare düzeni: atlandı (görsel analiz modeli seçilmedi veya kullanılamıyor)
translate-layout-not-needed = kare düzeni: atlandı (altyazılar görüntüye gömülmeyecek, düzen gerekmiyor)
translate-layout = kare düzeni: sub_style={ $sub_style } titles={ $titles } brands={ $brands }
translate-layout-failed = kare düzeni: atlandı ({ $error })
translate-scene-failed = sahne bağlamı: atlandı ({ $error })
translate-scene-no-vision = sahne bağlamı: atlandı (görsel analiz modeli seçilmedi veya kullanılamıyor)
translate-audio-failed = ses bağlamı: atlandı ({ $error })
translate-context-trimmed = çeviri: { $chars } { $chars ->
    [one] karakter
   *[other] karakter
} uzunluğundaki bağlam bloğu { $budget } karaktere indirildi (n_ctx sınırı)
translate-names-skipped = çeviri: otomatik ad sözlüğü atlandı ({ $error })
translate-chunks = çeviri: { $lines } { $lines ->
    [one] satır
   *[other] satır
} → { $chunks } { $chunks ->
    [one] parça
   *[other] parça
} (sözlük: { $terms } { $terms ->
    [one] terim
   *[other] terim
}, { $names } { $names ->
    [one] ad
   *[other] ad
})
translate-pass-done = çeviri tamamlandı: { $translated } satır çevrildi ({ $flawed } satıra not eklendi), { $untranslated } satır kaynak dilde kaldı
glossary-pass = terim sözlüğü: model turu { $pass }/{ $passes }
glossary-schema-refused = terim sözlüğü: sunucu JSON şemasına uygun yanıt vermeyi reddetti ({ $status }); metin olarak JSON isteniyor
content-type-decided = içerik türü: { $decided ->
    [anime] animasyon
   *[other] gerçek çekim
} ({ $frames } kareden { $votes } { $votes ->
    [one] net yanıt
   *[other] net yanıt
})
line-missing = yanıtta yok
line-cut = yanıt belirteç sınırı nedeniyle kesildi
line-untranslated = hedef dilde değil
line-echo = kaynağı tekrarlıyor
line-too-short = çok kısa ({ $got } < { $min })
line-too-long = çok uzun ({ $got } > { $max })
line-loop = “{ $gram }” ifadesini durmadan tekrarlıyor
line-term-missing = sözlükteki “{ $term }” terimi eksik
line-gender = konuşmacı kendisinden diğer cinsiyette söz ediyor: “{ $form }”
line-latin = kaynak metindeki “{ $word }” sözcüğü çevrilmeden bırakılmış
translate-frame = video karesi çıkarılamadı: { $error }
translate-audio = ses bağlamı: { $error }
translate-empty = model { $lines } { $lines ->
    [one] satır
   *[other] satır
} içinden hiçbirini çevirmedi; son neden: { $reason }
translate-empty-no-reason = model { $lines } { $lines ->
    [one] satır
   *[other] satır
} içinden hiçbirini çevirmedi
translate-contract = modelin yanıtı: { $problem }
translate-contract-answer = modelin yanıtında sorun var: { $problem }; yanıt: { $answer }
answer-no-json-object = JSON nesnesi yok
answer-not-json = geçerli JSON değil ({ $error })
answer-no-terms = terimler listesi yok
remix-failed = yeniden düzenleme: { $error }
sep-engine-missing = ayrıştırma motoru bulunamadı ({ $path })
sep-model-missing = ayrıştırma modeli bulunamadı ({ $path })
sep-spawn = ayrıştırma motoru başlatılamadı: { $error }
sep-engine-failed = ayrıştırma motoru başarısız oldu (çıkış kodu { $code }): { $tail }
sep-fell-back-to-cpu = Ekran kartı için derlenen ses ayrıştırma motoru kart bulamadığı için işlemcide çalıştı ({ $why }). Ayarlar → Modeller bölümünde ses temizleme için “CPU” veya “Otomatik” seçin ya da ekran kartı sürücüsünü kontrol edin.
sep-engine-killed = ayrıştırma motoru çıkış kodu vermeden durduruldu: { $tail }
sep-no-output = ayrıştırma motoru vokal kanalı oluşturmadı ({ $path })
sep-audio-io = ayrıştırma sesi: { $error }
faces-model-missing = model bulunamadı ({ $path })
ffmpeg-exit = ffmpeg çıkış kodu { $code }: { $tail }
ffmpeg-killed = ffmpeg çıkış kodu vermeden durduruldu: { $tail }
onnx-runtime = ONNX çalışma zamanı: { $error }
onnx-runtime-load = ONNX çalışma zamanı { $file } yüklenemedi ({ $error }). Genellikle eski bir Microsoft Visual C++ çalışma zamanı başlatmayı engeller. Microsoft’tan güncel Visual C++ 2015–2022 Redistributable (x64) paketini yükleyip stüdyoyu yeniden başlatın
files-error = dosyalar: { $error }
model-no-outputs = model çıktı döndürmedi
faces-output-shape = { $model }: beklenmeyen model çıktısı şekli { $shape }
faces-output-count = { $model }: { $expected } model çıktısı bekleniyordu, { $got } çıktı alındı
faces-crop-size = yüz vektörü için 112x112 boyutunda hizalanmış bir kesit bekleniyordu, gelen boyut: { $width }×{ $height }
faces-sample-rate = ses klibi { $expected } Hz olmalı, mevcut hız { $got } Hz
faces-clip-too-short = ses klibi analiz için çok kısa
captions-write-ass = altyazı dosyası yazılamadı: { $error }
captions-filter-script = ffmpeg filtre betiği yazılamadı: { $error }
captions-ffmpeg-wait = ffmpeg beklenirken hata oluştu: { $error }
captions-ffmpeg-timeout = ffmpeg { $secs } saniye içinde tamamlanmadı ve durduruldu (yanıt vermiyordu): { $tail }
captions-burn-failed = altyazılar görüntüye gömülemedi: { $tail }
captions-nvenc-driver-old = NVIDIA sürücüsü ekran kartında video kodlamak (NVENC) için çok eski: { $need } veya daha yeni bir sürüm gerekiyor. Sürücüyü NVIDIA sitesinden güncelleyip çıktıyı yeniden oluşturun
captions-frame-failed = önizleme karesi oluşturulamadı: { $tail }
ocr-no-dictionary = metin tanıma modelinin karakter sözlüğü yok
ocr-internal = metin tanıma: iç hata ({ $error })
update-title = Speech Studio güncellemesi
quit-title = Speech Studio kapatılsın mı?
quit-running = Stüdyo hâlâ çalışıyor: { $n } görev sırada veya devam ediyor. Şimdi kapatırsanız görevler durur. Tamamlanan kayıtlar saklanır, kalanları daha sonra “Değişenleri seslendir” ile seslendirebilirsiniz.
quit-button-close = Kapat
quit-button-stay = Açık tut
update-open-page = { $version } sürümü yayımlandı. İndirme sayfası açılsın mı?
update-install-now = { $version } sürümü yayımlandı. Şimdi güncellensin mi? Uygulama yeniden başlatılacak.
update-button-open = Aç
update-button-install = Güncelle
update-button-later = Daha sonra
update-open-failed = { $url } açılamadı: { $error }
update-failed = Güncelleme yüklenemedi: { $error }

voice-missing = { $name } adlı bir ses yok.
voice-transcribing = { $name } sesinin referans metni tanınıyor…
voice-no-speech = { $name } kaydında konuşma tanınmadı. Kayıt sessiz olabilir veya yalnızca müzik içerebilir.
voice-clean-missing = Ses temizleme için vokal ayrıştırma motoru ve modeli gerekir. Ayarlar → Modeller → Ses temizleme bölümünden indirin veya sesi temizlemeden kullanın.
voice-cleaning = { $name } kaydından müzik ve gürültü temizleniyor…
voice-denoising = { $name } kaydından gürültü gideriliyor…
voice-design-missing = Qwen3-TTS VoiceDesign modeli indirilmedi. Ayarlar → Modeller bölümünden indirin.
voice-designing = Açıklamadan ses oluşturuluyor: { $n }/{ $total }
voice-design-gone = Bu adaylar artık mevcut değil. Sesi yeniden oluşturun.
voice-design-empty = Sesi tarif edin ve örnek bir metin yazın.
voice-transfer-language = Qwen3-TTS tarafından desteklenen bir hedef dil seçin.
voice-transfer-text = Harf veya rakam içeren, en fazla { $max } karakterlik bir örnek girin.
voice-transfer-model = Ayarlar → Modeller bölümünden seçili niceleme için Qwen3-TTS Base ses klonlama modelini yükleyin.
voice-transfer-preparing = Kaynak ses hazırlanıyor
voice-transfer-generating = Hedef dilde konuşma üretiliyor
voice-transfer-finishing = Ses oynatmaya hazırlanıyor
voice-transfer-gone = Bu önizleme artık kullanılamıyor. Yeniden oluşturun.
voice-transfer-name = En az bir harf veya rakam içeren bir ad girin.
voice-transfer-name-taken = “{ $name }” adlı bir ses zaten var. Başka bir ad seçin.
voice-design-name = Tasarlanan ses
setup-comp-qwen3-tts-design-name = Qwen3-TTS VoiceDesign (ses tasarımı)
setup-comp-qwen3-tts-design-purpose = Cinsiyet, yaş, tını ve konuşma tarzını tarif eden bir metinden birkaç ses adayı üretir. En iyisi kütüphanede referans olarak saklanır
voice-bad-audio = { $name } stüdyonun kabul ettiği bir ses dosyası değil. Desteklenen biçimler: WAV, MP3, FLAC, M4A veya OGG.
voice-default-name = Sesim
voice-lang-needs-whisper = { $name } kaydının dilini ({ $lang }) Parakeet desteklemiyor. Metni CrisperWhisper tanır. Ayarlar → Modeller → Konuşma tanıma bölümünden CrisperWhisper modelini indirin.
voice-no-words = { $name } için henüz sözcük zamanları yok. Önce referans metnini tanıtın.

tts-defective = Tüm denemelerde ses bozuk çıktı ({ $defects }). Başka bir ses, daha kısa bir metin veya daha düşük bir sıcaklık deneyin.
speech-block-silent = Bu blokta okunacak bir şey yok. Yalnızca duraklamalar ve işaretleme var.
speech-synth-block = Seslendirilen blok { $n }/{ $total }: { $text }
speech-synth-all-failed = Hiçbir blok seslendirilemedi: { $error }
speech-export-not-ready = { $count } blok dışa aktarmayı engelliyor: seslendirme yok veya güncel değil, kayıt dosyası kayıp ya da değişmiş veya kayıt ayrılan süreden uzun. Bu bloklar dışa aktarma kontrolünde listelenir.
speech-export-empty = Dışa aktarılacak bir şey yok. Tüm bloklar boş veya gizli.
speech-export-block = Bloklar birleştiriliyor: { $n }/{ $total }…
speech-export-loudness = Ses düzeyi hazır ayara göre dengeleniyor…
speech-name-template-same = “{ $template }” ad şablonu { $count } dosyanın tümüne aynı adı veriyor. {"{"}n{"}"} veya {"{"}chapter{"}"} ekleyin
speech-export-stems = Konuşmacılara göre ses kanalları: { $count }
speech-by-speaker = konuşmacıya göre
speech-untitled = Adsız
speech-narrator = Anlatıcı
speech-lines = Replikler
speech-no-project = { $pid } projesi yok.
media-loudnorm-silent = Kayıt sessiz, düzeyi ayarlanacak bir ses yok.
media-bad-format = { $format } dışa aktarma biçimi değil. WAV, FLAC, MP3, OGG veya M4A seçin.
speech-qc-block = Dinleyerek kontrol ediliyor: { $n }/{ $total }…
speech-qc-failed = Kontrolden geçmedi: “{ $heard }” olarak tanındı. Dinleyin, başka bir kayıt seçin veya yeniden seslendirin.
stress-model-missing = Rusça vurgu modeli henüz indirilmedi. Modeller bölümünden RUAccent modelini indirin
stress-failed = Vurgu işaretleri eklenemedi: { $detail }
dict-bad-id = Sözlük maddesinin kimliği boş veya yinelenmiş: { $id }
dict-bad-kind = Bilinmeyen sözlük maddesi türü: { $kind }
dict-empty-find = Sözlük maddesinde aranacak ifade yok
dict-bad-pattern = Sözlük maddesinin deseni bozuk: { $detail }
dict-import-unknown = { $name } bir Balabolka sözlüğü değil (.dic, .rex veya .bxd)
speech-engine-unknown = Bilinmeyen sentez motoru: { $engine }
speech-lang-unsupported = { $engine } motoru { $lang } dilini seslendiremiyor. Proje ayarlarında başka bir dil veya Otomatik seçeneğini belirleyin
speech-no-voice-blocks = Şu bloklara ses atanmadı ve kullanılan motor yalnızca kütüphanedeki seslerle çalışıyor: { $blocks }. Proje, konuşmacı veya blok için bir ses seçin.
speech-no-voice-library-empty = Şu bloklara ses atanmadı ve kullanılan motor yalnızca henüz boş olan kütüphanedeki seslerle çalışıyor: { $blocks }. Sesler sekmesinde dosyadan, kayıttan veya paketten bir ses ekleyin ya da kendi sesleri olan bir motor seçin.
speech-unknown-voice-blocks = Şu bloklara atanan ses ne kütüphanede ne de motorun kendi sesleri arasında bulunuyor (genellikle başka bir motorun yerleşik sesidir): { $blocks }. Proje, konuşmacı veya blok için bir ses seçin.
speechproj-not-a-package = Bu bir Speech Studio proje dosyası değil (.speechproj)
speechproj-bad-path = Proje dosyasında kendi klasörünün dışına çıkan bir yol var: { $path }
speechproj-bad-manifest = Proje dosyasının açıklaması bozuk: { $detail }
speechproj-too-new = Proje dosyası daha yeni bir Speech Studio sürümünde oluşturulmuş (biçim { $version }, uygulama { $app }). Stüdyoyu güncelleyin
speechproj-engine-missing = Proje için gereken { $engine } motoru bu stüdyoda yok
speechproj-asset-missing = Proje dosyasında { $path } eksik
speechproj-asset-damaged = Proje dosyasındaki { $path } bozuk (boyut veya SHA-256 eşleşmiyor)
speech-subs-empty = { $name } içinde zaman bilgisi olan satır bulunamadı (SRT, VTT ve ASS okunabilir)
book-unknown-format = { $name }: desteklenen kitap biçimleri EPUB, FB2, PDF, DOCX, HTML, MD ve TXT
book-empty = { $name } içinde metin bulunamadı
book-damaged = Kitap dosyası bozuk veya dosya adı içeriğiyle uyuşmuyor: { $detail }
speech-chapter-n = Bölüm { $n }
export-save-as = Farklı kaydet
speech-qc-unlike = Kayıttaki ses referans sese benzemiyor (benzerlik { $similarity }, en az 0,5 olmalı). Yeniden seslendirin veya referansı kontrol edin
listen-speaker-n = Konuşmacı { $n }
listen-no-source = projede kayıt yok
listen-whisper-missing = CrisperWhisper seçildi ancak yüklü değil. Ayarlar → Modeller bölümünden indirin
listen-live-downloading = Tanıma modeli indiriliyor. İndirme tamamlanınca canlı tanıma başlayacak
say-hushed = Kullanıcı pencereden konuşmayı durdurdu. Devam etmeden önce yeniden konuşmasını bekleyin
live-metrics-bad-range = Satır numarası değil: { $value }
say-no-floor = Şu anda kimse stüdyonun sözünü kesmiyor; kaldığınız yerden devam etmenizi gerektiren bir durum yok
echo-guard-no-owner = Sesinize göre yankı koruması için önce sesinizi kaydetmelisiniz (Ayarlar → Ses filtresi). O zamana kadar stüdyo kendi sesini yalnızca ses düzeyine ve söylediği sözcüklere göre ayırt eder
voice-gate-stale = Sesiniz eski bir sürümde kaydedildiği için kullanılmıyor. Yeniden kaydedin (Ayarlar → Ses filtresi). O zamana kadar ses filtresi tüm ifadeleri geçirir
say-mic-off = Mikrofon kapalı. Kullanıcı Canlı modda mikrofonu açtıktan sonra voice_listen onu duyabilir
mic-only-person = Mikrofonu yalnızca kullanıcı stüdyodaki mikrofon düğmesiyle açabilir
listen-gguf-missing = “{ $engine }” tanıma modeli indirilmedi. Ayarlar → Modeller bölümünden modeli ve transcribe.cpp motorunu indirin.
listen-gguf-lang = “{ $engine }” modeli “{ $lang }” dilini tanımıyor. Başka bir model veya CrisperWhisper seçin.
listen-separate-missing = ses ayrıştırma için Roformer motoru ve modeli gerekir. Ayarlar → Modeller bölümünden indirin
listen-diar-missing = konuşmacıları algılamak için konuşmacı ayrımı modeli gerekir. Ayarlar → Modeller bölümünden indirin veya konuşmacı sayısını bir olarak ayarlayın
listen-step-audio = Ses hazırlanıyor
listen-step-separate = İnsan sesi müzik ve gürültüden ayrılıyor
listen-step-diarize = Konuşmacılar belirleniyor
listen-step-asr = Konuşma tanınıyor
listen-step-langid = Kaydın dili: { $lang }
listen-step-asr-piece = Konuşma tanınıyor: parça { $n }/{ $total }
listen-step-denoise = Gürültü gideriliyor
listen-no-speech = Kayıtta konuşma bulunamadı. Alçak sesle konuşuluyorsa Tanıma → Duraklamalarda bölme bölümünde konuşma eşiğini düşürün (şu anda { $threshold }).
listen-step-filter = Tanıma modelinin uydurduğu metinler denetleniyor
listen-step-done = Tamamlandı: { $lines } satır
listen-nothing-marked = kaldırılmak üzere işaretlenen sözcük yok
listen-cut-everything = tüm sözcükler işaretli, geriye hiçbir şey kalmaz
listen-step-cut = { $n } parça kesilip çıkarılıyor
listen-cut-name = { $name } (düzenlendi)
listen-step-cut-done = Düzenlenen kayıt hazır
listen-export-format = bilinmeyen döküm biçimi: { $format }
listen-not-media = { $file } bir ses veya video dosyası değil
listen-not-recording = şu anda kayıt yapılmıyor
listen-mic-name = Kayıt { $time }
listen-mic-origin = mikrofon
listen-empty = dökümde satır yok
listen-transcribe-first = önce kaydı yazıya dökün
listen-align-no-text = Kayıtta okunması gereken metni yapıştırın.
drama-needs-cuda = Drama 3 için CUDA destekli bir NVIDIA kartı gerekiyor ancak bulunamadı ({ $card }). Higgs seçin.
drama-needs-vram = Drama 3 için en az 6 GB belleği olan bir ekran kartı gerekir. Bu kartta { $gb } GB var ({ $card }). Higgs seçin.
drama-needs-ram = Ekran kartının belleği 24 GB altında olduğunda Drama 3 uzmanlarını (18 GB) RAM’de tutar. Bunun için 32 GB RAM gerekiyor, bu bilgisayarda { $gb } GB var. Higgs seçin.
render-drama-missing = Drama 3 seçildi ancak tamamen indirilmedi. Modeller → Seslendirme bölümünden indirin veya Higgs seçin.
render-drama-load-failed = Drama 3 yüklenemedi: { $error }
render-drama-vram-limit-low = Drama 3 için belirlenen video belleği sınırı (Ayarlar → Modeller bölümünde { $gb } GB) bu bilgisayarda uzman önbelleğine yer bırakmıyor. Otomatik seçeneğini kullanın veya sınırı artırın ({ $error })
render-drama-vram-busy = Drama 3 uzman önbelleği için yer bulamadı. Ekran kartı belleğini başka programlar kullanıyor. Bu programları kapatıp yeniden seslendirin ({ $error })
render-loading-drama = Drama 3 yükleniyor
render-drama-no-ref-text = referans sesin metin dökümü yok; Drama 3 döküm olmadan ses klonlayamaz
drama-voice-no-text = “{ $name }” sesinin referans metni yok. Drama 3 bu metin olmadan ses klonlayamaz. “Ses kütüphanesi” bölümünde sesi açıp “Referans metni” alanını doldurun veya “Referans metnini tanı” düğmesine basın.
drama-voice-no-piece = “{ $name }” sesi { $secs } saniyeden uzun ve sözcükleri bölmeden en fazla { $secs } saniye süren bir parça bulunamadı. “Ses kütüphanesi” bölümünde sesi açın, “En iyi parçaları bul” düğmesine basıp bir parçayı kullanın veya referansı kırpın.
setup-comp-drama3-purpose = Fish Audio Drama 3: duygulu ses klonlama sunan ikinci seslendirme motoru. En az 6 GB ekran kartı belleği, 24 GB altındaki kartlarda ayrıca 32 GB RAM gerektirir
drama-needs-voice = Drama 3 bir referans sesten klon oluşturur. Blok veya proje için bir ses seçin
setup-comp-parakeet-ultra-purpose = Konuşma tanıma — daha az hata yapan, ince ayarlı sürüm
setup-comp-transcribe-engine-purpose = GPU üzerinde çalışan transcribe.cpp tanıma motoru: Parakeet Ultra, dil belirleme ve canlı sohbette Nemotron 3.5
setup-comp-transcribe-engine-cpu-purpose = NVIDIA kartı olmayan bilgisayarlar için işlemcide çalışan, daha yavaş transcribe.cpp tanıma motoru: Parakeet Ultra, dil belirleme ve canlı sohbette Nemotron 3.5
setup-comp-transcribe-engine-vulkan-purpose = AMD, Intel ve CUDA 13 desteklemeyen NVIDIA kartları için Vulkan üzerinde çalışan transcribe.cpp tanıma motoru: Parakeet Ultra, dil belirleme ve canlı sohbette Nemotron 3.5
setup-comp-asr-gguf-nemotron-purpose = Nemotron 3.5: Rusça, Çince ve Japonca dâhil 28 dilde noktalama işaretleriyle tanıma (NVIDIA)
setup-comp-asr-gguf-gigaam-v4-purpose = GigaAM v4: noktalama işaretleriyle Rusça tanıma, Rusça konuşmada en isabetli model (Sber)
setup-comp-asr-gguf-gigaam-multilingual-purpose = GigaAM Multilingual v2: Rusça, Orta Asya ve Kafkasya dilleri dâhil 21 dilde noktalama işaretleriyle tanıma (Sber)
render-defect-clipping = sinyal kırpılması
render-defect-click = sonda tık sesi
director-failed = yönetmen modeli yanıt vermedi: { $error }
director-not-json = yönetmen modeli beklenen biçimde yanıt vermedi: { $answer }
director-empty = yönetmen modeli hiç replik yazmadı
director-not-verbatim = yönetmen modeli “{ $start }” ile başlayan bölümde kitap metnini iki kez değiştirdi. Bu bölümü elle işaretleyin
director-need-topic = bir konu ve adları belirtilmiş en az iki konuşmacı gerekiyor
director-starting = Yönetmen modeli başlatılıyor
director-writing = { $model } senaryoyu yazıyor
director-casting = Konuşmacılar işaretleniyor: parça { $n }/{ $total }
director-done = Tamamlandı
cloud-catalog-empty = sağlayıcı hiçbir konuşma modeli listelemedi
cloud-unknown-model = { $provider } kataloğunda { $model } modeli yok
cloud-no-schema = { $model } modelinin form açıklaması yok
cloud-unknown-provider = { $provider } burada desteklenen bir bulut sağlayıcısı değil (fal, runware)
cloud-limit-unpriced = ajanlar için günlük bulut sınırı { $limit } USD ve bu işlemin fiyatı çalıştırılmadan önce bilinmiyor
cloud-limit-reached = ajanlar için günlük bulut sınırına ulaşıldı: { $used }/{ $limit } USD
cloud-no-key = { $provider } seçildi ancak anahtarı yok. Ayarlar → Bulut bölümünden ekleyin
cloud-failed = { $provider }: { $error }
cloud-no-audio = bulut modelinin yanıtında ses yok
cloud-no-text-field = { $model } modeli metin kabul etmiyor
cloud-no-audio-field = { $model } modeli ses dosyası kabul etmiyor
cloud-key-one-line = anahtar tek satırdan oluşmalı ve boş olmamalıdır
cloud-no-model-chosen = proje ayarlarından bir { $provider } modeli seçin
google-no-voice = proje ayarlarından bir Google Gemini sesi seçin
google-batch-sending = Google Batch: { $n } ifade tek bir grup hâlinde gönderiliyor
google-batch-waiting = Google Batch: { $state }, { $done }/{ $total } ifade hazır
google-batch-dead = Google Batch işlemi { $name } sonuç vermeden { $state } durumunda sona erdi ({ $error }). Yeniden seslendirme aynı ifadeleri yeni bir grup olarak gönderir
google-batch-unknown = Google Batch işlemi { $name } gönderildi ancak yanıtı kayboldu ve Google henüz işlemi listelemiyor. Seslendirmeyi daha sonra yeniden başlatın (günlük: { $journal })
google-batch-many = { $n } Google toplu işlemi { $name } adını taşıyor. Çakışmayı Google AI Studio’da giderin (günlük: { $journal })
google-batch-queue-full = bu model için Google Batch kuyruğu dolu, yeni işlem oluşturulmadı. Devam eden bir işlem bittiğinde yeniden deneyin: { $error }
google-batch-rejected = Google toplu işlemi reddetti, işlem oluşturulmadı ve ücret alınmadı. Güvenle yeniden deneyebilirsiniz: { $error }
google-batch-no-row = toplu işlem sonucunda bu ifade için satır yok
google-retry = Google: { $what } başarısız oldu (deneme { $attempt }/{ $of }), { $secs } sn sonra yeniden denenecek: { $error }
google-read-failed = Google: { $what } art arda { $attempts } kez başarısız oldu: { $error }
google-phrase-failed = Google bu ifadeyi seslendiremedi: { $error }
google-direct-sending = Google Gemini: { $n } ifade, aynı anda { $threads } istek
google-direct-progress = Google Gemini: { $done }/{ $total } ifade
google-err-prepayment = Google Gemini API ön ödeme bakiyesi tükendi. Google AI Studio’da anahtarın bağlı olduğu projeye bakiye ekleyip seslendirmeyi yeniden başlatın
google-err-cap = Google anahtarının bağlı olduğu proje harcama sınırına ulaştı. Google AI Studio’da sınırı artırın veya gelecek ayı bekleyin
google-err-key = Google anahtarı kabul etmedi. Ayarlar → Bulut bölümünden kontrol edin
google-err-access = Google anahtarının bu modele erişimi yok. Google AI Studio’da anahtarın bağlı olduğu projeyi kontrol edin veya başka bir model seçin
google-err-rate = Google istek hızını sınırladı. Ayarlarda eşzamanlı istek sayısını azaltın veya daha sonra başlatın
google-err-filter = Google içerik kuralları nedeniyle bu ifadeyi seslendirmeyi reddetti. İfadeyi değiştirin veya başka bir motorla seslendirin
chat-empty = asistana bir mesaj yazın
chat-no-model = asistanın modelini seçin
chat-too-many-turns = asistan { $turns } adımdan sonra durdu. Devam edip etmemesi gerektiğini belirtin
assistant-no-agent = asistan olarak bağlı ajan seçildi ancak şu anda bağlı ajan yok. Bir ajan bağlayın (Ayarlar → Ajan) veya asistan olarak bir OpenRouter modeli seçin
assistant-no-answer = ajan { $minutes } dakika içinde yanıt vermedi
dict-try-local-only = dinleyerek deneme bu bilgisayardaki motorlarla (Higgs, Drama 3) çalışır; projenin bulut motoru her kullanımda ücretlidir
dict-try-empty = denemek için bir ifade girin
dict-try-before = Dinleyerek dene: yazıldığı gibi
dict-try-after = Dinleyerek dene: kural uygulanmış hâli
speech-part-n = parça { $n }
speech-export-encoding = Parça kodlanıyor: { $n }/{ $total }

render-supertonic-missing = Supertonic 3 seçildi ancak indirilmedi. Modeller → Seslendirme bölümünden indirin veya başka bir motor seçin.
render-supertonic-load-failed = Supertonic 3 yüklenemedi: { $error }
render-audio8-missing = Audio8 TTS seçildi ancak indirilmedi. Modeller → Seslendirme bölümünden indirin veya başka bir motor seçin.
render-audio8-load-failed = Audio8 TTS yüklenemedi: { $error }
render-audio8-model-missing = Audio8 TTS indirilmedi ({ $path }). Ayarlar → Modeller → Seslendirme bölümünden indirin.
render-audio8-needs-voice = Bu motor derlemesinde Audio8 kendi sesiyle konuşamıyor. Rol için klonlanacak bir ses veya başka bir seslendirme motoru seçin.
setup-comp-audio8-purpose = Ek eğitim gerektirmeden ses klonlayan, az yer kaplayan çok dilli alternatif seslendirme motoru.
speech-voice-not-preset = “{ $voice }” sesi kütüphaneden alınmış ancak { $engine } yalnızca kendi sesleriyle konuşur. Proje, konuşmacı veya blok için bu seslerden birini seçin.
speech-voice-preset-needed = Bu motor kendi seslerinden birini gerektirir.
setup-comp-supertonic3-purpose = Supertonic 3: 10 hazır sesle 31 dilde hızlı seslendirme, klonlama yok
render-qwen-missing = Qwen3-TTS seçildi ancak indirme eksik (motor veya seçili nicelemenin ağırlıkları). Modeller → Seslendirme bölümünden indirin veya başka bir motor seçin.
render-qwen-load-failed = Qwen3-TTS yüklenemedi: { $error }
setup-comp-qwen3-tts-purpose = Qwen3-TTS 1.7B: dokuz hazır ses (CustomVoice), kütüphanedeki sesleri klonlama (Base), Rusça dâhil on dil ve akış hâlinde ses çıkışı
render-qwen-clone-missing = Qwen3-TTS ile ses klonlama için seçili nicelemenin Base modeli gerekir ancak dosyaları eksik. Modeller bölümünden Qwen3-TTS modelini yeniden indirin veya modelin kendi seslerinden birini seçin.
render-qwen-stress-missing = Rusça vurgu destekli Qwen3-TTS seçildi ancak indirme eksik (motor, seçili nicelemenin Base modeli veya vurgu bağdaştırıcısı). Modeller → Seslendirme bölümünden indirin veya başka bir motor seçin.
render-qwen-stress-needs-voice = Rusça vurgu destekli Qwen3-TTS yalnızca ses klonlar. Blok veya proje için kütüphaneden bir ses seçin.
setup-comp-qwen3-tts-ru-stress-name = Qwen3-TTS için Rusça vurgu
setup-comp-qwen3-tts-ru-stress-purpose = Qwen3-TTS Base için LoRA bağdaştırıcısı (siriusfreak). Klonlanan ses, stüdyonun eklediği vurgu işaretlerine sözcüklerin %96’sında uyar. Bağdaştırıcı olmadan bu oran %17’dir
setup-comp-qwen3-tts-engine-name = Qwen3-TTS motoru
setup-comp-qwen3-tts-engine-purpose = Tüm Qwen3-TTS niceleme sürümlerinin ortak kullandığı program ve ses kodlayıcı/kod çözücü
project-missing = { $pid } projesi bulunamadı: silinmiş veya henüz oluşturulmamış
media-bad-rate = { $rate } Hz, { $format } biçimine uygun değil
media-bad-bits = { $bits } bit, { $format } biçimine uygun değil (WAV: 16, 24, 32; FLAC: 16, 24)
media-bad-kbps = { $kbps } kbps, { $format } biçimine uygun değil (MP3, OGG, M4A: 64 ile 320 arası)
speech-own-ref-missing = özel referans dosyası { $file } projenin refs klasöründe yok. Referansı yeniden yükleyin
speech-own-ref-no-file = referans dosyası alınmadı
speech-no-block = projede { $id } kimlikli blok yok
director-no-tags = { $engine } ifade etiketlerini okumuyor; eklenecek etiket yok
director-enriching = Yönetmen etiket ekliyor: parça { $n }/{ $total }
speaker-too-little = { $name } çok az konuşuyor. Sesin hatırlanabilmesi için en az 2 saniyelik konuşma gerekiyor
book-name-note = kitaptan alınan bir ad: + ile vurguyu belirtin ve dinleyerek kontrol ettikten sonra işaretleyin
director-punctuating = Yönetmen noktalama işaretlerini ekliyor: parça { $n }/{ $total }
director-rewriting = Yönetmen yeniden yazıyor: parça { $n }/{ $total }
director-no-instruction = Blokların nasıl yeniden yazılacağını belirtin: daha kısa, daha resmî veya başka bir şakayla.
director-nothing-written = Projede henüz metin yok. Yönetmen yalnızca başlanmış bir senaryoyu sürdürebilir.
tracks-empty-folder = { $path } klasöründe ses dosyası yok
tracks-not-audio = { $path } bir ses dosyası veya klasör değil
tracks-no-track = Projede { $track } kanalı yok
tracks-stem = kanal
tracks-no-files = Ses dosyası seçilmedi
music-no-job = { $studio } şarkı oluşturma görevini başlatmadı
music-no-song = { $studio } şarkı döndürmedi
music-unknown = { $studio } adlı müzik stüdyosu yok
music-asking = { $studio } stüdyosuna gönderiliyor…
music-making = { $studio } şarkıyı oluşturuyor: { $detail }
music-placing = Şarkı kanala yerleştiriliyor…
music-track = Müzik
listen-export-rules = “{ $rules }” adlı altyazı kuralları yok. Mevcut kurallar: { $known }
itn-no-lang = { $lang } dilinde sayıları rakamla yazma desteklenmiyor. Yalnızca şu diller desteklenir: ru, en, es, fr, pt, de, it, nl, da
listen-whisper-for-lang = Parakeet { $lang } dilini desteklemiyor. Gereken CrisperWhisper modeli yüklü değil. Ayarlar → Modeller bölümünden indirin veya bulutta çalışan bir tanıma modeli seçin
listen-live-name = canlı konuşma tanıma
listen-live-no-vad = Canlı konuşma tanıma için Silero VAD gerekir. Ayarlar → Modeller bölümünden indirin
listen-live-broke = Canlı konuşma tanıma kesildi. Kayıt saklandı, normal yöntemle yazıya dökün
watch-no-folder = { $folder } klasörü yok
watch-no-formats = En az bir biçim seçin
watch-bad-format = { $format } biçimi yok. Mevcut biçimler: { $known }
watch-broke = Klasörü işleme sırasında hata oluştu. Yeniden başlatın, tamamlanan işler kaybolmadı
watch-busy = Kaydı başka bir görev ({ $kind }) yazıya döküyor. Sonraki turda yeniden denenecek
speech-corpus-name = Zor ifadeler — motor kontrolü
speech-corpus-unknown = { $corpus } adlı ifade kümesi yok. Yalnızca ru_hard var.
speech-text-required = İstekte projenin yeni metni belirtilmedi.
speech-split-unknown = { $split } adlı bölme modu yok. Seçenekler: paragraphs, blank veya lines.
speech-qc-defects = Ses kusuru: { $list }. Dinleyin, başka bir kayıt seçin veya yeniden seslendirin.
qc-issue-click = sonda tık sesi
qc-issue-clipping = sinyal kırpılması
qc-issue-cutoff = yarıda kesilme
qc-issue-gap = arada boşluk
qc-issue-garbled = metin yerine anlaşılmaz sesler
qc-issue-hum = uğultu
qc-issue-noise = konuşma yerine müzik veya gürültü
qc-issue-repeat = yinelenen ifade
qc-issue-runaway = modelin durmadan konuşması
qc-issue-silence = sessizlik
qc-issue-stretched = uzatılmış sözcük
qc-issue-tail = son sözcükten sonra ses
qc-issue-whistle = ıslık sesi
speech-ab-two = Kör karşılaştırma için tam olarak iki motor gerekir.
speech-ab-engine = { $engine } motoru karşılaştırılamaz. Bilinen bir yerel motor gerekir (bulut motorları ücretlidir).
speech-ab-side = Seslendirme seçeneği hazırlanıyor: { $n }/2…
speech-fix-no-take = Blokta düzeltilecek kayıt yok. Önce bloğu seslendirin.
speech-fix-sentence = { $n } numaralı cümle yeniden seslendiriliyor…
speech-restore-gone = Proje geri dönüşüm kutusunda yok. Kutu boşaltılmış veya proje başka bir yerden silinmiş olabilir.
speech-restore-finder = macOS’te silinen projeyi geri almak için Finder’da Çöp Sepeti’ni açın, projeyi seçip Geri Koy komutunu kullanın.
speech-restore-exists = Proje zaten yerinde.
speak-aloud-no-window = Seslendirme oynatılamıyor çünkü Speech Studio penceresi açık değil. Pencereyi açın; ifade seslendirilirken sesi stüdyodan duyarsınız.
say-session-name = Sohbet { $time }
talk-widget-title = Speech Studio Live
say-no-session = “{ $session }” adlı konuşma oturumu yok. Yeni bir oturum başlatın.
listen-live-not-running = Canlı konuşma tanıma çalışmıyor. Önce Canlı modda mikrofonu açın.
listen-live-engine = “{ $engine }” canlı konuşma tanımayı desteklemiyor. parakeet, nemotron veya whisper seçin.
say-no-text = Metin boş. Ajana ne söylemek istediğinizi yazın.
record-test-other = Şu anda mikrofon testi değil, başka bir kayıt sürüyor.
record-test-none = Henüz mikrofon testi yapılmadı.
voice-gate-too-short = Kayıt sesinizi öğrenmek için çok kısa. İfadeyi yeniden söyleyin.
voice-gate-not-heard = Sesinizi ayırt edemedim. İfadeyi net bir şekilde söyleyerek yeniden deneyin.
setup-comp-crisperwhisper-purpose = Parakeet’in desteklediği 25 Avrupa dilinin ötesinde, 99 dilde zaman damgalı konuşma tanıma. Lisans: nyra health Non-Commercial (ağırlıkların yanındaki LICENSE.md)
acpp-no-server = audio.cpp motoru yüklü değil ({ $path }). Ayarlar → Modeller bölümünden indirin
acpp-no-libraries = audio.cpp motoru başlatılamıyor: CUDA kitaplıkları eksik ({ $files }). Ayarlar → Modeller bölümünden indirin
acpp-no-cuda-build = Ekran kartı (CUDA) seçildi ancak bu bilgisayarda audio.cpp motorunun çalışabileceği bir NVIDIA kartı yok. Maxwell veya daha yeni bir kart ve 525 veya daha yeni bir sürücü gerekiyor. Ayarlar → Modeller bölümünde Vulkan veya işlemciyi seçin
acpp-no-model = audio.cpp motorunun “{ $model }” modeli indirilmedi. Ayarlar → Modeller bölümünden indirin
acpp-error = audio.cpp motoru: { $error }
acpp-out-of-memory = audio.cpp motoru için video belleği yetersiz. Ayarlar → Modeller bölümünde daha hafif bir Higgs niceleme sürümü seçin, bloğu kısaltın veya kartı kullanan programları kapatın ({ $error })
acpp-no-device = audio.cpp motoru için seçilen aygıt bu bilgisayarda yok. Ayarlar → Modeller bölümünde seslendirme veya tanıma için başka bir aygıt seçin ({ $error })
update-reason-transcribe-own-ggml = Motorun kitaplıklarına benzersiz adlar verildiği için Qwen3-TTS ile seslendirmeden sonra konuşma tanıma artık hata vermiyor
update-reason-newer = Daha yeni bir sürüm
bench-no-timings = Henüz zaman ölçümü yok. Önce Canlı modda sohbet edin, ardından ölçüm yapın.
bench-set-empty = { $path } içinde ifade yok.
bench-no-asr-set = Tanıma performansı testi için veri kümesi gerekiyor: { $path } — {"{"}"audio": dosya, "text": söylenenler, "lang": dil{"}"} biçiminde bir liste.
bench-kind = “{ $kind }” adlı performans testi türü yok. Seçenekler: latency, floor veya asr.
role-not-object = Rol, en azından ad alanını içeren bir nesne olarak yazılır.
role-no-name = Rolün adı yok. Bir ad verin.
role-bad-id = “{ $id }” rol kimliği olamaz. En fazla 40 karakter kullanın: küçük Latin harfleri, rakamlar, _ ve -.
role-unknown = Roller klasöründe “{ $id }” rolü yok.
role-none = Etkin rol yok. Önce Canlı modda bir rol seçin.
role-review-no-lines = Bu rolde kullanıcı henüz konuşmadı. Önce sohbet edin, ardından değerlendirme isteyin.

speech-recording-edited = Kayıt içe aktarılırken blok başka bir pencerede değişti. Hiçbir şey kaydedilmedi. Yeniden deneyin.
speech-recording-no-text = Kayıtta konuşma tanınamadı. Blok metinsiz kalacağı için hiçbir şey kaydedilmedi. Daha net bir kayıt deneyin veya önce metni yazın.
speech-fragment-no-take = Blokta ifadeyi ekleyebileceğiniz bir kayıt yok. Önce bloğu seslendirin.
speech-fragment-checking = Sözcükleri bulmak için kayıt dinlenerek kontrol ediliyor…
speech-fragment-voicing = İfade seslendiriliyor…
speech-fragment-no-words = Kayıtta ifadeyi yerleştirmek için gereken sözcük zamanları yok. Önce dinleyerek kontrol edin, ardından ifadeyi yeniden seslendirin.
speech-fragment-shared-word = Seçilen karakterler kontrolde tek sözcük olarak algılandı. Sözcüğün tamamını seçin.
speech-fragment-context = İfadenin okunuşu bloktaki çevre metne bağlı. Bunun yerine tüm bloğu yeniden seslendirin.
speech-fragment-empty = İfade boş.
speech-fragment-bad-range = Blok metninden bir ifade seçin.
speech-fragment-stale = Kayıt başka bir metin için seslendirilmiş. Önce bloğu yeniden seslendirin.
speech-fragment-edited = İfade seslendirilirken blok başka bir pencerede değişti. Hiçbir değişiklik yapılmadı. İfadeyi yeniden seslendirin.
