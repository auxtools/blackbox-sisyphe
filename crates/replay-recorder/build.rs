use std::process::Command;

fn main() {
	stamp_build_id();
	stamp_git_commit();
	println!("cargo:rerun-if-changed=src/hooks.cpp");
	cc::Build::new()
		.file("src/hooks.cpp")
		.cpp(true)
		.compile("replay-recorder-hooks");
}

/// Stamp `REPLAY_RECORDER_BUILD_ID`, which goes in every replay's header and
/// names the folder `build_production.ps1` files the symbols under. One already
/// in the environment wins, so the Windows and Linux builds of one release
/// share it.
fn stamp_build_id() {
	println!("cargo:rerun-if-env-changed=REPLAY_RECORDER_BUILD_ID");
	println!("cargo:rerun-if-changed=src");
	let build_id = std::env::var("REPLAY_RECORDER_BUILD_ID").unwrap_or_else(|_| {
		std::time::SystemTime::now()
			.duration_since(std::time::UNIX_EPOCH)
			.expect("system clock is before the epoch")
			.as_secs()
			.to_string()
	});
	println!("cargo:rustc-env=REPLAY_RECORDER_BUILD_ID={build_id}");
}

/// Stamp `REPLAY_RECORDER_GIT_COMMIT`. `+dirty` means a code file had
/// uncommitted changes, so the commit alone does not describe the binary.
/// `unknown` when git is missing, which is not worth failing a build over.
///
/// One already in the environment wins: `build_linux.sh` stamps on the host and
/// passes it into its container.
fn stamp_git_commit() {
	println!("cargo:rerun-if-env-changed=REPLAY_RECORDER_GIT_COMMIT");
	if let Ok(stamp) = std::env::var("REPLAY_RECORDER_GIT_COMMIT") {
		println!("cargo:rustc-env=REPLAY_RECORDER_GIT_COMMIT={stamp}");
		return;
	}

	// build_linux.sh copies this list, keep the two in step
	let commit = git(&["rev-parse", "--short=12", "HEAD"]);
	let dirty = git(&[
		"status",
		"--porcelain",
		"--",
		":(top,glob)crates/**/*.rs",
		":(top,glob)crates/**/*.h",
		":(top,glob)crates/**/*.cpp",
		":(top,glob)crates/**/Cargo.toml",
		":(top)Cargo.toml",
	])
	.is_some_and(|status| !status.is_empty());
	let stamp = match (commit, dirty) {
		(Some(commit), true) => format!("{commit}+dirty"),
		(Some(commit), false) => commit,
		(None, _) => "unknown".into(),
	};
	println!("cargo:rustc-env=REPLAY_RECORDER_GIT_COMMIT={stamp}");

	// moves on every commit, amend, checkout and reset. a missing path would
	// make cargo rerun this script on every build, so only name it when it
	// is there
	if let Some(reflog) = git(&["rev-parse", "--git-path", "logs/HEAD"])
		&& std::path::Path::new(&reflog).exists()
	{
		println!("cargo:rerun-if-changed={reflog}");
	}
}

fn git(args: &[&str]) -> Option<String> {
	let output = Command::new("git").args(args).output().ok()?;
	output
		.status
		.success()
		.then(|| String::from_utf8_lossy(&output.stdout).trim().to_owned())
}
