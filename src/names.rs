use heck::{ToLowerCamelCase, ToUpperCamelCase};

pub fn camel(s: &str) -> String {
    s.to_lower_camel_case()
}

pub fn pascal(s: &str) -> String {
    s.to_upper_camel_case()
}

const JS_RESERVED: &[&str] = &[
    "break", "case", "catch", "class", "const", "continue", "debugger", "default", "delete", "do",
    "else", "enum", "export", "extends", "false", "finally", "for", "function", "if", "import",
    "in", "instanceof", "new", "null", "return", "super", "switch", "this", "throw", "true", "try",
    "typeof", "var", "void", "while", "with", "yield", "let", "static", "await", "async",
    "implements", "interface", "package", "private", "protected", "public",
];

pub fn safe_ident(s: &str) -> String {
    let c = camel(s);
    if JS_RESERVED.contains(&c.as_str()) {
        format!("{c}_")
    } else {
        c
    }
}

pub fn safe_type(s: &str) -> String {
    let p = pascal(s);
    if JS_RESERVED.contains(&p.as_str()) {
        format!("{p}_")
    } else {
        p
    }
}
