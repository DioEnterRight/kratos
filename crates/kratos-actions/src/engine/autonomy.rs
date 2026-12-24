//! Autonomy & evolution: Prometheus plugins, Chronos context, the voice
//! matrix, proactive briefings and the parallel drone swarm.

use super::desktop::capitalize;
use super::{outcome, unknown_op, Args, CapabilityEngine};
use crate::host::truncate;
use kratos_core::{ActiveContext, CapabilityOutcome, FeedKind, KratosError, KratosEvent, Result};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::time::{Duration, Instant};

// ---------------------------------------------------------------------------
// Prometheus
// ---------------------------------------------------------------------------

pub fn self_evolution(e: &CapabilityEngine, a: &Args, confirmed: bool) -> Result<CapabilityOutcome> {
    if !e.ctx.config.prometheus.enabled {
        return Err(KratosError::NotConfigured("set [prometheus] enabled = true to run sandboxed plugins".into()));
    }
    let p = &e.prometheus;
    match a.op("list").as_str() {
        "list" => {
            let list = p.list();
            let names: Vec<String> = list
                .iter()
                .map(|i| format!("{} ({})", i.name, if i.string_abi { "text".to_string() } else { i.functions.join("/") }))
                .collect();
            outcome(format!("{} plugin(s) in {}: {}.", list.len(), p.dir().display(), names.join(", ")), json!(list))
        }
        "run" => {
            let name = a.req("plugin").or_else(|_| a.req("name"))?;
            let input = a.raw_str("input").or_else(|| a.raw_str("text")).unwrap_or_default();
            let run = p.run(&name, &input)?;
            let shown = match &run.output {
                Value::String(s) => truncate(s, 400),
                other => truncate(&other.to_string(), 400),
            };
            outcome(format!("Plugin {} returned: {shown} ({} fuel, {:.1} ms).", run.plugin, run.fuel_used, run.elapsed_ms), json!(run))
        }
        "call" => {
            let name = a.req("plugin").or_else(|_| a.req("name"))?;
            let function = a.req("function")?;
            let args: Vec<f64> =
                a.0.get("args").and_then(Value::as_array).map(|v| v.iter().filter_map(Value::as_f64).collect()).unwrap_or_default();
            let run = p.call(&name, &function, &args)?;
            outcome(
                format!("{name}.{function}({}) = {}", args.iter().map(|x| x.to_string()).collect::<Vec<_>>().join(", "), run.output),
                json!(run),
            )
        }
        "create" | "evolve" => {
            let name = a.req("name")?;
            let source =
                a.raw_str("wat").or_else(|| a.raw_str("source")).ok_or_else(|| KratosError::Denied("`wat` source is required".into()))?;
            let info = p.create(&name, &source)?;
            e.ctx.bus.feed(
                FeedKind::Proactive,
                "Prometheus",
                format!("New tool forged: {} ({})", info.name, info.functions.join(", ")),
                Some(true),
                None,
            );
            outcome(
                format!("Forged plugin {} with export(s) {}. It runs sandboxed with a fuel budget.", info.name, info.functions.join(", ")),
                json!(info),
            )
        }
        "delete" | "remove" => {
            let name = a.req("name")?;
            if let Some(pending) = e.confirm(
                confirmed,
                "self_evolution",
                a.0,
                format!("Delete plugin {name}"),
                "Deleting a plugin removes its source file.".into(),
            ) {
                return Ok(pending);
            }
            let msg = p.delete(&name)?;
            outcome(msg + ".", Value::Null)
        }
        other => Err(unknown_op("self_evolution", other, "list | run | call | create | delete")),
    }
}

// ---------------------------------------------------------------------------
// Chronos
// ---------------------------------------------------------------------------

#[derive(Default)]
pub struct ChronosState {
    pub current_app: String,
    pub current_title: String,
    pub since: Option<Instant>,
    pub last_tick: Option<Instant>,
    pub focus_today: BTreeMap<String, u64>,
    pub day: String,
    pub overdrive_active: bool,
    pub overdrive_last_seen: Option<Instant>,
    /// Raising the plan failed: not tried (or announced) again in this stretch.
    pub overdrive_refused: bool,
    pub nudged_minutes: u64,
    pub last_emit: Option<Instant>,
    pub last_persist: Option<Instant>,
    pub watchdog_seen: HashMap<String, Instant>,
    pub last_context: Option<ActiveContext>,
}

