//! Zero-overhead opt-in 120 FPS performance logger gated behind `SKARN_PERF_LOG=1`.
//!
//! When `SKARN_PERF_LOG` is unset or not `1`/`true`, every entry point reduces to a
//! single relaxed `OnceLock<bool>` branch (zero allocations, zero timers, zero locks,
//! zero threads). When enabled, logs a compact 1-second summary to stderr covering:
//! - Total window `render()` calls/sec and per-view `render()` counts
//! - `RuntimeBridge::notify()` counts/sec broken down by trigger
//! - `p50` / `p95` / `max` wall-clock render duration (microseconds) for
//!   `MainView`, `ComposerView`, `TranscriptView`, and `SidebarView`
//! - `FrameTelemetry::active_animations()` count

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::{Duration, Instant};

use crate::ui::motion::FrameTelemetry;
use crate::ui::motion::FRAME_BUDGET_120HZ_MS;

/// Tracked GPUI view render counters.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(usize)]
pub enum PerfView {
    Main = 0,
    Titlebar = 1,
    Sidebar = 2,
    Composer = 3,
    Transcript = 4,
    InspectorPane = 5,
    SettingsModal = 6,
    EditorWindow = 7,
}

impl PerfView {
    pub const COUNT: usize = 8;

    const fn name(self) -> &'static str {
        match self {
            Self::Main => "MainView",
            Self::Titlebar => "TitlebarView",
            Self::Sidebar => "SidebarView",
            Self::Composer => "ComposerView",
            Self::Transcript => "TranscriptView",
            Self::InspectorPane => "InspectorPaneView",
            Self::SettingsModal => "SettingsModalView",
            Self::EditorWindow => "EditorWindowView",
        }
    }

    const fn timed_slot(self) -> Option<usize> {
        match self {
            Self::Main => Some(0),
            Self::Composer => Some(1),
            Self::Transcript => Some(2),
            Self::Sidebar => Some(3),
            _ => None,
        }
    }
}

/// Categorized `RuntimeBridge::notify()` triggers.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(usize)]
pub enum NotifyTrigger {
    StreamFlush = 0,
    TurnTimer = 1,
    Toast = 2,
    Events = 3,
    Terminal = 4,
    UiAction = 5,
    Other = 6,
}

impl NotifyTrigger {
    pub const COUNT: usize = 7;

    const fn name(self) -> &'static str {
        match self {
            Self::StreamFlush => "stream_flush",
            Self::TurnTimer => "turn_timer",
            Self::Toast => "toast",
            Self::Events => "events",
            Self::Terminal => "terminal",
            Self::UiAction => "ui_action",
            Self::Other => "other",
        }
    }
}

const TIMED_VIEW_COUNT: usize = 4;
const MAX_SAMPLES_PER_WINDOW: usize = 4096;

/// Point-in-time snapshot of one reporting interval (also usable by tests).
#[derive(Clone, Debug, Default)]
pub struct PerfSnapshot {
    pub view_counts: [u64; PerfView::COUNT],
    pub notify_counts: [u64; NotifyTrigger::COUNT],
    pub timings_us: [(u64, u64, u64, usize); TIMED_VIEW_COUNT],
    pub active_animations: usize,
}

struct PerfState {
    view_counts: [AtomicU64; PerfView::COUNT],
    notify_counts: [AtomicU64; NotifyTrigger::COUNT],
    samples_us: [Mutex<Vec<u64>>; TIMED_VIEW_COUNT],
    telemetry: Mutex<Option<Weak<FrameTelemetry>>>,
    reporter_started: AtomicBool,
}

impl PerfState {
    const fn new() -> Self {
        Self {
            view_counts: [const { AtomicU64::new(0) }; PerfView::COUNT],
            notify_counts: [const { AtomicU64::new(0) }; NotifyTrigger::COUNT],
            samples_us: [const { Mutex::new(Vec::new()) }; TIMED_VIEW_COUNT],
            telemetry: Mutex::new(None),
            reporter_started: AtomicBool::new(false),
        }
    }
}

static STATE: PerfState = PerfState::new();
static ENABLED: OnceLock<bool> = OnceLock::new();

#[inline]
pub fn is_enabled() -> bool {
    *ENABLED.get_or_init(|| {
        std::env::var_os("SKARN_PERF_LOG")
            .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"))
    })
}

/// Register the active `FrameTelemetry` handle so the 1s reporter prints live animation counts.
pub fn register_telemetry(telemetry: &Arc<FrameTelemetry>) {
    if !is_enabled() {
        return;
    }
    if let Ok(mut guard) = STATE.telemetry.lock() {
        *guard = Some(Arc::downgrade(telemetry));
    }
    ensure_reporter_thread();
}

fn ensure_reporter_thread() {
    if STATE
        .reporter_started
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_ok()
    {
        let _ = std::thread::Builder::new()
            .name("skarn-perf-log".to_string())
            .spawn(|| loop {
                std::thread::sleep(Duration::from_secs(1));
                let snap = take_snapshot();
                eprintln!("{}", format_snapshot(&snap));
            });
    }
}

/// RAII scope recording a single `Render::render()` call count and optional duration.
pub struct RenderScope {
    view: PerfView,
    started_at: Option<Instant>,
}

impl Drop for RenderScope {
    fn drop(&mut self) {
        let Some(start) = self.started_at else {
            return;
        };
        let Some(slot) = self.view.timed_slot() else {
            return;
        };
        let elapsed_us = start.elapsed().as_micros() as u64;
        if let Ok(mut buf) = STATE.samples_us[slot].lock() {
            if buf.len() < MAX_SAMPLES_PER_WINDOW {
                buf.push(elapsed_us);
            }
        }
    }
}

/// Start measuring one `render()` call. Returns `None` immediately when disabled.
#[inline]
pub fn render_scope(view: PerfView) -> Option<RenderScope> {
    if !is_enabled() {
        return None;
    }
    STATE.view_counts[view as usize].fetch_add(1, Ordering::Relaxed);
    let started_at = view.timed_slot().map(|_| Instant::now());
    Some(RenderScope { view, started_at })
}

