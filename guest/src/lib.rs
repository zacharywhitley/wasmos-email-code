// M2 step 1: minimal component linking the ZeroFS fs-core library.
#[allow(warnings)]
mod bindings;

use bindings::Guest;

struct Component;

impl Guest for Component {
    fn version() -> String {
        // Reference real ZeroFS types so the fs-core library is linked in and
        // must compile+link as part of the component.
        format!(
            "zerofs-wasm fs-core component; linked {} / {}",
            std::any::type_name::<zerofs::db::Db>(),
            std::any::type_name::<zerofs::fs::ZeroFS>(),
        )
    }
}

bindings::export!(Component with_types_in bindings);
