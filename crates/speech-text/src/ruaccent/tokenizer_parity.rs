use super::{configure_omograph_tokenizer, encode_omograph};
use serde_json::json;
use tokenizers::Tokenizer;

const BOUNDARIES: &str = r"<w>|</w>|\p{L}+|[+.]";

fn tokenizer_from_pattern(pattern: &str) -> tokenizers::Result<Tokenizer> {
    let config = json!({
        "version": "1.0",
        "padding": {
            "strategy": {"Fixed": 512}, "direction": "Right", "pad_to_multiple_of": null,
            "pad_id": 0, "pad_type_id": 0, "pad_token": "[PAD]"
        },
        "normalizer": {
            "type": "Sequence", "normalizers": [{"type": "NFC"}, {"type": "Lowercase"}]
        },
        "pre_tokenizer": {
            "type": "Split", "pattern": {"Regex": pattern}, "behavior": "Removed", "invert": true
        },
        "post_processor": {"type": "BertProcessing", "cls": ["[CLS]", 2], "sep": ["[SEP]", 3]},
        "model": {
            "type": "WordLevel", "unk_token": "[UNK]",
            "vocab": {
                "[PAD]": 0, "[UNK]": 1, "[CLS]": 2, "[SEP]": 3,
                "<w>": 4, "</w>": 5, "замок": 6, "тёмный": 7, "запри": 8, ".": 9,
                "з": 10, "+": 11, "амок": 12, "зам": 13, "ок": 14
            }
        }
    });
    Tokenizer::from_bytes(config.to_string())
}

fn omo_tok() -> Tokenizer {
    let mut tokenizer = tokenizer_from_pattern(BOUNDARIES).unwrap();
    configure_omograph_tokenizer(&mut tokenizer).unwrap();
    tokenizer
}

#[test]
fn normalized_context_keeps_original_byte_offsets_and_unknown_word() {
    let context = "Те\u{308}мный <w>замок</w>  пуст.";
    let enc = encode_omograph(&omo_tok(), context, "з+амок").unwrap();
    assert_eq!(enc.get_ids(), &[2, 7, 4, 6, 5, 1, 9, 3, 10, 11, 12, 3]);
    assert_eq!(enc.get_attention_mask(), &[1; 12]);
    assert_eq!(enc.get_type_ids(), &[0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1]);
    assert_eq!(enc.get_special_tokens_mask(), &[1, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 1]);
    assert_eq!(
        enc.get_offsets(),
        &[
            (0, 0), (0, 14), (15, 18), (18, 28), (28, 32), (34, 42), (42, 43), (0, 0),
            (0, 2), (2, 3), (3, 11), (0, 0),
        ]
    );
    assert_eq!(
        enc.get_word_ids(),
        &[None, Some(0), Some(1), Some(2), Some(3), Some(4), Some(5), None, Some(0), Some(1), Some(2), None]
    );
}

#[test]
fn second_context_and_stress_split_preserve_separate_pair_boundaries() {
    let enc = encode_omograph(&omo_tok(), "Запри <w>замок</w>.", "зам+ок").unwrap();
    assert_eq!(enc.get_ids(), &[2, 8, 4, 6, 5, 9, 3, 13, 11, 14, 3]);
    assert_eq!(enc.get_attention_mask(), &[1; 11]);
    assert_eq!(enc.get_type_ids(), &[0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1]);
    assert_eq!(enc.get_special_tokens_mask(), &[1, 0, 0, 0, 0, 0, 1, 0, 0, 0, 1]);
    assert_eq!(
        enc.get_offsets(),
        &[
            (0, 0), (0, 10), (11, 14), (14, 24), (24, 28), (28, 29), (0, 0),
            (0, 6), (6, 7), (7, 11), (0, 0),
        ]
    );
    assert_eq!(
        enc.get_word_ids(),
        &[None, Some(0), Some(1), Some(2), Some(3), Some(4), None, Some(0), Some(1), Some(2), None]
    );
}

#[test]
fn pair_limit_reserves_both_separators_and_truncates_only_the_context_tail() {
    let tokenizer = omo_tok();
    let prefix = "запри ".repeat(502);
    for (suffix, overflows) in [("", 0), (" пуст", 1)] {
        let context = format!("{prefix}<w>замок</w>.{suffix}");
        let enc = encode_omograph(&tokenizer, &context, "зам+ок").unwrap();
        assert_eq!(enc.len(), 512);
        assert_eq!(enc.get_overflowing().len(), overflows);
        assert_eq!(enc.get_ids()[0], 2);
        assert_eq!(&enc.get_ids()[1..503], &[8; 502]);
        assert_eq!(&enc.get_ids()[503..], &[4, 6, 5, 9, 3, 13, 11, 14, 3]);
        assert_eq!(enc.get_attention_mask(), &[1; 512]);
        assert_eq!(&enc.get_type_ids()[..508], &[0; 508]);
        assert_eq!(&enc.get_type_ids()[508..], &[1; 4]);
        let mut special = [0; 512];
        special[0] = 1;
        special[507] = 1;
        special[511] = 1;
        assert_eq!(enc.get_special_tokens_mask(), &special);
    }
}

#[test]
fn malformed_split_regex_returns_a_configuration_error() {
    assert!(tokenizer_from_pattern("(").is_err());
}
