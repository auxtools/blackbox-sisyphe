pub use replay_format::{AtomKind, FastMap, FastSet, Filter, NONE, Ref};

pub trait FilterMatch {
	fn matches(&self, other: &Self) -> bool;
}

// recordings carry no ordinal, so unnamed filters of one kind pair with the
// first
impl FilterMatch for Filter {
	fn matches(&self, other: &Self) -> bool {
		self.kind == other.kind && self.name == other.name
	}
}