/// Coarse activity category for a process image name.
pub fn categorize(app: &str) -> &'static str {
    let a = app.to_lowercase();
    let a = a.trim_end_matches(".exe");
    let has = |list: &[&str]| list.iter().any(|x| a == *x || a.starts_with(x));
    if has(&[
        "code",
        "devenv",
        "idea",
        "pycharm",
        "rider",
        "clion",
        "rustrover",
        "goland",
        "webstorm",
        "nvim",
        "vim",
        "zed",
        "cursor",
        "windowsterminal",
        "wt",
        "cmd",
        "powershell",
        "pwsh",
        "robloxstudio",
        "sublime_text",
        "notepad++",
        "alacritty",
        "wezterm",
    ]) {
        "coding"
    } else if has(&["chrome", "msedge", "firefox", "brave", "opera", "vivaldi", "arc"]) {
        "browsing"
    } else if has(&["spotify", "vlc", "mpc-hc", "wmplayer", "music.ui", "itunes", "netflix", "foobar2000", "potplayer"]) {
        "media"
    } else if has(&["slack", "teams", "ms-teams", "discord", "whatsapp", "telegram", "outlook", "zoom", "signal", "thunderbird"]) {
        "communication"
    } else if has(&[
        "blender",
        "photoshop",
        "afterfx",
        "premiere",
        "figma",
        "obs64",
        "obs",
        "resolve",
        "illustrator",
        "krita",
        "gimp",
        "unity",
        "unrealeditor",
        "audacity",
        "fl64",
        "ableton",
    ]) {
        "creative"
    } else if has(&["steam", "epicgameslauncher", "battle.net", "riotclient", "minecraft", "robloxplayerbeta"]) {
        "gaming"
    } else if has(&["explorer", "taskmgr", "kratos", "systemsettings", "mmc", "control", "searchhost", "shellexperiencehost", "lockapp"]) {
        "system"
    } else if a.is_empty() {
        "idle"
    } else {
        "other"
    }
}

/// The owner's power plan from before overdrive, kept on disk so that a quit
/// or a crash cannot lose it.
const PLAN_BEFORE: &str = "chronos:plan_before";

/// Switch to the fast power plan and remember the one it replaces.
fn raise_plan(e: &CapabilityEngine) -> Result<String> {
    let state = || e.ctx.hooks.system_control("power_plan_state", &Value::Null).ok();
    let kv = &e.ctx.memory;
    let already = kv.kv_get(PLAN_BEFORE).ok().flatten().is_some();
    let before = if already { None } else { state() };
    if let Some(before) = &before {
        // On disk before anything changes.
        kv.kv_set(PLAN_BEFORE, &json!({ "before": before })).map_err(|x| KratosError::Other(x.to_string()))?;
    }
    match e.ctx.hooks.power_plan(true) {
        Ok(msg) => {
            if let Some(before) = before {
                let _ = kv.kv_set(PLAN_BEFORE, &json!({ "before": before, "after": state() }));
            }
            Ok(msg)
        }
        Err(err) => {
            if before.is_some() {
                let _ = kv.kv_delete(PLAN_BEFORE);
            }
            Err(err)
        }
    }
}

/// Put back exactly the plan [`raise_plan`] replaced, unless the owner chose
/// another one since.
fn give_plan_back(e: &CapabilityEngine) -> Result<String> {
    let kv = &e.ctx.memory;
    let Some(saved) = kv.kv_get(PLAN_BEFORE).ok().flatten() else { return e.ctx.hooks.power_plan(false) };
    let now = e.ctx.hooks.system_control("power_plan_state", &Value::Null)?;
    let chosen_since = saved.get("after").is_some_and(|after| !after.is_null() && *after != now);
    if !chosen_since {
        e.ctx.hooks.system_control("power_plan_restore", &saved["before"])?;
    }
    let _ = kv.kv_delete(PLAN_BEFORE);
    Ok(if chosen_since { "you changed the power plan yourself, so I left it" } else { "your own power plan is back" }.into())
}

