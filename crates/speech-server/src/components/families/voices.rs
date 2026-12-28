use super::*;

pub(super) fn register(registry: &mut Registry) {
    registry.register(Some("official-voices"), Kind::Data, "voices", "voices.json", "v1", "official",
        file("voices", Root::Voice, "voices.json", Extract::None, &[]));
}
