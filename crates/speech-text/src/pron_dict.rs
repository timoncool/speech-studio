//! Словарь произношения: замены, которые меняют только текст для синтеза. Записи глобальные (файл студии) и
//! проекта; у каждой — скоуп (язык, голос, движок), тип (`word` — слово или фраза с `*` по краям, как DIC
//! Balabolka; `regex` — регулярное выражение с `$N` и операторами регистра `\U \L \E \u \l`, как REX; `phonemes` —
//! фонемы, где движок их принимает), учёт регистра и границ слова. Порядок явный: запись выше срабатывает первой,
//! и то, что она заменила, нижние уже не трогают. Импорт словарей Balabolka `.dic`, `.rex`, `.bxd`.

use std::path::{Path, PathBuf};

use fancy_regex::{Captures, Regex};
use serde::{Deserialize, Serialize};
use speech_i18n::t;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct Entry {
    pub id: String,
    pub enabled: bool,
    /// `word`, `regex` или `phonemes`.
    pub kind: String,
    pub find: String,
    pub say: String,
    pub case_sensitive: bool,
    /// Для `word`: только целым словом (по краям — не буквы и не цифры).
    pub whole_word: bool,
    /// Пусто — любой.
    pub lang: String,
    pub voice: String,
    pub engine: String,
    pub note: String,
    /// `manual` или имя импортированного файла.
    pub source: String,
    /// Проверено ли правило на слух: пусто — нет, `approved` — звучит верно, `fix` — исправить.
    pub review: String,
}

impl Default for Entry {
    fn default() -> Self {
        Entry {
            id: String::new(),
            enabled: true,
            kind: "word".into(),
            find: String::new(),
            say: String::new(),
            case_sensitive: false,
            whole_word: true,
            lang: String::new(),
            voice: String::new(),
            engine: String::new(),
            note: String::new(),
            source: "manual".into(),
            review: String::new(),
        }
    }
}

pub const KINDS: [&str; 3] = ["word", "regex", "phonemes"];

/// Где применяется подготовка текста: язык блока, его голос и движок.
#[derive(Clone, Copy, Debug)]
pub struct Scope<'a> {
    pub lang: &'a str,
    pub voice: Option<&'a str>,
    pub engine: &'a str,
}

impl Entry {
    pub fn applies(&self, scope: &Scope) -> bool {
        self.enabled
            && !self.find.is_empty()
            && (self.lang.is_empty() || self.lang.eq_ignore_ascii_case(scope.lang))
            && (self.voice.is_empty() || scope.voice == Some(self.voice.as_str()))
            && (self.engine.is_empty() || self.engine == scope.engine)
    }
}

/// Шаблон `word` в регулярное выражение: `*` по краю — сколько угодно букв, удвоенный спецсимвол — сам символ.
fn word_pattern(find: &str) -> (String, bool, bool) {
    let mut body = String::new();
    let chars: Vec<char> = find.chars().collect();
    let (mut lead, mut trail) = (false, false);
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if "*#=$".contains(c) && chars.get(i + 1) == Some(&c) {
            body.push_str(&fancy_regex::escape(&c.to_string()));
            i += 2;
            continue;
        }
        if c == '*' {
            if i == 0 {
                lead = true;
            } else if i == chars.len() - 1 {
                trail = true;
            } else {
                body.push_str(r"[\p{L}\p{N}]*");
            }
            i += 1;
            continue;
        }
        body.push_str(&fancy_regex::escape(&c.to_string()));
        i += 1;
    }
    (body, lead, trail)
}

pub fn compile(e: &Entry) -> Result<Regex, String> {
    let flags = if e.case_sensitive { "" } else { "(?i)" };
    let pattern = match e.kind.as_str() {
        "regex" => format!("{flags}{}", e.find),
        _ => {
            let (body, lead, trail) = word_pattern(&e.find);
            let head = if lead { r"([\p{L}\p{N}]*)" } else { "()" };
            let tail = if trail { r"([\p{L}\p{N}]*)" } else { "()" };
            let edge = if e.whole_word { (r"(?<![\p{L}\p{N}])", r"(?![\p{L}\p{N}])") } else { ("", "") };
            format!("{flags}{}{head}{body}{tail}{}", edge.0, edge.1)
        }
    };
    Regex::new(&pattern).map_err(|err| format!("{}: {err}", e.find))
}
/// Запись набора с местом под её выражение: словарь в сотню тысяч слов нельзя собирать целиком на каждый блок, поэтому
/// выражение собирается при первом попадании слова в текст, а слово ищется простым вхождением — это в сотни раз дешевле.
pub struct Slot {
    pub entry: Entry,
    re: std::sync::OnceLock<Result<Regex, String>>,
}

impl Slot {
    /// Выражение записи; собирается один раз, при первом обращении.
    pub fn regex(&self) -> &Result<Regex, String> {
        self.re.get_or_init(|| compile(&self.entry))
    }
}

/// Собранные записи одного набора, в исходном порядке.
pub struct Compiled {
    pub(crate) content_key: u64,
    pub slots: Vec<Slot>,
    /// слово-подсказка → места записей: проверяются только те, чьё слово есть в тексте
    by_word: std::collections::HashMap<String, Vec<usize>>,
    /// записи без слова-подсказки: выражения, слова с `*` по краю, без границ слова и из нескольких частей
    others: Vec<usize>,
    /// записи с `*`: слово ищется по началу слова текста, выражение решает остальное
    wild: Vec<(String, usize)>,
}

