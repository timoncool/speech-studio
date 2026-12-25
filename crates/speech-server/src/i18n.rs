pub use speech_i18n::*;

#[cfg(test)]
mod tests {
    use super::*;
    use speech_i18n::fluent_templates::LanguageIdentifier;

    #[test]
    fn every_key_is_in_every_catalogue() {
        let mut keys = std::collections::BTreeSet::new();
        for path in sources() {
            keys.extend(regex_keys(&std::fs::read_to_string(&path).unwrap()));
        }
        assert!(!keys.is_empty());
        let defined = regex::Regex::new(r"(?m)^([a-z0-9-]+)\s*=").unwrap();
        let catalogues = std::path::Path::new(CATALOGUES);
        let mut missing = Vec::new();
        for code in LANGUAGES {
            let mut have = std::collections::BTreeSet::new();
            for entry in std::fs::read_dir(catalogues.join(code)).unwrap().flatten() {
                for found in defined.captures_iter(&std::fs::read_to_string(entry.path()).unwrap()) {
                    have.insert(found[1].to_string());
                }
            }
            missing.extend(keys.iter().filter(|key| !have.contains(*key)).map(|key| format!("{code}: {key}")));
        }
        assert!(missing.is_empty(), "keys missing from catalogues: {missing:?}");
    }

    /// The source files of every crate of the workspace except `speech-i18n`, whose own sources only document the macro.
    fn sources() -> Vec<std::path::PathBuf> {
        let mut found = Vec::new();
        let crates = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let mut stack: Vec<std::path::PathBuf> =
            std::fs::read_dir(&crates).unwrap().flatten().filter(|entry| entry.file_name() != "speech-i18n").map(|entry| entry.path().join("src")).filter(|path| path.is_dir()).collect();
        while let Some(dir) = stack.pop() {
            for entry in std::fs::read_dir(&dir).unwrap().flatten() {
                let path = entry.path();
                if path.is_dir() {
                    stack.push(path);
                } else if path.extension().is_some_and(|extension| extension == "rs") && path.file_name().is_some_and(|name| name != "i18n.rs") {
                    found.push(path);
                }
            }
        }
        found
    }

    fn at_boundary(code: &str, i: usize) -> bool {
        !code[..i].ends_with(|c: char| c.is_alphanumeric() || c == '_')
    }

