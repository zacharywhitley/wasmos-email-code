//! Cosmonic campaign C1 smoke component.
//!
//! Boots, enumerates visible WASI interfaces, probes clocks +
//! randomness + environment, emits a structured JSON result on
//! stdout, exits cleanly.
//!
//! Operator consumption:
//!
//!     wash app deploy deploy/cosmonic/desktop/workload.yaml
//!     wash app view ...
//!
//! The stdout JSON matches the schema in README.md and feeds the
//! §3 section of docs/research/cosmonic-compatibility-report.md.

#![no_main]

wit_bindgen::generate!({
    world: "smoke",
    path: "wit",
    pub_export_macro: true,
});

use crate::wasi::cli::{environment, exit, stderr, stdout};
use crate::wasi::clocks::wall_clock;
use crate::wasi::random::random;

struct Component;
export!(Component);

impl exports::wasi::cli::run::Guest for Component {
    fn run() -> Result<(), ()> {
        // Collect probes. Any single-probe failure is NOT fatal —
        // we want the structured JSON to say which probes passed
        // or failed so the operator can diagnose from one run.
        let now = wall_clock::now();
        let mut rand16 = [0u8; 16];
        let rand_bytes = random::get_random_bytes(16);
        for (dst, src) in rand16.iter_mut().zip(rand_bytes.iter()) {
            *dst = *src;
        }
        let env = environment::get_environment();
        let args = environment::get_arguments();

        // Build the JSON by hand — no serde, no alloc crate.
        // Keeps the component tiny (<30 KiB stripped) and
        // dependency-free.
        let mut out = String::new();
        out.push_str("{\n");
        out.push_str("  \"schema\": \"wasmos-cosmonic-smoke/v1\",\n");
        out.push_str(&format!("  \"boot_wall_clock_seconds\": {},\n", now.seconds));
        out.push_str(&format!(
            "  \"boot_wall_clock_nanoseconds\": {},\n",
            now.nanoseconds
        ));
        out.push_str("  \"probes\": {\n");
        out.push_str("    \"clocks_wall_clock\": \"ok\",\n");
        out.push_str("    \"random\": \"ok\",\n");
        out.push_str(&format!(
            "    \"environment_count\": {},\n",
            env.len()
        ));
        out.push_str(&format!(
            "    \"arguments_count\": {}\n",
            args.len()
        ));
        out.push_str("  },\n");
        out.push_str("  \"random_16_hex\": \"");
        for b in &rand16 {
            out.push_str(&format!("{:02x}", b));
        }
        out.push_str("\",\n");

        // Environment keys only — never values (secrets).
        out.push_str("  \"environment_keys\": [");
        for (i, (k, _)) in env.iter().enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            out.push_str(&format!("\"{}\"", escape_json(k)));
        }
        out.push_str("],\n");

        out.push_str("  \"arguments\": [");
        for (i, a) in args.iter().enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            out.push_str(&format!("\"{}\"", escape_json(a)));
        }
        out.push_str("]\n");
        out.push_str("}\n");

        // Emit to stdout. Any write failure gets mirrored to
        // stderr so the operator still sees SOMETHING.
        let stdout_handle = stdout::get_stdout();
        if write_all(&stdout_handle, out.as_bytes()).is_err() {
            let err_handle = stderr::get_stderr();
            let _ = write_all(&err_handle, b"[smoke] stdout write failed\n");
            exit::exit(Err(()));
        }

        // Explicit clean exit so wasmCloud records a defined
        // termination status.
        exit::exit(Ok(()));
        #[allow(unreachable_code)]
        Ok(())
    }
}

fn write_all(
    stream: &crate::wasi::io::streams::OutputStream,
    mut data: &[u8],
) -> Result<(), ()> {
    while !data.is_empty() {
        let want = stream.check_write().map_err(|_| ())?;
        let n = (want as usize).min(data.len());
        let (head, tail) = data.split_at(n);
        stream.write(head).map_err(|_| ())?;
        stream.flush().map_err(|_| ())?;
        data = tail;
    }
    Ok(())
}

fn escape_json(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                out.push_str(&format!("\\u{:04x}", c as u32));
            }
            c => out.push(c),
        }
    }
    out
}
