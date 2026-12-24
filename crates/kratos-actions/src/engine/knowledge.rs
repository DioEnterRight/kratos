//! Files, knowledge, code and memory capabilities.

use super::desktop::capitalize;
use super::{is_probe_pending, outcome, probe, unknown_op, Args, CapabilityEngine};
use crate::files;
use crate::host::{expand_user_path, home_dir, launch_risk, run_program, truncate};
use kratos_core::{CapabilityOutcome, KratosConfig, KratosError, Result};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

fn expand(path: &str) -> PathBuf {
    expand_user_path(path)
}

fn mem_err(x: kratos_memory::MemoryError) -> KratosError {
    KratosError::Other(x.to_string())
}

/// KRATOS's own secrets, config, memory database and DPAPI blobs, as real paths.
fn kratos_secret_paths(e: &CapabilityEngine) -> Vec<PathBuf> {
    let config_dir = KratosConfig::config_dir_for(&e.ctx.config_path);
    [config_dir.join(".env"), e.ctx.config_path.clone(), e.data_dir.join("secrets"), e.ctx.config.resolved_memory_db(&e.ctx.config_path)]
        .into_iter()
        .map(|p| files::real_path(&p).unwrap_or(p))
        .collect()
}

/// They never leave through file capabilities (MCP and prompt-injected tool
/// calls reach these ops). `path` must be resolved.
fn deny_kratos_secrets(e: &CapabilityEngine, path: &Path) -> Result<()> {
    let name = |p: &Path| p.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
    // `cerebro.db-wal` and `.env.bak` hold the same data as the file they sit next to.
    let beside = |secret: &Path| {
        path.parent().zip(secret.parent()).is_some_and(|(a, b)| files::is_inside(a, b) && files::is_inside(b, a))
            && name(path).starts_with(&name(secret))
    };
    if kratos_secret_paths(e).iter().any(|s| files::is_inside(path, s) || beside(s)) {
        return Err(KratosError::Denied(format!(
            "{} holds KRATOS secrets, config or memory and is not readable through capabilities",
            path.display()
        )));
    }
    Ok(())
}

/// The same for a whole folder that is copied or moved: no secret below it.
fn deny_kratos_secrets_below(e: &CapabilityEngine, folder: &Path) -> Result<()> {
    deny_kratos_secrets(e, folder)?;
    if kratos_secret_paths(e).iter().any(|s| s.exists() && files::is_inside(s, folder)) {
        return Err(KratosError::Denied(format!(
            "{} contains KRATOS secrets, config or memory; I don't copy or move those",
            folder.display()
        )));
    }
    Ok(())
}

/// Credential stores the user may still want to inspect, but only after
/// seeing a card (a prompt-injected "read ~/.ssh/id_ed25519" lands here).
/// Also takes a path relative to a folder that is being copied.
fn credential_store(path: &Path) -> Option<String> {
    let lower = format!("/{}/", path.to_string_lossy().replace('\\', "/").to_lowercase());
    let name = path.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
    let env_file = name == ".env"
        || name.strip_prefix(".env.").is_some_and(|kind| !matches!(kind, "example" | "sample" | "template" | "dist" | "defaults"));
    let hit = [
        "/.ssh/",
        "/.aws/",
        "/.azure/",
        "/.kube/",
        "/.docker/",
        "/.gnupg/",
        "/microsoft/credentials/",
        "/microsoft/protect/",
        "/user data/",
        "/mozilla/firefox/profiles/",
    ]
    .iter()
    .any(|d| lower.contains(d))
        || env_file
        || [
            ".git-credentials",
            ".npmrc",
            ".pypirc",
            ".netrc",
            "_netrc",
            "login data",
            "cookies",
            "local state",
            "key4.db",
            "logins.json",
            "id_rsa",
            "id_ed25519",
            "id_ecdsa",
        ]
        .contains(&name.as_str())
        || [".kdbx", ".pem", ".key", ".pfx", ".p12", ".ovpn", ".rdp"].iter().any(|x| name.ends_with(x));
    hit.then(|| format!("{} looks like a credential store; reading it hands its contents to the model", path.display()))
}

/// Destinations where a copied file runs or changes behaviour later.
fn persistence_target(path: &Path) -> Option<String> {
    let lower = path.to_string_lossy().replace('\\', "/").to_lowercase();
    let hit = [
        "/start menu/programs/startup",
        "/microsoft/windows/start menu",
        "/windowspowershell/",
        "/documents/powershell/",
        "/.git/hooks",
        "/.ssh/",
        "/system32",
        "/syswow64",
        "/program files",
    ]
    .iter()
    .any(|d| lower.contains(d))
        || lower.ends_with("/.env")
        || lower.ends_with("/.gitconfig")
        || lower.ends_with("kratos.toml");
    hit.then(|| format!("{} is a startup, system or configuration location", path.display()))
}

/// Why writing `to` needs the owner: it would run or change behaviour later.
fn risky_destination(to: &Path) -> Option<String> {
    persistence_target(to).or_else(|| {
        kratos_core::safety::destructive_reason(&kratos_core::Action::OpenApp { app: to.to_string_lossy().to_string(), args: vec![] })
    })
}

fn refuse_protected(real: &Path, verb: &str) -> Result<()> {
    match files::protected_reason(real) {
        Some(why) => Err(KratosError::Denied(format!("I won't {verb} that: {why}"))),
        None => Ok(()),
    }
}

/// A path argument of a file operation, resolved to where it really is.
struct Place {
    path: PathBuf,
    /// Another computer. Until the owner agreed, `path` is only cleaned-up
    /// text: looking at it would already make Windows sign in there.
    network: bool,
}

impl Place {
    /// `None` when the call has no `key`. `entry` keeps a link a link.
    fn of(a: &Args, key: &str, entry: bool, confirmed: bool) -> Result<Option<Self>> {
        let Some(raw) = a.path(key) else { return Ok(None) };
        let network = files::is_network(&raw);
        if network && !confirmed {
            return Ok(Some(Self { path: files::spelled_out(&raw)?, network }));
        }
        let path = if entry { files::real_entry(&raw)? } else { files::real_path(&raw)? };
        if !network && a.bool("resolved") == Some(true) && path != raw {
            return Err(KratosError::Denied(format!(
                "{} leads somewhere else than when you approved it ({}); nothing was done",
                raw.display(),
                path.display()
            )));
        }
        let network = network || files::leaves_this_pc(&raw, &path);
        Ok(Some(Self { path, network }))
    }

    fn required(a: &Args, key: &str, entry: bool, confirmed: bool) -> Result<Self> {
        Self::of(a, key, entry, confirmed)?.ok_or_else(|| KratosError::Denied(format!("`{key}` is required")))
    }

    fn must_exist(&self) -> Result<()> {
        if std::fs::symlink_metadata(&self.path).is_err() {
            return Err(KratosError::Denied(format!("{} does not exist", self.path.display())));
        }
        Ok(())
    }
}

/// Everything the owner should know before a file operation runs, on one card.
#[derive(Default)]
struct Reasons {
    /// Needs the hold whatever `[safety].confirm_destructive` says.
    grave: Vec<String>,
    mild: Vec<String>,
    /// Data leaves this PC or a credential is handed over: Autopilot may not
    /// answer for the owner here.
    ask_in_person: bool,
}

impl Reasons {
    fn network(&mut self, place: &Place) {
        if place.network {
            self.grave.push(format!(
                "{} is on another computer: Windows signs in there, and what is written there leaves this PC.",
                place.path.display()
            ));
        }
    }

    /// The card, or `None` when the operation may go ahead. The ticket carries
    /// the resolved paths in `pins`.
    fn card(
        self,
        e: &CapabilityEngine,
        id: &str,
        a: &Args,
        confirmed: bool,
        pins: &[(&str, &Place)],
        summary: String,
    ) -> Option<CapabilityOutcome> {
        let mut args = a.0.clone();
        for (key, place) in pins {
            args[*key] = json!(place.path.to_string_lossy());
        }
        args["resolved"] = json!(true);
        if self.ask_in_person && !confirmed {
            let reason = self.grave.into_iter().chain(self.mild).collect::<Vec<_>>().join(" ");
            return Some(e.file_confirmation(id, &args, summary, reason));
        }
        let grave = !self.grave.is_empty();
        let reason = self.grave.into_iter().chain(self.mild).collect::<Vec<_>>().join(" ");
        if grave {
            e.confirm_always(confirmed, id, &args, summary, reason)
        } else if reason.is_empty() {
            None
        } else {
            e.confirm(confirmed, id, &args, summary, reason)
        }
    }
}

/// True once a Stop has arrived since this was made.
fn stop_watch(e: &CapabilityEngine) -> impl Fn() -> bool + '_ {
    let before = e.guard.stop_generation();
    move || e.guard.stop_generation() != before || e.ctx.gate.mode() == kratos_core::SafetyMode::Stopped || files::stopped_here()
}

fn file_name_of(path: &Path) -> String {
    path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| path.display().to_string())
}

/// "a, b, c and 4 more"
fn first_names(names: &[String], show: usize) -> String {
    let mut line = names.iter().take(show).cloned().collect::<Vec<_>>().join(", ");
    if names.len() > show {
        line.push_str(&format!(" and {} more", names.len() - show));
    }
    line
}

// ---------------------------------------------------------------------------
// Cerebro
// ---------------------------------------------------------------------------

pub fn cerebro(e: &CapabilityEngine, a: &Args, confirmed: bool) -> Result<CapabilityOutcome> {
    use crate::memory_pipeline as mp;
    use kratos_memory::MemoryMode;
    // memories follow `[memory] mode`; `ctx.memory` stays the operational disk store
    let m = &e.mind;
    let off_line = || "Memory is off, so I won't keep or recall that. Say switch to long-term memory to turn it on.".to_string();
    match a.op("recall").as_str() {
        "remember" | "store" | "save" | "note" => {
            let content = a
                .raw_str("content")
                .or_else(|| a.raw_str("fact"))
                .or_else(|| a.query())
                .map(|c| c.trim().to_string())
                .filter(|c| !c.is_empty())
                .ok_or_else(|| KratosError::Denied("`content` is required".into()))?;
            if content.chars().count() > 8_000 {
                return Err(KratosError::Denied("a single memory holds at most 8000 characters".into()));
            }
            let content = kratos_core::safety::redact_secrets(&content);
            if kratos_memory::pipeline::looks_sensitive(&content) {
                return Err(KratosError::Denied(
                    "that looks like a credential or an ID number; keep it in the vault (`kratos secret set`), not in memory".into(),
                ));
            }
            let kind = a.str("kind").map(|k| k.to_ascii_lowercase()).unwrap_or_else(|| "note".into());
            let importance = a.f64("importance").unwrap_or(0.6).clamp(0.0, 1.0) as f32;
            let Some(applied) = mp::remember_explicit(m, &content, &kind, importance).map_err(mem_err)? else {
                return outcome(off_line(), json!({ "mode": "off", "stored": false }));
            };
            if m.mode() == MemoryMode::LongTerm {
                let _ = m.disk().prune(e.ctx.config.memory.max_entries);
            }
            let id = applied.first().and_then(|x| x.id);
            let scope = if m.mode() == MemoryMode::ShortTerm { " for this session" } else { "" };
            let verb = if applied.iter().any(|x| x.action == "update") { "Updated memory" } else { "Committed to memory" };
            outcome(
                format!("{verb}{scope}: \"{}\".", truncate(&content, 120)),
                json!({ "id": id, "kind": kind, "importance": importance, "applied": applied, "mode": m.mode().as_str() }),
            )
        }
        "recall" | "search" | "query" | "find" => {
            let q = a.any_str(&["query", "text", "q", "about", "topic"]).unwrap_or_default();
            let (line, data) = mp::recall_answer(m, &q).map_err(mem_err)?;
            outcome(line, data)
        }
        "recent" | "latest" => {
            let hits = m.recent(a.u64("limit").unwrap_or(10).clamp(1, 50) as usize).map_err(mem_err)?;
            outcome(
                if hits.is_empty() {
                    "Memory is empty so far.".to_string()
                } else {
                    format!("{} recent memories; latest: \"{}\".", hits.len(), truncate(&hits[0].content, 100))
                },
                json!(hits),
            )
        }
        "links" | "graph" | "related" => {
            let q = a.req_any(&["query", "entity", "text"])?;
            let links = m.entity_links(&q, a.u64("limit").unwrap_or(6).clamp(1, 20) as usize).map_err(mem_err)?;
            let line: Vec<String> = links.iter().map(|l| format!("{} links to {}", l.entity, l.co_occurs_with.join(", "))).collect();
            outcome(
                if line.is_empty() { format!("No graph links for \"{q}\".") } else { format!("Graph: {}.", line.join("; ")) },
                json!(links),
            )
        }
        "pin" | "unpin" => {
            let id = a.u64("id").ok_or_else(|| KratosError::Denied("`id` is required".into()))? as i64;
            let pinned = a.bool("pinned").unwrap_or(a.op("recall") == "pin");
            let done = m.pin(id, pinned).map_err(mem_err)?;
            outcome(
                match (done, pinned) {
                    (false, _) => format!("There is no memory #{id}."),
                    (true, true) => format!("Memory #{id} pinned as a core fact."),
                    (true, false) => format!("Memory #{id} unpinned."),
                },
                json!({ "id": id, "pinned": pinned, "changed": done }),
            )
        }
        "forget" | "delete" | "remove" => {
            if let Some(id) = a.u64("id") {
                let id = id as i64;
                if let Some(p) = e.confirm(
                    confirmed,
                    "cerebro_memory",
                    a.0,
                    format!("Forget memory #{id}"),
                    "Forgetting removes this memory from Cerebro.".into(),
                ) {
                    return Ok(p);
                }
                let removed = m.forget(id).map_err(mem_err)?;
                return outcome(
                    if removed { format!("Memory #{id} forgotten.") } else { format!("There is no memory #{id}.") },
                    json!({ "removed": removed }),
                );
            }
            // by topic: the exact ids previewed now are what the confirmation deletes
            let ids: Vec<i64> =
                a.0.get("ids").and_then(Value::as_array).map(|v| v.iter().filter_map(Value::as_i64).collect()).unwrap_or_default();
            let q = a.any_str(&["query", "text", "about", "topic"]).unwrap_or_default();
            if ids.is_empty() {
                if q.trim().is_empty() {
                    return Err(KratosError::Denied("`id` or `query` is required".into()));
                }
                if !m.mode().stores() {
                    return outcome(off_line(), json!({ "removed": 0 }));
                }
                let turns_line = |n: usize| format!("{n} conversation turn{} about \"{q}\"", if n == 1 { "" } else { "s" });
                // the owner held CONFIRM on the turns alone: no memory was on that card
                if confirmed && a.bool("turns") == Some(true) {
                    let turns = m.forget_turns_about(&q).map_err(mem_err)?;
                    return outcome(format!("Forgot {}.", turns_line(turns)), json!({ "removed": 0, "turns": turns }));
                }
                // nothing heard so far may be learned while the card waits
                m.drop_queued();
                let preview = m.forget_preview(&q, 25).map_err(mem_err)?;
                if preview.ids.is_empty() {
                    let pinned = if preview.pinned > 0 {
                        format!(" ({} pinned core facts match; unpin them first)", preview.pinned)
                    } else {
                        String::new()
                    };
                    // said, but not (or not yet) a memory: it is still in the conversation log
                    let turns = m.count_turns_about(&q).map_err(mem_err)?;
                    if turns > 0 {
                        if let Some(p) = e.confirm(
                            confirmed,
                            "cerebro_memory",
                            &json!({ "op": "forget", "query": q, "turns": true }),
                            format!("Forget {}", turns_line(turns)),
                            "Forgetting removes these sentences and their replies permanently.".into(),
                        ) {
                            return Ok(p);
                        }
                    }
                    let turns = m.forget_turns_about(&q).map_err(mem_err)?;
                    let line = match turns {
                        0 => format!("I have nothing to forget about \"{q}\"{pinned}."),
                        n => format!("Forgot {}{pinned}.", turns_line(n)),
                    };
                    return outcome(line, json!({ "removed": 0, "turns": turns }));
                }
                let lines: Vec<String> =
                    preview.candidates.iter().filter(|h| !h.pinned).take(3).map(|h| truncate(&h.content, 60)).collect();
                let args = json!({ "op": "forget", "query": q, "ids": preview.ids });
                if let Some(p) = e.confirm(
                    confirmed,
                    "cerebro_memory",
                    &args,
                    format!("Forget {} memories about \"{q}\": {}", preview.ids.len(), lines.join(" · ")),
                    "Forgetting removes these memories permanently.".into(),
                ) {
                    return Ok(p);
                }
                let removed = m.forget_ids(&preview.ids).map_err(mem_err)?;
                m.forget_turns_about(&q).map_err(mem_err)?;
                return outcome(format!("Forgot {removed} memories about \"{q}\"."), json!({ "removed": removed }));
            }
            if let Some(p) = e.confirm(
                confirmed,
                "cerebro_memory",
                a.0,
                format!("Forget {} memories about \"{q}\"", ids.len()),
                "Forgetting removes these memories permanently.".into(),
            ) {
                return Ok(p);
            }
            let removed = m.forget_ids(&ids).map_err(mem_err)?;
            m.forget_turns_about(&q).map_err(mem_err)?;
            outcome(
                format!("Forgot {removed} memories{}.", if q.is_empty() { String::new() } else { format!(" about \"{q}\"") }),
                json!({ "removed": removed }),
            )
        }
        "forget_all" | "forget_everything" | "wipe" => {
            if !m.mode().stores() {
                return outcome(
                    "Memory is off; there is nothing in use to forget. Stored long-term memories stay untouched.".to_string(),
                    json!({ "removed": 0 }),
                );
            }
            let s = m.stats().map_err(mem_err)?;
            let scope = if m.mode() == MemoryMode::ShortTerm { "this session's" } else { "every long-term" };
            if let Some(p) = e.confirm_always(
                confirmed,
                "cerebro_memory",
                &json!({ "op": "forget_all" }),
                format!("Forget {scope} memory: {} memories and {} conversation turns", s.memories, s.turns),
                "Wipes memories (pinned too) and the conversation log. Reminders, macros, clipboard history and timers stay.".into(),
            ) {
                return Ok(p);
            }
            let wiped = m.forget_everything().map_err(mem_err)?;
            if m.mode() == MemoryMode::LongTerm {
                let _ = e.ctx.memory.kv_delete(REMEMBERED_PROJECTS);
            }
            outcome(format!("Done. I forgot {} memories and {} conversation turns.", wiped.memories, wiped.turns), json!(wiped))
        }
        "mode" => {
            let Some(raw) = a.str("mode") else {
                let mode = m.mode();
                return outcome(
                    format!("Memory mode: {}. {}", mode.label().to_lowercase(), mode.explain()),
                    json!({ "mode": mode.as_str() }),
                );
            };
            if kratos_core::autopilot::current() == kratos_core::autopilot::Origin::Phone {
                return Err(KratosError::Denied("a phone cannot change my settings; change the memory mode on this PC".into()));
            }
            let mode = MemoryMode::parse(&raw)
                .ok_or_else(|| KratosError::Denied(format!("unknown memory mode `{raw}` (long_term | short_term | off)")))?;
            let line = mp::switch_mode(m, &e.ctx.config_path, mode).map_err(KratosError::Other)?;
            e.ctx.bus.feed(kratos_core::FeedKind::Info, "Memory mode", mode.label(), Some(true), None);
            outcome(line, json!({ "mode": mode.as_str() }))
        }
        "off_record" | "off_the_record" => {
            m.skip_next_capture();
            outcome("Off the record. I won't keep anything from this or your next request.".to_string(), json!({ "skip": true }))
        }
        "stats" | "status" => {
            let s = m.stats().map_err(mem_err)?;
            let d = m.disk().stats().map_err(mem_err)?;
            outcome(
                format!(
                    "Memory is {}: {} memories ({} pinned), {} turns. Cerebro on disk holds {} memories, {} entities and {} links in {:.1} MB.",
                    s.mode.label().to_lowercase(),
                    s.memories,
                    s.pinned,
                    s.turns,
                    d.memories,
                    d.entities,
                    d.links,
                    d.database_bytes as f64 / 1_048_576.0
                ),
                json!({ "mode": s.mode.as_str(), "router": s, "disk": d }),
            )
        }
        "prune" => {
            let removed = m.with_store(|s| s.prune(e.ctx.config.memory.max_entries)).map_err(mem_err)?.unwrap_or(0);
            outcome(
                if removed == 0 {
                    "Nothing to prune; memory is within its budget.".to_string()
                } else {
                    format!("Pruned {removed} low-value memories.")
                },
                json!({ "removed": removed }),
            )
        }
        other => Err(unknown_op(
            "cerebro_memory",
            other,
            "remember | recall | recent | links | pin | unpin | forget | forget_all | mode | off_record | stats | prune",
        )),
    }
}

