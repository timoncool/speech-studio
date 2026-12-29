use super::*;

#[test]
fn forged_active_cannot_feed_a_private_trial_to_continuation() {
    let mut book = sp::from_text("Book", "First.\n\nSecond.\n\nThird.", "Reader");
    book.settings.continuation = true;
    book.settings.one_voice = true;
    book.settings.engine = "higgs".into();
    book.settings.voice = Some("Anna".into());
    for block in &mut book.chapters[0].blocks[..2] {
        block.active = Some(1);
        block.takes.push(Take {
            n: 1, file: format!("{}.wav", block.id), duration: 2.0,
            ..Default::default()
        });
    }
    let check = |book: &SpeechProject, eligible: bool| {
        let before = hash(book).unwrap();
        let blocks = &book.chapters[0].blocks;
        let target = &blocks[2];
        let expected = eligible.then_some(blocks[1].id.as_str());
        assert_eq!(sp::continuation_source(book, target).map(|(b, _)| b.id.as_str()), expected);
        let index = sp::continuation_index(book);
        assert_eq!(index.get(target.id.as_str()).map(|(b, _)| b.id.as_str()), expected);
        let key = sp::synth_key(book, target, "Anna", "higgs", 12.0, "Third.");
        let mut unselected = book.clone();
        unselected.chapters[0].blocks[1].active = None;
        assert_eq!(key != sp::synth_key(&unselected, target, "Anna", "higgs", 12.0, "Third."), eligible);
        assert_eq!(before, hash(book).unwrap());
    };
    let take = &mut book.chapters[0].blocks[1].takes[0];
    take.alignment_trial = Some(sp::AlignmentTrial {
        link: None, inputs: "inputs".into(), audio: "audio".into(),
    });
    check(&book, false);
    book.chapters[0].blocks[1].takes[0].alignment_trial = None;
    check(&book, true);
    book.chapters[0].blocks[1].takes[0].source = "private".into();
    check(&book, false);
    book.chapters[0].blocks[1].takes[0].source = "managed".into();
    book.chapters[0].blocks[1].approved_take = Some(1);
    check(&book, true);
}
