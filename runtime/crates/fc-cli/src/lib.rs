//! FortuneCookie `fc` command-line tool.
//!
//! Normative reference: FC-0012 (Reference Runtime) §CLI.
//!
//! This crate ships the `fc` binary. Version `0.1` implements the
//! subset of FC-0012 §CLI that does not require a working signature
//! backend:
//!
//! * [`fc inspect`](Command::Inspect) — parse an `.fc` envelope and
//!   dump its manifest, signer table, and component list. **Does not
//!   verify.**
//! * [`fc verify`](Command::Verify) — a placeholder that performs
//!   structural checks only. The `fc-verify` crate that will do the
//!   real Stage-1 + Stage-2 verification is not yet present in this
//!   worktree; when it lands, this subcommand routes through it and
//!   emits exit codes per the FC-0012 §CLI table
//!   ([`ExitCode`]).
//! * [`fc conform`](Command::Conform) — emit the machine-readable
//!   conformance statement (FC-0012 §Conformance statement).
//!
//! Everything is exposed as a library so integration tests can drive
//! the CLI in-process. The `fc` binary is a two-line wrapper around
//! [`run_from_env`].
//!
//! ## Exit-code contract
//!
//! FC-0012 §CLI table reserves distinct exit codes for allow / deny /
//! abstain / challenge / framing / config / revocation. Callers can
//! remap the "middle-ground" outcomes with `--abstain-as` and
//! `--challenge-as` when running `fc verify`; the mapping is applied
//! by [`ExitCode::apply_mapping`].

#![deny(missing_docs)]

use std::path::PathBuf;

use clap::{ArgAction, Parser, Subcommand, ValueEnum};

pub mod conform;
pub mod inspect;
pub mod revoke;
pub mod verify;

/// Top-level CLI parser.
#[derive(Debug, Parser)]
#[command(
    name = "fc",
    version,
    about = "FortuneCookie CLI — inspect, verify, and report conformance for .fc artifacts (FC-0012 §CLI)."
)]
pub struct Cli {
    /// Subcommand to run.
    #[command(subcommand)]
    pub command: Command,
}

/// One of the FC-0012 §CLI subcommands. The scaffold implements the
/// three that do not require a working signature backend, plus the
/// `revoke` family that drives `fc-revocation`.
#[derive(Debug, Subcommand)]
pub enum Command {
    /// Verify a `.fc` artifact. Structural-only in this scaffold; the
    /// full policy verifier lands with `fc-verify`.
    Verify(VerifyArgs),
    /// Parse and dump a `.fc` artifact for human inspection.
    Inspect(InspectArgs),
    /// Emit the reference runtime's conformance statement.
    Conform,
    /// Poll a revocation URL or inspect a persisted cache.
    #[command(subcommand)]
    Revoke(RevokeCommand),
}

/// Subcommands under `fc revoke`.
///
/// The two operations are deliberately split: `poll` is a network-facing
/// side effect (fetch, verify, merge into cache) while `show` is a
/// read-only dump of the cache file. Keeping them separate lets an
/// operator run `show` in an audit context without any risk of writing.
#[derive(Debug, Subcommand)]
pub enum RevokeCommand {
    /// Fetch a `.fcrev` revocation set from a URL, verify it against the
    /// trust store, and merge it into the on-disk cache.
    Poll(RevokePollArgs),
    /// Print the persisted [`fc_revocation::RevocationCache`] as a
    /// human-readable table.
    Show(RevokeShowArgs),
}

/// Arguments for `fc revoke poll`.
#[derive(Debug, Parser)]
pub struct RevokePollArgs {
    /// URL to fetch. HTTP GET is issued exactly once per invocation.
    #[arg(long, value_name = "URL")]
    pub url: String,
    /// Path to an `fc-trust-store` TOML file. Trusted signers here
    /// authenticate the fetched `.fcrev` envelope.
    #[arg(long, value_name = "PATH")]
    pub trust_store: PathBuf,
    /// Path to the cache file on disk. Created if it does not exist.
    #[arg(long, value_name = "PATH")]
    pub cache: PathBuf,
    /// Per-request timeout in seconds. Defaults to 10.
    #[arg(long, value_name = "SECS", default_value_t = 10)]
    pub timeout_secs: u64,
}