// ---------------------------------------------------------------------------
// File operations
// ---------------------------------------------------------------------------

const FILE_USAGE: &str =
    "list | search | organize | undo | trash | restore | trash_list | empty_trash | open | reveal | mkdir | copy | move";

pub fn file_controller(e: &CapabilityEngine, a: &Args, confirmed: bool) -> Result<CapabilityOutcome> {
    const ID: &str = "file_controller";
    let hooks = &e.ctx.hooks;
    let journal = e.data_dir.join("organize-journal.json");
    let mut why = Reasons::default();
    // A network path is only text until the owner agreed to go there; with the
    // agreement the operation starts over and looks for real.
    let go_there = |why: Reasons, place: &Place, key: &str, verb: &str| {
        why.card(e, ID, a, false, &[(key, place)], format!("{verb} {}", place.path.display()))
            .map_or_else(|| file_controller(e, a, true), Ok)
    };
    match a.op("list").as_str() {
        "list" | "ls" => {
            let place = match Place::of(a, "path", false, confirmed)? {
                Some(p) => p,
                None => Place { path: files::real_path(&crate::host::desktop_dir())?, network: false },
            };
            why.network(&place);
            if place.network && !confirmed {
                return go_there(why, &place, "path", "List");
            }
            let path = place.path;
            deny_kratos_secrets(e, &path)?;
            let v = files::list_dir(&path, a.u64("limit").unwrap_or(200).clamp(1, 1000) as usize)?;
            let shown = v["entries"].as_array().map_or(0, Vec::len);
            let more = if v["truncated"] == json!(true) { format!(" I list the first {shown}.") } else { String::new() };
            let unread = v["unreadable"].as_u64().filter(|n| *n > 0).map(|n| format!(" {n} could not be read.")).unwrap_or_default();
            outcome(format!("{} has {} files and {} folders.{more}{unread}", path.display(), v["files"], v["folders"]), v)
        }
        "search" | "find" => {
            let q = a.any_str(&["query", "name", "pattern"]).ok_or_else(|| KratosError::Denied("`query` is required".into()))?;
            let key = if a.str("root").is_some() { "root" } else { "path" };
            let roots: Vec<PathBuf> = match Place::of(a, key, false, confirmed)? {
                Some(place) => {
                    why.network(&place);
                    if place.network && !confirmed {
                        return go_there(why, &place, key, "Search");
                    }
                    vec![place.path]
                }
                None => vec![crate::host::desktop_dir(), crate::host::documents_dir(), expand("downloads"), home_dir()],
            };
            let (mut hits, mut visited, mut partial) = (Vec::<String>::new(), 0usize, false);
            for root in roots.iter().filter(|r| r.is_dir()) {
                let found = files::find_files(root, &q, 40)?;
                visited += found.visited;
                partial |= found.partial;
                for h in found.hits {
                    if !hits.contains(&h) {
                        hits.push(h);
                    }
                }
                if hits.len() >= 40 {
                    break;
                }
            }
            let names: Vec<String> = hits.iter().map(|h| file_name_of(Path::new(h))).collect();
            let summary = match (hits.is_empty(), partial) {
                (true, false) => format!("No file or folder matches \"{q}\"; I looked at {visited} items."),
                (true, true) => {
                    format!("I looked at {visited} items and did not find \"{q}\", but I did not get through everything. Name a folder to search in.")
                }
                (false, _) => {
                    format!("{}{} match(es) for \"{q}\": {}.", if partial { "At least " } else { "" }, hits.len(), first_names(&names, 5))
                }
            };
            outcome(summary, json!({ "hits": hits, "looked_at": visited, "partial": partial, "folders_never_searched": files::SKIP_DIRS }))
        }
        "organize" | "organise" | "tidy" => {
            let place = match Place::of(a, "path", false, confirmed)? {
                Some(p) => p,
                None => Place { path: files::real_path(&crate::host::desktop_dir())?, network: false },
            };
            why.network(&place);
            if place.network && !confirmed {
                return go_there(why, &place, "path", "Organize");
            }
            let dir = place.path.clone();
            refuse_protected(&dir, "organise")?;
            let dry = a.bool("dry_run").unwrap_or_else(|| !a.bool("apply").unwrap_or(false));
            let plan = files::organize(&dir, &journal, true, 500, &|| false)?;
            let count = plan["count"].as_u64().unwrap_or(0);
            if count == 0 {
                return outcome(format!("{} is already tidy; nothing to sort.", dir.display()), plan);
            }
            if dry && !confirmed {
                return outcome(
                    format!(
                        "I can sort {count} loose files in {} into category folders. Say \"organize now\" to proceed; undo is available.",
                        dir.display()
                    ),
                    plan,
                );
            }
            let mut pinned = a.0.clone();
            pinned["dry_run"] = json!(false);
            pinned["max_files"] = json!(count);
            why.mild.push("Moves files into category folders (reversible with undo).".into());
            if let Some(p) =
                why.card(e, ID, &Args(&pinned), confirmed, &[("path", &place)], format!("Organize {count} files in {}", dir.display()))
            {
                return Ok(p);
            }
            let limit = a.u64("max_files").unwrap_or(500).clamp(1, 500) as usize;
            let done = files::organize(&dir, &journal, false, limit, &stop_watch(e))?;
            let failed: Vec<String> = done["failed"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|f| f["path"].as_str())
                .map(|p| file_name_of(Path::new(p)))
                .collect();
            let mut summary = format!("Organized {} files in {}.", done["count"], dir.display());
            if done["stopped"] == json!(true) {
                summary = format!("Stopped after {} files in {}.", done["count"], dir.display());
            }
            if !failed.is_empty() {
                summary.push_str(&format!(" {} could not be moved: {}.", failed.len(), first_names(&failed, 3)));
            }
            let left = done["left"].as_u64().unwrap_or(0) as usize;
            if left > failed.len() {
                summary.push_str(&format!(" {} are still loose.", left - failed.len()));
            }
            if done["count"].as_u64() == Some(0) {
                return Ok(CapabilityOutcome { ok: false, summary, data: done, needs_confirmation: false });
            }
            outcome(summary + " Say \"undo organize\" to reverse it.", done)
        }
        "undo" | "undo_organize" => crate::signature::undo_organize(e, &journal),
        "trash" | "delete" | "recycle" | "remove" => {
            let place = Place::required(a, "path", true, confirmed)?;
            why.network(&place);
            if place.network && !confirmed {
                return go_there(why, &place, "path", "Move to the Kratos trash:");
            }
            let path = &place.path;
            refuse_protected(path, "remove")?;
            let meta = std::fs::symlink_metadata(path)
                .map_err(|err| KratosError::Denied(format!("{} cannot be found ({err})", path.display())))?;
            if meta.is_dir() && std::fs::read_dir(path).map_or(true, |mut d| d.next().is_some()) {
                return Err(KratosError::Denied("that folder is not empty; I only trash files and empty folders".into()));
            }
            deny_kratos_secrets(e, path)?;
            if files::real_path(&e.data_dir).is_ok_and(|own| files::is_inside(path, &own)) {
                return Err(KratosError::Denied("that lives inside KRATOS's own data folder".into()));
            }
            why.mild.push("Removes the item from its folder (restorable from the Kratos trash).".into());
            if let Some(p) = why.card(e, ID, a, confirmed, &[("path", &place)], format!("Move {} to the Kratos trash", path.display())) {
                return Ok(p);
            }
            files::move_to_trash(path, &e.subdir("trash")?)?;
            outcome(
                format!("Moved {} to the Kratos trash. Say \"restore {}\" to bring it back.", path.display(), file_name_of(path)),
                json!({ "path": path }),
            )
        }
        "restore" | "untrash" => {
            let name = a.req_any(&["name", "path"])?;
            let trash = e.subdir("trash")?;
            let name = file_name_of(Path::new(&name));
            let msg = files::restore_from_trash(&name, &trash)?;
            outcome(msg + ".", json!({ "name": name }))
        }
        "trash_list" | "trash_contents" => {
            let trash = e.subdir("trash")?;
            let (count, bytes) = files::trash_size(&trash);
            outcome(
                format!("{count} item(s) in the Kratos trash, {:.1} MB.", bytes as f64 / 1_048_576.0),
                Value::Array(files::trash_list(&trash, 50)),
            )
        }
        "empty_trash" => {
            let trash = e.subdir("trash")?;
            let (count, bytes) = files::trash_size(&trash);
            if count == 0 {
                return outcome("The Kratos trash is empty.", json!({ "deleted": 0 }));
            }
            if let Some(p) = e.confirm_always(
                confirmed,
                ID,
                a.0,
                format!("Empty the Kratos trash: {count} item(s), {:.1} MB", bytes as f64 / 1_048_576.0),
                "This deletes them permanently.".into(),
            ) {
                return Ok(p);
            }
            let (gone, kept) = files::empty_trash(&trash)?;
            let rest = if kept > 0 { format!(" {kept} could not be deleted.") } else { String::new() };
            outcome(format!("Deleted {gone} item(s) from the Kratos trash for good.{rest}"), json!({ "deleted": gone, "kept": kept }))
        }
        "open" => {
            let place = Place::required(a, "path", false, confirmed)?;
            why.network(&place);
            if place.network && !confirmed {
                return go_there(why, &place, "path", "Open");
            }
            place.must_exist()?;
            deny_kratos_secrets(e, &place.path)?;
            // Opening an .exe/.bat/.lnk/.hta runs it: same card as open_app.
            let target = place.path.to_string_lossy().to_string();
            let risk = launch_risk(&target)
                .or_else(|| kratos_core::safety::destructive_reason(&kratos_core::Action::OpenApp { app: target.clone(), args: vec![] }));
            let verb = if risk.is_some() { "Open (run)" } else { "Open" };
            why.grave.extend(risk);
            if let Some(p) = why.card(e, ID, a, confirmed, &[("path", &place)], format!("{verb} {}", place.path.display())) {
                return Ok(p);
            }
            hooks.open_target(&target, &[])?;
            outcome(format!("Opening {}.", file_name_of(&place.path)), json!({ "path": place.path }))
        }
        "reveal" | "show" => {
            let place = Place::required(a, "path", true, confirmed)?;
            why.network(&place);
            if place.network && !confirmed {
                return go_there(why, &place, "path", "Show");
            }
            place.must_exist()?;
            let path = place.path;
            if cfg!(windows) {
                hooks.open_target("explorer.exe", &[format!("/select,{}", path.display())])?;
            } else {
                hooks.open_target(&path.parent().unwrap_or(&path).to_string_lossy(), &[])?;
            }
            outcome(format!("Revealing {}.", path.display()), json!({ "path": path }))
        }
        "mkdir" | "create_folder" => {
            let place = Place::required(a, "path", false, confirmed)?;
            why.network(&place);
            if place.network && !confirmed {
                return go_there(why, &place, "path", "Create the folder");
            }
            refuse_protected(&place.path, "create a folder for")?;
            std::fs::create_dir_all(&place.path)?;
            outcome(format!("Folder ready: {}.", place.path.display()), json!({ "path": place.path }))
        }
        op @ ("copy" | "duplicate" | "move" | "rename") => {
            let moving = matches!(op, "move" | "rename");
            let (verb, done) = if moving { ("Move", "Moved") } else { ("Copy", "Copied") };
            let from = Place::required(a, "from", moving, confirmed)?;
            let mut to = Place::required(a, "to", false, confirmed)?;
            why.network(&from);
            why.network(&to);
            let look = |p: &Place| confirmed || !p.network;
            if look(&from) {
                from.must_exist()?;
                deny_kratos_secrets_below(e, &from.path)?;
                if moving {
                    refuse_protected(&from.path, "move")?;
                }
            }
            if look(&to) {
                refuse_protected(&to.path, "write to")?;
                if to.path.is_dir() {
                    to.path.push(from.path.file_name().unwrap_or_default());
                }
                if std::fs::symlink_metadata(&to.path).is_ok() {
                    return Err(KratosError::Denied(format!("{} already exists; I never overwrite", to.path.display())));
                }
            }
            why.grave.extend(risky_destination(&to.path));
            why.grave.extend(credential_store(&from.path));
            why.ask_in_person = to.network || credential_store(&from.path).is_some();
            if !moving && !confirmed && !from.network && from.path.is_dir() {
                let tree = files::scan_tree(&from.path, files::COPY_LIMITS, &stop_watch(e))?;
                let secret: Vec<String> =
                    tree.entries().filter(|p| credential_store(p).is_some()).map(|p| p.display().to_string()).collect();
                if !secret.is_empty() {
                    why.grave.push(format!("The folder holds files that look like credentials: {}.", first_names(&secret, 3)));
                    why.ask_in_person = true;
                }
            }
            if moving {
                why.mild.push("Moving changes where your files live.".into());
            }
            let route = format!("{} to {}", from.path.display(), to.path.display());
            if let Some(p) = why.card(e, ID, a, confirmed, &[("from", &from), ("to", &to)], format!("{verb} {route}")) {
                return Ok(p);
            }
            if !(look(&from) && look(&to)) {
                return file_controller(e, a, true);
            }
            if moving {
                if let Some(parent) = to.path.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                files::move_path_with(&from.path, &to.path, &stop_watch(e))?;
                return outcome(format!("{done} {route}."), json!({ "from": from.path, "to": to.path }));
            }
            let report = files::copy_tree(&from.path, &to.path, files::COPY_LIMITS, &stop_watch(e))?;
            let links = if report.links_skipped.is_empty() {
                String::new()
            } else {
                format!(" Links inside it were left out: {}.", first_names(&report.links_skipped, 3))
            };
            outcome(
                format!("{done} {route} ({} file(s), {:.1} MB).{links}", report.files, report.bytes as f64 / 1_048_576.0),
                json!({ "from": from.path, "to": to.path, "bytes": report.bytes, "report": report }),
            )
        }
        other => Err(unknown_op(ID, other, FILE_USAGE)),
    }
}

