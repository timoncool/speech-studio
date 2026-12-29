use super::*;

#[cfg(test)]
mod tests;

pub(super) fn register(registry: &mut Registry) {
    use crate::voices::record::{OFFICIAL_UNIT, OFFICIAL_FILE};
    registry.register(Some(OFFICIAL_UNIT), Kind::Data, "voices", OFFICIAL_FILE, "v1", "official",
        file("voices", Root::Voice, OFFICIAL_FILE, Extract::None, &[]));
}
