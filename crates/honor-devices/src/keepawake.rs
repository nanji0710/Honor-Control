//! Keep-awake service.
//!
//! Uses `SetThreadExecutionState` with `ES_CONTINUOUS` plus system/display
//! required flags. Continuous execution state is bound to the calling thread,
//! so the service mirrors the C# design by letting the host marshal the
//! `SetThreadExecutionState` call to its long-lived UI thread through
//! `KeepAwakeCallbacks::run_on_ui_thread`.
//!
//! Pure state transitions live in [`KeepAwakeCore`] and the scheduling helper
//! functions so they can be tested without a Windows message loop.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

pub use honor_core::settings::KeepAwakeDuration;

pub const ES_CONTINUOUS: u32 = 0x8000_0000;
pub const ES_SYSTEM_REQUIRED: u32 = 0x0000_0001;
pub const ES_DISPLAY_REQUIRED: u32 = 0x0000_0002;

pub fn duration_minutes(duration: KeepAwakeDuration) -> Option<u32> {
    match duration {
        KeepAwakeDuration::Indefinite => None,
        KeepAwakeDuration::Minutes30 => Some(30),
        KeepAwakeDuration::Minutes60 => Some(60),
        KeepAwakeDuration::Minutes120 => Some(120),
    }
}

pub fn duration_ms(duration: KeepAwakeDuration) -> Option<i64> {
    duration_minutes(duration).map(|minutes| i64::from(minutes) * 60_000)
}

/// Flags passed to `SetThreadExecutionState` for an active or released hold.
pub fn execution_state_flags(active: bool) -> u32 {
    if active {
        ES_CONTINUOUS | ES_SYSTEM_REQUIRED | ES_DISPLAY_REQUIRED
    } else {
        ES_CONTINUOUS
    }
}

pub fn is_expired_at(now_tick_ms: i64, expires_at_ms: i64) -> bool {
    now_tick_ms >= expires_at_ms
}

pub fn remaining_at(
    active: bool,
    expires_at_ms: Option<i64>,
    now_tick_ms: i64,
) -> Option<Duration> {
    if !active {
        return None;
    }
    let end = expires_at_ms?;
    let left_ms = end - now_tick_ms;
    if left_ms > 0 {
        Some(Duration::from_millis(left_ms as u64))
    } else {
        Some(Duration::ZERO)
    }
}

pub fn should_emit_expiry_effects(
    captured_generation: u64,
    current_generation: u64,
    is_active: bool,
) -> bool {
    captured_generation == current_generation && !is_active
}

