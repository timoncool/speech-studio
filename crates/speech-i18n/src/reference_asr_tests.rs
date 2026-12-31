use super::{test_language, text, tr, CATALOGUES, LANGUAGES};
use fluent_templates::fluent_bundle::{FluentArgs, FluentBundle, FluentResource, FluentValue};
use std::collections::{BTreeMap, BTreeSet};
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

type Signatures<'a> = BTreeMap<&'a str, BTreeSet<&'a str>>;
const ENGLISH: &str = include_str!("../locales/en/server.ftl");

fn server_signatures(source: &str) -> Result<Signatures<'_>, String> {
    let mut signatures = BTreeMap::new();
    let mut variables = None;
    let mut depth = 0;
    for line in source.lines() {
        if line.starts_with('#') {
            continue;
        }
        if line.starts_with(|c: char| c.is_ascii_alphabetic()) {
            let (key, _) = line.split_once('=').ok_or_else(|| format!("not a message: {line}"))?;
            let key = key.trim_end();
            if signatures.insert(key, BTreeSet::new()).is_some() {
                return Err(format!("{key}: duplicate"));
            }
            variables = signatures.get_mut(key);
        }
        // Selects span lines. A dollar in prose and braces in Fluent string literals are text.
        let mut chars = line.char_indices();
        while let Some((offset, ch)) = chars.next() {
            match ch {
                '{' => depth += 1,
                '}' => depth -= 1,
                '"' if depth > 0 => {
                    while let Some((_, literal)) = chars.next() {
                        match literal {
                            '\\' => { chars.next(); }
                            '"' => break,
                            _ => {}
                        }
                    }
                }
                '$' if depth > 0 => {
                    let name = line[offset + 1..].split(|c: char| {
                        !c.is_ascii_alphanumeric() && c != '-' && c != '_'
                    }).next().unwrap();
                    variables.as_mut().ok_or("variable outside message")?.insert(name);
                }
                _ => {}
            }
        }
    }
    Ok(signatures)
}

fn validate_server(code: &str, source: String, expected: &Signatures<'_>) -> Result<FluentBundle<FluentResource>, String> {
    let resource = FluentResource::try_new(source).map_err(|(_, errors)| format!("Fluent syntax: {errors:?}"))?;
    let actual = server_signatures(resource.source())?;
    for (key, names) in expected {
        let local = actual.get(key).ok_or_else(|| format!("{key}: missing"))?;
        if local != names {
            return Err(format!("{key}: expected {names:?}, got {local:?}"));
        }
    }
    if let Some(key) = actual.keys().find(|key| !expected.contains_key(**key)) {
        return Err(format!("{key}: unexpected"));
    }
    let mut bundle = FluentBundle::new(vec![code.parse().unwrap()]);
    bundle.set_use_isolating(false);
    bundle.add_resource(resource).map_err(|errors| format!("{errors:?}"))?;
    for key in expected.keys() {
        let message = bundle.get_message(key).ok_or_else(|| format!("{key}: missing"))?;
        if message.value().is_none() {
            return Err(format!("{key}: empty"));
        }
    }
    Ok(bundle)
}

fn compare_numeric(bundle: &FluentBundle<FluentResource>, code: &str, key: &str, names: &[&'static str]) {
    let pattern = bundle.get_message(key).unwrap().value().unwrap();
    for number in [1, 3, 5, 21] {
        let mut numeric = FluentArgs::new();
        for &name in names {
            numeric.set(name, number);
        }
        let mut errors = Vec::new();
        let local = bundle.format_pattern(pattern, Some(&numeric), &mut errors);
        assert!(errors.is_empty(), "{code} {key}: {errors:?}");
        assert!(!local.trim().is_empty() && local.trim() != key, "{code} {key}: {local:?}");
        let args = names.iter().map(|&name| (name, FluentValue::from(number))).collect();
        assert_eq!(tr(key, args), local, "{code} {key} {number}");
    }
}

#[test]
fn loader_matches_all_7000_server_forms() {
    let expected = server_signatures(ENGLISH).unwrap();
    assert_eq!(expected.len(), 1000);
    let mut checked = 0;
    for code in LANGUAGES {
        let _language = test_language(code);
        let bundle = validate_server(code, read(code, "server.ftl"), &expected)
            .unwrap_or_else(|error| panic!("{code}: {error}"));
        for (&key, names) in &expected {
            let args: Vec<_> = names.iter().map(|&name| {
                let value = if name == "decided" { "anime".to_owned() } else { format!("<{name}>") };
                (name, value)
            }).collect();
            let mut fluent_args = FluentArgs::new();
            for (name, value) in &args {
                fluent_args.set(*name, value.as_str());
            }
            let pattern = bundle.get_message(key).unwrap().value().unwrap();
            let mut errors = Vec::new();
            let local = bundle.format_pattern(pattern, Some(&fluent_args), &mut errors);
            assert!(errors.is_empty(), "{code} {key}: {errors:?}");
            assert!(!local.trim().is_empty() && local.trim() != key, "{code} {key}: {local:?}");
            assert_eq!(text(key, &args), local, "{code} {key}");
            compare_numeric(&bundle, code, key, &names.iter().copied().collect::<Vec<_>>());
            checked += 1;
        }
    }
    assert_eq!(checked, 7000);
}

#[test]
fn rejects_invalid_turkish_server_messages_without_english_fallback() {
    let expected = server_signatures(ENGLISH).unwrap();
    let source = read("tr", "server.ftl");
    let line = source.lines().find(|line| line.starts_with("common-read =")).unwrap();
    for replacement in [
        String::new(),
        "common-read =".to_owned(),
        format!("{line}\n{line}"),
        line.replace("common-read", "common-renamed"),
        line.replace("{ $path }", ""),
        line.replace("$path", "$file"),
        format!("{line} {{ $file-name }}"),
    ] {
        assert!(validate_server("tr", source.replace(line, &replacement), &expected).is_err(), "{replacement}");
    }
    let altered = source.replacen("{ $speakers ->", "{ $speaker-count ->", 1);
    assert!(validate_server("tr", altered, &expected).is_err());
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
fn loader_matches_all_28_local_forms() {
    assert_eq!(LANGUAGES, ["en", "ru", "es", "fr", "pt", "zh", "tr"]);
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
            compare_numeric(&bundle, code, key, names);
            assert!(forms.insert(local.into_owned()), "{code} {key}: duplicate translation");
        }
        for file in ["server.ftl", "speech_additions.ftl"] {
            let other = FluentResource::try_new(read(code, file))
                .unwrap_or_else(|(_, errors)| panic!("{code} {file}: {errors:?}"));
            bundle.add_resource(other).unwrap_or_else(|errors| panic!("{code} {file}: {errors:?}"));
        }
    }
    assert_eq!(forms.len(), 28);
}

#[test]
fn rejects_invalid_turkish_reference_messages_without_english_fallback() {
    let source = read("tr", "reference_asr.ftl");
    let line = source.lines().find(|line| line.starts_with("voice-reference-asr-override =")).unwrap();
    for replacement in [
        String::new(),
        "voice-reference-asr-override =".to_owned(),
        format!("{line}\n{line}"),
        line.replace("asr-override", "asr-renamed"),
        line.replace("{ $engine }", ""),
        line.replace("$engine", "$model"),
        format!("{line} {{ $model }}"),
    ] {
        assert!(validate("tr", &source.replace(line, &replacement)).is_err(), "{replacement}");
    }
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
