//! Adaptive accessibility-event settling ("assist layer") for Desktop Pilot.
//!
//! Inspired by Hush's event-driven settling model (MIT):
//! - Platform watchers (Win32 `SetWinEventHook` on Windows, `zbus` AT-SPI2 signals on Linux)
//!   count accessibility events per PID with zero cross-process COM calls and auto-shut down
//!   after 30 seconds of inactivity (0 idle background threads).
//! - Noisy controls (blinking carets, ticking clocks, spinners firing in >= 3 of the last 4
//!   seconds) are suppressed before they reach the counters so they never stall settling.
//! - Per-PID adaptive pacing learns fast quiet windows (~20-35 ms) for native apps and
//!   slightly longer quiet windows for slower Electron/WebView apps.
//! - Silent apps (games, `<canvas>`, RDP) that produce 2 consecutive `NoReaction` outcomes
//!   are cached as silent for the session so later calls fall back immediately with zero
//!   wasted wait time, and auto-promote back to event mode if any event later arrives.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use tokio::sync::Notify;

pub const WATCHER_IDLE_TIMEOUT: Duration = Duration::from_secs(30);

const MAX_TRACKED_PIDS: usize = 256;
const SILENT_THRESHOLD: u8 = 2;

const DEFAULT_REACTION_MS: u64 = 95;
const MIN_REACTION_MS: u64 = 45;
const MAX_REACTION_MS: u64 = 220;

const DEFAULT_QUIET_MS: u64 = 35;
const MIN_QUIET_MS: u64 = 22;
const MAX_QUIET_MS: u64 = 120;

/// Event count and most recent timestamp observed for a single PID.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Activity {
    pub events: u64,
    pub last: Option<Instant>,
}

/// Settling time windows for a single wait.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rules {
    /// How long to wait for the first event before declaring `NoReaction`.
    pub reaction: Duration,
    /// How long events must remain quiet after the last event to count as settled.
    pub quiet: Duration,
    /// Hard upper bound for the wait.
    pub limit: Duration,
}

