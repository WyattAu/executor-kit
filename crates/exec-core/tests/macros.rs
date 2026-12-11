//! Attribute macros: `#[exec_core::test]` and the `#[exec_core::main]`
//! transform (applied to a nested fn so the test binary keeps its own
//! entry point).
#![cfg(feature = "macros")]

use std::time::Duration;

#[exec_core::test]
async fn test_macro_runs_async_body_on_executor() {
    exec_core::sleep(Duration::from_millis(1)).await;
    let handle = exec_core::Executor::new().handle();
    handle.spawn(async {});
    assert_eq!(2 + 2, 4);
}

#[exec_core::main]
async fn wrapped_main() -> u32 {
    exec_core::sleep(Duration::from_millis(1)).await;
    7
}

#[test]
fn main_macro_produces_a_callable_fn() {
    assert_eq!(wrapped_main(), 7);
}
