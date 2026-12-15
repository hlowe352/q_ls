//! Fuzz the server: opening a document, editing it and running every editor
//! feature at every token must never panic, and positions must round-trip.
//!
//! The input is the text, then any number of edits, each introduced by a
//! 0xFF byte (never part of UTF-8, so plain q files are inputs with no
//! edits): four bytes give the range's start line, start character, end
//! line and end character, and the rest is the replacement text.

#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let mut chunks = data.split(|&b| b == 0xFF);
    let Some(Ok(text)) = chunks.next().map(std::str::from_utf8) else {
        return;
    };
    let mut edits = Vec::new();
    for chunk in chunks {
        let Some((range, new)) = chunk.split_first_chunk::<4>() else {
            return;
        };
        let Ok(new) = std::str::from_utf8(new) else {
            return;
        };
        edits.push((range.map(u32::from), new));
    }
    q_ls::exercise(text, &edits);
});
