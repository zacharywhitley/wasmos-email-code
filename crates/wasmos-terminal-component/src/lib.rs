//! Terminal component. Implements `wasmos:terminal/terminal` — owns
//! an in-memory filesystem and dispatches ~10 built-in commands.
//!
//! Not a shell. No processes, no piping, no globbing. Every command
//! is pure over the component's own state; that's the point — the
//! demo exists to make the "capsule owns activity" boundary from
//! `docs/vela-capsules.md` tangible.

#[cfg(not(target_family = "wasm"))]
pub fn _placeholder() {}

#[cfg(target_family = "wasm")]
mod component {
    wit_bindgen::generate!({
        world: "terminal",
        path: "wit",
        generate_all,
    });

    use std::cell::RefCell;
    use std::collections::BTreeMap;

    use exports::wasmos::terminal::terminal::{
        Guest as TerminalGuest, GuestSession, OutputChunk, OutputStream,
        Session as ExportedSession,
    };

    struct Terminal;

    impl TerminalGuest for Terminal {
        type Session = TerminalSession;

        fn open(initial_cwd: String) -> ExportedSession {
            let (writer, reader) = wit_stream::new::<OutputChunk>();
            let mut fs = BTreeMap::new();
            fs.insert(
                "/README".to_string(),
                Node::File(
                    "wasmos-terminal demo\n\
                     ====================\n\
                     \n\
                     This terminal component owns its own in-memory\n\
                     filesystem and dispatches commands over it. Try:\n\
                     \n\
                       help          list commands\n\
                       ls /          list root directory\n\
                       cat /README   read this file\n\
                       mkdir /notes  make a directory\n\
                       touch /notes/todo   make a file\n\
                       ls /notes     confirm\n\
                     \n\
                     Every command runs entirely inside the wasm\n\
                     component — no host filesystem access.\n"
                        .to_string(),
                ),
            );
            fs.insert("/".to_string(), Node::Dir);
            let cwd = if is_valid_dir_path(&initial_cwd, &fs) {
                normalize_path(&initial_cwd)
            } else {
                "/".to_string()
            };
            ExportedSession::new(TerminalSession {
                state: RefCell::new(State {
                    cwd,
                    fs,
                    history: Vec::new(),
                }),
                writer: RefCell::new(Some(writer)),
                reader: RefCell::new(Some(reader)),
            })
        }
    }

    pub struct TerminalSession {
        state: RefCell<State>,
        writer: RefCell<Option<wit_bindgen::StreamWriter<OutputChunk>>>,
        reader: RefCell<Option<wit_bindgen::StreamReader<OutputChunk>>>,
    }

    struct State {
        cwd: String,
        fs: BTreeMap<String, Node>,
        history: Vec<String>,
    }

    enum Node {
        File(String),
        Dir,
    }

    impl GuestSession for TerminalSession {
        fn cwd(&self) -> String {
            self.state.borrow().cwd.clone()
        }

        fn prompt(&self) -> String {
            format!("{} $ ", self.state.borrow().cwd)
        }

        fn output(&self) -> wit_bindgen::StreamReader<OutputChunk> {
            // First caller gets the real reader; any subsequent call
            // gets a fresh empty stream (per-session single-consumer
            // contract). The browser adapter treats stream end as
            // terminal in that scenario.
            self.reader.borrow_mut().take().unwrap_or_else(|| {
                let (_, r) = wit_stream::new::<OutputChunk>();
                r
            })
        }

        async fn execute(&self, line: String) -> bool {
            let mut chunks = self.dispatch(&line);
            chunks.push(OutputChunk {
                stream: OutputStream::EndOfCommand,
                data: String::new(),
            });
            // Await the write so the async lift doesn't return
            // before the chunks land in the ring buffer. Same
            // pattern the counter uses for `command`.
            if let Some(w) = self.writer.borrow_mut().as_mut() {
                let _ = w.write(chunks).await;
            }
            true
        }
    }

