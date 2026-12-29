use speech_i18n::fluent_templates::fluent_bundle::{FluentArgs, FluentBundle, FluentResource, FluentValue};
use speech_i18n::{test_language, text, tr, CATALOGUES, LANGUAGES};
use std::collections::BTreeSet;
use std::path::Path;

const CODES: [&str; 7] = ["en", "ru", "es", "fr", "pt", "zh", "tr"];
const MESSAGES: [(&str, &[&str]); 37] = [
    ("listen-recognition-changed", &[]),
    ("director-cue-mismatch", &[]),
    ("director-cue-changed", &[]),
    ("book-import-cancelled", &[]),
    ("book-import-active", &[]),
    ("book-import-missing", &[]),
    ("book-import-committing", &[]),
    ("book-invalid-selection", &[]),
    ("speech-qc-listen-language", &["lang"]),
    ("speech-reveal-failed", &["reason"]),
    ("live-turn-backend-busy", &[]),
    ("render-model-changed", &[]),
    ("voice-ref-invalid", &[]),
    ("voice-source-changed", &[]),
    ("speech-repair-time", &[]),
    ("speech-block-chars-invalid", &[]),
    ("assistant-changed", &[]),
    ("assistant-server-tools", &[]),
    ("say-archive-busy", &[]),
    ("render-voxcpm-missing", &[]),
    ("render-voxcpm-load-failed", &["error"]),
    ("render-voxcpm-model-missing", &["path"]),
    ("render-voxcpm-needs-voice", &[]),
    ("setup-comp-voxcpm-purpose", &[]),
    ("render-voxcpm-lora-missing", &["path"]),
    ("higgs-merge-storage-busy", &[]),
    ("higgs-merge-name-taken", &["name"]),
    ("higgs-merge-invalid", &["detail"]),
    ("higgs-merge-failed", &["stage", "detail"]),
    ("render-higgs-model-custom-missing", &["path"]),
    ("setup-comp-fish-audio-purpose", &[]),
    ("audio-tools-missing", &["model"]),
    ("audio-tools-fish-cuda", &[]),
    ("audio-tools-fish-invalid", &[]),
    ("audio-tools-fish-transcript", &["name"]),
    ("audio-tools-event-too-large", &[]),
    ("audio-tools-stream-incomplete", &[]),
];