impl Default for Rules {
    fn default() -> Self {
        Self {
            reaction: Duration::from_millis(DEFAULT_REACTION_MS),
            quiet: Duration::from_millis(DEFAULT_QUIET_MS),
            limit: Duration::from_millis(650),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reason {
    /// Accessibility events arrived and then went quiet.
    Quiet,
    /// No accessibility event arrived within the reaction window (triggers fallback).
    NoReaction,
    /// Events kept arriving until the hard limit elapsed.
    Limit,
    /// PID is cached as silent or watcher unavailable; immediate fallback.
    Fallback,
    /// Event settling disabled via `WAYSTONE_DESKTOP_EVENT_SETTLE=0`.
    Disabled,
}

impl Reason {
    pub const fn as_str(self) -> &'static str {
        match self {
            Reason::Quiet => "quiet",
            Reason::NoReaction => "no_reaction",
            Reason::Limit => "limit",
            Reason::Fallback => "fallback",
            Reason::Disabled => "disabled",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Outcome {
    pub reason: Reason,
    pub after: Duration,
    pub first_event: Option<Duration>,
    pub longest_gap: Duration,
    pub events: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Poll {
    WaitUntil(Instant),
    Done(Outcome),
}

/// Pure, deterministic settle state machine for one action/step.
#[derive(Debug)]
pub struct Settle {
    started: Instant,
    rules: Rules,
    base_events: u64,
    first: Option<Instant>,
    last: Option<Instant>,
    longest_gap: Duration,
    events: u64,
}

impl Settle {
    pub fn begin(now: Instant, before: Activity, rules: Rules) -> Self {
        Self {
            started: now,
            rules,
            base_events: before.events,
            first: None,
            last: None,
            longest_gap: Duration::ZERO,
            events: 0,
        }
    }

    pub fn heard(&self) -> bool {
        self.events > 0
    }

    pub fn poll(&mut self, now: Instant, activity: Activity) -> Poll {
        let events = activity.events.saturating_sub(self.base_events);
        if events > self.events {
            let at = activity.last.unwrap_or(now).max(self.started);
            if self.first.is_none() {
                self.first = Some(at);
            }
            if let Some(prev) = self.last {
                self.longest_gap = self.longest_gap.max(at.saturating_duration_since(prev));
            }
            self.last = Some(at);
            self.events = events;
        }

        let deadline = self.started + self.rules.limit;
        let decision = match self.last {
            None if now >= self.started + self.rules.reaction => Some(Reason::NoReaction),
            None => None,
            Some(last) if now >= last + self.rules.quiet => Some(Reason::Quiet),
            Some(_) => None,
        };

        let reason = match decision {
            Some(r) => r,
            None if now >= deadline => Reason::Limit,
            None => {
                let next = match self.last {
                    None => self.started + self.rules.reaction,
                    Some(last) => last + self.rules.quiet,
                };
                return Poll::WaitUntil(next.min(deadline));
            }
        };

        Poll::Done(Outcome {
            reason,
            after: now.saturating_duration_since(self.started),
            first_event: self.first.map(|t| t.saturating_duration_since(self.started)),
            longest_gap: self.longest_gap,
            events: self.events,
        })
    }
}

/// Suppresses steadily ticking controls (clocks, animated spinners, blinking carets).
///
/// Tracks the last 4 distinct seconds in which a control emitted an event; if it fired
/// in >= 3 distinct seconds within the sliding 4-second window `[sec-3 ..= sec]`, it is
/// classified as background noise until it goes quiet again.
#[derive(Clone, Copy, Debug, Default)]
pub struct Recent {
    seconds: [u64; 4],
    len: usize,
}

impl Recent {
    pub fn noisy(&mut self, second: u64) -> bool {
        if self.len == 0 || self.seconds[(self.len - 1).min(3)] != second {
            if self.len == 4 {
                self.seconds.rotate_left(1);
                self.seconds[3] = second;
            } else {
                self.seconds[self.len] = second;
                self.len += 1;
            }
        }
        let window_start = second.saturating_sub(3);
        self.seconds[..self.len]
            .iter()
            .filter(|&&s| s >= window_start)
            .count()
            >= 3
    }

    pub fn last_second(&self) -> Option<u64> {
        if self.len == 0 {
            None
        } else {
            Some(self.seconds[(self.len - 1).min(3)])
        }
    }
}

/// Per-PID adaptive pace learner + silent-app detector.
#[derive(Clone, Debug)]
pub struct Pace {
    reaction_ms: f64,
    quiet_ms: f64,
    samples: u32,
    consecutive_no_reaction: u8,
    last_used: Instant,
}

impl Pace {
    fn new(now: Instant) -> Self {
        Self {
            reaction_ms: DEFAULT_REACTION_MS as f64,
            quiet_ms: DEFAULT_QUIET_MS as f64,
            samples: 0,
            consecutive_no_reaction: 0,
            last_used: now,
        }
    }

    pub fn is_silent(&self) -> bool {
        self.consecutive_no_reaction >= SILENT_THRESHOLD
    }

    pub fn rules(&self, max_limit: Duration) -> Rules {
        let limit_ms = max_limit.as_millis().max(60) as u64;
        let reaction_ms = (self.reaction_ms.round() as u64)
            .clamp(MIN_REACTION_MS, MAX_REACTION_MS)
            .min(limit_ms);
        let quiet_ms = (self.quiet_ms.round() as u64)
            .clamp(MIN_QUIET_MS, MAX_QUIET_MS)
            .min(limit_ms);
        Rules {
            reaction: Duration::from_millis(reaction_ms),
            quiet: Duration::from_millis(quiet_ms),
            limit: Duration::from_millis(limit_ms),
        }
    }

    pub fn observe(&mut self, outcome: &Outcome, now: Instant) {
        self.last_used = now;
        match outcome.reason {
            Reason::Quiet => {
                self.consecutive_no_reaction = 0;
                self.samples = self.samples.saturating_add(1);
                if let Some(first) = outcome.first_event {
                    // Target ~2.2x observed first-event latency + 25 ms margin.
                    let target_reaction =
                        (first.as_millis() as f64 * 2.2 + 25.0).clamp(MIN_REACTION_MS as f64, MAX_REACTION_MS as f64);
                    self.reaction_ms = blend(self.reaction_ms, target_reaction, self.samples);
                }
                // Target ~2.0x longest intra-burst gap + 18 ms margin.
                let gap_ms = outcome.longest_gap.as_millis() as f64;
                let target_quiet = (gap_ms * 2.0 + 18.0).clamp(MIN_QUIET_MS as f64, MAX_QUIET_MS as f64);
                self.quiet_ms = blend(self.quiet_ms, target_quiet, self.samples);
            }
            Reason::NoReaction => {
                self.consecutive_no_reaction = self.consecutive_no_reaction.saturating_add(1);
            }
            Reason::Limit => {
                self.consecutive_no_reaction = 0;
                // App was busy; keep quiet window slightly conservative without growing unbounded.
                self.quiet_ms = (self.quiet_ms + 8.0).min(MAX_QUIET_MS as f64);
            }
            Reason::Fallback | Reason::Disabled => {}
        }
    }

    fn clear_silent(&mut self, now: Instant) {
        self.consecutive_no_reaction = 0;
        self.last_used = now;
    }
}

fn blend(current: f64, target: f64, samples: u32) -> f64 {
    let alpha = if samples <= 3 { 0.45 } else { 0.25 };
    current * (1.0 - alpha) + target * alpha
}

/// Snapshot captured right before executing an action.
#[derive(Clone, Copy, Debug)]
pub struct EventBaseline {
    pub pid: u32,
    pub before: Activity,
    pub captured_at: Instant,
}

struct EventHub {
    epoch: Instant,
    last_touch_ms: AtomicU64,
    counts: Mutex<HashMap<u32, Activity>>,
    paces: Mutex<HashMap<u32, Pace>>,
    notify: Arc<Notify>,
}

impl EventHub {
    fn new() -> Self {
        Self {
            epoch: Instant::now(),
            last_touch_ms: AtomicU64::new(0),
            counts: Mutex::new(HashMap::new()),
            paces: Mutex::new(HashMap::new()),
            notify: Arc::new(Notify::new()),
        }
    }

    fn touch(&self) {
        let elapsed = self.epoch.elapsed().as_millis() as u64;
        self.last_touch_ms.store(elapsed, Ordering::Release);
    }

    fn idle_duration(&self) -> Duration {
        let now_ms = self.epoch.elapsed().as_millis() as u64;
        let last_ms = self.last_touch_ms.load(Ordering::Acquire);
        Duration::from_millis(now_ms.saturating_sub(last_ms))
    }

    fn record_event(&self, pid: u32, now: Instant) {
        if pid == 0 {
            return;
        }
        {
            let mut counts = self.counts.lock().unwrap_or_else(|e| e.into_inner());
            if counts.len() >= MAX_TRACKED_PIDS && !counts.contains_key(&pid) {
                if let Some((&oldest_pid, _)) = counts
                    .iter()
                    .min_by_key(|(_, a)| a.last.unwrap_or(self.epoch))
                {
                    counts.remove(&oldest_pid);
                }
            }
            let entry = counts.entry(pid).or_default();
            entry.events = entry.events.saturating_add(1);
            entry.last = Some(now);
        }
        // If this PID was previously marked silent (e.g. Chromium before a11y warm-up),
        // immediately promote it back to event-driven mode.
        if let Ok(mut paces) = self.paces.try_lock() {
            if let Some(pace) = paces.get_mut(&pid) {
                if pace.is_silent() {
                    pace.clear_silent(now);
                }
            }
        }
        self.notify.notify_waiters();
    }

    fn activity(&self, pid: u32) -> Activity {
        let counts = self.counts.lock().unwrap_or_else(|e| e.into_inner());
        counts.get(&pid).copied().unwrap_or_default()
    }

    fn rules_for(&self, pid: u32, max_limit: Duration) -> Option<Rules> {
        let now = Instant::now();
        let mut paces = self.paces.lock().unwrap_or_else(|e| e.into_inner());
        if paces.len() >= MAX_TRACKED_PIDS && !paces.contains_key(&pid) {
            if let Some((&oldest_pid, _)) = paces.iter().min_by_key(|(_, p)| p.last_used) {
                paces.remove(&oldest_pid);
            }
        }
        let pace = paces.entry(pid).or_insert_with(|| Pace::new(now));
        pace.last_used = now;
        if pace.is_silent() {
            None
        } else {
            Some(pace.rules(max_limit))
        }
    }

    fn is_silent(&self, pid: u32) -> bool {
        let paces = self.paces.lock().unwrap_or_else(|e| e.into_inner());
        paces.get(&pid).is_some_and(Pace::is_silent)
    }

    fn observe(&self, pid: u32, outcome: &Outcome) {
        let now = Instant::now();
        let mut paces = self.paces.lock().unwrap_or_else(|e| e.into_inner());
        let pace = paces.entry(pid).or_insert_with(|| Pace::new(now));
        pace.observe(outcome, now);
    }

    fn clear(&self) {
        self.counts
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        self.paces
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
    }
}

fn hub() -> &'static EventHub {
    static HUB: OnceLock<EventHub> = OnceLock::new();
    HUB.get_or_init(EventHub::new)
}

/// Called by platform watchers (`win_events` on Windows, AT-SPI2 watch on Linux)
/// whenever a non-noisy accessibility event arrives for `pid`.
pub fn record_platform_event(pid: u32) {
    hub().record_event(pid, Instant::now());
}

/// Returns how long ago any Desktop Pilot settle/wait caller touched the event hub.
/// Platform watchers check this periodically and exit cleanly after `WATCHER_IDLE_TIMEOUT`.
pub fn idle_duration() -> Duration {
    hub().idle_duration()
}

/// Clears cached per-PID event counts and learned paces (called on `clear_cache()`).
pub fn clear_cache() {
    hub().clear();
}

/// Ensures the platform-specific accessibility-event watcher is running.
/// Returns `true` if the current platform supports event watching and started cleanly.
fn ensure_platform_watcher() -> bool {
    hub().touch();
    #[cfg(target_os = "windows")]
    {
        crate::backend::windows::ensure_win_event_watcher()
    }
    #[cfg(target_os = "linux")]
    {
        crate::backend::linux_events::ensure_atspi_event_watcher()
    }
    #[cfg(not(any(target_os = "windows", target_os = "linux")))]
    {
        false
    }
}

/// Snapshots the target PID's accessibility event count right *before* running a UI action.
/// Returns `None` if `enabled == false`, `pid == 0`, or the platform watcher is unavailable.
pub fn snapshot_baseline(pid: u32, enabled: bool) -> Option<EventBaseline> {
    if !enabled || pid == 0 {
        return None;
    }
    if !ensure_platform_watcher() {
        return None;
    }
    let h = hub();
    Some(EventBaseline {
        pid,
        before: h.activity(pid),
        captured_at: Instant::now(),
    })
}

/// Returns the current event count for `pid` (starting the watcher if enabled).
pub fn current_event_count(pid: u32, enabled: bool) -> Option<u64> {
    if !enabled || pid == 0 {
        return None;
    }
    if !ensure_platform_watcher() {
        return None;
    }
    Some(hub().activity(pid).events)
}

/// Returns `true` if `pid` has been detected as silent (no accessibility events emitted).
pub fn is_pid_silent(pid: u32) -> bool {
    pid == 0 || hub().is_silent(pid)
}

/// Waits asynchronously until the target PID finishes emitting accessibility events (goes quiet),
/// hits `NoReaction`, or reaches `max_limit`.
///
/// If the PID is already cached as silent, returns `Reason::Fallback` immediately with zero sleep.
pub async fn wait_settle_async(baseline: EventBaseline, max_limit: Duration) -> Outcome {
    let h = hub();
    h.touch();
    let Some(rules) = h.rules_for(baseline.pid, max_limit) else {
        return Outcome {
            reason: Reason::Fallback,
            after: Duration::ZERO,
            first_event: None,
            longest_gap: Duration::ZERO,
            events: 0,
        };
    };

    let mut settle = Settle::begin(baseline.captured_at, baseline.before, rules);
    loop {
        let notified = h.notify.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        let activity = h.activity(baseline.pid);
        match settle.poll(Instant::now(), activity) {
            Poll::Done(outcome) => {
                h.observe(baseline.pid, &outcome);
                return outcome;
            }
            Poll::WaitUntil(next) => {
                let now = Instant::now();
                let wait = next.saturating_duration_since(now);
                if wait.is_zero() {
                    continue;
                }
                tokio::select! {
                    biased;
                    _ = &mut notified => {}
                    _ = tokio::time::sleep(wait) => {}
                }
            }
        }
    }
}

/// Waits up to `timeout` for at least one new accessibility event from `pid` beyond `since_events`.
/// Returns `true` if a new event arrived before `timeout`, `false` if the timeout elapsed.
pub async fn wait_for_event_or_timeout(pid: u32, since_events: u64, timeout: Duration) -> bool {
    if pid == 0 || timeout.is_zero() {
        return false;
    }
    let h = hub();
    h.touch();
    let deadline = Instant::now() + timeout;
    loop {
        let notified = h.notify.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        if h.activity(pid).events > since_events {
            return true;
        }
        let rem = deadline.saturating_duration_since(Instant::now());
        if rem.is_zero() {
            return false;
        }
        tokio::select! {
            biased;
            _ = &mut notified => {}
            _ = tokio::time::sleep(rem) => return h.activity(pid).events > since_events,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settle_completes_quiet_after_event_burst() {
        let t0 = Instant::now();
        let rules = Rules {
            reaction: Duration::from_millis(90),
            quiet: Duration::from_millis(30),
            limit: Duration::from_millis(500),
        };
        let mut s = Settle::begin(t0, Activity { events: 10, last: None }, rules);

        // Before any event arrives, wait until reaction deadline.
        let p0 = s.poll(t0 + Duration::from_millis(5), Activity { events: 10, last: None });
        assert_eq!(p0, Poll::WaitUntil(t0 + Duration::from_millis(90)));

        // Event arrives at +12 ms -> wait until +42 ms (12 + 30 quiet).
        let e1 = Activity {
            events: 11,
            last: Some(t0 + Duration::from_millis(12)),
        };
        assert_eq!(
            s.poll(t0 + Duration::from_millis(13), e1),
            Poll::WaitUntil(t0 + Duration::from_millis(42))
        );
        assert!(s.heard());

        // Second event at +22 ms -> wait until +52 ms.
        let e2 = Activity {
            events: 12,
            last: Some(t0 + Duration::from_millis(22)),
        };
        assert_eq!(
            s.poll(t0 + Duration::from_millis(23), e2),
            Poll::WaitUntil(t0 + Duration::from_millis(52))
        );

        // At +52 ms with no further events -> Quiet!
        match s.poll(t0 + Duration::from_millis(52), e2) {
            Poll::Done(out) => {
                assert_eq!(out.reason, Reason::Quiet);
                assert_eq!(out.events, 2);
                assert_eq!(out.first_event, Some(Duration::from_millis(12)));
                assert_eq!(out.longest_gap, Duration::from_millis(10));
            }
            other => panic!("expected Done(Quiet), got {other:?}"),
        }
    }

    #[test]
    fn settle_declares_no_reaction_on_silent_app() {
        let t0 = Instant::now();
        let rules = Rules {
            reaction: Duration::from_millis(80),
            quiet: Duration::from_millis(30),
            limit: Duration::from_millis(500),
        };
        let mut s = Settle::begin(t0, Activity::default(), rules);
        match s.poll(t0 + Duration::from_millis(80), Activity::default()) {
            Poll::Done(out) => {
                assert_eq!(out.reason, Reason::NoReaction);
                assert_eq!(out.events, 0);
            }
            other => panic!("expected Done(NoReaction), got {other:?}"),
        }
    }

    #[test]
    fn settle_caps_at_limit_when_events_never_stop() {
        let t0 = Instant::now();
        let rules = Rules {
            reaction: Duration::from_millis(80),
            quiet: Duration::from_millis(30),
            limit: Duration::from_millis(100),
        };
        let mut s = Settle::begin(t0, Activity::default(), rules);
        let _ = s.poll(
            t0 + Duration::from_millis(90),
            Activity {
                events: 1,
                last: Some(t0 + Duration::from_millis(90)),
            },
        );
        match s.poll(
            t0 + Duration::from_millis(100),
            Activity {
                events: 2,
                last: Some(t0 + Duration::from_millis(100)),
            },
        ) {
            Poll::Done(out) => assert_eq!(out.reason, Reason::Limit),
            other => panic!("expected Done(Limit), got {other:?}"),
        }
    }

    #[test]
    fn recent_suppresses_steady_noise_but_allows_bursts() {
        let mut r = Recent::default();
        // Rapid burst within 2 seconds is allowed.
        assert!(!r.noisy(10));
        assert!(!r.noisy(10));
        assert!(!r.noisy(11));
        // Steady ticking across 3 of 4 seconds is muted.
        let mut clock = Recent::default();
        assert!(!clock.noisy(1));
        assert!(!clock.noisy(2));
        assert!(clock.noisy(3));
        assert!(clock.noisy(4));
        // After going quiet, a fresh burst counts again.
        assert!(!clock.noisy(12));
    }

    #[test]
    fn pace_marks_silent_after_two_no_reactions_and_recovers_on_event() {
        let now = Instant::now();
        let mut pace = Pace::new(now);
        assert!(!pace.is_silent());
        let no_react = Outcome {
            reason: Reason::NoReaction,
            after: Duration::from_millis(95),
            first_event: None,
            longest_gap: Duration::ZERO,
            events: 0,
        };
        pace.observe(&no_react, now);
        assert!(!pace.is_silent());
        pace.observe(&no_react, now);
        assert!(pace.is_silent());

        // Event wakes it back up.
        pace.clear_silent(now);
        assert!(!pace.is_silent());

        // Fast native app shrinks quiet/reaction toward lower bounds.
        let fast = Outcome {
            reason: Reason::Quiet,
            after: Duration::from_millis(26),
            first_event: Some(Duration::from_millis(4)),
            longest_gap: Duration::from_millis(2),
            events: 2,
        };
        for _ in 0..5 {
            pace.observe(&fast, now);
        }
        let r = pace.rules(Duration::from_millis(650));
        assert!(r.reaction <= Duration::from_millis(60));
        assert!(r.quiet <= Duration::from_millis(28));
    }

    #[tokio::test]
    async fn wait_for_event_wakes_immediately_when_event_recorded() {
        let pid = 999_991;
        clear_cache();
        let before = hub().activity(pid).events;
        let handle = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(15)).await;
            record_platform_event(pid);
        });
        let t0 = Instant::now();
        let woke = wait_for_event_or_timeout(pid, before, Duration::from_millis(500)).await;
        let _ = handle.await;
        assert!(woke);
        assert!(
            t0.elapsed() < Duration::from_millis(250),
            "should wake promptly on event, took {:?}",
            t0.elapsed()
        );
    }

    #[test]
    fn env_kill_switch_disables_event_settle_in_config() {
        let mut env = std::collections::BTreeMap::new();
        assert!(crate::backend::DesktopConfig::from_env_map(&env).event_settle);
        env.insert("WAYSTONE_DESKTOP_EVENT_SETTLE".into(), "0".into());
        assert!(!crate::backend::DesktopConfig::from_env_map(&env).event_settle);
        assert!(snapshot_baseline(1234, false).is_none());
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn windows_win_event_watcher_starts_cleanly() {
        assert!(crate::backend::windows::ensure_win_event_watcher());
        let b = snapshot_baseline(12345, true);
        assert!(b.is_some());
    }
}