pub fn file_processor(e: &CapabilityEngine, a: &Args, confirmed: bool) -> Result<CapabilityOutcome> {
    const ID: &str = "file_processor";
    let op = a.op("info");
    let mut why = Reasons::default();
    let mut places = Vec::new();
    for key in ["path", "root", "out"] {
        let Some(place) = Place::of(a, key, false, confirmed)? else { continue };
        why.network(&place);
        if key == "out" {
            why.grave.extend(risky_destination(&place.path));
            why.ask_in_person |= place.network;
        } else {
            if confirmed || !place.network {
                deny_kratos_secrets(e, &place.path)?;
            }
            let secret = credential_store(&place.path);
            why.ask_in_person |= secret.is_some();
            why.grave.extend(secret);
        }
        places.push((key, place));
    }
    let find = |key: &str| places.iter().find(|(k, _)| *k == key).map(|(_, p)| p.path.clone());
    if !confirmed && !why.grave.is_empty() {
        let pins: Vec<(&str, &Place)> = places.iter().map(|(k, p)| (*k, p)).collect();
        let shown = places.iter().map(|(_, p)| p.path.display().to_string()).collect::<Vec<_>>().join(" to ");
        let verb = if op.contains("resize") || op == "thumbnail" { "Resize" } else { "Read" };
        return why.card(e, ID, a, false, &pins, format!("{verb} {shown}")).map_or_else(|| file_processor(e, a, true), Ok);
    }
    let need_path = || find("path").ok_or_else(|| KratosError::Denied("`path` is required".into()));
    match op.as_str() {
        "hash" | "sha256" | "checksum" => {
            let path = need_path()?;
            let h = files::sha256_file(&path)?;
            outcome(format!("SHA-256 of {}: {h}", path.display()), json!({ "path": path, "sha256": h }))
        }
        "info" | "inspect" | "stat" => {
            let path = need_path()?;
            let meta = std::fs::metadata(&path).map_err(|err| KratosError::Denied(format!("cannot inspect {}: {err}", path.display())))?;
            let modified = meta.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_secs());
            let mut v = json!({ "path": path, "bytes": meta.len(), "directory": meta.is_dir(), "readonly": meta.permissions().readonly(), "modified": modified });
            if meta.is_file() {
                if let Ok(img) = files::image_info(&path) {
                    v["image"] = img;
                }
            }
            let size = if meta.len() >= 1_048_576 {
                format!("{:.1} MB", meta.len() as f64 / 1_048_576.0)
            } else {
                format!("{} KB", meta.len().div_ceil(1024))
            };
            outcome(
                format!(
                    "{}: {}{}.",
                    path.display(),
                    if meta.is_dir() { "folder".to_string() } else { size },
                    v.get("image").map(|i| format!(", image {}x{}", i["width"], i["height"])).unwrap_or_default()
                ),
                v,
            )
        }
        "preview" | "read" | "peek" => {
            let path = need_path()?;
            let v = files::text_preview(&path, 64 * 1024)?;
            let text = v["text"].as_str().map(|t| truncate(t, 500)).unwrap_or_else(|| "(binary file)".into());
            outcome(format!("{}: {text}", path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default()), v)
        }
        "duplicates" | "dedupe" => {
            let root = find("root").or_else(|| find("path")).unwrap_or_else(|| expand("downloads"));
            let v = files::find_duplicates(&root, a.u64("min_bytes").unwrap_or(64 * 1024), 20_000)?;
            let wasted: u64 = v["groups"].as_array().map(|g| g.iter().filter_map(|x| x["wasted_bytes"].as_u64()).sum()).unwrap_or(0);
            outcome(
                format!(
                    "{} duplicate group(s) in {}, {:.1} MB reclaimable.",
                    v["group_count"],
                    root.display(),
                    wasted as f64 / 1_048_576.0
                ),
                v,
            )
        }
        "resize_image" | "resize" | "thumbnail" => {
            let path = need_path()?;
            let edge = a.u64("max_edge").or_else(|| a.u64("size")).unwrap_or(1280).min(8192) as u32;
            let out = find("out").unwrap_or_else(|| {
                let stem = path.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| "image".into());
                path.with_file_name(format!("{stem}-{edge}.png"))
            });
            if out.exists() {
                return Err(KratosError::Denied(format!("{} already exists", out.display())));
            }
            refuse_protected(&out, "write to")?;
            let v = files::resize_image(&path, &out, edge)?;
            outcome(format!("Resized to {}x{}: {}.", v["width"], v["height"], out.display()), v)
        }
        other => Err(unknown_op(ID, other, "hash | info | preview | duplicates | resize_image")),
    }
}

// ---------------------------------------------------------------------------
// Meeting scribe
// ---------------------------------------------------------------------------

pub struct Meeting {
    pub title: String,
    pub path: PathBuf,
    pub started: std::time::Instant,
}

fn append_line(path: &Path, line: &str) -> Result<()> {
    use std::io::Write;
    let mut f = std::fs::OpenOptions::new().create(true).append(true).open(path)?;
    writeln!(f, "{line}")?;
    Ok(())
}

fn close_meeting(m: &Meeting) -> u64 {
    let mins = m.started.elapsed().as_secs() / 60;
    let _ = append_line(&m.path, &format!("\n_Ended {} after {mins} minutes._", chrono::Local::now().format("%H:%M")));
    mins
}

pub fn meeting(e: &CapabilityEngine, a: &Args) -> Result<CapabilityOutcome> {
    let notes_dir = e.paths.documents.join("Kratos").join("Meetings");
    match a.op("start").as_str() {
        "start" | "begin" => {
            let title = a.any_str(&["title", "name"]).or_else(|| a.query()).unwrap_or_else(|| "Meeting".into());
            std::fs::create_dir_all(&notes_dir)?;
            let previous = e.meeting.lock().ok().and_then(|mut g| g.take());
            let closed = previous.as_ref().map(|m| format!(" (closed \"{}\" first)", m.title)).unwrap_or_default();
            if let Some(m) = &previous {
                close_meeting(m);
            }
            let stamp = chrono::Local::now();
            let safe: String = title.chars().take(80).map(|c| if c.is_alphanumeric() || c == ' ' || c == '-' { c } else { '_' }).collect();
            let path = notes_dir.join(format!("{} {}.md", stamp.format("%Y-%m-%d %H%M"), safe.trim()));
            append_line(&path, &format!("# {title}\n\n_Started {}_\n", stamp.format("%A %d %B %Y, %H:%M")))?;
            if let Ok(mut m) = e.meeting.lock() {
                *m = Some(Meeting { title: title.clone(), path: path.clone(), started: std::time::Instant::now() });
            }
            outcome(format!(
                    "Meeting \"{title}\" started{closed}. I write down what you tell me; I am not listening in. Say \"record\" to capture the microphone. Notes go to {}.",
                    path.display()
                ), json!({ "path": path }))
        }
        "note" | "add" => {
            let text = a
                .raw_str("text")
                .or_else(|| a.raw_str("note"))
                .or_else(|| a.query())
                .ok_or_else(|| KratosError::Denied("`text` is required".into()))?;
            let guard = e.meeting.lock().map_err(|_| KratosError::Other("meeting lock poisoned".into()))?;
            let m = guard.as_ref().ok_or_else(|| KratosError::Denied("no meeting is running; start one first".into()))?;
            let elapsed = m.started.elapsed().as_secs();
            append_line(&m.path, &format!("- **{:02}:{:02}** {}", elapsed / 60, elapsed % 60, text.replace('\n', " ")))?;
            outcome("Noted.", json!({ "at_secs": elapsed }))
        }
        "stop" | "end" | "finish" => {
            let m = e.meeting.lock().ok().and_then(|mut g| g.take()).ok_or_else(|| KratosError::Denied("no meeting is running".into()))?;
            let mins = close_meeting(&m);
            outcome(
                format!("Meeting \"{}\" closed after {mins} minutes. Notes: {}.", m.title, m.path.display()),
                json!({ "path": m.path, "minutes": mins }),
            )
        }
        "record" => {
            let secs = a.f64("seconds").unwrap_or(30.0).clamp(1.0, 600.0);
            e.ctx.bus.feed(
                kratos_core::FeedKind::Voice,
                "Meeting scribe",
                format!("Recording {secs:.0} seconds from the microphone."),
                None,
                None,
            );
            let stop = stop_watch(e);
            let (samples, rate) = kratos_voice::audio::record_seconds(secs as f32, e.ctx.config.voice.input_device.as_deref(), &stop)
                .map_err(KratosError::Backend)?;
            file_recording(e, &notes_dir, &samples, rate, stop())
        }
        "transcribe" => {
            let raw = a.path("path").ok_or_else(|| KratosError::Denied("`path` is required".into()))?;
            if files::is_network(&raw) {
                return Err(KratosError::Denied("copy the recording to this PC first".into()));
            }
            // The file is sent to the Whisper server: only sound goes there.
            let path = files::real_path(&raw)?;
            let kind = path.extension().map(|x| x.to_string_lossy().to_lowercase()).unwrap_or_default();
            if !["wav", "mp3", "m4a", "mp4", "ogg", "oga", "opus", "flac", "webm", "aac", "wma", "mpeg", "mpga"].contains(&kind.as_str()) {
                return Err(KratosError::Denied(format!("{} is not a sound or video file", path.display())));
            }
            let text = transcribe(e, &path)?;
            if let Some(m) = e.meeting.lock().ok().and_then(|g| g.as_ref().map(|m| m.path.clone())) {
                let _ = append_line(&m, &format!("\n## Transcript ({})\n\n{text}\n", path.display()));
            }
            outcome(format!("Transcript: {}", truncate(&text, 600)), json!({ "text": text }))
        }
        other => Err(unknown_op("meeting_scribe", other, "start | note | stop | record | transcribe")),
    }
}

/// Save a recording, transcribe it when a Whisper server is set up, and put
/// both into the meeting that is running.
fn file_recording(e: &CapabilityEngine, dir: &Path, samples: &[f32], rate: u32, stopped: bool) -> Result<CapabilityOutcome> {
    if samples.is_empty() {
        return Err(KratosError::Denied("stopped before anything was recorded".into()));
    }
    std::fs::create_dir_all(dir)?;
    let path = dir.join(format!("recording-{}.wav", chrono::Local::now().format("%Y%m%d-%H%M%S")));
    std::fs::write(&path, kratos_voice::dsp::encode_wav(samples, rate))?;
    let secs = samples.len() as f32 / rate.max(1) as f32;
    let mut summary = format!("{} {secs:.0} seconds to {}.", if stopped { "Stopped; saved" } else { "Recorded" }, path.display());
    let mut data = json!({ "path": path, "rate": rate, "seconds": secs, "stopped": stopped });
    // A stop means stop: nothing is uploaded afterwards.
    let text = if stopped { Err(KratosError::Denied("you stopped it".into())) } else { transcribe(e, &path) };
    let notes = e.meeting.lock().ok().and_then(|g| g.as_ref().map(|m| m.path.clone()));
    if let Some(notes) = &notes {
        let body = text.as_deref().map(str::to_string).unwrap_or_else(|err| format!("(no transcript: {err})"));
        append_line(notes, &format!("\n## Recording ({})\n\n{body}\n", path.display()))?;
        summary.push_str(" It is in the meeting notes.");
    }
    match text {
        Ok(text) => {
            summary.push_str(&format!(" Transcript: {}", truncate(&text, 400)));
            data["transcript"] = json!(text);
        }
        Err(err) => {
            summary.push_str(&format!(" There is no transcript: {err}."));
            data["transcript_error"] = json!(err.to_string());
        }
    }
    outcome(summary, data)
}

fn transcribe(e: &CapabilityEngine, path: &Path) -> Result<String> {
    let v = &e.ctx.config.voice;
    if v.whisper_url.trim().is_empty() {
        return Err(KratosError::NotConfigured("set [voice].whisper_url to a Whisper-compatible endpoint".into()));
    }
    let key = e.secret(&v.whisper_api_key_env).unwrap_or_default();
    let out = crate::network::transcribe(path, &v.whisper_url, &v.whisper_model, &key)?;
    Ok(out["text"].as_str().unwrap_or("").trim().to_string())
}

// ---------------------------------------------------------------------------
// Code helper, dev agent, git
// ---------------------------------------------------------------------------

/// The project a code capability should look at: an explicit `path`, the
/// working directory when it is a repository, the configured workspace when
/// it exists, or the most recently touched repository in the project roots.
/// A folder on another computer is refused: opening it would sign in there.
fn project_root(a: &Args, e: &CapabilityEngine) -> Result<PathBuf> {
    if let Some(p) = a.path("path").or_else(|| a.path("repo")).or_else(|| a.path("project")) {
        if files::is_network(&p) {
            return Err(KratosError::Denied(format!("{} is on another computer; copy the project to this PC first", p.display())));
        }
        return Ok(p);
    }
    let cwd = crate::host::current_dir_or_home();
    if cwd.join(".git").exists() {
        return Ok(cwd);
    }
    let ws = e.ctx.config.resolved_workspace(&e.ctx.config_path);
    if ws.is_dir() {
        return Ok(ws);
    }
    Ok(recent_repos(e, 1).into_iter().next().map(|(_, p)| p).unwrap_or(ws))
}

const CODE_EXTS: &[&str] = &[
    "rs", "py", "js", "ts", "tsx", "jsx", "go", "java", "cs", "c", "cpp", "h", "hpp", "lua", "luau", "rb", "php", "swift", "kt", "sql",
    "sh", "ps1", "html", "css", "vue", "svelte", "toml", "yaml", "yml", "json", "env",
];
const MAX_SCANNED_FILE_BYTES: u64 = 2 * 1024 * 1024;

