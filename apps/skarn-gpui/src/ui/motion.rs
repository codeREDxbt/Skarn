//! Zero-dependency critically damped spring motion engine and rolling frame telemetry.
//!
//! Tuned strictly for Skarn's Studio v3 Dieter Rams instrument aesthetic:
//! - Exact analytical critically damped integration (`zeta = 1.0`, strictly zero overshoot).
//! - Velocity-preserving mid-flight retargeting so rapid toggles never snap or restart awkwardly.
//! - Clamped integration `dt` (`0.001..=0.050` s) so tab-outs or GC pauses never destabilize physics.
//! - Strict `is_settled()` rest guarantee: callers schedule `window.request_animation_frame()`
//!   only while unsettled (0% idle GPU/CPU draw).
//! - Full `reduce_motion` compliance: snaps instantaneously to `target` with `velocity = 0.0`.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;
#[cfg(test)]
use std::time::Instant;

/// Minimum integration timestep (seconds) to keep analytical decay well-conditioned.
pub const MIN_DT_SECS: f32 = 0.001;
/// Maximum integration timestep (seconds) so tab-outs or pauses never explode motion.
pub const MAX_DT_SECS: f32 = 0.050;
/// 120 FPS frame budget in milliseconds (`1000.0 / 120.0`).
pub const FRAME_BUDGET_120HZ_MS: f32 = 8.33;
/// Maximum rolling frame delta samples kept by [`FrameTimingTracker`].
const MAX_FRAME_SAMPLES: usize = 120;
/// Gaps above this threshold represent idle waits rather than active frame time.
const MAX_ACTIVE_FRAME_DT_MS: f32 = 250.0;

/// Ease-out cubic curve (`0.0 -> 1.0` with brisk departure and calm arrival).
#[inline]
pub fn ease_out_cubic(t: f32) -> f32 {
    let clamped = t.clamp(0.0, 1.0);
    let inv = 1.0 - clamped;
    1.0 - inv * inv * inv
}

/// Critically damped spring parameters (`damping = 2.0 * sqrt(stiffness)`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SpringConfig {
    /// Natural angular frequency squared (`omega^2`).
    pub stiffness: f32,
    /// Critical damping coefficient (`2.0 * omega`).
    pub damping: f32,
    /// Position tolerance below which the spring may snap to `target`.
    pub pos_eps: f32,
    /// Velocity tolerance below which the spring may snap to rest.
    pub vel_eps: f32,
}

impl SpringConfig {
    /// Fast instrument snap (~120–135ms settle) for popovers, tab indicators, and chevrons.
    /// `omega = 68.0 rad/s` -> `stiffness = 4624.0`, `damping = 136.0`.
    pub const SNAPPY: Self = Self {
        stiffness: 4624.0,
        damping: 136.0,
        pos_eps: 0.002,
        vel_eps: 0.15,
    };

    /// Calm panel width transition (~195–220ms settle) for Sidebar and Right Inspector.
    /// `omega = 46.0 rad/s` -> `stiffness = 2116.0`, `damping = 92.0`.
    pub const PANEL: Self = Self {
        stiffness: 2116.0,
        damping: 92.0,
        pos_eps: 0.35,
        vel_eps: 15.0,
    };

    /// Discrete mouse-wheel impulse damping (~125–145ms settle).
    /// `omega = 56.0 rad/s` -> `stiffness = 3136.0`, `damping = 112.0`.
    pub const SCROLL: Self = Self {
        stiffness: 3136.0,
        damping: 112.0,
        pos_eps: 0.25,
        vel_eps: 12.0,
    };

    /// Natural angular frequency `omega` in radians/sec.
    #[inline]
    pub fn omega(self) -> f32 {
        self.stiffness.max(1e-4).sqrt()
    }
}

/// Critically damped scalar spring state with exact closed-form stepping.
#[derive(Clone, Copy, Debug)]
pub struct SpringValue {
    pub value: f32,
    pub target: f32,
    pub velocity: f32,
    pub config: SpringConfig,
    #[cfg(test)]
    last_tick: Option<Instant>,
}

impl SpringValue {
    /// Construct a settled spring starting at `initial`.
    pub const fn new(initial: f32, config: SpringConfig) -> Self {
        Self {
            value: initial,
            target: initial,
            velocity: 0.0,
            config,
            #[cfg(test)]
            last_tick: None,
        }
    }

    /// Snap value and target immediately with zero velocity and clear the tick clock.
    pub fn snap_to(&mut self, value: f32) {
        self.value = value;
        self.target = value;
        self.velocity = 0.0;
        #[cfg(test)]
        {
            self.last_tick = None;
        }
    }

