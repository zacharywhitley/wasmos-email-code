//! `wasmmachine-inspect-web` — Agent Environment Inspector Slice 3.
//!
//! Two subcommands:
//!
//!   render   — write the inlined HTML to disk; open it in any
//!              browser offline.
//!   serve    — bind a loopback-only HTTP/1.1 socket and serve the
//!              same page. Honest-limits: NOT a general-purpose web
//!              server; it binds `127.0.0.1` by default, speaks the
//!              bare minimum of HTTP/1.1 needed to deliver one HTML
//!              document, and refuses to serve anything else.
//!
//! The point of this slice is to prove the model drives the UI.
//! Serving is a convenience; the primary use-mode is `render`
//! because an operator should be able to snapshot a running
//! machine, email the JSON somewhere, and inspect it offline with
//! no running wasmos at the destination.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use wasmmachine_inspect_web::{render_404, render_html};
use wasmos_authority_model::AuthoritySnapshot;

const HELP: &str = "\
wasmmachine-inspect-web — browser view of an AuthoritySnapshot

USAGE:
    wasmmachine-inspect-web render --from FILE [--out FILE]
    wasmmachine-inspect-web serve  --from FILE [--port PORT] [--bind ADDR]

OPTIONS:
    --from FILE    read AuthoritySnapshot JSON (default: stdin for render)
    --out FILE     write generated HTML here (default: stdout)
    --port PORT    bind to this port when serving (default: 8787)
    --bind ADDR    IPv4 to bind — defaults to 127.0.0.1. Non-loopback
                   addresses are refused unless --allow-non-loopback.
    --allow-non-loopback
                   let --bind name a non-loopback address. The server
                   has no auth; use with great care.
    -h, --help     show this help
    -V, --version  show version

Routes (serve):
    GET /          returns the inlined HTML
    everything     404
";

#[derive(Debug)]
enum Cmd {
    Render {
        from: Option<PathBuf>,
        out: Option<PathBuf>,
    },
    Serve {
        from: PathBuf,
        port: u16,
        bind: IpAddr,
        allow_non_loopback: bool,
    },
}

fn main() -> ExitCode {
    let cmd = match parse_args() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("wasmmachine-inspect-web: {e}");
            eprintln!();
            eprintln!("{HELP}");
            return ExitCode::from(2);
        }
    };

    let r = match cmd {
        Cmd::Render { from, out } => run_render(from, out),
        Cmd::Serve {
            from,
            port,
            bind,
            allow_non_loopback,
        } => run_serve(from, bind, port, allow_non_loopback),
    };
    match r {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("wasmmachine-inspect-web: {e}");
            ExitCode::from(1)
        }
    }
}

fn parse_args() -> Result<Cmd, String> {
    let mut it = std::env::args().skip(1);
    let sub = it.next().ok_or_else(|| "missing subcommand".to_string())?;
    if matches!(sub.as_str(), "-h" | "--help") {
        print!("{HELP}");
        std::process::exit(0);
    }
    if matches!(sub.as_str(), "-V" | "--version") {
        println!("wasmmachine-inspect-web {}", env!("CARGO_PKG_VERSION"));
        std::process::exit(0);
    }

    let mut from: Option<PathBuf> = None;
    let mut out: Option<PathBuf> = None;
    let mut port: u16 = 8787;
    let mut bind: IpAddr = IpAddr::V4(Ipv4Addr::LOCALHOST);
    let mut allow_non_loopback = false;

    while let Some(a) = it.next() {
        match a.as_str() {
            "-h" | "--help" => {
                print!("{HELP}");
                std::process::exit(0);
            }
            "--from" => from = Some(PathBuf::from(it.next().ok_or("--from needs an argument")?)),
            "--out" => out = Some(PathBuf::from(it.next().ok_or("--out needs an argument")?)),
            "--port" => {
                let s = it.next().ok_or("--port needs an argument")?;
                port = s.parse().map_err(|e| format!("--port: {e}"))?;
            }
            "--bind" => {
                let s = it.next().ok_or("--bind needs an argument")?;
                bind = s.parse().map_err(|e| format!("--bind: {e}"))?;
            }
            "--allow-non-loopback" => allow_non_loopback = true,
            other => return Err(format!("unknown argument: {other}")),
        }
    }

    match sub.as_str() {
        "render" => Ok(Cmd::Render { from, out }),
        "serve" => {
            let from = from.ok_or("serve: --from FILE is required")?;
            Ok(Cmd::Serve {
                from,
                port,
                bind,
                allow_non_loopback,
            })
        }
        other => Err(format!("unknown subcommand: {other}")),
    }
}

