//! Browser-launch abstraction.
//!
//! Trait + two implementations (one real, one explicitly fake). The
//! abstraction isn't really "browser" — it's *"present this
//! authorization URI to the user through the normal interactive
//! mechanism."* `BrowserLauncher` is a reasonable name for the
//! current requirement.
//!
//! Launch failure MUST return `BrowserError` so the caller can
//! surface the URL to the user as `LoginError::BrowserLaunchFailed`.
//! The loopback listener stays alive on launch failure (within the
//! timeout) so a user who copy-pastes the URL into any browser on
//! the same machine still completes the dance.

use thiserror::Error;

/// Browser launcher — invoked by the login flow with the computed
/// authorization URL.
///
/// Implementations SHOULD return promptly (fire-and-forget). The
/// return value signals *was the launch attempt accepted by the
/// OS*; it does NOT signal "the user has visited the URL."
///
/// Must be `Send + Sync` because the login flow may invoke this
/// from any task.
pub trait BrowserLauncher: Send + Sync {
    /// Open `url` in the user's default browser. Return
    /// `Ok(())` if the OS accepted the launch request;
    /// `Err(BrowserError)` otherwise.
    fn open(&self, url: &str) -> Result<(), BrowserError>;
}

/// Browser-launch failure. Carried into `LoginError::
/// BrowserLaunchFailed { url }` by the login flow.
#[derive(Debug, Error)]
#[error("{0}")]
pub struct BrowserError(pub String);

/// `BrowserLauncher` that spawns the system's standard
/// "open this URL" command: `open` on macOS, `xdg-open` on
/// Linux, `cmd /c start` on Windows.
///
/// Deliberately uses `std::process::Command` directly — no new
/// workspace dependency, trivial audit surface.
pub struct SystemBrowserLauncher;

impl BrowserLauncher for SystemBrowserLauncher {
    fn open(&self, url: &str) -> Result<(), BrowserError> {
        use std::process::Command;

        #[cfg(target_os = "macos")]
        let (cmd, args) = ("open", vec![url]);

        #[cfg(target_os = "linux")]
        let (cmd, args) = ("xdg-open", vec![url]);

        #[cfg(target_os = "windows")]
        let (cmd, args) = ("cmd", vec!["/C", "start", "", url]);

        #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
        {
            return Err(BrowserError(format!(
                "no system-browser launcher wired for this OS; URL: {url}"
            )));
        }

        #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
        {
            // Spawn (fire-and-forget) — if the OS could not start
            // the command, surface that; otherwise consider the
            // launch accepted (the browser's own startup is async
            // and out of our visibility).
            Command::new(cmd)
                .args(&args)
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
                .map(|_child| ())
                .map_err(|e| BrowserError(format!("spawn `{cmd}`: {e}")))
        }
    }
}
