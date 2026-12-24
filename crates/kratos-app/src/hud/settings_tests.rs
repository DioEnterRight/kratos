//! Settings: the screen's behaviour and the layout's promises (no overlap, no
//! lost text, 44 px targets) under the worst data.

use super::layout::{self, Font, Frame, Measure, Placed, Screen};
use super::rows::{id, Control, Do, Row, Target};
use super::*;
use crate::hud::state::{Effect, HudState};
use kratos_core::connectors::{ConnState, ConnectorStatus, ConnectorsSnapshot};
use kratos_core::memview::{MemoryItem, MemoryView};
use kratos_core::phone::{PairingCode, PhoneCommand, PhoneRow, PhoneView};
use kratos_core::proactive::{RoutineRowView, RoutinesView};
use kratos_core::settings::{KeyStatus, LearningView, SettingsSnapshot, ACCOUNT_SLOTS};
use kratos_core::{AssistantMode, KratosEvent};

/// Fixed-pitch stand-in for the font: wider than the real faces on average.
struct Mono(f32, f32);

impl Mono {
    /// The size the view draws at: the unit, but never under the 12 px floor.
    fn px(&self, font: Font) -> f32 {
        (font.size() * self.0).max(layout::MIN_TEXT * self.1)
    }
}

impl Measure for Mono {
    fn width(&mut self, text: &str, font: Font) -> f32 {
        text.chars().count() as f32 * self.px(font) * 0.56
    }

    fn line(&mut self, font: Font) -> f32 {
        self.px(font) * 1.4
    }
}

fn snapshot() -> SettingsSnapshot {
    let cfg = kratos_core::config::KratosConfig::default();
    let mut s = SettingsSnapshot { values: kratos_core::settings::setting_values(&cfg), ..Default::default() };
    s.accounts = ACCOUNT_SLOTS
        .iter()
        .map(|(id, label)| KeyStatus {
            id: (*id).into(),
            label: (*label).into(),
            env: format!("{}_KEY", id.to_uppercase()),
            hint: String::new(),
            set: false,
        })
        .collect();
    s.input_devices = vec!["Microphone".into()];
    s.output_devices = vec!["Speakers".into()];
    s
}

pub(crate) fn panel() -> SettingsPanel {
    let mut p = SettingsPanel::new(snapshot());
    p.show();
    p.take();
    p
}

/// A pairing code as the phone link makes it, with `secs` left.
pub(crate) fn code(secs: u64) -> PairingCode {
    let link =
        format!("kratos://pair?v=1&i=0123456789abcdef&k={}&p=47815&h=192.168.1.20,10.0.0.5,contoso-pc.local&n=CONTOSO-PC", "A".repeat(43));
    PairingCode { link: SecretValue::new(link), expires_unix_ms: kratos_core::unix_ms() + secs * 1000 }
}

