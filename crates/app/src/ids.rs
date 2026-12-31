//! New identifiers: random GUIDs (UUID version 4), so that two devices never give two things
//! the same one. Up to 0.4.4 the ids of workouts and pace zones were counted up on each
//! device; those stay as they are and are told apart when devices are synchronised.

/// A new random GUID.
#[must_use]
pub fn guid() -> u128 {
    uuid::Uuid::new_v4().as_u128()
}

#[cfg(test)]
mod tests {
    use super::guid;

    #[test]
    fn a_guid_is_version_4_and_new_every_time() {
        let (a, b) = (guid(), guid());
        assert_ne!(a, b);
        for id in [a, b] {
            assert_eq!((id >> 76) & 0xf, 4, "version");
            assert_eq!((id >> 62) & 0b11, 0b10, "variant");
        }
    }
}
