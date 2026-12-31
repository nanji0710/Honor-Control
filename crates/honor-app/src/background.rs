#![allow(dead_code)]
//! Background services: Windows power-mode auto-switching, battery/charger alerts
//! and the periodic application-update watcher.
//!
//! This ports `WindowsPowerModeService` / `WindowsPowerModeController`,
//! `PowerAlertService` and `ApplicationUpdateWatcher` from the C# build. The pure
//! state machines and decision helpers are kept separate from the registry,
//! Win32 and privileged-task side effects so they can be unit-tested without
//! hardware or a network.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::JoinHandle;
use std::time::Duration;

use honor_core::battery::{self, BatteryProtectionMode};
use honor_core::performance::{
    self, PowerLineStatus, WindowsPowerMode, can_enable_performance, normalize_battery_power_mode,
    resolve_restore_power_mode, resolve_target_for_power_line,
};
use honor_core::settings::keys;
use honor_net::update::{
    ApplicationUpdate, ApplicationUpdateCheck, WATCHER_FIRST_DELAY, WATCHER_INTERVAL, WatcherState,
};

use crate::store;
use crate::system;

/// Callback used by the alert service to surface a message to the user.
///
/// The tray/UI layer supplies the concrete delivery mechanism (for example a
/// Tauri event that shows a card or a Windows notification); the default
/// implementation only writes the message to the application log.
pub type NotifyFn = Arc<dyn Fn(&str) + Send + Sync>;

/// Default notification sink: writes the alert to the application log.
///
/// The C# build used a tray balloon. A Rust tray can pass a richer `NotifyFn`
/// (Tauri event or WinRT toast); keeping the default side-effect free avoids
/// blocking the power-status worker and needs no extra Windows features.
pub fn default_notify() -> NotifyFn {
    Arc::new(|message: &str| {
        crate::log::info(&format!("Notification: {message}"));
    })
}

// ===========================================================================
// Power alerts
// ===========================================================================

pub const HYSTERESIS_PERCENT: u8 = 5;
pub const SUSTAINED_DRAIN_MILLISECONDS: u64 = 30_000;
pub const MILD_DRAIN_WATTS: f64 = -1.0;
pub const STRONG_DRAIN_WATTS: f64 = -2.0;
pub const PLUG_IN_NEGOTIATION_DELAY: Duration = Duration::from_millis(2_000);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChargerEventKind {
    WeakCharger,
    UsbCPowerError,
    ThunderboltPowerError,
}