/// Слова текста по тем же границам, что у `compile()`: `\p{L}`/`\p{N}` — не то же, что `char::is_alphanumeric()`
/// (тот считает буквой комбинирующие знаки вроде ивритских огласовок через `Other_Alphabetic`), а индекс обязан резать
/// текст тем же словом, какое видит выражение, иначе правило с границей слова до него не дойдёт.
fn word_runs(text: &str) -> impl Iterator<Item = &str> {
    static WORD: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    WORD.get_or_init(|| regex::Regex::new(r"[\p{L}\p{N}]+").expect("the word class is a valid expression"))
        .find_iter(text)
        .map(|found| found.as_str())
}

/// Слово вместе с комбинирующими знаками: знак, который сворачивается в букву (`α` + U+0345 — это `αι` для `(?i)`),
/// продолжает слово, которое видит выражение, а `word_runs` обрезал бы его на знаке.
fn marked_word_runs(text: &str) -> impl Iterator<Item = &str> {
    static MARKED: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    MARKED
        .get_or_init(|| regex::Regex::new(r"[\p{L}\p{N}][\p{L}\p{N}\p{M}]*").expect("the word-with-marks class is a valid expression"))
        .find_iter(text)
        .map(|found| found.as_str())
}

impl Compiled {
    pub fn content_key(&self) -> u64 { self.content_key }

    /// Места записей, которые могут сработать в тексте: чьё слово в нём встретилось, и все записи без подсказки. Текст
    /// режется по словам до сворачивания регистра: нижний регистр `İ` — это `i` и точка, и границы слов стали бы не те,
    /// что проверяет выражение.
    pub fn candidates(&self, text: &str) -> Vec<usize> {
        let mut found = self.others.clone();
        if !self.by_word.is_empty() || !self.wild.is_empty() {
            let mut lookup = |word: &str| {
                let folded = fold_key(word).into_owned();
                // a mark that keeps its own identity in folding is a boundary for the expression: the same word without it
                // is the key it matches (a folded iota followed by a combining acute is `αι`, not `αι` + acute)
                let mut keys = vec![folded];
                keys.extend(folded_parts(word));
                for key in keys {
                    if let Some(list) = self.by_word.get(key.as_str()) {
                        found.extend_from_slice(list);
                    }
                    for (prefix, index) in &self.wild {
                        if key.starts_with(prefix.as_str()) {
                            found.push(*index);
                        }
                    }
                }
            };
            for run in marked_word_runs(text) {
                for word in word_runs(run) {
                    lookup(word);
                }
                lookup(run);
            }
        }
        found.sort_unstable();
        found.dedup();
        found
    }
}

struct Cache {
    key: u64,
    compiled: std::sync::Arc<Compiled>,
}

fn cache() -> &'static std::sync::Mutex<Vec<Cache>> {
    static CACHE: std::sync::OnceLock<std::sync::Mutex<Vec<Cache>>> = std::sync::OnceLock::new();
    CACHE.get_or_init(|| std::sync::Mutex::new(Vec::new()))
}

/// Отпечаток содержимого: всё, что влияет на выражение; правка словаря его меняет, и кэш пересобирается.
pub(crate) fn content_key(entries: &[Entry]) -> u64 {
    let mut h = blake3::Hasher::new();
    for e in entries {
        for part in [&e.id, &e.kind, &e.find, &e.say, &e.lang, &e.voice, &e.engine] {
            h.update(&(part.len() as u64).to_le_bytes());
            h.update(part.as_bytes());
        }
        h.update(&[e.enabled as u8, e.case_sensitive as u8, e.whole_word as u8]);
    }
    let digest = h.finalize();
    u64::from_le_bytes(digest.as_bytes()[..8].try_into().unwrap_or([0; 8]))
}

/// Записи набора, собранные однажды для этого содержимого; выражения собираются по мере надобности.
pub fn compiled(entries: &[Entry]) -> std::sync::Arc<Compiled> {
    let key = content_key(entries);
    let mut guard = cache().lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(hit) = guard.iter().find(|hit| hit.key == key) {
        return hit.compiled.clone();
    }
    let mut slots = Vec::with_capacity(entries.len());
    let mut by_word: std::collections::HashMap<String, Vec<usize>> = std::collections::HashMap::new();
    let mut others = Vec::new();
    let mut wild: Vec<(String, usize)> = Vec::new();
    for (index, e) in entries.iter().enumerate() {
        // Запись ищется по первому слову: имена из Википедии почти все с дефисом или из нескольких слов, и без этого
        // весь словарь проверялся бы на каждом блоке с компиляцией выражений.
        match (e.kind.as_str(), first_word(e)) {
            (_, Some(word)) if e.find.contains('*') => {
                wild.push((word, index));
            }
            (_, Some(word)) => by_word.entry(word).or_default().push(index),
            (_, None) => others.push(index),
        }
        slots.push(Slot { entry: e.clone(), re: std::sync::OnceLock::new() });
    }
    let built = std::sync::Arc::new(Compiled { content_key: key, slots, by_word, others, wild });
    guard.retain(|hit| hit.key != key);
    guard.insert(0, Cache { key, compiled: built.clone() });
    guard.truncate(4);
    built
}

