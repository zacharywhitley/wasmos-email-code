// M0 probe guest. `cargo component` generates the `bindings` module from
// ../wit/world.wit. We implement the exported `ping` and call the host import
// `log` so the host can observe the round-trip in both directions.
#[allow(warnings)]
mod bindings;

use bindings::zerofs::probe::host_api::log;
use bindings::Guest;

struct Component;

impl Guest for Component {
    fn ping(n: u32) -> u32 {
        log(&format!("guest: ping({n}) -> {}", n + 1));
        n + 1
    }
}

bindings::export!(Component with_types_in bindings);
