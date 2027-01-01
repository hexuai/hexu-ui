//! A value with a revision that tells whether it may have changed.

use crate::protocol::ProviderSubagentDescriptor;
use crate::state::AgentEntry;
use std::collections::HashMap;
use std::collections::hash_map::Iter;
use std::ops::{Deref, DerefMut};

/// The agents of the daemon by ID.
pub type Agents = Tracked<HashMap<String, AgentEntry>>;
/// The subagents and swarm workers that a provider runs, by the ID of the agent they belong to.
pub type ProviderSubagents = Tracked<HashMap<String, Vec<ProviderSubagentDescriptor>>>;

/// Every mutable use counts as a change, so no writer can forget to tell.
#[derive(Default)]
pub struct Tracked<T> {
    value: T,
    revision: u64,
}

impl<T> Tracked<T> {
    pub const fn revision(&self) -> u64 {
        self.revision
    }
}

impl<T> Deref for Tracked<T> {
    type Target = T;

    fn deref(&self) -> &Self::Target {
        &self.value
    }
}

impl<T> DerefMut for Tracked<T> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.revision += 1;
        &mut self.value
    }
}

impl<'a, K, V> IntoIterator for &'a Tracked<HashMap<K, V>> {
    type Item = (&'a K, &'a V);
    type IntoIter = Iter<'a, K, V>;

    fn into_iter(self) -> Self::IntoIter {
        self.value.iter()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

    impl<T> Tracked<T> {
        pub fn into_inner(self) -> T {
            self.value
        }
    }

    impl<T> From<T> for Tracked<T> {
        /// The revision differs from those of all others, as a test can show several to one reader.
        fn from(value: T) -> Self {
            static MADE: AtomicU64 = AtomicU64::new(1);
            Self { value, revision: MADE.fetch_add(1, Relaxed) << 32 }
        }
    }

    #[test]
    fn only_a_mutable_use_changes_the_revision() {
        let mut agents = Agents::default();
        let before = agents.revision();
        assert!(agents.get("a").is_none() && (&agents).into_iter().next().is_none());
        assert_eq!(agents.revision(), before);
        assert!(agents.get_mut("a").is_none());
        assert_ne!(agents.revision(), before);
    }
}
