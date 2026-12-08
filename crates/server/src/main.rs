use q_ls::QLanguageServer;
use tower_lsp_server::{LspService, Server};

#[tokio::main]
async fn main() {
    if std::env::args().nth(1).as_deref() == Some("--version") {
        println!("q-ls {}", q_ls::VERSION);
        return;
    }
    let stdin = tokio::io::stdin();
    let stdout = tokio::io::stdout();

    let (service, socket) = LspService::new(QLanguageServer::new);
    Server::new(stdin, stdout, socket).serve(service).await;
}