/// Undo overdrive when KRATOS quits, and at the next start after a crash.
pub(crate) fn restore_power_plan(e: &CapabilityEngine) {
    if e.ctx.memory.kv_get(PLAN_BEFORE).ok().flatten().is_none() {
        return;
    }
    match give_plan_back(e) {
        Ok(msg) => tracing::info!("overdrive ended: {msg}"),
        Err(err) => tracing::warn!("the power plan could not be restored: {err}"),
    }
    if let Ok(mut st) = e.chronos.lock() {
        st.overdrive_active = false;
    }
}

pub(crate) fn chronos_tick(e: &CapabilityEngine) -> Option<ActiveContext> {
    let cfg = &e.ctx.config.chronos;
    if !cfg.enabled {
        return None;
    }
    let window = e.ctx.hooks.active_window().ok().flatten();
    let (app, title) = window.map(|w| (w.app, w.title)).unwrap_or_default();
    let now = Instant::now();
    let today = chrono::Local::now().format("%Y-%m-%d").to_string();
    let mut st = e.chronos.lock().ok()?;
    if st.day != today {
        st.day = today.clone();
        // What was counted before a restart still counts.
        let saved = e.ctx.memory.kv_get(&format!("chronos:focus:{today}")).ok().flatten();
        st.focus_today = saved.and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default();
    }
    let dt = st.last_tick.map(|t| now.duration_since(t).as_secs()).unwrap_or(0).min(30);
    st.last_tick = Some(now);
    if !st.current_app.is_empty() && dt > 0 {
        let key = st.current_app.clone();
        *st.focus_today.entry(key).or_insert(0) += dt;
    }
    let switched = app != st.current_app;
    if switched {
        st.current_app = app.clone();
        st.since = Some(now);
        st.nudged_minutes = 0;
    }
    st.current_title = title.clone();
    let focus_secs = st.since.map(|s| now.duration_since(s).as_secs()).unwrap_or(0);
    let category = categorize(&app);
    let overdrive = cfg.overdrive_apps.iter().any(|o| o.eq_ignore_ascii_case(&app));
    let address = e.address();

    // Overdrive: engage on a heavy app, release after an idle window.
    if overdrive {
        st.overdrive_last_seen = Some(now);
        if !st.overdrive_active && !st.overdrive_refused && cfg.switch_power_plan {
            let raised = raise_plan(e);
            st.overdrive_active = raised.is_ok();
            st.overdrive_refused = raised.is_err();
            let msg = match raised {
                Ok(_) => format!("{app} is in front, so I've switched to full power."),
                Err(err) => format!("{app} is in front, but Windows wouldn't switch to full power ({err})."),
            };
            if cfg.trim_working_set {
                let _ = e.ctx.hooks.trim_working_set();
            }
            e.ctx.bus.feed(FeedKind::Proactive, "Chronos", msg, Some(true), None);
        }
    } else if (st.overdrive_active || st.overdrive_refused)
        && st.overdrive_last_seen.is_some_and(|t| now.duration_since(t) >= Duration::from_secs(cfg.idle_release_secs.max(30)))
    {
        let was_active = std::mem::take(&mut st.overdrive_active);
        st.overdrive_refused = false;
        if was_active {
            let (msg, ok) = match give_plan_back(e) {
                Ok(msg) => (format!("The heavy work is done: {msg}."), true),
                Err(err) => (format!("The heavy work is done, but the power plan could not be restored ({err})."), false),
            };
            e.ctx.bus.feed(FeedKind::Proactive, "Chronos", msg, Some(ok), None);
        }
    }

    // Focus nudges for long coding/creative streaks.
    let minutes = focus_secs / 60;
    if matches!(category, "coding" | "creative") {
        for mark in [50u64, 90, 150] {
            if minutes >= mark && st.nudged_minutes < mark {
                st.nudged_minutes = mark;
                let text = format!(
                    "You've been in {} for {mark} minutes, {address}. A two-minute stretch keeps the edge sharp.",
                    capitalize(app.trim_end_matches(".exe"))
                );
                let text = kratos_core::firsthour::tidy_address(&text, &address);
                e.ctx.bus.feed(FeedKind::Proactive, "Chronos", text.clone(), None, None);
                e.ctx.bus.toast(kratos_core::ToastLevel::Info, text);
            }
        }
    }

    if st.last_persist.is_none_or(|t| now.duration_since(t) >= Duration::from_secs(120)) {
        st.last_persist = Some(now);
        let _ = e.ctx.memory.kv_set(&format!("chronos:focus:{today}"), &json!(st.focus_today));
    }

    let ctx = ActiveContext { app: app.clone(), title: truncate(&title, 120), category: category.to_string(), focus_secs, overdrive };
    let changed = st.last_context.as_ref().is_none_or(|c| c.app != ctx.app || c.title != ctx.title);
    if changed || st.last_emit.is_none_or(|t| now.duration_since(t) >= Duration::from_secs(10)) {
        st.last_emit = Some(now);
        st.last_context = Some(ctx.clone());
        drop(st);
        e.ctx.bus.emit(KratosEvent::Context { context: ctx.clone() });
    }
    Some(ctx)
}

