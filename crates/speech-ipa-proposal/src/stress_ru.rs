use uccharan::{cyr::Kind, data::Data};
use unicode_normalization::UnicodeNormalization;

pub struct StressRu(Data);

fn number(bytes: &[u8], at: usize) -> Result<usize, Error> {
    let field = bytes.get(at..at + 4).ok_or(Error::Image)?;
    Ok(u32::from_le_bytes(field.try_into().map_err(|_| Error::Image)?) as usize)
}

// LEX2 uses canonical codes, ordered by symbol within each bit length.
// Unlike the lookup decoder, validation must never read implicit zero bits past EOF.
struct Alphabet([Vec<usize>; 15]);

impl Alphabet {
    fn new(lengths: &[u8]) -> Result<Self, Error> {
        let mut levels: [Vec<usize>; 15] = Default::default();
        for (symbol, &length) in lengths.iter().enumerate() {
            if length != 0 {
                levels.get_mut(length as usize - 1).ok_or(Error::Image)?.push(symbol);
            }
        }
        let mut slots = 1usize;
        for level in &levels {
            slots = (slots * 2).checked_sub(level.len()).ok_or(Error::Image)?;
        }
        Ok(Self(levels))
    }

    fn read(&self, stream: &[u8], bit: &mut usize) -> Result<usize, Error> {
        let mut rank = 0;
        for level in &self.0 {
            let byte = *stream.get(*bit / 8).ok_or(Error::Image)?;
            rank = rank * 2 + ((byte >> (7 - *bit % 8)) & 1) as usize;
            *bit += 1;
            if let Some(&symbol) = level.get(rank) {
                return Ok(symbol);
            }
            rank -= level.len();
        }
        Err(Error::Image)
    }
}

fn validate_blocks(data: &Data) -> Result<(), Error> {
    let lex = data.section(b"LEX2").ok_or(Error::Image)?;
    let block_size = number(lex, 4)?;
    let blocks = number(lex, 8)?;
    let symbols = number(lex, 12)?;
    // Data::from_vec has checked the header, code lengths and index extent.
    let tables = 16 + 4 * symbols;
    let index = tables + 64 + 257 + symbols + 24;
    let stream = lex.get(index + blocks * 8..).ok_or(Error::Image)?;
    let prefix = Alphabet::new(&lex[tables..tables + 64])?;
    let suffix = Alphabet::new(&lex[tables + 64..tables + 321])?;
    let value = Alphabet::new(&lex[tables + 321..index])?;
    let mut previous = Vec::with_capacity(255);
    let mut key = Vec::with_capacity(255);
    let mut bit = 0;
    for entry in 0..data.len() {
        let first = entry % block_size == 0;
        let slot = index + (entry / block_size) * 8;
        if first && number(lex, slot)? != bit {
            return Err(Error::Image);
        }
        let shared = prefix.read(stream, &mut bit)?;
        if first && shared != 0 {
            return Err(Error::Image);
        }
        key.clear();
        key.extend_from_slice(previous.get(..shared).ok_or(Error::Image)?);
        loop {
            match suffix.read(stream, &mut bit)? {
                256 => break,
                byte if key.len() < 255 => key.push(byte as u8),
                _ => return Err(Error::Image),
            }
        }
        let word = std::str::from_utf8(&key).map_err(|_| Error::Image)?;
        // Public lookup normalizes Russian letters, then folds ё to е.
        if key <= previous || !word.chars().all(|c| matches!(c, 'а'..='я' | '-'))
            || !word.chars().any(|c| Kind::Ru.is_vowel(c)) || !data.may_have(word)
        {
            return Err(Error::Image);
        }
        if first {
            let mut fence = [0; 4];
            let n = key.len().min(4);
            fence[..n].copy_from_slice(&key[..n]);
            if number(lex, slot + 4)? != u32::from_be_bytes(fence) as usize {
                return Err(Error::Image);
            }
        }
        // Stress packs encode literal records and separators, not prediction edits.
        loop {
            let code = value.read(stream, &mut bit)?;
            if code == symbols + 1 {
                break;
            }
            if code > symbols {
                return Err(Error::Image);
            }
        }
        std::mem::swap(&mut previous, &mut key);
    }
    if bit.div_ceil(8) != stream.len() || (bit % 8 != 0 && stream[bit / 8] << (bit % 8) != 0) {
        return Err(Error::Image);
    }
    Ok(())
}

#[derive(Debug, Eq, PartialEq)]
pub struct Reading {
    pub vowel: usize,
    pub yo: Vec<usize>,
}

#[derive(Debug, Eq, PartialEq)]
pub enum Error {
    Image,
    Metadata,
    Word,
    Record,
    Conflict,
}

