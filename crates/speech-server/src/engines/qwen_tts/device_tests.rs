use super::*;

fn card(id: &str, ordinal: u32, legacy: u32) -> VisibleCard {
    VisibleCard { id: id.into(), backend: "gpu", slot: ordinal, legacy: Some(legacy), supported: true }
}

#[test]
pub(crate) fn masked_ordinal_and_paired_codec_reach_both_native_roles() {
    let cards = [card("uuid-a", 0, 7), card("uuid-b", 1, 3)];
    let binding = json!(["auto", {"indexed":true, "backend":"auto", "target":"uuid-b"}]);
    let requested = acpp::stage_target(&binding).unwrap();
    let build = Build::Cuda12;
    let chosen = NativeDevice::select(build, requested.as_deref(), &cards).unwrap();
    let target = NativeDevice {
        build, ordinal: chosen.slot, target: Some(chosen.id.clone()), compute: Some((7, 5)),
    };
    for kind in [Talker::VoiceDesign, Talker::CustomVoice] {
        Engine::load_with(Path::new("models"), build, "Q4_K_M", kind, false,
            |_, _, _, _| panic!("native routed to server"),
            |root, _, talker, _, _| {
                let codec = cstring(&dir(root).join(CODEC).to_string_lossy(), "codec")?;
                let talker = cstring(&talker.to_string_lossy(), "talker")?;
                init_native(&target, &talker, &codec, None, |p| p.abi_version = ABI_VERSION,
                    || panic!("queried another card"), |p| unsafe {
                        assert_eq!(CStr::from_ptr(p.device), c"CUDA1");
                        assert_eq!(CStr::from_ptr(p.codec_path), codec.as_c_str());
                        assert_eq!(CStr::from_ptr(p.talker_path), talker.as_c_str());
                        assert!(p.clamp_fp16);
                    })
            }).unwrap();
    }
    assert!(NativeDevice::select(build, Some("uuid-b"), &[card("uuid-c", 1, 3)]).is_err());
    assert!(NativeDevice::select(build, None, &[card("uuid-a", 1, 0)]).is_err());
}

#[test]
pub(crate) fn base_never_replays_a_prefix_after_transport_failure() {
    let say = Say {
        text: "test", lang: "en", speaker: None, reference: Some((&[0.2; 64], Some("voice"))),
        instruct: None, seed: 1, temperature: 0.7, top_k: 50, top_p: 0.9, max_new_tokens: 10,
    };
    let req = Engine::server_request(ENGINE, &say).unwrap();
    let heard = Mutex::new(Vec::new());
    let result = Engine::stream_base(req, SPEECH_STALL, &AtomicBool::new(false),
        Some(&|pcm| heard.lock().unwrap().extend_from_slice(pcm)), |req, emit| {
            assert_eq!(req.reference_text.as_deref(), Some("voice"));
            assert_eq!(emit(&[0.2, 0.1]), Flow::Continue);
            Err("transport lost".into())
        });
    assert_eq!(result.unwrap_err(), "transport lost");
    assert_eq!(heard.into_inner().unwrap(), [0.2, 0.1]);
}

#[test]
pub(crate) fn wrong_abi_and_unconfirmed_masks_never_enter_init() {
    let root = tempfile::tempdir().unwrap();
    let target = NativeDevice::capture(root.path(), Build::Cpu).unwrap();
    let error = init_native(&target, c"model", c"codec", None, |p| p.abi_version = 6,
        || panic!("CPU queried NVIDIA"), |_| panic!("wrong ABI")).unwrap_err();
    assert!(error.contains("unverified_route"));
    let duplicate = [card("a", 0, 1), card("a", 1, 0)];
    assert!(NativeDevice::select(Build::Cuda13, Some("a"), &duplicate).is_err());
    assert!(acpp::stage_target(&json!(["gpu", {"backend":"gpu", "target":null}])).is_err());
    let mut vulkan = card("vk", 1, 0);
    vulkan.backend = "vulkan";
    assert!(NativeDevice::select(Build::Vulkan, Some("vk"), &[vulkan]).is_err());
}
