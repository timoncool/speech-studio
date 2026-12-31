use super::*;
use crate::engines::profiles::{self, LiveProfile};

#[test]
fn unavailable_live_does_not_claim_the_file_route() {
    let mut rows = [crate::components::capabilities::tinyasr_candidate(), tinyasr::live_candidate()];
    let unavailable = pack::file_reason();
    profiles::describe(&mut rows);
    assert_ne!(rows[0]["route_id"], rows[1]["route_id"]);
    assert_eq!(slots::listening(&rows[0]).unwrap().0, "tinyasr");
    assert!(slots::listening(&rows[1]).is_none());
    assert!(rows[1]["live_stage"].is_null());
    assert_eq!(rows[1]["reason"], unavailable);
    assert!(verify(&rows[1]).is_err());
    let profile = LiveProfile::default();
    assert!(matches!(profile.handler(&rows, rows[1]["route_id"].as_str().unwrap(), "asr"),
        Err(reason) if reason == unavailable));
    assert!(matches!(profile.handler(&rows, rows[0]["route_id"].as_str().unwrap(), "asr"),
        Err(reason) if reason == "unsupported_mode"));
    let selected = LiveProfile {
        asr: Some(rows[1]["route_id"].as_str().unwrap().into()),
        ..Default::default()
    };
    let root = std::path::Path::new(".");
    for (language, reason) in [("auto", "unsupported_language"), ("de", "unsupported_language"),
        ("uk", unavailable)] {
        let result = crate::listening::process::validate_profile(root, root, language, &selected, &rows);
        assert_eq!(result.err().as_deref(), Some(reason));
    }
}


#[test]
fn cancelled_and_reset_sessions_do_not_decode_or_return_a_stale_tail() {
    use slots::Session;
    let mut closed=Streaming {source:None,session:None};
    assert!(matches!(closed.process(LiveFrame::Flush,&||true),Err("cancelled")));
    assert!(matches!(closed.process(LiveFrame::Flush,&||false),Err("session_closed")));
    assert!(matches!(closed.process(LiveFrame::Reset,&||true),Ok(LiveResult::Done)));
}