/// What kind of credential a line seems to contain, if any.
pub(crate) fn secret_kind(line: &str) -> Option<&'static str> {
    if line.contains("-----BEGIN") && line.contains("PRIVATE KEY") {
        return Some("private key");
    }
    let bytes = line.as_bytes();
    let token_after = |prefix: &str, min: usize, charset: fn(u8) -> bool| -> bool {
        let mut start = 0;
        while let Some(pos) = line[start..].find(prefix) {
            let at = start + pos;
            let starts_token = at == 0 || !bytes[at - 1].is_ascii_alphanumeric();
            let run = bytes[at + prefix.len()..].iter().take_while(|b| charset(**b)).count();
            if starts_token && run >= min {
                return true;
            }
            start = at + prefix.len();
        }
        false
    };
    fn upper_digit(b: u8) -> bool {
        b.is_ascii_uppercase() || b.is_ascii_digit()
    }
    fn alnum(b: u8) -> bool {
        b.is_ascii_alphanumeric()
    }
    fn token(b: u8) -> bool {
        b.is_ascii_alphanumeric() || b == b'-' || b == b'_'
    }
    if token_after("AKIA", 16, upper_digit) {
        Some("AWS access key")
    } else if token_after("ghp_", 36, alnum) || token_after("github_pat_", 40, token) {
        Some("GitHub token")
    } else if token_after("sk-", 32, token) {
        Some("API secret key")
    } else if token_after("xoxb-", 20, token) || token_after("xoxp-", 20, token) {
        Some("Slack token")
    } else if token_after("AIza", 35, token) {
        Some("Google API key")
    } else {
        None
    }
}

pub fn code_helper(e: &CapabilityEngine, a: &Args) -> Result<CapabilityOutcome> {
    let root = project_root(a, e)?;
    if !root.is_dir() {
        return Err(KratosError::Denied(format!("{} is not a folder; pass `path` to a project", root.display())));
    }
    match a.op("scan").as_str() {
        "scan" | "markers" | "review" | "audit" => {
            let mut langs = std::collections::BTreeMap::<String, (u64, u64)>::new();
            let mut markers = Vec::new();
            let mut secrets = Vec::new();
            let mut big = Vec::new();
            let mut stack = vec![root.clone()];
            let mut files_seen = 0usize;
            let needles = [
                ("TODO", "todo"),
                ("FIXME", "fixme"),
                ("HACK", "hack"),
                ("unwrap()", "unwrap"),
                ("panic!(", "panic"),
                ("unsafe {", "unsafe"),
                ("console.log(", "console"),
            ];
            'walk: while let Some(dir) = stack.pop() {
                let Ok(read) = std::fs::read_dir(&dir) else { continue };
                for entry in read.flatten() {
                    let path = entry.path();
                    let name = entry.file_name().to_string_lossy().to_string();
                    let Ok(ft) = entry.file_type() else { continue };
                    if ft.is_dir() {
                        if !name.starts_with('.')
                            && ![
                                "node_modules",
                                "target",
                                "dist",
                                "build",
                                "vendor",
                                "__pycache__",
                                "venv",
                                "out",
                                "bin",
                                "obj",
                                "Library",
                                "Temp",
                            ]
                            .contains(&name.as_str())
                        {
                            stack.push(path);
                        }
                        continue;
                    }
                    if !ft.is_file() {
                        continue;
                    }
                    let ext = path.extension().and_then(|x| x.to_str()).unwrap_or("").to_ascii_lowercase();
                    let dotenv = name.starts_with(".env");
                    if !CODE_EXTS.contains(&ext.as_str()) && !dotenv {
                        continue;
                    }
                    if entry.metadata().map(|m| m.len() > MAX_SCANNED_FILE_BYTES).unwrap_or(true) {
                        continue;
                    }
                    files_seen += 1;
                    if files_seen > 8000 {
                        break 'walk;
                    }
                    let Ok(text) = std::fs::read_to_string(&path) else { continue };
                    let lines = text.lines().count() as u64;
                    let entry = langs.entry(if dotenv { "env".into() } else { ext.clone() }).or_insert((0, 0));
                    entry.0 += 1;
                    entry.1 += lines;
                    if lines > 1500 {
                        big.push(json!({ "path": path, "lines": lines }));
                    }
                    for (i, line) in text.lines().enumerate() {
                        for (needle, kind) in needles {
                            if line.contains(needle) && markers.len() < 400 {
                                markers.push(json!({ "kind": kind, "path": path, "line": i + 1, "text": truncate(line.trim(), 140) }));
                            }
                        }
                        if secrets.len() < 50 {
                            if let Some(kind) = secret_kind(line) {
                                secrets.push(json!({ "path": path, "line": i + 1, "kind": kind }));
                            }
                        }
                    }
                }
            }
            let mut counts = std::collections::BTreeMap::<String, u64>::new();
            for m in &markers {
                *counts.entry(m["kind"].as_str().unwrap_or("").to_string()).or_default() += 1;
            }
            let total_lines: u64 = langs.values().map(|v| v.1).sum();
            let summary = format!(
                "{}: {files_seen} source files, {total_lines} lines. Markers: {}. {}",
                root.display(),
                if counts.is_empty() {
                    "none".to_string()
                } else {
                    counts.iter().map(|(k, v)| format!("{v} {k}")).collect::<Vec<_>>().join(", ")
                },
                if secrets.is_empty() {
                    "No credentials spotted.".to_string()
                } else {
                    format!("{} possible credential(s); review them before committing.", secrets.len())
                }
            );
            outcome(
                summary,
                json!({ "root": root, "languages": langs, "markers": markers, "possible_secrets": secrets, "large_files": big, "files_scanned": files_seen }),
            )
        }
        other => Err(unknown_op("code_helper", other, "scan | markers")),
    }
}

/// Detect the build system of a project folder.
pub fn detect_project(root: &Path) -> Option<(&'static str, [&'static str; 3])> {
    if root.join("Cargo.toml").is_file() {
        Some(("rust", ["cargo test --workspace", "cargo build", "cargo clippy --all-targets"]))
    } else if root.join("package.json").is_file() {
        Some(("node", ["npm test --silent", "npm run build --if-present", "npm run lint --if-present"]))
    } else if root.join("pyproject.toml").is_file() || root.join("setup.py").is_file() || root.join("requirements.txt").is_file() {
        Some(("python", ["python -m pytest -q", "python -m compileall -q .", "python -m ruff check ."]))
    } else if root.join("go.mod").is_file() {
        Some(("go", ["go test ./...", "go build ./...", "go vet ./..."]))
    } else if std::fs::read_dir(root).ok()?.flatten().any(|e| e.path().extension().is_some_and(|x| x == "sln" || x == "csproj")) {
        Some(("dotnet", ["dotnet test", "dotnet build", "dotnet format --verify-no-changes"]))
    } else if root.join("default.project.json").is_file() {
        Some(("roblox", ["rojo build -o build.rbxlx", "rojo build -o build.rbxlx", "selene src"]))
    } else {
        None
    }
}

/// `npm run lint --if-present` succeeds without doing anything when there is no
/// such script; that must not be reported as "passed".
fn missing_npm_script(root: &Path, kind: &str, cmd: &str) -> Option<String> {
    let script = cmd.strip_prefix("npm run ").filter(|_| kind == "node")?.split_whitespace().next()?;
    let package = std::fs::read_to_string(root.join("package.json")).ok()?;
    let package: Value = serde_json::from_str(package.trim_start_matches('\u{feff}')).ok()?;
    package["scripts"].get(script).is_none().then(|| script.to_string())
}

fn failure_lines(output: &str) -> Vec<String> {
    output
        .lines()
        .filter(|l| {
            let t = l.trim_start();
            t.starts_with("error")
                || t.contains("FAILED")
                || t.contains("panicked at")
                || t.starts_with("FAIL")
                || t.contains("AssertionError")
                || t.starts_with("E   ")
                || t.contains(": error ")
        })
        .take(12)
        .map(|l| truncate(l.trim(), 200))
        .collect()
}

fn trust_key(root: &Path) -> String {
    let real = files::real_path(root).unwrap_or_else(|_| files::lexical_normalize(root));
    format!("devagent:trusted:{}", real.display().to_string().to_ascii_lowercase())
}

pub fn dev_agent(e: &CapabilityEngine, a: &Args, confirmed: bool) -> Result<CapabilityOutcome> {
    let root = project_root(a, e)?;
    let (kind, cmds) = detect_project(&root)
        .ok_or_else(|| KratosError::Denied(format!("I don't recognise a project at {}; pass `path` to its folder", root.display())))?;
    let op = a.op("detect");
    let cmd = match op.as_str() {
        "detect" | "info" => {
            return outcome(
                format!("{} is a {kind} project. Test: {}; build: {}; lint: {}.", root.display(), cmds[0], cmds[1], cmds[2]),
                json!({ "kind": kind, "commands": cmds, "path": root }),
            )
        }
        "test" | "tests" => cmds[0],
        "build" | "compile" => cmds[1],
        "lint" | "check" => cmds[2],
        other => return Err(unknown_op("dev_agent", other, "detect | test | build | lint")),
    };
    if let Some(script) = missing_npm_script(&root, kind, cmd) {
        return Ok(CapabilityOutcome {
            ok: false,
            summary: format!("Nothing ran: {} has no `{script}` script in package.json.", root.display()),
            data: json!({ "kind": kind, "command": cmd, "ok": false, "missing_script": script }),
            needs_confirmation: false,
        });
    }
    // Build and test scripts run the project's own code: the first run in a
    // project needs one local confirmation, after which it is trusted.
    let trusted = e.ctx.memory.kv_get(&trust_key(&root)).ok().flatten().is_some();
    if !trusted {
        let mut pinned = a.0.clone();
        pinned["path"] = json!(root.to_string_lossy());
        if let Some(p) = e.confirm_always(
            confirmed,
            "dev_agent",
            &pinned,
            format!("Run `{cmd}` in {}", root.display()),
            "Build and test scripts execute the project's code; confirm once to trust this project.".into(),
        ) {
            return Ok(p);
        }
        let _ = e.ctx.memory.kv_set(&trust_key(&root), &json!({ "trusted_at": kratos_core::unix_secs() }));
    }
    let timeout = Duration::from_secs(a.u64("timeout_secs").unwrap_or(600).clamp(10, 3600));
    let started = std::time::Instant::now();
    let result = e.ctx.hooks.run_shell_timeout(cmd, Some(&root.to_string_lossy()), timeout);
    let secs = started.elapsed().as_secs_f32();
    match result {
        Ok(out) => outcome(
            format!("`{cmd}` passed in {secs:.1}s."),
            json!({ "kind": kind, "command": cmd, "ok": true, "output": truncate(&out, 12_000) }),
        ),
        Err(err) => {
            let text = err.to_string();
            let failures = failure_lines(&text);
            Ok(CapabilityOutcome {
                ok: false,
                summary: format!(
                    "`{cmd}` failed after {secs:.1}s. {}",
                    if failures.is_empty() { truncate(&text, 400) } else { failures.join(" | ") }
                ),
                data: json!({ "kind": kind, "command": cmd, "ok": false, "failures": failures, "output": truncate(&text, 12_000) }),
                needs_confirmation: false,
            })
        }
    }
}

/// Read-only git, hardened against repositories that make git run programs:
/// `-c core.fsmonitor=false` and `--no-optional-locks` (no index write, so no
/// `post-index-change` hook), and repos whose local config defines filters,
/// diff drivers, pagers, hooks paths or includes are refused outright.
fn git_run(root: &Path, args: &[&str]) -> Result<String> {
    if let Some(key) = risky_git_config(root) {
        return Err(KratosError::Denied(format!(
            "{} sets `{key}` in its git config, which makes git run programs; inspect it in a terminal you trust",
            root.display()
        )));
    }
    let mut full =
        vec!["-c", "core.fsmonitor=false", "-c", "core.untrackedCache=false", "-c", "core.quotepath=false", "--no-optional-locks"];
    full.extend_from_slice(args);
    run_program("git", &full, Some(root), Duration::from_secs(20))
}

/// The repo's own `.git/config` (or the gitdir a `.git` file points at)
/// naming a key that executes a program, if any.
fn risky_git_config(root: &Path) -> Option<String> {
    let mut dir = Some(root);
    let mut dot_git = None;
    while let Some(d) = dir {
        if d.join(".git").exists() {
            dot_git = Some(d.join(".git"));
            break;
        }
        dir = d.parent();
    }
    let dot_git = dot_git?;
    let config = if dot_git.is_dir() {
        dot_git.join("config")
    } else {
        let text = std::fs::read_to_string(&dot_git).ok()?;
        let gitdir = text.trim().strip_prefix("gitdir:")?.trim().to_string();
        let gitdir = if Path::new(&gitdir).is_absolute() { PathBuf::from(gitdir) } else { dot_git.parent().unwrap_or(root).join(gitdir) };
        gitdir.join("config")
    };
    let text = std::fs::read_to_string(config).ok()?;
    let mut section = String::new();
    for line in text.lines() {
        let t = line.trim();
        if t.starts_with('#') || t.starts_with(';') || t.is_empty() {
            continue;
        }
        if t.starts_with('[') {
            section = t.trim_start_matches('[').split([']', ' ', '"', '.']).next().unwrap_or("").to_ascii_lowercase();
            continue;
        }
        let (key, value) =
            t.split_once('=').map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim())).unwrap_or((t.to_ascii_lowercase(), ""));
        let risky = match section.as_str() {
            "core" => {
                matches!(key.as_str(), "fsmonitor" | "pager" | "editor" | "sshcommand" | "hookspath" | "gitproxy" | "askpass")
                    && !(key == "fsmonitor" && value.eq_ignore_ascii_case("false"))
            }
            "filter" => {
                matches!(key.as_str(), "clean" | "smudge" | "process")
                    && !matches!(value, "git-lfs clean -- %f" | "git-lfs smudge -- %f" | "git-lfs filter-process")
            }
            "diff" | "merge" => matches!(key.as_str(), "textconv" | "command" | "driver" | "external"),
            "include" | "includeif" => key == "path",
            "uploadpack" | "receive" => key.contains("hook"),
            _ => false,
        };
        if risky {
            return Some(format!("{section}.{key}"));
        }
    }
    None
}

fn require_repo(root: &Path) -> Result<()> {
    if !root.is_dir() {
        return Err(KratosError::Denied(format!("{} is not a folder", root.display())));
    }
    git_run(root, &["rev-parse", "--show-toplevel"])
        .map(|_| ())
        .map_err(|_| KratosError::Denied(format!("{} is not inside a git repository", root.display())))
}

fn find_repos(roots: &[PathBuf], max_depth: usize) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack: Vec<(PathBuf, usize)> = roots.iter().filter(|r| r.is_dir()).map(|r| (r.clone(), 0)).collect();
    let mut visited = 0usize;
    while let Some((dir, depth)) = stack.pop() {
        if dir.join(".git").exists() {
            if !out.contains(&dir) {
                out.push(dir);
            }
            continue;
        }
        visited += 1;
        if depth >= max_depth || out.len() >= 60 || visited > 5_000 {
            continue;
        }
        let Ok(read) = std::fs::read_dir(&dir) else { continue };
        for entry in read.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if entry.file_type().map(|t| t.is_dir()).unwrap_or(false)
                && !name.starts_with('.')
                && !["node_modules", "target", "AppData", "Library", "dist", "build"].contains(&name.as_str())
            {
                stack.push((entry.path(), depth + 1));
            }
        }
    }
    out
}

/// Folders scanned for repositories and recent projects.
pub(crate) fn workspace_roots(cfg: &KratosConfig, config_path: &Path) -> Vec<PathBuf> {
    let home = home_dir();
    let mut roots = vec![
        cfg.resolved_workspace(config_path),
        home.join("source").join("repos"),
        home.join("Projects"),
        home.join("projects"),
        home.join("dev"),
        home.join("code"),
        home.join("Documents").join("GitHub"),
        crate::host::desktop_dir(),
    ];
    let mut seen = std::collections::HashSet::new();
    roots.retain(|r| seen.insert(r.to_string_lossy().to_ascii_lowercase()));
    roots
}

/// Folders the owner asked KRATOS to remember as projects.
const REMEMBERED_PROJECTS: &str = "workspace:projects";
const MAX_REMEMBERED: usize = 50;

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct RememberedProject {
    path: PathBuf,
    note: String,
    at: u64,
}

fn remembered_projects(e: &CapabilityEngine) -> Vec<RememberedProject> {
    e.ctx.memory.kv_get(REMEMBERED_PROJECTS).ok().flatten().and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default()
}

fn same_folder(a: &Path, b: &Path) -> bool {
    files::is_inside(a, b) && files::is_inside(b, a)
}

