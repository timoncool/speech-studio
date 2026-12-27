//! The server's words in the language the window shows. Every message a person reads - progress, an
//! error, a setup status - is a key of the Fluent catalogues in `locales/<lang>/server.ftl`, looked up
//! in the language the window last reported.

use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::RwLock;

pub use fluent_templates;
use fluent_templates::fluent_bundle::FluentValue;
use fluent_templates::{static_loader, LanguageIdentifier, Loader};

static_loader! {
    static LOCALES = {
        locales: "./locales",
        fallback_language: "en",
        customise: |bundle| bundle.set_use_isolating(false),
    };
}

/// The directory of the Fluent catalogues, `locales/<lang>/server.ftl`.
pub const CATALOGUES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/locales");

/// The interface languages; the window reports one of these.
pub const LANGUAGES: [&str; 7] = ["en", "ru", "es", "fr", "pt", "zh", "tr"];

static CURRENT: RwLock<Option<LanguageIdentifier>> = RwLock::new(None);

/// Tests run in parallel and the language is global: a test that sets the language or compares a message
/// with one language holds this for its whole body.
#[doc(hidden)]
pub static TEST_LANGUAGE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Holds [`TEST_LANGUAGE_LOCK`] and sets `code` as the language for the rest of the test.
#[doc(hidden)]
pub fn test_language(code: &str) -> std::sync::MutexGuard<'static, ()> {
    let guard = TEST_LANGUAGE_LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    set_language(code).expect("an interface language");
    guard
}

/// The language the window shows now; English until it reports one.
pub fn language() -> LanguageIdentifier {
    CURRENT.read().ok().and_then(|current| current.clone()).unwrap_or_else(|| "en".parse().expect("a language tag"))
}

/// Whether the window has told its language yet.
pub fn reported() -> bool {
    CURRENT.read().is_ok_and(|current| current.is_some())
}

pub fn set_language(code: &str) -> Result<(), String> {
    if !LANGUAGES.contains(&code) {
        return Err(format!("unknown interface language {code}; one of {}", LANGUAGES.join(", ")));
    }
    let id: LanguageIdentifier = code.parse().map_err(|_| format!("not a language tag: {code}"))?;
    *CURRENT.write().map_err(|_| "the language lock is poisoned".to_string())? = Some(id);
    Ok(())
}