/// Место записи в индексе слов: нижний регистр — не то же, что свёртка регистра у выражения. `(?i)` считает `σ` и
/// конечную `ς` одной буквой, а `to_lowercase` оставляет их разными; ключ проходит через верхний регистр, чтобы обе
/// стороны попали в одну букву. Буквы, чей верхний регистр состоит из нескольких букв (`ß`), остаются как есть.
fn fold_key(s: &str) -> std::borrow::Cow<'_, str> {
    if s.chars().all(|c| fold_char(c) == c) {
        return std::borrow::Cow::Borrowed(s);
    }
    s.chars().map(fold_char).collect::<String>().into()
}

fn fold_char(c: char) -> char {
    let mut upper = c.to_uppercase();
    match (upper.next(), upper.next()) {
        (Some(first), None) => first.to_lowercase().next().unwrap_or(first),
        _ => c,
    }
}

/// The folded word split at combining marks that keep their own identity in folding: such a mark is a boundary for the
/// expression, so the word it matches ends before it (a folded iota followed by U+0301 matches `αι`, not `αι` + acute),
/// and the following letters are another word.
fn folded_parts(word: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut current = String::new();
    for ch in word.chars() {
        let folded = fold_char(ch);
        if folded == ch && !ch.is_alphanumeric() {
            if !current.is_empty() {
                parts.push(std::mem::take(&mut current));
            }
            continue;
        }
        current.push(folded);
    }
    if !current.is_empty() {
        parts.push(current);
    }
    parts
}

/// Первое слово записи в свёрнутом регистре — то, с чего начинается её поиск; `None`, если поиск начинается не с
/// буквы или цифры (выражение, знак, `*`), и если запись без границ слова может сработать в середине чужого слова: такие
/// проверяются всегда.
fn first_word(e: &Entry) -> Option<String> {
    if e.kind == "regex" || e.find.is_empty() || !e.whole_word {
        return None;
    }
    // the word the expression starts with, marks included: a mark that folds into a letter is part of it (`α` + U+0345 is
    // `αι` to the case-insensitive expression), and a hint cut at the mark would never be looked up for the folded text
    let word = marked_word_runs(&e.find).next().filter(|word| e.find.starts_with(*word))?;
    // a hint is only safe when its letters fold one to one: an uppercase letter that expands to two (`ᾀ` -> `ἈΙ`) keeps a
    // different hint than the lowercase while the expression matches both, and the rule would never be looked up
    if !word.chars().all(simple_case) {
        return None;
    }
    Some(fold_key(word).into_owned())
}

/// A letter whose case maps to one letter in both directions, so a folded word is a safe index hint for it.
fn simple_case(ch: char) -> bool {
    ch.to_lowercase().count() == 1 && ch.to_uppercase().count() == 1
}

/// Подстановка REX: `$N` и `\N` — группы, `\U…\E`, `\L…\E` — регистр до конца или до `\E`, `\u`, `\l` — следующая буква.
pub fn expand(caps: &Captures<'_, str>, template: &str) -> String {
    #[derive(Clone, Copy, PartialEq)]
    enum Mode {
        None,
        Upper,
        Lower,
    }
    let mut out = String::new();
    let mut mode = Mode::None;
    let mut next: Option<bool> = None;
    let push = |s: &str, out: &mut String, mode: Mode, next: &mut Option<bool>| {
        for ch in s.chars() {
            let ch: String = match (next.take(), mode) {
                (Some(true), _) => ch.to_uppercase().collect(),
                (Some(false), _) => ch.to_lowercase().collect(),
                (None, Mode::Upper) => ch.to_uppercase().collect(),
                (None, Mode::Lower) => ch.to_lowercase().collect(),
                (None, Mode::None) => ch.to_string(),
            };
            out.push_str(&ch);
        }
    };
    let chars: Vec<char> = template.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let digit_at = |k: usize| chars.get(k).and_then(|d| d.to_digit(10));
        if (c == '$' || c == '\\') && digit_at(i + 1).is_some() {
            let mut n = 0usize;
            let mut k = i + 1;
            while let Some(d) = digit_at(k) {
                n = n * 10 + d as usize;
                k += 1;
            }
            let group = caps.get(n).map(|m| m.as_str()).unwrap_or("");
            push(group, &mut out, mode, &mut next);
            i = k;
            continue;
        }
        if c == '\\' {
            match chars.get(i + 1) {
                Some('U') => mode = Mode::Upper,
                Some('L') => mode = Mode::Lower,
                Some('E') => mode = Mode::None,
                Some('u') => next = Some(true),
                Some('l') => next = Some(false),
                Some(other) => push(&other.to_string(), &mut out, mode, &mut next),
                None => push("\\", &mut out, mode, &mut next),
            }
            i += 2;
            continue;
        }
        push(&c.to_string(), &mut out, mode, &mut next);
        i += 1;
    }
    out
}

#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct Hit {
    pub id: String,
    pub from: String,
    pub to: String,
}

#[derive(Serialize, Clone, Debug, PartialEq, Default)]
pub struct Applied {
    pub text: String,
    pub hits: Vec<Hit>,
    /// Записи-фонемы, которые движок не принимает: что не сделано.
    pub ignored: Vec<String>,
    /// Записи с ошибкой в шаблоне.
    pub broken: Vec<(String, String)>,
}

/// Куски текста: свободные (их можно менять) и занятые (разметка синтеза и уже заменённое).
fn segments(text: &str) -> Vec<(String, bool)> {
    let mut out = Vec::new();
    let mut last = 0;
    for m in crate::stress::MARKUP.find_iter(text) {
        if m.start() > last {
            out.push((text[last..m.start()].to_string(), true));
        }
        out.push((m.as_str().to_string(), false));
        last = m.end();
    }
    if last < text.len() {
        out.push((text[last..].to_string(), true));
    }
    out
}