impl From<honor_platform::wmi_events::ChargerEventKind> for ChargerEventKind {
    fn from(kind: honor_platform::wmi_events::ChargerEventKind) -> Self {
        match kind {
            honor_platform::wmi_events::ChargerEventKind::WeakCharger => Self::WeakCharger,
            honor_platform::wmi_events::ChargerEventKind::ThunderboltPowerError => {
                Self::ThunderboltPowerError
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AlertMessage {
    LowBattery { percent: u8, threshold: u8 },
    LowPowerCharger,
    ChargerContract { watts: i32 },
    WeakCharger,
    UsbCPowerError,
    ThunderboltPowerError,
}

impl AlertMessage {
    /// English text matching the C# user-visible messages.
    pub fn text(self) -> String {
        match self {
            Self::LowBattery { percent, .. } => {
                format!("Battery is low ({percent}%). Connect the charger.")
            }
            Self::LowPowerCharger => {
                "Charger power is too low: the battery is discharging.".to_string()
            }
            Self::ChargerContract { watts } => {
                format!("Charger is only {watts} W, power is low.")
            }
            Self::WeakCharger => "Charger power is too low.".to_string(),
            Self::UsbCPowerError => "USB-C power error. Check the cable or port.".to_string(),
            Self::ThunderboltPowerError => {
                "Thunderbolt power error. Check the cable or port.".to_string()
            }
        }
    }
}

/// Snapshot of the settings that drive the alert state machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AlertSettings {
    pub low_battery_enabled: bool,
    pub low_battery_threshold: u8,
    pub low_power_charger_enabled: bool,
    pub one_time_full_charge_active: bool,
    pub battery_mode: Option<BatteryProtectionMode>,
}

impl Default for AlertSettings {
    fn default() -> Self {
        Self {
            low_battery_enabled: false,
            low_battery_threshold: 20,
            low_power_charger_enabled: false,
            one_time_full_charge_active: false,
            battery_mode: None,
        }
    }
}

/// Pure alert state machine, ported field-for-field from `PowerAlertService`.
#[derive(Debug, Clone, Default)]
pub struct PowerAlertState {
    low_battery_notified: bool,
    was_online: bool,
    ac_baseline_percent: Option<u8>,
    first_drain_tick: Option<u64>,
    low_charger_notified: bool,
    low_charger_notified_by_event: bool,
    usbc_power_error_notified: bool,
    thunderbolt_power_error_notified: bool,
    charger_check_generation: u64,
}

impl PowerAlertState {
    pub fn new() -> Self {
        Self::default()
    }

    /// Low-battery edge trigger with 5 % hysteresis and AC reset.
    pub fn observe_low_battery(
        &mut self,
        enabled: bool,
        threshold: u8,
        ac_online: bool,
        battery_percent: Option<u8>,
    ) -> Option<AlertMessage> {
        let Some(percent) = battery_percent else {
            return None;
        };
        if !enabled {
            self.low_battery_notified = false;
            return None;
        }
        if ac_online || percent >= threshold.saturating_add(HYSTERESIS_PERCENT) {
            self.low_battery_notified = false;
            return None;
        }
        if !ac_online && percent <= threshold && !self.low_battery_notified {
            self.low_battery_notified = true;
            return Some(AlertMessage::LowBattery { percent, threshold });
        }
        None
    }

    /// Charger drain check on AC. `watts` is battery power (negative while
    /// discharging). `generation`, when supplied, cancels stale scheduled checks.
    pub fn observe_charger(
        &mut self,
        settings: &AlertSettings,
        ac_online: bool,
        percent: u8,
        watts: Option<f64>,
        now_ms: u64,
        generation: Option<u64>,
    ) -> Option<AlertMessage> {
        if !ac_online {
            self.reset_charger_state();
            return None;
        }
        if !settings.low_power_charger_enabled {
            return None;
        }
        if let Some(generation) = generation {
            if generation != self.charger_check_generation {
                return None;
            }
        }
        let ceiling = battery::charger_alert_ceiling(
            settings.one_time_full_charge_active,
            settings.battery_mode,
        );
        if percent >= ceiling.saturating_sub(2) {
            self.was_online = true;
            self.ac_baseline_percent = Some(percent);
            self.first_drain_tick = None;
            return None;
        }
        if !self.was_online {
            self.was_online = true;
            self.ac_baseline_percent = Some(percent);
            self.first_drain_tick = None;
            if !self.low_charger_notified_by_event {
                self.low_charger_notified = false;
            }
            self.low_charger_notified_by_event = false;
            return None;
        }
        if self.low_charger_notified {
            return None;
        }
        if self
            .ac_baseline_percent
            .is_none_or(|baseline| percent > baseline)
        {
            self.ac_baseline_percent = Some(percent);
        }
        let baseline = self.ac_baseline_percent.unwrap_or(percent);
        let dropped = baseline.saturating_sub(percent);
        let confirmed_drop = match watts {
            Some(w) => dropped >= 1 && w < MILD_DRAIN_WATTS,
            None => dropped >= 2,
        };
        let sustained_negative = if watts.is_some_and(|w| w < STRONG_DRAIN_WATTS) {
            match self.first_drain_tick {
                None => {
                    self.first_drain_tick = Some(now_ms);
                    false
                }
                Some(first) => now_ms.saturating_sub(first) >= SUSTAINED_DRAIN_MILLISECONDS,
            }
        } else {
            self.first_drain_tick = None;
            false
        };
        if confirmed_drop || sustained_negative {
            self.low_charger_notified = true;
            return Some(AlertMessage::LowPowerCharger);
        }
        None
    }

    pub fn begin_charger_check(&mut self) -> u64 {
        self.charger_check_generation = self.charger_check_generation.wrapping_add(1);
        self.charger_check_generation
    }

    pub fn cancel_pending_charger_check(&mut self) {
        self.charger_check_generation = self.charger_check_generation.wrapping_add(1);
    }

    pub fn is_current_generation(&self, generation: u64) -> bool {
        generation == self.charger_check_generation
    }

    /// One-shot contract check (`--read-charger-watts` path): claims only the
    /// low-charger flag, not the event flag.
    pub fn claim_one_shot_charger_alert(&mut self) -> bool {
        if self.low_charger_notified {
            return false;
        }
        self.low_charger_notified = true;
        true
    }

    pub fn try_claim_charger_alert(&mut self, kind: ChargerEventKind) -> bool {
        match kind {
            ChargerEventKind::WeakCharger => {
                if self.low_charger_notified {
                    return false;
                }
                self.low_charger_notified = true;
                self.low_charger_notified_by_event = true;
                true
            }
            ChargerEventKind::UsbCPowerError => {
                if self.usbc_power_error_notified {
                    return false;
                }
                self.usbc_power_error_notified = true;
                true
            }
            ChargerEventKind::ThunderboltPowerError => {
                if self.thunderbolt_power_error_notified {
                    return false;
                }
                self.thunderbolt_power_error_notified = true;
                true
            }
        }
    }

    pub fn handle_charger_event(
        &mut self,
        enabled: bool,
        kind: ChargerEventKind,
    ) -> Option<AlertMessage> {
        if !enabled || !self.try_claim_charger_alert(kind) {
            return None;
        }
        Some(match kind {
            ChargerEventKind::WeakCharger => AlertMessage::WeakCharger,
            ChargerEventKind::UsbCPowerError => AlertMessage::UsbCPowerError,
            ChargerEventKind::ThunderboltPowerError => AlertMessage::ThunderboltPowerError,
        })
    }

    pub fn reset_charger_state(&mut self) {
        self.charger_check_generation = self.charger_check_generation.wrapping_add(1);
        self.was_online = false;
        self.ac_baseline_percent = None;
        self.first_drain_tick = None;
        self.low_charger_notified = false;
        self.low_charger_notified_by_event = false;
        self.usbc_power_error_notified = false;
        self.thunderbolt_power_error_notified = false;
    }
}

/// Stateful wrapper around [`PowerAlertState`] with optional notification.
pub struct PowerAlertService {
    state: Mutex<PowerAlertState>,
    notify: Mutex<NotifyFn>,
}

impl PowerAlertService {
    pub fn new(notify: NotifyFn) -> Self {
        Self {
            state: Mutex::new(PowerAlertState::default()),
            notify: Mutex::new(notify),
        }
    }

    /// Replaces the callback used by scheduled/startup charger checks.
    pub fn set_notify(&self, notify: NotifyFn) {
        if let Ok(mut guard) = self.notify.lock() {
            *guard = notify;
        }
    }

    fn notify_message(&self, message: &str) {
        let callback = self.notify.lock().ok().map(|guard| Arc::clone(&guard));
        if let Some(callback) = callback {
            callback(message);
        }
    }

    /// Evaluates the current power state and notifies for each new alert.
    pub fn observe(
        &self,
        settings: &AlertSettings,
        ac_online: bool,
        battery_percent: Option<u8>,
        watts: Option<f64>,
        now_ms: u64,
    ) -> Vec<AlertMessage> {
        let messages = self.observe_raw(settings, ac_online, battery_percent, watts, now_ms);
        for message in &messages {
            self.notify_message(&message.text());
        }
        messages
    }

    /// Evaluates the current power state without invoking the stored callback.
    pub fn observe_raw(
        &self,
        settings: &AlertSettings,
        ac_online: bool,
        battery_percent: Option<u8>,
        watts: Option<f64>,
        now_ms: u64,
    ) -> Vec<AlertMessage> {
        let Some(percent) = battery_percent else {
            return Vec::new();
        };
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let mut messages = Vec::new();
        if let Some(message) = state.observe_low_battery(
            settings.low_battery_enabled,
            settings.low_battery_threshold,
            ac_online,
            Some(percent),
        ) {
            crate::log::info(&format!(
                "Low battery alert triggered at {percent}% (threshold {}%)",
                settings.low_battery_threshold
            ));
            messages.push(message);
        }
        if settings.low_power_charger_enabled {
            if let Some(message) =
                state.observe_charger(settings, ac_online, percent, watts, now_ms, None)
            {
                crate::log::info(&format!(
                    "Low-power charger alert triggered on AC (percent={percent}%, watts={})",
                    format_watts(watts)
                ));
                messages.push(message);
            }
        } else if !ac_online {
            state.reset_charger_state();
        }
        messages
    }

    pub fn begin_charger_check(&self) -> u64 {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .begin_charger_check()
    }

    pub fn cancel_pending_charger_check(&self) {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .cancel_pending_charger_check();
    }

    pub fn is_current_charger_generation(&self, generation: u64) -> bool {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_current_generation(generation)
    }

    pub fn reset_charger_state(&self) {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .reset_charger_state();
    }

    /// One-shot charger wattage check. Mirrors `CheckChargerContractCoreAsync`:
    /// only fires once while the current AC session has not raised the flag.
    pub fn check_charger_contract(
        &self,
        settings: &AlertSettings,
        ac_online: bool,
        watts: Option<i32>,
        trigger: &str,
        generation: Option<u64>,
    ) -> Option<AlertMessage> {
        if !settings.low_power_charger_enabled || !ac_online {
            return None;
        }
        if let Some(generation) = generation {
            if !self.is_current_charger_generation(generation) {
                return None;
            }
        }
        crate::log::info(&format!(
            "One-shot charger check ({trigger}): {}",
            watts
                .map(|value| format!("{value} W"))
                .unwrap_or_else(|| "n/a".to_string())
        ));
        let watts = watts?;
        if !battery::is_low_power_charger(Some(watts)) {
            return None;
        }
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(generation) = generation {
            if !state.is_current_generation(generation) {
                return None;
            }
        }
        if !state.claim_one_shot_charger_alert() {
            return None;
        }
        drop(state);
        let message = AlertMessage::ChargerContract { watts };
        self.notify_message(&message.text());
        Some(message)
    }

    /// Runs a scheduled plug-in check after the negotiation delay.
    pub fn run_scheduled_charger_check(
        &self,
        generation: u64,
        trigger: &str,
    ) -> Option<AlertMessage> {
        let settings = current_alert_settings();
        let ac_online = system::read_power_status().ac_online;
        if !settings.low_power_charger_enabled
            || !ac_online
            || !self.is_current_charger_generation(generation)
        {
            return None;
        }
        refresh_charger_watts_silently();
        let watts = read_charger_watts();
        // Re-check after the (potentially blocking) wattage read.
        let settings = current_alert_settings();
        let ac_online = system::read_power_status().ac_online;
        if !settings.low_power_charger_enabled
            || !ac_online
            || !self.is_current_charger_generation(generation)
        {
            return None;
        }
        self.check_charger_contract(&settings, ac_online, watts, trigger, Some(generation))
    }

    /// Schedules a one-shot charger check after `delay`.
    pub fn schedule_plug_in_charger_check(
        self: &Arc<Self>,
        delay: Duration,
        trigger: &'static str,
    ) {
        let generation = self.begin_charger_check();
        let service = Arc::clone(self);
        let _ = std::thread::Builder::new()
            .name("honor-charger-check".to_string())
            .spawn(move || {
                std::thread::sleep(delay);
                let _ = service.run_scheduled_charger_check(generation, trigger);
            });
    }

    /// Immediate charger check on startup (only when AC is online).
    pub fn check_charger_on_startup(&self, trigger: &str) -> Option<AlertMessage> {
        let settings = current_alert_settings();
        let ac_online = system::read_power_status().ac_online;
        if !settings.low_power_charger_enabled || !ac_online {
            return None;
        }
        let generation = self.begin_charger_check();
        refresh_charger_watts_silently();
        let watts = read_charger_watts();
        self.check_charger_contract(&settings, ac_online, watts, trigger, Some(generation))
    }

    pub fn handle_charger_event(
        &self,
        enabled: bool,
        kind: ChargerEventKind,
    ) -> Option<AlertMessage> {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let message = state.handle_charger_event(enabled, kind)?;
        drop(state);
        self.notify_message(&message.text());
        Some(message)
    }
}

fn format_watts(watts: Option<f64>) -> String {
    watts
        .map(|value| format!("{value:.1}"))
        .unwrap_or_else(|| "n/a".to_string())
}

/// Clears the cached wattage, then lets the privileged task read the current
/// charger contract into `LastChargerWatts`. Blocking; call from a worker thread.
fn refresh_charger_watts_silently() {
    let _ = store::delete_value(keys::LAST_CHARGER_WATTS);
    if honor_platform::privileged::are_tasks_available() {
        let _ = honor_platform::privileged::run_privileged_command_short(
            "--read-charger-watts",
            "1",
            honor_platform::privileged::Elevation::Never,
        );
    }
}

/// Reads the last charger wattage recorded in the sensor snapshot or the
/// `LastChargerWatts` value published by the privileged reader.
fn read_charger_watts() -> Option<i32> {
    if let Some(snapshot) = store::read_snapshot() {
        if let Some(watts) = snapshot.charger_watts {
            return Some(watts);
        }
    }
    store::read_u32(keys::LAST_CHARGER_WATTS).map(|value| value as i32)
}

/// Reads the alert settings from the shared registry and fresh snapshot.
pub fn current_alert_settings() -> AlertSettings {
    let stored_mode = store::read_enum::<BatteryProtectionMode>(keys::BATTERY_PROTECTION);
    let battery_mode = match store::read_snapshot() {
        Some(snapshot) if snapshot.is_fresh_now() => battery::resolve_battery_mode(
            true,
            snapshot.charge_start,
            snapshot.charge_end,
            stored_mode,
        ),
        _ => stored_mode,
    };
    AlertSettings {
        low_battery_enabled: store::bool_default_false(keys::LOW_BATTERY_ALERT_ENABLED),
        low_battery_threshold: store::read_u32(keys::LOW_BATTERY_ALERT_PERCENT)
            .map(|value| value.clamp(1, 100) as u8)
            .unwrap_or(20),
        low_power_charger_enabled: store::bool_default_false(keys::LOW_POWER_CHARGER_ALERT_ENABLED),
        one_time_full_charge_active: store::read_enum::<BatteryProtectionMode>(
            keys::ONE_TIME_FULL_CHARGE_RESTORE,
        )
        .is_some(),
        battery_mode,
    }
}

static ALERT_SERVICE: OnceLock<Arc<PowerAlertService>> = OnceLock::new();

fn alert_service() -> &'static Arc<PowerAlertService> {
    ALERT_SERVICE.get_or_init(|| Arc::new(PowerAlertService::new(default_notify())))
}

/// Handles a charger event from the HONOR WMI event stream, using the shared
/// alert service and the current low-power-charger setting. Accepts either the
/// platform WMI event kind or this module's own kind.
pub fn handle_wmi_charger_event(
    kind: impl Into<ChargerEventKind>,
    notify: &NotifyFn,
) -> Option<AlertMessage> {
    let service = alert_service();
    service.set_notify(Arc::clone(notify));
    let enabled = current_alert_settings().low_power_charger_enabled;
    service.handle_charger_event(enabled, kind.into())
}

static LAST_AC_ONLINE: Mutex<Option<bool>> = Mutex::new(None);
static LAST_BATTERY_PERCENT: Mutex<Option<u8>> = Mutex::new(None);

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PowerStatusOutcome {
    pub alerts: Vec<AlertMessage>,
    pub ac_changed: bool,
    pub auto_switch_scheduled: bool,
}

/// Handles one power-status sample from the tray poller.
///
/// Runs the alert state machine, schedules the plug-in charger check on an
/// AC transition, and triggers the Windows power-mode auto-switch on startup
/// or when the AC line changes. The auto-switch itself runs on a worker thread
/// because it can call the privileged task; alerts are delivered through
/// `notify` before this function returns.
pub fn on_power_status(
    ac_online: bool,
    battery_percent: Option<u8>,
    notify: &NotifyFn,
) -> PowerStatusOutcome {
    let previous = {
        let mut guard = LAST_AC_ONLINE.lock().unwrap_or_else(|e| e.into_inner());
        let previous = *guard;
        *guard = Some(ac_online);
        previous
    };
    let first = previous.is_none();
    let ac_changed = previous.is_some_and(|value| value != ac_online);
    let battery_changed = {
        let mut guard = LAST_BATTERY_PERCENT
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let changed = *guard != battery_percent;
        *guard = battery_percent;
        changed
    };
    let settings = current_alert_settings();
    let battery_watts = if settings.low_power_charger_enabled && ac_online {
        crate::battery_info::read().watts
    } else {
        None
    };
    let service = alert_service();
    service.set_notify(Arc::clone(notify));
    let alerts = service.observe_raw(
        &settings,
        ac_online,
        battery_percent,
        battery_watts,
        now_millis(),
    );
    for alert in &alerts {
        notify(&alert.text());
    }
    let mut outcome = PowerStatusOutcome {
        alerts,
        ac_changed,
        auto_switch_scheduled: false,
    };
    if !ac_online {
        service.reset_charger_state();
    } else if previous == Some(false) {
        if settings.low_power_charger_enabled {
            service.schedule_plug_in_charger_check(PLUG_IN_NEGOTIATION_DELAY, "plug-in");
        }
    } else if first && settings.low_power_charger_enabled {
        let _ = service.check_charger_on_startup("startup");
    }
    let auto_enabled = store::bool_default_false(keys::WINDOWS_POWER_MODE_AUTO_SWITCH);
    let retry_ac_performance = auto_enabled
        && battery_changed
        && pending_ac_performance()
        && ac_online
        && can_enable_performance(ac_online, battery_percent)
        && store::read_enum::<WindowsPowerMode>(keys::WINDOWS_POWER_MODE_ON_AC)
            == Some(WindowsPowerMode::BestPerformance)
        && !store::bool_default_false(keys::PERFORMANCE_MODE_ACTIVE)
        && !store::bool_default_false(keys::HUNTER_MODE_ACTIVE);
    if should_apply_autoswitch(previous, ac_online, auto_enabled) || retry_ac_performance {
        outcome.auto_switch_scheduled = true;
        let _ = std::thread::Builder::new()
            .name("honor-auto-power".to_string())
            .spawn(move || {
                let _ = apply_autoswitch_if_needed(ac_online, battery_percent);
            });
    }
    outcome
}

fn now_millis() -> u64 {
    #[cfg(windows)]
    {
        unsafe { windows::Win32::System::SystemInformation::GetTickCount64() }
    }
    #[cfg(not(windows))]
    {
        static START: OnceLock<std::time::Instant> = OnceLock::new();
        START
            .get_or_init(std::time::Instant::now)
            .elapsed()
            .as_millis() as u64
    }
}

// ===========================================================================
// Windows power-mode auto-switch
// ===========================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AutoSwitchSettings {
    pub enabled: bool,
    pub on_battery: WindowsPowerMode,
    pub on_ac: WindowsPowerMode,
}

impl AutoSwitchSettings {
    pub fn read() -> Self {
        Self {
            enabled: store::bool_default_false(keys::WINDOWS_POWER_MODE_AUTO_SWITCH),
            on_battery: normalize_battery_power_mode(
                store::read_enum::<WindowsPowerMode>(keys::WINDOWS_POWER_MODE_ON_BATTERY)
                    .unwrap_or(WindowsPowerMode::BestPowerEfficiency),
            ),
            on_ac: store::read_enum::<WindowsPowerMode>(keys::WINDOWS_POWER_MODE_ON_AC)
                .unwrap_or(WindowsPowerMode::Balanced),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AutoSwitchPlan {
    None,
    SetOverlay(WindowsPowerMode),
    EnablePerformance,
    DisablePerformanceAndSet(WindowsPowerMode),
}

/// Pure decision mirroring `ApplyAutoWindowsPowerModeAsync`.
pub fn plan_auto_switch(
    auto_enabled: bool,
    ac_online: bool,
    battery_percent: Option<u8>,
    hunter_active: bool,
    performance_active: bool,
    current_mode: Option<WindowsPowerMode>,
    on_battery: WindowsPowerMode,
    on_ac: WindowsPowerMode,
) -> AutoSwitchPlan {
    if !auto_enabled {
        return AutoSwitchPlan::None;
    }
    let power_line = if ac_online {
        PowerLineStatus::Online
    } else {
        PowerLineStatus::Offline
    };
    let Some(target) = resolve_target_for_power_line(true, power_line, on_battery, on_ac) else {
        return AutoSwitchPlan::None;
    };
    if target == WindowsPowerMode::BestPerformance {
        if hunter_active {
            return AutoSwitchPlan::None;
        }
        if !can_enable_performance(ac_online, battery_percent) {
            if ac_online
                && !performance_active
                && current_mode == Some(WindowsPowerMode::BestPowerEfficiency)
            {
                return AutoSwitchPlan::SetOverlay(WindowsPowerMode::Balanced);
            }
            return AutoSwitchPlan::None;
        }
        if !performance_active {
            return AutoSwitchPlan::EnablePerformance;
        }
        return AutoSwitchPlan::SetOverlay(WindowsPowerMode::BestPerformance);
    }
    if performance_active {
        AutoSwitchPlan::DisablePerformanceAndSet(target)
    } else {
        AutoSwitchPlan::SetOverlay(target)
    }
}

/// Whether a power-status sample should trigger the auto-switch worker.
pub fn should_apply_autoswitch(
    previous_ac: Option<bool>,
    current_ac: bool,
    auto_enabled: bool,
) -> bool {
    auto_enabled && previous_ac != Some(current_ac)
}

#[derive(Debug, Clone, Default)]
struct AutoSwitchMemo {
    settings: Option<AutoSwitchSettings>,
    generation: i32,
    pending_ac_performance: bool,
}

static AUTOSWITCH_STATE: Mutex<Option<AutoSwitchMemo>> = Mutex::new(None);
static AUTO_APPLY_LOCK: Mutex<()> = Mutex::new(());

fn auto_switch_snapshot() -> (AutoSwitchSettings, i32) {
    let current = AutoSwitchSettings::read();
    let mut guard = AUTOSWITCH_STATE.lock().unwrap_or_else(|e| e.into_inner());
    let memo = guard.get_or_insert_with(AutoSwitchMemo::default);
    if memo.settings != Some(current) {
        memo.settings = Some(current);
        memo.generation = memo.generation.wrapping_add(1);
    }
    (current, memo.generation)
}

fn set_pending_ac_performance(value: bool) {
    let mut guard = AUTOSWITCH_STATE.lock().unwrap_or_else(|e| e.into_inner());
    guard
        .get_or_insert_with(AutoSwitchMemo::default)
        .pending_ac_performance = value;
}

fn pending_ac_performance() -> bool {
    AUTOSWITCH_STATE
        .lock()
        .ok()
        .and_then(|guard| guard.as_ref().map(|memo| memo.pending_ac_performance))
        .unwrap_or(false)
}

/// Applies the saved AC/battery Windows power mode if auto-switching is
/// enabled. May call the privileged task and therefore blocks; call it from a
/// worker thread, never the UI thread.
pub fn apply_autoswitch_if_needed(
    ac_online: bool,
    battery_percent: Option<u8>,
) -> Option<WindowsPowerMode> {
    let _apply_guard = AUTO_APPLY_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let (settings, start_generation) = auto_switch_snapshot();
    if !settings.enabled {
        return None;
    }
    if !is_balanced_scheme_active() {
        return None;
    }
    let current_mode = Some(system::active_windows_power_mode());
    let performance_active = store::bool_default_false(keys::PERFORMANCE_MODE_ACTIVE);
    let hunter_active = store::bool_default_false(keys::HUNTER_MODE_ACTIVE);
    let plan = plan_auto_switch(
        settings.enabled,
        ac_online,
        battery_percent,
        hunter_active,
        performance_active,
        current_mode,
        settings.on_battery,
        settings.on_ac,
    );
    let waiting_for_ac_performance = settings.enabled
        && ac_online
        && settings.on_ac == WindowsPowerMode::BestPerformance
        && !hunter_active
        && !can_enable_performance(ac_online, battery_percent);
    set_pending_ac_performance(waiting_for_ac_performance);
    match plan {
        AutoSwitchPlan::None => None,
        AutoSwitchPlan::SetOverlay(mode) => {
            if try_set_overlay_if_balanced(mode, "auto") {
                if mode != WindowsPowerMode::BestPerformance {
                    clear_before_performance();
                }
                Some(mode)
            } else {
                None
            }
        }
        AutoSwitchPlan::EnablePerformance => {
            set_pending_ac_performance(false);
            if !performance_active {
                if !crate::backend::performance_switch_allowed() {
                    crate::log::info(
                        "Auto performance enable skipped: BIOS capability snapshot reports no writable performance mode",
                    );
                    if try_set_overlay_if_balanced(WindowsPowerMode::BestPerformance, "auto") {
                        return Some(WindowsPowerMode::BestPerformance);
                    }
                    return None;
                }
                remember_current_before_performance();
                if !run_power_unlock("Performance") {
                    crate::log::error("Auto power mode could not enable performance mode");
                    if !crate::backend::performance_switch_allowed()
                        && try_set_overlay_if_balanced(WindowsPowerMode::BestPerformance, "auto")
                    {
                        return Some(WindowsPowerMode::BestPerformance);
                    }
                    return None;
                }
                // Re-check power, battery, HUNTER and preference generation after
                // awaiting the privileged call, like PerformanceApplyService.
                let (latest_settings, latest_generation) = auto_switch_snapshot();
                let live_power = system::read_power_status();
                let latest_target = resolve_target_for_power_line(
                    latest_settings.enabled,
                    if live_power.ac_online {
                        PowerLineStatus::Online
                    } else {
                        PowerLineStatus::Offline
                    },
                    latest_settings.on_battery,
                    latest_settings.on_ac,
                );
                let still_valid = live_power.ac_online
                    && can_enable_performance(live_power.ac_online, live_power.battery_percent)
                    && !store::bool_default_false(keys::HUNTER_MODE_ACTIVE)
                    && performance::should_commit_auto_switch(
                        start_generation,
                        latest_generation,
                        latest_settings.enabled,
                        Some(WindowsPowerMode::BestPerformance),
                        latest_target,
                    );
                if !still_valid {
                    crate::log::info("Auto performance enable conditions changed; rolling back");
                    rollback_performance_enable("auto");
                    return None;
                }
                store::write_bool(keys::PERFORMANCE_MODE_ACTIVE, true);
                store::write_bool(keys::HUNTER_MODE_ACTIVE, false);
            }
            if sync_for_performance_mode(true, "auto") {
                Some(WindowsPowerMode::BestPerformance)
            } else {
                None
            }
        }
        AutoSwitchPlan::DisablePerformanceAndSet(target) => {
            set_pending_ac_performance(false);
            if performance_active {
                if !run_power_unlock("Smart") {
                    crate::log::error("Auto power mode could not leave performance mode");
                    return None;
                }
                store::write_bool(keys::PERFORMANCE_MODE_ACTIVE, false);
            }
            let (latest_settings, latest_generation) = auto_switch_snapshot();
            let live_ac = system::read_power_status().ac_online;
            let latest_target = resolve_target_for_power_line(
                latest_settings.enabled,
                if live_ac {
                    PowerLineStatus::Online
                } else {
                    PowerLineStatus::Offline
                },
                latest_settings.on_battery,
                latest_settings.on_ac,
            );
            if !performance::should_commit_auto_switch(
                start_generation,
                latest_generation,
                latest_settings.enabled,
                Some(target),
                latest_target,
            ) {
                let _ = sync_for_performance_mode(false, "auto");
                return None;
            }
            if try_set_overlay_if_balanced(target, "auto") {
                clear_before_performance();
                Some(target)
            } else {
                None
            }
        }
    }
}

fn run_power_unlock(mode: &str) -> bool {
    let outcome = honor_platform::privileged::run_privileged_command_short(
        "--apply-power-unlock",
        mode,
        honor_platform::privileged::Elevation::Never,
    );
    match outcome {
        honor_platform::privileged::CommandOutcome::Applied { .. } => {
            crate::backend::record_performance_mode_write(true, None);
            true
        }
        honor_platform::privileged::CommandOutcome::Failed { message, .. } => {
            crate::backend::record_performance_mode_write(false, message.as_deref());
            crate::log::error(&format!(
                "Auto power mode: --apply-power-unlock {mode} did not apply ({message:?})"
            ));
            false
        }
        other => {
            crate::log::error(&format!(
                "Auto power mode: --apply-power-unlock {mode} did not apply ({other:?})"
            ));
            false
        }
    }
}

fn rollback_performance_enable(trigger: &str) -> bool {
    let disabled = run_power_unlock("Smart");
    if disabled {
        store::write_bool(keys::PERFORMANCE_MODE_ACTIVE, false);
        let _ = sync_for_performance_mode(false, trigger);
    }
    disabled
}

/// Stores the current overlay before entering BIOS high performance, so leaving
/// it can restore the user's previous Windows mode.
pub fn remember_current_before_performance() -> Option<WindowsPowerMode> {
    let balanced = is_balanced_scheme_active();
    let current = balanced.then(system::active_windows_power_mode);
    let remembered = performance::remember_power_mode_before_performance(true, balanced, current);
    store::write_optional_enum(keys::WINDOWS_POWER_MODE_BEFORE_PERFORMANCE, remembered);
    remembered
}

fn read_before_performance() -> Option<WindowsPowerMode> {
    store::read_enum::<WindowsPowerMode>(keys::WINDOWS_POWER_MODE_BEFORE_PERFORMANCE)
        .filter(|mode| *mode != WindowsPowerMode::BestPerformance)
}

fn clear_before_performance() {
    let _ = store::delete_value(keys::WINDOWS_POWER_MODE_BEFORE_PERFORMANCE);
}

/// Sets the overlay only while the Windows Balanced plan is active, matching
/// `WindowsPowerModeService.TrySetOverlayIfBalanced`.
pub fn try_set_overlay_if_balanced(mode: WindowsPowerMode, trigger: &str) -> bool {
    if !is_balanced_scheme_active() {
        return false;
    }
    if system::active_windows_power_mode() == mode {
        return true;
    }
    match system::set_windows_power_mode(mode) {
        Ok(()) => {
            crate::log::info(&format!(
                "Windows power mode -> {} ({trigger})",
                mode.as_str()
            ));
            true
        }
        Err(error) => {
            crate::log::error(&format!(
                "Could not set Windows power mode to {} ({trigger}): {error}",
                mode.as_str()
            ));
            false
        }
    }
}

/// Syncs the overlay after BIOS performance mode entered or left high
/// performance. Returns false only when the overlay write failed, keeping the
/// restore snapshot for a later retry.
pub fn sync_for_performance_mode(performance_active: bool, trigger: &str) -> bool {
    if performance_active {
        if !is_balanced_scheme_active() {
            crate::log::info(
                "Windows power mode overlay skipped: the active power plan is not Balanced",
            );
            return true;
        }
        return try_set_overlay_if_balanced(WindowsPowerMode::BestPerformance, trigger);
    }
    let overlay_active = is_balanced_scheme_active();
    let current = overlay_active.then(system::active_windows_power_mode);
    if current == Some(WindowsPowerMode::BestPerformance) {
        let settings = AutoSwitchSettings::read();
        let power = system::read_power_status();
        let power_line = if power.ac_online {
            PowerLineStatus::Online
        } else {
            PowerLineStatus::Offline
        };
        let restore = resolve_restore_power_mode(
            settings.enabled,
            power_line,
            settings.on_battery,
            settings.on_ac,
            read_before_performance(),
        );
        if !try_set_overlay_if_balanced(restore, trigger) {
            crate::log::error(&format!(
                "Could not restore Windows power mode to {} ({trigger}); keeping restore snapshot",
                restore.as_str()
            ));
            return false;
        }
    }
    clear_before_performance();
    true
}

/// True when Windows' active power scheme is the built-in Balanced plan.
#[cfg(windows)]
pub fn is_balanced_scheme_active() -> bool {
    use windows::Win32::Foundation::{HLOCAL, LocalFree};
    use windows::Win32::System::Power::PowerGetActiveScheme;
    let mut pointer: *mut windows::core::GUID = std::ptr::null_mut();
    let status = unsafe { PowerGetActiveScheme(None, &mut pointer) };
    if status.0 != 0 || pointer.is_null() {
        return false;
    }
    let guid = unsafe { *pointer };
    unsafe {
        let _ = LocalFree(Some(HLOCAL(pointer.cast())));
    }
    honor_core::performance::is_balanced_scheme_guid(&format_guid(guid))
}

#[cfg(not(windows))]
pub fn is_balanced_scheme_active() -> bool {
    false
}

#[cfg(windows)]
fn format_guid(guid: windows::core::GUID) -> String {
    format!(
        "{:08x}-{:04x}-{:04x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        guid.data1,
        guid.data2,
        guid.data3,
        guid.data4[0],
        guid.data4[1],
        guid.data4[2],
        guid.data4[3],
        guid.data4[4],
        guid.data4[5],
        guid.data4[6],
        guid.data4[7]
    )
}

/// Clears the in-process alert/auto-switch state. Intended for tests and for
/// simulated power-state replay without touching registry settings.
pub fn reset_for_tests() {
    if let Some(service) = ALERT_SERVICE.get() {
        if let Ok(mut state) = service.state.lock() {
            *state = PowerAlertState::default();
        }
    }
    if let Ok(mut guard) = LAST_AC_ONLINE.lock() {
        *guard = None;
    }
    if let Ok(mut guard) = LAST_BATTERY_PERCENT.lock() {
        *guard = None;
    }
    if let Ok(mut guard) = AUTOSWITCH_STATE.lock() {
        *guard = None;
    }
}

// ===========================================================================
// Application update watcher
// ===========================================================================

pub type UpdateWatchCallback = Arc<dyn Fn(UpdateWatchEvent) + Send + Sync>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateWatchEvent {
    Available { version: String },
    Latest { version: Option<String> },
    Failed { message: String },
    Skipped,
}

impl UpdateWatchEvent {
    pub fn describe(&self) -> String {
        match self {
            Self::Available { version } => format!("update {version} available"),
            Self::Latest { version } => format!(
                "already latest ({})",
                version.as_deref().unwrap_or("unknown")
            ),
            Self::Failed { message } => format!("failed: {message}"),
            Self::Skipped => "skipped".to_string(),
        }
    }
}

/// Skips the background check while a manual check or install is in progress.
pub fn should_skip_update_check(status: crate::updater::UpdateStatusKind) -> bool {
    matches!(
        status,
        crate::updater::UpdateStatusKind::Checking | crate::updater::UpdateStatusKind::Downloading
    )
}

/// Converts a successful update check into the watcher callback event.
pub fn update_event_for_check(check: &ApplicationUpdateCheck) -> UpdateWatchEvent {
    let version = check.latest_version.map(|value| value.to_string());
    if check.update.is_some() {
        UpdateWatchEvent::Available {
            version: version.unwrap_or_default(),
        }
    } else {
        UpdateWatchEvent::Latest { version }
    }
}

/// Periodic application-update watcher (first check after 2 minutes, then
/// every 6 hours). The network request and system-proxy fallback live in
/// `honor_net::update` through `crate::updater::check_current()`.
pub struct UpdateWatcher {
    stop: Arc<AtomicBool>,
    wake: Mutex<Option<mpsc::Sender<()>>>,
    handle: Mutex<Option<JoinHandle<()>>>,
    state: Arc<Mutex<WatcherState>>,
}

impl UpdateWatcher {
    /// Starts the watcher with the production schedule.
    pub fn spawn(callback: UpdateWatchCallback) -> Self {
        Self::spawn_with_delays(callback, WATCHER_FIRST_DELAY, WATCHER_INTERVAL)
    }

    /// Starts the watcher with explicit delays (used by tests).
    pub fn spawn_with_delays(
        callback: UpdateWatchCallback,
        first_delay: Duration,
        interval: Duration,
    ) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let (sender, receiver) = mpsc::channel();
        let state = Arc::new(Mutex::new(WatcherState::default()));
        let thread_stop = Arc::clone(&stop);
        let thread_state = Arc::clone(&state);
        let handle = std::thread::Builder::new()
            .name("honor-update-watcher".to_string())
            .spawn(move || {
                run_update_watcher(
                    thread_stop,
                    receiver,
                    callback,
                    first_delay,
                    interval,
                    thread_state,
                );
            })
            .ok();
        Self {
            stop,
            wake: Mutex::new(Some(sender)),
            handle: Mutex::new(handle),
            state,
        }
    }

    /// Stops the worker and waits for it to leave the wait or network call.
    pub fn stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Ok(mut guard) = self.wake.lock() {
            if let Some(sender) = guard.take() {
                let _ = sender.send(());
            }
        }
        let current = std::thread::current().id();
        if let Ok(mut guard) = self.handle.lock() {
            if let Some(handle) = guard.take() {
                if handle.thread().id() != current {
                    let _ = handle.join();
                }
            }
        }
    }

    pub fn is_running(&self) -> bool {
        !self.stop.load(Ordering::SeqCst)
            && self
                .handle
                .lock()
                .map(|guard| guard.is_some())
                .unwrap_or(false)
    }

    pub fn available(&self) -> Option<ApplicationUpdate> {
        self.state
            .lock()
            .ok()
            .and_then(|state| state.available().cloned())
    }
}

impl Drop for UpdateWatcher {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Convenience constructor mirroring `ApplicationUpdateWatcher.Start`.
pub fn start_update_watcher(callback: UpdateWatchCallback) -> UpdateWatcher {
    UpdateWatcher::spawn(callback)
}

fn run_update_watcher(
    stop: Arc<AtomicBool>,
    wake: mpsc::Receiver<()>,
    callback: UpdateWatchCallback,
    first_delay: Duration,
    interval: Duration,
    state: Arc<Mutex<WatcherState>>,
) {
    let mut delay = first_delay;
    loop {
        if stop.load(Ordering::SeqCst) {
            return;
        }
        match wake.recv_timeout(delay) {
            Ok(()) | Err(RecvTimeoutError::Disconnected) => return,
            Err(RecvTimeoutError::Timeout) => {}
        }
        if stop.load(Ordering::SeqCst) {
            return;
        }
        if should_skip_update_check(crate::updater::status().status) {
            crate::log::info(
                "Background application update check skipped: another check or install is running",
            );
            delay = interval;
            continue;
        }
        match crate::updater::check_current() {
            Ok(check) => {
                let changed = state
                    .lock()
                    .map(|mut state| state.publish(check.update.clone()))
                    .unwrap_or(false);
                let event = update_event_for_check(&check);
                crate::log::info(&format!(
                    "Background application update check: {} (changed={changed})",
                    event.describe()
                ));
                callback(event);
            }
            Err(message) if message == crate::updater::UPDATE_BUSY_ERROR => {
                crate::log::info(
                    "Background application update check skipped: an update is being installed",
                );
            }
            Err(message) => {
                crate::log::error(&format!(
                    "Background application update check failed: {message}"
                ));
                callback(UpdateWatchEvent::Failed { message });
            }
        }
        delay = interval;
        if stop.load(Ordering::SeqCst) {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn alerts(
        low_battery: bool,
        threshold: u8,
        low_charger: bool,
        mode: Option<BatteryProtectionMode>,
    ) -> AlertSettings {
        AlertSettings {
            low_battery_enabled: low_battery,
            low_battery_threshold: threshold,
            low_power_charger_enabled: low_charger,
            one_time_full_charge_active: false,
            battery_mode: mode,
        }
    }

    #[test]
    fn low_battery_edges_hysteresis_and_reset() {
        let mut state = PowerAlertState::new();
        assert_eq!(state.observe_low_battery(true, 20, false, Some(25)), None);
        assert_eq!(
            state.observe_low_battery(true, 20, false, Some(20)),
            Some(AlertMessage::LowBattery {
                percent: 20,
                threshold: 20
            })
        );
        // Edge is only reported once per crossing.
        assert_eq!(state.observe_low_battery(true, 20, false, Some(19)), None);
        // Still below threshold + hysteresis: no second alert.
        assert_eq!(state.observe_low_battery(true, 20, false, Some(24)), None);
        // Reaching threshold + 5 re-arms the edge.
        assert_eq!(state.observe_low_battery(true, 20, false, Some(25)), None);
        assert_eq!(
            state.observe_low_battery(true, 20, false, Some(20)),
            Some(AlertMessage::LowBattery {
                percent: 20,
                threshold: 20
            })
        );
        // AC resets the notification state.
        assert_eq!(state.observe_low_battery(true, 20, true, Some(10)), None);
        assert_eq!(
            state.observe_low_battery(true, 20, false, Some(20)),
            Some(AlertMessage::LowBattery {
                percent: 20,
                threshold: 20
            })
        );
        // Unknown percentage and disabled setting are ignored.
        assert_eq!(state.observe_low_battery(true, 20, false, None), None);
        assert_eq!(state.observe_low_battery(false, 20, false, Some(5)), None);
    }

    #[test]
    fn low_battery_disabled_resets_edge() {
        let mut state = PowerAlertState::new();
        assert!(
            state
                .observe_low_battery(true, 20, false, Some(10))
                .is_some()
        );
        assert_eq!(state.observe_low_battery(false, 20, false, Some(10)), None);
        assert!(
            state
                .observe_low_battery(true, 20, false, Some(10))
                .is_some()
        );
    }

    #[test]
    fn charger_drain_requires_drop_or_sustained_negative() {
        let settings = alerts(false, 20, true, Some(BatteryProtectionMode::Office));
        let mut state = PowerAlertState::new();
        // First AC sample sets the baseline.
        assert_eq!(
            state.observe_charger(&settings, true, 80, Some(10.0), 0, None),
            None
        );
        // 1 % drop with mild negative battery power triggers.
        assert_eq!(
            state.observe_charger(&settings, true, 79, Some(-1.5), 1_000, None),
            Some(AlertMessage::LowPowerCharger)
        );
        // Only once per AC session.
        assert_eq!(
            state.observe_charger(&settings, true, 75, Some(-3.0), 2_000, None),
            None
        );

        // Without wattage a 2 % drop is required.
        let mut state = PowerAlertState::new();
        assert_eq!(
            state.observe_charger(&settings, true, 80, None, 0, None),
            None
        );
        assert_eq!(
            state.observe_charger(&settings, true, 79, None, 1_000, None),
            None
        );
        assert_eq!(
            state.observe_charger(&settings, true, 78, None, 2_000, None),
            Some(AlertMessage::LowPowerCharger)
        );
    }

    #[test]
    fn charger_ceiling_ignores_drift_near_charge_limit() {
        let settings = alerts(false, 20, true, Some(BatteryProtectionMode::Home));
        let mut state = PowerAlertState::new();
        // Home ceiling is 70 %; 68 % is inside the ceiling-2 dead band.
        assert_eq!(
            state.observe_charger(&settings, true, 68, Some(-2.5), 0, None),
            None
        );
        // Dropping from the ceiling baseline with negative watts alerts.
        assert_eq!(
            state.observe_charger(&settings, true, 67, Some(-1.5), 1_000, None),
            Some(AlertMessage::LowPowerCharger)
        );
        // One-time full charge raises the ceiling to 100 %.
        let mut one_time = settings;
        one_time.one_time_full_charge_active = true;
        let mut state = PowerAlertState::new();
        assert_eq!(
            state.observe_charger(&one_time, true, 72, Some(-1.5), 0, None),
            None
        );
        assert_eq!(
            state.observe_charger(&one_time, true, 71, Some(-1.5), 1_000, None),
            Some(AlertMessage::LowPowerCharger)
        );
    }

    #[test]
    fn charger_sustained_negative_watts_alerts_after_30_seconds() {
        let settings = alerts(false, 20, true, None);
        let mut state = PowerAlertState::new();
        // First AC sample only establishes the online baseline.
        assert_eq!(
            state.observe_charger(&settings, true, 80, Some(-2.5), 0, None),
            None
        );
        assert_eq!(
            state.observe_charger(&settings, true, 80, Some(-2.5), 10_000, None),
            None
        );
        assert_eq!(
            state.observe_charger(&settings, true, 80, Some(-2.5), 39_999, None),
            None
        );
        assert_eq!(
            state.observe_charger(&settings, true, 80, Some(-2.5), 40_000, None),
            Some(AlertMessage::LowPowerCharger)
        );
    }

    #[test]
    fn charger_generation_and_reset() {
        let settings = alerts(false, 20, true, None);
        let mut state = PowerAlertState::new();
        let first = state.begin_charger_check();
        let second = state.begin_charger_check();
        assert!(second > first);
        assert!(!state.is_current_generation(first));
        assert!(state.is_current_generation(second));
        assert_eq!(
            state.observe_charger(&settings, true, 80, Some(-2.0), 0, Some(first)),
            None
        );
        state.reset_charger_state();
        assert!(!state.is_current_generation(second));
        // Offline also resets the charger state.
        let mut state = PowerAlertState::new();
        state.was_online = true;
        state.ac_baseline_percent = Some(90);
        state.low_charger_notified = true;
        assert_eq!(
            state.observe_charger(&settings, false, 80, Some(-2.0), 0, None),
            None
        );
        assert!(!state.was_online);
        assert_eq!(state.ac_baseline_percent, None);
        assert!(!state.low_charger_notified);
    }

    #[test]
    fn charger_events_claim_once_and_reset() {
        let mut state = PowerAlertState::new();
        assert_eq!(
            state.handle_charger_event(true, ChargerEventKind::WeakCharger),
            Some(AlertMessage::WeakCharger)
        );
        assert_eq!(
            state.handle_charger_event(true, ChargerEventKind::WeakCharger),
            None
        );
        assert_eq!(
            state.handle_charger_event(true, ChargerEventKind::UsbCPowerError),
            Some(AlertMessage::UsbCPowerError)
        );
        assert_eq!(
            state.handle_charger_event(true, ChargerEventKind::UsbCPowerError),
            None
        );
        assert_eq!(
            state.handle_charger_event(true, ChargerEventKind::ThunderboltPowerError),
            Some(AlertMessage::ThunderboltPowerError)
        );
        assert_eq!(
            state.handle_charger_event(true, ChargerEventKind::ThunderboltPowerError),
            None
        );
        state.reset_charger_state();
        assert_eq!(
            state.handle_charger_event(true, ChargerEventKind::WeakCharger),
            Some(AlertMessage::WeakCharger)
        );
        assert_eq!(
            state.handle_charger_event(false, ChargerEventKind::UsbCPowerError),
            None
        );
    }

    #[test]
    fn one_shot_charger_claim_uses_low_charger_flag() {
        let mut state = PowerAlertState::new();
        assert!(state.claim_one_shot_charger_alert());
        assert!(!state.claim_one_shot_charger_alert());
        // A weak-charger event is suppressed while the one-shot flag is held.
        assert!(!state.try_claim_charger_alert(ChargerEventKind::WeakCharger));
        state.reset_charger_state();
        assert!(state.try_claim_charger_alert(ChargerEventKind::WeakCharger));
    }

    #[test]
    fn alert_texts_match_csharp_messages() {
        assert_eq!(
            AlertMessage::LowBattery {
                percent: 15,
                threshold: 20
            }
            .text(),
            "Battery is low (15%). Connect the charger."
        );
        assert_eq!(
            AlertMessage::ChargerContract { watts: 45 }.text(),
            "Charger is only 45 W, power is low."
        );
        assert_eq!(
            AlertMessage::LowPowerCharger.text(),
            "Charger power is too low: the battery is discharging."
        );
        assert_eq!(
            AlertMessage::UsbCPowerError.text(),
            "USB-C power error. Check the cable or port."
        );
    }

    #[test]
    fn auto_switch_plan_follows_ac_and_battery_rules() {
        use WindowsPowerMode::*;
        // Disabled never switches.
        assert_eq!(
            plan_auto_switch(
                false,
                true,
                Some(80),
                false,
                false,
                Some(Balanced),
                BestPowerEfficiency,
                BestPerformance
            ),
            AutoSwitchPlan::None
        );
        // On battery BestPerformance is normalized to Balanced.
        assert_eq!(
            plan_auto_switch(
                true,
                false,
                Some(80),
                false,
                false,
                Some(Balanced),
                BestPerformance,
                Balanced
            ),
            AutoSwitchPlan::SetOverlay(Balanced)
        );
        // On battery BestPowerEfficiency applies directly.
        assert_eq!(
            plan_auto_switch(
                true,
                false,
                Some(80),
                false,
                false,
                Some(Balanced),
                BestPowerEfficiency,
                Balanced
            ),
            AutoSwitchPlan::SetOverlay(BestPowerEfficiency)
        );
        // AC BestPerformance enables BIOS performance when conditions allow.
        assert_eq!(
            plan_auto_switch(
                true,
                true,
                Some(80),
                false,
                false,
                Some(Balanced),
                BestPowerEfficiency,
                BestPerformance
            ),
            AutoSwitchPlan::EnablePerformance
        );
        // HUNTER blocks the AC performance auto-enable.
        assert_eq!(
            plan_auto_switch(
                true,
                true,
                Some(80),
                true,
                false,
                Some(Balanced),
                BestPowerEfficiency,
                BestPerformance
            ),
            AutoSwitchPlan::None
        );
        // Battery below 20 % cannot enable performance; Best efficiency falls back to Balanced.
        assert_eq!(
            plan_auto_switch(
                true,
                true,
                Some(10),
                false,
                false,
                Some(BestPowerEfficiency),
                BestPowerEfficiency,
                BestPerformance
            ),
            AutoSwitchPlan::SetOverlay(Balanced)
        );
        assert_eq!(
            plan_auto_switch(
                true,
                true,
                Some(10),
                false,
                false,
                Some(Balanced),
                BestPowerEfficiency,
                BestPerformance
            ),
            AutoSwitchPlan::None
        );
        // Leaving AC while BIOS performance is active disables it and sets the battery mode.
        assert_eq!(
            plan_auto_switch(
                true,
                false,
                Some(80),
                false,
                true,
                Some(BestPerformance),
                BestPowerEfficiency,
                BestPerformance
            ),
            AutoSwitchPlan::DisablePerformanceAndSet(BestPowerEfficiency)
        );
        // Already in performance on AC: just keep/ensure the overlay.
        assert_eq!(
            plan_auto_switch(
                true,
                true,
                Some(80),
                false,
                true,
                Some(BestPerformance),
                BestPowerEfficiency,
                BestPerformance
            ),
            AutoSwitchPlan::SetOverlay(BestPerformance)
        );
    }

    #[test]
    fn auto_switch_triggers_on_startup_and_power_change_only() {
        assert!(should_apply_autoswitch(None, true, true));
        assert!(should_apply_autoswitch(Some(false), true, true));
        assert!(should_apply_autoswitch(Some(true), false, true));
        assert!(!should_apply_autoswitch(Some(true), true, true));
        assert!(!should_apply_autoswitch(None, true, false));
    }

    #[test]
    fn update_watch_events_and_skip_rules() {
        use crate::updater::UpdateStatusKind;
        assert!(should_skip_update_check(UpdateStatusKind::Checking));
        assert!(should_skip_update_check(UpdateStatusKind::Downloading));
        assert!(!should_skip_update_check(UpdateStatusKind::Idle));
        assert!(!should_skip_update_check(UpdateStatusKind::Available));
        assert!(!should_skip_update_check(UpdateStatusKind::Latest));
        assert!(!should_skip_update_check(UpdateStatusKind::Failed));

        let latest = ApplicationUpdateCheck {
            latest_version: Some(honor_net::update::Version::new(3, 4, 0)),
            update: None,
        };
        assert_eq!(
            update_event_for_check(&latest),
            UpdateWatchEvent::Latest {
                version: Some("3.4.0".to_string())
            }
        );
        assert_eq!(
            UpdateWatchEvent::Latest {
                version: Some("3.4.0".to_string())
            }
            .describe(),
            "already latest (3.4.0)"
        );
        assert_eq!(
            UpdateWatchEvent::Failed {
                message: "offline".to_string()
            }
            .describe(),
            "failed: offline"
        );
    }

    #[test]
    fn update_watcher_stops_without_waiting_for_first_delay() {
        let callback: UpdateWatchCallback = Arc::new(|_event| {
            panic!("the watcher must not check after an immediate stop");
        });
        let watcher = UpdateWatcher::spawn_with_delays(
            callback,
            Duration::from_secs(3600),
            Duration::from_secs(3600),
        );
        assert!(watcher.is_running());
        let started = std::time::Instant::now();
        watcher.stop();
        assert!(!watcher.is_running());
        assert!(started.elapsed() < Duration::from_secs(2));
        assert!(watcher.available().is_none());
    }
}
