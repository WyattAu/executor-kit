//! Executor throughput smoke benches. Optimization milestones (zero-alloc
//! intrusive tasks, batched polling) are gated on these numbers — see
//! PLAN.md and benches in exec-driver for IO-path benches.

#![allow(missing_docs)] // criterion macros generate undocumented test fns

use criterion::{criterion_group, criterion_main, Criterion};
use exec_core::{yield_now, Executor};

const TASKS: usize = 1024;
const YIELDS: usize = 16;

fn bench_spawn_yield(c: &mut Criterion) {
    c.bench_function("spawn_1024_yield_16", |b| {
        b.iter(|| {
            let mut ex = Executor::new();
            for _ in 0..TASKS {
                ex.spawn(async {
                    for _ in 0..YIELDS {
                        yield_now().await;
                    }
                });
            }
            ex.block_on(async {
                for _ in 0..TASKS {
                    yield_now().await;
                }
            });
        });
    });
}

criterion_group!(benches, bench_spawn_yield);
criterion_main!(benches);
