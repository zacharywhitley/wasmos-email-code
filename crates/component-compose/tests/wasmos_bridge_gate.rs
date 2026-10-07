//! Item 4 grep-gate: no direct `wac-parser` imports in component-compose.

use std::path::PathBuf;

#[test]
fn no_direct_wac_parser_imports() {
    let crate_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let src = crate_root.join("src");
    // Forbidden pattern built at runtime so the gate test's own
    // source doesn't trip the gate.
    let forbidden = {
        let mut s = String::from("wac_");
        s.push_str("parser::");
        s
    };
    let use_forbidden = {
        let mut s = String::from("use wac_");
        s.push_str("parser");
        s
    };
    let mut violations: Vec<String> = Vec::new();
    walk(&src, &mut |path| {
        if path.extension().and_then(|s| s.to_str()) != Some("rs") {
            return;
        }
        let Ok(content) = std::fs::read_to_string(path) else {
            return;
        };
        for (lineno, line) in content.lines().enumerate() {
            let code = line.split("//").next().unwrap_or("").trim();
            if code.contains(forbidden.as_str()) || code.starts_with(use_forbidden.as_str()) {
                violations.push(format!("{}:{}: {}", path.display(), lineno + 1, code));
            }
        }
    });
    assert!(
        violations.is_empty(),
        "component-compose must go through wasmos-compose, not wac-parser directly:\n{}",
        violations.join("\n")
    );
}

fn walk(dir: &std::path::Path, f: &mut dyn FnMut(&std::path::Path)) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            walk(&path, f);
        } else {
            f(&path);
        }
    }
}