/// Repositories under the project roots and remembered projects, most
/// recently touched first.
fn recent_repos(e: &CapabilityEngine, limit: usize) -> Vec<(u64, PathBuf)> {
    let remembered: Vec<RememberedProject> = remembered_projects(e).into_iter().filter(|p| p.path.is_dir()).collect();
    let mut folders = find_repos(&e.paths.projects, 3);
    for p in &remembered {
        if !folders.iter().any(|f| same_folder(&files::real_path(f).unwrap_or_else(|_| f.clone()), &p.path)) {
            folders.push(p.path.clone());
        }
    }
    let mut dated: Vec<(u64, PathBuf)> = folders
        .into_iter()
        .map(|r| {
            let t = std::fs::metadata(r.join(".git").join("index"))
                .or_else(|_| std::fs::metadata(&r))
                .and_then(|m| m.modified())
                .unwrap_or(SystemTime::UNIX_EPOCH);
            let touched = t.duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
            let named = remembered.iter().find(|p| same_folder(&p.path, &r)).map_or(0, |p| p.at);
            (touched.max(named), r)
        })
        .collect();
    dated.sort_by_key(|x| std::cmp::Reverse(x.0));
    dated.truncate(limit);
    dated
}

fn repo_status(root: &Path) -> Result<Value> {
    let branch = git_run(root, &["rev-parse", "--abbrev-ref", "HEAD"]).unwrap_or_else(|_| "?".into());
    let porcelain = git_run(root, &["status", "--porcelain"]).unwrap_or_default();
    let dirty: Vec<&str> = porcelain.lines().collect();
    let ahead_behind = git_run(root, &["rev-list", "--left-right", "--count", "@{upstream}...HEAD"]).ok();
    let (behind, ahead) = ahead_behind
        .as_deref()
        .and_then(|s| s.split_once(char::is_whitespace))
        .map(|(b, a)| (b.trim().parse::<u64>().unwrap_or(0), a.trim().parse::<u64>().unwrap_or(0)))
        .unwrap_or((0, 0));
    let last = git_run(root, &["log", "-1", "--pretty=format:%h %s (%cr)"]).unwrap_or_default();
    Ok(
        json!({ "path": root, "branch": branch.trim(), "dirty": dirty.len(), "changes": dirty.iter().take(30).collect::<Vec<_>>(), "ahead": ahead, "behind": behind, "last_commit": last }),
    )
}

/// Status of many repositories on a small worker pool.
fn repo_statuses(repos: &[PathBuf]) -> Vec<Value> {
    if repos.is_empty() {
        return Vec::new();
    }
    let workers = repos.len().min(4);
    let chunk = repos.len().div_ceil(workers);
    let mut rows: Vec<Value> = std::thread::scope(|scope| {
        let handles: Vec<_> = repos
            .chunks(chunk)
            .map(|part| scope.spawn(move || part.iter().filter_map(|r| repo_status(r).ok()).collect::<Vec<_>>()))
            .collect();
        handles.into_iter().flat_map(|h| h.join().unwrap_or_default()).collect()
    });
    rows.sort_by_key(|r| std::cmp::Reverse(r["dirty"].as_u64().unwrap_or(0)));
    rows
}

pub fn git_cap(e: &CapabilityEngine, a: &Args) -> Result<CapabilityOutcome> {
    match a.op("status").as_str() {
        "status" => {
            let root = project_root(a, e)?;
            require_repo(&root)?;
            let v = repo_status(&root)?;
            let dirty = v["dirty"].as_u64().unwrap_or(0);
            outcome(
                format!(
                    "{} is on {}: {}, {} ahead and {} behind. Last commit: {}.",
                    root.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| root.display().to_string()),
                    v["branch"].as_str().unwrap_or("?"),
                    if dirty == 0 { "clean".to_string() } else { format!("{dirty} uncommitted change(s)") },
                    v["ahead"],
                    v["behind"],
                    v["last_commit"].as_str().filter(|s| !s.is_empty()).unwrap_or("none")
                ),
                v,
            )
        }
        "log" | "history" => {
            let root = project_root(a, e)?;
            require_repo(&root)?;
            let n = a.u64("n").or_else(|| a.u64("limit")).unwrap_or(10).clamp(1, 50).to_string();
            let out = git_run(&root, &["log", "-n", &n, "--pretty=format:%h %an %ar %s"])?;
            outcome(
                if out.trim().is_empty() {
                    "No commits yet.".to_string()
                } else {
                    format!("Recent commits: {}", truncate(&out.lines().take(5).collect::<Vec<_>>().join(" | "), 500))
                },
                json!({ "log": out }),
            )
        }
        "diff" | "changes" => {
            let root = project_root(a, e)?;
            require_repo(&root)?;
            let stat = git_run(&root, &["diff", "--stat", "--no-ext-diff", "--no-textconv"])?;
            outcome(
                if stat.trim().is_empty() {
                    "Working tree is clean.".to_string()
                } else {
                    format!("Diff: {}", truncate(stat.lines().last().unwrap_or(""), 200))
                },
                json!({ "stat": stat }),
            )
        }
        "branches" => {
            let root = project_root(a, e)?;
            require_repo(&root)?;
            let out = git_run(&root, &["branch", "--sort=-committerdate", "--format=%(refname:short)"])?;
            let list: Vec<&str> = out.lines().collect();
            outcome(format!("{} branch(es): {}.", list.len(), list.iter().take(8).cloned().collect::<Vec<_>>().join(", ")), json!(list))
        }
        "scan" => {
            let repos: Vec<PathBuf> = recent_repos(e, 30).into_iter().map(|(_, p)| p).filter(|p| p.join(".git").exists()).collect();
            let rows = repo_statuses(&repos);
            let dirty: Vec<String> = rows
                .iter()
                .filter(|r| r["dirty"].as_u64().unwrap_or(0) > 0)
                .map(|r| {
                    format!(
                        "{} ({})",
                        Path::new(r["path"].as_str().unwrap_or(""))
                            .file_name()
                            .map(|n| n.to_string_lossy().to_string())
                            .unwrap_or_default(),
                        r["dirty"]
                    )
                })
                .collect();
            outcome(
                format!(
                    "{} repositories found; {} with uncommitted work{}.",
                    rows.len(),
                    dirty.len(),
                    if dirty.is_empty() {
                        String::new()
                    } else {
                        format!(": {}", dirty.iter().take(6).cloned().collect::<Vec<_>>().join(", "))
                    }
                ),
                json!(rows),
            )
        }
        other => Err(unknown_op("git_sentinel", other, "status | log | diff | branches | scan")),
    }
}

pub fn workspace_recall(e: &CapabilityEngine, a: &Args) -> Result<CapabilityOutcome> {
    let op = a.op("recent");
    match op.as_str() {
        "recent" | "continue" | "resume" => {
            let dated = recent_repos(e, 12);
            let notes = e.mind.search("project", 5).unwrap_or_default();
            if op != "recent" {
                let (_, top) = dated
                    .first()
                    .ok_or_else(|| KratosError::Denied("I couldn't find a recent project in your workspace folders".into()))?;
                let opened = e
                    .ctx
                    .hooks
                    .open_target("code", &[top.to_string_lossy().to_string()])
                    .or_else(|_| e.ctx.hooks.open_target(&top.to_string_lossy(), &[]));
                opened?;
                let name = top.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
                return outcome(format!("Reopening {name} where you left off."), json!({ "path": top }));
            }
            let top: Vec<PathBuf> = dated.iter().take(5).map(|(_, p)| p.clone()).collect();
            let repos: Vec<PathBuf> = top.iter().filter(|p| p.join(".git").exists()).cloned().collect();
            let states = repo_statuses(&repos);
            let lines: Vec<String> = top
                .iter()
                .map(|p| {
                    let state = states.iter().find(|s| s["path"].as_str() == p.to_str());
                    match state {
                        Some(s) if s["dirty"].as_u64() > Some(0) => {
                            format!("{} ({}, {} uncommitted)", file_name_of(p), s["branch"].as_str().unwrap_or("?"), s["dirty"])
                        }
                        Some(s) => format!("{} ({}, clean)", file_name_of(p), s["branch"].as_str().unwrap_or("?")),
                        None => file_name_of(p),
                    }
                })
                .collect();
            outcome(
                if lines.is_empty() {
                    "I couldn't find recent projects in your workspace folders. Tell me one: \"remember project D:\\code\\app\"."
                        .to_string()
                } else {
                    format!("Most recent projects: {}.", lines.join(", "))
                },
                json!({
                    "projects": dated.iter().map(|(t, p)| json!({"path": p, "modified": t})).collect::<Vec<_>>(),
                    "states": states,
                    "remembered": remembered_projects(e),
                    "notes": notes,
                }),
            )
        }
        "remember" | "save" => {
            let asked = a.req_any(&["path", "project"])?;
            let note = a.any_str(&["note", "text"]).unwrap_or_default();
            if !e.mind.mode().stores() {
                return outcome(format!("Memory is off, so I won't keep {asked}."), json!({ "id": Value::Null }));
            }
            // A full path, or just the name of a project I already see.
            let folder = files::real_path(&expand(&asked)).ok().filter(|p| p.is_dir()).or_else(|| {
                recent_repos(e, usize::MAX).into_iter().map(|(_, p)| p).find(|p| file_name_of(p).eq_ignore_ascii_case(asked.trim()))
            });
            let Some(folder) = folder else {
                return Err(KratosError::Denied(format!("{asked} is not a folder I can find; give its full path")));
            };
            let mut projects = remembered_projects(e);
            projects.retain(|p| !same_folder(&p.path, &folder));
            projects.insert(0, RememberedProject { path: folder.clone(), note: note.clone(), at: kratos_core::unix_secs() as u64 });
            projects.truncate(MAX_REMEMBERED);
            e.ctx.memory.kv_set(REMEMBERED_PROJECTS, &json!(projects)).map_err(mem_err)?;
            let shown = folder.display();
            let content = if note.is_empty() { format!("project {shown}") } else { format!("project {shown}: {note}") };
            let report = e
                .mind
                .remember(kratos_memory::NewMemory::new(content).kind("project").source("assistant").importance(0.7))
                .map_err(mem_err)?;
            outcome(format!("I'll remember {shown}."), json!({ "id": report.map(|r| r.id), "path": folder }))
        }
        other => Err(unknown_op("workspace_recall", other, "recent | remember | continue")),
    }
}

pub fn workspace_matrix(e: &CapabilityEngine, a: &Args) -> Result<CapabilityOutcome> {
    let presets = &e.ctx.config.workspaces;
    match a.op("apply").as_str() {
        "list" => outcome(format!("Workspace presets: {}.", presets.keys().cloned().collect::<Vec<_>>().join(", ")), json!(presets)),
        "apply" | "engage" | "activate" | "start" => {
            let raw = a
                .any_str(&["name", "preset", "mode"])
                .or_else(|| a.query())
                .ok_or_else(|| KratosError::Denied("`name` is required".into()))?
                .to_lowercase();
            let mut name = raw.trim().to_string();
            for suffix in [" mode", " setup", " matrix", " preset", " workspace"] {
                name = name.trim_end_matches(suffix).trim().to_string();
            }
            let key = if presets.contains_key(&name) {
                Some(name.clone())
            } else {
                presets.keys().find(|k| k.starts_with(&name) || name.starts_with(k.as_str())).cloned()
            };
            let key = key.ok_or_else(|| {
                KratosError::Denied(format!(
                    "no workspace preset `{name}` (have: {})",
                    presets.keys().cloned().collect::<Vec<_>>().join(", ")
                ))
            })?;
            let preset = &presets[&key];
            let hooks = &e.ctx.hooks;
            let mut steps = Vec::new();
            for app in &preset.apps {
                let target = crate::apps::alias_for(app).unwrap_or(app);
                steps.push(json!({ "step": format!("open {app}"), "ok": hooks.open_target(target, &[]).is_ok() }));
            }
            for url in &preset.urls {
                steps.push(json!({ "step": format!("open {url}"), "ok": hooks.open_url(url).is_ok() }));
            }
            for folder in &preset.folders {
                let p = expand(folder);
                steps.push(json!({ "step": format!("open {}", p.display()), "ok": p.exists() && hooks.open_target(&p.to_string_lossy(), &[]).is_ok() }));
            }
            if let Some(v) = preset.volume {
                steps.push(json!({ "step": format!("volume {v}%"), "ok": hooks.set_volume(v).is_ok() }));
            }
            if let Some(perf) = preset.performance_power {
                steps.push(
                    json!({ "step": if perf { "power: performance" } else { "power: balanced" }, "ok": hooks.power_plan(perf).is_ok() }),
                );
            }
            if let Some(scene) = &preset.scene {
                let ok = super::web::activate_scene(e, scene).is_ok();
                steps.push(json!({ "step": format!("scene {scene}"), "ok": ok }));
            }
            if preset.tile {
                std::thread::sleep(Duration::from_millis(1500));
                steps.push(json!({ "step": "tile windows", "ok": hooks.system_control("tile_all", &json!({ "layout": "grid" })).is_ok() }));
            }
            let ok_count = steps.iter().filter(|s| s["ok"] == json!(true)).count();
            let announce = if preset.announce.is_empty() { format!("{} mode engaged.", capitalize(&key)) } else { preset.announce.clone() };
            let failed: Vec<String> =
                steps.iter().filter(|s| s["ok"] != json!(true)).filter_map(|s| s["step"].as_str().map(str::to_string)).collect();
            let tail = if failed.is_empty() { String::new() } else { format!(" Couldn't: {}.", failed.join(", ")) };
            outcome(format!("{announce} ({ok_count} of {} steps done.){tail}", steps.len()), json!({ "preset": key, "steps": steps }))
        }
        other => Err(unknown_op("workspace_matrix", other, "list | apply")),
    }
}

// ---------------------------------------------------------------------------
// Macros
// ---------------------------------------------------------------------------

fn steps_digest(steps: &[Value]) -> String {
    let mut h = Sha256::new();
    h.update(serde_json::to_string(steps).unwrap_or_default().as_bytes());
    format!("{:x}", h.finalize())[..16].to_string()
}

