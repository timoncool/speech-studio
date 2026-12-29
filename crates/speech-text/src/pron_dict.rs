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
    pub slots: Vec<Slot>,
    key: u64,
    /// слово-подсказка → места записей: проверяются только те, чьё слово есть в тексте
    by_word: std::collections::HashMap<String, Vec<usize>>,
    /// записи без слова-подсказки: выражения, слова с `*` по краю, без границ слова и из нескольких частей
    others: Vec<usize>,
    /// записи с `*`: слово ищется по началу слова текста, выражение решает остальное
    wild: Vec<(String, usize)>,
}

/// U+0345 — знак, но при (?i) он равнозначен букве ι. Остальные огласовки и ударения остаются границами.
fn word_runs(text: &str, with_iota: bool) -> impl Iterator<Item = &str> {
    use std::sync::LazyLock;
    static WORD: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"[\p{L}\p{N}]+").expect("word class"));
    static WITH_IOTA: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"[\p{L}\p{N}\u{0345}]+").expect("word class with iota"));
    let pattern = if with_iota { &WITH_IOTA } else { &WORD };
    pattern.find_iter(text).map(|found| found.as_str())
}

impl Compiled {
    pub fn content_key(&self) -> u64 {
        self.key
    }

    /// Места записей, которые могут сработать в тексте: чьё слово в нём встретилось, и все записи без подсказки.
    pub fn candidates(&self, text: &str) -> Vec<usize> {
        let mut found = self.others.clone();
        if !self.by_word.is_empty() || !self.wild.is_empty() {
            let extra = text.contains('\u{345}').then(|| word_runs(text, true).filter(|word| word.contains('\u{345}')));
            for word in word_runs(text, false).chain(extra.into_iter().flatten()) {
                let key = fold_key(word);
                if let Some(list) = self.by_word.get(key.as_ref()) {
                    found.extend_from_slice(list);
                }
                for (prefix, index) in &self.wild {
                    if key.starts_with(prefix.as_str()) {
                        found.push(*index);
                    }
                }
            }
        }
        found.sort_unstable();
        found.dedup();
        found
    }
}

struct Cache {
    /// Граница между отдельно проверенными словарями и хеш прочитанного глобального файла.
    global: Option<(usize, blake3::Hash)>,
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
        for part in [&e.id, &e.kind, &e.find, &e.say, &e.lang, &e.voice, &e.engine, &e.note, &e.source, &e.review] {
            h.update(&(part.len() as u64).to_le_bytes());
            h.update(part.as_bytes());
        }
        h.update(&[e.enabled as u8, e.case_sensitive as u8, e.whole_word as u8]);
    }
    let digest = h.finalize();
    u64::from_le_bytes(digest.as_bytes()[..8].try_into().expect("eight digest bytes"))
}

/// Записи набора, собранные однажды для этого содержимого; выражения собираются по мере надобности.
pub fn compiled(entries: &[Entry]) -> std::sync::Arc<Compiled> {
    cached_entries(entries, None)
}