fn read(code: &str, file: &str) -> String {
    let path = Path::new(CATALOGUES).join(code).join(file);
    std::fs::read_to_string(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
}

fn validate(code: &str, source: &str) -> Result<FluentBundle<FluentResource>, String> {
    let resource = FluentResource::try_new(source.to_owned())
        .map_err(|(_, errors)| format!("Fluent syntax: {errors:?}"))?;
    let mut seen = BTreeSet::new();
    for line in source.lines().filter(|line| !line.trim().is_empty() && !line.starts_with('#')) {
        let (id, value) = line.split_once('=').ok_or_else(|| format!("not a message: {line}"))?;
        let key = id.trim();
        if !seen.insert(key) {
            return Err(format!("{key}: duplicate"));
        }
        let Some((_, names)) = MESSAGES.iter().find(|(id, _)| *id == key) else {
            return Err(format!("{key}: unexpected"));
        };

        // These messages use only direct variable placeables. Fluent accepts unused arguments.
        let mut actual = BTreeSet::new();
        for placeable in value.split('{').skip(1) {
            let name = placeable
                .split_once('}')
                .and_then(|(expression, _)| expression.trim().strip_prefix('$'))
                .ok_or_else(|| format!("{key}: expected a variable"))?;
            actual.insert(name);
        }
        let expected = names.iter().copied().collect::<BTreeSet<_>>();
        if actual != expected {
            return Err(format!("{key}: expected {expected:?}, got {actual:?}"));
        }
    }

    let mut bundle = FluentBundle::new(vec![code.parse().unwrap()]);
    bundle.set_use_isolating(false);
    bundle.add_resource(resource).map_err(|errors| format!("{errors:?}"))?;
    for (key, _) in MESSAGES {
        let message = bundle.get_message(key).ok_or_else(|| format!("{key}: missing"))?;
        if message.value().is_none() {
            return Err(format!("{key}: empty"));
        }
    }
    Ok(bundle)
}

#[test]
fn loader_matches_all_259_local_forms() {
    assert_eq!(LANGUAGES, CODES);
    let mut checked = 0;
    for code in CODES {
        let _language = test_language(code);
        let mut bundle = validate(code, &read(code, "speech_additions.ftl"))
            .unwrap_or_else(|error| panic!("{code}: {error}"));
        for (key, names) in MESSAGES {
            let args: Vec<_> = names
                .iter()
                .map(|&name| (name, format!("<{code}:{key}:{name}>")))
                .collect();
            let mut fluent_args = FluentArgs::new();
            for (name, value) in &args {
                fluent_args.set(*name, value.as_str());
            }
            let pattern = bundle.get_message(key).unwrap().value().unwrap();
            let mut errors = Vec::new();
            let local = bundle.format_pattern(pattern, Some(&fluent_args), &mut errors);
            assert!(errors.is_empty(), "{code} {key}: {errors:?}");
            assert!(!local.trim().is_empty() && local.trim() != key, "{code} {key}: {local:?}");
            for (name, value) in &args {
                assert!(local.contains(value.as_str()), "{code} {key}: missing ${name} in {local}");
            }
            assert_eq!(text(key, &args), local, "{code} {key}");
            for number in [1, 3, 5, 21] {
                let mut numeric = FluentArgs::new();
                for &name in names {
                    numeric.set(name, number);
                }
                let local = bundle.format_pattern(pattern, Some(&numeric), &mut errors);
                assert!(errors.is_empty(), "{code} {key}: {errors:?}");
                let args = names.iter().map(|&name| (name, FluentValue::from(number))).collect();
                assert_eq!(tr(key, args), local, "{code} {key} {number}");
            }
            checked += 1;
        }
        for file in ["server.ftl", "reference_asr.ftl"] {
            let other = FluentResource::try_new(read(code, file))
                .unwrap_or_else(|(_, errors)| panic!("{code} {file}: {errors:?}"));
            bundle.add_resource(other).unwrap_or_else(|errors| panic!("{code} {file}: {errors:?}"));
        }
    }
    assert_eq!(checked, 259);
}

#[test]
fn rejects_invalid_turkish_additions_without_english_fallback() {
    let source = read("tr", "speech_additions.ftl");
    let line = source.lines().find(|line| line.starts_with("higgs-merge-failed =")).unwrap();
    for replacement in [
        String::new(),
        "higgs-merge-failed =".to_owned(),
        format!("{line}\n{line}"),
        line.replace("merge-failed", "merge-renamed"),
        line.replace("{ $detail }", ""),
        line.replace("$detail", "$reason"),
        format!("{line} {{ $reason }}"),
    ] {
        assert!(validate("tr", &source.replace(line, &replacement)).is_err(), "{replacement}");
    }
}

#[test]
fn rejects_a_key_missing_in_every_language() {
    for code in CODES {
        let source = read(code, "speech_additions.ftl");
        let incomplete = source
            .lines()
            .filter(|line| !line.starts_with("book-import-active ="))
            .collect::<Vec<_>>()
            .join("\n");
        assert_eq!(
            validate(code, &incomplete).err().as_deref(),
            Some("book-import-active: missing"),
            "{code}"
        );
    }
}

#[test]
fn rejects_missing_renamed_and_extra_variables() {
    let source = read("en", "speech_additions.ftl");
    let line = source.lines().find(|line| line.starts_with("higgs-merge-failed =")).unwrap();
    for (replacement, actual) in [
        ("", r#"{"stage"}"#),
        ("{ $reason }", r#"{"reason", "stage"}"#),
        ("{ $detail } { $reason }", r#"{"detail", "reason", "stage"}"#),
    ] {
        let changed = source.replace(line, &line.replace("{ $detail }", replacement));
        let expected = format!(r#"higgs-merge-failed: expected {{"detail", "stage"}}, got {actual}"#);
        assert_eq!(validate("en", &changed).err(), Some(expected));
    }
}

#[test]
fn rejects_a_duplicate_key() {
    let mut source = read("en", "speech_additions.ftl");
    source.push_str("\nbook-import-active = Duplicate\n");
    assert_eq!(validate("en", &source).err().as_deref(), Some("book-import-active: duplicate"));
}
