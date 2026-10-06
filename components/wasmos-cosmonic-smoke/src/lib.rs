//! Cosmonic campaign C1 smoke component.
//!
//! Boots, enumerates visible WASI interfaces, probes clocks +
//! randomness + environment, emits structured JSON on stdout,
//! exits cleanly.

#[allow(warnings)]
mod bindings;

use bindings::exports::wasi::cli::run::Guest;
use bindings::wasi::cli::{environment, exit, stderr, stdout};
use bindings::wasi::clocks::wall_clock;
use bindings::wasi::io::streams::OutputStream;
use bindings::wasi::random::random;

struct Component;
bindings::export!(Component with_types_in bindings);

impl Guest for Component {
    fn run() -> Result<(), ()> {
        let now = wall_clock::now();
        let rand_bytes = random::get_random_bytes(16);
        let env = environment::get_environment();
        let args = environment::get_arguments();

        let mut out = String::new();
        out.push_str("{\n");
        out.push_str("  \"schema\": \"wasmos-cosmonic-smoke/v1\",\n");
        out.push_str(&format!(
            "  \"boot_wall_clock_seconds\": {},\n",
            now.seconds,
        ));
        out.push_str(&format!(
            "  \"boot_wall_clock_nanoseconds\": {},\n",
            now.nanoseconds,
        ));
        out.push_str("  \"probes\": {\n");
        out.push_str("    \"clocks_wall_clock\": \"ok\",\n");
        out.push_str("    \"random\": \"ok\",\n");
        out.push_str(&format!(
            "    \"environment_count\": {},\n",
            env.len(),
        ));
        out.push_str(&format!(
            "    \"arguments_count\": {}\n",
            args.len(),
        ));
        out.push_str("  },\n");
        out.push_str("  \"random_16_hex\": \"");
        for b in &rand_bytes {
            out.push_str(&format!("{:02x}", b));
        }
        out.push_str("\",\n");

        // Keys only — never values (secrets).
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

        let stdout_handle = stdout::get_stdout();
        if write_all(&stdout_handle, out.as_bytes()).is_err() {
            let err_handle = stderr::get_stderr();
            let _ = write_all(&err_handle, b"[smoke] stdout write failed\n");
            exit::exit(Err(()));
        }

        exit::exit(Ok(()));
        #[allow(unreachable_code)]
        Ok(())
    }
}

fn write_all(stream: &OutputStream, mut data: &[u8]) -> Result<(), ()> {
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