fn cached_entries(entries: &[Entry], global: Option<(usize, blake3::Hash)>) -> std::sync::Arc<Compiled> {
    let key = content_key(entries);
    let mut guard = cache().lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(hit) = guard.iter_mut().find(|hit| {
        hit.compiled.key == key && hit.compiled.slots.iter().map(|slot| &slot.entry).eq(entries)
    }) {
        if global.is_some() {
            hit.global = global;
        }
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
    let built = std::sync::Arc::new(Compiled { slots, key, by_word, others, wild });
    guard.insert(0, Cache { global, compiled: built.clone() });
    guard.truncate(4);
    built
}

/// Верхний регистр сводит σ и ς, а также ι и U+0345 к общей букве без изменения границ исходного слова.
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

/// Первое слово записи в свёрнутом регистре — то, с чего начинается её поиск; `None`, если поиск начинается не с
/// буквы или цифры (выражение, знак, `*`), и если запись без границ слова может сработать в середине чужого слова: такие
/// проверяются всегда.
fn first_word(e: &Entry) -> Option<String> {
    if e.kind == "regex" || e.find.is_empty() || !e.whole_word {
        return None;
    }
    let word = word_runs(&e.find, !e.case_sensitive).next().filter(|word| e.find.starts_with(*word))?;
    // Полное преобразование вроде ᾀ → ἈΙ не воспроизводит простую свёртку (?i) для ᾀ и ᾈ.
    if !e.case_sensitive && word.chars().any(|c| c.to_uppercase().nth(1).is_some()) {
        return None;
    }
    Some(fold_key(word).into_owned())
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
    apply_observed(text, compiled, scope, phonemes_ok, None)
}

pub(crate) fn apply_observed(
    text: &str,
    compiled: &Compiled,
    scope: &Scope,
    phonemes_ok: bool,
    mut observe: Option<&mut dyn FnMut(&[(std::ops::Range<usize>, usize)], &str)>,
) -> Applied {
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
        let mut edits = Vec::new();
        let mut offset = 0;
        for (seg, free) in &segs {
            let base = offset;
            offset += seg.len();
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
                if observe.is_some() {
                    edits.push((base + m.start()..base + m.end(), to.len()));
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
            if let Some(observer) = observe.as_deref_mut() {
                observer(&edits, &e.id);
            }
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

#[derive(Serialize, Deserialize, Default)]
struct File {
    #[serde(default)]
    version: u32,
    entries: Vec<Entry>,
}

/// Проверенный снимок: проект имеет приоритет, а идентификаторы уникальны только внутри своего словаря.
pub fn compiled_with_global(repo_root: &Path, local: &[Entry]) -> Result<std::sync::Arc<Compiled>, String> {
    let path = global_path(repo_root);
    let bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            validate(local).map_err(|err| format!("{} (project): {err}", path.display()))?;
            return Ok(compiled(local));
        }
        Err(err) => return Err(format!("{}: {err}", path.display())),
    };
    let global = (local.len(), blake3::hash(&bytes));
    {
        let guard = cache().lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(hit) = guard.iter().find(|hit| {
            hit.global == Some(global) && hit.compiled.slots[..local.len()].iter().map(|slot| &slot.entry).eq(local)
        }) {
            return Ok(hit.compiled.clone());
        }
    }
    validate(local).map_err(|err| format!("{} (project): {err}", path.display()))?;
    let file: File = serde_json::from_slice(&bytes).map_err(|err| format!("{}: {err}", path.display()))?;
    validate(&file.entries).map_err(|err| format!("{}: {err}", path.display()))?;
    let mut entries = Vec::with_capacity(local.len() + file.entries.len());
    entries.extend_from_slice(local);
    entries.extend(file.entries);
    Ok(cached_entries(&entries, Some(global)))
}

pub fn load_global(repo_root: &Path) -> Vec<Entry> {
    std::fs::read_to_string(global_path(repo_root)).ok().and_then(|t| serde_json::from_str::<File>(&t).ok()).map(|f| f.entries).unwrap_or_default()
}

pub fn save_global(repo_root: &Path, entries: &[Entry]) -> Result<(), String> {
    validate(entries)?;
    let path = global_path(repo_root);
    std::fs::create_dir_all(path.parent().expect("a folder")).map_err(|e| e.to_string())?;
    let text = serde_json::to_string_pretty(&File { version: 1, entries: entries.to_vec() }).map_err(|e| e.to_string())?;
    crate::fs::write_atomic(&path, text.as_bytes())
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

    fn exhaustive(text: &str, entries: &[Entry], phonemes_ok: bool) -> Applied {
        let mut parts = segments(text);
        let mut result = Applied::default();
        for entry in entries.iter().filter(|entry| entry.applies(&ANY)) {
            if entry.kind == "phonemes" && !phonemes_ok {
                result.ignored.push(entry.find.clone());
                continue;
            }
            let re = compile(entry).unwrap();
            let mut next = Vec::new();
            for (part, free) in parts {
                if !free {
                    next.push((part, false));
                    continue;
                }
                let mut start = 0;
                for captures in re.captures_iter(part.as_str()) {
                    let captures = captures.unwrap();
                    let whole = captures.get(0).unwrap();
                    if whole.start() == whole.end() {
                        continue;
                    }
                    if start < whole.start() {
                        next.push((part[start..whole.start()].to_owned(), true));
                    }
                    let to = match entry.kind.as_str() {
                        "regex" => expand(&captures, &entry.say),
                        "phonemes" => format!("[[{}]]", entry.say),
                        _ => format!("{}{}{}", captures.get(1).unwrap().as_str(), entry.say, captures.get(2).unwrap().as_str()),
                    };
                    result.hits.push(Hit { id: entry.id.clone(), from: whole.as_str().into(), to: to.clone() });
                    next.push((to, false));
                    start = whole.end();
                }
                if start < part.len() {
                    next.push((part[start..].to_owned(), true));
                }
            }
            parts = next;
        }
        result.text = parts.into_iter().map(|(s, _)| s).collect();
        result
    }

    #[test]
    fn unicode_candidates_agree_with_direct_expressions() {
        for (find, text) in [
            ("αι", "α\u{345} α\u{345}\u{301} α\u{345}β"),
            ("α\u{345}", "αι αί αι\u{301} αιβ"),
            ("αιβ", "α\u{345}β"),
            ("α\u{345}β", "αιβ"),
            ("ι", "\u{345}"),
            ("α", "α\u{345}"),
            ("e", "e\u{301} é"),
            ("e\u{301}", "é E\u{301}"),
            ("İzmir", "İzmir izmir"),
            ("ᾀ", "ᾈ ᾀ"),
            ("ᾈ", "ᾀ"),
            ("σ", "Σ ς"),
            ("ב", "בָ"),
            ("ёлка", "ЁЛКА елка ё\u{301}лка"),
            ("ко\u{301}т", "ко\u{301}т кот"),
            ("αι*", "α\u{345}β"),
        ] {
            for case_sensitive in [false, true] {
                let entries = [Entry { case_sensitive, ..e("word", find, "ok") }];
                let expected = exhaustive(text, &entries, true);
                assert_eq!(apply(text, &entries, &ANY, true), expected, "{find:?} {text:?} {case_sensitive}");
                assert_eq!(counts(text, &entries), [(find.to_owned(), expected.hits.len())]);
            }
        }
    }

    #[test]
    fn indexed_rules_keep_the_order_of_direct_segment_matches() {
        let entries = [
            Entry { enabled: false, ..e("word", "αι", "disabled") },
            Entry { lang: "en".into(), ..e("word", "αι", "other") },
            e("regex", "(pre)", "$1"),
            e("word", "αι", "кот"),
            e("word", "α\u{345}", "second"),
            e("word", "кот*", "дом"),
            e("phonemes", "ᾀ", "a"),
            e("regex", "joy", "x"),
        ];
        let text = "preα\u{345} αι котик <|emotion:joy|> ᾈ";
        for phonemes_ok in [false, true] {
            let expected = exhaustive(text, &entries, phonemes_ok);
            assert!(expected.hits.len() >= 4);
            assert_eq!(apply(text, &entries, &ANY, phonemes_ok), expected);
        }
    }

    #[test]
    fn snapshots_follow_file_content_project_order_and_scope() {
        let root = tempfile::tempdir().unwrap();
        let path = global_path(root.path());
        let snapshot = |entries: &[Entry]| compiled_with_global(root.path(), entries).unwrap();
        let speak = |rules: &Compiled| apply_compiled("cat dog", rules, &ANY, false).text;
        let mut local = [e("word", "cat", "first"), Entry { id: "other".into(), ..e("word", "cat", "second") }];
        let missing = snapshot(&local);
        assert_eq!(speak(&missing), "first dog");
        assert!(!path.exists());
        let mut global = [e("word", "cat", "third"), e("word", "dog", "one")];
        save_global(root.path(), &global).unwrap();
        let first = snapshot(&local);
        assert_eq!(speak(&first), "first one");
        assert_eq!(first.content_key(), snapshot(&local.clone()).content_key());
        let size = std::fs::metadata(&path).unwrap().len();
        global[1].say = "two".into();
        save_global(root.path(), &global).unwrap();
        assert_eq!(std::fs::metadata(&path).unwrap().len(), size);
        let second = snapshot(&local);
        assert_ne!(first.content_key(), second.content_key());
        assert_eq!(speak(&second), "first two");
        assert_eq!(speak(&first), "first one");
        local.swap(0, 1);
        let reordered = snapshot(&local);
        assert_ne!(second.content_key(), reordered.content_key());
        assert_eq!(speak(&reordered), "second two");
        local[0].say = "edited".into();
        assert_eq!(speak(&snapshot(&local)), "edited two");
        local[0].voice = "Anna".into();
        local[1].enabled = false;
        assert_eq!(speak(&snapshot(&local)), "third two");
        std::fs::remove_file(&path).unwrap();
        assert_eq!(speak(&snapshot(&local)), "cat dog");
        save_global(root.path(), &global).unwrap();
        assert_eq!(speak(&snapshot(&local)), "third two");
    }

    #[test]
    fn invalid_snapshots_never_replace_or_reuse_the_previous_dictionary() {
        let root = tempfile::tempdir().unwrap();
        let path = global_path(root.path());
        let rule = e("word", "cat", "kitten");
        save_global(root.path(), std::slice::from_ref(&rule)).unwrap();
        let valid = compiled_with_global(root.path(), &[]).unwrap();
        let check_error = |local: &[Entry]| {
            let err = compiled_with_global(root.path(), local).err().expect("invalid dictionary");
            assert!(err.contains(&path.display().to_string()), "{err}");
            assert_eq!(apply_compiled("cat", &valid, &ANY, false).text, "kitten");
        };
        check_error(&[rule.clone(), rule]);
        check_error(&[e("regex", "(", "")]);
        for json in [
            "{",
            "{}",
            r#"{"entries":null}"#,
            r#"{"entries":[{"id":"x","find":"(" ,"kind":"regex"}]}"#,
            r#"{"entries":[{"id":"x","find":""}]}"#,
            r#"{"entries":[{"id":"x","find":"cat"},{"id":"x","find":"dog"}]}"#,
        ] {
            std::fs::write(&path, json).unwrap();
            check_error(&[]);
            assert_eq!(std::fs::read_to_string(&path).unwrap(), json);
        }
        std::fs::write(&path, r#"{"entries":[]}"#).unwrap();
        assert!(compiled_with_global(root.path(), &[]).unwrap().slots.is_empty());
        std::fs::remove_file(&path).unwrap();
        check_error(&[Entry::default()]);
        std::fs::create_dir(&path).unwrap();
        check_error(&[]);
    }

    #[test]
    fn embedded_separators_cannot_shift_cached_fields() {
        let left = [Entry { id: "id".into(), ..e("word", "cat\u{1f}dog", "pet") }];
        let right = [Entry { id: "id".into(), ..e("word", "cat", "dog\u{1f}pet") }];
        let a = compiled(&left);
        let b = compiled(&right);
        assert_ne!(a.content_key(), b.content_key());
        assert_eq!(apply_compiled("cat", &a, &ANY, false).text, "cat");
        assert_eq!(apply_compiled("cat", &b, &ANY, false).text, "dog\u{1f}pet");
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
    fn imported_rex_expands_backreferences_and_case_operators() {
        let rex = r"@\b([А-Яа-яЁё]+)-\1\b=\U$1\E!
\b(код)\=([а-яё]+)\b=\L\2\E ($1)";
        let entries = import_balabolka("groups.rex", rex.as_bytes()).unwrap();
        validate(&entries).unwrap();

        let text = "тук-тук, КОД=ЁЖ, Кот-кот, да-нет, код=МиР, эй-эй";
        let result = apply(text, &entries, &ANY, false);
        assert_eq!(result.text, "ТУК!, ёж (КОД), Кот-кот, да-нет, мир (код), ЭЙ!");
    }

    #[test]
    fn imported_rex_respects_unicode_boundaries_markup_and_rule_order() {
        let rex = r"\bкот\b=кит
\b(кот|кит)\b=лев
awe=трепет";
        let mut entries = import_balabolka("order.rex", rex.as_bytes()).unwrap();
        validate(&entries).unwrap();
        let text = "Кот-кот, скот, котёнок, кит <|emotion:awe|> awe";
        assert_eq!(
            apply(text, &entries, &ANY, false).text,
            "кит-кит, скот, котёнок, лев <|emotion:awe|> трепет"
        );

        entries.swap(0, 1);
        assert_eq!(
            apply(text, &entries, &ANY, false).text,
            "лев-лев, скот, котёнок, лев <|emotion:awe|> трепет"
        );
    }

    #[test]
    fn imported_rex_rejects_duplicate_ids_at_validation() {
        let mut entries = import_balabolka("ids.rex", b"cat=kitten\ndog=puppy").unwrap();
        validate(&entries).unwrap();
        entries[1].id = entries[0].id.clone();
        assert!(validate(&entries).is_err());
    }

    #[test]
    fn imported_rex_finds_a_final_match_after_a_long_unmatched_prefix() {
        let entries = import_balabolka("long.rex", r"\bкот\b=котик".as_bytes()).unwrap();
        validate(&entries).unwrap();
        let prefix = "котёнок ".repeat(8192);
        let unchanged = apply(&prefix, &entries, &ANY, false);
        assert_eq!(unchanged.text, prefix);
        assert!(unchanged.hits.is_empty());

        let result = apply(&format!("{prefix}кот"), &entries, &ANY, false);
        assert_eq!(result.text, format!("{prefix}котик"));
        assert_eq!(result.hits.len(), 1);
    }

    #[test]
    fn rex_import_filters_a_broken_pattern_but_validation_rejects_it() {
        let broken = "(=ошибка";
        let rex = format!("{broken}\n(кот)=$1ик");
        let entries = import_balabolka("mixed.rex", rex.as_bytes()).unwrap();
        assert_eq!(entries.len(), 1);
        validate(&entries).unwrap();
        assert_eq!(apply("кот", &entries, &ANY, false).text, "котик");

        let invalid = rex_line(broken, "mixed.rex").unwrap();
        assert!(validate(&[invalid]).is_err());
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