pub fn chronos(e: &CapabilityEngine, a: &Args) -> Result<CapabilityOutcome> {
    match a.op("status").as_str() {
        "status" | "context" => {
            let ctx = chronos_tick(e).unwrap_or_default();
            let top = top_focus(e, 3);
            outcome(
                format!(
                    "{} in front ({}) for {}. {}{}",
                    if ctx.app.is_empty() { "Nothing".to_string() } else { ctx.app.clone() },
                    ctx.category,
                    crate::timeparse::format_duration(Duration::from_secs(ctx.focus_secs)),
                    if ctx.overdrive { "Overdrive app detected. " } else { "" },
                    if top.is_empty() { String::new() } else { format!("Today: {}.", top.join(", ")) }
                ),
                json!({ "context": ctx, "today": e.chronos.lock().map(|s| s.focus_today.clone()).unwrap_or_default() }),
            )
        }
        "overdrive" => {
            let on = a.bool("on").unwrap_or(true);
            let msg = if on { raise_plan(e)? } else { give_plan_back(e)? };
            if let Ok(mut st) = e.chronos.lock() {
                st.overdrive_active = on;
                st.overdrive_last_seen = Some(Instant::now());
            }
            outcome(format!("{}.", capitalize(&msg)), json!({ "overdrive": on }))
        }
        "history" | "today" => {
            let top = top_focus(e, 8);
            outcome(
                if top.is_empty() { "No focus data yet today.".to_string() } else { format!("Focus today: {}.", top.join(", ")) },
                json!(e.chronos.lock().map(|s| s.focus_today.clone()).unwrap_or_default()),
            )
        }
        other => Err(unknown_op("chronos_predictive", other, "status | overdrive | history")),
    }
}

fn top_focus(e: &CapabilityEngine, n: usize) -> Vec<String> {
    let map = e.chronos.lock().map(|s| s.focus_today.clone()).unwrap_or_default();
    let mut items: Vec<(String, u64)> = map.into_iter().filter(|(k, _)| !k.is_empty()).collect();
    items.sort_by_key(|x| std::cmp::Reverse(x.1));
    items
        .into_iter()
        .take(n)
        .map(|(k, v)| format!("{} {}", k.trim_end_matches(".exe"), crate::timeparse::format_duration(Duration::from_secs(v - v % 60 + 60))))
        .collect()
}

// ---------------------------------------------------------------------------
// Voice matrix
// ---------------------------------------------------------------------------

pub fn voice_matrix(e: &CapabilityEngine, a: &Args) -> Result<CapabilityOutcome> {
    match a.op("speak").as_str() {
        "speak" | "say" => {
            let text = a.raw_str("text").or_else(|| a.query()).ok_or_else(|| KratosError::Denied("`text` is required".into()))?;
            let msg = e.say(&text)?;
            outcome(format!("Speaking: \"{}\".", truncate(&text, 120)), json!({ "engine": msg }))
        }
        "preset" | "set_preset" => {
            let name = a.req("name")?;
            let preset = kratos_voice::VoicePreset::parse(&name)
                .ok_or_else(|| KratosError::Denied(format!("unknown voice preset `{name}` (executive, tactical, warm, bypass)")))?;
            e.ctx.memory.kv_set("voice:preset", &json!(preset.label())).map_err(|x| KratosError::Other(x.to_string()))?;
            outcome(format!("Voice matrix set to {}.", preset.label()), json!({ "preset": preset.label() }))
        }
        "presets" => {
            outcome("Voice presets: executive (default), tactical, warm, bypass.", json!(["executive", "tactical", "warm", "bypass"]))
        }
        "voices" => {
            let v = e.ctx.hooks.system_control("voices", &Value::Null)?;
            let names: Vec<String> =
                v.as_array().map(|x| x.iter().filter_map(|n| n.as_str().map(str::to_string)).collect()).unwrap_or_default();
            outcome(format!("{} installed voice(s): {}.", names.len(), names.join(", ")), v)
        }
        other => Err(unknown_op("voice_matrix", other, "speak | preset | presets | voices")),
    }
}

