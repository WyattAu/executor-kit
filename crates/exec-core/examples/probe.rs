//! Timing probe for the spawn/yield path (dev aid, not shipped logic).
use std::time::Instant;

use exec_core::{yield_now, Executor};

fn main() {
    for tasks in [1usize, 16, 128, 1024] {
        let start = Instant::now();
        let mut ex = Executor::new();
        for _ in 0..tasks {
            ex.spawn(async {
                for _ in 0..16 {
                    yield_now().await;
                }
            });
        }
        ex.block_on(async {
            for _ in 0..16 {
                yield_now().await;
            }
        });
        println!("{tasks:>5} tasks: {:?}", start.elapsed());
    }
}