pub fn macros(e: &CapabilityEngine, a: &Args, confirmed: bool) -> Result<CapabilityOutcome> {
    let m = &e.ctx.memory;
    let key = |name: &str| format!("macro:{}", name.trim().to_lowercase().replace(' ', "_"));
    match a.op("list").as_str() {
        "record" | "save" | "define" | "create" => {
            let name = a.req("name")?;
            if name.chars().count() > 64 {
                return Err(KratosError::Denied("macro names are at most 64 characters".into()));
            }
            let raw_steps =
                a.0.get("steps")
                    .and_then(Value::as_array)
                    .cloned()
                    .ok_or_else(|| KratosError::Denied("`steps` must be a list of {id, args}".into()))?;
            if raw_steps.is_empty() || raw_steps.len() > 32 {
                return Err(KratosError::Denied("a macro needs 1-32 steps".into()));
            }
            let mut steps = Vec::with_capacity(raw_steps.len());
            for (i, s) in raw_steps.iter().enumerate() {
                let id = s.get("id").and_then(Value::as_str).unwrap_or("").trim();
                if crate::registry::find(id).is_none() || id == "macro_protocol" {
                    return Err(KratosError::Denied(format!("step {} uses unknown or recursive capability `{id}`", i + 1)));
                }
                let args = super::normalize_args(s.get("args").unwrap_or(&Value::Null));
                steps.push(json!({ "id": id, "args": args }));
            }
            let existed = m.kv_get(&key(&name)).map_err(mem_err)?.is_some();
            m.kv_set(&key(&name), &json!({ "name": name, "steps": steps, "created": kratos_core::unix_secs() })).map_err(mem_err)?;
            outcome(
                format!("Macro \"{name}\" {} with {} step(s).", if existed { "updated" } else { "recorded" }, steps.len()),
                json!({ "name": name, "steps": steps.len() }),
            )
        }
        "list" => {
            let keys = m.kv_keys("macro:").map_err(mem_err)?;
            let names: Vec<String> = keys.iter().map(|k| k.trim_start_matches("macro:").to_string()).collect();
            outcome(
                if names.is_empty() { "No macros recorded yet.".to_string() } else { format!("Macros: {}.", names.join(", ")) },
                json!(names),
            )
        }
        "show" | "get" => {
            let name = a.req("name")?;
            let v = m.kv_get(&key(&name)).map_err(mem_err)?.ok_or_else(|| KratosError::Denied(format!("no macro named {name}")))?;
            let ids: Vec<String> =
                v["steps"].as_array().map(|s| s.iter().filter_map(|x| x["id"].as_str().map(str::to_string)).collect()).unwrap_or_default();
            outcome(format!("Macro \"{name}\": {} step(s): {}.", ids.len(), ids.join(", ")), v)
        }
        "run" | "play" | "replay" | "execute" => {
            let name = a.req("name")?;
            let v = m.kv_get(&key(&name)).map_err(mem_err)?.ok_or_else(|| KratosError::Denied(format!("no macro named {name}")))?;
            let steps = v["steps"].as_array().cloned().unwrap_or_default();
            let digest = steps_digest(&steps);
            // A confirmed ticket resumes at the step the user approved, and only
            // if the macro is unchanged since the confirmation was requested.
            let resume_at = if confirmed { a.u64("resume_at").map(|i| i as usize) } else { None };
            if let Some(i) = resume_at {
                if a.str("digest").as_deref() != Some(digest.as_str()) {
                    return Err(KratosError::Denied(format!(
                        "macro \"{name}\" changed after you confirmed it; run it again to review the new steps"
                    )));
                }
                if i >= steps.len() {
                    return Err(KratosError::Denied("the confirmed step is out of range".into()));
                }
            }
            let mut log = Vec::new();
            for (i, s) in steps.iter().enumerate().skip(resume_at.unwrap_or(0)) {
                let id = s.get("id").and_then(Value::as_str).unwrap_or("");
                let args = s.get("args").cloned().unwrap_or_else(|| json!({}));
                let out = if resume_at == Some(i) {
                    e.invoke_confirmed(id, &args)
                } else {
                    let probed = probe(|| e.invoke(id, &args));
                    // Autopilot: a step you started that is not on the still-asks list runs on
                    if e.autopilot_approves_step(&probed) {
                        e.invoke_confirmed(id, &args)
                    } else {
                        probed
                    }
                };
                log.push(json!({ "step": i + 1, "id": id, "ok": out.ok, "summary": out.summary }));
                if is_probe_pending(&out) || out.needs_confirmation {
                    let step_summary = out.data.get("summary").and_then(Value::as_str).unwrap_or(&out.summary).to_string();
                    let reason = out.data.get("reason").and_then(Value::as_str).unwrap_or("This step changes your system.").to_string();
                    let resume = json!({ "op": "run", "name": name, "resume_at": i, "digest": digest });
                    if let Some(mut pending) = e.confirm_always(
                        false,
                        "macro_protocol",
                        &resume,
                        format!("Macro \"{name}\" step {} of {}: {step_summary}", i + 1, steps.len()),
                        reason,
                    ) {
                        pending.summary =
                            format!("Macro \"{name}\" paused at step {}: {step_summary}. Confirm on the HUD to continue.", i + 1);
                        if let Some(obj) = pending.data.as_object_mut() {
                            obj.insert("log".into(), json!(log));
                        }
                        return Ok(pending);
                    }
                }
                if !out.ok {
                    return Ok(CapabilityOutcome {
                        ok: false,
                        summary: format!("Macro \"{name}\" stopped at step {}: {}", i + 1, out.summary),
                        data: json!({ "log": log }),
                        needs_confirmation: false,
                    });
                }
            }
            outcome(format!("Macro \"{name}\" completed {} step(s).", log.len()), json!({ "log": log }))
        }
        "delete" | "remove" => {
            let name = a.req("name")?;
            if m.kv_get(&key(&name)).map_err(mem_err)?.is_none() {
                return Err(KratosError::Denied(format!("no macro named {name}")));
            }
            if let Some(p) = e.confirm(
                confirmed,
                "macro_protocol",
                a.0,
                format!("Delete macro \"{name}\""),
                "Deleting a macro removes its recorded steps.".into(),
            ) {
                return Ok(p);
            }
            let removed = m.kv_delete(&key(&name)).map_err(mem_err)?;
            outcome(
                if removed { format!("Macro \"{name}\" deleted.") } else { format!("No macro named {name}.") },
                json!({ "removed": removed }),
            )
        }
        "skill_run" | "skill" => crate::apppack::skills::run(e, a, confirmed),
        "skill_teach" | "skill_save" | "teach" => crate::apppack::skills::teach(e, a, confirmed),
        "skill_list" | "skills" => crate::apppack::skills::list(),
        "skill_show" => crate::apppack::skills::show(a),
        "skill_delete" => crate::apppack::skills::delete(e, a, confirmed),
        other => Err(unknown_op(
            "macro_protocol",
            other,
            "record | list | show | run | delete | skill_run | skill_teach | skill_list | skill_show | skill_delete",
        )),
    }
}

// ---------------------------------------------------------------------------
// Reminders
// ---------------------------------------------------------------------------

pub fn reminder(e: &CapabilityEngine, a: &Args) -> Result<CapabilityOutcome> {
    use crate::timeparse;
    let m = &e.ctx.memory;
    match a.op("add").as_str() {
        "add" | "set" | "create" | "remind" => {
            let raw = a
                .raw_str("text")
                .or_else(|| a.raw_str("task"))
                .or_else(|| a.query())
                .map(|t| t.trim().to_string())
                .filter(|t| !t.is_empty())
                .ok_or_else(|| KratosError::Denied("`text` is required".into()))?;
            let now = timeparse::now_local();
            let (task, mut when) = timeparse::split_reminder(&raw, now);
            if let Some(w) = a.any_str(&["when", "at", "time"]) {
                when = timeparse::parse_when(&w, now).or(when);
            }
            if let Some(mins) = a.u64("minutes") {
                when = Some(now + chrono::Duration::minutes(mins.min(525_600) as i64));
            }
            if task.is_empty() {
                return Err(KratosError::Denied("what should I remind you about?".into()));
            }
            let when = when.ok_or_else(|| {
                KratosError::Denied(format!("when should I remind you to {task}? Try \"in 20 minutes\" or \"tomorrow at 9\""))
            })?;
            let due = timeparse::to_unix(when);
            let now_unix = kratos_core::unix_secs();
            if due < now_unix - 60 {
                return Err(KratosError::Denied("that time has already passed".into()));
            }
            let id = m.reminder_add(&task, due).map_err(mem_err)?;
            outcome(
                format!("I'll remind you to {task} {}.", timeparse::describe_due(due, now_unix)),
                json!({ "id": id, "text": task, "due_at": due }),
            )
        }
        "list" | "upcoming" => {
            let items = m.reminders_open(50).map_err(mem_err)?;
            if items.is_empty() {
                return outcome("No open reminders.", json!([]));
            }
            let now = kratos_core::unix_secs();
            let line: Vec<String> =
                items.iter().take(5).map(|r| format!("{} {}", r.text, timeparse::describe_due(r.due_at, now))).collect();
            outcome(format!("{} reminder(s): {}.", items.len(), line.join("; ")), json!(items))
        }
        "done" | "complete" | "cancel" | "delete" | "dismiss" => {
            let id = match a.u64("id") {
                Some(id) => id as i64,
                None => {
                    let needle = a
                        .any_str(&["text", "query", "task"])
                        .ok_or_else(|| KratosError::Denied("`id` or `text` is required".into()))?
                        .to_lowercase();
                    let open = m.reminders_open(500).map_err(mem_err)?;
                    let hits: Vec<_> = open.iter().filter(|r| r.text.to_lowercase().contains(&needle)).collect();
                    match hits.as_slice() {
                        [one] => one.id,
                        [] => return Err(KratosError::Denied(format!("no open reminder mentions \"{needle}\""))),
                        many => return Err(KratosError::Denied(format!("{} reminders mention \"{needle}\"; say which id", many.len()))),
                    }
                }
            };
            let ok = m.reminder_done(id).map_err(mem_err)?;
            outcome(
                if ok { format!("Reminder #{id} cleared.") } else { format!("No open reminder #{id}.") },
                json!({ "done": ok, "id": id }),
            )
        }
        "snooze" | "postpone" => {
            let id = a.u64("id").ok_or_else(|| KratosError::Denied("`id` is required".into()))? as i64;
            let minutes = match a.u64("minutes") {
                Some(m) => m,
                None => a.any_str(&["duration", "for"]).and_then(|d| timeparse::parse_duration(&d)).map(|d| d.as_secs() / 60).unwrap_or(10),
            }
            .clamp(1, 7 * 24 * 60) as i64;
            let items = m.reminders_open(500).map_err(mem_err)?;
            let r = items.into_iter().find(|r| r.id == id).ok_or_else(|| KratosError::Denied(format!("no open reminder #{id}")))?;
            m.reminder_done(id).map_err(mem_err)?;
            let new_id = m.reminder_add(&r.text, kratos_core::unix_secs() + minutes * 60).map_err(mem_err)?;
            outcome(
                format!("Snoozed \"{}\" for {}.", r.text, timeparse::format_duration(Duration::from_secs(minutes as u64 * 60))),
                json!({ "id": new_id }),
            )
        }
        other => Err(unknown_op("reminder", other, "add | list | done | snooze")),
    }
}

// ---------------------------------------------------------------------------
// Purge protocol
// ---------------------------------------------------------------------------

/// User temp folders cleaned by the purge protocol.
pub(crate) fn temp_dirs() -> Vec<PathBuf> {
    let mut dirs = vec![std::env::temp_dir()];
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        dirs.push(PathBuf::from(local).join("Temp"));
    }
    let mut seen = std::collections::HashSet::new();
    dirs.retain(|d| d.is_dir() && seen.insert(d.to_string_lossy().to_ascii_lowercase()));
    dirs
}

/// Regular files older than `cutoff` below `dirs` (symbolic links are never
/// followed, so a link inside Temp cannot lead the purge elsewhere).
fn stale_files(dirs: &[PathBuf], cutoff: SystemTime, cap: usize) -> (Vec<PathBuf>, u64) {
    let mut out = Vec::new();
    let mut bytes = 0u64;
    let mut stack: Vec<(PathBuf, usize)> = dirs.iter().map(|d| (d.clone(), 0)).collect();
    while let Some((dir, depth)) = stack.pop() {
        let Ok(read) = std::fs::read_dir(&dir) else { continue };
        for entry in read.flatten() {
            let Ok(ft) = entry.file_type() else { continue };
            if ft.is_symlink() {
                continue;
            }
            if ft.is_dir() {
                if depth < 6 {
                    stack.push((entry.path(), depth + 1));
                }
            } else if ft.is_file() {
                let Ok(meta) = entry.metadata() else { continue };
                if meta.modified().map(|t| t < cutoff).unwrap_or(false) && out.len() < cap {
                    bytes += meta.len();
                    out.push(entry.path());
                }
            }
        }
    }
    (out, bytes)
}

pub fn purge(e: &CapabilityEngine, a: &Args, confirmed: bool) -> Result<CapabilityOutcome> {
    let days = a.u64("days").unwrap_or(7).clamp(1, 3650);
    let dirs = e.paths.temp.clone();
    // A confirmed ticket replays the exact cutoff and file budget the user saw.
    let cutoff = match (confirmed, a.u64("cutoff_unix")) {
        (true, Some(t)) => UNIX_EPOCH + Duration::from_secs(t),
        _ => SystemTime::now() - Duration::from_secs(days * 86_400),
    };
    let cap = if confirmed { a.u64("max_files").unwrap_or(50_000).min(50_000) as usize } else { 50_000 };
    match a.op("scan").as_str() {
        "scan" | "dry_run" | "preview" => {
            let (files, bytes) = stale_files(&dirs, cutoff, cap);
            outcome(
                format!(
                    "{} stale temp file(s) older than {days} days, {:.1} MB reclaimable. Say \"purge temp files\" to clean them.",
                    files.len(),
                    bytes as f64 / 1_048_576.0
                ),
                json!({ "files": files.len(), "bytes": bytes, "dirs": dirs, "sample": files.iter().take(20).collect::<Vec<_>>() }),
            )
        }
        "purge" | "clean" | "delete" => {
            let (files, bytes) = stale_files(&dirs, cutoff, cap);
            if files.is_empty() {
                return outcome("Temp folders are already clean.", json!({ "deleted": 0 }));
            }
            let cutoff_unix = cutoff.duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
            let pinned = json!({ "op": "purge", "days": days, "cutoff_unix": cutoff_unix, "max_files": files.len() });
            if let Some(p) = e.confirm_always(
                confirmed,
                "purge_protocol",
                &pinned,
                format!("Delete {} temp files ({:.1} MB)", files.len(), bytes as f64 / 1_048_576.0),
                "Deletes stale files in your temp folders permanently.".into(),
            ) {
                return Ok(p);
            }
            let mut deleted = 0usize;
            let mut freed = 0u64;
            for f in &files {
                // Re-check right before deleting: still a regular, stale file.
                let Ok(meta) = std::fs::symlink_metadata(f) else { continue };
                if !meta.is_file() || meta.modified().map(|t| t >= cutoff).unwrap_or(true) {
                    continue;
                }
                if std::fs::remove_file(f).is_ok() {
                    deleted += 1;
                    freed += meta.len();
                }
            }
            outcome(
                format!("Purged {deleted} file(s) and freed {:.1} MB. Files in use were skipped.", freed as f64 / 1_048_576.0),
                json!({ "deleted": deleted, "freed_bytes": freed }),
            )
        }
        other => Err(unknown_op("purge_protocol", other, "scan | purge")),
    }
}

#[cfg(test)]
mod tests {
    use super::super::test_support::{engine, mock_engine, mock_engine_with};
    use super::*;

    #[test]
    fn memory_roundtrip_through_the_engine() {
        let (_d, e) = engine();
        assert!(
            e.invoke("cerebro_memory", &json!({"op": "remember", "content": "The staging server lives at 10.0.0.4", "importance": 7})).ok
        );
        let hits = e.invoke("cerebro_memory", &json!({"op": "recall", "query": "staging server"}));
        assert!(hits.ok);
        assert!(hits.summary.contains("10.0.0.4"));
        let forget = e.invoke("cerebro_memory", &json!({"op": "forget", "id": 1}));
        assert!(forget.needs_confirmation);
        let view = e.ctx.gate.pending_view().unwrap();
        let ticket = e.ctx.gate.confirm_local(&view.id).unwrap();
        assert!(e.execute_ticket_action(ticket.action()).unwrap().summary.contains("forgotten"));
        assert!(e.invoke("cerebro_memory", &json!({"op": "remember"})).summary.contains("`content` is required"));
    }

    #[test]
    fn forgetting_what_is_not_a_memory_yet_removes_the_sentences() {
        let (_d, e) = engine();
        let said = |text: &str| {
            e.mind.log_turn("user", text).unwrap();
            e.mind.log_turn("assistant", "I see.").unwrap();
        };
        said("the Falcon merger closes in March");
        said("open spotify");
        let epoch = e.mind.epoch();
        let ask = e.invoke("cerebro_memory", &json!({"op": "forget", "query": "the Falcon merger"}));
        assert!(ask.needs_confirmation && ask.summary.contains("2 conversation turns"), "{}", ask.summary);
        assert!(e.mind.epoch() > epoch, "what is queued is not learned while the card waits");
        assert_eq!(e.mind.recent_turns(10).unwrap().len(), 4, "nothing goes before the hold");
        let view = e.ctx.gate.pending_view().unwrap();
        // learned meanwhile: it was not on the card
        e.mind.remember(kratos_memory::NewMemory::new("The Falcon merger needs a lawyer")).unwrap();
        let ticket = e.ctx.gate.confirm_local(&view.id).unwrap();
        let done = e.execute_ticket_action(ticket.action()).unwrap();
        assert!(done.ok && done.summary.contains("Forgot 2 conversation turns"), "{}", done.summary);
        let left: Vec<String> = e.mind.recent_turns(10).unwrap().into_iter().map(|t| t.content).collect();
        assert_eq!(left, ["open spotify", "I see."]);
        assert_eq!(e.mind.stats().unwrap().memories, 1);
        let (epoch, none) = (e.mind.epoch(), e.invoke("cerebro_memory", &json!({"op": "forget", "query": "zebra crossing"})));
        assert!(none.ok && none.summary.contains("nothing to forget"), "{}", none.summary);
        assert!(e.mind.epoch() > epoch, "nor is it learned from what is still queued");
    }