/// Применить записи сверху вниз; `phonemes_ok` — движок принимает фонемы `[[…]]`.
pub fn apply(text: &str, entries: &[Entry], scope: &Scope, phonemes_ok: bool) -> Applied {
    apply_compiled(text, &compiled(entries), scope, phonemes_ok)
}

pub fn apply_compiled(text: &str, compiled: &Compiled, scope: &Scope, phonemes_ok: bool) -> Applied {
    let mut segs = segments(text);
    let mut res = Applied::default();
    // Кандидаты ищутся по каждому свободному куску отдельно: замена может убрать разделитель, и тогда соседние куски
    // слились бы в слово, которого в тексте нет, а выражение следующей записи проверяет куски по границам, которые у
    // него действительно есть. Список собирается заново только после замены: без неё свободные куски те же.
    let candidates_of = |segs: &[(String, bool)]| {
        let mut candidates = Vec::new();
        for (seg, free) in segs {
            if *free {
                candidates.extend(compiled.candidates(seg));
            }
        }
        candidates.sort_unstable();
        candidates.dedup();
        candidates
    };
    let mut candidates = candidates_of(&segs);
    // `from` — первая ещё не проверенная запись, `cursor` ведёт по собранному списку.
    let (mut from, mut cursor) = (0usize, 0usize);
    loop {
        while cursor < candidates.len() && candidates[cursor] < from {
            cursor += 1;
        }
        let Some(&index) = candidates.get(cursor) else { break };
        cursor += 1;
        from = index + 1;
        let slot = &compiled.slots[index];
        let e = &slot.entry;
        if !e.applies(scope) {
            continue;
        }
        if e.kind == "phonemes" && !phonemes_ok {
            res.ignored.push(e.find.clone());
            continue;
        }
        let re = match slot.regex() {
            Ok(re) => re,
            Err(err) => {
                res.broken.push((e.id.clone(), err.clone()));
                continue;
            }
        };
        let mut next: Vec<(String, bool)> = Vec::new();
        for (seg, free) in &segs {
            if !*free {
                next.push((seg.clone(), false));
                continue;
            }
            let mut last = 0;
            for caps in re.captures_iter(seg.as_str()).flatten() {
                let m = caps.get(0).expect("whole");
                if m.as_str().is_empty() {
                    continue;
                }
                let to = match e.kind.as_str() {
                    "regex" => expand(&caps, &e.say),
                    "phonemes" => format!("[[{}]]", e.say),
                    _ => format!(
                        "{}{}{}",
                        caps.get(1).map(|g| g.as_str()).unwrap_or(""),
                        e.say,
                        caps.get(2).map(|g| g.as_str()).unwrap_or("")
                    ),
                };
                if m.start() > last {
                    next.push((seg[last..m.start()].to_string(), true));
                }
                res.hits.push(Hit { id: e.id.clone(), from: m.as_str().to_string(), to: to.clone() });
                next.push((to, false));
                last = m.end();
            }
            if last < seg.len() {
                next.push((seg[last..].to_string(), true));
            }
        }
        // Слово из замены само может сработать записью ниже, поэтому список для проверки собирается по тексту, каким
        // он стал: без замены он тот же, и собирать его на каждой отключённой записи незачем.
        let changed = next != segs;
        segs = next;
        if changed {
            candidates = candidates_of(&segs);
            cursor = 0;
        }
    }
    res.text = segs.into_iter().map(|(s, _)| s).collect();
    res
}

/// Сколько раз каждая запись сработала бы в тексте (без учёта порядка) — счётчик в окне словаря.
pub fn counts(text: &str, entries: &[Entry]) -> Vec<(String, usize)> {
    let compiled = compiled(entries);
    let mut seen: std::collections::HashMap<usize, usize> = std::collections::HashMap::new();
    for index in compiled.candidates(text) {
        let n = match compiled.slots[index].regex() {
            Ok(re) => re.find_iter(text).flatten().filter(|m| !m.as_str().is_empty()).count(),
            Err(_) => 0,
        };
        seen.insert(index, n);
    }
    compiled.slots.iter().enumerate().map(|(index, slot)| (slot.entry.id.clone(), seen.get(&index).copied().unwrap_or(0))).collect()
}

pub fn global_path(repo_root: &Path) -> PathBuf {
    repo_root.join("dictionaries").join("pronunciation.json")
}

#[derive(Serialize, Deserialize)]
struct File {
    #[serde(default)]
    version: u32,
    entries: Vec<Entry>,
}

pub fn load_global(repo_root: &Path) -> Vec<Entry> {
    std::fs::read_to_string(global_path(repo_root)).ok().and_then(|t| serde_json::from_str::<File>(&t).ok()).map(|f| f.entries).unwrap_or_default()
}

