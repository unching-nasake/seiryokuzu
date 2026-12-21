mod auto_paint_combat;

#[tokio::test]
async fn action_generation_rejects_overlapping_or_intervening_operations() {
    let mutex = super::ActionMutex::default();
    let before = mutex.idle_generation().unwrap();
    let guard = mutex.lock().await;
    assert!(mutex.idle_generation().is_none());
    assert!(mutex.acquired_next(before));
    drop(guard);
    let _next = mutex.lock().await;
    assert!(!mutex.acquired_next(before));
}

#[tokio::test(start_paused = true)]
#[should_panic(expected = "action_mutex の取得を検出")]
async fn assert_no_lock_detects_a_waiter() {
    let mutex = super::ActionMutex::default();
    let _guard = tokio::time::timeout(
        std::time::Duration::from_secs(1),
        mutex.assert_no_lock(mutex.lock()),
    )
    .await
    .expect("ロック待ちを検出できなかった");
}

mod auto_paint_core;
mod auto_paint_modes;
mod economy_e2e;
mod helpers;
mod schedule;
mod session;
mod tick_exec;
mod timelapse;
