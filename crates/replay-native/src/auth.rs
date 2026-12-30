//! HTTP Basic authentication for recordings and icon packs fetched from a URL,
//! plus saved credentials keyed by domain (`host` with non-default port).

use base64::{Engine, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Credentials {
	pub username: String,
	pub password: String,
}

impl Credentials {
	/// The `Authorization` header value for HTTP Basic auth.
	pub fn header_value(&self) -> String {
		let encoded = STANDARD.encode(format!("{}:{}", self.username, self.password));
		format!("Basic {encoded}")
	}
}

/// Saved HTTP credentials keyed by domain (`host`, plus `:port` when not the
/// scheme's default).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedAuth(BTreeMap<String, Credentials>);

impl SavedAuth {
	pub fn parse(raw: &str) -> Self {
		serde_json::from_str(raw).unwrap_or_default()
	}

	pub fn encode(&self) -> String {
		serde_json::to_string(self).expect("saved auth encodes as JSON")
	}

	pub fn get(&self, domain: &str) -> Option<&Credentials> {
		self.0.get(domain)
	}

	pub fn set(&mut self, domain: String, credentials: Credentials) {
		self.0.insert(domain, credentials);
	}

	pub fn remove(&mut self, domain: &str) -> bool {
		self.0.remove(domain).is_some()
	}
}

/// The domain key for `url`: lowercase host, plus `:port` when non-default.
/// On wasm, relative URLs are resolved against the page's own location.
#[cfg(not(target_arch = "wasm32"))]
pub fn domain_of(url: &str) -> Option<String> {
	let parsed = url::Url::parse(url).ok()?;
	let host = parsed.host_str()?;
	Some(match parsed.port() {
		Some(port) => format!("{host}:{port}"),
		None => host.to_owned(),
	})
}

#[cfg(target_arch = "wasm32")]
pub fn domain_of(url: &str) -> Option<String> {
	let page = web_sys::window()?.location().href().ok()?;
	let parsed = web_sys::Url::new_with_base(url, &page).ok()?;
	let host = parsed.host();
	(!host.is_empty()).then_some(host)
}

#[cfg(test)]
mod tests {
	use super::{Credentials, SavedAuth, domain_of};

	#[test]
	fn basic_header_encodes_user_and_pass() {
		let creds = Credentials {
			username: "aladdin".to_owned(),
			password: "open sesame".to_owned(),
		};
		assert_eq!(creds.header_value(), "Basic YWxhZGRpbjpvcGVuIHNlc2FtZQ==");
	}

	#[test]
	fn domain_normalizes_case_and_default_ports() {
		assert_eq!(
			domain_of("https://Replays.Example.COM/r/1.replay").as_deref(),
			Some("replays.example.com")
		);
		assert_eq!(
			domain_of("https://example.com:443/1.replay").as_deref(),
			Some("example.com")
		);
		assert_eq!(
			domain_of("http://127.0.0.1:8765/1.replay").as_deref(),
			Some("127.0.0.1:8765")
		);
		assert_eq!(domain_of("not a url"), None);
	}

	#[test]
	fn saved_auth_round_trips() {
		let mut saved = SavedAuth::default();
		let creds = Credentials {
			username: "lucy".to_owned(),
			password: "nya".to_owned(),
		};
		saved.set("replays.example.com".to_owned(), creds.clone());
		let parsed = SavedAuth::parse(&saved.encode());
		assert_eq!(parsed.get("replays.example.com"), Some(&creds));
		assert_eq!(parsed.get("other.example.com"), None);
	}
}