fn read_snapshot(from: Option<PathBuf>) -> Result<AuthoritySnapshot, String> {
    let bytes = match from {
        Some(p) => std::fs::read(&p).map_err(|e| format!("read {}: {e}", p.display()))?,
        None => {
            let mut buf = Vec::new();
            std::io::stdin()
                .read_to_end(&mut buf)
                .map_err(|e| format!("stdin: {e}"))?;
            buf
        }
    };
    serde_json::from_slice(&bytes).map_err(|e| format!("parse AuthoritySnapshot JSON: {e}"))
}

fn run_render(from: Option<PathBuf>, out: Option<PathBuf>) -> Result<(), String> {
    let snap = read_snapshot(from)?;
    let html = render_html(&snap);
    match out {
        Some(p) => std::fs::write(&p, html).map_err(|e| format!("write {}: {e}", p.display())),
        None => {
            let mut stdout = std::io::stdout().lock();
            stdout
                .write_all(html.as_bytes())
                .map_err(|e| format!("stdout: {e}"))
        }
    }
}

fn run_serve(
    from: PathBuf,
    bind: IpAddr,
    port: u16,
    allow_non_loopback: bool,
) -> Result<(), String> {
    if !bind.is_loopback() && !allow_non_loopback {
        return Err(format!(
            "refusing to bind non-loopback address {bind}. \
             Pass --allow-non-loopback if that is really what you want."
        ));
    }

    let snap = read_snapshot(Some(from))?;
    let html = render_html(&snap);
    let addr = SocketAddr::new(bind, port);
    let listener = TcpListener::bind(addr).map_err(|e| format!("bind {addr}: {e}"))?;
    let actual = listener
        .local_addr()
        .map_err(|e| format!("local_addr: {e}"))?;
    eprintln!("wasmmachine-inspect-web: serving on http://{actual}/");

    for stream in listener.incoming() {
        match stream {
            Ok(s) => {
                let html = html.clone();
                if let Err(e) = handle_conn(s, &html) {
                    eprintln!("wasmmachine-inspect-web: conn: {e}");
                }
            }
            Err(e) => eprintln!("wasmmachine-inspect-web: accept: {e}"),
        }
    }
    Ok(())
}

fn handle_conn(mut stream: TcpStream, html: &str) -> std::io::Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    stream.set_write_timeout(Some(Duration::from_secs(10)))?;

    let mut reader = BufReader::new(&stream);
    let mut request_line = String::new();
    reader.read_line(&mut request_line)?;

    // Drain headers so the client doesn't observe a half-closed read.
    let mut consumed = request_line.len();
    const MAX_HEADER_BYTES: usize = 16 * 1024;
    loop {
        let mut line = String::new();
        let n = reader.read_line(&mut line)?;
        if n == 0 {
            break;
        }
        consumed += n;
        if line == "\r\n" || line == "\n" {
            break;
        }
        if consumed > MAX_HEADER_BYTES {
            return write_response(&mut stream, 400, "text/plain", "request too large");
        }
    }

    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let path = parts.next().unwrap_or("");

    if method != "GET" && method != "HEAD" {
        return write_response(&mut stream, 405, "text/plain", "method not allowed");
    }

    // Match the first path segment only — ignore query strings and
    // fragments, both of which can appear from a browser.
    let path_only = path.split(['?', '#']).next().unwrap_or("");
    match path_only {
        "/" | "" | "/index.html" => {
            write_response(&mut stream, 200, "text/html; charset=utf-8", html)
        }
        _ => write_response(&mut stream, 404, "text/html; charset=utf-8", &render_404()),
    }
}

fn write_response(
    stream: &mut TcpStream,
    status: u16,
    content_type: &str,
    body: &str,
) -> std::io::Result<()> {
    let reason = match status {
        200 => "OK",
        400 => "Bad Request",
        404 => "Not Found",
        405 => "Method Not Allowed",
        _ => "OK",
    };
    let bytes = body.as_bytes();
    write!(
        stream,
        "HTTP/1.1 {status} {reason}\r\n\
         Content-Type: {content_type}\r\n\
         Content-Length: {}\r\n\
         Cache-Control: no-store\r\n\
         X-Content-Type-Options: nosniff\r\n\
         Connection: close\r\n\
         \r\n",
        bytes.len()
    )?;
    stream.write_all(bytes)?;
    stream.flush()
}
