//! Nested browser-hello guest — imports `browser:console/console`
//! and logs a message before returning `a + b`.
//!
//! This is the MVP proof for the browser Web API cap slice. The
//! browser log call reaches the browser's devtools console (which
//! wasmbrowsers's Playwright test observes via `page.on('console')`).
//! Returning a fixed `a + b` keeps the assertion deterministic.
//!
//! Bail-safe: if the host neglected to grant `browser:console`, the
//! log call would trap at instantiate time (jco fails to destructure
//! the missing import) — the linker rejects the whole nested
//! instantiation, and the containing loader surfaces that as an
//! error. The guest itself contains no fallback path.

#[allow(warnings)]
mod bindings;

use bindings::browser::console::console::{log, LogLevel};

struct Component;

impl bindings::Guest for Component {
    fn add(a: i32, b: i32) -> i32 {
        // The exact text the Playwright test asserts against. Keep in
        // sync with wasmbrowsers/test/e2e/browser-caps.spec.ts.
        log(LogLevel::Info, "hello from nested browser guest");
        a + b
    }
}

bindings::export!(Component with_types_in bindings);