    /// Update the target while preserving current velocity for smooth mid-flight retargeting.
    /// Snaps instantaneously with `velocity = 0.0` when `reduce_motion` is enabled.
    pub fn set_target(&mut self, target: f32, reduce_motion: bool) {
        if !target.is_finite() {
            return;
        }
        if reduce_motion {
            self.snap_to(target);
            return;
        }
        if (self.target - target).abs() <= f32::EPSILON {
            return;
        }
        self.target = target;
        // A sub-pixel retarget may settle before the first frame has a delta.
        if self.is_settled() {
            self.snap_to(target);
        }
    }

    /// Returns `true` when position and velocity are both within epsilon of rest.
    #[inline]
    pub fn is_settled(&self) -> bool {
        (self.value - self.target).abs() < self.config.pos_eps
            && self.velocity.abs() < self.config.vel_eps
    }

    /// Advance the spring using a monotonic [`Instant`] timestamp.
    /// Returns `true` strictly while the spring remains unsettled.
    #[cfg(test)]
    pub fn step(&mut self, now: Instant) -> bool {
        if self.is_settled() {
            self.snap_to(self.target);
            return false;
        }
        let Some(prev) = self.last_tick.replace(now) else {
            return true;
        };
        let elapsed = now.saturating_duration_since(prev).as_secs_f32();
        if elapsed <= 0.0 {
            return true;
        }
        self.step_dt(elapsed)
    }

    /// Advance the spring by an explicit synthetic delta `dt_secs` (clamped to `0.001..=0.050` s).
    /// Returns `true` strictly while the spring remains unsettled.
    pub fn step_dt(&mut self, dt_secs: f32) -> bool {
        if self.is_settled() {
            self.snap_to(self.target);
            return false;
        }
        if !dt_secs.is_finite() || dt_secs <= 0.0 {
            return true;
        }
        let dt = dt_secs.clamp(MIN_DT_SECS, MAX_DT_SECS);
        let omega = self.config.omega();
        let x0 = self.value - self.target;
        let v0 = self.velocity;

        // Exact analytical solution for a critically damped harmonic oscillator (zeta = 1.0):
        //   x(t) = (x0 + (v0 + w * x0) * t) * e^(-w * t)
        //   v(t) = (v0 - w * (v0 + w * x0) * t) * e^(-w * t)
        // Unconditionally stable for every dt > 0, zero overshoot for monotonic starts.
        let exp = (-omega * dt).exp();
        let c1 = v0 + omega * x0;
        let next_x = (x0 + c1 * dt) * exp;
        let next_v = (v0 - omega * c1 * dt) * exp;

        self.value = self.target + next_x;
        self.velocity = next_v;

        if self.is_settled() {
            self.snap_to(self.target);
            false
        } else {
            true
        }
    }
}

/// Rolling frame-time sample tracker (pure Rust, zero allocations after warm-up).
#[derive(Clone, Debug)]
pub struct FrameTimingTracker {
    samples_ms: VecDeque<f32>,
    last_frame_secs: Option<f64>,
    last_sample_ms: f32,
}

impl Default for FrameTimingTracker {
    fn default() -> Self {
        Self::new()
    }
}

impl FrameTimingTracker {
    pub fn new() -> Self {
        Self {
            samples_ms: VecDeque::with_capacity(MAX_FRAME_SAMPLES),
            last_frame_secs: None,
            last_sample_ms: 0.0,
        }
    }

    /// Record a rendered frame at monotonic timestamp `now_secs`.
    /// Idle pauses larger than 250ms reset the inter-frame gap instead of polluting `p99`.
    pub fn record_frame_secs(&mut self, now_secs: f64) {
        if let Some(prev) = self.last_frame_secs.replace(now_secs) {
            let dt_ms = ((now_secs - prev) * 1000.0) as f32;
            if dt_ms.is_finite() && dt_ms > 0.0 && dt_ms <= MAX_ACTIVE_FRAME_DT_MS {
                self.record_dt_ms(dt_ms);
            }
        }
    }

    /// Record an explicit frame delta in milliseconds.
    pub fn record_dt_ms(&mut self, dt_ms: f32) {
        if !dt_ms.is_finite() || dt_ms <= 0.0 {
            return;
        }
        let clamped = dt_ms.min(MAX_ACTIVE_FRAME_DT_MS);
        self.last_sample_ms = clamped;
        if self.samples_ms.len() >= MAX_FRAME_SAMPLES {
            self.samples_ms.pop_front();
        }
        self.samples_ms.push_back(clamped);
    }

    pub fn avg_ms(&self) -> f32 {
        if self.samples_ms.is_empty() {
            return 0.0;
        }
        let sum: f32 = self.samples_ms.iter().copied().sum();
        sum / self.samples_ms.len() as f32
    }

