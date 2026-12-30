//! Hides a ckey behind a key. The recorder seals each ckey once and writes the
//! result in an Alias record; the viewer opens it again.
//!
//! The nonce comes from the caller so this crate needs no random source: it
//! has to build for WebAssembly too, where `getrandom` wants extra setup.

use chacha20poly1305::{
	KeyInit, XChaCha20Poly1305, XNonce,
	aead::{Aead, Payload},
};
use sha2::{Digest, Sha256};

pub const NONCE_LEN: usize = 24;

/// The nonce, then the ciphertext and its tag. The alias is authenticated too,
/// so a sealed ckey cannot be moved under another alias.
pub fn seal(key: &str, nonce: [u8; NONCE_LEN], alias: &[u8], ckey: &[u8]) -> Vec<u8> {
	let sealed = cipher(key)
		.encrypt(&XNonce::from(nonce), Payload {
			msg: ckey,
			aad: alias,
		})
		.expect("a ckey is far under the length limit");
	[nonce.as_slice(), &sealed].concat()
}

/// None when `key` is not the key it was sealed with, or the bytes were
/// changed.
pub fn open(key: &str, alias: &[u8], sealed: &[u8]) -> Option<String> {
	let (nonce, ciphertext) = sealed.split_first_chunk::<NONCE_LEN>()?;
	let ckey = cipher(key)
		.decrypt(&XNonce::from(*nonce), Payload {
			msg: ciphertext,
			aad: alias,
		})
		.ok()?;
	String::from_utf8(ckey).ok()
}

fn cipher(key: &str) -> XChaCha20Poly1305 {
	XChaCha20Poly1305::new(&Sha256::digest(key.as_bytes()))
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn opens_with_the_key_it_was_sealed_with() {
		let sealed = seal("hunter2", [1; NONCE_LEN], b"anon1", b"alice");
		assert_eq!(open("hunter2", b"anon1", &sealed).as_deref(), Some("alice"));
	}

	#[test]
	fn a_wrong_key_does_not_open() {
		let sealed = seal("hunter2", [1; NONCE_LEN], b"anon1", b"alice");
		assert_eq!(open("hunter3", b"anon1", &sealed), None);
	}

	#[test]
	fn another_alias_does_not_open() {
		let sealed = seal("hunter2", [1; NONCE_LEN], b"anon1", b"alice");
		assert_eq!(open("hunter2", b"anon2", &sealed), None);
	}

	#[test]
	fn cut_short_bytes_do_not_open() {
		assert_eq!(open("hunter2", b"anon1", &[0; NONCE_LEN - 1]), None);
	}
}