/// Record one `RuntimeBridge::notify()` emission with its trigger category.
#[inline]
pub fn record_bridge_notify(trigger: NotifyTrigger) {
    if !is_enabled() {
        return;
    }
    STATE.notify_counts[trigger as usize].fetch_add(1, Ordering::Relaxed);
}

fn percentiles_us(samples: &mut [u64]) -> (u64, u64, u64, usize) {
    if samples.is_empty() {
        return (0, 0, 0, 0);
    }
    samples.sort_unstable();
    let n = samples.len();
    let pick = |pct: f64| -> u64 {
        let idx = ((n as f64 * pct).ceil() as usize)
            .saturating_sub(1)
            .min(n - 1);
        samples[idx]
    };
    (pick(0.50), pick(0.95), samples[n - 1], n)
}

/// Drain counters and return a snapshot of the elapsed window.
pub fn take_snapshot() -> PerfSnapshot {
    let mut view_counts = [0u64; PerfView::COUNT];
    for (i, c) in STATE.view_counts.iter().enumerate() {
        view_counts[i] = c.swap(0, Ordering::Relaxed);
    }
    let mut notify_counts = [0u64; NotifyTrigger::COUNT];
    for (i, c) in STATE.notify_counts.iter().enumerate() {
        notify_counts[i] = c.swap(0, Ordering::Relaxed);
    }
    let mut timings_us = [(0u64, 0u64, 0u64, 0usize); TIMED_VIEW_COUNT];
    for (i, slot) in STATE.samples_us.iter().enumerate() {
        if let Ok(mut buf) = slot.lock() {
            let mut local = std::mem::take(&mut *buf);
            timings_us[i] = percentiles_us(&mut local);
        }
    }
    let active_animations = STATE
        .telemetry
        .lock()
        .ok()
        .and_then(|g| g.as_ref().and_then(Weak::upgrade))
        .map(|t| t.active_animations())
        .unwrap_or(0);
    PerfSnapshot {
        view_counts,
        notify_counts,
        timings_us,
        active_animations,
    }
}