/// A render checks the file again at commit. Hash the bytes read, since a replacement can
/// have the same size and modification time, and parse exactly those bytes on a miss.
pub fn compiled_with_global(repo_root: &Path, local: &[Entry]) -> Result<std::sync::Arc<Compiled>, String> {
    struct Snapshot {
        global: blake3::Hash,
        local: u64,
        rules: std::sync::Arc<Compiled>,
    }
    static LAST: std::sync::Mutex<Option<Snapshot>> = std::sync::Mutex::new(None);
    let path = global_path(repo_root);
    let bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(compiled(local)),
        Err(e) => return Err(format!("{}: {e}", path.display())),
    };
    let global = blake3::hash(&bytes);
    let key = content_key(local);
    {
        let guard = LAST.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(hit) = guard.as_ref().filter(|s| s.global == global && s.local == key) {
            return Ok(hit.rules.clone());
        }
    }
    let file: File = serde_json::from_slice(&bytes).map_err(|e| format!("{}: {e}", path.display()))?;
    validate(&file.entries).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut entries = local.to_vec();
    entries.extend(file.entries);
    let rules = compiled(&entries);
    *LAST.lock().unwrap_or_else(|e| e.into_inner()) = Some(Snapshot { global, local: key, rules: rules.clone() });
    Ok(rules)
}

pub fn save_global(repo_root: &Path, entries: &[Entry]) -> Result<(), String> {
    validate(entries)?;
    let path = global_path(repo_root);
    std::fs::create_dir_all(path.parent().expect("a folder")).map_err(|e| e.to_string())?;
    let text = serde_json::to_string_pretty(&File { version: 1, entries: entries.to_vec() }).map_err(|e| e.to_string())?;
    crate::fs::write_atomic(&path, text.as_bytes())
}

/// Токен содержимого словаря: все поля всех записей по порядку. Список, прочитанный по страницам, сохраняется, только
/// пока файл, из которого его читали, — тот же самый список; сравниваются токены, а не записи по одной.
pub fn revision(entries: &[Entry]) -> String {
    let mut h = blake3::Hasher::new();
    for e in entries {
        for part in [&e.id, &e.kind, &e.find, &e.say, &e.lang, &e.voice, &e.engine, &e.note, &e.source, &e.review] {
            h.update(&(part.len() as u64).to_le_bytes());
            h.update(part.as_bytes());
        }
        h.update(&[e.enabled as u8, e.case_sensitive as u8, e.whole_word as u8]);
        h.update(b"\x1e");
    }
    h.finalize().to_hex()[..16].to_string()
}

/// Записи без пустого `find`, известного типа, с собирающимся шаблоном и уникальным id.
pub fn validate(entries: &[Entry]) -> Result<(), String> {
    let mut ids = std::collections::HashSet::new();
    for e in entries {
        if e.id.is_empty() || !ids.insert(e.id.as_str()) {
            return Err(t!("dict-bad-id", id = e.id.clone()));
        }
        if !KINDS.contains(&e.kind.as_str()) {
            return Err(t!("dict-bad-kind", kind = e.kind.clone()));
        }
        if e.find.trim().is_empty() {
            return Err(t!("dict-empty-find"));
        }
        if !["", "approved", "fix"].contains(&e.review.as_str()) {
            return Err(format!("review {} is not one of approved, fix or empty", e.review));
        }
        // у слова и фонем текст экранируется и выражением не является: собрать его нельзя не собрать, а на словаре в
        // сотню тысяч записей такая проверка — это сто тысяч выражений на каждое сохранение проекта
        if e.kind == "regex" {
            compile(e).map_err(|err| t!("dict-bad-pattern", detail = err))?;
        }
    }
    Ok(())
}

pub fn new_id() -> String {
    crate::ids::new_id()
}

/// Импорт словаря Balabolka по расширению: `.dic` (шаблоны), `.rex` (регулярные выражения), `.bxd` (оба вида).
pub fn import_balabolka(file_name: &str, bytes: &[u8]) -> Result<Vec<Entry>, String> {
    let text = decode(bytes);
    let ext = Path::new(file_name).extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    let source = file_name.to_string();
    let entries = match ext.as_str() {
        "dic" => text.lines().filter_map(|l| dic_line(l, &source)).collect::<Vec<_>>(),
        "rex" => text.lines().filter_map(|l| rex_line(l, &source)).collect(),
        "bxd" => bxd(&text, &source),
        _ => return Err(t!("dict-import-unknown", name = file_name.to_string())),
    };
    let mut entries = entries;
    if ext == "dic" {
        entries.sort_by(|a, b| b.case_sensitive.cmp(&a.case_sensitive).then(b.find.chars().count().cmp(&a.find.chars().count())));
    }
    // собрать можно только выражение: слово и фонемы экранируются и шаблоном не являются
    Ok(entries.into_iter().filter(|e| e.kind != "regex" || compile(e).is_ok()).collect())
}

fn decode(bytes: &[u8]) -> String {
    let b = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
    if bytes.starts_with(b"\xFF\xFE") {
        let units: Vec<u16> = bytes[2..].chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        return String::from_utf16_lossy(&units);
    }
    match std::str::from_utf8(b) {
        Ok(s) => s.to_string(),
        Err(_) => b.iter().map(|&c| cp1251(c)).collect(),
    }
}

/// Байт кодировки Windows-1251 (старые словари Balabolka) в символ.
fn cp1251(c: u8) -> char {
    match c {
        0x00..=0x7F => c as char,
        0xC0..=0xFF => char::from_u32(0x0410 + (c as u32 - 0xC0)).unwrap_or('?'),
        0xA8 => 'Ё',
        0xB8 => 'ё',
        0xB9 => '№',
        0x96 => '–',
        0x97 => '—',
        0xAB => '«',
        0xBB => '»',
        0xA0 => '\u{a0}',
        _ => '?',
    }
}

