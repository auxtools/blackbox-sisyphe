//! Both desktop panels run the browser viewer's chat page.

use crate::chat::ToPanel;

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::ChatView;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub use linux::ChatView;

/// The game supplies trusted HTML. Allow inline styles and scripts, but
/// restrict image loads to embedded data and block external resources.
const CSP: &str =
	"default-src 'none'; img-src data:; style-src 'unsafe-inline'; script-src 'unsafe-inline'";

fn script(call: ToPanel) -> String {
	match call {
		ToPanel::Show(payload) => format!(
			"chat.show({})",
			serde_json::to_string(&payload).expect("a string encodes")
		),
		ToPanel::Picture(n, url) => format!(
			"chat.picture({n}, {})",
			serde_json::to_string(&url).expect("a string encodes")
		),
	}
}

fn page() -> String {
	let panel = include_str!("../web/chat_panel.css");
	let chat = include_str!("../web/chat.css");
	let script = include_str!("../web/chat.mjs");
	#[cfg(target_os = "linux")]
	// An offscreen window always gets WebKit's faint inactive selection.
	let (selection, highlight) = (
		include_str!("chat_view/selection.js"),
		"#chat ::selection { background: #386bd6; color: white; }",
	);
	#[cfg(not(target_os = "linux"))]
	let (selection, highlight) = ("", "");
	format!(
		"<!doctype html><html><head><meta charset=\"utf-8\"><meta \
		 http-equiv=\"Content-Security-Policy\" content=\"{CSP}\"><style>html, body {{ margin: 0; \
		 height: 100%; background: hsl(0, 0%, 8.3%); }} html {{ font-size: 12px; }} #chat {{ \
		 position: fixed; inset: 0; \
		 }}</style><style>{panel}</style><style>{chat}{highlight}</style></head><body><div \
		 id=\"chat\"></div><script type=\"module\">{script}\nglobalThis.chat = {{ show, picture \
		 }};\n{selection}</script></body></html>"
	)
}
