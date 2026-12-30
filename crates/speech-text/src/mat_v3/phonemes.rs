use crate::stress::is_vowel;

const CLITICS: &[&str] = &[
    "на", "по", "за", "у", "в", "во", "с", "со", "к", "ко", "из", "изо",
    "от", "ото", "до", "без", "безо", "про", "над", "надо", "под", "подо",
    "при", "об", "обо", "о", "и", "а", "но", "ни", "не", "бы", "б", "же",
    "ж", "ли", "ль", "или", "либо",
];

pub(super) fn function_word(word: &str) -> bool {
    (CLITICS.contains(&word) && word != "но") || matches!(word, "для" | "пред" | "таки" | "ка" | "де")
}

const PREPOSITIONS: &[&str] = &["в", "с", "к", "из", "от", "под", "над", "без", "об", "пред", "через"];
const SECONDARY_O: &[&str] = &[
    "полвека", "полгода", "полчаса", "полдня", "полночи", "полжизни", "полмира",
    "полстраны", "полпути", "полслова", "полдела", "поллитра", "полсотни", "полтысячи",
    "полкило", "полметра", "полшага", "полголоса", "полсилы", "полдороги", "полчасика",
    "полминуты", "полсекунды", "полстолетия", "полмесяца", "полнедели", "полгорода",
    "полдома", "ползала", "полкласса", "полкруга", "поллиста", "полстакана",
    "полтарелки", "полчашки", "полбутылки", "полбанки", "полведра", "полцарства",
];