/// Левая часть до первого неэкранированного `=`; в DIC `==` — сам знак.
fn split_rule(line: &str, doubled_escape: bool) -> Option<(String, String)> {
    let chars: Vec<char> = line.chars().collect();
    let mut i = 0;
    let mut left = String::new();
    while i < chars.len() {
        let c = chars[i];
        if !doubled_escape && c == '\\' && chars.get(i + 1) == Some(&'=') {
            left.push_str("\\=");
            i += 2;
            continue;
        }
        if doubled_escape && c == '=' && chars.get(i + 1) == Some(&'=') {
            left.push_str("==");
            i += 2;
            continue;
        }
        if c == '=' {
            return Some((left, chars[i + 1..].iter().collect()));
        }
        left.push(c);
        i += 1;
    }
    None
}

fn dic_line(line: &str, source: &str) -> Option<Entry> {
    let line = line.trim_end_matches(['\r', '\n']);
    if line.trim().is_empty() || (line.starts_with('#') && !line.starts_with("##")) {
        return None;
    }
    let (case_sensitive, body) = match line.strip_prefix('$') {
        Some(rest) if !line.starts_with("$$") => (true, rest),
        _ => (false, line),
    };
    let (find, say) = split_rule(body, true)?;
    Some(Entry { id: new_id(), kind: "word".into(), find: find.replace("==", "="), say, case_sensitive, whole_word: true, source: source.into(), ..Default::default() })
}

fn rex_line(line: &str, source: &str) -> Option<Entry> {
    let line = line.trim_end_matches(['\r', '\n']);
    if line.trim().is_empty() || line.starts_with('#') {
        return None;
    }
    let (case_sensitive, body) = match line.strip_prefix('@') {
        Some(rest) => (true, rest),
        None => (false, line),
    };
    let (find, say) = split_rule(body, false)?;
    Some(Entry { id: new_id(), kind: "regex".into(), find: find.replace("\\=", "="), say, case_sensitive, whole_word: false, source: source.into(), ..Default::default() })
}

