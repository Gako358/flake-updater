mod discover;
mod identify;
mod inspect;

pub use discover::{Places, default_names, find_folders};
pub use identify::identify;
pub use inspect::inspect;