/// An ordinary day: a few keys, connectors, memories and routines.
pub(crate) fn typical() -> SettingsPanel {
    let mut p = panel();
    for account in &mut p.snapshot.accounts {
        account.set = matches!(account.id.as_str(), "gemini" | "github");
    }
    p.snapshot.voices = vec!["Microsoft Aria".into(), "Microsoft Guy".into()];
    p.snapshot.voiceprint = true;
    p.snapshot.brain_chain = "gemini \u{b7} flash \u{2192} offline".into();
    p.snapshot.voice_route = "gemini_live \u{b7} Charon".into();
    let item = |id: &str, name: &str, kind: &str, state, tools| ConnectorStatus {
        id: id.into(),
        name: name.into(),
        kind: kind.into(),
        state,
        detail: String::new(),
        needs: match id {
            "google" => "a free Google client ID and secret",
            "linear" | "notion" => "you to sign in",
            _ => "",
        }
        .into(),
        tools,
    };
    p.connectors = Some(ConnectorsSnapshot {
        items: vec![
            item("github", "GitHub", "builtin", ConnState::Connected, 14),
            item("notion", "Notion", "http", ConnState::NeedsSignIn, 0),
            item("shop", "Contoso orders", "custom-api", ConnState::Connected, 4),
            item("excel", "Excel", "ui", ConnState::Connected, 6),
            item("google", "Google", "builtin", ConnState::NeedsSetup, 0),
            item("linear", "Linear", "catalog", ConnState::Available, 0),
        ],
        ..Default::default()
    });
    let memory = |id, content: &str, pinned| MemoryItem {
        id,
        content: content.into(),
        kind: "preference".into(),
        pinned,
        importance: 0.5,
        created_at: 0,
    };
    p.memory = Some(MemoryView {
        mode: "long_term".into(),
        memories: 214,
        pinned: 6,
        reminders_open: 3,
        items: vec![
            memory(1, "Prefers short answers before noon.", true),
            memory(2, "The weekly report goes out on Mondays.", false),
            memory(3, "Uses a dark theme everywhere.", false),
        ],
        ..Default::default()
    });
    p.snapshot.learnings = vec![LearningView {
        id: 1,
        subject: "Excel".into(),
        lesson: "Export is under File, then Save a copy.".into(),
        source: "model".into(),
        uses: 4,
        updated_at: 0,
    }];
    p.routines = Some(RoutinesView {
        routines: vec![
            RoutineRowView {
                id: 1,
                name: "Morning brief".into(),
                enabled: true,
                trigger: "Every day at 09:00".into(),
                steps: "weather, calendar, news".into(),
                next_run: Some("tomorrow 09:00".into()),
            },
            RoutineRowView {
                id: 2,
                name: "Stretch".into(),
                enabled: false,
                trigger: "Every day at 18:00".into(),
                steps: "remind".into(),
                next_run: None,
            },
        ],
        ..Default::default()
    });
    p.phone = Some(PhoneView {
        enabled: true,
        listening: true,
        port: 47815,
        phones: vec![PhoneRow { id: "a".into(), name: "Pixel 9".into(), platform: "android".into(), online: true }],
        ..Default::default()
    });
    p.about = About { version: "0.2.5".into(), abilities: 53, plugins: 2, host: "CONTOSO-PC, Windows 11".into() };
    p
}

/// A new PC: every list is there and empty.
pub(crate) fn empty() -> SettingsPanel {
    let mut p = panel();
    let catalog = |id: &str, name: &str| ConnectorStatus {
        id: id.into(),
        name: name.into(),
        kind: "catalog".into(),
        state: ConnState::Available,
        detail: String::new(),
        needs: String::new(),
        tools: 0,
    };
    p.connectors = Some(ConnectorsSnapshot { items: vec![catalog("notion", "Notion"), catalog("linear", "Linear")], ..Default::default() });
    p.memory = Some(MemoryView { mode: "long_term".into(), ..Default::default() });
    p.routines = Some(RoutinesView::default());
    p.phone = Some(PhoneView { enabled: true, listening: true, port: 47815, ..Default::default() });
    p
}

