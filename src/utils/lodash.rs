//! Maps to: lodash-es 4.17 (the dependency `../rebuild` consumes, not a CC
//! source file — same classification as `utils/zod` and `utils/fuse.rs`).
//!
//! Only the functions a ported site needs live here. CC imports lodash-es per
//! function (`lodash-es/sample.js`); the Rust equivalents share this module.

/// Maps to: `lodash-es/sample.js` — a uniformly random element, `undefined`
/// (`None`) for an empty collection.
///
/// CC call sites: `utils/swarm/spawnInProcess.ts:171-172`,
/// `components/Spinner/TeammateSpinnerLine.tsx:103-108`,
/// `components/messages/SystemTextMessage.tsx:350`, `components/Spinner.tsx`,
/// `components/ExitFlow.tsx`, `commands/exit/exit.tsx`,
/// `components/messages/UserMemoryInputMessage.tsx`,
/// `utils/exampleCommands.ts`. The last five still pick with their own
/// generators.
pub fn sample<T>(collection: &[T]) -> Option<&T> {
    if collection.is_empty() {
        return None;
    }
    // Called from render-time state initializers, where a panic freezes the
    // UI; lodash's `Math.random` cannot fail, so fall back to the clock.
    let mut bytes = [0u8; 8];
    let roll = match getrandom::fill(&mut bytes) {
        Ok(()) => u64::from_le_bytes(bytes),
        Err(_) => std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_nanos() as u64),
    };
    collection.get((roll % collection.len() as u64) as usize)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sample_of_an_empty_collection_is_none() {
        assert_eq!(sample::<&str>(&[]), None);
    }

    #[test]
    fn sample_returns_an_element_of_the_collection() {
        let items = ["a", "b", "c"];
        for _ in 0..32 {
            assert!(items.contains(sample(&items).expect("non-empty")));
        }
        assert_eq!(sample(&["only"]), Some(&"only"));
    }
}