/// Format a compact single-line 1s telemetry report.
pub fn format_snapshot(snap: &PerfSnapshot) -> String {
    let total_renders: u64 = snap.view_counts.iter().sum();
    let total_notifies: u64 = snap.notify_counts.iter().sum();
    let views: Vec<String> = [
        PerfView::Main,
        PerfView::Titlebar,
        PerfView::Sidebar,
        PerfView::Composer,
        PerfView::Transcript,
        PerfView::InspectorPane,
        PerfView::SettingsModal,
        PerfView::EditorWindow,
    ]
    .iter()
    .map(|v| format!("{}={}", v.name(), snap.view_counts[*v as usize]))
    .collect();
    let notifies: Vec<String> = [
        NotifyTrigger::StreamFlush,
        NotifyTrigger::TurnTimer,
        NotifyTrigger::Toast,
        NotifyTrigger::Events,
        NotifyTrigger::Terminal,
        NotifyTrigger::UiAction,
        NotifyTrigger::Other,
    ]
    .iter()
    .filter(|t| snap.notify_counts[**t as usize] > 0)
    .map(|t| format!("{}={}", t.name(), snap.notify_counts[*t as usize]))
    .collect();
    let notify_breakdown = if notifies.is_empty() {
        "none".to_string()
    } else {
        notifies.join(",")
    };
    let timed_labels = ["MainView", "ComposerView", "TranscriptView", "SidebarView"];
    let timings: Vec<String> = timed_labels
        .iter()
        .enumerate()
        .filter(|(i, _)| snap.timings_us[*i].3 > 0)
        .map(|(i, name)| {
            let (p50, p95, max, _) = snap.timings_us[i];
            format!("{name}({p50}/{p95}/{max}us)")
        })
        .collect();
    let timing_str = if timings.is_empty() {
        "none".to_string()
    } else {
        timings.join(" ")
    };
    format!(
        "[SKARN_PERF] budget<={FRAME_BUDGET_120HZ_MS:.2}ms renders={total_renders}/s [{}] notifies={total_notifies}/s ({notify_breakdown}) p50/p95/max=[{timing_str}] active_anims={}",
        views.join(" "),
        snap.active_animations
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percentiles_and_format_snapshot_report_expected_fields() {
        let mut raw = vec![900, 100, 500, 300, 700, 200, 400, 600, 800, 1000];
        let (p50, p95, max, count) = percentiles_us(&mut raw);
        assert_eq!(count, 10);
        assert_eq!(p50, 500);
        assert_eq!(p95, 1000);
        assert_eq!(max, 1000);

        let snap = PerfSnapshot {
            view_counts: [1, 2, 3, 4, 5, 6, 0, 0],
            notify_counts: [10, 1, 0, 2, 0, 0, 0],
            timings_us: [
                (100, 200, 300, 1),
                (0, 0, 0, 0),
                (50, 80, 90, 2),
                (0, 0, 0, 0),
            ],
            active_animations: 0,
        };
        let line = format_snapshot(&snap);
        assert!(line.contains("renders=21/s"));
        assert!(line.contains("notifies=13/s"));
        assert!(line.contains("stream_flush=10"));
        assert!(line.contains("MainView(100/200/300us)"));
        assert!(line.contains("active_anims=0"));
    }

    #[gpui::test]
    async fn measure_agents_window_hot_paths(cx: &mut gpui::TestAppContext) {
        use gpui::{px, size, AppContext, Bounds, VisualTestContext, WindowBounds, WindowOptions};
        use skarn_protocol::{
            AgentPhase, AgentStateDto, ChatDeltaDto, CoreInstanceId, EventEnvelope, FrontendEvent,
            MessageId, ModelCategoryDto, ModelDto, ReasoningCapabilityDto, RequestId,
            ToolCapabilityDto, ToolSupportStatusDto, TurnId, PROTOCOL_VERSION,
        };
        use skarn_runtime::{RuntimeEvent, SkarnRuntime};
        use std::sync::Arc;

        if !is_enabled() {
            return;
        }

        let dir = tempfile::tempdir().expect("tempdir");
        let ws = dir.path().join("ws");
        std::fs::create_dir_all(ws.join("src")).expect("mkdir src");
        std::fs::write(ws.join("src/main.rs"), "fn main() {}\n").expect("write main.rs");
        std::fs::write(ws.join("src/lib.rs"), "pub fn run() {}\n").expect("write lib.rs");
        let ws_path = ws.to_string_lossy().to_string();
        let runtime = Arc::new(SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));
        let bounds = Bounds {
            origin: gpui::point(px(0.0), px(0.0)),
            size: size(px(1240.0), px(820.0)),
        };

        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                crate::register_global_keybindings(cx);
                cx.open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(bounds)),
                        ..Default::default()
                    },
                    move |_, cx| {
                        let bridge = cx.new(|cx| {
                            crate::runtime_bridge::RuntimeBridge::with_runtime(runtime, false, cx)
                        });
                        bridge.update(cx, |b, cx| {
                            b.open_folder_at(ws_path.clone(), cx);
                            b.bootstrap.models = (0..120)
                                .map(|i| ModelDto {
                                    id: format!("openai/model-{i}"),
                                    display_name: format!("Model {i}"),
                                    available: true,
                                    tool_capability: ToolCapabilityDto::Unknown,
                                    tool_support_status: ToolSupportStatusDto::Unverified,
                                    model_category: ModelCategoryDto::Chat,
                                    context_window: Some(128_000),
                                    reasoning_capability: ReasoningCapabilityDto::default(),
                                    supports_vision: false,
                                })
                                .collect();
                            b.selected_model_id = Some("openai/model-0".to_string());
                            b.new_session(cx);
                        });
                        cx.new(|cx| crate::AgentsWindow::new(bridge, cx))
                    },
                )
            })
            .await
            .expect("open window");

        let mut vcx = VisualTestContext::from_window(window.into(), cx);
        let root = window.root(&mut vcx).expect("root");
        let bridge = root.read_with(&vcx, |w, _| w.bridge.clone());
        let sid = bridge.read_with(&vcx, |b, _| b.active_session_id.clone().expect("sid"));

        // Warm initial layout.
        vcx.run_until_parked();
        let _ = take_snapshot();

        // 1. Idle check
        let idle_snap = take_snapshot();
        eprintln!("[BENCH:IDLE] {}", format_snapshot(&idle_snap));

        // 2. Toast hover storm check
        let toast_id = vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                b.push_toast(crate::toasts::ToastTone::Info, "Perf toast", None, None, cx);
                b.toasts.items()[0].id
            })
        });
        vcx.run_until_parked();
        let _ = take_snapshot();
        for i in 0..10 {
            let hovered = i % 2 == 0;
            vcx.update(|_, cx| {
                bridge.update(cx, |b, cx| b.hover_toast(toast_id, hovered, cx));
            });
            vcx.run_until_parked();
        }
        let toast_snap = take_snapshot();
        eprintln!("[BENCH:TOAST_HOVER_X10] {}", format_snapshot(&toast_snap));
        vcx.update(|_, cx| bridge.update(cx, |b, cx| b.dismiss_toast(toast_id, cx)));
        vcx.run_until_parked();

        // 3. Streaming burst across multi-block markdown with file-path inline code spans
        let req_id = RequestId::new("req_perf").unwrap();
        let turn_id = TurnId::new("turn_perf").unwrap();
        let msg_id = MessageId::new("msg_perf").unwrap();
        let core_id = CoreInstanceId::new("core_perf").unwrap();

        let _ = take_snapshot();
        let mut seq = 1u64;
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                let _ = b.apply_runtime_events(
                    vec![RuntimeEvent::AgentStateChanged {
                        envelope: EventEnvelope {
                            protocol_version: PROTOCOL_VERSION,
                            workspace_id: None,
                            core_instance_id: core_id.clone(),
                            sequence: seq,
                            request_id: Some(req_id.clone()),
                            session_id: Some(sid.clone()),
                            payload: FrontendEvent::AgentStateChanged(AgentStateDto {
                                request_id: req_id.clone(),
                                session_id: sid.clone(),
                                turn_id: turn_id.clone(),
                                state: AgentPhase::Thinking,
                                tool_name: None,
                            }),
                        },
                    }],
                    cx,
                );
                cx.notify();
            });
        });
        seq += 1;
        vcx.run_until_parked();

        let chunks = [
            "Inspecting `src/main.rs` and `src/lib.rs` to find every hot path.\n\n",
            "## Findings\n\n",
            "1. Notice `src/main.rs` and `src/lib.rs` resolve paths repeatedly.\n",
            "2. Check `Cargo.toml` and `src/main.rs` for allocations.\n\n",
            "```rust\nfn fast() {\n    let x = 42;\n    println!(\"{x}\");\n}\n```\n\n",
        ];
        let mut text = String::new();
        for i in 0..40usize {
            let chunk = chunks[i % chunks.len()];
            text.push_str(chunk);
            vcx.update(|_, cx| {
                bridge.update(cx, |b, cx| {
                    let _ = b.apply_runtime_events(
                        vec![RuntimeEvent::TurnDelta {
                            envelope: EventEnvelope {
                                protocol_version: PROTOCOL_VERSION,
                                workspace_id: None,
                                core_instance_id: core_id.clone(),
                                sequence: seq,
                                request_id: Some(req_id.clone()),
                                session_id: Some(sid.clone()),
                                payload: FrontendEvent::ChatDelta(ChatDeltaDto {
                                    request_id: req_id.clone(),
                                    session_id: sid.clone(),
                                    turn_id: turn_id.clone(),
                                    message_id: msg_id.clone(),
                                    sequence: seq,
                                    text: chunk.to_string(),
                                }),
                            },
                        }],
                        cx,
                    );
                    b.flush_stream_deltas(cx);
                });
            });
            seq += 1;
            vcx.run_until_parked();
        }
        let stream_snap = take_snapshot();
        eprintln!("[BENCH:STREAM_X40] {}", format_snapshot(&stream_snap));
    }

    #[test]
    fn compute_scrollbar_thumb_pins_bottom_and_guards_unmeasured_dips() {
        let vp_h = 400.0;
        let (g1, m1) =
            crate::transcript::compute_scrollbar_thumb(vp_h, 400.0, 400.0, true, 0.0, 0.0);
        assert!(g1.show);
        assert_eq!(g1.fraction, 1.0);
        assert!((g1.top + g1.height - vp_h).abs() < 0.01);

        // Simulate `ListState::splice` resetting tail item to Unmeasured (0px dip).
        let (g2, m2) =
            crate::transcript::compute_scrollbar_thumb(vp_h, 180.0, 120.0, true, vp_h, m1);
        assert!(g2.show);
        assert_eq!(g2.fraction, 1.0);
        assert_eq!(m2, 400.0, "max_offset must not dip on provisional splice");
        assert_eq!(g2.height, g1.height, "thumb height must not flash larger");
        assert!((g2.top + g2.height - vp_h).abs() < 0.01);

        // Content grows past previous max -> thumb shrinks monotonically, stays at bottom.
        let (g3, m3) =
            crate::transcript::compute_scrollbar_thumb(vp_h, 600.0, 520.0, true, vp_h, m2);
        assert!(g3.show);
        assert_eq!(g3.fraction, 1.0);
        assert_eq!(m3, 600.0);
        assert!(g3.height < g2.height);
        assert!((g3.top + g3.height - vp_h).abs() < 0.01);

        // When user scrolls up (`live_follow == false`), real scroll offset applies.
        let (g4, _) =
            crate::transcript::compute_scrollbar_thumb(vp_h, 600.0, 300.0, false, vp_h, m3);
        assert!(g4.show);
        assert!((g4.fraction - 0.5).abs() < 0.001);
        assert!(g4.top + g4.height < vp_h);
    }

    #[gpui::test]
    async fn idle_views_brand_cache_toast_hover_and_terminal_seam_guards(
        cx: &mut gpui::TestAppContext,
    ) {
        use gpui::{px, size, AppContext, Bounds, VisualTestContext, WindowBounds, WindowOptions};
        use skarn_runtime::SkarnRuntime;
        use std::sync::Arc;

        // 1. Brand RenderImage cache returns pointer-equal allocations across repeated calls.
        for brand in [
            crate::ui::BrandId::Antigravity,
            crate::ui::BrandId::Claude,
            crate::ui::BrandId::OpenAi,
            crate::ui::BrandId::Gemini,
            crate::ui::BrandId::Skarn,
        ] {
            for is_dark in [true, false] {
                let a = crate::ui::brand_icon::brand_render_image(brand, is_dark);
                let b = crate::ui::brand_icon::brand_render_image(brand, is_dark);
                assert!(Arc::ptr_eq(&a, &b));
                assert_eq!(a.frame_count(), 1);
            }
        }

        // 2. Idle window schedules 0 animations; toast hover wakes 0 unrelated observers;
        //    open_terminal_ready_with_command exits Overview mode cleanly.
        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = Arc::new(SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));
        let bounds = Bounds {
            origin: gpui::point(px(0.0), px(0.0)),
            size: size(px(1240.0), px(820.0)),
        };

        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                crate::register_global_keybindings(cx);
                cx.open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(bounds)),
                        ..Default::default()
                    },
                    |_, cx| {
                        let bridge = cx.new(|cx| {
                            crate::runtime_bridge::RuntimeBridge::with_runtime(runtime, false, cx)
                        });
                        bridge.update(cx, |b, cx| b.new_session(cx));
                        cx.new(|cx| crate::AgentsWindow::new(bridge, cx))
                    },
                )
            })
            .await
            .expect("open window");

        let mut vcx = VisualTestContext::from_window(window.into(), cx);
        let root = window.root(&mut vcx).expect("root");
        let bridge = root.read_with(&vcx, |w, _| w.bridge.clone());
        vcx.run_until_parked();

        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.frame_telemetry.active_animations()),
            0,
            "idle window must run zero active animations"
        );

        let observed_count = std::rc::Rc::new(std::cell::Cell::new(0usize));
        let observed_sink = observed_count.clone();
        let _sub = vcx.update(|_, cx| {
            cx.observe(&bridge, move |_, _| {
                observed_sink.set(observed_sink.get() + 1)
            })
        });

        let toast_id = vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                b.push_toast(
                    crate::toasts::ToastTone::Info,
                    "Quiet toast",
                    None,
                    None,
                    cx,
                );
                b.toasts.items()[0].id
            })
        });
        vcx.run_until_parked();
        observed_count.set(0);

        for i in 0..6 {
            let hovered = i % 2 == 0;
            vcx.update(|_, cx| {
                bridge.update(cx, |b, cx| b.hover_toast(toast_id, hovered, cx));
            });
            vcx.run_until_parked();
        }
        assert_eq!(
            observed_count.get(),
            0,
            "hover_toast must not notify unrelated bridge observers"
        );

        // Verify open_terminal_ready_with_command exits Overview mode into Terminal tool mode.
        // Pre-seed a stub terminal buffer so TestScheduler never spawns a live OS PTY reader (L-006).
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                b.terminals
                    .push(crate::runtime_bridge::TerminalSessionBuffer::new(
                        "stub-term".into(),
                        "sh".into(),
                        ".".into(),
                        80,
                        24,
                    ));
                b.active_terminal_id = Some("stub-term".into());
                b.inspector_open = true;
                b.inspector_overview_mode = true;
                b.overview_popover_open = true;
                if let Some(sid) = b.active_session_id.clone() {
                    b.inspector_pinned_closed_sessions.insert(sid);
                }
                b.open_terminal_ready_with_command("echo hello", cx);
            });
        });
        bridge.read_with(&vcx, |b, _| {
            assert!(b.inspector_open);
            assert!(!b.inspector_overview_mode);
            assert!(b.overview_popover_open);
            assert_eq!(
                b.inspector_tab,
                crate::runtime_bridge::InspectorTab::Terminal
            );
            if let Some(sid) = b.active_session_id.as_ref() {
                assert!(!b.inspector_pinned_closed_sessions.contains(sid));
            }
        });
    }

    #[gpui::test]
    async fn streaming_scrollbar_stays_pinned_bottom_across_multiline_wraps(
        cx: &mut gpui::TestAppContext,
    ) {
        use gpui::{px, size, AppContext, Bounds, VisualTestContext, WindowBounds, WindowOptions};
        use skarn_protocol::{
            AgentPhase, AgentStateDto, ChatDeltaDto, CoreInstanceId, EventEnvelope, FrontendEvent,
            MessageId, RequestId, TurnId, PROTOCOL_VERSION,
        };
        use skarn_runtime::{RuntimeEvent, SkarnRuntime};
        use std::sync::Arc;

        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = Arc::new(SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));
        let bounds = Bounds {
            origin: gpui::point(px(0.0), px(0.0)),
            size: size(px(720.0), px(320.0)),
        };

        let bridge_slot: std::rc::Rc<
            std::cell::RefCell<Option<gpui::Entity<crate::runtime_bridge::RuntimeBridge>>>,
        > = std::rc::Rc::new(std::cell::RefCell::new(None));
        let bridge_slot_init = bridge_slot.clone();

        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                crate::register_global_keybindings(cx);
                cx.open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(bounds)),
                        ..Default::default()
                    },
                    move |_, cx| {
                        let bridge = cx.new(|cx| {
                            crate::runtime_bridge::RuntimeBridge::with_runtime(runtime, false, cx)
                        });
                        bridge.update(cx, |b, cx| b.new_session(cx));
                        *bridge_slot_init.borrow_mut() = Some(bridge.clone());
                        cx.new(|cx| crate::transcript::TranscriptView::new(bridge, cx))
                    },
                )
            })
            .await
            .expect("open transcript window");

        let mut vcx = VisualTestContext::from_window(window.into(), cx);
        let tv = window.root(&mut vcx).expect("transcript root");
        let bridge = bridge_slot.borrow().clone().expect("bridge captured");
        let sid = bridge.read_with(&vcx, |b, _| b.active_session_id.clone().expect("sid"));
        let req_id = RequestId::new("req_sb").unwrap();
        let turn_id = TurnId::new("turn_sb").unwrap();
        let msg_id = MessageId::new("msg_sb").unwrap();
        let core_id = CoreInstanceId::new("core_sb").unwrap();

        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                let _ = b.apply_runtime_events(
                    vec![RuntimeEvent::AgentStateChanged {
                        envelope: EventEnvelope {
                            protocol_version: PROTOCOL_VERSION,
                            workspace_id: None,
                            core_instance_id: core_id.clone(),
                            sequence: 1,
                            request_id: Some(req_id.clone()),
                            session_id: Some(sid.clone()),
                            payload: FrontendEvent::AgentStateChanged(AgentStateDto {
                                request_id: req_id.clone(),
                                session_id: sid.clone(),
                                turn_id: turn_id.clone(),
                                state: AgentPhase::Thinking,
                                tool_name: None,
                            }),
                        },
                    }],
                    cx,
                );
                cx.notify();
            });
        });
        vcx.run_until_parked();

        let mut prev_thumb_h: Option<f32> = None;
        let mut saw_scrollbar = false;
        for seq in 2..=32u64 {
            let chunk = format!(
                "Paragraph line {seq}: streaming multi-line text that wraps cleanly across a narrow 720px viewport to verify zero scrollbar thumb flicker or upward jump.\n\n"
            );
            let notifies_before = tv.read_with(&vcx, |v, _| v.notify_count);
            vcx.update(|_, cx| {
                bridge.update(cx, |b, cx| {
                    let _ = b.apply_runtime_events(
                        vec![RuntimeEvent::TurnDelta {
                            envelope: EventEnvelope {
                                protocol_version: PROTOCOL_VERSION,
                                workspace_id: None,
                                core_instance_id: core_id.clone(),
                                sequence: seq,
                                request_id: Some(req_id.clone()),
                                session_id: Some(sid.clone()),
                                payload: FrontendEvent::ChatDelta(ChatDeltaDto {
                                    request_id: req_id.clone(),
                                    session_id: sid.clone(),
                                    turn_id: turn_id.clone(),
                                    message_id: msg_id.clone(),
                                    sequence: seq,
                                    text: chunk,
                                }),
                            },
                        }],
                        cx,
                    );
                    b.flush_stream_deltas(cx);
                });
            });
            vcx.run_until_parked();
            let notifies_after = tv.read_with(&vcx, |v, _| v.notify_count);
            // At most 1 notify for the flushed delta itself — zero catch-up scroll notifies!
            assert!(
                notifies_after - notifies_before <= 1,
                "seq {seq}: unexpected extra catch-up notify ({notifies_before} -> {notifies_after})"
            );
            let (geom, (_, _, live_follow, is_tail)) = tv.read_with(&vcx, |v, _| {
                (v.painted_scrollbar_snapshot(), v.scroll_state_snapshot())
            });
            assert!(
                live_follow && is_tail,
                "seq {seq}: streaming must remain pinned to tail"
            );
            if geom.show {
                saw_scrollbar = true;
                assert_eq!(
                    geom.fraction, 1.0,
                    "seq {seq}: scrollbar thumb drifted off bottom (geom={geom:?})"
                );
                assert!(
                    (geom.top + geom.height - 320.0).abs() <= 1.0,
                    "seq {seq}: thumb bottom not flush with viewport (geom={geom:?})"
                );
                if let Some(prev_h) = prev_thumb_h {
                    assert!(
                        geom.height <= prev_h + 0.5,
                        "seq {seq}: thumb height flashed larger ({prev_h} -> {})",
                        geom.height
                    );
                }
                prev_thumb_h = Some(geom.height);
            }
        }
        assert!(
            saw_scrollbar,
            "expected streamed multi-line response to overflow 320px viewport and show scrollbar"
        );
    }

    fn stats_ms(samples: &mut [f64]) -> (f64, f64, f64) {
        if samples.is_empty() {
            return (0.0, 0.0, 0.0);
        }
        samples.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let n = samples.len();
        let pick = |pct: f64| -> f64 {
            let idx = ((n as f64 * pct).ceil() as usize)
                .saturating_sub(1)
                .min(n - 1);
            samples[idx]
        };
        (pick(0.50), pick(0.95), samples[n - 1])
    }

    fn make_15k_rust_source() -> String {
        let mut out = String::with_capacity(600_000);
        let mut lines = 0usize;
        let mut idx = 0usize;
        while lines < 15_000 {
            let block = format!(
                "/// Doc comment for item {idx}: stress-testing virtualized viewport and O(N) ops.\n\
                 pub struct Item{idx} {{\n\
                     pub id: u64,\n\
                     pub label: String,\n\
                 }}\n\
                 impl Item{idx} {{\n\
                     pub fn compute(&self, x: usize) -> usize {{\n\
                         let msg = \"sample string literal {idx}\";\n\
                         self.id as usize + x + msg.len()\n\
                     }}\n\
                 }}\n\n"
            );
            lines += block.lines().count();
            out.push_str(&block);
            idx += 1;
        }
        out
    }

    #[gpui::test]
    async fn ui_rigorous_stress_editor_window_15k_lines(cx: &mut gpui::TestAppContext) {
        use gpui::{
            point, px, size, AppContext, Bounds, Modifiers, ScrollDelta, ScrollEvent,
            VisualTestContext, WindowBounds, WindowOptions,
        };
        use skarn_protocol::{BufferId, BufferSnapshotDto, WorkspacePath};
        use skarn_runtime::SkarnRuntime;
        use std::sync::Arc;

        let big_src = make_15k_rust_source();
        let line_count = big_src.lines().count();
        let byte_len = big_src.len();
        let dir = tempfile::tempdir().expect("tempdir");
        let ws = dir.path().join("ws");
        std::fs::create_dir_all(ws.join("src")).expect("mkdir src");
        std::fs::write(ws.join("src/big.rs"), &big_src).expect("write big.rs");
        let ws_path = ws.to_string_lossy().to_string();

        let runtime = Arc::new(SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));
        let bounds = Bounds {
            origin: point(px(0.0), px(0.0)),
            size: size(px(1280.0), px(820.0)),
        };

        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                crate::register_global_keybindings(cx);
                crate::editor_window::register_editor_window_keybindings(cx);
                crate::code_editor::register_editor_keybindings(cx);
                cx.open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(bounds)),
                        ..Default::default()
                    },
                    move |_, cx| {
                        let bridge = cx.new(|cx| {
                            crate::runtime_bridge::RuntimeBridge::with_runtime(runtime, false, cx)
                        });
                        bridge.update(cx, |b, cx| {
                            b.open_folder_at(ws_path.clone(), cx);
                            b.open_file_tab("src/big.rs", cx);
                        });
                        cx.new(|cx| crate::editor_window::EditorWindow::new(bridge, cx))
                    },
                )
            })
            .await
            .expect("open editor window");

        let mut vcx = VisualTestContext::from_window(window.into(), cx);
        vcx.run_until_parked();
        vcx.draw(point(px(0.0), px(0.0)), bounds.size, |_, _| gpui::div());

        // 1. Measure 60 consecutive scroll + draw frames on EditorWindow with 15k-line file open.
        let mut frame_ms = Vec::with_capacity(60);
        let center = point(px(640.0), px(410.0));
        for i in 0..60usize {
            let dy = if i < 40 { -200.0 } else { 200.0 };
            let t0 = Instant::now();
            vcx.simulate_event(ScrollEvent {
                position: center,
                delta: ScrollDelta::Pixels(point(px(0.0), px(dy))),
                modifiers: Modifiers::default(),
                touch_phase: gpui::TouchPhase::Moved,
                source: gpui::ScrollSource::Pointer,
            });
            vcx.draw(point(px(0.0), px(0.0)), bounds.size, |_, _| gpui::div());
            vcx.run_until_parked();
            frame_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
        }
        let (p50, p95, max) = stats_ms(&mut frame_ms);

        // 2. Measure isolated O(N) cliffs directly on a 15k-line EditorTabDoc.
        let snap = BufferSnapshotDto {
            buffer_id: BufferId::new("stress_buf").expect("id"),
            path: WorkspacePath::new("src/big.rs").expect("path"),
            language: "rust".into(),
            text: big_src,
            version: 1,
            dirty: false,
            selection: None,
        };
        let mut doc = crate::code_editor::EditorTabDoc::from_snapshot(&snap);
        let mut dirty_ms = Vec::with_capacity(60);
        let mut word_ms = Vec::with_capacity(20);
        let mut edit_ms = Vec::with_capacity(20);
        for _ in 0..60 {
            let t0 = Instant::now();
            let _ = doc.is_dirty();
            dirty_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
        }
        for _ in 0..20 {
            let t0 = Instant::now();
            doc.move_word_right();
            word_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
        }
        for _ in 0..20 {
            let t0 = Instant::now();
            doc.replace_selection("x");
            edit_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
        }
        let (dp50, dp95, dmax) = stats_ms(&mut dirty_ms);
        let (wp50, wp95, wmax) = stats_ms(&mut word_ms);
        let (ep50, ep95, emax) = stats_ms(&mut edit_ms);

        eprintln!(
            "[STRESS:EDITOR_15K] lines={line_count} bytes={byte_len} scroll_60f(p50={p50:.2}ms p95={p95:.2}ms max={max:.2}ms) \
             is_dirty_60x(p50={dp50:.2}ms p95={dp95:.2}ms max={dmax:.2}ms) \
             move_word_right_20x(p50={wp50:.2}ms p95={wp95:.2}ms max={wmax:.2}ms) \
             replace_selection_20x(p50={ep50:.2}ms p95={ep95:.2}ms max={emax:.2}ms)"
        );
    }

    #[gpui::test]
    async fn ui_rigorous_stress_bursty_markdown_streaming(cx: &mut gpui::TestAppContext) {
        use gpui::{
            point, px, size, AppContext, Bounds, VisualTestContext, WindowBounds, WindowOptions,
        };
        use skarn_protocol::{
            AgentPhase, AgentStateDto, ChatDeltaDto, CoreInstanceId, EventEnvelope, FrontendEvent,
            MessageId, RequestId, TurnId, PROTOCOL_VERSION,
        };
        use skarn_runtime::{RuntimeEvent, SkarnRuntime};
        use std::sync::Arc;

        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = Arc::new(SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));
        let bounds = Bounds {
            origin: point(px(0.0), px(0.0)),
            size: size(px(900.0), px(600.0)),
        };

        let bridge_slot: std::rc::Rc<
            std::cell::RefCell<Option<gpui::Entity<crate::runtime_bridge::RuntimeBridge>>>,
        > = std::rc::Rc::new(std::cell::RefCell::new(None));
        let bridge_slot_init = bridge_slot.clone();

        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                crate::register_global_keybindings(cx);
                cx.open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(bounds)),
                        ..Default::default()
                    },
                    move |_, cx| {
                        let bridge = cx.new(|cx| {
                            crate::runtime_bridge::RuntimeBridge::with_runtime(runtime, false, cx)
                        });
                        bridge.update(cx, |b, cx| b.new_session(cx));
                        *bridge_slot_init.borrow_mut() = Some(bridge.clone());
                        cx.new(|cx| crate::transcript::TranscriptView::new(bridge, cx))
                    },
                )
            })
            .await
            .expect("open transcript window");

        let mut vcx = VisualTestContext::from_window(window.into(), cx);
        let tv = window.root(&mut vcx).expect("transcript root");
        let bridge = bridge_slot.borrow().clone().expect("bridge");
        let sid = bridge.read_with(&vcx, |b, _| b.active_session_id.clone().expect("sid"));
        let req_id = RequestId::new("req_burst").unwrap();
        let turn_id = TurnId::new("turn_burst").unwrap();
        let msg_id = MessageId::new("msg_burst").unwrap();
        let core_id = CoreInstanceId::new("core_burst").unwrap();

        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                let _ = b.apply_runtime_events(
                    vec![RuntimeEvent::AgentStateChanged {
                        envelope: EventEnvelope {
                            protocol_version: PROTOCOL_VERSION,
                            workspace_id: None,
                            core_instance_id: core_id.clone(),
                            sequence: 1,
                            request_id: Some(req_id.clone()),
                            session_id: Some(sid.clone()),
                            payload: FrontendEvent::AgentStateChanged(AgentStateDto {
                                request_id: req_id.clone(),
                                session_id: sid.clone(),
                                turn_id: turn_id.clone(),
                                state: AgentPhase::Thinking,
                                tool_name: None,
                            }),
                        },
                    }],
                    cx,
                );
                cx.notify();
            });
        });
        vcx.run_until_parked();

        let chunks = [
            "Paragraph chunk with **bold**, `inline_code()`, and a [link](https://example.com). ",
            "More prose streaming rapidly across multiple lines.\n\n",
            "## Section Heading\n\n| Key | Value | Status |\n| --- | --- | --- |\n| p50 | 1.2ms | ok |\n| p95 | 3.4ms | ok |\n\n",
            "```rust\npub fn hot_loop(items: &[u64]) -> u64 {\n    items.iter().copied().sum()\n}\n```\n\n",
        ];

        let mut frame_ms = Vec::with_capacity(240);
        for i in 0..200usize {
            let seq = (i + 2) as u64;
            let chunk = chunks[i % chunks.len()];
            let t0 = Instant::now();
            vcx.update(|_, cx| {
                bridge.update(cx, |b, cx| {
                    let _ = b.apply_runtime_events(
                        vec![RuntimeEvent::TurnDelta {
                            envelope: EventEnvelope {
                                protocol_version: PROTOCOL_VERSION,
                                workspace_id: None,
                                core_instance_id: core_id.clone(),
                                sequence: seq,
                                request_id: Some(req_id.clone()),
                                session_id: Some(sid.clone()),
                                payload: FrontendEvent::ChatDelta(ChatDeltaDto {
                                    request_id: req_id.clone(),
                                    session_id: sid.clone(),
                                    turn_id: turn_id.clone(),
                                    message_id: msg_id.clone(),
                                    sequence: seq,
                                    text: chunk.to_string(),
                                }),
                            },
                        }],
                        cx,
                    );
                    b.flush_stream_deltas(cx);
                });
            });
            vcx.executor().advance_clock(Duration::from_millis(8));
            vcx.draw(point(px(0.0), px(0.0)), bounds.size, |_, _| gpui::div());
            vcx.run_until_parked();
            frame_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
        }

        // Complete the turn so tail pacer flushes and settles immediately.
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                let _ = b.apply_runtime_events(
                    vec![RuntimeEvent::AgentStateChanged {
                        envelope: EventEnvelope {
                            protocol_version: PROTOCOL_VERSION,
                            workspace_id: None,
                            core_instance_id: core_id.clone(),
                            sequence: 300,
                            request_id: Some(req_id.clone()),
                            session_id: Some(sid.clone()),
                            payload: FrontendEvent::AgentStateChanged(AgentStateDto {
                                request_id: req_id.clone(),
                                session_id: sid.clone(),
                                turn_id: turn_id.clone(),
                                state: AgentPhase::Done,
                                tool_name: None,
                            }),
                        },
                    }],
                    cx,
                );
                cx.notify();
            });
        });
        let mut settle_ticks = 0usize;
        for _ in 0..120 {
            vcx.executor().advance_clock(Duration::from_millis(8));
            vcx.draw(point(px(0.0), px(0.0)), bounds.size, |_, _| gpui::div());
            vcx.run_until_parked();
            settle_ticks += 1;
            let active = bridge.read_with(&vcx, |b, _| b.frame_telemetry.active_animations());
            let (_, _, pacer_settled, fades) = tv.read_with(&vcx, |v, _| v.tail_pacer_snapshot());
            if active == 0 && pacer_settled && fades == 0 {
                break;
            }
        }
        let active_after = bridge.read_with(&vcx, |b, _| b.frame_telemetry.active_animations());
        let (rev, tgt, pacer_settled, fades) = tv.read_with(&vcx, |v, _| v.tail_pacer_snapshot());
        let (p50, p95, max) = stats_ms(&mut frame_ms);
        eprintln!(
            "[STRESS:STREAM_200] frame(p50={p50:.2}ms p95={p95:.2}ms max={max:.2}ms) \
             settle_ticks={settle_ticks} active_after={active_after} pacer=(rev={rev},tgt={tgt},settled={pacer_settled},fades={fades})"
        );
        assert!(
            pacer_settled && fades == 0,
            "tail pacer must settle cleanly"
        );
        assert_eq!(
            active_after, 0,
            "active_animations must return to 0 on settle"
        );

        // Idle stability check across 10 subsequent idle ticks.
        let notifies_before = tv.read_with(&vcx, |v, _| v.notify_count);
        for _ in 0..10 {
            vcx.executor().advance_clock(Duration::from_millis(16));
            vcx.draw(point(px(0.0), px(0.0)), bounds.size, |_, _| gpui::div());
            vcx.run_until_parked();
        }
        let notifies_after = tv.read_with(&vcx, |v, _| v.notify_count);
        let active_idle = bridge.read_with(&vcx, |b, _| b.frame_telemetry.active_animations());
        assert_eq!(active_idle, 0, "idle window must keep 0 active animations");
        assert_eq!(
            notifies_after, notifies_before,
            "idle ticks must not trigger extra TranscriptView notifies"
        );
    }

    #[gpui::test]
    async fn ui_rigorous_stress_resize_overview_popover_fuzz(cx: &mut gpui::TestAppContext) {
        use gpui::{
            point, px, size, AppContext, Bounds, VisualTestContext, WindowBounds, WindowOptions,
        };
        use skarn_runtime::SkarnRuntime;
        use std::sync::Arc;

        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = Arc::new(SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));
        let bounds = Bounds {
            origin: point(px(0.0), px(0.0)),
            size: size(px(1240.0), px(820.0)),
        };

        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                crate::register_global_keybindings(cx);
                cx.open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(bounds)),
                        ..Default::default()
                    },
                    |_, cx| {
                        let bridge = cx.new(|cx| {
                            crate::runtime_bridge::RuntimeBridge::with_runtime(runtime, false, cx)
                        });
                        bridge.update(cx, |b, cx| b.new_session(cx));
                        cx.new(|cx| crate::AgentsWindow::new(bridge, cx))
                    },
                )
            })
            .await
            .expect("open agents window");

        let mut vcx = VisualTestContext::from_window(window.into(), cx);
        let root = window.root(&mut vcx).expect("root");
        let bridge = root.read_with(&vcx, |w, _| w.bridge.clone());
        vcx.run_until_parked();

        // Fuzz right-inspector width across OVERVIEW_MIN_AGENT_PANE_PX (680px) + popovers 50x.
        let mut frame_ms = Vec::with_capacity(50);
        for i in 0..50usize {
            let t0 = Instant::now();
            vcx.update(|_, cx| {
                bridge.update(cx, |b, cx| {
                    // Alternate narrow (<680px agent pane) and wide (>=680px agent pane).
                    let width = if i % 2 == 0 {
                        crate::runtime_bridge::OVERVIEW_MIN_AGENT_PANE_PX - 120.0
                    } else {
                        360.0
                    };
                    b.set_inspector_width(width, cx);
                    match i % 5 {
                        0 => b.toggle_overview_popover(cx),
                        1 => b.toggle_inspector(cx),
                        2 => b.toggle_sidebar(cx),
                        3 => b.toggle_command_palette(cx),
                        _ => b.open_inspector_overview_mode(cx),
                    }
                });
            });
            vcx.executor().advance_clock(Duration::from_millis(8));
            vcx.draw(point(px(0.0), px(0.0)), bounds.size, |_, _| gpui::div());
            vcx.run_until_parked();
            frame_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
        }

        // Cleanly close transient overlays & verify zero leaks + zero active animations on settle.
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                b.close_overview_popover(cx);
                b.close_command_palette(cx);
                b.close_inspector(cx);
            });
        });
        let mut settle_ticks = 0usize;
        for _ in 0..160 {
            vcx.executor().advance_clock(Duration::from_millis(8));
            vcx.draw(point(px(0.0), px(0.0)), bounds.size, |_, _| gpui::div());
            vcx.run_until_parked();
            settle_ticks += 1;
            if bridge.read_with(&vcx, |b, _| b.frame_telemetry.active_animations()) == 0 {
                break;
            }
        }
        let (ov_open, pal_open, active_after) = bridge.read_with(&vcx, |b, _| {
            (
                b.overview_popover_open,
                b.command_palette_open,
                b.frame_telemetry.active_animations(),
            )
        });
        let (p50, p95, max) = stats_ms(&mut frame_ms);
        eprintln!(
            "[STRESS:RESIZE_FUZZ_50] frame(p50={p50:.2}ms p95={p95:.2}ms max={max:.2}ms) \
             settle_ticks={settle_ticks} active_after={active_after} leaked=(overview={ov_open},palette={pal_open})"
        );
        assert!(
            !ov_open && !pal_open,
            "no popover/palette may remain leaked"
        );
        assert_eq!(active_after, 0, "active_animations must be 0 on settle");

        // Idle stability check across 10 subsequent idle ticks.
        for _ in 0..10 {
            vcx.executor().advance_clock(Duration::from_millis(16));
            vcx.draw(point(px(0.0), px(0.0)), bounds.size, |_, _| gpui::div());
            vcx.run_until_parked();
            assert_eq!(
                bridge.read_with(&vcx, |b, _| b.frame_telemetry.active_animations()),
                0,
                "idle tick must schedule 0 animations"
            );
        }
    }
}
