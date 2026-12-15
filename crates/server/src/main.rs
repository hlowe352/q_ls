//! The `q-ls` binary: serves LSP over stdio, or checks files.

use std::io::Write as _;

use q_ls::QLanguageServer;
use tower_lsp_server::{LspService, Server};

const USAGE: &str = "\
q-ls                  serve LSP over stdio (editors start it this way)
q-ls check [path]     print the diagnostics of the .q files under path (default .)
q-ls --version        print the version and commit";

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match args.as_slice() {
        ["-h" | "--help", ..] => println!("{USAGE}"),
        ["-V" | "--version", ..] => println!("q-ls {}", q_ls::VERSION),
        ["check"] => check("."),
        ["check", path] => check(path),
        ["check", ..] => {
            eprintln!("{USAGE}");
            std::process::exit(2);
        }
        // Clients may pass their own flags (`--stdio`).
        _ => {
            let (service, socket) = LspService::new(QLanguageServer::new);
            Server::new(tokio::io::stdin(), tokio::io::stdout(), socket)
                .serve(service)
                .await;
        }
    }
}

/// Print `path`'s diagnostics; exit 1 if there are any, 2 on an error.
fn check(path: &str) {
    match q_ls::check(path.as_ref()) {
        Ok(lines) => {
            // A reader that stops early (`| head`) is no error.
            let mut out = std::io::stdout().lock();
            let _ = lines.iter().try_for_each(|l| writeln!(out, "{l}"));
            std::process::exit(i32::from(!lines.is_empty()));
        }
        Err(e) => {
            eprintln!("q-ls check: {path}: {e}");
            std::process::exit(2);
        }
    }
}
