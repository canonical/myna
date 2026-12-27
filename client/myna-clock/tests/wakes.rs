//! What the clock thread costs a client that sets timeouts all day.

use std::time::Duration;

fn clock_thread_switches() -> u64 {
    let mut total = 0;
    let Ok(tasks) = std::fs::read_dir("/proc/self/task") else {
        return 0;
    };
    for task in tasks.flatten() {
        let path = task.path();
        let Ok(comm) = std::fs::read_to_string(path.join("comm")) else {
            continue;
        };
        if comm.trim() != "myna-clock" {
            continue;
        }
        let Ok(status) = std::fs::read_to_string(path.join("status")) else {
            continue;
        };
        total += status
            .lines()
            .filter_map(|l| l.strip_prefix("voluntary_ctxt_switches:"))
            .filter_map(|n| n.trim().parse::<u64>().ok())
            .sum::<u64>();
    }
    total
}

#[tokio::test]
async fn a_timeout_set_and_met_for_every_message_does_not_wake_the_clock_thread() {
    // The thread exists once the first backstop is set.
    myna_clock::timeout(Duration::from_secs(60), tokio::task::yield_now())
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    let before = clock_thread_switches();
    for _ in 0..500 {
        myna_clock::timeout(Duration::from_secs(60), tokio::task::yield_now())
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    let woken = clock_thread_switches() - before;
    assert!(woken <= 3, "{woken} wakeups for 500 timeouts");
}