// ---------------------------------------------------------------------------
// Proactive briefing
// ---------------------------------------------------------------------------

/// Spoken when the reminder store cannot be read: never pretend there are none.
pub(crate) const REMINDERS_UNAVAILABLE: &str = "Reminders unavailable right now (the reminder store could not be read).";

/// The briefing's reminder sentence. A store error says "unavailable" instead
/// of silently reading as "no reminders".
fn reminders_part(open: kratos_memory::Result<Vec<kratos_memory::Reminder>>, now: i64) -> Option<String> {
    let reminders = match open {
        Ok(r) => r,
        Err(err) => {
            tracing::warn!("briefing: reminders could not be read: {err}");
            return Some(REMINDERS_UNAVAILABLE.into());
        }
    };
    let soon: Vec<_> = reminders.iter().filter(|r| r.due_at <= now + 18 * 3600).collect();
    crate::timeparse::reminders_line(&soon, now)
}

pub(crate) fn compose_briefing(e: &CapabilityEngine, include_weather: bool) -> String {
    let now = chrono::Local::now();
    let hour = chrono::Timelike::hour(&now);
    let greeting = kratos_core::firsthour::day_greeting(hour);
    let cfg = &e.ctx.config;
    let address = if cfg.general.user_name.trim().is_empty() { e.address() } else { cfg.general.user_name.trim().to_string() };
    let hello = kratos_core::firsthour::tidy_address(&format!("{greeting}, {address}."), &address);
    let mut parts = vec![format!("{hello} It's {} on {}.", now.format("%H:%M"), now.format("%A, %-d %B"))];

    // no place set = nothing is looked up
    if include_weather && crate::network::weather_place_known(&cfg.weather) {
        let w = &cfg.weather;
        if let Ok(v) = crate::network::weather(w.latitude, w.longitude, &w.place) {
            if let Some(s) = v["summary"].as_str() {
                parts.push(format!("Outside: {s}."));
            }
        }
    }

    let snap = e.snapshot();
    let mem = snap.memory_fraction() * 100.0;
    let vitals = if snap.cpu_percent > 85.0 || mem > 90.0 {
        format!("The PC is working hard: processor {:.0}%, memory {mem:.0}%.", snap.cpu_percent)
    } else {
        format!(
            "All is well: processor {:.0}%, memory {mem:.0}%{}.",
            snap.cpu_percent,
            if snap.disk_total_gb > 0.0 { format!(", disks {:.0}% full", snap.disk_fraction() * 100.0) } else { String::new() }
        )
    };
    parts.push(vitals);

    if let Some(line) = reminders_part(e.ctx.memory.reminders_open(20), kratos_core::unix_secs()) {
        parts.push(line);
    }
    let timers = e.timers();
    if !timers.is_empty() {
        parts.push(format!("{} timer{} running.", timers.len(), if timers.len() == 1 { "" } else { "s" }));
    }
    if !cfg.general.briefing_projects {
        // walking the project folders is for owners who asked for it
    } else if let Ok(out) = super::knowledge::git_cap(e, &Args(&json!({"op": "scan"}))) {
        let dirty: Vec<String> = out
            .data
            .as_array()
            .map(|r| {
                r.iter()
                    .filter(|x| x["dirty"].as_u64().unwrap_or(0) > 0)
                    .filter_map(|x| std::path::Path::new(x["path"].as_str()?).file_name().map(|n| n.to_string_lossy().to_string()))
                    .collect()
            })
            .unwrap_or_default();
        if !dirty.is_empty() {
            parts.push(format!("Unsaved Git work in {}.", dirty.iter().take(3).cloned().collect::<Vec<_>>().join(", ")));
        }
    }
    if let Some(day) = chrono::Local::now().date_naive().pred_opt() {
        // the consolidated episode of yesterday (long-term memory only)
        let tag = format!("day-{}", day.format("%Y-%m-%d"));
        let opts = kratos_memory::RecallOptions { tags: vec![tag], ..kratos_memory::RecallOptions::new(1) };
        if let Some(ep) = e.mind.with_store(|s| s.list(&opts, 0)).ok().flatten().and_then(|v| v.into_iter().next()) {
            parts.push(format!("Yesterday: {}", truncate(ep.content.split_once(": ").map_or(ep.content.as_str(), |(_, rest)| rest), 160)));
        }
    }
    if let Ok(recent) = e.mind.recent_turns(1) {
        if let Some(t) = recent.first().filter(|t| t.role == "user") {
            parts.push(format!("You last asked: “{}”.", truncate(&t.content, 60)));
        }
    }
    parts.push("Standing by.".into());
    parts.join(" ")
}

