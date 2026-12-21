//! The CONNECTORS sheet model: built-in connectors (Google, GitHub,
//! Spotify), configured MCP servers and the catalog, each with a status chip
//! and one action, plus credential fields (DPAPI vault) and "Add custom MCP
//! server". Opened from SETTINGS, by typing `connectors`, or by
//! [`HudCommand::OpenConnectors`]. Pure state (unit-tested); drawing lives in
//! `connectors_view.rs`, routing in `input.rs`.

use super::state::Spring;
use crate::link::HudCommand;
use kratos_core::connectors::{
    ConnState, ConnectorRequest, ConnectorStatus, ConnectorsSnapshot, GITHUB_TOKEN, GOOGLE_CLIENT_ID, GOOGLE_CLIENT_SECRET,
    SPOTIFY_CLIENT_ID,
};
use kratos_core::settings::mask;
use kratos_core::SecretValue;

/// `ConnectorStatus::kind` of connectors built from a website's API
/// (mirrors `kratos_connectors::hub::CUSTOM_KIND`).
pub const CUSTOM_API_KIND: &str = "custom-api";

/// Rows of the CUSTOM group (built from sites; `custom-*` kinds).
pub fn is_custom(item: &ConnectorStatus) -> bool {
    item.kind.starts_with("custom")
}

/// Longest text accepted in one field.
pub const FIELD_CAP: usize = 1024;

/// Editable fields, in Tab order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CField {
    GoogleId,
    GoogleSecret,
    GithubToken,
    SpotifyId,
    CustomName,
    CustomTarget,
}

impl CField {
    pub const ORDER: [CField; 6] =
        [CField::GoogleId, CField::GoogleSecret, CField::GithubToken, CField::SpotifyId, CField::CustomName, CField::CustomTarget];

    /// Credential fields are masked and go to the vault.
    pub fn secret(self) -> bool {
        matches!(self, CField::GoogleSecret | CField::GithubToken)
    }

    pub fn vault_name(self) -> Option<&'static str> {
        match self {
            CField::GoogleId => Some(GOOGLE_CLIENT_ID),
            CField::GoogleSecret => Some(GOOGLE_CLIENT_SECRET),
            CField::GithubToken => Some(GITHUB_TOKEN),
            CField::SpotifyId => Some(SPOTIFY_CLIENT_ID),
            CField::CustomName | CField::CustomTarget => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            CField::GoogleId => "GOOGLE CLIENT ID",
            CField::GoogleSecret => "GOOGLE CLIENT SECRET",
            CField::GithubToken => "GITHUB TOKEN",
            CField::SpotifyId => "SPOTIFY CLIENT ID",
            CField::CustomName => "NAME",
            CField::CustomTarget => "COMMAND OR https:// URL",
        }
    }

    fn index(self) -> usize {
        Self::ORDER.iter().position(|f| *f == self).unwrap_or(0)
    }

    fn next(self, back: bool) -> CField {
        let n = Self::ORDER.len();
        let i = self.index();
        Self::ORDER[if back { (i + n - 1) % n } else { (i + 1) % n }]
    }
}

/// Clickable parts of the sheet.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ConnectorsHit {
    Sheet,
    Close,
    Field(CField),
    /// Save the typed credentials to the vault.
    SaveKeys,
    /// Add the custom server.
    Add,
    /// The action button of row `i` (index into the snapshot items).
    Row(u8),
    /// Remove configured server `i`.
    Remove(u8),
}

/// What a row's button does now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RowAction {
    Connect,
    SignIn,
    Disconnect,
    Retry,
    /// Focus a credential field.
    Setup(CField),
    /// Turn a custom API connector on / off (off by default).
    TurnOn,
    TurnOff,
    /// Working: no action.
    Wait,
}

impl RowAction {
    pub fn label(self) -> &'static str {
        match self {
            RowAction::Connect => "CONNECT",
            RowAction::SignIn => "SIGN IN",
            RowAction::Disconnect => "DISCONNECT",
            RowAction::Retry => "RETRY",
            RowAction::Setup(_) => "SET UP",
            RowAction::TurnOn => "TURN ON",
            RowAction::TurnOff => "TURN OFF",
            RowAction::Wait => "…",
        }
    }
}