/// Arguments for `fc revoke show`.
#[derive(Debug, Parser)]
pub struct RevokeShowArgs {
    /// Path to the cache file on disk.
    #[arg(long, value_name = "PATH")]
    pub cache: PathBuf,
}

/// Arguments for `fc verify`.
#[derive(Debug, Parser)]
pub struct VerifyArgs {
    /// Path to the `.fc` artifact to verify.
    pub artifact: PathBuf,
    /// Emit the result as a JSON object on stdout.
    #[arg(long, action = ArgAction::SetTrue)]
    pub json: bool,
    /// Remap the `abstain` outcome for the exit code.
    #[arg(long, value_enum)]
    pub abstain_as: Option<AbstainMap>,
    /// Remap the `challenge` outcome for the exit code.
    #[arg(long, value_enum)]
    pub challenge_as: Option<ChallengeMap>,
    /// Optional path to a `fc-trust-store` TOML file. When set, the
    /// verifier's trust posture is *replaced* by the loaded entries and
    /// cryptographic verification is required. When unset, the CLI
    /// keeps its scaffold auto-trust posture (every signer accepted).
    #[arg(long, value_name = "PATH")]
    pub trust_config: Option<PathBuf>,
    /// Parent `.fc` envelope to feed the delegation-chain resolver.
    ///
    /// Repeatable — every `--parent-envelope` accumulates into a
    /// content-addressed in-memory pool (see
    /// [`fc_verify::MemoryParentSource`]). When the artifact under
    /// verification is a delegate cookie, the verifier walks its
    /// `delegation.parent` chain by cookie id against this pool. Non-
    /// delegate artifacts ignore the flag.
    ///
    /// Envelopes are loaded eagerly — a parse or I/O failure surfaces
    /// as [`ExitCode::Framing`] before verification runs, keeping
    /// operator-facing errors close to their cause.
    #[arg(long = "parent-envelope", value_name = "PATH")]
    pub parent_envelopes: Vec<PathBuf>,
    /// Override [`fc_verify::VerifierBuilder::max_delegation_depth`].
    ///
    /// The default is inherited from `fc-verify`
    /// ([`fc_verify::DEFAULT_MAX_DELEGATION_DEPTH`]). Setting `0`
    /// rejects every delegate — root cookies (which never carry a
    /// delegation record) verify unaffected.
    #[arg(long = "max-delegation-depth", value_name = "N")]
    pub max_delegation_depth: Option<u32>,
}

/// Arguments for `fc inspect`.
#[derive(Debug, Parser)]
pub struct InspectArgs {
    /// Path to the `.fc` artifact to dump.
    pub artifact: PathBuf,
    /// Emit the dump as a JSON object on stdout.
    #[arg(long, action = ArgAction::SetTrue)]
    pub json: bool,
}

/// Policies for `--abstain-as`. `Abstain` is the FC-0012 default and
/// keeps the exit code at 2.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum AbstainMap {
    /// Remap `abstain` to `allow` (exit 0).
    Allow,
    /// Remap `abstain` to `deny` (exit 1).
    Deny,
    /// Keep `abstain` as `abstain` (exit 2). This is the default.
    Abstain,
}

/// Policies for `--challenge-as`. `Challenge` is the FC-0012 default
/// and keeps the exit code at 3.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum ChallengeMap {
    /// Remap `challenge` to `allow` (exit 0).
    Allow,
    /// Remap `challenge` to `deny` (exit 1).
    Deny,
    /// Keep `challenge` as `challenge` (exit 3). This is the default.
    Challenge,
}

