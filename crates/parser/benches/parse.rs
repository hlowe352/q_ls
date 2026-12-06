//! Parsing the real q fixtures, and one long line: lexing, the grammar and
//! the tree checks.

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

    // One long line, as generated q can hold: the cost per token must not
    // grow with the line. A list, as its entries don't nest.
    let line = format!("x:({})", vec!["1"; 40_000].join(";"));
    let mut group = c.benchmark_group("parse");
    group.throughput(Throughput::Bytes(line.len() as u64));
    group.bench_function("long_line", |b| {
        b.iter(|| black_box(q_parser::parse(&line)));
    });
    group.finish();
}

criterion_group!(benches, parse);
criterion_main!(benches);
