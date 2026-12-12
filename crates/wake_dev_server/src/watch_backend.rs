//! Keep the watcher, its lease and its registration set in the same generation.
//! A lost backend invalidates every mount's observations until a full rescan.

use std::sync::{Arc, atomic::AtomicU64, mpsc};
use std::time::{Duration, Instant};
use tokio::sync::broadcast;

use super::{
    EventHandler, MountedAppState, StopSignal, WatchBackendLease, WatchBackendNotification,
    WatchInterest, WatchRegistrationState, create_dev_watcher, reconcile_watch_interests,
    reconcile_watch_targets, report_watch_failure,
};

const INITIAL_DELAY: Duration = Duration::from_millis(100);
const MAX_DELAY: Duration = Duration::from_secs(2);

pub(super) struct WatchBackend<'a> {
    watcher: Option<notify::RecommendedWatcher>,
    pub(super) lease: WatchBackendLease,
    next_generation: u64,
    registered: WatchRegistrationState,
    notifications: mpsc::Sender<WatchBackendNotification>,
    retry_at: Option<Instant>,
    retry_delay: Duration,
    coverage_lost: bool,
    last_error: Option<String>,
    tx: &'a broadcast::Sender<String>,
    event_handler: Option<&'a EventHandler>,
}

impl<'a> WatchBackend<'a> {
    pub(super) fn start(
        notifications: mpsc::Sender<WatchBackendNotification>,
        stop: &Arc<StopSignal>,
        tx: &'a broadcast::Sender<String>,
        event_handler: Option<&'a EventHandler>,
        interests: impl FnOnce() -> Vec<WatchInterest>,
    ) -> Result<Self, String> {
        let lease = WatchBackendLease::new(1, Arc::new(AtomicU64::new(0)), Arc::clone(stop));
        let mut watcher = create_dev_watcher(notifications.clone(), lease.clone())?;
        let mut registered = WatchRegistrationState::default();
        reconcile_watch_targets(&mut watcher, &mut registered, &interests())?;
        Ok(Self {
            watcher: Some(watcher),
            lease,
            next_generation: 2,
            registered,
            notifications,
            retry_at: None,
            retry_delay: INITIAL_DELAY,
            coverage_lost: false,
            last_error: None,
            tx,
            event_handler,
        })
    }

    fn report(&mut self, message: String) {
        if self.last_error.as_deref() != Some(message.as_str()) {
            report_watch_failure(message.clone(), self.tx, self.event_handler);
            self.last_error = Some(message);
        }
    }

    fn schedule_retry(&mut self) {
        self.retry_at = Some(Instant::now() + self.retry_delay);
        self.retry_delay = self.retry_delay.saturating_mul(2).min(MAX_DELAY);
    }

    fn discard_watcher(&mut self) {
        self.watcher.take();
        self.registered.clear_after_backend_loss();
        self.coverage_lost = true;
    }

    /// Call after revoking the lease and finishing any in-flight candidate.
    pub(super) fn retry_coverage(&mut self, message: String) {
        self.discard_watcher();
        self.report(message);
        self.schedule_retry();
    }

    pub(super) fn recover(&mut self, mounts: &[Arc<MountedAppState>]) {
        self.lease.revoke();
        for mount in mounts {
            mount.loading.recover_backend_loss();
        }
        self.discard_watcher();
        self.retry_delay = INITIAL_DELAY;
        self.retry_at = Some(Instant::now() + self.retry_delay);
    }

    pub(super) fn backend_lost(&mut self, mounts: &[Arc<MountedAppState>]) {
        if let Some(message) = self.lease.take_error() {
            self.report(message);
        }
        self.recover(mounts);
    }

    pub(super) fn notification_error(&mut self, message: String, mounts: &[Arc<MountedAppState>]) {
        let _ = self.lease.take_error();
        self.report(message);
        self.recover(mounts);
    }

    pub(super) fn has_coverage(&self, interests: &[WatchInterest]) -> bool {
        self.registered.is_coverage_complete(interests)
    }

    pub(super) fn is_active(&self) -> bool {
        self.watcher.is_some() && !self.coverage_lost
    }

    pub(super) fn recover_if_revoked(&mut self, mounts: &[Arc<MountedAppState>]) -> bool {
        if self.watcher.is_some() && self.lease.is_revoked() {
            self.backend_lost(mounts);
            return true;
        }
        false
    }

    fn recreate(&mut self) -> Result<(), String> {
        let next = WatchBackendLease::new(
            self.next_generation,
            Arc::clone(&self.lease.failed_generation),
            Arc::clone(&self.lease.stop),
        );
        self.next_generation = self.next_generation.saturating_add(1);
        self.watcher = Some(create_dev_watcher(
            self.notifications.clone(),
            next.clone(),
        )?);
        self.lease = next;
        self.registered.clear_after_backend_loss();
        Ok(())
    }

    /// Avoid collecting watch targets on idle ticks. A replacement watcher cannot
    /// process queued loads until a rescan has closed the gap in coverage.
    pub(super) fn retry_if_due(
        &mut self,
        interests: impl FnOnce() -> Vec<WatchInterest>,
        recovery_rescan: &mut bool,
    ) -> Result<(), ()> {
        if self.retry_at.is_none_or(|retry| Instant::now() < retry) {
            return Ok(());
        }
        if self.watcher.is_none()
            && let Err(message) = self.recreate()
        {
            self.report(message);
            self.schedule_retry();
            return Err(());
        }
        let interests = interests();
        if let Err(message) = self
            .reconcile(&interests)
            .and_then(|errors| self.report_cleanup(errors))
        {
            self.lease.revoke();
            self.retry_coverage(message);
            return Err(());
        }
        if self.has_coverage(&interests) && self.coverage_lost {
            *recovery_rescan = true;
            self.coverage_lost = false;
        }
        if self.registered.is_converged(&interests) {
            self.retry_at = None;
            self.retry_delay = INITIAL_DELAY;
            self.last_error = None;
        } else {
            self.schedule_retry();
        }
        Ok(())
    }

    fn reconcile(&mut self, interests: &[WatchInterest]) -> Result<Vec<String>, String> {
        let watcher = self.watcher.as_mut().expect("active watcher");
        reconcile_watch_interests(watcher, &mut self.registered, interests)
            .map(|outcome| outcome.cleanup_errors)
            .map_err(|error| error.to_string())
    }

    fn report_cleanup(&mut self, errors: Vec<String>) -> Result<(), String> {
        if errors.is_empty() {
            return Ok(());
        }
        let message = errors.join("; ");
        for error in errors {
            self.report(error);
        }
        Err(message)
    }

    pub(super) fn reconcile_runtime(&mut self, interests: &[WatchInterest]) -> Result<(), String> {
        let errors = self.reconcile(interests)?;
        // Cleanup failure advances backoff independently of the caller's coverage retry.
        self.report_cleanup(errors)
            .inspect_err(|_| self.schedule_retry())
    }

    pub(super) fn reconcile_routing(&mut self, interests: &[WatchInterest]) -> Result<(), String> {
        let watcher = self.watcher.as_mut().expect("active watcher");
        reconcile_watch_targets(watcher, &mut self.registered, interests)
    }
}
