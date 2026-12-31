#![cfg(all(feature = "stage-profile", not(target_arch = "wasm32"), not(loom)))]

use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use wake_common::progress;
use wake_dataflow_engine::Executor;

#[test]
#[cfg_attr(miri, ignore = "crossbeam deque")]
fn records_each_job_once_under_its_submission_stage() {
    static SCAN: AtomicUsize = AtomicUsize::new(0);
    static LINK: AtomicUsize = AtomicUsize::new(0);
    progress::profile::install_jobs(|stage, _, _| match stage {
        Some("scan") => {
            SCAN.fetch_add(1, Relaxed);
        }
        Some("link") => {
            LINK.fetch_add(1, Relaxed);
        }
        _ => {}
    });
    let pool = Executor::new(1);
    {
        let _scan = progress::phase("scan", String::new);
        pool.dispatch(|| {});
        pool.dispatch(|| panic!("caught by executor"));
    }
    {
        let _link = progress::phase("link", String::new);
        assert_eq!(pool.parallel(vec![|| 7]), vec![7]);
    }
    drop(pool);
    assert_eq!(SCAN.load(Relaxed), 2);
    assert_eq!(LINK.load(Relaxed), 1);
}