/// The longest things a real PC can put on screen.
pub(crate) fn stressed() -> SettingsPanel {
    let mut p = panel();
    let long = "Microphone Array (Intel Smart Sound Technology for Digital Microphones)".to_string();
    let url = format!("http://{}.local:8080/path", "a".repeat(480));
    let token = "x".repeat(80);
    p.snapshot.input_devices = vec![long.clone(), long];
    p.snapshot.voices = vec!["Microsoft Aria Online (Natural) - English (United States)".into()];
    p.snapshot.wake.enrolled = true;
    p.snapshot.voiceprint = true;
    p.snapshot.brain_chain = "ollama \u{b7} qwen3.5:4b-instruct-q4_K_M-long-context \u{2192} gemini \u{b7} flash \u{2192} offline".into();
    for (key, value) in [
        ("general.hotkey", SettingValue::text("Ctrl+Shift+Alt+PageDown")),
        ("voice.ptt_hotkey", SettingValue::text("Ctrl+Shift+Alt+PageDown")),
        ("general.honorific", SettingValue::text("n".repeat(40))),
        ("voice.voice_mode", SettingValue::text("wake_word")),
        ("voice.stt_provider", SettingValue::text("whisper")),
        ("voice.whisper_url", SettingValue::text(url.clone())),
        ("brain.ollama_url", SettingValue::text(url.clone())),
        ("iot.home_assistant_url", SettingValue::text(url)),
        ("brain.local_model", SettingValue::Bool(true)),
        ("brain.local_model_name", SettingValue::text("qwen3.5:4b-instruct-q4_K_M-long-context")),
        ("voice.voice_lock", SettingValue::Bool(true)),
        ("persona.instructions", SettingValue::text("Always answer in Hindi. ".repeat(160))),
    ] {
        p.snapshot.values.insert(key.into(), value);
    }
    p.connectors = Some(ConnectorsSnapshot {
        items: (0..60)
            .map(|i| ConnectorStatus {
                id: format!("c{i}"),
                name: if i == 0 { token.clone() } else { format!("Contoso {i}") },
                kind: ["stdio", "ui", "catalog", "builtin"][i % 4].into(),
                state: [ConnState::Connected, ConnState::NeedsSetup, ConnState::Available, ConnState::Error][i % 4],
                detail: token.clone(),
                needs: "a free Google client ID and secret".into(),
                tools: 300,
            })
            .collect(),
        ..Default::default()
    });
    p.memory = Some(MemoryView {
        mode: "long_term".into(),
        memories: 25_000,
        pinned: 3,
        reminders_open: 999,
        items: (0..40)
            .map(|i| MemoryItem {
                id: i,
                content: "Likes the report at Contoso on Mondays. ".repeat(if i == 0 { 50 } else { 1 }),
                kind: "fact".into(),
                pinned: i < 3,
                importance: 0.5,
                created_at: 0,
            })
            .collect(),
        ..Default::default()
    });
    p.snapshot.learnings = (0..30)
        .map(|i| LearningView {
            id: i,
            subject: format!("Contoso app {i}"),
            lesson: token.clone(),
            source: "user".into(),
            uses: 2,
            updated_at: 0,
        })
        .collect();
    p.routines = Some(RoutinesView {
        routines: (0..200)
            .map(|i| RoutineRowView {
                id: i,
                name: "Every weekday morning open the Contoso dashboard and read the news ".repeat(2),
                enabled: true,
                trigger: "Weekdays at 09:00".into(),
                steps: "open, read, brief".into(),
                next_run: Some("Monday 2027 09:00".into()),
            })
            .collect(),
        ..Default::default()
    });
    p.phone = Some(PhoneView {
        enabled: true,
        listening: true,
        port: 47815,
        phones: vec![PhoneRow { id: "long".into(), name: "Phone of ".to_string() + &token, platform: "ios".into(), online: false }],
        pairing: Some(code(290)),
        error: Some("Port 47815 could not be opened. Close the program using it, or change the port.".into()),
        ..Default::default()
    });
    p.about = About { version: "0.2.5".into(), abilities: 53, plugins: 3, host: "CONTOSO-PC, Windows 11".into() };
    p
}

fn lay(p: &SettingsPanel, frame: Frame, scale: f32) -> (Vec<Row>, Screen) {
    let rows = p.rows();
    let titles: Vec<&str> = Section::ALL.iter().map(|s| s.title()).collect();
    let s = layout::screen(&mut Mono(scale, frame.dpi), frame, &titles, p.section.index(), &rows, 0.0);
    (rows, s)
}

fn overlaps(a: &crate::hud::ui::Rect, b: &crate::hud::ui::Rect) -> bool {
    a.x + 0.5 < b.right() && b.x + 0.5 < a.right() && a.y + 0.5 < b.bottom() && b.y + 0.5 < a.bottom()
}

