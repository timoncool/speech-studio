use std::collections::HashMap;

type Analysis = (String, Vec<String>);
pub(super) type Dictionary = HashMap<String, HashMap<String, Vec<Analysis>>>;

fn class(pos: &str) -> &str {
    match pos {
        "noun" | "name" | "proper noun" | "NOUN" | "PROPN" => "N",
        "verb" | "VERB" => "V",
        "adj" | "det" | "pron" | "num" | "participle" | "ADJ" | "DET" | "NUM" => "A",
        "PRON" => "AN",
        "adv" | "ADV" => "D",
        "prep" | "ADP" => "P",
        "conj" | "CONJ" | "SCONJ" => "C",
        "particle" | "PART" => "R",
        "intj" | "INTJ" => "I",
        other => other,
    }
}

const CASE: &[(&str, &str)] = &[
    ("nominative", "Nom"), ("genitive", "Gen"), ("partitive", "Gen"), ("dative", "Dat"),
    ("accusative", "Acc"), ("instrumental", "Ins"), ("locative", "Loc"),
    ("prepositional", "Loc"), ("vocative", "Voc"),
];

fn compatible((pos, tags): &Analysis, predicted: &str, features: &HashMap<&str, &str>) -> bool {
    let has = |name: &str| tags.iter().any(|s| s == name);
    let matches = |key: &str, allowed: &[&str]| features.get(key).is_none_or(|v| allowed.contains(v));
    let overlaps = |classes: &str| classes.chars().any(|c| predicted.contains(c));
    if pos == "UD" {
        let Some(sample) = tags.first() else { return false };
        let mut fields = sample.split('|');
        let mut classes = class(fields.next().unwrap());
        if classes == "V" {
            if sample.contains("|Case=") {
                classes = "A";
            } else if !fields.any(|s| s.starts_with("Mood=") || s.starts_with("Tense=") || s.starts_with("VerbForm=")) {
                classes = "VA";
            }
        }
        return overlaps(classes);
    }
    let mut classes = class(pos);
    if has("canonical") {
        return overlaps(classes) && match classes {
            "N" => matches("Case", &["Nom"]) && matches("Number", &["Sing", "Plur"]),
            "V" => matches("VerbForm", &["Inf"]),
            "A" => matches("Case", &["Nom", "Acc"]),
            _ => true,
        };
    }
    let accepts = |key: &str, mapping: &[(&str, &str)]| {
        features.get(key).is_none_or(|value| {
            !mapping.iter().any(|(name, _)| has(name))
                || mapping.iter().any(|(name, v)| has(name) && v == value)
        })
    };
    if pos == "adv" {
        classes = "DA";
    } else if pos == "verb" {
        if has("participle") && has("adverbial") {
            if !matches("VerbForm", &["Conv"]) {
                return false;
            }
        } else if has("participle") || has("short-form") || CASE.iter().any(|(name, _)| has(name)) {
            classes = "A";
        } else {
            if has("infinitive") && !matches("VerbForm", &["Inf"]) {
                return false;
            }
            if has("imperative") {
                if !matches("Mood", &["Imp"]) {
                    return false;
                }
            } else if has("past") || has("present") || has("future") {
                let tense = if has("past") { "Past" } else { "Nonpast" };
                if !matches("Mood", &["Ind"]) || !matches("Tense", &[tense]) {
                    return false;
                }
            }
            if !accepts("Person", &[("first-person", "1"), ("second-person", "2"), ("third-person", "3")]) {
                return false;
            }
        }
    }
    if !overlaps(classes) || !accepts("Case", CASE)
        || !accepts("Number", &[("singular", "Sing"), ("plural", "Plur")])
    {
        return false;
    }
    let gender = [("masculine", "Masc"), ("feminine", "Fem"), ("neuter", "Neut")];
    if (!has("plural") || has("singular")) && gender.iter().any(|(name, _)| has(name))
        && (!accepts("Gender", &gender) || (!has("singular") && !matches("Number", &["Sing"])))
    {
        return false;
    }
    !(has("short-form") || has("short")) || !predicted.contains('A') || features.contains_key("Variant")
}

pub(super) fn correct(
    dict: &Dictionary, key: &str, tag: &str, candidates: &[String], probabilities: &[f32], best: usize,
) -> usize {
    let Some(entry) = dict.get(key) else { return best };
    let mut fields = tag.split('|');
    let pos = fields.next().unwrap();
    if matches!(pos, "X" | "None" | "H" | "LATN" | "PUNCT" | "SYM")
        || candidates.iter().any(|c| !entry.contains_key(c))
    {
        return best;
    }
    let mut features: HashMap<_, _> = fields.filter_map(|s| s.split_once('=')).collect();
    if features.get("Tense").is_some_and(|v| *v != "Past") {
        features.insert("Tense", "Nonpast");
    }
    if pos == "VERB" && features.get("Person") == Some(&"2") && features.get("Number") == Some(&"Plur") {
        for key in ["Mood", "Tense", "VerbForm"] {
            features.remove(key);
        }
    }
    let mut replacement = None;
    for (i, candidate) in candidates.iter().enumerate() {
        let analyses = &entry[candidate];
        let canonical = |a: &Analysis| a.1 == ["canonical"];
        let only_canonical = analyses.iter().all(canonical);
        if probabilities[i] > 0.0 && analyses.iter().any(|a| (only_canonical || !canonical(a))
            && compatible(a, class(pos), &features))
        {
            if i == best {
                return best;
            }
            if replacement.is_none_or(|j: usize| probabilities[i] > probabilities[j]) {
                replacement = Some(i);
            }
        }
    }
    replacement.unwrap_or(best)
}

#[test]
fn ru2_context_morph_contradiction_only() {
    let dict = serde_json::from_str(r#"{"пили":{"п+или":[["verb",["past","plural"]]],"пил+и":[["verb",["imperative"]]]}}"#).unwrap();
    let candidates = ["п+или".into(), "пил+и".into()];
    let pick = |tag| correct(&dict, "пили", tag, &candidates, &[0.6, 0.4], 0);
    assert_eq!(pick("VERB|Mood=Imp|Number=Sing"), 1);
    assert_eq!(pick("VERB|Mood=Imp|Number=Plur|Person=2"), 0);
    assert_eq!(pick("NOUN"), 0);
}
