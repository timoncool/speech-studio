use super::*;

#[test]
fn private_trial_preserves_window_without_enabling_the_batch_cache() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let selection = json!({"fish_audio_backend":"gpu","fish_audio_cache":"1","fish_audio_codec_window":"64"});
    let entry = private_model(root, &selection).unwrap();
    assert_eq!(entry.path, root.join("fish-audio/fish-audio-s2-pro-q8_0.gguf"));
    assert_eq!(entry.session_options["fish_audio.codec_window_frames"], "64");
    assert!(!entry.session_options.contains_key("fish_audio.reference_cache_dir"));
    assert!(model(root, &selection).unwrap().session_options.contains_key("fish_audio.reference_cache_dir"));
    assert!(private_model(root, &json!({"fish_audio_backend":"cpu"})).is_err());
    assert!(Plan::capture(root, root, Build::Vulkan, &selection).is_err());
    assert!(!root.join(ID).exists());
}

#[test]
fn native_float_output_is_exact_and_corrupt_audio_never_passes() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("input.wav");
    let original = [0.12345678, -0.33333334, 0.75];
    wavio::write_mono_f32(&path, &original, 48000).unwrap();
    let bytes = std::fs::read(&path).unwrap();
    assert!(valid_wav(&bytes));
    let audio = decode(dir.path(), &bytes).unwrap();
    assert_eq!(audio.rate, 48000);
    assert_eq!(audio.samples.as_slice(), &original);
    assert!(!valid_wav(&bytes[..bytes.len()-1]));
    for samples in [[0.0, 0.0], [0.2, f32::NAN], [f32::INFINITY, 0.1]] {
        wavio::write_mono_f32(&path, &samples, 44100).unwrap();
        assert!(decode(dir.path(), &std::fs::read(&path).unwrap()).is_err());
    }
    assert!(decode(dir.path(), &wavio::encode_wav(&[0.25, 0.5], 44100, 2)).is_err());
}
