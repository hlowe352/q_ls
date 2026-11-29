//! The editor features over the real q fixtures: every request at every
//! token of a document (`q_ls::exercise`, on 4 KiB prefixes as the fuzzer
//! uses), and diagnostics for every document of one workspace.

use criterion::{Criterion, criterion_group, criterion_main};

fn features(c: &mut Criterion) {
    let sources = q_test_support::real_q();
    let prefixes: Vec<&str> = sources
        .iter()
        .map(|s| &s[..s.floor_char_boundary(4096)])
        .collect();
    c.bench_function("exercise/real_q 4 KiB", |b| {
        b.iter(|| {
            for s in &prefixes {
                q_ls::exercise(s, &[]);
            }
        });
    });
    c.bench_function("diagnostics/real_q workspace", |b| {
        b.iter(|| q_ls::diagnose_workspace(&sources));
    });
}

criterion_group!(benches, features);
criterion_main!(benches);