fn check_row(frame: &Frame, row: &Row, p: &Placed, column: &crate::hud::ui::Rect, scale: f32, at: &str) {
    let inside = |r: &crate::hud::ui::Rect| {
        r.x >= column.x - 0.5 && r.right() <= column.right() + 0.5 && r.y >= p.rect.y - 0.5 && r.bottom() <= p.rect.bottom() + 0.5
    };
    let mut m = Mono(scale, frame.dpi);
    let blocks: Vec<&layout::Block> = [&p.label, &p.desc, &p.note, &p.value, &p.counter].into_iter().flatten().collect();
    for b in &blocks {
        assert!(inside(&b.rect), "{at} {}: text box outside the row {:?} {:?}", row.label, b.rect, p.rect);
        for line in &b.lines {
            assert!(m.width(line, b.font) <= b.rect.w + 1.0, "{at} {}: clipped line `{line}`", row.label);
        }
    }
    for (i, a) in blocks.iter().enumerate() {
        for b in &blocks[i + 1..] {
            assert!(!overlaps(&a.rect, &b.rect), "{at} {}: texts overlap {:?} {:?}", row.label, a.lines, b.lines);
        }
    }
    // nothing the user wrote or must read is lost
    if let Some(b) = &p.label {
        let squeeze = |s: &str| s.chars().filter(|c| !c.is_whitespace()).collect::<String>();
        assert_eq!(squeeze(&b.lines.concat()), squeeze(&row.label), "{at}: label lost text");
    }
    let slider = matches!(row.control, Control::Slider { .. });
    let text_field = matches!(row.control, Control::Field { .. } | Control::Multiline { .. });
    for (i, a) in p.parts.iter().enumerate() {
        assert!(inside(&a.rect), "{at} {}: target outside the row", row.label);
        assert!(a.rect.h + 0.5 >= frame.target(), "{at} {}: target {} px tall", row.label, a.rect.h);
        if !slider {
            assert!(a.rect.w + 0.5 >= frame.target(), "{at} {}: target {} px wide", row.label, a.rect.w);
        }
        for line in &a.text {
            assert!(m.width(line, Font::Button) <= a.rect.w + 1.0, "{at} {}: clipped button `{line}`", row.label);
        }
        for b in &p.parts[i + 1..] {
            assert!(!overlaps(&a.rect, &b.rect), "{at} {}: targets overlap", row.label);
        }
        for b in &blocks {
            let own = text_field && a.part == 0 || matches!(row.control, Control::Stepper(_) | Control::Link | Control::Swatches { .. });
            assert!(own || !overlaps(&a.rect, &b.rect), "{at} {}: a control covers {:?}", row.label, b.lines);
        }
    }
}

#[test]
fn every_section_fits_at_every_size_and_scale() {
    let sizes: [(f32, f32, f32); 6] = [
        (1280.0, 720.0, 1.0),
        (1600.0, 900.0, 1.0),
        (2560.0, 1440.0, 1.0),
        (1920.0, 1080.0, 1.25),
        (1920.0, 1080.0, 1.5),
        (1280.0, 720.0, 2.0),
    ];
    for mut p in [panel(), stressed()] {
        p.more = [true; 11];
        for ((w, h, dpi), floor) in sizes.into_iter().flat_map(|size| [(size, 1.0), (size, 0.86)]) {
            let frame = Frame { floor: h * floor, ..Frame::window(w, h, dpi) };
            for section in Section::ALL {
                p.go(section);
                let (rows, s) = lay(&p, frame, frame.unit);
                let at = format!("{w}x{h}@{dpi} {}", section.id());
                assert!(!rows.is_empty(), "{at}: empty section");
                assert!(
                    s.sheet.x >= 0.0 && s.sheet.right() <= w && s.sheet.y >= 0.0 && s.sheet.bottom() <= frame.floor,
                    "{at}: sheet off screen"
                );
                assert!(s.column.w >= (330.0 * frame.unit).min(360.0 * dpi), "{at}: column {} px", s.column.w);
                assert!(!overlaps(&s.search, &s.close) && !overlaps(&s.search, &s.column), "{at}: header");
                for (r, lines) in &s.tabs {
                    assert!(r.h + 0.5 >= frame.target(), "{at}: rail target");
                    for line in lines {
                        assert!(Mono(frame.unit, frame.dpi).width(line, Font::Rail) <= r.w, "{at}: rail label `{line}`");
                    }
                }
                let chosen = &s.tabs[section.index()].0;
                assert!(chosen.y >= s.rail.y - 0.5 && chosen.bottom() <= s.rail.bottom() + 0.5, "{at}: chosen section off the rail");
                for (a, b) in s.rows.iter().zip(s.rows.iter().skip(1)) {
                    assert!(b.rect.y + 0.5 >= a.rect.bottom(), "{at}: rows overlap");
                }
                // fields, steppers and switches all end on one line
                let edge = s.column.right() - 12.0 * frame.unit;
                for placed in &s.rows {
                    let right = match rows[placed.row].control {
                        Control::Field { .. } | Control::Multiline { .. } | Control::Stepper(_) => placed.frame.map(|f| f.right()),
                        Control::Toggle(_) => placed.parts.first().map(|p| p.face.right()),
                        _ => None,
                    };
                    if let Some(right) = right.filter(|_| s.column.w >= 520.0 * frame.unit) {
                        assert!((right - edge).abs() < 1.0, "{at} {}: ends at {right}, not {edge}", rows[placed.row].label);
                    }
                    check_row(&frame, &rows[placed.row], placed, &s.column, frame.unit, &at);
                }
            }
        }
    }
}

