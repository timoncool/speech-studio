use sha2::{Digest, Sha256};
use super::project::{Block, SpeechProject};

pub(super) fn digest(data: impl AsRef<[u8]>) -> String {
    Sha256::digest(data).iter().map(|b| format!("{b:02x}")).collect()
}

pub(super) fn binding(pid: &str, book: &SpeechProject, b: &Block) -> Result<String, String> {
    let rows: Vec<_> = book.blocks().map(|row| (&row.id, &row.speaker, &row.text)).collect();
    let data = serde_json::to_vec(&(pid, book.created, &book.chapters[0].id, rows, &book.settings, &b.id))
        .map_err(|e| e.to_string())?;
    Ok(digest(data))
}

pub(super) fn audio(path: &std::path::Path) -> Result<String, String> {
    if !path.symlink_metadata().map_err(|e| e.to_string())?.is_file() {
        return Err("drama_audio_changed".into());
    }
    let mut file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let mut hash = Sha256::new();
    let mut buffer = vec![0; 65536];
    loop {
        let count = std::io::Read::read(&mut file, &mut buffer).map_err(|e| e.to_string())?;
        if count == 0 { break; }
        hash.update(&buffer[..count]);
    }
    Ok(hash.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::speech::drama_ipa::{project, Mode};

    #[test]
    fn identity_includes_book_position_and_mode_even_for_identical_wire() {
        let mut book = project("Test", "Reader");
        book.settings.drama_ipa_mode = Some(Mode::Ipa);
        let signature = |pid: &str, book: &SpeechProject| binding(pid, book, &book.chapters[0].blocks[0]).unwrap();
        let before = signature("one", &book);
        assert_ne!(before, signature("two", &book));
        book.settings.drama_ipa_mode = Some(Mode::Compat);
        assert_ne!(before, signature("one", &book));
        book.settings.drama_ipa_mode = Some(Mode::Ipa);
        book.chapters[0].blocks.swap(1, 2);
        assert_ne!(before, signature("one", &book));
        assert_eq!(digest("abc"), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
    }
}
