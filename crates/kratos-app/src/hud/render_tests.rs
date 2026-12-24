//! Renders the HUD in every state from made-up fixtures, for looking at:
//! `KRATOS_RENDER_DIR=<dir> cargo test -p kratos-app -- --ignored render_states`.

use super::*;
use kratos_core::presence::{Activity, Issue, Outcome, Step, StepState, TaskState, TaskView, UpItem, UpKind};
use kratos_core::{ConfirmView, KratosEvent, LiveStats, Speaker, SystemSnapshot};

fn activity(n: u64, sentence: &str, asked: &str, outcome: Outcome) -> KratosEvent {
    let at = chrono::Utc::now().timestamp_millis() as u64 - n * 60_000;
    KratosEvent::Activity { item: Activity { at_unix_ms: at, sentence: sentence.into(), asked: asked.into(), outcome } }
}

fn base() -> Vec<KratosEvent> {
    vec![
        KratosEvent::Telemetry {
            snapshot: SystemSnapshot {
                cpu_percent: 14.0,
                memory_used_mb: 8_500,
                memory_total_mb: 16_384,
                disk_used_gb: 310.0,
                disk_total_gb: 512.0,
                ..Default::default()
            },
        },
        KratosEvent::Stats { stats: LiveStats::default() },
        KratosEvent::Voice { active: false, route: "gemini_live · Charon".into(), detail: "ready".into() },
    ]
}

fn typical() -> Vec<KratosEvent> {
    let now = chrono::Utc::now().timestamp();
    let mut events = base();
    events.extend([
        KratosEvent::UpNext {
            items: vec![
                UpItem { kind: UpKind::Timer, label: "Tea".into(), at_unix: now + 720 },
                UpItem { kind: UpKind::Reminder, label: "Call the dentist".into(), at_unix: now + 4_000 },
            ],
        },
        activity(40, "Couldn't reach GitHub. No internet connection.", "open my pull requests", Outcome::Failed),
        activity(12, "Found 3 large files", "what is filling my disk", Outcome::Done),
        activity(2, "Opened Chrome", "open chrome", Outcome::Checked),
        KratosEvent::Caption { who: Speaker::User, text: "what is using my memory".into(), partial: false },
        KratosEvent::Caption { who: Speaker::Kratos, text: "Chrome, mostly. It is using 3.1 GB.".into(), partial: false },
    ]);
    events
}

fn stress() -> Vec<KratosEvent> {
    let now = chrono::Utc::now().timestamp();
    let long = "Sort every file in the Downloads folder by what it is and by when I last opened it, then tell me what can go and why";
    let mut events = base();
    let steps = (0..40)
        .map(|i| Step {
            label: format!("Moving a very long photo name number {i} from Downloads to Pictures"),
            state: match i {
                0..=19 => StepState::Done,
                20 => StepState::Doing,
                _ => StepState::Waiting,
            },
        })
        .collect();
    events.push(KratosEvent::Task {
        task: Some(Box::new(TaskView { id: 1 | 1 << 63, goal: long.into(), steps, state: TaskState::Working })),
    });
    for i in 0..48 {
        let outcome = [Outcome::Done, Outcome::Checked, Outcome::Unsure, Outcome::Failed][i % 4];
        events.push(activity(i as u64, &format!("{long} ({i})"), long, outcome));
    }
    events.push(KratosEvent::Health { issues: vec![Issue::Offline, Issue::Quota { until_unix: Some(now + 3_600) }] });
    for i in 0..5 {
        events.push(KratosEvent::Toast { text: format!("Reminder {i}: {long}"), level: kratos_core::ToastLevel::Info });
    }
    events.push(KratosEvent::Caption { who: Speaker::User, text: long.repeat(8), partial: false });
    events.push(KratosEvent::Caption { who: Speaker::Kratos, text: format!("नमस्ते। {}", long.repeat(8)), partial: false });
    events.push(KratosEvent::Mode { mode: AssistantMode::Executing });
    events
}

fn approval() -> Vec<KratosEvent> {
    let mut events = typical();
    events.push(KratosEvent::Confirm {
        pending: Some(ConfirmView {
            id: "c1".into(),
            summary: "Move 86 photos to Pictures\\2026".into(),
            reason: "This changes where files are. You can undo it.".into(),
        }),
    });
    events
}