#[test]
fn row_ids_are_unique_and_every_setting_in_the_screen_has_a_control() {
    let mut p = stressed();
    p.more = [true; 11];
    let mut seen = std::collections::BTreeSet::new();
    let mut keys = std::collections::BTreeSet::new();
    for section in Section::ALL {
        let mut ids = std::collections::BTreeSet::new();
        for row in p.section_rows(section, true) {
            assert!(ids.insert(row.id), "{}: two rows share an id ({})", section.id(), row.label);
            seen.insert(row.id);
            for part in row.stops() {
                if let Some(Do::Set(key, _)) = row.action(part) {
                    keys.insert(key);
                }
            }
            if let rows::Act::Notches { key, .. } = &row.act {
                keys.insert(key);
            }
        }
    }
    // all ten screen effects and more than seven routines are reachable
    for kind in kratos_core::moments::MomentKind::ALL {
        let key = format!("hud.{}", kind.key());
        assert!(keys.iter().any(|k| *k == key), "no switch for {key}");
    }
    assert!(seen.contains(&id("routine.199")) && seen.contains(&id("connector.c59")) && seen.contains(&id("memory.39")));
}

#[test]
fn a_toggle_saves_one_key_and_shows_the_new_value_at_once() {
    let mut p = panel();
    let before = p.on("general.startup_briefing");
    p.click(SettingsHit::Row(id("general.startup_briefing"), 0), 1.0);
    let actions = p.take();
    assert_eq!(
        actions,
        vec![PanelAction::Command(HudCommand::SetSetting { key: "general.startup_briefing".into(), value: SettingValue::Bool(!before) })]
    );
    assert_eq!(p.on("general.startup_briefing"), !before);
    // the runtime's snapshot wins afterwards
    p.apply_snapshot(snapshot());
    assert_eq!(p.on("general.startup_briefing"), before);
}

#[test]
fn a_slider_saves_once_after_the_hand_rests() {
    let mut p = panel();
    p.more = [true; 11];
    p.go(Section::Voice);
    p.take();
    let row = id("voice.patience_ms");
    for (i, part) in [3u8, 4, 5].iter().enumerate() {
        p.click(SettingsHit::Row(row, *part), i as f64 * 0.05);
    }
    p.tick(0.2, 0.016, true);
    assert!(p.take().is_empty());
    p.tick(1.0, 0.016, true);
    assert_eq!(
        p.take(),
        vec![PanelAction::Command(HudCommand::SetSetting { key: "voice.patience_ms".into(), value: SettingValue::Int(1200) })]
    );
}

#[test]
fn deleting_needs_a_full_hold() {
    let mut p = panel();
    p.more = [true; 11];
    p.snapshot.voiceprint = true;
    p.go(Section::Voice);
    p.take();
    let hit = SettingsHit::Row(id("voice.lock_delete"), 0);
    assert!(p.is_hold(hit));
    // a click does nothing
    p.click(hit, 1.0);
    assert!(p.take().is_empty());
    p.press(hit, 0.0, 2.0);
    p.tick(2.5, 0.016, true);
    p.release(2.5);
    p.tick(4.0, 0.016, true);
    assert!(p.take().is_empty(), "letting go cancels");
    p.press(hit, 0.0, 5.0);
    p.tick(6.01, 0.016, true);
    assert_eq!(p.take(), vec![PanelAction::Command(HudCommand::VoiceLockReset)]);
}