const HARD_E: &[(&str, &[(&str, &str)])] = &[
    ("модел", &[("де", "дэ")]),
    ("синтез", &[("те", "тэ")]),
    ("интернет", &[("те", "тэ"), ("не", "нэ")]),
    ("компьютер", &[("те", "тэ")]),
    ("интерфейс", &[("те", "тэ")]),
    ("интерактив", &[("те", "тэ")]),
    ("интервал", &[("те", "тэ")]),
    ("интервью", &[("те", "тэ")]),
    ("интенсив", &[("те", "тэ")]),
    ("интегра", &[("те", "тэ")]),
    ("интеллект", &[("те", "тэ")]),
    ("индекс", &[("де", "дэ")]),
    ("контент", &[("те", "тэ")]),
    ("контекст", &[("те", "тэ")]),
    ("контейнер", &[("те", "тэ"), ("не", "нэ")]),
    ("декодер", &[("де", "дэ")]),
    ("энкодер", &[("де", "дэ")]),
    ("вокодер", &[("де", "дэ")]),
    ("кодек", &[("де", "дэ")]),
    ("кодер", &[("де", "дэ")]),
    ("модем", &[("де", "дэ")]),
    ("детектор", &[("де", "дэ"), ("те", "тэ")]),
    ("детект", &[("де", "дэ"), ("те", "тэ")]),
    ("девайс", &[("де", "дэ")]),
    ("дефолт", &[("де", "дэ")]),
    ("дельта", &[("де", "дэ")]),
    ("демо", &[("де", "дэ")]),
    ("депрес", &[("де", "дэ")]),
    ("адекват", &[("де", "дэ")]),
    ("нейросет", &[("не", "нэ")]),
    ("нейрон", &[("не", "нэ")]),
    ("тензор", &[("те", "тэ")]),
    ("тест", &[("те", "тэ")]),
    ("темп", &[("те", "тэ")]),
    ("теннис", &[("те", "тэ")]),
    ("тендер", &[("те", "тэ"), ("де", "дэ")]),
    ("гендер", &[("де", "дэ")]),
    ("потенциал", &[("те", "тэ")]),
    ("претенз", &[("те", "тэ")]),
    ("протест", &[("те", "тэ")]),
    ("протектор", &[("те", "тэ")]),
    ("аттестат", &[("те", "тэ")]),
    ("альтернатив", &[("те", "тэ")]),
    ("критери", &[("те", "тэ")]),
    ("матери", &[("те", "тэ")]),
    ("сенсор", &[("се", "сэ")]),
    ("сегмент", &[("се", "сэ")]),
    ("сервер", &[("се", "сэ")]),
    ("сервис", &[("се", "сэ")]),
    ("отел", &[("те", "тэ")]),
    ("партер", &[("те", "тэ")]),
    ("свитер", &[("те", "тэ")]),
    ("принтер", &[("те", "тэ")]),
    ("роутер", &[("те", "тэ")]),
    ("кластер", &[("те", "тэ")]),
    ("мастер", &[("те", "тэ")]),
    ("постер", &[("те", "тэ")]),
    ("шутер", &[("те", "тэ")]),
    ("читер", &[("те", "тэ")]),
    ("рендер", &[("ре", "рэ"), ("де", "дэ")]),
    ("шейдер", &[("де", "дэ")]),
    ("драйвер", &[("ве", "вэ")]),
    ("провайдер", &[("де", "дэ")]),
    ("лидер", &[("де", "дэ")]),
    ("тренд", &[("ре", "рэ")]),
    ("бренд", &[("ре", "рэ")]),
    ("стресс", &[("ре", "рэ")]),
    ("фонем", &[("не", "нэ")]),
    ("фонетик", &[("не", "нэ")]),
    ("энерг", &[("не", "нэ")]),
    ("дизел", &[("зе", "зэ")]),
    ("лазер", &[("зе", "зэ")]),
    ("кафе", &[("фе", "фэ")]),
    ("бизнес", &[("не", "нэ")]),
    ("фитнес", &[("не", "нэ")]),
    ("менеджер", &[("ме", "мэ"), ("не", "нэ")]),
    ("маркетинг", &[("ке", "кэ")]),
    ("диспле", &[("ле", "лэ")]),
    ("процесс", &[("це", "цэ")]),
    ("проект", &[("прое", "проэ")]),
    ("аутенти", &[("те", "тэ")]),
    ("веб", &[("ве", "вэ")]),
    ("таймер", &[("ме", "мэ")]),
    ("геймер", &[("ме", "мэ")]),
    ("стример", &[("ме", "мэ")]),
    ("сканер", &[("не", "нэ")]),
    ("баннер", &[("не", "нэ")]),
    ("дизайнер", &[("не", "нэ")]),
    ("контейнер", &[("те", "тэ"), ("не", "нэ")]),
    ("фейк", &[("фе", "фэ")]),
    ("сейф", &[("се", "сэ")]),
    ("стейк", &[("те", "тэ")]),
    ("рейд", &[("ре", "рэ")]),
];

