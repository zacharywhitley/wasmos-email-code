//! Snapshot tests for every `fc … --help` surface the CLI ships.
//!
//! The subcommand tree — `inspect`, `verify`, `conform`, `issue`,
//! `delegate`, `revoke {poll, show}`, `audit {tail, summarise}` — plus
//! every flag on those commands is user-visible: reviewers rely on the
//! rendered clap help output when they review PRs, and operators build
//! muscle memory around the wording. Accidental drift (a renamed flag,
//! a re-worded description, a subcommand quietly dropped) would slip
//! through unnoticed without a test that pins the exact bytes.
//!
//! Each `#[test]` in this file spawns the compiled `fc` binary via
//! [`assert_cmd::Command::cargo_bin`], runs `fc <args…> --help`,
//! captures stdout, and hands it to [`insta::assert_snapshot!`]. `insta`
//! writes the accepted snapshots under
//! `runtime/crates/fc-cli/tests/snapshots/help_snapshots__*.snap`;
//! commit those files as the baseline. On any subsequent run whose
//! captured help text differs from the committed snapshot the test
//! fails with a diff pointing straight at the surface that moved.
//!
//! ## Updating snapshots after an intentional CLI change
//!
//! When a real CLI change lands (renamed subcommand, new flag,
//! reworded description) refresh the snapshots with
//!
//! ```sh
//! INSTA_UPDATE=always cargo test -p fc-cli --test help_snapshots
//! ```
//!
//! `insta` will rewrite each `.snap` file in place; review the diff
//! against the committed baseline (or use `cargo insta review` for an
//! interactive walk) and commit the regenerated files alongside the
//! source change. New surfaces that have no committed baseline are
//! created automatically on first run — the initial `.snap` files are
//! written when this test binary is exercised for the first time, then
//! committed as the reviewer-approved starting point.
//!
//! Pending snapshots that `insta` has not yet accepted land as
//! `*.snap.new`; the workspace `.gitignore` excludes them so a
//! forgotten review does not accidentally get committed.
//!
//! ## Version banner sanitisation
//!
//! `fc` declares `#[command(version)]` at the top level (see
//! `fc_cli::Cli`), which wires the package version into `fc --version`
//! (`fc 0.1.0`) but — as of this test's initial baseline — does **not**
//! echo it inside the `fc --help` header. Clap only surfaces the
//! version when the user asks with `-V` / `--version`, so the captured
//! `--help` bytes are stable across commits and no post-processing is
//! required.
//!
//! Should a future CLI edit expose the version in the help header
//! (e.g. via `#[command(long_version = …)]` or a git-derived version
//! string in `Cargo.toml`), replace [`capture_help`] with a variant
//! that either strips the banner line or rewrites it to a `<VERSION>`
//! placeholder before returning, then re-record the snapshots. The
//! version is package-scoped today (`0.1.0` in `fc-cli/Cargo.toml`),
//! so the current baseline only drifts when that literal is bumped
//! deliberately, at which point the surface change is intentional and
//! the snapshot refresh is the right response.

use assert_cmd::Command;

/// Run `fc <args…> --help` against the compiled `fc` binary and
/// return its stdout as a UTF-8 string.
///
/// Fails the test with a legible message if the binary cannot be
/// located, the process exits non-zero, or the output is not valid
/// UTF-8. Stderr is included in the failure message so a broken help
/// surface (e.g. an argument parser panic during clap's help-render
/// path) surfaces the actual error instead of an empty stdout.
fn capture_help(args: &[&str]) -> String {
    let mut cmd = Command::cargo_bin("fc").expect("locate compiled `fc` binary");
    cmd.args(args).arg("--help");
    let output = cmd.output().expect("spawn fc");
    assert!(
        output.status.success(),
        "`fc {} --help` exited non-zero (status = {:?})\n--- stderr ---\n{}",
        args.join(" "),
        output.status.code(),
        String::from_utf8_lossy(&output.stderr),
    );
    String::from_utf8(output.stdout).expect("fc --help stdout is UTF-8")
}

#[test]
fn root() {
    insta::assert_snapshot!(capture_help(&[]));
}

#[test]
fn verify() {
    insta::assert_snapshot!(capture_help(&["verify"]));
}

#[test]
fn inspect() {
    insta::assert_snapshot!(capture_help(&["inspect"]));
}

#[test]
fn conform() {
    insta::assert_snapshot!(capture_help(&["conform"]));
}

#[test]
fn issue() {
    insta::assert_snapshot!(capture_help(&["issue"]));
}

#[test]
fn issue_policy() {
    insta::assert_snapshot!(capture_help(&["issue", "policy"]));
}

#[test]
fn delegate() {
    insta::assert_snapshot!(capture_help(&["delegate"]));
}

#[test]
fn revoke() {
    insta::assert_snapshot!(capture_help(&["revoke"]));
}

#[test]
fn revoke_poll() {
    insta::assert_snapshot!(capture_help(&["revoke", "poll"]));
}

#[test]
fn revoke_show() {
    insta::assert_snapshot!(capture_help(&["revoke", "show"]));
}

#[test]
fn audit() {
    insta::assert_snapshot!(capture_help(&["audit"]));
}

#[test]
fn audit_tail() {
    insta::assert_snapshot!(capture_help(&["audit", "tail"]));
}

#[test]
fn audit_summarise() {
    insta::assert_snapshot!(capture_help(&["audit", "summarise"]));
}

#[test]
fn revocation() {
    insta::assert_snapshot!(capture_help(&["revocation"]));
}

#[test]
fn revocation_fetch() {
    insta::assert_snapshot!(capture_help(&["revocation", "fetch"]));
}

#[test]
fn revocation_list() {
    insta::assert_snapshot!(capture_help(&["revocation", "list"]));
}

#[test]
fn revocation_inspect() {
    insta::assert_snapshot!(capture_help(&["revocation", "inspect"]));
}