#[test]
fn a_secret_is_saved_on_enter_and_never_kept() {
    let mut p = panel();
    p.go(Section::Accounts);
    p.take();
    p.click(SettingsHit::Row(id("gemini"), 0), 1.0);
    let secret = format!("AIza{}", "q".repeat(35));
    p.insert(&format!("{secret}\n"));
    let row = p.rows().into_iter().find(|r| r.id == id("gemini")).unwrap();
    assert!(!format!("{row:?}").contains("qqqq"), "the key reached the rows");
    p.commit();
    let actions = p.take();
    assert!(
        matches!(&actions[..], [PanelAction::Command(HudCommand::Secret { name, value: Some(v) })] if name == "GEMINI_KEY" && v.expose() == secret)
    );
    assert!(p.draft(&Target::Secret("GEMINI_KEY".into())).is_none());
    // closing forgets a half-typed one
    p.click(SettingsHit::Row(id("openai"), 0), 2.0);
    p.insert("sk-half");
    p.hide();
    p.show();
    assert!(p.draft(&Target::Secret("OPENAI_KEY".into())).is_none());
}

#[test]
fn bad_text_is_explained_and_not_saved() {
    let mut p = panel();
    p.more = [true; 11];
    p.snapshot.values.insert("brain.local_model".into(), SettingValue::Bool(true));
    p.go(Section::Brain);
    p.take();
    let row = id("brain.ollama_url");
    p.click(SettingsHit::Row(row, 0), 1.0);
    p.edit.as_mut().unwrap().text = "localhost".into();
    p.commit();
    assert!(p.take().is_empty());
    assert!(p.notes.contains_key(&row) && p.edit.is_some());
}

#[test]
fn typing_finds_a_setting_and_enter_jumps_to_it() {
    let mut p = panel();
    for c in "mouse".chars() {
        p.insert(&c.to_string());
    }
    let found: Vec<u32> = p.rows().iter().map(|r| r.id).collect();
    assert!(found.contains(&id("hud.agent_cursor")) && found.contains(&id("orb.system_cursor")), "{found:?}");
    let first = p.rows().iter().find(|r| r.control == Control::Link).unwrap().id;
    p.click(SettingsHit::Row(first, 0), 1.0);
    assert!(p.search.is_empty());
    assert_eq!((p.section, p.focus.map(|f| f.0)), (Section::Appearance, Some(first)));
    assert!(p.rows().iter().any(|r| r.id == first), "More opens when the row is behind it");
    for c in "zzzz".chars() {
        p.insert(&c.to_string());
    }
    assert_eq!(p.rows().len(), 1);
    // the cross empties it
    p.click(SettingsHit::Clear, 2.0);
    assert!(p.search.is_empty());
}

#[test]
fn a_word_in_a_description_counts_only_when_no_name_matches() {
    let mut p = panel();
    p.insert("key");
    let labels: Vec<String> = p.rows().into_iter().map(|r| r.label).collect();
    assert!(labels.contains(&"Gemini key".to_string()) && !labels.contains(&"Live voice".to_string()), "{labels:?}");
}

#[test]
fn the_keyboard_reaches_every_control_and_escape_steps_back() {
    let mut p = panel();
    let key = |p: &mut SettingsPanel, k: NamedKey, shift: bool| {
        let k = Key::Named(k);
        p.key(Press { key: &k, text: None, pressed: true, repeat: false, ctrl: false, alt: false, shift, combo: None }, 1.0)
    };
    let stops: usize = p.rows().iter().filter(|r| r.enabled).map(|r| r.stops().count()).sum();
    let mut seen = std::collections::BTreeSet::new();
    for _ in 0..stops {
        key(&mut p, NamedKey::Tab, false);
        seen.insert(p.focus.unwrap());
    }
    assert_eq!(seen.len(), stops);
    key(&mut p, NamedKey::ArrowDown, false);
    let down = p.focus;
    key(&mut p, NamedKey::ArrowUp, false);
    assert_ne!(down, p.focus);
    p.insert("key");
    assert!(key(&mut p, NamedKey::Escape, false) && p.open && p.search.is_empty());
    key(&mut p, NamedKey::Escape, false);
    assert!(!p.open);
}