/// Exit codes surfaced by the `fc` binary.
///
/// Per FC-0012 §CLI:
///
/// | Code | Meaning                                            |
/// | ---- | -------------------------------------------------- |
/// | 0    | Decision `allow`.                                  |
/// | 1    | Decision `deny`.                                   |
/// | 2    | Decision `abstain` (inconclusive).                 |
/// | 3    | Decision `challenge` (evidence requested).         |
/// | 64   | Framing / signature / manifest / resolution error. |
/// | 65   | Configuration or trust-policy loading failed.      |
/// | 66   | Revocation error (FC-0013 §Freshness modes).       |
/// | 67   | Revocation HTTP transport / status error.          |
/// | 68   | Revocation on-disk cache I/O error.                |
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum ExitCode {
    /// Underlying decision was `allow`.
    Allow = 0,
    /// Underlying decision was `deny`.
    Deny = 1,
    /// Underlying decision was `abstain`.
    Abstain = 2,
    /// Underlying decision was `challenge`.
    Challenge = 3,
    /// Framing / signature / manifest / resolution error.
    Framing = 64,
    /// Configuration or trust-policy loading failed.
    Config = 65,
    /// Revocation error — untrusted issuer, expired set, or another
    /// FC-0013 §Freshness-modes rejection.
    Revocation = 66,
    /// Revocation HTTP transport error: connection refused, DNS
    /// failure, non-2xx status, or a body that exceeds
    /// [`fc_revocation::MAX_BODY_BYTES`]. Kept distinct from
    /// [`Self::Revocation`] so operators can wire a retry loop
    /// exclusively to transport hiccups.
    RevocationHttp = 67,
    /// Revocation cache I/O error — the on-disk cache file could not
    /// be read, written, or parsed. Distinct from [`Self::Config`]:
    /// the trust store is the config half; the cache is state the
    /// runtime owns.
    RevocationCacheIo = 68,
}

impl ExitCode {
    /// Apply the CLI's `--abstain-as` and `--challenge-as` remapping to
    /// a decision-shaped exit code.
    ///
    /// Non-decision exit codes (framing, config, revocation) pass
    /// through unchanged: the remapping table only projects the
    /// "middle-ground" decisions onto the two-way outcome that shell
    /// pipelines want.
    ///
    /// This is a pure function on the exit-code enum so both `main`
    /// and the unit tests can exercise it directly.
    ///
    /// # Examples
    ///
    /// ```
    /// use fc_cli::{ExitCode, AbstainMap, ChallengeMap};
    /// assert_eq!(
    ///     ExitCode::Abstain.apply_mapping(Some(AbstainMap::Deny), None),
    ///     ExitCode::Deny,
    /// );
    /// assert_eq!(
    ///     ExitCode::Challenge.apply_mapping(None, Some(ChallengeMap::Allow)),
    ///     ExitCode::Allow,
    /// );
    /// // Errors are not remapped.
    /// assert_eq!(
    ///     ExitCode::Framing.apply_mapping(Some(AbstainMap::Deny), Some(ChallengeMap::Deny)),
    ///     ExitCode::Framing,
    /// );
    /// ```
    pub fn apply_mapping(
        self,
        abstain_as: Option<AbstainMap>,
        challenge_as: Option<ChallengeMap>,
    ) -> ExitCode {
        match self {
            ExitCode::Abstain => match abstain_as.unwrap_or(AbstainMap::Abstain) {
                AbstainMap::Allow => ExitCode::Allow,
                AbstainMap::Deny => ExitCode::Deny,
                AbstainMap::Abstain => ExitCode::Abstain,
            },
            ExitCode::Challenge => match challenge_as.unwrap_or(ChallengeMap::Challenge) {
                ChallengeMap::Allow => ExitCode::Allow,
                ChallengeMap::Deny => ExitCode::Deny,
                ChallengeMap::Challenge => ExitCode::Challenge,
            },
            other => other,
        }
    }

    /// The raw `i32` process exit code.
    pub fn as_i32(self) -> i32 {
        self as i32
    }
}

/// Parse [`std::env::args_os`] and dispatch to a subcommand. Returns
/// the exit code the process should terminate with.
pub fn run_from_env() -> ExitCode {
    let cli = Cli::parse();
    run(cli, &mut std::io::stdout(), &mut std::io::stderr())
}

