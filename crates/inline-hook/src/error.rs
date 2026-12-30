#[derive(Debug, thiserror::Error)]
pub enum Error {
	#[error("could not allocate memory for the stub: {0}")]
	Alloc(#[from] region::Error),
	#[error("could not patch the site: {0}")]
	Detour(#[from] retour::Error),
}

pub type Result<T> = std::result::Result<T, Error>;