#[test]
fn the_column_scrolls_by_wheel_and_drag_and_a_press_stops_it() {
    let mut p = stressed();
    p.go(Section::Routines);
    p.max_scroll.set(4000.0);
    p.wheel(None, -3.0);
    assert!(p.scroll_to.get() > 0.0);
    p.press(SettingsHit::Column, 500.0, 1.0);
    p.drag_to(300.0, None, 1.02);
    p.release(1.03);
    let after = p.scroll.get();
    p.tick(1.05, 0.016, true);
    assert!(p.scroll.get() > after, "inertia");
    p.press(SettingsHit::Column, 300.0, 1.06);
    let held = p.scroll.get();
    p.tick(1.08, 0.016, true);
    assert_eq!(p.scroll.get(), held);
}

#[test]
fn long_text_wraps_and_paths_keep_both_ends() {
    let mut m = Mono(1.0, 1.0);
    let token = "qwen3.5:4b-instruct-q4_K_M-long-context".repeat(4);
    let lines = layout::wrap(&mut m, &token, Font::Desc, 160.0);
    assert!(lines.iter().all(|l| m.width(l, Font::Desc) <= 160.0));
    assert_eq!(lines.concat(), token);
    let path = format!("C:\\Users\\name\\{}\\final report.xlsx", "Projects\\".repeat(30));
    let short = layout::middle(&mut m, &path, Font::Desc, 300.0);
    assert!(short.starts_with("C:\\") && short.ends_with(".xlsx") && m.width(&short, Font::Desc) <= 300.0, "{short}");
}

#[test]
fn typed_words_open_the_right_section() {
    assert_eq!(opens("Settings."), Some(None));
    assert_eq!(opens("memory"), Some(Some(Section::Memory)));
    assert_eq!(opens("connectors"), Some(Some(Section::Connectors)));
    assert_eq!(opens("open my settings file"), None);
    assert_eq!(combo_label(true, false, true, false, "K").as_deref(), Some("Ctrl+Shift+K"));
    assert_eq!(combo_label(false, false, false, false, "K"), None);
    assert_eq!(combo_label(true, false, false, false, "Ctrl"), None);
}

fn phone_event(pairing: Option<PairingCode>, listening: bool) -> KratosEvent {
    KratosEvent::Phone { view: Box::new(PhoneView { enabled: true, listening, port: 47815, pairing, ..Default::default() }), open: false }
}

fn phone_row(s: &HudState, name: &str) -> Option<Row> {
    s.settings.rows().into_iter().find(|r| r.id == id(name))
}

/// The commands Settings sent to the runtime about the phone.
fn phone_commands(s: &mut HudState) -> Vec<PhoneCommand> {
    let sent = s.take_effects().into_iter();
    sent.filter_map(|e| match e {
        Effect::Command(HudCommand::Phone(c)) => Some(c),
        _ => None,
    })
    .collect()
}

#[test]
fn pairing_asks_for_a_code_draws_it_and_ends_it() {
    let mut s = HudState::new(crate::link::HudInfo::default(), crate::hud::theme::Theme::ion(), true, AssistantMode::Idle);
    s.open_settings_at(Some(Section::Phone));
    assert_eq!(phone_commands(&mut s), [PhoneCommand::Open]);
    s.apply(phone_event(None, true));
    assert!(phone_row(&s, "phone.qr").is_none());

    s.settings.click(SettingsHit::Row(id("phone.pair"), 0), 1.0);
    s.drain_settings();
    assert_eq!(phone_commands(&mut s), [PhoneCommand::Pair]);
    let code = code(290);
    s.apply(phone_event(Some(code.clone()), true));
    assert_eq!(phone_row(&s, "phone.qr").unwrap().control, Control::Qr(code.link.expose().to_string()));
    let row = phone_row(&s, "phone.pair").unwrap();
    assert!(row.label.starts_with("Code expires in 4:"), "{}", row.label);
    assert!(s.settings.animating(), "the clock keeps running");
    s.settings.click(SettingsHit::Row(id("phone.pair"), 0), 2.0);
    s.drain_settings();
    assert_eq!(phone_commands(&mut s), [PhoneCommand::CopyLink]);

    // a code that ran out is not drawn
    s.apply(phone_event(Some(super::tests::code(0)), true));
    assert!(phone_row(&s, "phone.qr").is_none());
    assert_eq!(phone_row(&s, "phone.pair").unwrap().label, "Code expired, make a new one");

    // leaving the section, or closing Settings, kills the code
    s.apply(phone_event(Some(code.clone()), true));
    s.settings.go(Section::Voice);
    s.drain_settings();
    assert_eq!(phone_commands(&mut s), [PhoneCommand::EndPairing]);
    s.settings.go(Section::Phone);
    s.drain_settings();
    s.apply(phone_event(Some(code), true));
    phone_commands(&mut s);
    s.settings.hide();
    s.drain_settings();
    assert_eq!(phone_commands(&mut s), [PhoneCommand::EndPairing]);
}