    pub fn p99_ms(&self) -> f32 {
        if self.samples_ms.is_empty() {
            return 0.0;
        }
        let mut sorted: Vec<f32> = self.samples_ms.iter().copied().collect();
        sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let idx = (((sorted.len() as f32) * 0.99).ceil() as usize)
            .saturating_sub(1)
            .min(sorted.len() - 1);
        sorted[idx]
    }

    pub fn sample_count(&self) -> usize {
        self.samples_ms.len()
    }
}

/// Snapshot read by the opt-in Frame-Time Diagnostic HUD.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct FrameTelemetrySnapshot {
    pub avg_ms: f32,
    pub p99_ms: f32,
    pub active_animations: usize,
    pub sample_count: usize,
}

/// Shared lock-light telemetry hub owned by `RuntimeBridge`.
/// Updating counters never invokes `cx.notify()`, keeping zero idle overhead.
pub struct FrameTelemetry {
    tracker: Mutex<FrameTimingTracker>,
    active_transcript: AtomicUsize,
    active_inspector: AtomicUsize,
    active_todo_pulse: AtomicUsize,
    active_shell: AtomicUsize,
    active_composer: AtomicUsize,
}

impl Default for FrameTelemetry {
    fn default() -> Self {
        Self::new()
    }
}

impl FrameTelemetry {
    pub fn new() -> Self {
        Self {
            tracker: Mutex::new(FrameTimingTracker::new()),
            active_transcript: AtomicUsize::new(0),
            active_inspector: AtomicUsize::new(0),
            active_todo_pulse: AtomicUsize::new(0),
            active_shell: AtomicUsize::new(0),
            active_composer: AtomicUsize::new(0),
        }
    }

    pub fn record_frame_secs(&self, now_secs: f64) {
        if let Ok(mut guard) = self.tracker.lock() {
            guard.record_frame_secs(now_secs);
        }
    }

    pub fn set_transcript_active(&self, count: usize) {
        self.active_transcript.store(count, Ordering::Relaxed);
    }

    pub fn set_inspector_active(&self, count: usize) {
        self.active_inspector.store(count, Ordering::Relaxed);
    }

    pub fn set_todo_pulse_active(&self, count: usize) {
        self.active_todo_pulse.store(count, Ordering::Relaxed);
    }

    pub fn set_shell_active(&self, count: usize) {
        self.active_shell.store(count, Ordering::Relaxed);
    }

    pub fn set_composer_active(&self, count: usize) {
        self.active_composer.store(count, Ordering::Relaxed);
    }

    pub fn active_animations(&self) -> usize {
        self.active_transcript.load(Ordering::Relaxed)
            + self.active_inspector.load(Ordering::Relaxed)
            + self.active_todo_pulse.load(Ordering::Relaxed)
            + self.active_shell.load(Ordering::Relaxed)
            + self.active_composer.load(Ordering::Relaxed)
    }

    pub fn snapshot(&self) -> FrameTelemetrySnapshot {
        let (avg_ms, p99_ms, sample_count) = self
            .tracker
            .lock()
            .map(|t| (t.avg_ms(), t.p99_ms(), t.sample_count()))
            .unwrap_or((0.0, 0.0, 0));
        FrameTelemetrySnapshot {
            avg_ms,
            p99_ms,
            active_animations: self.active_animations(),
            sample_count,
        }
    }
}

type ElapsedFn = Box<dyn FnOnce(&gpui::BackgroundExecutor) -> f32>;

/// Monotonic tick clock driven by `gpui::BackgroundExecutor::now()`.
/// Works seamlessly with both production wall time and GPUI's mockable test clock
/// without naming private scheduler types or adding any Cargo dependency.
#[derive(Default)]
pub struct FrameTickClock {
    elapsed_since_last: Option<ElapsedFn>,
}

impl FrameTickClock {
    pub const fn new() -> Self {
        Self {
            elapsed_since_last: None,
        }
    }

    /// Return elapsed seconds since the previous tick (0.0 on first tick or after `reset()`).
    pub fn tick(&mut self, exec: &gpui::BackgroundExecutor) -> f32 {
        let now = exec.now();
        let prev = self.elapsed_since_last.replace(Box::new(move |ex| {
            ex.now().duration_since(now).as_secs_f32()
        }));
        prev.map_or(0.0, |f| f(exec))
    }