pub fn proactive(e: &CapabilityEngine, a: &Args) -> Result<CapabilityOutcome> {
    match a.op("briefing").as_str() {
        "briefing" | "brief" | "status" => {
            let text = compose_briefing(e, a.bool("weather").unwrap_or(true));
            outcome(text.clone(), json!({ "briefing": text }))
        }
        other => Err(unknown_op("proactive", other, "briefing")),
    }
}

// ---------------------------------------------------------------------------
// Drone swarm
// ---------------------------------------------------------------------------

/// Capabilities (and operations) that are read-only and safe in parallel.
fn swarm_safe(id: &str, args: &Value) -> bool {
    let op = Args(args).op("");
    match id {
        "web_search" => matches!(op.as_str(), "" | "search" | "query" | "web"),
        "cloud_watchtower" => matches!(op.as_str(), "" | "check" | "status" | "probe" | "test" | "list"),
        "weather_report" | "git_sentinel" | "network_auditor" | "system_monitor" | "code_helper" | "background_monitor"
        | "system_utility" | "airspace_sentinel" | "network_scanner" => true,
        "process_manager" => matches!(op.as_str(), "" | "list" | "find"),
        "file_controller" => matches!(op.as_str(), "list" | "search" | "trash_list"),
        "file_processor" => matches!(op.as_str(), "" | "info" | "hash" | "preview" | "duplicates"),
        "cerebro_memory" => matches!(op.as_str(), "" | "recall" | "search" | "recent" | "links" | "stats"),
        "workspace_recall" => matches!(op.as_str(), "" | "recent"),
        "self_evolution" => matches!(op.as_str(), "list" | "run" | "call"),
        _ => false,
    }
}

pub fn swarm(e: &CapabilityEngine, a: &Args) -> Result<CapabilityOutcome> {
    match a.op("run").as_str() {
        "run" => {
            let tasks =
                a.0.get("tasks")
                    .and_then(Value::as_array)
                    .cloned()
                    .ok_or_else(|| KratosError::Denied("`tasks` must be a list of {id, args}".into()))?;
            if tasks.is_empty() || tasks.len() > 8 {
                return Err(KratosError::Denied("the swarm takes 1-8 tasks".into()));
            }
            for t in &tasks {
                let id = t.get("id").and_then(Value::as_str).unwrap_or("");
                let args = t.get("args").cloned().unwrap_or_else(|| json!({}));
                if !swarm_safe(id, &args) {
                    return Err(KratosError::Denied(format!("`{id}` is not a read-only swarm task")));
                }
            }
            let started = Instant::now();
            // drones act for whoever gave the order, never for nobody
            let origin = kratos_core::autopilot::current();
            let results: Vec<Value> = std::thread::scope(|scope| {
                let handles: Vec<_> = tasks
                    .iter()
                    .map(|t| {
                        scope.spawn(move || {
                            let _origin = kratos_core::autopilot::enter(origin);
                            let id = t.get("id").and_then(Value::as_str).unwrap_or("").to_string();
                            let args = t.get("args").cloned().unwrap_or_else(|| json!({}));
                            let t0 = Instant::now();
                            let out = e.invoke(&id, &args);
                            json!({ "id": id, "ok": out.ok, "summary": out.summary, "data": out.data, "ms": t0.elapsed().as_secs_f64() * 1000.0 })
                        })
                    })
                    .collect();
                handles.into_iter().map(|h| h.join().unwrap_or_else(|_| json!({ "ok": false, "summary": "drone crashed" }))).collect()
            });
            let ok = results.iter().filter(|r| r["ok"] == json!(true)).count();
            let lines: Vec<String> = results
                .iter()
                .map(|r| format!("{}: {}", r["id"].as_str().unwrap_or(""), truncate(r["summary"].as_str().unwrap_or(""), 140)))
                .collect();
            outcome(
                format!(
                    "Swarm returned {ok}/{} in {:.0} ms. {}",
                    results.len(),
                    started.elapsed().as_secs_f64() * 1000.0,
                    lines.join(" | ")
                ),
                json!(results),
            )
        }
        other => Err(unknown_op("drone_swarm", other, "run")),
    }
}