fn rewrite(word: &str) -> String {
    let mut clean = match word {
        "что" => "што",
        "чтоб" => "штоб",
        "чтобы" => "штобы",
        "ничто" => "ништо",
        "конечно" => "конешно",
        "скучно" => "скушно",
        "скучный" => "скушный",
        "скучная" => "скушная",
        "скучное" => "скушное",
        "скучные" => "скушные",
        "нарочно" => "нарошно",
        "яичница" => "яишница",
        "скворечник" => "скворешник",
        "прачечная" => "прачешная",
        "пустячный" => "пустяшный",
        "горчичник" => "горчишник",
        "девичник" => "девишник",
        "подсвечник" => "подсвешник",
        "бог" => "бох",
        _ => word,
    }.to_owned();
    if clean.starts_with("сегодн") {
        clean = clean.replacen("г", "в", 1);
    }
    for stem in ["мя", "лё", "ле"] {
        for next in ["к", "ч"] {
            clean = clean.replace(&format!("{stem}г{next}"), &format!("{stem}х{next}"));
        }
    }
    if (clean.ends_with("ого") || clean.ends_with("его"))
        && !matches!(clean.as_str(), "много" | "немного" | "премного" | "строго" | "нестрого" |
            "дорого" | "недорого" | "полого" | "убого" | "отлого" | "лого")
    {
        clean.truncate(clean.len() - "го".len());
        clean.push_str("во");
    }
    if let Some(root) = clean.strip_suffix("ться").or_else(|| clean.strip_suffix("тся")) {
        clean = format!("{root}ца");
    }
    if clean.contains('е') {
        for &(stem, replacements) in HARD_E {
            if clean.contains(stem) {
                for &(from, to) in replacements {
                    clean = clean.replace(from, to);
                }
            }
        }
    }
    if clean.starts_with("лестниц") {
        clean = clean.replacen("лестниц", "лесниц", 1);
    }
    if ["счастл", "совестл", "хвастл", "завистл", "жалостл", "участл", "радостл"]
        .iter().any(|stem| clean.contains(stem))
    {
        clean = clean.replace("стл", "сл");
    }
    for (from, to) in [
        ("стн", "сн"), ("здн", "зн"), ("рдц", "рц"), ("лнц", "нц"), ("вств", "ств"),
        ("ндск", "нск"), ("нтск", "нск"), ("сч", "щ"), ("зч", "щ"), ("жч", "щ"),
        ("сш", "шш"), ("зш", "шш"), ("сж", "жж"), ("зж", "жж"), ("дч", "чч"),
        ("тч", "чч"), ("дц", "ц"), ("тц", "ц"), ("дск", "цк"), ("тск", "цк"),
        ("дств", "цтв"), ("тств", "цтв"),
    ] {
        if clean.contains(from) {
            clean = clean.replace(from, to);
        }
    }
    clean
}

// 12..17: A O U E I Y; 18..23: a ax u e i y.
fn vowel(ch: char, prev: Option<char>, index: usize, stress: Option<usize>, proclitic: bool, enclitic: bool) -> u8 {
    let hard = matches!(prev, Some('ш' | 'ж' | 'ц'));
    if stress == Some(index) {
        return match ch {
            'а' | 'я' => 12,
            'о' | 'ё' => 13,
            'у' | 'ю' => 14,
            'е' | 'э' => 15,
            'и' if !hard => 16,
            'и' | 'ы' => 17,
            _ => unreachable!(),
        };
    }
    let post = enclitic || stress.is_some_and(|at| index > at);
    match ch {
        'ё' => 13,
        'у' | 'ю' => 20,
        'э' => 21,
        'и' | 'е' if !hard => 22,
        'ы' | 'и' | 'е' => 23,
        'я' if proclitic => 18,
        'я' => if post { 19 } else { 22 },
        'а' if matches!(prev, Some('ч' | 'щ')) => if post { 19 } else { 22 },
        'а' | 'о' if !enclitic && (stress == Some(index + 1) || prev.is_none() || proclitic) => 18,
        'а' | 'о' => 19,
        _ => unreachable!(),
    }
}

// Парные шумные расположены глухой/звонкий подряд; в и в' не озвончают соседей.
fn assimilate(ids: &mut Vec<u8>, mut next: Option<u8>, final_devoice: bool) {
    for id in ids.iter_mut().rev() {
        let voiced = matches!(*id, 25 | 27 | 29 | 31 | 33 | 40 | 42 | 44 | 46 | 48 | 55);
        let voiceless = matches!(*id, 24 | 26 | 28 | 30 | 32 | 39 | 41 | 43 | 45 | 47 | 54);
        match next {
            None if voiced && final_devoice => *id -= 1,
            Some(24 | 26 | 28 | 30 | 32 | 34 | 39 | 41 | 43 | 45 | 47 | 49 | 54 | 56..=58) if voiced => *id -= 1,
            Some(25 | 27 | 29 | 33 | 40 | 42 | 44 | 48 | 55) if voiceless => *id += 1,
            _ => {}
        }
        next = Some(*id);
    }
    let mut len = 0;
    for i in 0..ids.len() {
        if len < 2 || ids[len - 2] != ids[i] || ids[len - 1] != ids[i] {
            ids[len] = ids[i];
            len += 1;
        }
    }
    ids.truncate(len);
}