/// BXD: `Version=1`, `Delimiter=<символ>`, строка описания, дальше правила `id␃тип␃вкл␃…␃найти␃заменить␃заметка`;
/// тип 1 — шаблон DIC, 2 — регулярное выражение REX.
fn bxd(text: &str, source: &str) -> Vec<Entry> {
    let mut delim = '\u{3}';
    let mut out = Vec::new();
    for line in text.lines() {
        if let Some(d) = line.strip_prefix("Delimiter=") {
            delim = d.chars().next().unwrap_or(delim);
            continue;
        }
        let f: Vec<&str> = line.split(delim).collect();
        if f.len() < 9 || !matches!(f[1], "1" | "2") {
            continue;
        }
        let regex = f[1] == "2";
        let (find, say, note) = (f[f.len() - 3], f[f.len() - 2], f[f.len() - 1]);
        let (case_sensitive, find) = match (regex, find.strip_prefix(if regex { '@' } else { '$' })) {
            (_, Some(rest)) => (true, rest),
            (_, None) => (false, find),
        };
        out.push(Entry {
            id: new_id(),
            enabled: f[2] == "1",
            kind: if regex { "regex" } else { "word" }.into(),
            find: find.to_string(),
            say: say.to_string(),
            case_sensitive,
            whole_word: !regex,
            note: note.to_string(),
            source: source.into(),
            ..Default::default()
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn e(kind: &str, find: &str, say: &str) -> Entry {
        Entry { id: find.into(), kind: kind.into(), find: find.into(), say: say.into(), ..Default::default() }
    }

    const ANY: Scope = Scope { lang: "ru", voice: None, engine: "higgs" };

    #[test]
    fn compiled_snapshot_tracks_both_dictionaries_and_rejects_invalid_replacements() {
        let root = tempfile::tempdir().unwrap();
        let path = global_path(root.path());
        let local = e("word", "cat", "fox");
        let load = |entries: &[Entry]| compiled_with_global(root.path(), entries).map(|rules| rules.content_key());
        assert_eq!(load(&[]).unwrap(), content_key(&[]));
        let a = e("word", "red", "one");
        let b = e("word", "red", "two");
        save_global(root.path(), std::slice::from_ref(&a)).unwrap();
        let size = std::fs::metadata(&path).unwrap().len();
        assert_eq!(load(&[]).unwrap(), content_key(std::slice::from_ref(&a)));
        assert_eq!(load(std::slice::from_ref(&local)).unwrap(), content_key(&[local.clone(), a]));
        save_global(root.path(), std::slice::from_ref(&b)).unwrap();
        assert_eq!(std::fs::metadata(&path).unwrap().len(), size);
        assert_eq!(load(std::slice::from_ref(&local)).unwrap(), content_key(&[local, b]));
        for invalid in [r#"{"#, r#"{}"#, r#"{"entries":[{"id":"test","kind":"word","find":""}]}"#] {
            std::fs::write(&path, invalid).unwrap();
            assert!(load(&[]).unwrap_err().contains("pronunciation.json"));
        }
        std::fs::remove_file(path).unwrap();
        assert_eq!(load(&[]).unwrap(), content_key(&[]));
    }

    #[test]
    fn words_are_whole_case_free_and_wildcards_keep_the_rest() {
        let r = apply("Авто и автобиография, но не автомат. АВТО!", &[e("word", "авто", "афто")], &ANY, false);
        assert_eq!(r.text, "афто и автобиография, но не автомат. афто!");
        let r = apply("автобиография", &[e("word", "авто*", "афто")], &ANY, false);
        assert_eq!(r.text, "афтобиография");
    }

    #[test]
    fn the_upper_entry_wins_and_markup_is_not_touched() {
        let entries = [e("word", "крыса", "мышь"), e("word", "мышь", "хомяк")];
        let r = apply("крыса <|emotion:awe|> мышь", &entries, &ANY, false);
        assert_eq!(r.text, "мышь <|emotion:awe|> хомяк");
        let r = apply("<|emotion:awe|>", &[e("regex", "awe", "x")], &ANY, false);
        assert_eq!(r.text, "<|emotion:awe|>");
    }

    #[test]
    fn regex_groups_and_case_operators_work_like_balabolka() {
        let r = apply("test и Привет мир", &[e("regex", "(test)", r"\U$1\E!"), e("regex", r"(привет) (мир)", r"\u$2, \l$1")], &ANY, false);
        assert_eq!(r.text, "TEST! и Мир, привет");
    }

    #[test]
    fn scope_and_phonemes_are_respected() {
        let mut only_anna = e("word", "кот", "котик");
        only_anna.voice = "Anna".into();
        let r = apply("кот", &[only_anna.clone()], &ANY, false);
        assert_eq!(r.text, "кот");
        let r = apply("кот", &[only_anna], &Scope { voice: Some("Anna"), ..ANY }, false);
        assert_eq!(r.text, "котик");
        let r = apply("кот", &[e("phonemes", "кот", "k o t")], &ANY, false);
        assert_eq!((r.text.as_str(), r.ignored.len()), ("кот", 1));
    }

    #[test]
    fn balabolka_files_import() {
        let dic = "# comment\r\n$DOT=Департамент\r\nавто*=афто\r\n**=звёздочка\r\n";
        let d = import_balabolka("my.dic", dic.as_bytes()).unwrap();
        assert_eq!(d.len(), 3);
        assert!(d[0].case_sensitive && d[0].find == "DOT");
        let rex = "#c\n@(\\d+)\\=(\\d+)=$1 равно $2\n(test)=\\U$1\\E\n";
        let r = import_balabolka("x.rex", rex.as_bytes()).unwrap();
        assert_eq!((r[0].find.as_str(), r[0].say.as_str(), r[0].case_sensitive), ("(\\d+)=(\\d+)", "$1 равно $2", true));
        let bxd = "\u{feff}Version=1\r\nDelimiter=\u{3}\r\nT\u{3}A\u{3}D\r\nID1\u{3}1\u{3}1\u{3}1\u{3}0\u{3}0\u{3}0\u{3}Xmas\u{3}Christmas\u{3}\r\nID2\u{3}2\u{3}1\u{3}0\u{3}1\u{3}0\u{3}0\u{3}(www\\.)?(\\w+)\\.com\u{3}$2\u{3}note\r\n";
        let b = import_balabolka("s.bxd", bxd.as_bytes()).unwrap();
        assert_eq!(b.len(), 2);
        assert_eq!((b[0].kind.as_str(), b[1].kind.as_str(), b[1].say.as_str()), ("word", "regex", "$2"));
        assert_eq!(import_balabolka("a.dic", &[0xCA, 0xCE, 0xD2, b'=', 0xEA, 0xEE, 0xF2]).unwrap()[0].find, "КОТ");
    }

    #[test]
    fn a_removed_separator_keeps_the_free_segments_a_later_rule_checks() {
        let r = apply("foo-bar", &[e("regex", "-", ""), e("word", "bar", "BAZ")], &ANY, false);
        assert_eq!(r.text, "fooBAZ");
    }

    #[test]
    fn rules_that_cannot_fire_do_not_change_the_order_of_the_ones_that_do() {
        // отключённая, чужая по голосу и сломанная записи ничего не меняют, а записи ниже применяются в своём порядке
        let mut disabled = e("regex", "(foo)", "bar");
        disabled.enabled = false;
        let mut for_anna = e("word", "кот", "котик");
        for_anna.voice = "Anna".into();
        let entries = [disabled, for_anna, e("regex", "(", "x"), e("word", "кот", "кис")];
        let r = apply("кот и кот", &entries, &ANY, false);
        assert_eq!(r.text, "кис и кис", "the first applicable rule replaces every occurrence");
        assert_eq!(r.hits.len(), 2);
        assert_eq!(r.broken.len(), 1, "the broken rule is named once");
    }

    #[test]
    fn a_case_insensitive_rule_is_found_through_unicode_case_folding() {
        // (?i) считает σ и конечную ς одной буквой, а to_lowercase — нет; индекс слов обязан их свести.
        // В тексте Σ в конце слова, в записи — конечная сигма ς: без свёртки ключ записи не нашёлся бы в индексе.
        let entries = [e("word", "σοφιας", "софиас")];
        assert_eq!(apply("ΣΟΦΙΑΣ", &entries, &ANY, false).text, "софиас");
        assert_eq!(counts("ΣΟΦΙΑΣ", &entries), [("σοφιας".to_string(), 1)]);
    }

    #[test]
    fn a_word_boundary_is_the_unicode_class_the_expression_uses() {
        // Ивритская огласовка — комбинирующий знак: для `compile()` она не буква и не цифра, поэтому граница слова у `ב`
        // в `בָ` есть, а `char::is_alphanumeric()` считает её буквой (Other_Alphabetic). Индекс слов обязан резать текст
        // по классам выражения, иначе правило с границей слова не попадёт в кандидаты и не сработает.
        let entries = [e("word", "ב", "бет")];
        assert_eq!(apply("בָ", &entries, &ANY, false).text, "бет\u{05b8}");
        assert_eq!(counts("בָ", &entries), [("ב".to_string(), 1)]);
        assert_eq!(first_word(&entries[0]), Some("ב".to_string()), "the hint is the same word the expression matches");
    }

    #[test]
    fn a_mark_that_folds_into_a_letter_is_looked_up_with_its_word() {
        // `α` + U+0345 COMBINING GREEK YPOGEGRAMMENI folds to `αι`, which the case-insensitive expression matches even though
        // the plain word run stops at the mark: the run with its marks must be looked up too
        let entry = e("word", "αι", "альфа-йота");
        assert_eq!(apply("\u{3b1}\u{345}", std::slice::from_ref(&entry), &ANY, false).text, "альфа-йота");
        assert_eq!(counts("\u{3b1}\u{345}", std::slice::from_ref(&entry)), [("αι".to_string(), 1)]);
        // a plain combining mark after the folded one is a boundary for the expression, not part of the word
        // the expression matches the folded word; the combining acute after it is outside the match
        assert!(apply("\u{3b1}\u{345}\u{301}", std::slice::from_ref(&entry), &ANY, false).text.starts_with("альфа-йота"));
        // the acute is a boundary, not a joiner: the following letter is another word, so the rule still applies
        assert!(apply("\u{3b1}\u{345}\u{301}\u{3b2}", std::slice::from_ref(&entry), &ANY, false).text.starts_with("альфа-йота"));
        // and the plain tokens of a run with marks are still looked up: a rule for `e` matches `e` + U+0301 as before
        let plain = e("word", "e", "е");
        assert_eq!(apply("e\u{301}", std::slice::from_ref(&plain), &ANY, false).text, "е\u{301}");
    }

    #[test]
    fn a_rule_written_with_a_folding_mark_is_found_through_its_folded_hint() {
        // `α` + U+0345 COMBINING GREEK YPOGEGRAMMENI and `αι` are one word to the case-insensitive expression: the mark
        // folds to iota. The hint stored for the index must be that folded word, not the plain run that stops at the mark,
        // or the rule is excluded from candidates before its expression runs.
        let entry = e("word", "\u{3b1}\u{345}", "альфа-йота");
        assert_eq!(apply("\u{3b1}\u{3b9}", std::slice::from_ref(&entry), &ANY, false).text, "альфа-йота");
        assert_eq!(counts("\u{3b1}\u{3b9}", std::slice::from_ref(&entry)), [("\u{3b1}\u{345}".to_string(), 1)]);
        // the written form still matches, and both forms select the same rule
        assert_eq!(apply("\u{3b1}\u{345}", std::slice::from_ref(&entry), &ANY, false).text, "альфа-йота");
        // the index hint is the folded word too: the plain run would end at the mark and never be looked up
        assert_eq!(first_word(&entry), Some("\u{3b1}\u{3b9}".to_string()));
    }

    #[test]
    fn a_letter_whose_case_folds_to_two_letters_is_still_found() {
        // `ᾀ` and `ᾈ` have two-letter uppercase expansions while the case-insensitive expression matches both: the folded
        // word is no safe hint, so the rule is checked on every text instead of being skipped
        let entry = e("word", "ᾀ", "альфа");
        assert_eq!(apply("ᾈ", std::slice::from_ref(&entry), &ANY, false).text, "альфа");
        assert_eq!(counts("ᾈ", std::slice::from_ref(&entry)), [("ᾀ".to_string(), 1)]);
    }

    #[test]
    fn a_rule_with_a_dotted_capital_is_found_before_lowercasing_moves_the_letters() {
        // `İ` lowercases to `i` and a combining dot: lowercasing the text before splitting it would cut the word there
        let mut exact = e("word", "İstanbul", "Стамбул");
        exact.case_sensitive = true;
        assert_eq!(apply("İstanbul", std::slice::from_ref(&exact), &ANY, false).text, "Стамбул");
        assert_eq!(counts("İstanbul", std::slice::from_ref(&exact)), [("İstanbul".to_string(), 1)]);
    }

    #[test]
    fn a_rule_without_word_boundaries_matches_inside_a_longer_word() {
        let mut inside = e("word", "кот", "котик");
        inside.whole_word = false;
        let r = apply("котлета и кот", std::slice::from_ref(&inside), &ANY, false);
        assert_eq!(r.text, "котиклета и котик");
        assert_eq!(counts("котлета и кот", std::slice::from_ref(&inside)), [("кот".to_string(), 2)]);
        // границы слова выключены и у шаблона с `*`: он срабатывает не только с начала слова текста
        let mut tail = e("word", "от*", "отэ");
        tail.whole_word = false;
        assert_eq!(apply("котлета", std::slice::from_ref(&tail), &ANY, false).text, "котэлета");
        // в письме без пробелов границ слова у иероглифа нет вовсе
        let mut cjk = e("word", "猫", "猫咪");
        cjk.whole_word = false;
        assert_eq!(apply("我喜欢猫", std::slice::from_ref(&cjk), &ANY, false).text, "我喜欢猫咪");
        // от границ слова зависит отпечаток: кэш обязан собрать записи заново
        let mut bounded = inside.clone();
        bounded.whole_word = true;
        assert_ne!(content_key(std::slice::from_ref(&inside)), content_key(std::slice::from_ref(&bounded)));
    }
}
