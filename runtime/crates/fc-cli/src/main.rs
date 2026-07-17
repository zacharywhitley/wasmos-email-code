//! `fc` binary entry point. Delegates to [`fc_cli::run_from_env`].

fn main() {
    std::process::exit(fc_cli::run_from_env().as_i32());
}