    impl TerminalSession {
        fn dispatch(&self, line: &str) -> Vec<OutputChunk> {
            let trimmed = line.trim();
            if !trimmed.is_empty() {
                self.state.borrow_mut().history.push(trimmed.to_string());
            }
            if trimmed.is_empty() {
                return Vec::new();
            }
            let mut parts = trimmed.splitn(2, char::is_whitespace);
            let cmd = parts.next().unwrap_or("");
            let arg = parts.next().unwrap_or("").trim();

            match cmd {
                "help" => cmd_help(),
                "echo" => vec![out(&format!("{}\n", arg))],
                "date" => cmd_date(),
                "pwd" => vec![out(&format!("{}\n", self.state.borrow().cwd))],
                "cd" => self.cmd_cd(arg),
                "ls" => self.cmd_ls(arg),
                "cat" => self.cmd_cat(arg),
                "mkdir" => self.cmd_mkdir(arg),
                "touch" => self.cmd_touch(arg),
                "rm" => self.cmd_rm(arg),
                "history" => self.cmd_history(),
                "clear" => vec![out("\x1b[2J\x1b[H")],
                other => vec![err(&format!(
                    "{}: command not found (try `help`)\n",
                    other
                ))],
            }
        }

        fn resolve(&self, arg: &str) -> String {
            let state = self.state.borrow();
            if arg.starts_with('/') {
                normalize_path(arg)
            } else if arg.is_empty() {
                state.cwd.clone()
            } else {
                let joined = if state.cwd == "/" {
                    format!("/{}", arg)
                } else {
                    format!("{}/{}", state.cwd, arg)
                };
                normalize_path(&joined)
            }
        }

        fn cmd_cd(&self, arg: &str) -> Vec<OutputChunk> {
            let target = if arg.is_empty() { "/".to_string() } else { self.resolve(arg) };
            let mut state = self.state.borrow_mut();
            match state.fs.get(&target) {
                Some(Node::Dir) => {
                    state.cwd = target;
                    Vec::new()
                }
                Some(Node::File(_)) => {
                    vec![err(&format!("cd: not a directory: {}\n", target))]
                }
                None => vec![err(&format!("cd: no such directory: {}\n", target))],
            }
        }

        fn cmd_ls(&self, arg: &str) -> Vec<OutputChunk> {
            let dir = if arg.is_empty() {
                self.state.borrow().cwd.clone()
            } else {
                self.resolve(arg)
            };
            let state = self.state.borrow();
            match state.fs.get(&dir) {
                None => vec![err(&format!("ls: no such directory: {}\n", dir))],
                Some(Node::File(_)) => {
                    vec![out(&format!("{}\n", dir))]
                }
                Some(Node::Dir) => {
                    let prefix = if dir == "/" { "/".to_string() } else { format!("{}/", dir) };
                    let mut entries: Vec<String> = state
                        .fs
                        .keys()
                        .filter_map(|k| {
                            if k == &dir {
                                return None;
                            }
                            k.strip_prefix(&prefix).and_then(|rest| {
                                if rest.is_empty() {
                                    return None;
                                }
                                if rest.contains('/') {
                                    return None;
                                }
                                let tag = if matches!(state.fs.get(k), Some(Node::Dir)) {
                                    "/"
                                } else {
                                    ""
                                };
                                Some(format!("{}{}", rest, tag))
                            })
                        })
                        .collect();
                    if entries.is_empty() {
                        return Vec::new();
                    }
                    entries.sort();
                    vec![out(&format!("{}\n", entries.join("  ")))]
                }
            }
        }

        fn cmd_cat(&self, arg: &str) -> Vec<OutputChunk> {
            if arg.is_empty() {
                return vec![err("cat: missing operand\n")];
            }
            let path = self.resolve(arg);
            let state = self.state.borrow();
            match state.fs.get(&path) {
                Some(Node::File(contents)) => vec![out(contents)],
                Some(Node::Dir) => vec![err(&format!("cat: {}: is a directory\n", path))],
                None => vec![err(&format!("cat: {}: no such file\n", path))],
            }
        }

        fn cmd_mkdir(&self, arg: &str) -> Vec<OutputChunk> {
            if arg.is_empty() {
                return vec![err("mkdir: missing operand\n")];
            }
            let path = self.resolve(arg);
            let mut state = self.state.borrow_mut();
            if state.fs.contains_key(&path) {
                return vec![err(&format!("mkdir: {}: already exists\n", path))];
            }
            let parent = parent_of(&path);
            if !matches!(state.fs.get(&parent), Some(Node::Dir)) {
                return vec![err(&format!(
                    "mkdir: parent {} is not a directory\n",
                    parent
                ))];
            }
            state.fs.insert(path, Node::Dir);
            Vec::new()
        }

