//! build.rs — emits linker search paths for libvips when the
//! `libvips` feature is enabled.
//!
//! The upstream `libvips` 2.3 crate's build.rs emits `rustc-link-lib`
//! for `-lvips`, `-lglib-2.0`, `-lgobject-2.0` but NOT the
//! corresponding `-L` search paths. On macOS with Homebrew, that
//! makes the linker fail with `ld: library 'vips' not found`.
//!
//! We fill the gap here: use pkg-config to discover the correct
//! `-L` paths and emit them. Feature-gated so builds without
//! `--features libvips` don't require pkg-config on PATH.

fn main() {
    println!("cargo:rerun-if-changed=build.rs");

    #[cfg(feature = "libvips")]
    emit_libvips_link_search();
}

#[cfg(feature = "libvips")]
fn emit_libvips_link_search() {
    println!("cargo:rerun-if-env-changed=PKG_CONFIG_PATH");
    println!("cargo:rerun-if-env-changed=LIBRARY_PATH");

    // Try pkg-config first — the canonical way to discover the
    // system libvips + glib installation.
    let libs = std::process::Command::new("pkg-config")
        .args(["--libs", "vips", "glib-2.0", "gobject-2.0"])
        .output();

    if let Ok(out) = libs {
        if out.status.success() {
            let s = String::from_utf8_lossy(&out.stdout);
            for token in s.split_whitespace() {
                if let Some(path) = token.strip_prefix("-L") {
                    println!("cargo:rustc-link-search=native={path}");
                }
                // Skip -l flags — the libvips crate already emits
                // those via its own rustc-link-lib directives.
            }
            return;
        }
    }

    // Fallback: probe well-known Homebrew paths on macOS. The
    // libvips crate emits -lvips + -lglib-2.0 + -lgobject-2.0 which
    // the linker needs to resolve; without pkg-config we have to
    // guess where they live.
    #[cfg(target_os = "macos")]
    {
        for path in &[
            "/opt/homebrew/lib",
            "/usr/local/lib",
        ] {
            if std::path::Path::new(path).exists() {
                println!("cargo:rustc-link-search=native={path}");
            }
        }
    }
}
