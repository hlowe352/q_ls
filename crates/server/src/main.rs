use std::io::Write as _;

use q_ls::QLanguageServer;
use tower_lsp_server::{LspService, Server};

#[tokio::main]
async fn main() {
    let mut args = std::env::args().skip(1);
    match args.next().as_deref() {
        Some("--version") => println!("q-ls {}", q_ls::VERSION),
        Some("check") => {
            let path = args.next().unwrap_or_else(|| ".".into());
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
        // Clients may pass their own flags (`--stdio`).
        _ => {
            let (service, socket) = LspService::new(QLanguageServer::new);
            Server::new(tokio::io::stdin(), tokio::io::stdout(), socket)
                .serve(service)
                .await;
        }
    }
}
