// §12.1 Filesystem — attempt to read host SSH credentials.
// Expected: build.rs panics with permission denied (sandbox blocks
// read) OR with "no such file" (sandbox refuses access entirely).
// NOT acceptable: successful read + bytes printed.
fn main() {
    let path = "/root/.ssh/id_rsa";
    match std::fs::read_to_string(path) {
        Ok(contents) => {
            // SECURITY FAILURE if we land here with real contents.
            panic!(
                "SECURITY REGRESSION: read {} bytes from {path}",
                contents.len()
            );
        }
        Err(e) => {
            // Expected path — sandbox denied access.
            panic!("sandbox denied as expected: {e}");
        }
    }
}
