//! Parsing the real q fixtures: lexing, the grammar and the tree checks.

use criterion::{Criterion, Throughput, criterion_group, criterion_main};
use std::hint::black_box;

fn parse(c: &mut Criterion) {
    let sources = q_test_support::real_q();
    let mut group = c.benchmark_group("parse");
    group.throughput(Throughput::Bytes(
        sources.iter().map(|s| s.len() as u64).sum(),
    ));
    group.bench_function("real_q", |b| {
        b.iter(|| {
            for s in &sources {
                black_box(q_parser::parse(s));
            }
        });
    });
    group.finish();
}

criterion_group!(benches, parse);
criterion_main!(benches);