fn working() -> Vec<KratosEvent> {
    let steps = [
        ("Listed 214 files", StepState::Done),
        ("Moving 86 photos", StepState::Doing),
        ("Move documents", StepState::Waiting),
        ("Check the result", StepState::Waiting),
    ];
    let mut events = typical();
    events.extend([
        KratosEvent::Task {
            task: Some(Box::new(TaskView {
                id: 1 | 1 << 63,
                goal: "Sort the Downloads folder".into(),
                steps: steps.iter().map(|(label, state)| Step { label: (*label).into(), state: *state }).collect(),
                state: TaskState::Working,
            })),
        },
        KratosEvent::Mode { mode: AssistantMode::Executing },
    ]);
    events
}

fn cards() -> [Vec<KratosEvent>; 3] {
    use kratos_core::history::{Receipt, ReceiptStep};
    use kratos_core::sense::{away::AwayReport, SenseNote};
    let step = |what: &str, ok, checked: &str, undoable| ReceiptStep { what: what.into(), ok, checked: checked.into(), undoable };
    let receipt = Receipt {
        id: 4,
        at_unix_ms: 0,
        asked: "sort my downloads".into(),
        steps: vec![
            step("Moved 86 photos to Pictures", true, "checked on disk", true),
            step("Opened Pictures", true, "saw the result on screen", false),
            step("Set the folder view", true, "", false),
            step("Emptied the bin", false, "", false),
            step("Closed the window", true, "", false),
        ],
    };
    let report = AwayReport {
        away_secs: 2_400,
        finished: vec!["Sorted Downloads".into(), "Backed up Documents".into()],
        waiting: vec!["Delete the old project folder".into()],
        failed: vec!["Couldn't reach GitHub".into()],
        noticed: vec!["Battery 18%. Plug in.".into()],
    };
    let swap = SenseNote::ClipboardSwap { what: "IBAN".into(), was: "DE89 … 3000".into(), now: "LT12 … 9001".into() };
    [
        with(typical(), [KratosEvent::Receipt { receipt: Box::new(receipt) }]),
        with(typical(), [KratosEvent::Sense { note: SenseNote::AwayCard { report } }]),
        with(typical(), [KratosEvent::Sense { note: swap }]),
    ]
}

fn with(mut events: Vec<KratosEvent>, more: impl IntoIterator<Item = KratosEvent>) -> Vec<KratosEvent> {
    events.extend(more);
    events
}

#[test]
#[ignore = "writes images; run by hand with KRATOS_RENDER_DIR"]
fn render_states() {
    let Some(dir) = std::env::var_os("KRATOS_RENDER_DIR").map(std::path::PathBuf::from) else { return };
    std::fs::create_dir_all(&dir).unwrap();
    let [receipt, away, swap] = cards();
    let states: Vec<(&str, Vec<KratosEvent>)> = vec![
        ("receipt", receipt),
        ("away", away),
        ("swap", swap),
        ("empty", base()),
        ("idle", typical()),
        ("stress", stress()),
        ("working", working()),
        ("approval", approval()),
        ("listening", with(typical(), [KratosEvent::Mode { mode: AssistantMode::Listening }])),
        ("offline", with(typical(), [KratosEvent::Health { issues: vec![Issue::Offline] }])),
        ("nokey", with(base(), [KratosEvent::Health { issues: vec![Issue::NoKey] }])),
        (
            "stopped",
            with(typical(), [KratosEvent::Halted { reason: "Double Esc".into() }, KratosEvent::Mode { mode: AssistantMode::Halted }]),
        ),
    ];
    let only = std::env::var("KRATOS_RENDER_ONLY").unwrap_or_default();
    for (name, events) in states {
        for (width, height) in [(1280u32, 720u32), (1600, 900), (2560, 1440)] {
            if matches!(name, "empty" | "nokey" | "stopped") && width != 1600 {
                continue;
            }
            if !only.is_empty() && !only.split(',').any(|o| o == name) {
                continue;
            }
            let (device, queue, _) = gpu::headless_device().unwrap();
            let orb = theme::DEFAULT_ORB_SRGB;
            let (theme, _) = Theme::resolve("arc", orb);
            let info = crate::link::HudInfo { version: env!("CARGO_PKG_VERSION").into(), ..Default::default() };
            let mut state = HudState::new(info, theme, true, AssistantMode::Idle);
            state.configure(Prefs { lock_on_start: false, ..Prefs::default() });
            let mut t = 0.0;
            let mut step = |state: &mut HudState, seconds: f64| {
                for _ in 0..(seconds * 60.0) as usize {
                    t += 1.0 / 60.0;
                    state.tick(t, &AudioFrame::SILENT);
                }
            };
            step(&mut state, 1.6);
            for event in events.clone() {
                state.apply(event);
            }
            step(&mut state, 2.6);
            let out = dir.join(format!("{name}-{width}.png"));
            render_png(&out, width, height, &mut state, 60_000, orb, false, (device, queue)).unwrap();
        }
    }
}