    // Byte offsets match regex captures. Literals stay whole so the key can still be read.
    fn tokens(code: &str) -> impl Iterator<Item = (usize, &str)> + Clone + '_ {
        let mut i = 0;
        std::iter::from_fn(move || loop {
            let start = i;
            let rest = &code[start..];
            let first = rest.chars().next()?;
            i += first.len_utf8();
            if rest.starts_with("//") {
                i = rest.find('\n').map_or(code.len(), |n| start + n);
                continue;
            }
            if rest.starts_with("/*") {
                i += 1;
                let mut depth = 1;
                while i < code.len() && depth > 0 {
                    if code[i..].starts_with("/*") {
                        depth += 1;
                        i += 2;
                    } else if code[i..].starts_with("*/") {
                        depth -= 1;
                        i += 2;
                    } else {
                        i += code[i..].chars().next().unwrap().len_utf8();
                    }
                }
                continue;
            }
            if (first == 'r' || rest.starts_with("br")) && at_boundary(code, start) {
                let prefix = if first == 'r' { 1 } else { 2 };
                let hashes = rest[prefix..].bytes().take_while(|&b| b == b'#').count();
                if rest.as_bytes().get(prefix + hashes) == Some(&b'"') {
                    let body = start + prefix + hashes + 1;
                    let close = format!("\"{}", &rest[prefix..prefix + hashes]);
                    i = code[body..].find(&close).map_or(code.len(), |n| body + n + close.len());
                }
            } else if first == '"' || rest.starts_with("'\\") {
                let mut chars = code[i..].char_indices();
                i = code.len();
                while let Some((offset, c)) = chars.next() {
                    if c == '\\' {
                        chars.next();
                    } else if c == first {
                        i = start + offset + 2;
                        break;
                    }
                }
            } else if first == '\'' && rest.chars().nth(2) == Some('\'') {
                i += code[i..].chars().next().unwrap().len_utf8() + 1;
            }
            return Some((start, &code[start..i]));
        })
    }

    fn regex_keys(code: &str) -> Vec<String> {
        static PATTERN: std::sync::LazyLock<regex::Regex> =
            std::sync::LazyLock::new(|| regex::Regex::new(r#"\bt!\(\s*"([a-z0-9-]+)""#).unwrap());
        let mut positions = tokens(code).peekable();
        let mut keys = Vec::new();
        for found in PATTERN.captures_iter(code) {
            let start = found.get(0).unwrap().start();
            while positions.next_if(|&(i, _)| i < start).is_some() {}
            if positions.peek().is_some_and(|&(i, _)| i == start) {
                keys.push(found[1].to_owned());
            }
        }
        keys
    }

    /// Every `t!` call of `code`: its key and the names of the arguments it passes. Comments, strings and
    /// character literals are skipped, so only real calls count.
    fn calls(code: &str) -> Vec<(String, Vec<String>)> {
        let mut out = Vec::new();
        let mut source = tokens(code);
        while let Some((i, token)) = source.next() {
            if token != "t" || !code[i..].starts_with("t!(") || !at_boundary(code, i) {
                continue;
            }
            let mut parts = vec![String::new()];
            let mut depth = 0usize;
            // Keep the outer scan independent of the argument scan for nested calls.
            for (_, part) in source.clone().skip(2) {
                match part {
                    "(" | "[" | "{" => depth += 1,
                    ")" if depth == 0 => {
                        let key = parts[0].trim().trim_matches('"').to_string();
                        let names = parts[1..]
                            .iter()
                            .filter(|part| !part.trim().is_empty())
                            .map(|part| part.split('=').next().unwrap().trim().to_string())
                            .collect();
                        out.push((key, names));
                        break;
                    }
                    ")" | "]" | "}" if depth > 0 => depth -= 1,
                    "," if depth == 0 => {
                        parts.push(String::new());
                        continue;
                    }
                    _ => {}
                }
                parts.last_mut().unwrap().push_str(part);
            }
        }
        out
    }

    fn assert_scans(code: &str, expected: &[(&str, &[&str])]) {
        let actual = calls(code);
        let expected_calls: Vec<_> = expected.iter().map(|&(key, names)| {
            (key.to_owned(), names.iter().map(|name| name.to_string()).collect::<Vec<_>>())
        }).collect();
        assert_eq!(actual, expected_calls);
        assert_eq!(regex_keys(code), expected.iter().map(|&(key, _)| key).collect::<Vec<_>>());
    }

    #[test]
    fn finds_call_after_journal_source() {
        let mut code = include_str!("app/journal.rs").to_owned();
        assert_scans(&code, &[]);
        code.push_str(r#"
            crate::t!("common-read", path = "a.wav", error = "denied");
        "#);
        assert_scans(&code, &[("common-read", &["path", "error"])]);
    }

    #[test]
    fn raw_strings_and_bytes_are_single_arguments() {
        for prefix in ["r", "br"] {
            for count in [0, 1, 2, 255] {
                let hashes = "#".repeat(count);
                let body = match count {
                    0 => r"t!(, ) ] } \",
                    1 => r#"{"text":"ok"}
{"text":"unfinished
t!("fake"), ) ] } \"#,
                    _ => r##"short "# t!("fake"), ) ] } \"##,
                };
                let literal = format!("{prefix}{hashes}\"{body}\"{hashes}");
                let code = format!(r#"
                    let data = {literal};
                    t!("first", data = {literal}, next = wrap({literal}, [1, 2]));
                    crate::t!("second", path = "ok");
                "#);
                assert_scans(&code, &[("first", &["data", "next"]), ("second", &["path"])]);
            }
        }
    }

    #[test]
    fn skips_comments_escapes_chars_and_identifier_suffixes() {
        let code = r###"
            let text = "Кавычка \" t!(\"escaped\"), ) \\";
            let bytes = b"\"), t!(\"bytes\")";
            let chars = ['"', '\'', '\\', '\u{22}', 'я', b')'];
            // t!("line")
            /* /* nested */ t!("block") */
            color#"ordinary"; abbr#"ordinary"; _br#"ordinary";
            print!("suffix");
            t!("outer", /* t!("comment") */ value = wrap("),\"", ')', [1, 2]),
                detail = crate::t!("inner", count = 1),);
            t!("last")
        "###;
        assert_scans(code, &[("outer", &["value", "detail"]), ("inner", &["count"]), ("last", &[])]);
    }

    #[test]
    fn truncated_input_keeps_previous_calls() {
        for tail in [
            r###"br##"t!("fake")"#"###,
            r###"r##"t!("fake")""###,
            "\"unfinished\\",
            "/* t!(\"fake\") *",
            "// t!(\"fake\")",
            "'",
            "'x",
            "'\\",
            "'\\u{22}",
        ] {
            let code = format!(r#"t!("first"); t!("second", count = 2); {tail}"#);
            assert_scans(&code, &[("first", &[]), ("second", &["count"])]);
            let incomplete = format!(r#"t!("first"); t!("partial", value = {tail}"#);
            assert_eq!(calls(&incomplete), [("first".to_owned(), Vec::new())]);
        }
    }

    /// Every `t!` call formats in every language with exactly the arguments it passes: a message that
    /// refers to an argument the call does not give fails here, where at run time `tr` would hand back the
    /// bare key.
    #[test]
    fn every_call_formats_in_every_language_with_its_arguments() {
        use fluent_templates::fluent_bundle::{FluentArgs, FluentBundle, FluentResource};
        let mut all = Vec::new();
        for path in sources() {
            let place = path.file_name().unwrap().to_string_lossy().to_string();
            all.extend(calls(&std::fs::read_to_string(&path).unwrap()).into_iter().map(|(key, names)| (place.clone(), key, names)));
        }
        assert!(all.len() > 300, "the calls were not found: {}", all.len());
        let catalogues = std::path::Path::new(CATALOGUES);
        let mut problems = Vec::new();
        for code in LANGUAGES {
            let mut bundle = FluentBundle::new(vec![code.parse::<LanguageIdentifier>().unwrap()]);
            bundle.set_use_isolating(false);
            for entry in std::fs::read_dir(catalogues.join(code)).unwrap().flatten() {
                let resource = FluentResource::try_new(std::fs::read_to_string(entry.path()).unwrap())
                    .unwrap_or_else(|(_, errors)| panic!("{code}: {errors:?}"));
                bundle.add_resource(resource).unwrap_or_else(|errors| panic!("{code}: {errors:?}"));
            }
            for (place, key, names) in &all {
                let Some(pattern) = bundle.get_message(key).and_then(|message| message.value()) else {
                    problems.push(format!("{code} {place}: {key} is not in the catalogue"));
                    continue;
                };
                for count in [1, 3, 5, 21] {
                    let mut args = FluentArgs::new();
                    for name in names {
                        args.set(name.clone(), count);
                    }
                    let mut errors = Vec::new();
                    bundle.format_pattern(pattern, Some(&args), &mut errors);
                    if !errors.is_empty() {
                        problems.push(format!("{code} {place}: {key} with {names:?}: {errors:?}"));
                        break;
                    }
                }
            }
        }
        assert!(problems.is_empty(), "{} messages do not format:\n{}", problems.len(), problems.join("\n"));
    }

}