/// Dispatch a parsed [`Cli`] to its subcommand.
///
/// `stdout` and `stderr` are threaded through explicitly so the
/// integration tests can capture output in-process without spawning a
/// subprocess (though the top-level tests still use `assert_cmd`).
pub fn run(
    cli: Cli,
    stdout: &mut dyn std::io::Write,
    stderr: &mut dyn std::io::Write,
) -> ExitCode {
    match cli.command {
        Command::Verify(args) => verify::run(&args, stdout, stderr),
        Command::Inspect(args) => inspect::run(&args, stdout, stderr),
        Command::Conform => conform::run(stdout, stderr),
        Command::Revoke(RevokeCommand::Poll(args)) => revoke::run_poll(&args, stdout, stderr),
        Command::Revoke(RevokeCommand::Show(args)) => revoke::run_show(&args, stdout, stderr),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exit_code_values_pin_fc0012_cli_table() {
        assert_eq!(ExitCode::Allow.as_i32(), 0);
        assert_eq!(ExitCode::Deny.as_i32(), 1);
        assert_eq!(ExitCode::Abstain.as_i32(), 2);
        assert_eq!(ExitCode::Challenge.as_i32(), 3);
        assert_eq!(ExitCode::Framing.as_i32(), 64);
        assert_eq!(ExitCode::Config.as_i32(), 65);
        assert_eq!(ExitCode::Revocation.as_i32(), 66);
    }

    #[test]
    fn default_mapping_is_identity_on_decisions() {
        for code in [
            ExitCode::Allow,
            ExitCode::Deny,
            ExitCode::Abstain,
            ExitCode::Challenge,
        ] {
            assert_eq!(code.apply_mapping(None, None), code);
        }
    }

    #[test]
    fn abstain_remap_targets_the_three_outcomes() {
        assert_eq!(
            ExitCode::Abstain.apply_mapping(Some(AbstainMap::Allow), None),
            ExitCode::Allow,
        );
        assert_eq!(
            ExitCode::Abstain.apply_mapping(Some(AbstainMap::Deny), None),
            ExitCode::Deny,
        );
        assert_eq!(
            ExitCode::Abstain.apply_mapping(Some(AbstainMap::Abstain), None),
            ExitCode::Abstain,
        );
    }

    #[test]
    fn challenge_remap_targets_the_three_outcomes() {
        assert_eq!(
            ExitCode::Challenge.apply_mapping(None, Some(ChallengeMap::Allow)),
            ExitCode::Allow,
        );
        assert_eq!(
            ExitCode::Challenge.apply_mapping(None, Some(ChallengeMap::Deny)),
            ExitCode::Deny,
        );
        assert_eq!(
            ExitCode::Challenge.apply_mapping(None, Some(ChallengeMap::Challenge)),
            ExitCode::Challenge,
        );
    }

    #[test]
    fn remap_does_not_cross_decision_categories() {
        // --abstain-as leaves challenge alone; --challenge-as leaves
        // abstain alone.
        assert_eq!(
            ExitCode::Challenge.apply_mapping(Some(AbstainMap::Deny), None),
            ExitCode::Challenge,
        );
        assert_eq!(
            ExitCode::Abstain.apply_mapping(None, Some(ChallengeMap::Deny)),
            ExitCode::Abstain,
        );
    }

    #[test]
    fn error_codes_never_remap() {
        for err in [
            ExitCode::Framing,
            ExitCode::Config,
            ExitCode::Revocation,
            ExitCode::RevocationHttp,
            ExitCode::RevocationCacheIo,
        ] {
            assert_eq!(
                err.apply_mapping(Some(AbstainMap::Allow), Some(ChallengeMap::Allow)),
                err,
            );
            assert_eq!(
                err.apply_mapping(Some(AbstainMap::Deny), Some(ChallengeMap::Deny)),
                err,
            );
        }
    }

    #[test]
    fn revocation_exit_codes_are_distinct() {
        assert_eq!(ExitCode::RevocationHttp.as_i32(), 67);
        assert_eq!(ExitCode::RevocationCacheIo.as_i32(), 68);
    }
}
