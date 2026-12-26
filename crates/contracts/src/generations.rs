use serde::{Deserialize, Serialize};

pub const MIN_KEEP: u32 = 2;
pub const MAX_KEEP: u32 = 99;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Generation {
    pub number: u32,
    pub toplevel: String,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct GenerationSet {
    pub generations: Vec<Generation>,
    pub protected: Vec<String>,
}

impl GenerationSet {
    /// Ascending generation numbers that are neither among the newest `keep`
    /// generations nor pointing at a protected toplevel.
    pub fn removable(&self, keep: u32) -> Vec<u32> {
        let mut numbers: Vec<u32> = self
            .generations
            .iter()
            .map(|generation| generation.number)
            .collect();
        numbers.sort_unstable();
        let cut = numbers.len().saturating_sub(keep as usize);
        numbers[..cut]
            .iter()
            .copied()
            .filter(|number| {
                self.generations
                    .iter()
                    .find(|generation| generation.number == *number)
                    .is_some_and(|generation| !self.protected.contains(&generation.toplevel))
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn generation(number: u32, toplevel: &str) -> Generation {
        Generation {
            number,
            toplevel: toplevel.to_string(),
        }
    }

    #[test]
    fn removable_keeps_the_newest() {
        let set = GenerationSet {
            generations: vec![generation(1, "a"), generation(2, "b"), generation(3, "c")],
            protected: Vec::new(),
        };
        assert_eq!(set.removable(2), vec![1]);
    }

    #[test]
    fn removable_excludes_protected_toplevels() {
        let set = GenerationSet {
            generations: vec![generation(1, "a"), generation(2, "b"), generation(3, "c")],
            protected: vec!["a".to_string()],
        };
        assert_eq!(set.removable(1), vec![2]);
    }

    #[test]
    fn removable_excludes_every_protected_toplevel() {
        let set = GenerationSet {
            generations: vec![
                generation(1, "a"),
                generation(2, "b"),
                generation(3, "c"),
                generation(4, "d"),
            ],
            protected: vec!["a".to_string(), "b".to_string()],
        };
        assert_eq!(set.removable(1), vec![3]);
    }

    #[test]
    fn removable_is_empty_when_keep_covers_all() {
        let set = GenerationSet {
            generations: vec![generation(1, "a"), generation(2, "b")],
            protected: Vec::new(),
        };
        assert_eq!(set.removable(5), Vec::<u32>::new());
    }

    #[test]
    fn removable_is_ascending() {
        let set = GenerationSet {
            generations: vec![
                generation(3, "c"),
                generation(1, "a"),
                generation(2, "b"),
                generation(4, "d"),
            ],
            protected: Vec::new(),
        };
        assert_eq!(set.removable(1), vec![1, 2, 3]);
    }
}