thread_local! {
    static SCOPED_LANGUAGE: std::cell::RefCell<Option<(&'static str, LanguageIdentifier)>> = const { std::cell::RefCell::new(None) };
}

/// Pin one message for a synchronous operation without changing the language of diagnostics or other threads.
pub fn with_message_language<T>(key: &'static str, lang: &LanguageIdentifier, run: impl FnOnce() -> T) -> T {
    struct Restore(Option<(&'static str, LanguageIdentifier)>);
    impl Drop for Restore {
        fn drop(&mut self) {
            SCOPED_LANGUAGE.set(self.0.take());
        }
    }

    let _restore = Restore(SCOPED_LANGUAGE.replace(Some((key, lang.clone()))));
    run()
}

pub fn tr(key: &str, args: Vec<(&'static str, FluentValue<'static>)>) -> String {
    let pinned = SCOPED_LANGUAGE.with_borrow(|scope| {
        scope.as_ref().filter(|(name, _)| *name == key).map(|(_, lang)| lang.clone())
    });
    tr_in(&pinned.unwrap_or_else(language), key, args)
}

pub fn tr_in(lang: &LanguageIdentifier, key: &str, args: Vec<(&'static str, FluentValue<'static>)>) -> String {
    let map: HashMap<Cow<'static, str>, FluentValue<'static>> = args.into_iter().map(|(name, value)| (Cow::Borrowed(name), value)).collect();
    let text = LOCALES.try_lookup_with_args(lang, key, &map).unwrap_or_else(|| key.to_string());
    let en = english();
    if lang != &en {
        if let Some(english) = LOCALES.try_lookup_with_args(&en, key, &map) {
            remember_english(&text, english);
        }
    }
    text
}

fn english() -> LanguageIdentifier {
    "en".parse().expect("a language tag")
}

/// The messages lately said in another language than English, each with its English: what `in_english` reads back.
static SAID: std::sync::Mutex<Vec<(String, String)>> = std::sync::Mutex::new(Vec::new());
const SAID_KEEPS: usize = 512;

fn remember_english(text: &str, english: String) {
    if text == english || text.is_empty() {
        return;
    }
    let mut said = SAID.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    said.retain(|(t, _)| t != text);
    said.push((text.to_string(), english));
    if said.len() > SAID_KEEPS {
        said.remove(0);
    }
}

/// `text` (an error the window showed in its language) in English, as the hub counts one cause as one row whatever the
/// window's language: every message the catalogues said in it lately is put back in English, the longest first, so a
/// message that carries another (the cause inside «translation failed: …») comes back whole.
pub fn in_english(text: &str) -> String {
    let mut said = SAID.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone();
    said.sort_by_key(|(t, _)| std::cmp::Reverse(t.len()));
    let mut out = text.to_string();
    for (localized, english) in &said {
        if out.contains(localized.as_str()) {
            out = out.replace(localized.as_str(), english);
        }
    }
    out
}

/// A message for a caller outside this crate (the desktop shell), with text arguments.
pub fn text(key: &str, args: &[(&'static str, String)]) -> String {
    tr(key, args.iter().map(|(name, value)| (*name, FluentValue::from(value.clone()))).collect())
}

/// `t!("key")` or `t!("key", name = value, ...)`: a message of the catalogues in the current language.
#[macro_export]
macro_rules! t {
    ($key:literal) => {
        $crate::tr($key, Vec::new())
    };
    ($key:literal, $($name:ident = $value:expr),+ $(,)?) => {
        $crate::tr($key, vec![$((stringify!($name), $crate::fluent_templates::fluent_bundle::FluentValue::from($value))),+])
    };
}

#[cfg(test)]
mod reference_asr_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failure_said_in_the_window_language_is_counted_in_english() {
        let _lang = test_language("ru");
        let inner = crate::t!("common-read", path = "a.wav", error = "denied");
        let outer = crate::t!("cloud-tts-failed", error = inner.clone());
        set_language("en").unwrap();
        let want = crate::t!("cloud-tts-failed", error = crate::t!("common-read", path = "a.wav", error = "denied"));
        set_language("ru").unwrap();
        assert_ne!(outer, want);
        assert_eq!(in_english(&outer), want);
        assert_eq!(in_english("plain engine text"), "plain engine text");
    }


    #[test]
    fn the_language_follows_the_window_and_counts_in_russian() {
        let _language = test_language("ru");
        assert_eq!(t!("asr-windowed", speakers = 2), "транскрипция по окнам на GPU (2 спикера)");
        assert_eq!(t!("asr-windowed", speakers = 5), "транскрипция по окнам на GPU (5 спикеров)");
        set_language("en").unwrap();
        assert_eq!(t!("asr-windowed", speakers = 1), "transcribing in windows on the GPU (1 speaker)");
        assert!(set_language("xx").is_err());
    }

    #[test]
    fn turkish_messages_follow_the_window_and_keep_english_diagnostics() {
        let _language = test_language("tr");
        let messages = || [
            t!("common-read", path = "ölçü.wav", error = "EIO"),
            t!("higgs-merge-name-taken", name = "Işık"),
            t!("voice-reference-asr-override", engine = "Parakeet", lang = "ja"),
        ];
        let turkish = messages();
        assert_eq!(turkish, [
            "ölçü.wav okunamadı: EIO",
            "“Işık” adlı bir Higgs modeli zaten var. Başka bir ad seçin.",
            "Seçilen Parakeet modeli ja dili için kullanılamıyor. Kurulumu kontrol edin veya başka bir model seçin.",
        ]);
        set_language("en").unwrap();
        let english = messages();
        assert_eq!(english[0], "reading ölçü.wav: EIO");
        for (localized, original) in turkish.iter().zip(english) {
            assert_ne!(localized, &original);
            assert_eq!(in_english(localized), original);
        }
        set_language("tr").unwrap();
        assert!(set_language("xx").is_err());
        assert_eq!(language().to_string(), "tr");
        assert_eq!(messages(), turkish);
    }
}
