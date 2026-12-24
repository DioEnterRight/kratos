//! Native GitHub connector over the REST API with a fine-grained personal
//! access token from the vault (`GITHUB_TOKEN`).

use crate::host::ConnectorHost;
use crate::hub::{Builtin, BuiltinTool, CallOutput};
use crate::safety::{clip, wrap_untrusted};
use crate::summary::count;
use crate::{CResult, ConnError};
use kratos_core::connectors::{ConnState, GITHUB_TOKEN};
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;

#[derive(Debug, Clone)]
pub struct GitHub {
    pub api: String,
}

impl Default for GitHub {
    fn default() -> Self {
        Self { api: "https://api.github.com".into() }
    }
}

/// `owner/repo` with GitHub's allowed characters only.
pub fn valid_repo(repo: &str) -> bool {
    let mut parts = repo.split('/');
    let (Some(o), Some(r), None) = (parts.next(), parts.next(), parts.next()) else { return false };
    let ok = |s: &str| {
        !s.is_empty()
            && s.len() <= 100
            && s.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
            && s != "."
            && s != ".."
    };
    ok(o) && ok(r)
}

#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    pub title: String,
    pub repo: String,
    pub number: u64,
    pub url: String,
    pub kind: String,
}

/// Issues / PRs from `/issues` or `/search/issues`.
pub fn parse_items(v: &Value) -> Vec<Item> {
    let list = v.get("items").and_then(Value::as_array).or_else(|| v.as_array());
    list.into_iter()
        .flatten()
        .map(|i| {
            let repo = i
                .pointer("/repository/full_name")
                .and_then(Value::as_str)
                .map(str::to_string)
                .or_else(|| i.get("repository_url").and_then(Value::as_str).map(|u| u.split("/repos/").nth(1).unwrap_or("").to_string()))
                .unwrap_or_default();
            Item {
                title: i.get("title").and_then(Value::as_str).unwrap_or("").into(),
                repo,
                number: i.get("number").and_then(Value::as_u64).unwrap_or(0),
                url: i.get("html_url").and_then(Value::as_str).unwrap_or("").into(),
                kind: if i.get("pull_request").is_some() { "PR".into() } else { "issue".into() },
            }
        })
        .collect()
}

/// `/notifications` → (repo, title, reason).
pub fn parse_notifications(v: &Value) -> Vec<(String, String, String)> {
    v.as_array()
        .into_iter()
        .flatten()
        .map(|n| {
            (
                n.pointer("/repository/full_name").and_then(Value::as_str).unwrap_or("").into(),
                n.pointer("/subject/title").and_then(Value::as_str).unwrap_or("").into(),
                n.get("reason").and_then(Value::as_str).unwrap_or("").into(),
            )
        })
        .collect()
}

pub fn items_summary(items: &[Item], what: (&str, &str)) -> String {
    if items.is_empty() {
        return format!("No open {}.", what.1);
    }
    let firsts: Vec<String> = items
        .iter()
        .take(3)
        .map(|i| format!("{} #{}: {}", i.repo.split('/').nth(1).unwrap_or(&i.repo), i.number, clip(&i.title, 50)))
        .collect();
    format!("{}. {}.", count(items.len(), &format!("open {}", what.0), &format!("open {}", what.1)), firsts.join("; "))
}

fn s(args: &Value, keys: &[&str]) -> Option<String> {
    keys.iter().find_map(|k| args.get(*k).and_then(Value::as_str).map(str::trim).filter(|v| !v.is_empty()).map(str::to_string))
}

impl GitHub {
    fn token(&self, host: &dyn ConnectorHost) -> CResult<String> {
        host.secret(GITHUB_TOKEN)
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty())
            .ok_or_else(|| ConnError::NotConfigured("store a fine-grained GitHub token as GITHUB_TOKEN in Settings › Connectors".into()))
    }

    fn req(
        &self,
        host: &dyn ConnectorHost,
        method: reqwest::Method,
        path: &str,
        query: &[(&str, String)],
        body: Option<&Value>,
    ) -> CResult<Value> {
        let write = method != reqwest::Method::GET;
        let http = crate::http_client(Duration::from_secs(20))?;
        let mut req = http
            .request(method, format!("{}{path}", self.api))
            .bearer_auth(self.token(host)?)
            .header("Accept", "application/vnd.github+json")
            .header("X-GitHub-Api-Version", "2022-11-28")
            .query(query);
        if let Some(b) = body {
            req = req.json(b);
        }
        if write {
            crate::cancel::begin_write()?;
        }
        let resp = req.send().map_err(|e| ConnError::Transport(format!("GitHub unreachable: {e}")))?;
        let status = resp.status().as_u16();
        let v: Value = resp.json().unwrap_or(Value::Null);
        let msg = v.get("message").and_then(Value::as_str).unwrap_or("request failed").to_string();
        match status {
            200..=299 => Ok(v),
            401 => Err(ConnError::Unauthorized { www_authenticate: Some(msg) }),
            403 | 404 => Err(ConnError::Denied(format!("GitHub: {msg} (check the token's repository access)"))),
            _ => Err(ConnError::Transport(format!("GitHub HTTP {status}: {}", clip(&msg, 160)))),
        }
    }
}