pub(super) struct Word {
    pub ids: Vec<u8>,
    link: bool,
    hard_prep: bool,
}

impl Word {
    pub fn connect(&mut self, next: &mut Word) {
        if self.link {
            assimilate(&mut self.ids, Some(next.ids[0]), false);
        }
        if self.hard_prep && matches!(next.ids[0], 16 | 22) {
            next.ids[0] += 1;
        }
    }

    pub fn parse(raw: &str, followed_by_word: bool) -> Result<Self, String> {
        let lower = raw.to_lowercase();
        let compound = lower.contains('-');
        let chain = compound && lower.split('-').all(|p| CLITICS.contains(&p.replace('+', "").as_str()));
        let mut result = Self { ids: Vec::new(), link: false, hard_prep: false };
        let mut parts = lower.split('-').enumerate().peekable();
        while let Some((part_index, part)) = parts.next() {
            let mut stress = None;
            // RUAccent передаёт ё без плюса; явная метка в той же части слова приоритетнее.
            let explicit = part.contains('+');
            let mut count = 0;
            let mut letters = part.chars().peekable();
            while let Some(ch) = letters.next() {
                if ch == '+' {
                    if stress.is_some() || !letters.peek().is_some_and(|c| is_vowel(*c)) {
                        return Err(format!("Mat-TTS: неверное ударение: {raw}"));
                    }
                    stress = Some(count);
                } else if is_vowel(ch) {
                    if !explicit && ch == 'ё' {
                        stress.get_or_insert(count);
                    }
                    count += 1;
                }
            }
            let clean = rewrite(&part.replace('+', ""));
            let word = clean.as_str();
            let prep = PREPOSITIONS.contains(&word);
            result.link = prep && if compound { chain } else { stress.is_none() };
            result.hard_prep = prep || word == "сверх";
            let enclitic = part_index > 0 && stress.is_none() && matches!(word, "то" | "либо" | "ка" | "таки" | "с" | "де");
            let proclitic = chain || (stress.is_none() && (
                (!enclitic && (function_word(word) || word == "но"))
                || (compound && part_index == 0 && matches!(word, "по" | "кое" | "из" | "во" | "в"))
            ));
            let secondary = clean.starts_with("пол") && SECONDARY_O.iter().any(|w| {
                *w == word || (w.chars().count() >= 7 && w.chars().take(7).eq(clean.chars().take(7)))
            });
            let mut ids = Vec::new();
            let mut prev = None;
            let mut index = 0;
            let mut chars = clean.chars().peekable();
            while let Some(ch) = chars.next() {
                if is_vowel(ch) {
                    if ("еёюя".contains(ch) && prev.is_none_or(|c| is_vowel(c) || matches!(c, 'ь' | 'ъ')))
                        || (ch == 'и' && prev == Some('ь'))
                    {
                        ids.push(59);
                    }
                    ids.push(if secondary && index == 0 && ch == 'о' {
                        13
                    } else {
                        vowel(ch, prev, index, stress, proclitic, enclitic)
                    });
                    index += 1;
                } else if !matches!(ch, 'ь' | 'ъ') {
                    let id = if let Some(pos) = "пбтдкгфвсзхмнлр".chars().position(|c| c == ch) {
                        let soft = chars.peek().is_some_and(|c| "еёиюяь".contains(*c));
                        (if soft { 39 } else { 24 }) + pos as u8
                    } else {
                        54 + "шжцчщй".chars().position(|c| c == ch).ok_or_else(|| format!("Mat-TTS: {ch}"))? as u8
                    };
                    ids.push(id);
                }
                prev = Some(ch);
            }
            if ids.is_empty() {
                return Err(format!("Mat-TTS: нет фонем: {raw}"));
            }
            let devoice = parts.peek().is_none() && !(result.link && followed_by_word);
            assimilate(&mut ids, None, devoice);
            result.ids.extend(ids);
            if compound && parts.peek().is_none() {
                assimilate(&mut result.ids, None, devoice);
            }
        }
        Ok(result)
    }
}
