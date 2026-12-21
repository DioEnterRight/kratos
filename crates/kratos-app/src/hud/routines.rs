//! Settings › ROUTINES & ALERTS (model): a Liquid Glass sheet over SETTINGS
//! with one switch per proactive alert type, the alerts master switch,
//! spoken alerts and KRATOS do-not-disturb, and the stored routines with
//! RUN, PAUSE / RESUME and DELETE (delete files the usual hold-to-confirm
//! card). Routines are created by voice or text ("every morning at 9 open
//! GitHub"); the sheet shows the example. The runtime owns the data and
//! answers every command with a fresh [`RoutinesView`]. Drawing:
//! `routines_view.rs`.

use super::settings::PanelAction;
use super::state::Spring;
use crate::link::HudCommand;
use kratos_core::proactive::{RoutinesCommand, RoutinesView};

/// Routines listed on the sheet (the rest are reachable by voice: "list my routines").
pub const MAX_ROWS: usize = 7;

/// Clickable parts of the sheet.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RoutinesHit {
    /// The SETTINGS button that opens the sheet.
    Open,
    /// The sheet itself (absorbs clicks).
    Sheet,
    Close,
    /// Alert switch (index into the view's alerts).
    Alert(u8),
    Enabled,
    Speak,
    Dnd,
    Run(u8),
    Pause(u8),
    Delete(u8),
}

pub struct RoutinesSheet {
    pub open: bool,
    pub appear: Spring,
    pub view: RoutinesView,
}

impl Default for RoutinesSheet {
    fn default() -> Self {
        Self { open: false, appear: Spring::new(0.0, 0.26, 0.84), view: RoutinesView { ok: true, ..RoutinesView::default() } }
    }
}

fn cmd(c: RoutinesCommand) -> Option<PanelAction> {
    Some(PanelAction::Command(HudCommand::Routines(c)))
}

impl RoutinesSheet {
    pub fn show(&mut self) {
        self.open = true;
        self.appear.set(1.0);
    }

    pub fn hide(&mut self) {
        self.open = false;
        self.appear.set(0.0);
    }

    /// A view from the runtime. Returns true when it asks to open the sheet.
    pub fn apply(&mut self, view: RoutinesView) -> bool {
        let open = view.open && !self.open;
        if view.open {
            self.show();
        }
        self.view = view;
        open
    }

    pub fn animating(&self) -> bool {
        !self.appear.settled()
    }

    fn routine_id(&self, row: u8) -> Option<i64> {
        self.view.routines.get(usize::from(row)).map(|r| r.id)
    }

    /// Turn a click into a command. Switches flip optimistically; the
    /// runtime's next view is the truth.
    pub fn click(&mut self, hit: RoutinesHit) -> Option<PanelAction> {
        match hit {
            RoutinesHit::Open => {
                self.show();
                cmd(RoutinesCommand::Refresh)
            }
            RoutinesHit::Sheet => None,
            RoutinesHit::Close => {
                self.hide();
                None
            }
            RoutinesHit::Alert(i) => {
                let toggle = self.view.alerts.get_mut(usize::from(i))?;
                toggle.on = !toggle.on;
                cmd(RoutinesCommand::Alert { kind: toggle.id.clone(), on: toggle.on })
            }
            RoutinesHit::Enabled => {
                self.view.enabled = !self.view.enabled;
                cmd(RoutinesCommand::Enabled(self.view.enabled))
            }
            RoutinesHit::Speak => {
                self.view.speak = !self.view.speak;
                cmd(RoutinesCommand::Speak(self.view.speak))
            }
            RoutinesHit::Dnd => {
                self.view.dnd = !self.view.dnd;
                cmd(RoutinesCommand::Dnd(self.view.dnd))
            }
            RoutinesHit::Run(row) => cmd(RoutinesCommand::Run(self.routine_id(row)?)),
            RoutinesHit::Pause(row) => {
                let r = self.view.routines.get_mut(usize::from(row))?;
                r.enabled = !r.enabled;
                cmd(RoutinesCommand::SetEnabled { id: r.id, on: r.enabled })
            }
            RoutinesHit::Delete(row) => cmd(RoutinesCommand::Delete(self.routine_id(row)?)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kratos_core::proactive::{AlertToggle, RoutineRowView};

    fn sheet() -> RoutinesSheet {
        let mut s = RoutinesSheet::default();
        s.apply(RoutinesView {
            alerts: vec![AlertToggle { id: "battery".into(), label: "Battery".into(), on: true }],
            enabled: true,
            routines: vec![RoutineRowView { id: 7, name: "Morning".into(), enabled: true, ..RoutineRowView::default() }],
            ok: true,
            ..RoutinesView::default()
        });
        s
    }

    fn command(a: Option<PanelAction>) -> RoutinesCommand {
        match a {
            Some(PanelAction::Command(HudCommand::Routines(c))) => c,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn clicks_become_runtime_commands() {
        let mut s = sheet();
        assert_eq!(command(s.click(RoutinesHit::Open)), RoutinesCommand::Refresh);
        assert!(s.open);
        assert_eq!(command(s.click(RoutinesHit::Alert(0))), RoutinesCommand::Alert { kind: "battery".into(), on: false });
        assert_eq!(command(s.click(RoutinesHit::Pause(0))), RoutinesCommand::SetEnabled { id: 7, on: false });
        assert_eq!(command(s.click(RoutinesHit::Run(0))), RoutinesCommand::Run(7));
        assert_eq!(command(s.click(RoutinesHit::Delete(0))), RoutinesCommand::Delete(7));
        assert_eq!(command(s.click(RoutinesHit::Dnd)), RoutinesCommand::Dnd(true));
        assert!(s.click(RoutinesHit::Run(5)).is_none(), "no such row");
        assert!(s.click(RoutinesHit::Close).is_none() && !s.open);
    }

    #[test]
    fn views_open_the_sheet_only_when_asked() {
        let mut s = RoutinesSheet::default();
        assert!(!s.apply(RoutinesView::default()));
        assert!(!s.open);
        assert!(s.apply(RoutinesView { open: true, ..RoutinesView::default() }));
        assert!(s.open);
    }
}