/// The action for a row.
pub fn row_action(item: &ConnectorStatus) -> RowAction {
    if item.kind == CUSTOM_API_KIND {
        return if item.state == ConnState::Connected { RowAction::TurnOff } else { RowAction::TurnOn };
    }
    match item.state {
        ConnState::Connected => RowAction::Disconnect,
        ConnState::Connecting => RowAction::Wait,
        ConnState::NeedsSignIn => RowAction::SignIn,
        ConnState::Error => RowAction::Retry,
        ConnState::Available | ConnState::Disabled => RowAction::Connect,
        ConnState::NeedsSetup => match item.id.as_str() {
            "google" => RowAction::Setup(CField::GoogleId),
            "github" => RowAction::Setup(CField::GithubToken),
            "spotify" => RowAction::Setup(CField::SpotifyId),
            _ => RowAction::Retry,
        },
    }
}

/// Configured MCP servers and custom API connectors have a remove (×) button.
pub fn removable(item: &ConnectorStatus) -> bool {
    matches!(item.kind.as_str(), "stdio" | "http" | "ui" | CUSTOM_API_KIND)
}

/// Panel state.
pub struct ConnectorsPanel {
    pub open: bool,
    pub appear: Spring,
    pub snapshot: ConnectorsSnapshot,
    fields: [String; 6],
    pub focus: Option<CField>,
    /// A request is in flight (cleared by the next snapshot).
    pub busy: bool,
    /// Local validation message (`text`, `ok`); the runtime's message wins once it arrives.
    pub status: Option<(String, bool)>,
}

impl Default for ConnectorsPanel {
    fn default() -> Self {
        Self {
            open: false,
            appear: Spring::new(0.0, 0.28, 0.86),
            snapshot: ConnectorsSnapshot::default(),
            fields: Default::default(),
            focus: None,
            busy: false,
            status: None,
        }
    }
}

impl ConnectorsPanel {
    pub fn show(&mut self) {
        if !self.open {
            self.open = true;
            self.status = None;
            self.focus = None;
        }
        self.appear.set(1.0);
    }

    pub fn hide(&mut self) {
        self.open = false;
        self.focus = None;
        self.wipe(true);
        self.appear.set(0.0);
    }

    fn wipe(&mut self, all: bool) {
        for f in CField::ORDER {
            if all || f.vault_name().is_some() {
                let s = &mut self.fields[f.index()];
                let len = s.len();
                s.clear();
                s.extend(std::iter::repeat_n('\0', len));
                s.clear();
            }
        }
    }

    pub fn apply_snapshot(&mut self, snapshot: ConnectorsSnapshot) {
        self.busy = false;
        if snapshot.message.is_some() {
            self.status = None;
        }
        self.snapshot = snapshot;
    }

    /// The line under the sheet: local validation first, then the runtime's message.
    pub fn message(&self) -> Option<(String, bool)> {
        if self.busy {
            return Some(("Working… (a sign-in finishes in your browser)".into(), true));
        }
        self.status.clone().or_else(|| self.snapshot.message.clone())
    }

    pub fn chars(&self, f: CField) -> usize {
        self.fields[f.index()].chars().count()
    }

    /// What a field shows: bullets for typed secrets, the text for plain
    /// fields, else the stored state for credentials (`Some(set)`).
    pub fn display(&self, f: CField) -> (String, Option<bool>) {
        let typed = self.chars(f);
        if typed > 0 {
            return if f.secret() { (mask(typed), None) } else { (self.fields[f.index()].clone(), None) };
        }
        match f {
            CField::GoogleId | CField::GoogleSecret => {
                let set = self.snapshot.google_client_set;
                (if set { "set ✓".into() } else { "not set".into() }, Some(set))
            }
            CField::GithubToken | CField::SpotifyId => {
                let id = if f == CField::GithubToken { "github" } else { "spotify" };
                let set = self.snapshot.items.iter().any(|i| i.id == id && i.state != ConnState::NeedsSetup);
                (if set { "set ✓".into() } else { "not set".into() }, Some(set))
            }
            _ => (String::new(), None),
        }
    }