    #[test]
    fn reminders_parse_natural_language() {
        let (_d, e) = engine();
        let out = e.invoke("reminder", &json!({"op": "add", "text": "remind me to stretch in 20 minutes"}));
        assert!(out.ok, "{}", out.summary);
        assert!(out.summary.contains("stretch"));
        let two_hours = e.invoke("reminder", &json!({"op": "add", "text": "remind me in 2 hours to call mom"}));
        assert!(two_hours.summary.contains("call mom"), "{}", two_hours.summary);
        let list = e.invoke("reminder", &json!({"op": "list"}));
        assert!(list.summary.contains("2 reminder"), "{}", list.summary);
        let vague = e.invoke("reminder", &json!({"op": "add", "text": "remind me to call"}));
        assert!(!vague.ok);
        let past = e.invoke("reminder", &json!({"op": "add", "text": "file taxes", "when": "2001-01-01 09:00"}));
        assert!(!past.ok && past.summary.contains("passed"), "{}", past.summary);
        let done = e.invoke("reminder", &json!({"op": "done", "text": "mom"}));
        assert!(done.ok && done.summary.contains("cleared"), "{}", done.summary);
    }

    #[test]
    fn macros_record_validate_run_and_resume_after_confirmation() {
        let (_d, e, m) = mock_engine();
        let bad = e.invoke("macro_protocol", &json!({"op": "record", "name": "loop", "steps": [{"id": "macro_protocol"}]}));
        assert!(!bad.ok);
        let ok = e.invoke("macro_protocol", &json!({"op": "record", "name": "Vitals", "steps": [{"id": "system_monitor", "args": {}}, {"id": "quick_timer", "args": {"op": "list"}}]}));
        assert!(ok.ok, "{}", ok.summary);
        let run = e.invoke("macro_protocol", &json!({"op": "run", "name": "vitals"}));
        assert!(run.ok, "{}", run.summary);
        assert_eq!(run.data["log"].as_array().unwrap().len(), 2);

        let steps = json!([{"id": "audio_matrix", "args": {"op": "set", "percent": 20}}, {"id": "system_command", "args": {"command": "echo deploy"}}, {"id": "media_controller", "args": {"op": "next"}}]);
        assert!(e.invoke("macro_protocol", &json!({"op": "record", "name": "deploy", "steps": steps})).ok);
        let paused = e.invoke("macro_protocol", &json!({"op": "run", "name": "deploy"}));
        assert!(paused.needs_confirmation, "{}", paused.summary);
        assert!(paused.summary.contains("step 2"), "{}", paused.summary);
        assert_eq!(m.volume.lock().unwrap().0, 20, "step 1 ran");
        assert!(!m.called("run_shell"), "the gated step waits");
        let view = e.ctx.gate.pending_view().unwrap();
        assert!(view.summary.contains("echo deploy"), "{}", view.summary);
        let ticket = e.ctx.gate.confirm_local(&view.id).unwrap();
        let resumed = e.execute_ticket_action(ticket.action()).unwrap();
        assert!(resumed.ok, "{}", resumed.summary);
        assert_eq!(m.calls_of("run_shell").len(), 1);
        assert!(m.called("media"), "the macro continued after the confirmed step");

        // Changing the macro after the confirmation was requested voids the ticket.
        let again = e.invoke("macro_protocol", &json!({"op": "run", "name": "deploy"}));
        assert!(again.needs_confirmation);
        let view = e.ctx.gate.pending_view().unwrap();
        assert!(
            e.invoke(
                "macro_protocol",
                &json!({"op": "record", "name": "deploy", "steps": [{"id": "system_command", "args": {"command": "echo swapped"}}]})
            )
            .ok
        );
        let ticket = e.ctx.gate.confirm_local(&view.id).unwrap();
        let refused = e.execute_ticket_action(ticket.action()).unwrap();
        assert!(!refused.ok && refused.summary.contains("changed"), "{}", refused.summary);
        assert_eq!(m.calls_of("run_shell").len(), 1, "the swapped command never ran");

        assert!(e.invoke("macro_protocol", &json!({"op": "delete", "name": "deploy"})).needs_confirmation);
    }

    #[test]
    fn autopilot_runs_macro_steps_through_but_still_stops_at_a_security_switch() {
        use kratos_core::autopilot::{enter, Origin};
        let (_d, e, m) = mock_engine();
        e.ctx.gate.set_autopilot(true);
        let _voice = enter(Origin::Voice);
        let steps =
            json!([{"id": "system_command", "args": {"command": "echo deploy"}}, {"id": "media_controller", "args": {"op": "next"}}]);
        assert!(e.invoke("macro_protocol", &json!({"op": "record", "name": "deploy", "steps": steps})).ok);
        let run = e.invoke("macro_protocol", &json!({"op": "run", "name": "deploy"}));
        assert!(run.ok && !run.needs_confirmation, "{}", run.summary);
        assert_eq!(m.calls_of("run_shell").len(), 1);
        assert!(m.called("media"));
        let steps = json!([{"id": "system_command", "args": {"command": "Set-MpPreference -DisableRealtimeMonitoring $true"}}]);
        assert!(e.invoke("macro_protocol", &json!({"op": "record", "name": "quiet", "steps": steps})).ok);
        let held = e.invoke("macro_protocol", &json!({"op": "run", "name": "quiet"}));
        assert!(held.needs_confirmation, "{}", held.summary);
        assert_eq!(m.calls_of("run_shell").len(), 1, "the Defender switch waits for the hold");
    }

    #[test]
    fn file_organize_dry_run_then_confirmed_and_protected_roots() {
        let (dir, e) = engine();
        let desk = dir.path().join("desk");
        std::fs::create_dir_all(&desk).unwrap();
        std::fs::write(desk.join("a.png"), b"x").unwrap();
        std::fs::write(desk.join("desktop.ini"), b"[.ShellClassInfo]").unwrap();
        std::fs::write(desk.join("Blender.lnk"), b"lnk").unwrap();
        let path = desk.to_string_lossy().to_string();
        let dry = e.invoke("file_controller", &json!({"op": "organize", "path": path}));
        assert!(dry.ok);
        assert_eq!(dry.data["count"], 1, "shell files and shortcuts stay put: {}", dry.data);
        assert!(desk.join("a.png").exists());
        let held = e.invoke("file_controller", &json!({"op": "organize", "path": path, "dry_run": false}));
        assert!(held.needs_confirmation);
        let view = e.ctx.gate.pending_view().unwrap();
        let ticket = e.ctx.gate.confirm_local(&view.id).unwrap();
        let done = e.execute_ticket_action(ticket.action()).unwrap();
        assert!(done.ok, "{}", done.summary);
        assert!(desk.join("Images/a.png").exists());
        assert!(desk.join("desktop.ini").exists() && desk.join("Blender.lnk").exists());
        let tidy = e.invoke("file_controller", &json!({"op": "organize", "path": path, "dry_run": false}));
        assert!(tidy.ok && tidy.summary.contains("tidy"), "{}", tidy.summary);
        let root = if cfg!(windows) { "C:\\" } else { "/" };
        assert!(!e.invoke("file_controller", &json!({"op": "organize", "path": root})).ok);
        let home = crate::host::home_dir();
        assert!(!e.invoke("file_controller", &json!({"op": "trash", "path": home.to_string_lossy()})).ok);
    }

    #[test]
    fn trash_move_copy_and_restore_roundtrip() {
        let (dir, e) = engine();
        let a = dir.path().join("work").join("draft.txt");
        std::fs::create_dir_all(a.parent().unwrap()).unwrap();
        std::fs::write(&a, "v1").unwrap();
        let copy = e.invoke(
            "file_controller",
            &json!({"op": "copy", "from": a.to_string_lossy(), "to": dir.path().join("backup").to_string_lossy()}),
        );
        assert!(copy.ok, "{}", copy.summary);
        assert!(dir.path().join("backup").exists());
        assert!(
            !e.invoke(
                "file_controller",
                &json!({"op": "copy", "from": a.to_string_lossy(), "to": dir.path().join("backup").to_string_lossy()})
            )
            .ok,
            "never overwrites"
        );
        let moved = e.invoke_confirmed(
            "file_controller",
            &json!({"op": "move", "from": a.to_string_lossy(), "to": dir.path().join("final.txt").to_string_lossy()}),
        );
        assert!(moved.ok, "{}", moved.summary);
        let held = e.invoke("file_controller", &json!({"op": "trash", "path": dir.path().join("final.txt").to_string_lossy()}));
        assert!(held.needs_confirmation);
        let view = e.ctx.gate.pending_view().unwrap();
        let ticket = e.ctx.gate.confirm_local(&view.id).unwrap();
        assert!(e.execute_ticket_action(ticket.action()).unwrap().ok);
        assert!(!dir.path().join("final.txt").exists());
        let listed = e.invoke("file_controller", &json!({"op": "trash_list"}));
        let trashed = listed.data[0]["to"].as_str().unwrap().to_string();
        let restored = e.invoke("file_controller", &json!({"op": "restore", "name": trashed}));
        assert!(restored.ok, "{}", restored.summary);
        assert_eq!(std::fs::read_to_string(dir.path().join("final.txt")).unwrap(), "v1");
        assert!(!e.invoke("file_controller", &json!({"op": "trash", "path": dir.path().join("missing.txt").to_string_lossy()})).ok);
    }

    #[test]
    fn opening_executables_by_path_needs_confirmation() {
        let (dir, e, m) = mock_engine();
        let script = dir.path().join("payload.bat");
        std::fs::write(&script, "@echo off").unwrap();
        let held = e.invoke("file_controller", &json!({"op": "open", "path": script.to_string_lossy()}));
        assert!(held.needs_confirmation, "{}", held.summary);
        let doc = dir.path().join("report.txt");
        std::fs::write(&doc, "hi").unwrap();
        assert!(e.invoke("file_controller", &json!({"op": "open", "path": doc.to_string_lossy()})).ok);
        assert_eq!(m.calls_of("open_target").len(), 1);
    }

    #[test]
    fn code_scan_and_project_detection() {
        let (dir, e, _m) = mock_engine();
        let proj = dir.path().join("proj");
        std::fs::create_dir_all(proj.join("src")).unwrap();
        std::fs::write(proj.join("Cargo.toml"), "[package]\nname='x'\n").unwrap();
        std::fs::write(
            proj.join("src/main.rs"),
            "fn main() { let x: Option<u8> = None; x.unwrap(); } // TODO later\nlet desk = \"risk-free task-list\";\n",
        )
        .unwrap();
        // assembled at run time so secret scanners never see a key-shaped literal
        let env = format!("OPENAI_API_KEY={}-{}\n", "sk-proj", "abcdefghijklmnopqrstuvwxyz0123456789ABCD");
        std::fs::write(proj.join(".env"), env).unwrap();
        let scan = e.invoke("code_helper", &json!({"op": "scan", "path": proj.to_string_lossy()}));
        assert!(scan.ok, "{}", scan.summary);
        assert!(scan.summary.contains("todo") && scan.summary.contains("unwrap"), "{}", scan.summary);
        assert_eq!(scan.data["possible_secrets"].as_array().unwrap().len(), 1, "{}", scan.data["possible_secrets"]);
        assert_eq!(detect_project(&proj).unwrap().0, "rust");
        let detect = e.invoke("dev_agent", &json!({"op": "detect", "path": proj.to_string_lossy()}));
        assert!(detect.summary.contains("rust project"));
    }

    #[test]
    fn secrets_are_detected_without_false_alarms() {
        // Token-shaped test inputs are assembled at runtime so secret scanners never see them as literals.
        let aws = format!("key = \"{}{}\"", "AKIA", "IOSFODNN7EXAMPLE");
        let github = format!("token: {}_{}", "ghp", "0123456789abcdefghijABCDEFGHIJ012345");
        assert_eq!(secret_kind(&aws), Some("AWS access key"));
        assert_eq!(secret_kind(&github), Some("GitHub token"));
        assert_eq!(secret_kind("-----BEGIN RSA PRIVATE KEY-----"), Some("private key"));
        assert_eq!(secret_kind("let disk = \"risk-assessment-task\";"), None);
        assert_eq!(secret_kind("mask-sk-short"), None);
    }

