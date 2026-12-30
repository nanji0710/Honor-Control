//! Keep-awake hold on a dedicated thread so `SetThreadExecutionState` stays valid
//! for the lifetime of the request.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use windows::Win32::System::Power::{
    SetThreadExecutionState, ES_CONTINUOUS, ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED, EXECUTION_STATE,
};

enum Command {
    Apply { active: bool, minutes: u32 },
}

static ACTIVE: AtomicBool = AtomicBool::new(false);
static SENDER: OnceLock<Mutex<mpsc::Sender<Command>>> = OnceLock::new();

fn execution_state(active: bool) -> EXECUTION_STATE {
    if active {
        EXECUTION_STATE(ES_CONTINUOUS.0 | ES_SYSTEM_REQUIRED.0 | ES_DISPLAY_REQUIRED.0)
    } else {
        EXECUTION_STATE(ES_CONTINUOUS.0)
    }
}

fn worker(rx: mpsc::Receiver<Command>) {
    let mut deadline: Option<Instant> = None;
    loop {
        let timeout = deadline
            .map(|at| at.saturating_duration_since(Instant::now()))
            .unwrap_or(Duration::from_secs(3600));
        match rx.recv_timeout(if deadline.is_some() {
            timeout.max(Duration::from_millis(1))
        } else {
            Duration::from_secs(86400)
        }) {
            Ok(Command::Apply { active, minutes }) => {
                let ok = unsafe { SetThreadExecutionState(execution_state(active)) }.0 != 0;
                if active && ok {
                    ACTIVE.store(true, Ordering::SeqCst);
                    deadline = if minutes == 0 {
                        None
                    } else {
                        Some(Instant::now() + Duration::from_secs(u64::from(minutes) * 60))
                    };
                } else {
                    ACTIVE.store(false, Ordering::SeqCst);
                    deadline = None;
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if deadline.is_some_and(|at| Instant::now() >= at) {
                    unsafe {
                        SetThreadExecutionState(execution_state(false));
                    }
                    ACTIVE.store(false, Ordering::SeqCst);
                    deadline = None;
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                let _ = unsafe { SetThreadExecutionState(execution_state(false)) };
                ACTIVE.store(false, Ordering::SeqCst);
                break;
            }
        }
    }
}

fn sender() -> &'static Mutex<mpsc::Sender<Command>> {
    SENDER.get_or_init(|| {
        let (tx, rx) = mpsc::channel();
        let _ = std::thread::Builder::new()
            .name("honor-keepawake".to_string())
            .spawn(move || worker(rx));
        Mutex::new(tx)
    })
}

/// Starts or stops the hold. `minutes == 0` means indefinite.
pub fn apply(active: bool, minutes: u32) -> bool {
    let Ok(guard) = sender().lock() else {
        return false;
    };
    if guard.send(Command::Apply { active, minutes }).is_err() {
        return false;
    }
    // The worker updates ACTIVE asynchronously; wait briefly for the state.
    for _ in 0..50 {
        if ACTIVE.load(Ordering::SeqCst) == active {
            return true;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    active
}

pub fn is_active() -> bool {
    ACTIVE.load(Ordering::SeqCst)
}

/// Stops an active hold when the machine switches to battery power.
pub fn handle_power_status(ac_online: bool, stop_on_unplug: bool) -> bool {
    if !ac_online && stop_on_unplug && is_active() {
        apply(false, 0);
        true
    } else {
        false
    }
}
