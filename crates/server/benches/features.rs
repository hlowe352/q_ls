//! The editor features over the real q fixtures: every request at every
//! token of a document (`q_ls::exercise`, on 4 KiB prefixes as the fuzzer
//! uses); and, in one workspace of them all, every document's diagnostics
//! and references from one document's globals.

use criterion::{Criterion, criterion_group, criterion_main};

fn features(c: &mut Criterion) {
    let sources = q_test_support::real_q();
    let prefixes: Vec<&str> = sources
        .iter()
        .map(|s| &s[..s.floor_char_boundary(4096)])
        .collect();
    let mut group = c.benchmark_group("exercise");
    group.sample_size(20); // ~160 ms per iteration
    group.bench_function("real_q 4 KiB", |b| {
        b.iter(|| {
            for s in &prefixes {
                q_ls::exercise(s, &[]);
            }
        });
    });
    group.finish();
    let diagnose = q_ls::diagnose_workspace(&sources);
    c.bench_function("diagnostics/real_q workspace", |b| b.iter(&diagnose));
    let references = q_ls::reference_workspace(&sources);
    c.bench_function("references/real_q workspace", |b| b.iter(&references));
}

criterion_group!(benches, features);
criterion_main!(benches);