fn obj(props: Value, required: &[&str]) -> Value {
    json!({ "type": "object", "properties": props, "required": required })
}

impl Builtin for GitHub {
    fn id(&self) -> &'static str {
        "github"
    }

    fn tools(&self) -> Vec<BuiltinTool> {
        vec![
            BuiltinTool {
                name: "list_repos",
                description: "The user's GitHub repositories, most recently updated first.",
                schema: obj(json!({ "max": {"type": "integer"} }), &[]),
                write: false,
            },
            BuiltinTool {
                name: "list_issues",
                description: "Open issues: assigned to the user, or of one repository (`repo` = owner/name).",
                schema: obj(json!({ "repo": {"type": "string"} }), &[]),
                write: false,
            },
            BuiltinTool {
                name: "list_pull_requests",
                description: "Open pull requests involving the user (authored, assigned or review requested), optionally in one `repo`.",
                schema: obj(json!({ "repo": {"type": "string"} }), &[]),
                write: false,
            },
            BuiltinTool { name: "notifications", description: "Unread GitHub notifications.", schema: obj(json!({}), &[]), write: false },
            BuiltinTool {
                name: "create_issue",
                description: "Open a new issue in `repo` (owner/name). Needs the user's local confirmation.",
                schema: obj(
                    json!({ "repo": {"type": "string"}, "title": {"type": "string"}, "body": {"type": "string"} }),
                    &["repo", "title"],
                ),
                write: true,
            },
        ]
    }

    fn state(&self, host: &dyn ConnectorHost) -> (ConnState, String) {
        match self.token(host) {
            Ok(_) => (ConnState::Connected, "token in the vault".into()),
            Err(_) => (ConnState::NeedsSetup, "add GITHUB_TOKEN".into()),
        }
    }

    fn sign_in(&self, host: &Arc<dyn ConnectorHost>) -> CResult<String> {
        let me = self.req(host.as_ref(), reqwest::Method::GET, "/user", &[], None)?;
        Ok(format!("GitHub connected as {}.", me.get("login").and_then(Value::as_str).unwrap_or("you")))
    }

    fn sign_out(&self, host: &dyn ConnectorHost) -> CResult<()> {
        host.remove_secret(GITHUB_TOKEN)
    }

    fn call(&self, host: &Arc<dyn ConnectorHost>, tool: &str, args: &Value) -> CResult<CallOutput> {
        let host = host.as_ref();
        let repo = s(args, &["repo", "repository"]);
        if let Some(r) = &repo {
            if !valid_repo(r) {
                return Err(ConnError::Denied(format!("`repo` must look like owner/name, not `{r}`")));
            }
        }
        match tool {
            "list_repos" => {
                let max = args.get("max").and_then(Value::as_u64).unwrap_or(10).clamp(1, 50);
                let v = self.req(
                    host,
                    reqwest::Method::GET,
                    "/user/repos",
                    &[("sort", "updated".into()), ("per_page", max.to_string())],
                    None,
                )?;
                let names: Vec<String> = v
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|r| r.get("full_name").and_then(Value::as_str))
                    .map(str::to_string)
                    .collect();
                let short: Vec<String> = names.iter().take(3).map(|n| n.split('/').nth(1).unwrap_or(n).to_string()).collect();
                Ok(CallOutput {
                    summary: if names.is_empty() {
                        "No repositories.".into()
                    } else {
                        format!("{}. Latest: {}.", count(names.len(), "repo", "repos"), short.join(", "))
                    },
                    data: wrap_untrusted("github", &names.join("\n"), None),
                })
            }
            "list_issues" | "list_pull_requests" => {
                let pr = tool == "list_pull_requests";
                let q = match (&repo, pr) {
                    (Some(r), true) => format!("is:open is:pr repo:{r}"),
                    (Some(r), false) => format!("is:open is:issue repo:{r}"),
                    (None, true) => "is:open is:pr involves:@me archived:false".to_string(),
                    (None, false) => "is:open is:issue assignee:@me archived:false".to_string(),
                };
                let v = self.req(
                    host,
                    reqwest::Method::GET,
                    "/search/issues",
                    &[("q", q), ("per_page", "20".into()), ("sort", "updated".into())],
                    None,
                )?;
                let items = parse_items(&v);
                let data = items
                    .iter()
                    .map(|i| format!("{} #{} [{}] {} {}", i.repo, i.number, i.kind, i.title, i.url))
                    .collect::<Vec<_>>()
                    .join("\n");
                let what = if pr { ("PR", "PRs") } else { ("issue", "issues") };
                Ok(CallOutput { summary: items_summary(&items, what), data: wrap_untrusted("github", &data, None) })
            }
            "notifications" => {
                let v = self.req(host, reqwest::Method::GET, "/notifications", &[("per_page", "30".into())], None)?;
                let list = parse_notifications(&v);
                let summary = match list.len() {
                    0 => "No GitHub notifications.".to_string(),
                    n => format!("{}. Latest: {}.", count(n, "notification", "notifications"), clip(&list[0].1, 60)),
                };
                let data = list.iter().map(|(r, t, why)| format!("{r} · {t} · {why}")).collect::<Vec<_>>().join("\n");
                Ok(CallOutput { summary, data: wrap_untrusted("github", &data, None) })
            }
            "create_issue" => {
                let repo = repo.ok_or_else(|| ConnError::Denied("`repo` (owner/name) is required".into()))?;
                let title = s(args, &["title"]).ok_or_else(|| ConnError::Denied("`title` is required".into()))?;
                let body = args.get("body").and_then(Value::as_str).unwrap_or("");
                let v = self.req(
                    host,
                    reqwest::Method::POST,
                    &format!("/repos/{repo}/issues"),
                    &[],
                    Some(&json!({ "title": title, "body": body })),
                )?;
                let number = v.get("number").and_then(Value::as_u64).unwrap_or(0);
                Ok(CallOutput {
                    summary: format!("Issue #{number} opened in {repo}."),
                    data: json!({ "number": number, "url": v.get("html_url") }),
                })
            }
            other => Err(ConnError::Denied(format!("github has no tool `{other}`"))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repos_validate_and_responses_parse() {
        assert!(valid_repo("DioEnterRight/kratos") && valid_repo("a/b.c-d_e"));
        assert!(!valid_repo("a") && !valid_repo("a/b/c") && !valid_repo("../x") && !valid_repo("a/.."));
        let v = json!({ "total_count": 2, "items": [
            {"title": "Crash on boot", "number": 12, "html_url": "https://github.com/o/kratos/issues/12", "repository_url": "https://api.github.com/repos/o/kratos"},
            {"title": "Add connectors", "number": 13, "html_url": "u", "repository_url": "https://api.github.com/repos/o/kratos", "pull_request": {}}
        ]});
        let items = parse_items(&v);
        assert_eq!(items[0].repo, "o/kratos");
        assert_eq!(items[1].kind, "PR");
        assert_eq!(items_summary(&items, ("issue", "issues")), "2 open issues. kratos #12: Crash on boot; kratos #13: Add connectors.");
        assert_eq!(items_summary(&[], ("PR", "PRs")), "No open PRs.");
        let n = parse_notifications(
            &json!([{ "reason": "review_requested", "subject": {"title": "Fix HUD"}, "repository": {"full_name": "o/kratos"} }]),
        );
        assert_eq!(n, vec![("o/kratos".into(), "Fix HUD".into(), "review_requested".into())]);
    }

    #[test]
    fn only_create_issue_writes() {
        let tools = GitHub::default().tools();
        assert_eq!(tools.iter().filter(|t| t.write).map(|t| t.name).collect::<Vec<_>>(), vec!["create_issue"]);
        let host = crate::MemoryHost::new();
        assert_eq!(GitHub::default().state(&host).0, ConnState::NeedsSetup);
        let host = host.with_secret(GITHUB_TOKEN, &["github", "pat", "test"].join("_"));
        assert_eq!(GitHub::default().state(&host).0, ConnState::Connected);
    }
}