#[cfg(test)]
mod tests {
    use super::super::test_support::engine;
    use super::*;

    #[test]
    fn categories_cover_common_apps() {
        assert_eq!(categorize("Code.exe"), "coding");
        assert_eq!(categorize("chrome.exe"), "browsing");
        assert_eq!(categorize("Spotify.exe"), "media");
        assert_eq!(categorize("blender.exe"), "creative");
        assert_eq!(categorize("RobloxStudioBeta.exe"), "coding");
        assert_eq!(categorize("mystery.exe"), "other");
    }

    #[test]
    fn prometheus_through_the_engine() {
        let (_d, e) = engine();
        let list = e.invoke("self_evolution", &json!({"op": "list"}));
        assert!(list.ok, "{}", list.summary);
        let run = e.invoke("self_evolution", &json!({"op": "run", "plugin": "rot13", "input": "Kratos"}));
        assert!(run.ok, "{}", run.summary);
        assert!(run.summary.contains("Xengbf"));
        let forged = e.invoke("self_evolution", &json!({"op": "create", "name": "double", "wat": "(module (func (export \"double\") (param i64) (result i64) local.get 0 i64.const 2 i64.mul))"}));
        assert!(forged.ok, "{}", forged.summary);
        let call = e.invoke("self_evolution", &json!({"op": "call", "plugin": "double", "function": "double", "args": [21]}));
        assert!(call.summary.contains("42"), "{}", call.summary);
        assert!(e.invoke("self_evolution", &json!({"op": "delete", "name": "double"})).needs_confirmation);
    }

    #[test]
    fn briefing_mentions_time_and_vitals() {
        let (_d, e) = engine();
        let text = e.briefing(false);
        assert!(text.contains("It's"));
        assert!(text.contains("processor"));
        assert!(!text.contains(", ."), "no gap where a form of address would be: {text}");
        assert!(!text.contains("Outside:"), "no weather lookup without a place: {text}");
        assert!(!text.contains("Git"), "the project folders are not walked unasked: {text}");
        assert!(!text.contains("unavailable"), "a healthy store never says unavailable: {text}");
    }

    #[test]
    fn a_reminder_store_error_reads_as_unavailable_not_as_none() {
        let now = 1_700_000_000;
        let err = reminders_part(Err(kratos_memory::MemoryError::Other("disk gone".into())), now);
        assert_eq!(err.as_deref(), Some(REMINDERS_UNAVAILABLE));
        assert_eq!(reminders_part(Ok(Vec::new()), now), None);
        let r = kratos_memory::Reminder {
            id: 1,
            text: "call the plumber".into(),
            due_at: now + 3600,
            created_at: now,
            done: false,
            notified: false,
        };
        let line = reminders_part(Ok(vec![r.clone()]), now).expect("one reminder ahead");
        assert!(line.starts_with("1 reminder ahead") && line.contains("call the plumber"), "{line}");
        // one whose time has passed is not "ahead"
        let old = kratos_memory::Reminder { text: "pay rent".into(), due_at: now - 7200, notified: true, ..r.clone() };
        let line = reminders_part(Ok(vec![old, r]), now).unwrap();
        assert!(line.starts_with("1 reminder ahead; next: call the plumber"), "{line}");
        assert!(line.contains("1 reminder not marked done; latest: pay rent was due"), "{line}");
    }