#[test]
fn a_phone_link_that_is_not_running_offers_no_dead_button() {
    let mut p = panel();
    p.go(Section::Phone);
    p.apply_phone(PhoneView { enabled: true, listening: false, port: 47815, ..Default::default() }, false);
    p.take();
    let row = p.rows().into_iter().find(|r| r.id == id("phone.pair")).unwrap();
    assert!(!row.enabled && !row.desc.is_empty());
    p.click(SettingsHit::Row(row.id, 0), 1.0);
    assert!(p.take().is_empty());
}

#[test]
fn an_empty_section_says_so_and_offers_the_next_step() {
    let mut p = empty();
    for (section, name, words) in [
        (Section::Accounts, "accounts.none", "No keys yet."),
        (Section::Connectors, "connectors.none", "Nothing connected yet."),
        (Section::Memory, "memory.empty", "Nothing learned yet."),
        (Section::Routines, "routines.empty", "No routines yet."),
        (Section::Phone, "phone.enabled", "No phone paired yet."),
    ] {
        p.go(section);
        let rows = p.rows();
        let row = rows.iter().find(|r| r.id == id(name)).unwrap_or_else(|| panic!("{} has no empty state", section.id()));
        assert!(format!("{} {}", row.label, row.desc).contains(words), "{}: {row:?}", section.id());
        assert!(rows.iter().all(|r| r.label != "Working"), "{} still says Working", section.id());
    }
    // the four examples go to the command field
    p.go(Section::Routines);
    p.take();
    p.click(SettingsHit::Row(id("routines.empty"), 1), 1.0);
    assert!(matches!(&p.take()[..], [.., PanelAction::Fill(text)] if text.starts_with("every day")));
}

#[test]
fn connectors_say_what_they_need_and_wait_while_one_is_working() {
    let mut p = typical();
    p.go(Section::Connectors);
    let row = |p: &SettingsPanel, name: &str| p.rows().into_iter().find(|r| r.id == id(name)).unwrap();
    assert_eq!(row(&p, "connector.linear").desc, "Available. Needs you to sign in.");
    assert!(row(&p, "connector.github").enabled);
    p.busy = true;
    assert!(!row(&p, "connector.github").enabled, "a press would be ignored");
}

#[test]
fn the_clipboard_guard_is_lowered_only_through_the_safety_gate() {
    let mut p = panel();
    p.go(Section::Privacy);
    p.take();
    assert!(p.on("sense.clipboard_guard"));
    p.click(SettingsHit::Row(id("sense.clipboard_guard"), 0), 1.0);
    assert_eq!(p.take(), [PanelAction::Command(HudCommand::SafetySwitch { key: "clipboard_guard".into(), on: false })]);
}

#[test]
fn a_late_phone_reply_never_pulls_the_screen_back() {
    let mut p = panel();
    p.go(Section::Phone);
    p.go(Section::Voice);
    assert!(!p.apply_phone(PhoneView::default(), true));
    assert_eq!(p.section, Section::Voice);
    // one nobody asked for does come forward
    assert!(p.apply_phone(PhoneView::default(), true));
    assert_eq!(p.section, Section::Phone);
}