pub fn should_stop_on_unplug(stop_on_unplug: bool, active: bool, on_battery: bool) -> bool {
    stop_on_unplug && active && on_battery
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeepAwakeTimerAction {
    /// No active timed hold: the timer should sleep without a deadline.
    Idle,
    /// Hold is active and not yet due; wait at most this long and re-check.
    Wait(Duration),
    /// Hold is due to expire now.
    Expire,
}

/// Pure scheduling decision for one timer wake-up / check.
pub fn timer_action(
    active: bool,
    expires_at_ms: Option<i64>,
    now_tick_ms: i64,
) -> KeepAwakeTimerAction {
    let Some(expiry) = expires_at_ms else {
        return KeepAwakeTimerAction::Idle;
    };
    if !active {
        return KeepAwakeTimerAction::Idle;
    }
    if is_expired_at(now_tick_ms, expiry) {
        KeepAwakeTimerAction::Expire
    } else {
        KeepAwakeTimerAction::Wait(Duration::from_millis(
            (expiry - now_tick_ms) as u64,
        ))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeepAwakeTimerOutcome {
    Idle,
    Rearm { wait_ms: i64 },
    Expired { generation: u64 },
}

/// Pure state machine behind the keep-awake service.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeepAwakeCore {
    active: bool,
    duration: KeepAwakeDuration,
    expires_at_ms: Option<i64>,
    generation: u64,
    disposed: bool,
}

impl Default for KeepAwakeCore {
    fn default() -> Self {
        Self::new()
    }
}

impl KeepAwakeCore {
    pub fn new() -> Self {
        Self {
            active: false,
            duration: KeepAwakeDuration::Indefinite,
            expires_at_ms: None,
            generation: 0,
            disposed: false,
        }
    }

    pub fn is_active(&self) -> bool {
        self.active
    }

    pub fn active_duration(&self) -> KeepAwakeDuration {
        self.duration
    }

    pub fn expires_at_ms(&self) -> Option<i64> {
        self.expires_at_ms
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn is_disposed(&self) -> bool {
        self.disposed
    }

    /// Starts (or restarts) a hold. Returns the new generation, or `None` when
    /// the core is disposed.
    pub fn start(&mut self, duration: KeepAwakeDuration, now_ms: i64) -> Option<u64> {
        if self.disposed {
            return None;
        }
        self.active = true;
        self.generation = self.generation.wrapping_add(1);
        self.duration = duration;
        self.expires_at_ms = duration_ms(duration).map(|ms| now_ms + ms);
        Some(self.generation)
    }

    /// Stops an active hold. A redundant stop does not advance the generation
    /// so it cannot cancel an already-queued `ES_CONTINUOUS` clear.
    pub fn stop(&mut self) -> Option<u64> {
        if self.disposed || !self.active {
            return None;
        }
        self.active = false;
        self.generation = self.generation.wrapping_add(1);
        self.expires_at_ms = None;
        Some(self.generation)
    }

    /// Handles one timer wake-up. An early wake returns `Rearm` so the caller
    /// can never leave a one-shot timer stuck with the hold still active.
    pub fn on_timer(&mut self, now_ms: i64) -> KeepAwakeTimerOutcome {
        if self.disposed || !self.active {
            return KeepAwakeTimerOutcome::Idle;
        }
        let Some(expiry) = self.expires_at_ms else {
            return KeepAwakeTimerOutcome::Idle;
        };
        if !is_expired_at(now_ms, expiry) {
            return KeepAwakeTimerOutcome::Rearm {
                wait_ms: expiry - now_ms,
            };
        }
        self.active = false;
        self.generation = self.generation.wrapping_add(1);
        self.expires_at_ms = None;
        KeepAwakeTimerOutcome::Expired {
            generation: self.generation,
        }
    }

    pub fn should_emit_expiry(&self, captured_generation: u64) -> bool {
        should_emit_expiry_effects(captured_generation, self.generation, self.active)
    }

    /// Rolls back the committed state when `SetThreadExecutionState` failed.
    /// Returns true when the rollback was applied (the UI must be refreshed).
    pub fn rollback_apply_failure(&mut self, generation: u64, applied_active: bool) -> bool {
        if self.disposed || generation != self.generation {
            return false;
        }
        self.active = !applied_active;
        self.expires_at_ms = None;
        true
    }

    pub fn remaining(&self, now_ms: i64) -> Option<Duration> {
        remaining_at(self.active, self.expires_at_ms, now_ms)
    }

    /// Marks the core disposed and clears an active hold. Returns the
    /// generation when a release must still be applied.
    pub fn dispose(&mut self) -> Option<u64> {
        if self.disposed {
            return None;
        }
        let was_active = self.active;
        self.disposed = true;
        self.active = false;
        self.generation = self.generation.wrapping_add(1);
        self.expires_at_ms = None;
        if was_active {
            Some(self.generation)
        } else {
            None
        }
    }
}

fn monotonic_ms() -> i64 {
    use std::sync::OnceLock;
    use std::time::Instant;
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_millis() as i64
}

/// Callback bundle for [`KeepAwakeService`].
#[derive(Clone)]
pub struct KeepAwakeCallbacks {
    /// Runs `SetThreadExecutionState` on the host's long-lived thread (the tray
    /// UI thread in the C# application).
    pub run_on_ui_thread: Arc<dyn Fn(Box<dyn FnOnce() + Send>) + Send + Sync>,
    /// Shows a notification (timer expiry / unplug stop). English fallback
    /// texts are passed; hosts may map them or ignore the callback.
    pub notify: Arc<dyn Fn(&str) + Send + Sync>,
    /// Raised after a state change or rollback.
    pub changed: Arc<dyn Fn() + Send + Sync>,
}

impl KeepAwakeCallbacks {
    pub fn new(
        run_on_ui_thread: impl Fn(Box<dyn FnOnce() + Send>) + Send + Sync + 'static,
        notify: impl Fn(&str) + Send + Sync + 'static,
        changed: impl Fn() + Send + Sync + 'static,
    ) -> Self {
        Self {
            run_on_ui_thread: Arc::new(run_on_ui_thread),
            notify: Arc::new(notify),
            changed: Arc::new(changed),
        }
    }
}

struct KeepAwakeInner {
    core: Mutex<KeepAwakeCore>,
    condvar: Condvar,
    callbacks: KeepAwakeCallbacks,
}

impl KeepAwakeInner {
    fn apply_execution_state(self: &Arc<Self>, generation: u64, allow_disposed: bool) {
        let inner = Arc::clone(self);
        let callbacks = self.callbacks.clone();
        (callbacks.run_on_ui_thread)(Box::new(move || {
            let active = {
                let Ok(core) = inner.core.lock() else {
                    return;
                };
                if (!allow_disposed && core.is_disposed()) || generation != core.generation() {
                    return;
                }
                core.is_active()
            };
            if apply_thread_execution_state(active) {
                return;
            }
            // KA-02: roll back committed state so the UI never claims an
            // unapplied hold or release succeeded.
            let rolled_back = {
                let Ok(mut core) = inner.core.lock() else {
                    return;
                };
                let rolled = core.rollback_apply_failure(generation, active);
                if rolled {
                    inner.condvar.notify_all();
                }
                rolled
            };
            if rolled_back {
                (callbacks.changed)();
            }
        }));
    }
}

/// Applies the execution state to the calling thread. Returns false on failure
/// (non-Windows always succeeds so the state machine stays testable).
fn apply_thread_execution_state(active: bool) -> bool {
    #[cfg(windows)]
    {
        let flags = execution_state_flags(active);
        let result = unsafe {
            windows::Win32::System::Power::SetThreadExecutionState(
                windows::Win32::System::Power::EXECUTION_STATE(flags),
            )
        };
        result.0 != 0
    }
    #[cfg(not(windows))]
    {
        let _ = active;
        true
    }
}

/// Keeps the display on and the machine awake on demand without changing
/// Windows power timeouts.
pub struct KeepAwakeService {
    inner: Arc<KeepAwakeInner>,
    worker: Option<std::thread::JoinHandle<()>>,
}

impl KeepAwakeService {
    pub fn new(callbacks: KeepAwakeCallbacks) -> Self {
        let inner = Arc::new(KeepAwakeInner {
            core: Mutex::new(KeepAwakeCore::new()),
            condvar: Condvar::new(),
            callbacks,
        });
        let worker_inner = Arc::clone(&inner);
        let worker = std::thread::Builder::new()
            .name("honor-keepawake-timer".to_string())
            .spawn(move || keep_awake_timer_loop(worker_inner))
            .ok();
        Self { inner, worker }
    }

    pub fn is_active(&self) -> bool {
        self.inner
            .core
            .lock()
            .map(|core| core.is_active())
            .unwrap_or(false)
    }

    pub fn active_duration(&self) -> KeepAwakeDuration {
        self.inner
            .core
            .lock()
            .map(|core| core.active_duration())
            .unwrap_or(KeepAwakeDuration::Indefinite)
    }

    pub fn remaining(&self) -> Option<Duration> {
        self.inner
            .core
            .lock()
            .ok()
            .and_then(|core| core.remaining(monotonic_ms()))
    }

    pub fn start(&self, duration: KeepAwakeDuration) {
        let generation = {
            let Ok(mut core) = self.inner.core.lock() else {
                return;
            };
            let Some(generation) = core.start(duration, monotonic_ms()) else {
                return;
            };
            generation
        };
        self.inner.condvar.notify_all();
        self.inner.apply_execution_state(generation, false);
        (self.inner.callbacks.changed)();
    }

    pub fn stop(&self, _reason: &str) -> bool {
        let generation = {
            let Ok(mut core) = self.inner.core.lock() else {
                return false;
            };
            // KA-01: redundant stop must not advance the generation.
            let Some(generation) = core.stop() else {
                return false;
            };
            generation
        };
        self.inner.condvar.notify_all();
        self.inner.apply_execution_state(generation, false);
        (self.inner.callbacks.changed)();
        true
    }

    /// Toggles between stopped and started with the given default duration.
    /// Returns true when the hold is active afterwards.
    pub fn toggle(&self, default_duration: KeepAwakeDuration) -> bool {
        if self.is_active() {
            self.stop("toggle");
            false
        } else {
            self.start(default_duration);
            true
        }
    }

    /// Stops the hold on battery power when the policy is enabled. Returns
    /// true when the hold was stopped and the notification emitted.
    pub fn on_power_status_changed(&self, stop_on_unplug: bool, on_battery: bool) -> bool {
        let active = self.is_active();
        if !should_stop_on_unplug(stop_on_unplug, active, on_battery) {
            return false;
        }
        if !self.stop("unplugged") {
            return false;
        }
        (self.inner.callbacks.notify)("Unplugged: keep awake turned off");
        true
    }

    pub fn format_status(&self) -> String {
        if !self.is_active() {
            return String::new();
        }
        match self.remaining() {
            None => "On".to_string(),
            Some(remaining) => {
                let seconds = remaining.as_secs();
                let minutes = seconds.div_ceil(60).max(1);
                format!("{minutes} min left")
            }
        }
    }
}

impl Drop for KeepAwakeService {
    fn drop(&mut self) {
        let release_generation = {
            let Ok(mut core) = self.inner.core.lock() else {
                return;
            };
            let generation = core.dispose();
            self.inner.condvar.notify_all();
            generation
        };
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
        if let Some(generation) = release_generation {
            self.inner.apply_execution_state(generation, true);
        }
    }
}

fn keep_awake_timer_loop(inner: Arc<KeepAwakeInner>) {
    loop {
        let core = match inner.core.lock() {
            Ok(core) => core,
            Err(_) => return,
        };
        if core.is_disposed() {
            return;
        }
        let now = monotonic_ms();
        match timer_action(core.is_active(), core.expires_at_ms(), now) {
            KeepAwakeTimerAction::Idle => {
                drop(inner.condvar.wait(core));
            }
            KeepAwakeTimerAction::Wait(wait) => {
                // Re-evaluate after the timeout: covers both a state change
                // and an early wake, which re-arms for the remaining time.
                drop(inner.condvar.wait_timeout(core, wait));
            }
            KeepAwakeTimerAction::Expire => {
                let mut core = core;
                if let KeepAwakeTimerOutcome::Expired { generation } = core.on_timer(now) {
                    drop(core);
                    inner.apply_execution_state(generation, false);
                    // KA-04: skip stale notification if a new Start took over.
                    let still_expired = inner
                        .core
                        .lock()
                        .map(|core| core.should_emit_expiry(generation))
                        .unwrap_or(false);
                    if still_expired {
                        (inner.callbacks.changed)();
                        (inner.callbacks.notify)("Keep awake timer ended");
                    }
                }
            }
        }
    }
}

/// Simple atomic flag used by hosts that only need to know whether a hold is
/// currently requested without owning the full service.
pub struct KeepAwakeFlag(AtomicBool);

impl KeepAwakeFlag {
    pub fn new() -> Self {
        Self(AtomicBool::new(false))
    }

    pub fn get(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }

    pub fn set(&self, value: bool) {
        self.0.store(value, Ordering::SeqCst);
    }
}

impl Default for KeepAwakeFlag {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations_and_flags() {
        assert_eq!(duration_minutes(KeepAwakeDuration::Indefinite), None);
        assert_eq!(duration_minutes(KeepAwakeDuration::Minutes30), Some(30));
        assert_eq!(duration_minutes(KeepAwakeDuration::Minutes60), Some(60));
        assert_eq!(duration_minutes(KeepAwakeDuration::Minutes120), Some(120));
        assert_eq!(duration_ms(KeepAwakeDuration::Indefinite), None);
        assert_eq!(duration_ms(KeepAwakeDuration::Minutes30), Some(1_800_000));
        assert_eq!(duration_ms(KeepAwakeDuration::Minutes120), Some(7_200_000));
        assert_eq!(execution_state_flags(true), 0x8000_0003);
        assert_eq!(execution_state_flags(false), ES_CONTINUOUS);
    }

    #[test]
    fn remaining_and_expiry_math() {
        assert!(!is_expired_at(999, 1000));
        assert!(is_expired_at(1000, 1000));
        assert!(is_expired_at(1001, 1000));

        assert_eq!(remaining_at(false, Some(5000), 1000), None);
        assert_eq!(remaining_at(true, None, 1000), None);
        assert_eq!(
            remaining_at(true, Some(5000), 1000),
            Some(Duration::from_millis(4000))
        );
        assert_eq!(remaining_at(true, Some(5000), 5000), Some(Duration::ZERO));
        assert_eq!(remaining_at(true, Some(5000), 6000), Some(Duration::ZERO));
        assert!(should_emit_expiry_effects(3, 3, false));
        assert!(!should_emit_expiry_effects(3, 4, false));
        assert!(!should_emit_expiry_effects(3, 3, true));
    }

    #[test]
    fn timer_scheduling_actions() {
        assert_eq!(
            timer_action(false, Some(1000), 0),
            KeepAwakeTimerAction::Idle
        );
        assert_eq!(timer_action(true, None, 0), KeepAwakeTimerAction::Idle);
        assert_eq!(
            timer_action(true, Some(1000), 400),
            KeepAwakeTimerAction::Wait(Duration::from_millis(600))
        );
        assert_eq!(
            timer_action(true, Some(1000), 1000),
            KeepAwakeTimerAction::Expire
        );
        assert_eq!(
            timer_action(true, Some(1000), 1500),
            KeepAwakeTimerAction::Expire
        );
    }

    #[test]
    fn unplug_policy() {
        assert!(should_stop_on_unplug(true, true, true));
        assert!(!should_stop_on_unplug(false, true, true));
        assert!(!should_stop_on_unplug(true, false, true));
        assert!(!should_stop_on_unplug(true, true, false));
    }

    #[test]
    fn core_start_stop_and_redundant_stop_generation() {
        let mut core = KeepAwakeCore::new();
        assert!(!core.is_active());
        assert_eq!(core.start(KeepAwakeDuration::Minutes30, 1_000), Some(1));
        assert!(core.is_active());
        assert_eq!(core.active_duration(), KeepAwakeDuration::Minutes30);
        assert_eq!(core.expires_at_ms(), Some(1_000 + 1_800_000));
        // Redundant stop keeps generation stable (KA-01).
        assert_eq!(core.stop(), Some(2));
        assert_eq!(core.stop(), None);
        assert_eq!(core.generation(), 2);
        assert!(!core.is_active());
        // Restart bumps generation again.
        assert_eq!(core.start(KeepAwakeDuration::Indefinite, 2_000), Some(3));
        assert_eq!(core.expires_at_ms(), None);
        assert_eq!(core.remaining(9_999), None);
    }

    #[test]
    fn core_timer_rearm_and_expiry() {
        let mut core = KeepAwakeCore::new();
        core.start(KeepAwakeDuration::Minutes60, 10_000);
        // Early timer wake re-arms rather than expiring.
        assert_eq!(
            core.on_timer(10_000 + 30_000),
            KeepAwakeTimerOutcome::Rearm { wait_ms: 3_570_000 }
        );
        assert!(core.is_active());
        // Due timer expires and bumps generation.
        let outcome = core.on_timer(10_000 + 3_600_000);
        assert_eq!(outcome, KeepAwakeTimerOutcome::Expired { generation: 2 });
        assert!(!core.is_active());
        assert_eq!(core.expires_at_ms(), None);
        assert!(core.should_emit_expiry(2));
        // A new start after expiry makes the old generation stale (KA-04).
        core.start(KeepAwakeDuration::Minutes30, 5_000_000);
        assert!(!core.should_emit_expiry(2));
        assert_eq!(
            core.on_timer(5_000_000),
            KeepAwakeTimerOutcome::Rearm { wait_ms: 1_800_000 }
        );
        // Indefinite active hold never schedules.
        let mut indefinite = KeepAwakeCore::new();
        indefinite.start(KeepAwakeDuration::Indefinite, 0);
        assert_eq!(indefinite.on_timer(1_000_000), KeepAwakeTimerOutcome::Idle);
    }

    #[test]
    fn core_apply_failure_rolls_back() {
        let mut core = KeepAwakeCore::new();
        let generation = core.start(KeepAwakeDuration::Minutes30, 0).unwrap();
        assert!(core.is_active());
        assert!(core.rollback_apply_failure(generation, true));
        assert!(!core.is_active());
        assert_eq!(core.expires_at_ms(), None);
        // Stale generation does not roll back a newer transition.
        let new_generation = core.start(KeepAwakeDuration::Minutes60, 5).unwrap();
        assert!(!core.rollback_apply_failure(generation, true));
        assert!(core.is_active());
        assert!(core.rollback_apply_failure(new_generation, true));
        assert!(!core.is_active());
    }

    #[test]
    fn core_dispose_releases_only_active_hold() {
        let mut core = KeepAwakeCore::new();
        assert_eq!(core.dispose(), None);
        assert_eq!(core.start(KeepAwakeDuration::Indefinite, 0), None);
        assert!(core.is_disposed());

        let mut active = KeepAwakeCore::new();
        active.start(KeepAwakeDuration::Indefinite, 0);
        let generation = active.dispose();
        assert!(generation.is_some());
        assert!(!active.is_active());
        assert!(active.is_disposed());
        assert_eq!(active.dispose(), None);
    }

    #[test]
    fn service_start_stop_toggle_with_default_duration() {
        use std::sync::atomic::AtomicU32;
        let changed = Arc::new(AtomicU32::new(0));
        let changed_counter = Arc::clone(&changed);
        let callbacks = KeepAwakeCallbacks::new(
            |task| task(),
            |_message| {},
            move || {
                changed_counter.fetch_add(1, Ordering::SeqCst);
            },
        );
        let service = KeepAwakeService::new(callbacks);
        assert!(!service.is_active());
        assert_eq!(service.format_status(), "");
        service.start(KeepAwakeDuration::Minutes60);
        assert!(service.is_active());
        assert_eq!(service.active_duration(), KeepAwakeDuration::Minutes60);
        assert!(service.format_status().contains("min left"));
        // Toggle stops an active hold.
        assert!(!service.toggle(KeepAwakeDuration::Minutes30));
        assert!(!service.is_active());
        // Toggle starts with the supplied default duration.
        assert!(service.toggle(KeepAwakeDuration::Minutes30));
        assert!(service.is_active());
        assert_eq!(service.active_duration(), KeepAwakeDuration::Minutes30);
        // Unplug policy with policy disabled leaves it active.
        assert!(!service.on_power_status_changed(false, true));
        assert!(service.is_active());
        assert!(service.on_power_status_changed(true, true));
        assert!(!service.is_active());
        assert!(changed.load(Ordering::SeqCst) >= 4);
    }
}