    #[test]
    fn swarm_runs_read_only_tasks_in_parallel_and_refuses_others() {
        let (_d, e) = engine();
        let out = e.invoke(
            "drone_swarm",
            &json!({"op": "run", "tasks": [{"id": "system_monitor", "args": {}}, {"id": "cerebro_memory", "args": {"op": "stats"}}]}),
        );
        assert!(out.ok, "{}", out.summary);
        assert_eq!(out.data.as_array().unwrap().len(), 2);
        let bad = e.invoke("drone_swarm", &json!({"op": "run", "tasks": [{"id": "system_command", "args": {"command": "echo"}}]}));
        assert!(!bad.ok);
    }

    #[test]
    fn chronos_status_works_without_a_window_backend() {
        let (_d, e) = engine();
        let out = e.invoke("chronos_predictive", &json!({"op": "status"}));
        assert!(out.ok, "{}", out.summary);
    }

    /// Remembers a power plan like Windows does.
    struct Plans(std::sync::Mutex<String>);
    impl crate::host::PlatformHooks for Plans {
        fn system_control(&self, op: &str, arg: &Value) -> Result<Value> {
            let mut plan = self.0.lock().unwrap();
            match op {
                "power_plan_state" => return Ok(json!({ "scheme": *plan })),
                "power_plan" if *plan == "locked" => return Err(KratosError::Denied("policy".into())),
                "power_plan" => *plan = if arg["performance"] == json!(true) { "high" } else { "balanced" }.into(),
                "power_plan_restore" => *plan = arg["scheme"].as_str().unwrap().into(),
                _ => return Err(KratosError::NotConfigured(op.into())),
            }
            Ok(json!({ "summary": "done" }))
        }
    }

    #[test]
    fn overdrive_gives_back_the_plan_it_replaced() {
        let plans = std::sync::Arc::new(Plans(std::sync::Mutex::new("vendor-silent".into())));
        let (_d, e) = super::super::test_support::engine_with(plans.clone());
        let now = || plans.0.lock().unwrap().clone();
        let overdrive = |on: bool| e.invoke("chronos_predictive", &json!({"op": "overdrive", "on": on}));
        assert!(overdrive(true).ok && now() == "high");
        assert!(overdrive(true).ok, "twice must not remember the fast plan as the owner's");
        assert!(overdrive(false).ok);
        assert_eq!(now(), "vendor-silent");
        // quit (or crash) in overdrive
        overdrive(true);
        restore_power_plan(&e);
        assert_eq!(now(), "vendor-silent");
        // the owner picked another plan meanwhile
        overdrive(true);
        *plans.0.lock().unwrap() = "saver".into();
        restore_power_plan(&e);
        assert_eq!(now(), "saver");
        // Windows refuses: nothing is remembered, nothing is "restored"
        *plans.0.lock().unwrap() = "locked".into();
        assert!(!overdrive(true).ok);
        restore_power_plan(&e);
        assert_eq!(now(), "locked");
    }

    #[test]
    fn focus_time_survives_a_restart() {
        let (_d, e, _m) = super::super::test_support::mock_engine();
        let today = chrono::Local::now().format("%Y-%m-%d");
        e.ctx.memory.kv_set(&format!("chronos:focus:{today}"), &json!({ "Code.exe": 18_000 })).unwrap();
        e.tick_chronos();
        let out = e.invoke("chronos_predictive", &json!({"op": "history"}));
        assert!(out.data["Code.exe"].as_u64() >= Some(18_000), "{}", out.data);
    }

    #[test]
    fn the_swarm_only_reads() {
        assert!(swarm_safe("web_search", &json!({"query": "x"})));
        assert!(!swarm_safe("web_search", &json!({"op": "open", "query": "x"})));
        assert!(swarm_safe("cloud_watchtower", &json!({"op": "check"})));
        assert!(!swarm_safe("cloud_watchtower", &json!({"op": "add", "url": "x"})));
    }
}