        fn cmd_touch(&self, arg: &str) -> Vec<OutputChunk> {
            if arg.is_empty() {
                return vec![err("touch: missing operand\n")];
            }
            let path = self.resolve(arg);
            let mut state = self.state.borrow_mut();
            if state.fs.contains_key(&path) {
                return Vec::new();
            }
            let parent = parent_of(&path);
            if !matches!(state.fs.get(&parent), Some(Node::Dir)) {
                return vec![err(&format!(
                    "touch: parent {} is not a directory\n",
                    parent
                ))];
            }
            state.fs.insert(path, Node::File(String::new()));
            Vec::new()
        }

        fn cmd_rm(&self, arg: &str) -> Vec<OutputChunk> {
            if arg.is_empty() {
                return vec![err("rm: missing operand\n")];
            }
            let path = self.resolve(arg);
            if path == "/" {
                return vec![err("rm: refusing to remove /\n")];
            }
            let mut state = self.state.borrow_mut();
            match state.fs.get(&path) {
                None => vec![err(&format!("rm: {}: no such file\n", path))],
                Some(Node::Dir) => {
                    let prefix = format!("{}/", path);
                    if state.fs.keys().any(|k| k.starts_with(&prefix)) {
                        return vec![err(&format!("rm: {}: directory not empty\n", path))];
                    }
                    state.fs.remove(&path);
                    Vec::new()
                }
                Some(Node::File(_)) => {
                    state.fs.remove(&path);
                    Vec::new()
                }
            }
        }

        fn cmd_history(&self) -> Vec<OutputChunk> {
            let state = self.state.borrow();
            let mut buf = String::new();
            for (i, line) in state.history.iter().enumerate() {
                buf.push_str(&format!("{:4}  {}\n", i + 1, line));
            }
            if buf.is_empty() {
                Vec::new()
            } else {
                vec![out(&buf)]
            }
        }
    }

    fn cmd_help() -> Vec<OutputChunk> {
        vec![out(
            "commands:\n\
             \n\
               help                 show this help\n\
               echo <text>          print text\n\
               date                 current time (stub)\n\
               pwd                  print working directory\n\
               cd <path>            change directory\n\
               ls [path]            list directory contents\n\
               cat <path>           print file\n\
               mkdir <path>         create directory\n\
               touch <path>         create empty file\n\
               rm <path>            remove file / empty directory\n\
               history              show command history\n\
               clear                clear the screen\n\
             \n",
        )]
    }

    fn cmd_date() -> Vec<OutputChunk> {
        // No wasi:clocks import — the component is a pure computation
        // over its own state. Print a placeholder that makes the
        // no-host-clock story explicit.
        vec![out(
            "(component has no clock capability — grant wasi:clocks to enable)\n",
        )]
    }

    fn out(s: &str) -> OutputChunk {
        OutputChunk {
            stream: OutputStream::Stdout,
            data: s.to_string(),
        }
    }
    fn err(s: &str) -> OutputChunk {
        OutputChunk {
            stream: OutputStream::Stderr,
            data: s.to_string(),
        }
    }

    fn normalize_path(p: &str) -> String {
        let mut parts: Vec<&str> = Vec::new();
        for seg in p.split('/') {
            match seg {
                "" | "." => continue,
                ".." => {
                    parts.pop();
                }
                other => parts.push(other),
            }
        }
        if parts.is_empty() {
            "/".to_string()
        } else {
            format!("/{}", parts.join("/"))
        }
    }

    fn parent_of(path: &str) -> String {
        if path == "/" {
            return "/".to_string();
        }
        match path.rsplit_once('/') {
            Some(("", _)) => "/".to_string(),
            Some((parent, _)) => parent.to_string(),
            None => "/".to_string(),
        }
    }

    fn is_valid_dir_path(p: &str, fs: &BTreeMap<String, Node>) -> bool {
        let norm = normalize_path(p);
        matches!(fs.get(&norm), Some(Node::Dir))
    }

    export!(Terminal);
}
