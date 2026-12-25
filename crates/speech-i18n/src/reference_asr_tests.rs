use super::{test_language, text, CATALOGUES, LANGUAGES};
use fluent_templates::fluent_bundle::{FluentArgs, FluentBundle, FluentResource};
use std::collections::BTreeSet;
use std::path::Path;

const MESSAGES: [(&str, &[&str]); 4] = [
    ("voice-reference-asr-invalid", &[]),
    ("voice-reference-language-needed", &[]),
    ("voice-reference-asr-missing", &["name", "lang"]),
    ("voice-reference-asr-override", &["engine", "lang"]),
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

        // Fluent accepts unused arguments, and each variable must appear exactly once.
        let mut actual = BTreeSet::new();
        for placeable in value.split('{').skip(1) {
            let name = placeable
                .split_once('}')
                .and_then(|(expression, _)| expression.trim().strip_prefix('$'))
                .ok_or_else(|| format!("{key}: expected a variable"))?;
            if !actual.insert(name) {
                return Err(format!("{key}: repeated ${name}"));
            }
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
fn loader_matches_all_24_local_forms() {
    assert_eq!(LANGUAGES, ["en", "ru", "es", "fr", "pt", "zh"]);
    let mut forms = BTreeSet::new();
    for code in LANGUAGES {
        let _language = test_language(code);
        let mut bundle = validate(code, &read(code, "reference_asr.ftl"))
            .unwrap_or_else(|error| panic!("{code}: {error}"));
        for (key, names) in MESSAGES {
            let args: Vec<_> = names.iter().map(|&name| (name, format!("<{name}>"))).collect();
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
                assert_eq!(local.matches(value.as_str()).count(), 1, "{code} {key}: ${name} in {local}");
            }
            assert_eq!(text(key, &args), local, "{code} {key}");
            assert!(forms.insert(local.into_owned()), "{code} {key}: duplicate translation");
        }
        for file in ["server.ftl", "speech_additions.ftl"] {
            let other = FluentResource::try_new(read(code, file))
                .unwrap_or_else(|(_, errors)| panic!("{code} {file}: {errors:?}"));
            bundle.add_resource(other).unwrap_or_else(|errors| panic!("{code} {file}: {errors:?}"));
        }
    }
    assert_eq!(forms.len(), 24);
}

#[test]
fn rejects_a_key_missing_in_every_language() {
    for code in LANGUAGES {
        let incomplete = read(code, "reference_asr.ftl")
            .lines()
            .filter(|line| !line.starts_with("voice-reference-language-needed ="))
            .collect::<Vec<_>>()
            .join("\n");
        assert_eq!(
            validate(code, &incomplete).err().as_deref(),
            Some("voice-reference-language-needed: missing"),
            "{code}"
        );
    }
}

#[test]
fn rejects_missing_renamed_and_extra_variables() {
    let source = read("en", "reference_asr.ftl");
    for (replacement, actual) in [
        ("", r#"{"lang"}"#),
        ("{ $model }", r#"{"lang", "model"}"#),
        ("{ $engine } { $model }", r#"{"engine", "lang", "model"}"#),
    ] {
        let changed = source.replace("{ $engine }", replacement);
        let expected = format!(r#"voice-reference-asr-override: expected {{"engine", "lang"}}, got {actual}"#);
        assert_eq!(validate("en", &changed).err(), Some(expected));
    }
    let repeated = source.replace("{ $name }", "{ $name } { $name }");
    assert_eq!(validate("en", &repeated).err().as_deref(), Some("voice-reference-asr-missing: repeated $name"));
}

#[test]
fn rejects_a_duplicate_key() {
    let mut source = read("en", "reference_asr.ftl");
    source.push_str("\nvoice-reference-asr-invalid = Duplicate\n");
    assert_eq!(validate("en", &source).err().as_deref(), Some("voice-reference-asr-invalid: duplicate"));
}