    /// Clear the stored timestamp so the next motion start begins with `dt = 0.0`.
    pub fn reset(&mut self) {
        self.elapsed_since_last = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settled_retarget_snaps_before_the_first_frame() {
        let mut spring = SpringValue::new(320.0, SpringConfig::PANEL);
        spring.velocity = 0.5;
        spring.set_target(320.125, false);
        assert_eq!(spring.value, spring.target);
        assert_eq!(spring.velocity, 0.0);
        assert!(!spring.step_dt(0.0));
    }

    #[test]
    fn spring_settles_without_overshoot_preserves_velocity_and_snaps_on_reduce_motion() {
        // 1. All presets settle strictly monotonically without overshoot from rest.
        for (name, cfg, target, max_secs) in [
            ("SNAPPY", SpringConfig::SNAPPY, 1.0_f32, 0.16_f32),
            ("PANEL", SpringConfig::PANEL, 420.0_f32, 0.28_f32),
            ("SCROLL", SpringConfig::SCROLL, 60.0_f32, 0.20_f32),
        ] {
            let mut s = SpringValue::new(0.0, cfg);
            s.set_target(target, false);
            assert!(!s.is_settled(), "{name} should be unsettled after retarget");

            let dt = 1.0 / 120.0;
            let mut prev = s.value;
            let mut elapsed = 0.0_f32;
            let mut still_running = true;
            while still_running && elapsed < 1.0 {
                still_running = s.step_dt(dt);
                elapsed += dt;
                assert!(
                    s.value <= target + 1e-4,
                    "{name} overshot target {target}: got {} at {elapsed:.3}s",
                    s.value
                );
                assert!(
                    s.value + 1e-5 >= prev,
                    "{name} moved backwards: prev={prev} cur={} at {elapsed:.3}s",
                    s.value
                );
                prev = s.value;
            }
            assert!(!still_running, "{name} failed to settle within 1.0s");
            assert!(
                elapsed <= max_secs,
                "{name} settled too slowly: {elapsed:.3}s > {max_secs:.3}s"
            );
            assert_eq!(s.value, target, "{name} must snap exactly to target");
            assert_eq!(s.velocity, 0.0, "{name} must settle at zero velocity");
            assert!(s.is_settled());
        }

        // 2. Mid-flight retargeting preserves velocity (zero snap or restart).
        let mut s = SpringValue::new(0.0, SpringConfig::PANEL);
        s.set_target(400.0, false);
        for _ in 0..4 {
            assert!(s.step_dt(1.0 / 120.0));
        }
        let vel_before = s.velocity;
        let val_before = s.value;
        assert!(vel_before > 50.0, "expected brisk mid-flight velocity");
        s.set_target(100.0, false);
        assert_eq!(
            s.value, val_before,
            "retarget must preserve current position"
        );
        assert_eq!(
            s.velocity, vel_before,
            "retarget must preserve current velocity"
        );
        // Settles cleanly at new target 100.0 without NaN or divergence.
        let mut settled = false;
        for _ in 0..240 {
            if !s.step_dt(1.0 / 120.0) {
                settled = true;
                break;
            }
        }
        assert!(settled && s.value == 100.0 && s.velocity == 0.0);

        // 3. Large-dt stability (clamped to MAX_DT_SECS = 0.050s).
        let mut clamped_test = SpringValue::new(0.0, SpringConfig::PANEL);
        clamped_test.set_target(260.0, false);
        assert!(clamped_test.step_dt(5.0)); // Huge tab-out pause
        let mut ref_test = SpringValue::new(0.0, SpringConfig::PANEL);
        ref_test.set_target(260.0, false);
        assert!(ref_test.step_dt(MAX_DT_SECS));
        assert!((clamped_test.value - ref_test.value).abs() < 1e-4);
        assert!((clamped_test.velocity - ref_test.velocity).abs() < 1e-4);
        assert!(clamped_test.value.is_finite() && clamped_test.value > 0.0);

        // 4. reduce_motion snaps instantaneously with zero velocity and idle state.
        let mut rm = SpringValue::new(10.0, SpringConfig::SNAPPY);
        rm.set_target(250.0, true);
        assert_eq!(rm.value, 250.0);
        assert_eq!(rm.target, 250.0);
        assert_eq!(rm.velocity, 0.0);
        assert!(rm.is_settled());
        assert!(!rm.step(Instant::now()));

        // 5. Rolling frame timing tracker skips idle gaps and computes avg/p99.
        let mut tracker = FrameTimingTracker::new();
        tracker.record_frame_secs(1.000);
        tracker.record_frame_secs(1.008); // 8ms
        tracker.record_frame_secs(1.016); // 8ms
        tracker.record_frame_secs(5.000); // idle gap -> ignored
        tracker.record_frame_secs(5.012); // 12ms
        assert_eq!(tracker.sample_count(), 3);
        assert!((tracker.avg_ms() - (28.0 / 3.0)).abs() < 0.05);
        assert!((tracker.p99_ms() - 12.0).abs() < 0.05);
    }
}