    pub fn insert(&mut self, text: &str) {
        let Some(f) = self.focus else { return };
        let clean: String = if f.vault_name().is_some() {
            text.chars().filter(|c| !c.is_whitespace() && !c.is_control()).collect()
        } else {
            text.chars().filter(|c| !c.is_control()).collect()
        };
        let target = &mut self.fields[f.index()];
        let room = FIELD_CAP.saturating_sub(target.chars().count());
        target.extend(clean.chars().take(room));
        self.status = None;
    }

    pub fn backspace(&mut self, word: bool) {
        let Some(f) = self.focus else { return };
        let target = &mut self.fields[f.index()];
        if word {
            target.clear();
        } else {
            target.pop();
        }
    }

    pub fn tab(&mut self, back: bool) {
        self.focus = Some(self.focus.map(|f| f.next(back)).unwrap_or(CField::GoogleId));
    }

    /// Enter: save credentials when a credential field is focused, else add the server.
    pub fn enter(&mut self) -> Option<HudCommand> {
        match self.focus {
            Some(CField::CustomName | CField::CustomTarget) => self.add(),
            _ => self.save_keys(),
        }
    }

    pub fn save_keys(&mut self) -> Option<HudCommand> {
        let list: Vec<(String, SecretValue)> = CField::ORDER
            .iter()
            .filter_map(|f| {
                let v = self.fields[f.index()].trim();
                (!v.is_empty()).then(|| (f.vault_name().unwrap_or("").to_string(), SecretValue::new(v)))
            })
            .filter(|(name, _)| !name.is_empty())
            .collect();
        if list.is_empty() {
            self.status = Some(("Type or paste a credential first.".into(), false));
            return None;
        }
        self.wipe(false);
        self.busy = true;
        Some(HudCommand::Connector(ConnectorRequest::SaveCredentials(list)))
    }

    pub fn add(&mut self) -> Option<HudCommand> {
        let name = self.fields[CField::CustomName.index()].trim().to_ascii_lowercase();
        let target = self.fields[CField::CustomTarget.index()].trim().to_string();
        if let Err(e) = kratos_core::connectors::custom_from_input(&name, &target) {
            self.status = Some((e.to_string().trim_start_matches("configuration error: ").to_string(), false));
            return None;
        }
        self.fields[CField::CustomName.index()].clear();
        self.fields[CField::CustomTarget.index()].clear();
        self.busy = true;
        Some(HudCommand::Connector(ConnectorRequest::AddCustom { name, target }))
    }

    /// A click on part of the sheet; returns a command for the runtime.
    pub fn click(&mut self, hit: ConnectorsHit) -> Option<HudCommand> {
        match hit {
            ConnectorsHit::Sheet => {
                self.focus = None;
                None
            }
            ConnectorsHit::Close => {
                self.hide();
                None
            }
            ConnectorsHit::Field(f) => {
                self.focus = Some(f);
                None
            }
            ConnectorsHit::SaveKeys => self.save_keys(),
            ConnectorsHit::Add => self.add(),
            ConnectorsHit::Row(i) => {
                let item = self.snapshot.items.get(usize::from(i))?.clone();
                let request = match row_action(&item) {
                    RowAction::Connect | RowAction::Retry => ConnectorRequest::Connect(item.id),
                    RowAction::SignIn => ConnectorRequest::SignIn(item.id),
                    RowAction::Disconnect => ConnectorRequest::Disconnect(item.id),
                    RowAction::TurnOn => ConnectorRequest::SetCustomEnabled { name: item.id, enabled: true },
                    RowAction::TurnOff => ConnectorRequest::SetCustomEnabled { name: item.id, enabled: false },
                    RowAction::Setup(f) => {
                        self.focus = Some(f);
                        return None;
                    }
                    RowAction::Wait => return None,
                };
                if self.busy {
                    return None;
                }
                self.busy = true;
                Some(HudCommand::Connector(request))
            }
            ConnectorsHit::Remove(i) => {
                let item = self.snapshot.items.get(usize::from(i))?;
                if !removable(item) || self.busy {
                    return None;
                }
                self.busy = true;
                Some(HudCommand::Connector(ConnectorRequest::Remove(item.id.clone())))
            }
        }
    }