impl StressRu {
    /// The caller authenticates the image before passing ownership here.
    pub fn from_verified_image(image: Vec<u8>) -> Result<Self, Error> {
        let count = number(&image, 4)?;
        if !image.starts_with(b"UCD1") || count > 64 {
            return Err(Error::Image);
        }
        let directory = image.get(8..8 + 12 * count).ok_or(Error::Image)?;
        let sections = |tag: &[u8; 4]| directory.chunks_exact(12).filter(|s| s.starts_with(tag)).count();
        if sections(b"META") != 1 {
            return Err(Error::Metadata);
        }
        if sections(b"LEX2") != 1 || sections(b"BLM1") > 1 {
            return Err(Error::Image);
        }
        // The pinned builder packs sections consecutively in directory order.
        let mut end = 8 + directory.len();
        for entry in directory.chunks_exact(12) {
            if number(entry, 4)? != end {
                return Err(Error::Image);
            }
            end = end.checked_add(number(entry, 8)?).ok_or(Error::Image)?;
        }
        if end != image.len() {
            return Err(Error::Image);
        }
        let data = Data::from_vec(image).map_err(|_| Error::Image)?;
        let section = data.section(b"META").ok_or(Error::Metadata)?;
        let metadata = std::str::from_utf8(section).map_err(|_| Error::Metadata)?;
        let mut languages = metadata.lines().filter_map(|line| line.strip_prefix("lang="));
        let mut formats = metadata.lines().filter_map(|line| line.strip_prefix("format="));
        if formats.next().is_some_and(|format| format != "stressed vowel number (from 1), then .N for each vowel written ё")
            || formats.next().is_some()
        {
            return Err(Error::Metadata);
        }
        if languages.next() != Some("stress-ru") || languages.next().is_some()
            || data.meta("lang") != Some("stress-ru")
        {
            return Err(Error::Metadata);
        }
        if data.is_empty() {
            return Err(Error::Image);
        }
        if let Some(filter) = data.section(b"BLM1") {
            if filter.len() <= 4 || !(1..=16).contains(&number(filter, 0)?) {
                return Err(Error::Image);
            }
        }
        validate_blocks(&data)?;
        Ok(Self(data))
    }

    pub fn lookup(&self, word: &str) -> Result<Vec<Reading>, Error> {
        if word.is_empty() || word.len() > 96 {
            return Err(Error::Word);
        }
        let word: String = word.to_lowercase().nfc().collect();
        if !word.chars().all(|c| matches!(c, 'а'..='я' | 'ё' | '-')) {
            return Err(Error::Word);
        }
        let vowels: Vec<_> = word.chars().filter(|&c| Kind::Ru.is_vowel(c)).collect();
        if vowels.is_empty() {
            return Err(Error::Word);
        }
        let mut record = String::new();
        if !self.0.lookup(&word.replace('ё', "е"), &mut record) {
            return Ok(Vec::new());
        }
        decode(&vowels, &record)
    }
}

fn decode(vowels: &[char], record: &str) -> Result<Vec<Reading>, Error> {
    let ordinal = |s: &str| {
        if s.starts_with('0') || !s.bytes().all(|b| b.is_ascii_digit()) {
            return Err(Error::Record);
        }
        s.parse::<usize>().ok().and_then(|v| v.checked_sub(1))
            .filter(|&v| v < vowels.len()).ok_or(Error::Record)
    };
    let mut readings = Vec::new();
    for variant in record.split('|') {
        let mut fields = variant.split('.');
        let vowel = ordinal(fields.next().ok_or(Error::Record)?)?;
        let mut yo = Vec::new();
        for field in fields {
            let index = ordinal(field)?;
            if !matches!(vowels[index], 'е' | 'ё') || yo.contains(&index) {
                return Err(Error::Record);
            }
            yo.push(index);
        }
        yo.sort_unstable();
        let reading = Reading { vowel, yo };
        if readings.contains(&reading) {
            return Err(Error::Record);
        }
        readings.push(reading);
    }
    for (i, &letter) in vowels.iter().enumerate() {
        if letter == 'ё' && readings.iter().any(|r| r.vowel != i || !r.yo.contains(&i)) {
            return Err(Error::Conflict);
        }
    }
    Ok(readings)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn variants() {
        assert_eq!(decode(&['у', 'а'], "1|2").unwrap(), [
            Reading { vowel: 0, yo: vec![] },
            Reading { vowel: 1, yo: vec![] },
        ]);
        assert_eq!(decode(&['е', 'е'], "2.2").unwrap()[0].yo, [1]);
        assert_eq!(decode(&['ё', 'а'], "1.1|2"), Err(Error::Conflict));
        assert_eq!(decode(&['ё', 'а'], "2.1"), Err(Error::Conflict));
        for record in ["1|", "2.0", "1.2", "1|3", "1|1", "+1", "1.1.1"] {
            assert_eq!(decode(&['е', 'а'], record), Err(Error::Record));
        }
    }

    #[test]
    fn damaged() {
        assert!(matches!(StressRu::from_verified_image(vec![0; 16]), Err(Error::Image)));
    }
}
