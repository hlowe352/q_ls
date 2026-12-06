//! What the parser examples share: their input, and how they show errors.

use q_parser::Parse;

/// The sources to read: each file named on the command line as
/// (`Some(path)`, text), or else stdin's text as (`None`, text). Exits
/// with why one couldn't be read.
pub fn sources() -> Vec<(Option<String>, String)> {
    let paths: Vec<String> = std::env::args().skip(1).collect();
    if paths.is_empty() {
        let text = or_exit(std::io::read_to_string(std::io::stdin()), "stdin");
        return vec![(None, text)];
    }
    paths
        .into_iter()
        .map(|path| {
            let text = or_exit(std::fs::read_to_string(&path), &format!("{path:?}"));
            (Some(path), text)
        })
        .collect()
}

/// The text `read` gave, or exit with why `what` couldn't be read.
fn or_exit(read: std::io::Result<String>, what: &str) -> String {
    read.unwrap_or_else(|e| {
        eprintln!("error reading {what}: {e}");
        std::process::exit(1);
    })
}

/// Each of `parse`'s errors in `source`, with where it starts
/// (`line:column`, from 1) and the text it covers, as a Rust string to
/// paste into an error table: `ERROR 2:1 "from": expected RParen`.
pub fn errors<'a>(source: &'a str, parse: &'a Parse) -> impl Iterator<Item = String> + 'a {
    parse.errors.iter().map(|err| {
        let before = &source[..err.offset];
        let line = before.matches('\n').count() + 1;
        let column = before.rsplit('\n').next().map_or(0, |l| l.chars().count()) + 1;
        let span = &source[err.offset..err.offset + err.len];
        format!("ERROR {line}:{column} {span:?}: {}", err.message)
    })
}