    /// Escape closes the sheet. Returns true when it closed.
    pub fn escape(&mut self) -> bool {
        self.hide();
        true
    }
}

/// Typed directives that open the sheet instead of going to the brain.
pub fn opens_connectors(directive: &str) -> bool {
    let d = directive.trim().trim_end_matches(['.', '!']).to_ascii_lowercase();
    matches!(d.as_str(), "connectors" | "connector" | "open connectors" | "show connectors" | "integrations" | "mcp" | "mcp servers")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snap() -> ConnectorsSnapshot {
        let row = |id: &str, kind: &str, state: ConnState| ConnectorStatus {
            id: id.into(),
            name: id.into(),
            kind: kind.into(),
            state,
            ..Default::default()
        };
        ConnectorsSnapshot {
            items: vec![
                row("google", "builtin", ConnState::NeedsSetup),
                row("github", "builtin", ConnState::Connected),
                row("notion", "http", ConnState::NeedsSignIn),
                row("fs", "stdio", ConnState::Error),
                row("linear", "catalog", ConnState::Available),
            ],
            google_client_set: false,
            message: None,
        }
    }

    #[test]
    fn rows_map_to_the_right_action() {
        let mut p = ConnectorsPanel::default();
        p.apply_snapshot(snap());
        p.show();
        assert_eq!(p.click(ConnectorsHit::Row(0)), None);
        assert_eq!(p.focus, Some(CField::GoogleId), "set up focuses the Google client field");
        assert_eq!(p.click(ConnectorsHit::Row(1)), Some(HudCommand::Connector(ConnectorRequest::Disconnect("github".into()))));
        assert!(p.busy);
        assert_eq!(p.click(ConnectorsHit::Row(2)), None, "one request at a time");
        p.apply_snapshot(snap());
        assert_eq!(p.click(ConnectorsHit::Row(2)), Some(HudCommand::Connector(ConnectorRequest::SignIn("notion".into()))));
        p.apply_snapshot(snap());
        assert_eq!(p.click(ConnectorsHit::Row(3)), Some(HudCommand::Connector(ConnectorRequest::Connect("fs".into()))));
        p.apply_snapshot(snap());
        assert_eq!(p.click(ConnectorsHit::Row(4)), Some(HudCommand::Connector(ConnectorRequest::Connect("linear".into()))));
        p.apply_snapshot(snap());
        assert_eq!(p.click(ConnectorsHit::Remove(4)), None, "catalog rows cannot be removed");
        assert_eq!(p.click(ConnectorsHit::Remove(3)), Some(HudCommand::Connector(ConnectorRequest::Remove("fs".into()))));
        assert_eq!(p.click(ConnectorsHit::Row(99)), None);
    }

    #[test]
    fn custom_api_rows_toggle_and_remove() {
        let mut s = snap();
        let custom = |id: &str, state: ConnState| ConnectorStatus {
            id: id.into(),
            name: id.into(),
            kind: CUSTOM_API_KIND.into(),
            state,
            ..Default::default()
        };
        s.items.push(custom("shop", ConnState::Disabled));
        s.items.push(custom("blog", ConnState::Connected));
        let mut p = ConnectorsPanel::default();
        p.apply_snapshot(s.clone());
        p.show();
        assert!(is_custom(&s.items[5]) && !is_custom(&s.items[0]));
        assert_eq!(row_action(&s.items[5]).label(), "TURN ON", "new connectors start off");
        assert_eq!(
            p.click(ConnectorsHit::Row(5)),
            Some(HudCommand::Connector(ConnectorRequest::SetCustomEnabled { name: "shop".into(), enabled: true }))
        );
        p.apply_snapshot(s.clone());
        assert_eq!(
            p.click(ConnectorsHit::Row(6)),
            Some(HudCommand::Connector(ConnectorRequest::SetCustomEnabled { name: "blog".into(), enabled: false }))
        );
        p.apply_snapshot(s);
        assert_eq!(p.click(ConnectorsHit::Remove(5)), Some(HudCommand::Connector(ConnectorRequest::Remove("shop".into()))));
    }

    #[test]
    fn learned_app_rows_toggle_and_remove_by_their_ui_id() {
        let mut p = ConnectorsPanel::default();
        let row = |id: &str, state: ConnState| ConnectorStatus {
            id: format!("ui:{id}"),
            name: id.into(),
            kind: "ui".into(),
            state,
            detail: "6 views · 14 actions".into(),
            ..Default::default()
        };
        p.apply_snapshot(ConnectorsSnapshot {
            items: vec![row("notes", ConnState::Connected), row("paint", ConnState::Disabled)],
            ..Default::default()
        });
        assert_eq!(
            p.click(ConnectorsHit::Row(0)),
            Some(HudCommand::Connector(ConnectorRequest::Disconnect("ui:notes".into()))),
            "on -> turn off"
        );
        p.apply_snapshot(ConnectorsSnapshot {
            items: vec![row("notes", ConnState::Connected), row("paint", ConnState::Disabled)],
            ..Default::default()
        });
        assert_eq!(
            p.click(ConnectorsHit::Row(1)),
            Some(HudCommand::Connector(ConnectorRequest::Connect("ui:paint".into()))),
            "off -> turn on"
        );
        p.apply_snapshot(ConnectorsSnapshot { items: vec![row("notes", ConnState::Connected)], ..Default::default() });
        assert_eq!(p.click(ConnectorsHit::Remove(0)), Some(HudCommand::Connector(ConnectorRequest::Remove("ui:notes".into()))));
    }

    #[test]
    fn credentials_are_masked_sent_once_and_wiped() {
        let mut p = ConnectorsPanel::default();
        p.apply_snapshot(snap());
        p.show();
        assert_eq!(p.display(CField::GoogleSecret), ("not set".into(), Some(false)));
        assert_eq!(p.display(CField::GithubToken), ("set ✓".into(), Some(true)));
        assert!(p.save_keys().is_none(), "nothing typed");
        p.click(ConnectorsHit::Field(CField::GoogleId));
        p.insert("1234-abc.apps.googleusercontent.com\n");
        p.tab(false);
        assert_eq!(p.focus, Some(CField::GoogleSecret));
        let secret = format!("GOCSPX-{}", "z".repeat(10));
        p.insert(&secret);
        assert_eq!(p.display(CField::GoogleSecret).0, mask(17));
        assert_eq!(p.display(CField::GoogleId).0, "1234-abc.apps.googleusercontent.com", "client IDs are not secret");
        let Some(HudCommand::Connector(ConnectorRequest::SaveCredentials(list))) = p.enter() else { panic!("no save") };
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].0, GOOGLE_CLIENT_ID);
        assert_eq!(list[1].1.expose(), secret);
        assert!(!format!("{list:?}").contains("GOCSPX"));
        assert_eq!(p.chars(CField::GoogleSecret), 0, "typed secrets are wiped after save");
    }

    #[test]
    fn custom_servers_validate_before_sending() {
        let mut p = ConnectorsPanel::default();
        p.show();
        p.focus = Some(CField::CustomName);
        p.insert("Bad Name");
        p.focus = Some(CField::CustomTarget);
        p.insert("npx -y server");
        assert!(p.enter().is_none());
        assert!(p.message().is_some_and(|(_, ok)| !ok));
        p.focus = Some(CField::CustomName);
        p.backspace(true);
        p.insert("myfs");
        p.focus = Some(CField::CustomTarget);
        assert_eq!(
            p.enter(),
            Some(HudCommand::Connector(ConnectorRequest::AddCustom { name: "myfs".into(), target: "npx -y server".into() }))
        );
        assert_eq!(p.chars(CField::CustomName), 0);
        assert!(p.message().is_some_and(|(m, _)| m.starts_with("Working")));
        assert!(opens_connectors("Connectors.") && opens_connectors("mcp servers") && !opens_connectors("open chrome"));
        p.tab(true);
        assert_eq!(p.focus, Some(CField::CustomName));
        assert!(p.escape() && !p.open);
    }
}
