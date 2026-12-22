//! `kratos gym`: small windows KRATOS owns, each with a scripted end state, to
//! measure what a model can really do with a desktop. The score is read from
//! the window, never from what the model says.
//!
//! The default model is scripted and costs nothing; a real provider runs only
//! with `--provider`, behind a call cap. It can touch the gym window alone.

pub mod retarget;
pub mod run;
#[cfg(target_os = "windows")]
pub mod see_to_click;
pub mod sim;
#[cfg(target_os = "windows")]
pub mod window;

use crate::cli::GymArgs;
use anyhow::{bail, Result};
use run::{Metered, Outcome, ScriptedModel, Stage, VirtualDesktop};
use sim::{Sim, TaskId};
use std::process::ExitCode;
use std::sync::{Arc, Mutex};

fn chosen(names: &[String]) -> Result<Vec<TaskId>> {
    if names.is_empty() {
        return Ok(TaskId::ALL.to_vec());
    }
    names
        .iter()
        .map(|n| {
            TaskId::ALL
                .into_iter()
                .find(|t| t.name().eq_ignore_ascii_case(n))
                .ok_or_else(|| anyhow::anyhow!("no gym task `{n}`; tasks: {}", TaskId::ALL.map(TaskId::name).join(", ")))
        })
        .collect()
}

pub fn command(args: &GymArgs) -> Result<ExitCode> {
    let tasks = chosen(&args.task)?;
    let real = match &args.provider {
        Some(_) if args.simulate => bail!("--provider needs the real windows; drop --simulate"),
        Some(p) => Some(run::real_model(p, args.max_calls)?),
        None => None,
    };
    let mut outcomes: Vec<Outcome> = Vec::new();
    for task in tasks {
        let outcome = match &real {
            Some((brain, config, secrets)) => {
                if brain.exhausted() {
                    break;
                }
                on_window(task, |stage, hooks| run::run_task(stage, hooks, brain.clone(), config.clone(), secrets.clone()))?
            }
            None => {
                let scripted =
                    |stage: &Arc<Stage>| Metered::new(Arc::new(ScriptedModel::new(stage.clone(), run::script(task))), args.max_calls);
                if args.simulate || cfg!(not(target_os = "windows")) {
                    let stage = Arc::new(Stage::new(Arc::new(Mutex::new(Sim::new(task))), (100, 100)));
                    let hooks = Arc::new(VirtualDesktop::new(stage.clone()));
                    run::run_task(&stage, hooks, scripted(&stage), run::offline_config(), Default::default())
                } else {
                    on_window(task, |stage, hooks| run::run_task(stage, hooks, scripted(stage), run::offline_config(), Default::default()))?
                }
            }
        };
        outcomes.push(outcome);
    }
    // real window and real screen when the gym runs on them
    let on_screen = cfg!(target_os = "windows") && !args.simulate;
    let trials = if on_screen { screen_trials()? } else { retarget::simulated() };
    let where_tried = if on_screen { "on screen" } else { "simulated" };
    let passed = outcomes.iter().all(|o| o.success) && trials.passed();
    if args.json {
        let calls = real.as_ref().map_or(0, |r| r.0.calls());
        let report = serde_json::json!({ "tasks": outcomes, "moving_target": trials, "moving_target_ran": where_tried, "model_calls": calls, "passed": passed });
        crate::commands::emit(&serde_json::to_string_pretty(&report)?);
    } else {
        let mut text = run::table(&outcomes);
        text.push_str(&format!(
            "moving target ({where_tried}), {} trials at 180-720 ms: {} on target, {} missed, {} reacquired, {} left alone\n",
            trials.trials, trials.hits, trials.misses, trials.reacquired, trials.abstained
        ));
        crate::commands::emit(&text);
    }
    Ok(if passed { ExitCode::SUCCESS } else { ExitCode::from(1) })
}

#[cfg(target_os = "windows")]
fn on_window(task: TaskId, go: impl FnOnce(&Arc<Stage>, Arc<dyn kratos_actions::PlatformHooks>) -> Outcome) -> Result<Outcome> {
    let window = window::GymWindow::open(Sim::new(task))?;
    std::thread::sleep(std::time::Duration::from_millis(300));
    Ok(go(&window.stage, window.hooks()))
}

#[cfg(not(target_os = "windows"))]
fn on_window(_: TaskId, _: impl FnOnce(&Arc<Stage>, Arc<dyn kratos_actions::PlatformHooks>) -> Outcome) -> Result<Outcome> {
    bail!("the gym's native windows need Windows; use --simulate")
}

#[cfg(target_os = "windows")]
fn screen_trials() -> Result<retarget::Tally> {
    let mut world = window::ScreenWorld::open()?;
    retarget::run(&mut world).map_err(|e| anyhow::anyhow!("moving target trials: {e}"))
}

#[cfg(not(target_os = "windows"))]
fn screen_trials() -> Result<retarget::Tally> {
    Ok(retarget::simulated())
}