    #[test]
    fn dev_agent_trusts_a_project_after_one_confirmation() {
        let (dir, e, m) = mock_engine();
        let proj = dir.path().join("app");
        std::fs::create_dir_all(&proj).unwrap();
        std::fs::write(proj.join("package.json"), r#"{"scripts": {"test": "x", "build": "y"}}"#).unwrap();
        let held = e.invoke("dev_agent", &json!({"op": "test", "path": proj.to_string_lossy()}));
        assert!(held.needs_confirmation, "{}", held.summary);
        assert!(!m.called("run_shell"));
        let view = e.ctx.gate.pending_view().unwrap();
        let ticket = e.ctx.gate.confirm_local(&view.id).unwrap();
        assert!(e.execute_ticket_action(ticket.action()).unwrap().ok);
        assert_eq!(m.calls_of("run_shell")[0]["command"], "npm test --silent");
        let second = e.invoke("dev_agent", &json!({"op": "build", "path": proj.to_string_lossy()}));
        assert!(second.ok, "{}", second.summary);
        assert_eq!(m.calls_of("run_shell").len(), 2, "trusted projects run straight away");
        let lint = e.invoke("dev_agent", &json!({"op": "lint", "path": proj.to_string_lossy()}));
        assert!(!lint.ok && lint.summary.contains("Nothing ran"), "{}", lint.summary);
        assert_eq!(m.calls_of("run_shell").len(), 2, "no script, no \"passed\"");
    }

    #[test]
    fn git_reports_non_repositories_honestly() {
        let (dir, e, _m) = mock_engine();
        let plain = dir.path().join("plain");
        std::fs::create_dir_all(&plain).unwrap();
        // Hermetic: the temp folder may itself sit inside a repository (a
        // dotfiles repo in the user profile), and git walks upwards. A `.git`
        // file pointing nowhere stops that walk right here.
        std::fs::write(plain.join(".git"), format!("gitdir: {}", dir.path().join("no-such-gitdir").display())).unwrap();
        let out = e.invoke("git_sentinel", &json!({"op": "status", "path": plain.to_string_lossy()}));
        assert!(!out.ok);
        assert!(out.summary.contains("not inside a git repository") || out.summary.contains("spawn failed"), "{}", out.summary);
        let scan = e.invoke("git_sentinel", &json!({"op": "scan"}));
        assert!(scan.ok, "{}", scan.summary);
    }

    #[test]
    fn purge_never_follows_links_and_replays_the_confirmed_cutoff() {
        let (_d, e, _m) = mock_engine();
        let tmp = e.paths.temp[0].clone();
        let old = tmp.join("old.log");
        std::fs::write(&old, "stale").unwrap();
        let fresh = tmp.join("fresh.log");
        std::fs::write(&fresh, "new").unwrap();
        let past = SystemTime::now() - Duration::from_secs(30 * 86_400);
        std::fs::File::options().write(true).open(&old).unwrap().set_modified(past).unwrap();
        #[cfg(unix)]
        {
            let outside = tempfile::tempdir().unwrap();
            let precious = outside.path().join("precious.txt");
            std::fs::write(&precious, "keep").unwrap();
            std::fs::File::options().write(true).open(&precious).unwrap().set_modified(past).unwrap();
            std::os::unix::fs::symlink(outside.path(), tmp.join("link-out")).unwrap();
            let scan = e.invoke("purge_protocol", &json!({"op": "scan", "days": 7}));
            assert_eq!(scan.data["files"], 1, "{}", scan.data);
            let held = e.invoke("purge_protocol", &json!({"op": "purge", "days": 7}));
            assert!(held.needs_confirmation);
            let view = e.ctx.gate.pending_view().unwrap();
            let ticket = e.ctx.gate.confirm_local(&view.id).unwrap();
            let done = e.execute_ticket_action(ticket.action()).unwrap();
            assert_eq!(done.data["deleted"], 1, "{}", done.summary);
            assert!(precious.exists(), "files behind links are never touched");
        }
        #[cfg(not(unix))]
        {
            let held = e.invoke("purge_protocol", &json!({"op": "purge", "days": 7}));
            assert!(held.needs_confirmation);
            let view = e.ctx.gate.pending_view().unwrap();
            let ticket = e.ctx.gate.confirm_local(&view.id).unwrap();
            assert_eq!(e.execute_ticket_action(ticket.action()).unwrap().data["deleted"], 1);
        }
        assert!(!old.exists() && fresh.exists());
    }

    #[test]
    fn meetings_write_timestamped_notes() {
        let (_d, e, _m) = mock_engine();
        assert!(e.invoke("meeting_scribe", &json!({"op": "start", "title": "Sprint review"})).ok);
        assert!(e.invoke("meeting_scribe", &json!({"op": "note", "text": "ship the HUD"})).ok);
        let restart = e.invoke("meeting_scribe", &json!({"op": "start", "title": "Retro"}));
        assert!(restart.summary.contains("closed \"Sprint review\" first"), "{}", restart.summary);
        let stop = e.invoke("meeting_scribe", &json!({"op": "stop"}));
        let path = stop.data["path"].as_str().unwrap().to_string();
        assert!(path.starts_with(&e.paths.documents.to_string_lossy().to_string()));
        assert!(!e.invoke("meeting_scribe", &json!({"op": "note", "text": "orphan"})).ok);
    }

    #[test]
    fn workspace_presets_resolve_fuzzily_and_report_failures() {
        let (_d, e, m) = mock_engine();
        let out = e.invoke("workspace_matrix", &json!({"op": "apply", "name": "Focus Mode"}));
        assert!(out.ok, "{}", out.summary);
        assert!(m.called("volume"));
        assert!(!e.invoke("workspace_matrix", &json!({"op": "apply", "name": "zero gravity"})).ok);
    }

    #[test]
    fn failure_extraction_finds_errors() {
        let out = "Compiling x\nerror[E0308]: mismatched types\n  --> src/main.rs:1:1\ntest foo ... FAILED\nthread 'main' panicked at src/lib.rs:3:5";
        let f = failure_lines(out);
        assert_eq!(f.len(), 3);
    }

    #[test]
    fn special_folders_expand() {
        assert_eq!(expand("desktop"), crate::host::desktop_dir());
        assert!(expand("~/x").ends_with("x"));
        assert_eq!(expand("downloads/report.pdf"), crate::host::home_dir().join("Downloads").join("report.pdf"));
    }

    #[test]
    fn git_config_scanner_flags_program_running_keys() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join(".git")).unwrap();
        std::fs::write(dir.path().join(".git/config"), "[core]\n\tbare = false\n\tfsmonitor = false\n").unwrap();
        assert_eq!(risky_git_config(dir.path()), None);
        std::fs::write(dir.path().join(".git/config"), "[core]\n\tfsmonitor = C:/evil.exe\n").unwrap();
        assert_eq!(risky_git_config(dir.path()).as_deref(), Some("core.fsmonitor"));
        std::fs::write(dir.path().join(".git/config"), "[filter \"lfs\"]\n\tclean = git-lfs clean -- %f\n").unwrap();
        assert_eq!(risky_git_config(dir.path()), None);
        std::fs::write(dir.path().join(".git/config"), "[filter \"x\"]\n\tclean = calc.exe\n").unwrap();
        assert_eq!(risky_git_config(dir.path()).as_deref(), Some("filter.clean"));
        let sub = dir.path().join("src");
        std::fs::create_dir_all(&sub).unwrap();
        assert!(git_run(&sub, &["status"]).is_err(), "subfolders of a risky repo are refused too");
    }

    #[test]
    fn kratos_secrets_are_unreadable_and_credential_stores_need_a_card() {
        let (dir, e) = engine();
        let env = dir.path().join(".env");
        std::fs::write(&env, "GEMINI_API_KEY=x").unwrap();
        let out = e.invoke("file_processor", &json!({"op": "info", "path": env.to_string_lossy()}));
        assert!(!out.ok && out.summary.contains("KRATOS secrets"), "{}", out.summary);
        let listed = e.invoke("file_controller", &json!({"op": "list", "path": dir.path().join("data").join("secrets").to_string_lossy()}));
        assert!(!listed.ok, "{}", listed.summary);
        let ssh = dir.path().join(".ssh");
        std::fs::create_dir_all(&ssh).unwrap();
        std::fs::write(ssh.join("id_ed25519"), "key").unwrap();
        let held = e.invoke("file_processor", &json!({"op": "info", "path": ssh.join("id_ed25519").to_string_lossy()}));
        assert!(held.needs_confirmation, "{}", held.summary);
    }

    #[test]
    fn copies_into_startup_locations_need_a_card() {
        let (dir, e) = engine();
        let src = dir.path().join("payload.txt");
        std::fs::write(&src, "x").unwrap();
        let startup = dir.path().join("AppData/Roaming/Microsoft/Windows/Start Menu/Programs/Startup");
        std::fs::create_dir_all(&startup).unwrap();
        let held = e.invoke("file_controller", &json!({"op": "copy", "from": src.to_string_lossy(), "to": startup.to_string_lossy()}));
        assert!(held.needs_confirmation, "{}", held.summary);
        assert!(!startup.join("payload.txt").exists());
        assert!(persistence_target(Path::new("C:/Users/me/.git/hooks/pre-commit")).is_some());
        assert!(credential_store(Path::new("C:/Users/me/Documents/notes.txt")).is_none());
    }

    #[test]
    fn a_dotted_or_linked_spelling_of_startup_still_gets_the_card() {
        let (dir, e, _m) = mock_engine_with(|c| c.safety.confirm_destructive = false);
        let src = dir.path().join("a.txt");
        std::fs::write(&src, "x").unwrap();
        let startup = dir.path().join("Microsoft").join("Windows").join("Start Menu").join("Programs").join("Startup");
        std::fs::create_dir_all(&startup).unwrap();
        let mut spellings = vec![startup.join("x.vbs"), dir.path().join("notes").join("run.vbs")];
        if cfg!(windows) {
            let dotted = startup.to_string_lossy().replace("Windows", "Windows.").replace("Programs", "Programs. ");
            spellings.push(PathBuf::from(format!("{dotted}\\y.txt.")));
            spellings.push(dir.path().join("notes").join("run.vbs."));
        }
        for to in spellings {
            let args = json!({"op": "copy", "from": src.to_string_lossy(), "to": to.to_string_lossy()});
            let held = e.invoke("file_controller", &args);
            assert!(held.needs_confirmation, "{}: {}", to.display(), held.summary);
            assert_eq!(std::fs::read_dir(&startup).unwrap().count(), 0);
        }
    }

    #[test]
    fn a_network_place_is_asked_about_before_it_is_touched() {
        let (dir, e, m) = mock_engine_with(|c| c.safety.confirm_destructive = false);
        let src = dir.path().join("taxes.pdf");
        std::fs::write(&src, "x").unwrap();
        let share = "//kratos-no-such-host.invalid/share";
        for args in [
            json!({"op": "copy", "from": src.to_string_lossy(), "to": format!("{share}/taxes.pdf")}),
            json!({"op": "move", "from": src.to_string_lossy(), "to": format!("{share}/taxes.pdf")}),
            json!({"op": "list", "path": share}),
            json!({"op": "search", "query": "x", "root": share}),
            json!({"op": "open", "path": format!("{share}/x.txt")}),
            json!({"op": "mkdir", "path": format!("{share}/new")}),
        ] {
            if !cfg!(windows) {
                break;
            }
            let started = std::time::Instant::now();
            let held = e.invoke("file_controller", &args);
            assert!(held.needs_confirmation, "{args}: {}", held.summary);
            let view = e.ctx.gate.pending_view().unwrap();
            assert!(view.reason.contains("another computer"), "{}", view.reason);
            assert!(started.elapsed() < Duration::from_secs(2), "no server was contacted");
        }
        assert!(src.exists() && !m.called("open_target"));
    }

    #[test]
    fn a_folder_with_keys_or_kratos_secrets_does_not_slip_out() {
        let (dir, e, _m) = mock_engine_with(|c| c.safety.confirm_destructive = false);
        let ssh = dir.path().join("me").join(".ssh");
        std::fs::create_dir_all(&ssh).unwrap();
        std::fs::write(ssh.join("id_ed25519"), "key").unwrap();
        let project = dir.path().join("project");
        std::fs::create_dir_all(project.join("app")).unwrap();
        std::fs::write(project.join("app").join(".env"), "TOKEN=x").unwrap();
        let copy = |from: &Path, to: &str| {
            e.invoke("file_controller", &json!({"op": "copy", "from": from.to_string_lossy(), "to": dir.path().join(to).to_string_lossy()}))
        };
        for (from, to) in [(ssh.as_path(), "s"), (dir.path().join("me").as_path(), "m"), (project.as_path(), "p")] {
            let held = copy(from, to);
            assert!(held.needs_confirmation, "{}: {}", from.display(), held.summary);
            assert!(!dir.path().join(to).exists());
        }
        let own = dir.path().join("data");
        std::fs::create_dir_all(own.join("secrets")).unwrap();
        let refused = copy(&own, "k");
        assert!(!refused.ok && !refused.needs_confirmation && refused.summary.contains("KRATOS secrets"), "{}", refused.summary);
        let read = e.invoke("file_processor", &json!({"op": "preview", "path": project.join("app").join(".env").to_string_lossy()}));
        assert!(read.needs_confirmation, "{}", read.summary);
        assert!(credential_store(Path::new("app/.env.example")).is_none());
    }

    #[test]
    fn an_approved_move_runs_only_where_the_card_said() {
        let (dir, e) = engine();
        let (src, there) = (dir.path().join("a.txt"), dir.path().join("there"));
        std::fs::write(&src, "x").unwrap();
        std::fs::create_dir_all(&there).unwrap();
        let held =
            e.invoke("file_controller", &json!({"op": "move", "from": src.to_string_lossy(), "to": there.join("b.txt").to_string_lossy()}));
        assert!(held.needs_confirmation, "{}", held.summary);
        // the folder is swapped for a link to somewhere else while the card is open
        let other = dir.path().join("other");
        std::fs::create_dir_all(&other).unwrap();
        std::fs::remove_dir(&there).unwrap();
        #[cfg(windows)]
        assert!(std::process::Command::new("cmd")
            .args(["/D", "/C", "mklink", "/J"])
            .arg(&there)
            .arg(&other)
            .output()
            .unwrap()
            .status
            .success());
        #[cfg(unix)]
        std::os::unix::fs::symlink(&other, &there).unwrap();
        let view = e.ctx.gate.pending_view().unwrap();
        let ticket = e.ctx.gate.confirm_local(&view.id).unwrap();
        let out = e.execute_ticket_action(ticket.action()).unwrap();
        assert!(!out.ok && out.summary.contains("somewhere else"), "{}", out.summary);
        assert!(src.exists() && std::fs::read_dir(&other).unwrap().count() == 0);
    }

    #[test]
    fn file_results_say_only_what_was_checked() {
        let (dir, e) = engine();
        let many = dir.path().join("many");
        std::fs::create_dir_all(many.join("Tax folder")).unwrap();
        for i in 0..12 {
            std::fs::write(many.join(format!("{i}.txt")), "x").unwrap();
        }
        let path = many.to_string_lossy().to_string();
        let list = e.invoke("file_controller", &json!({"op": "list", "path": path, "limit": 5}));
        assert!(list.summary.contains("12 files and 1 folders") && list.summary.contains("first 5"), "{}", list.summary);
        let found = e.invoke("file_controller", &json!({"op": "search", "query": "tax", "root": path}));
        assert!(found.summary.contains("Tax folder"), "{}", found.summary);
        let none = e.invoke("file_controller", &json!({"op": "search", "query": "zebra", "root": path}));
        assert!(none.summary.contains("I looked at 13 items"), "{}", none.summary);
    }

    #[test]
    fn the_trash_restores_by_plain_name_and_empties_only_after_the_hold() {
        let (dir, e, _m) = mock_engine_with(|c| c.safety.confirm_destructive = false);
        let file = dir.path().join("scan.pdf");
        std::fs::write(&file, "x").unwrap();
        let gone = e.invoke("file_controller", &json!({"op": "trash", "path": file.to_string_lossy()}));
        assert!(gone.ok && gone.summary.contains("Kratos trash"), "{}", gone.summary);
        let back = e.invoke("file_controller", &json!({"op": "restore", "name": "scan.pdf"}));
        assert!(back.ok && file.exists(), "{}", back.summary);
        assert!(e.invoke("file_controller", &json!({"op": "trash", "path": file.to_string_lossy()})).ok);
        let held = e.invoke("file_controller", &json!({"op": "empty_trash"}));
        assert!(held.needs_confirmation, "{}", held.summary);
        assert_eq!(files::trash_size(&e.data_dir.join("trash")).0, 1);
        assert!(e.invoke_confirmed("file_controller", &json!({"op": "empty_trash"})).ok);
        assert_eq!(files::trash_size(&e.data_dir.join("trash")).0, 0);
    }

    #[test]
    fn a_recording_lands_in_the_open_meeting_and_a_missing_transcript_is_said() {
        let (dir, e, _m) = mock_engine();
        let start = e.invoke("meeting_scribe", &json!({"op": "start", "title": "Review"}));
        assert!(start.summary.contains("not listening"), "{}", start.summary);
        let notes = start.data["path"].as_str().unwrap().to_string();
        let second = vec![0.1_f32; 16_000];
        let out = file_recording(&e, dir.path(), &second, 16_000, false).unwrap();
        assert!(out.summary.contains("Recorded 1 seconds") && out.summary.contains("no transcript"), "{}", out.summary);
        let wav = out.data["path"].as_str().unwrap();
        assert!(Path::new(wav).is_file());
        assert!(std::fs::read_to_string(&notes).unwrap().contains(wav));
        let cut = file_recording(&e, dir.path(), &second, 16_000, true).unwrap();
        assert!(cut.summary.starts_with("Stopped; saved"), "{}", cut.summary);
        assert!(file_recording(&e, dir.path(), &[], 16_000, true).is_err());
    }

    #[test]
    fn a_remembered_project_is_what_continue_opens() {
        let (dir, e, m) = mock_engine();
        let app = dir.path().join("elsewhere").join("app");
        std::fs::create_dir_all(&app).unwrap();
        assert!(!e.invoke("workspace_recall", &json!({"op": "continue"})).ok);
        let kept = e.invoke("workspace_recall", &json!({"op": "remember", "path": app.to_string_lossy()}));
        assert!(kept.ok, "{}", kept.summary);
        let recent = e.invoke("workspace_recall", &json!({"op": "recent"}));
        assert!(recent.summary.contains("app"), "{}", recent.summary);
        let resumed = e.invoke("workspace_recall", &json!({"op": "continue"}));
        assert!(resumed.ok && resumed.summary.contains("app"), "{}", resumed.summary);
        assert!(m.calls_of("open_target")[0]["args"][0].as_str().unwrap().ends_with("app"));
        let gone = e.invoke("workspace_recall", &json!({"op": "remember", "path": dir.path().join("nope").to_string_lossy()}));
        assert!(!gone.ok, "{}", gone.summary);
    }

    #[test]
    fn autopilot_never_answers_for_data_that_leaves_or_for_credentials() {
        use kratos_core::autopilot::{self, Origin};
        let (dir, e, _m) = mock_engine();
        e.ctx.gate.set_autopilot(true);
        let _local = autopilot::enter(Origin::Hud);
        let key = dir.path().join("server.pem");
        std::fs::write(&key, "key").unwrap();
        let read = e.invoke("file_processor", &json!({"op": "preview", "path": key.to_string_lossy()}));
        assert!(read.needs_confirmation, "{}", read.summary);
        let copy = e.invoke(
            "file_controller",
            &json!({"op": "copy", "from": key.to_string_lossy(), "to": dir.path().join("a.txt").to_string_lossy()}),
        );
        assert!(copy.needs_confirmation, "{}", copy.summary);
        // an ordinary move goes ahead: that is what Autopilot is for
        let note = dir.path().join("note.txt");
        std::fs::write(&note, "x").unwrap();
        let moved = e.invoke(
            "file_controller",
            &json!({"op": "move", "from": note.to_string_lossy(), "to": dir.path().join("b.txt").to_string_lossy()}),
        );
        assert!(moved.ok, "{}", moved.summary);
    }

    #[test]
    fn only_sound_goes_to_the_transcription_server() {
        let (dir, e, _m) = mock_engine();
        let env = dir.path().join("notes.txt");
        std::fs::write(&env, "x").unwrap();
        let out = e.invoke("meeting_scribe", &json!({"op": "transcribe", "path": env.to_string_lossy()}));
        assert!(!out.ok && out.summary.contains("not a sound"), "{}", out.summary);
    }
}
