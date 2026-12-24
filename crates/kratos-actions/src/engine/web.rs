//! Web, media and integration capabilities.

use super::{outcome, unknown_op, Args, CapabilityEngine};
use crate::host::{home_dir, truncate, validate_url};
use crate::network::{self, GeoPoint};
use kratos_core::{Action, Button, CapabilityOutcome, KratosError, Result};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// Home Assistant identifiers: lower-case letters, digits and underscores.
fn ha_identifier(value: &str, what: &str) -> Result<String> {
    let v = value.trim().to_ascii_lowercase();
    if v.is_empty() || v.len() > 64 || !v.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_') {
        return Err(KratosError::Denied(format!("`{what}` must use letters, digits and underscores only")));
    }
    Ok(v)
}

/// `domain.object_id` entity ids.
fn ha_entity(value: &str) -> Result<String> {
    let v = value.trim().to_ascii_lowercase();
    match v.split_once('.') {
        Some((d, o)) if ha_identifier(d, "entity_id").is_ok() && ha_identifier(o, "entity_id").is_ok() => Ok(v),
        _ => Err(KratosError::Denied("`entity_id` must look like light.desk_lamp".into())),
    }
}

// ---------------------------------------------------------------------------
// Smart home
// ---------------------------------------------------------------------------

fn ha_token(e: &CapabilityEngine) -> Option<String> {
    let iot = &e.ctx.config.iot;
    e.secret(&iot.token_env).or_else(|| (!iot.token_credential.is_empty()).then(|| e.secret(&iot.token_credential)).flatten())
}

pub(crate) fn activate_scene(e: &CapabilityEngine, scene: &str) -> Result<Value> {
    let iot = &e.ctx.config.iot;
    if !iot.enabled {
        return Err(KratosError::NotConfigured("[iot] is disabled".into()));
    }
    let entity = match iot.presets.get(scene) {
        Some(e) => e.clone(),
        None if scene.contains('.') => ha_entity(scene)?,
        None => format!("scene.{}", ha_identifier(scene, "scene")?),
    };
    let token =
        ha_token(e).ok_or_else(|| KratosError::NotConfigured(format!("set {} (Home Assistant long-lived token)", iot.token_env)))?;
    network::home_assistant_scene(&iot.home_assistant_url, &token, &entity)
}

pub fn iot(e: &CapabilityEngine, a: &Args) -> Result<CapabilityOutcome> {
    let iot = &e.ctx.config.iot;
    match a.op("scene").as_str() {
        "scene" | "activate" => {
            let name =
                a.any_str(&["name", "scene"]).or_else(|| a.query()).ok_or_else(|| KratosError::Denied("`name` is required".into()))?;
            let key = name.trim().to_lowercase().replace([' ', '-'], "_");
            let v = activate_scene(e, &key)?;
            outcome(format!("Scene {name} is live."), v)
        }
        "service" | "call" => {
            let domain = ha_identifier(&a.req("domain")?, "domain")?;
            let service = ha_identifier(&a.req("service")?, "service")?;
            let entity = ha_entity(&a.req("entity_id")?)?;
            // Allow-list: everyday devices only. Scripts, shell_command, hassio
            // (host reboot), automations, locks, alarms and covers stay in Home Assistant.
            if !matches!(
                domain.as_str(),
                "light"
                    | "switch"
                    | "fan"
                    | "media_player"
                    | "scene"
                    | "input_boolean"
                    | "input_select"
                    | "input_number"
                    | "input_button"
                    | "button"
                    | "vacuum"
                    | "humidifier"
                    | "climate"
                    | "remote"
                    | "number"
                    | "select"
            ) {
                return Err(KratosError::Denied(format!("{domain} services stay manual for safety; trigger them from Home Assistant")));
            }
            let token = ha_token(e)
                .ok_or_else(|| KratosError::NotConfigured(format!("set {} (Home Assistant long-lived token)", iot.token_env)))?;
            validate_url(&iot.home_assistant_url)?;
            let url = format!("{}/api/services/{domain}/{service}", iot.home_assistant_url.trim_end_matches('/'));
            let resp = network::client(Duration::from_secs(12))?
                .post(url)
                .bearer_auth(token)
                .json(&json!({ "entity_id": entity }))
                .send()
                .map_err(|err| KratosError::Backend(format!("Home Assistant request failed: {err}")))?;
            let status = resp.status().as_u16();
            if !(200..300).contains(&status) {
                return Err(KratosError::Backend(format!("Home Assistant returned HTTP {status}")));
            }
            outcome(format!("{domain}.{service} sent to {entity}."), json!({ "status": status }))
        }
        "list" | "scenes" => {
            outcome(format!("Scene presets: {}.", iot.presets.keys().cloned().collect::<Vec<_>>().join(", ")), json!(iot.presets))
        }
        other => Err(unknown_op("iot_overlord", other, "scene | service | list")),
    }
}

// ---------------------------------------------------------------------------
// Weather and search
// ---------------------------------------------------------------------------

const LOCATION_TTL_SECS: i64 = 24 * 3600;

/// Weather for an explicit place, or for the configured / detected home
/// location (geocoding and IP lookups are cached for a day).
pub(crate) fn weather_lookup(e: &CapabilityEngine, place: Option<&str>) -> Result<Value> {
    let w = &e.ctx.config.weather;
    if let Some(p) = place.map(str::trim).filter(|p| !p.is_empty() && !p.eq_ignore_ascii_case("auto") && !p.eq_ignore_ascii_case("here")) {
        return network::weather(None, None, p);
    }
    if let (Some(lat), Some(lon)) = (w.latitude, w.longitude) {
        return network::weather(Some(lat), Some(lon), &w.place);
    }
    if w.place.trim().is_empty() {
        return Err(network::no_place());
    }
    let key = format!("weather:location:{}", w.place.trim().to_lowercase());
    if let Some(cached) = e.ctx.memory.kv_get(&key).ok().flatten() {
        let fresh = cached["at"].as_i64().is_some_and(|at| kratos_core::unix_secs() - at < LOCATION_TTL_SECS);
        if let (true, Ok(point)) = (fresh, serde_json::from_value::<GeoPoint>(cached["point"].clone())) {
            return network::forecast_at(&point);
        }
    }
    let point = if w.place.trim().eq_ignore_ascii_case("auto") { network::ip_location()? } else { network::geocode(&w.place)? };
    let _ = e.ctx.memory.kv_set(&key, &json!({ "point": point, "at": kratos_core::unix_secs() }));
    network::forecast_at(&point)
}

pub fn weather(e: &CapabilityEngine, a: &Args) -> Result<CapabilityOutcome> {
    match a.op("now").as_str() {
        "now" | "current" | "forecast" | "today" => {
            let place = a.any_str(&["place", "city", "location"]).or_else(|| a.query());
            let v = weather_lookup(e, place.as_deref())?;
            let mut summary = v["summary"].as_str().unwrap_or("").to_string();
            if let (Some(hi), Some(lo)) = (
                v.pointer("/daily/temperature_2m_max/0").and_then(Value::as_f64),
                v.pointer("/daily/temperature_2m_min/0").and_then(Value::as_f64),
            ) {
                summary.push_str(&format!(", with a high of {hi:.0} and a low of {lo:.0}"));
            }
            if let Some(rain) = v.pointer("/daily/precipitation_probability_max/0").and_then(Value::as_u64).filter(|r| *r >= 40) {
                summary.push_str(&format!("; {rain}% chance of rain, so take an umbrella"));
            }
            outcome(summary + ".", v)
        }
        other => Err(unknown_op("weather_report", other, "now")),
    }
}

pub fn search(e: &CapabilityEngine, a: &Args) -> Result<CapabilityOutcome> {
    let b = &e.ctx.config.browser;
    match a.op("search").as_str() {
        "search" | "query" | "web" => {
            let q = a.query().ok_or_else(|| KratosError::Denied("`query` is required".into()))?;
            let key = e.secret(&b.search_api_key_env);
            let v = network::web_search(&q, b.searx_url.as_deref(), key.as_deref(), a.u64("limit").unwrap_or(5) as usize)?;
            let items: Vec<String> = v["results"]
                .as_array()
                .map(|r| {
                    r.iter()
                        .take(3)
                        .map(|x| format!("{}: {}", x["title"].as_str().unwrap_or(""), truncate(x["snippet"].as_str().unwrap_or(""), 120)))
                        .collect()
                })
                .unwrap_or_default();
            outcome(format!("Top results for \"{q}\": {}", items.join(" | ")), v)
        }
        "open" | "browse" => {
            let q = a.query().ok_or_else(|| KratosError::Denied("`query` is required".into()))?;
            let url = format!("{}{}", b.default_search_url, network::encode_query(&q));
            e.ctx.hooks.open_url(&url)?;
            outcome(format!("Searching the web for \"{q}\"."), json!({ "url": url }))
        }
        other => Err(unknown_op("web_search", other, "search | open")),
    }
}

// ---------------------------------------------------------------------------
// Browser (CDP)
// ---------------------------------------------------------------------------

#[cfg(not(test))]
fn browser_candidates() -> Vec<PathBuf> {
    let mut out = Vec::new();
    for base in ["ProgramFiles(x86)", "ProgramFiles", "LOCALAPPDATA"] {
        if let Some(root) = std::env::var_os(base) {
            let root = PathBuf::from(root);
            out.push(root.join("Microsoft\\Edge\\Application\\msedge.exe"));
            out.push(root.join("Google\\Chrome\\Application\\chrome.exe"));
            out.push(root.join("BraveSoftware\\Brave-Browser\\Application\\brave.exe"));
        }
    }
    for p in ["/usr/bin/google-chrome", "/usr/bin/chromium", "/usr/bin/chromium-browser", "/usr/bin/microsoft-edge"] {
        out.push(PathBuf::from(p));
    }
    out.into_iter().filter(|p| p.is_file()).collect()
}

/// Tests never launch a real browser.
#[cfg(test)]
fn browser_candidates() -> Vec<PathBuf> {
    Vec::new()
}

/// Make sure a debuggable Chromium is listening on the configured CDP port,
/// launching Edge/Chrome with a dedicated KRATOS profile when needed.
fn ensure_cdp(e: &CapabilityEngine) -> Result<String> {
    let cdp = e.ctx.config.browser.cdp_url.clone();
    let parsed = url::Url::parse(&cdp).map_err(|err| KratosError::Config(format!("[browser].cdp_url is not a URL: {err}")))?;
    if !matches!(parsed.host_str(), Some("127.0.0.1") | Some("localhost") | Some("[::1]") | Some("::1")) {
        return Err(KratosError::Denied("the DevTools endpoint must be on this machine (127.0.0.1)".into()));
    }
    if network::cdp_targets(&cdp).is_ok() {
        return Ok(cdp);
    }
    let port = parsed.port().unwrap_or(9222);
    let exe = browser_candidates()
        .into_iter()
        .next()
        .ok_or_else(|| KratosError::NotConfigured("no Edge, Chrome or Brave installation found for web autopilot".into()))?;
    let profile = e.subdir("browser-profile")?;
    let mut cmd = std::process::Command::new(&exe);
    cmd.arg(format!("--remote-debugging-port={port}"))
        .arg(format!("--user-data-dir={}", profile.display()))
        .arg("--no-first-run")
        .arg("--no-default-browser-check")
        .arg("about:blank");
    cmd.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
    cmd.spawn().map_err(|err| KratosError::Backend(format!("could not launch {}: {err}", exe.display())))?;
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(300));
        if network::cdp_targets(&cdp).is_ok() {
            return Ok(cdp);
        }
    }
    Err(KratosError::Backend(format!("{} started but the DevTools endpoint at {cdp} did not answer", exe.display())))
}

/// Glide the ghost cursor to the page element before a selector click or
/// type, when its box can be mapped to the desktop. A Stop during the glide
/// cancels the step (the returned fence also covers what follows).
fn lead_to_element(e: &CapabilityEngine, cdp: &str, selector: &str, click: bool) -> Result<kratos_core::fence::Armed> {
    e.guard.check_guide()?;
    let (fence, _) = kratos_core::fence::arm_now(&e.ctx.gate);
    if e.ghost_on_screen() {
        let sel = serde_json::to_string(selector)?;
        let expr = format!(
            "(() => {{ const el = document.querySelector({sel}); if (!el) return null; el.scrollIntoView({{block:'center'}}); \
             const r = el.getBoundingClientRect(); return {{ x: r.left + r.width / 2, y: r.top + r.height / 2, \
             sx: window.screenX, sy: window.screenY, ow: window.outerWidth, oh: window.outerHeight, \
             iw: window.innerWidth, ih: window.innerHeight, dpr: window.devicePixelRatio, shown: document.visibilityState === 'visible' }}; }})()"
        );
        if let Some((x, y)) = network::browser_eval(cdp, &expr).ok().and_then(|v| desktop_point(&v["value"])) {
            let action = if click { Action::Click { x, y, button: Button::Left } } else { Action::Move { x, y } };
            e.lead_pointer(&action, Some(&truncate(selector, 24)));
        }
    }
    kratos_core::fence::check()?;
    Ok(fence)
}

/// Desktop pixels of a page element from what the page reports about itself.
/// `None` when it cannot be trusted: window hidden or minimised, the element
/// outside the viewport, or chrome sizes that only a zoomed page or docked
/// DevTools would give. Assumes one scale across the monitors.
fn desktop_point(page: &Value) -> Option<(i32, i32)> {
    let n = |key: &str| page.get(key).and_then(Value::as_f64).filter(|v| v.is_finite());
    let (x, y, sx, sy) = (n("x")?, n("y")?, n("sx")?, n("sy")?);
    let (ow, oh, iw, ih, dpr) = (n("ow")?, n("oh")?, n("iw")?, n("ih")?, n("dpr")?);
    let (frame_x, frame_y) = (ow - iw, oh - ih);
    let shown = page.get("shown").and_then(Value::as_bool) == Some(true);
    let plausible = (0.0..=32.0).contains(&frame_x) && (0.0..=260.0).contains(&frame_y);
    if !shown || !plausible || sx <= -10_000.0 || dpr <= 0.0 || !(0.0..=iw).contains(&x) || !(0.0..=ih).contains(&y) {
        return None;
    }
    let border = frame_x / 2.0;
    let left = sx + border + x;
    let top = sy + (frame_y - border).max(0.0) + y;
    Some(((left * dpr).round() as i32, (top * dpr).round() as i32))
}

/// "github.com" → "https://github.com"; real URLs pass through.
fn normalize_url(raw: &str) -> String {
    let t = raw.trim();
    if t.starts_with("http://") || t.starts_with("https://") || t.contains("://") {
        // Other schemes stay as written so validate_url rejects them instead of
        // silently turning `ftp://host` into `https://ftp://host`.
        t.to_string()
    } else {
        format!("https://{}", t.trim_start_matches("//"))
    }
}

pub fn autopilot(e: &CapabilityEngine, a: &Args, confirmed: bool) -> Result<CapabilityOutcome> {
    match a.op("navigate").as_str() {
        "launch" | "start" => {
            let cdp = ensure_cdp(e)?;
            outcome(format!("Autopilot browser is online at {cdp} with the KRATOS profile."), json!({ "cdp": cdp }))
        }
        "navigate" | "go" | "open" => {
            let url = normalize_url(
                &a.any_str(&["url", "site"]).or_else(|| a.query()).ok_or_else(|| KratosError::Denied("`url` is required".into()))?,
            );
            validate_url(&url)?;
            let cdp = ensure_cdp(e)?;
            let v = network::browser_navigate(&cdp, &url)?;
            let still = if v["loaded"] == json!(false) { " It is still loading." } else { "" };
            outcome(format!("Navigated to {url}.{still}"), v)
        }
        "click" => {
            let sel = a.req("selector")?;
            let cdp = ensure_cdp(e)?;
            click(e, a, &cdp, &sel, confirmed)
        }
        "type" | "fill" => {
            let sel = a.req("selector")?;
            let text = a.raw_str("text").ok_or_else(|| KratosError::Denied("`text` is required".into()))?;
            let cdp = ensure_cdp(e)?;
            let _fence = lead_to_element(e, &cdp, &sel, false)?;
            let v = network::browser_type(&cdp, &sel, &text)?;
            match v["value"]["status"].as_str() {
                Some("typed") => outcome(format!("Typed {} characters into `{sel}`.", text.chars().count()), v),
                Some("not-found") => Err(KratosError::Denied(format!("no element matches `{sel}`"))),
                Some("not-editable") => Err(KratosError::Denied(format!("`{sel}` is not a field that takes text now; nothing typed"))),
                Some("not-kept") => Err(KratosError::Denied(match v["value"]["reads"].as_str() {
                    Some(reads) => format!("the page did not keep the text; `{sel}` now reads \"{}\"", truncate(reads, 80)),
                    None => format!("the page did not keep the text in `{sel}`"),
                })),
                _ => Err(KratosError::Backend(format!("the page gave no answer about `{sel}`"))),
            }
        }
        "read" | "text" | "extract" => {
            let sel = a.str("selector").unwrap_or_else(|| "body".into());
            let cdp = ensure_cdp(e)?;
            let expr = format!(
                "(() => {{ const el = document.querySelector({}); return el ? el.innerText.slice(0, 20000) : null; }})()",
                serde_json::to_string(&sel)?
            );
            let v = network::browser_eval(&cdp, &expr)?;
            if v["value"].is_null() {
                return Err(KratosError::Denied(format!("no element matches `{sel}`")));
            }
            let text = v["value"].as_str().unwrap_or("").to_string();
            outcome(format!("Page text ({} characters): {}", text.chars().count(), truncate(&text, 700)), json!({ "text": text }))
        }
        "eval" | "script" | "run" => {
            let script = a
                .raw_str("script")
                .or_else(|| a.raw_str("expression"))
                .ok_or_else(|| KratosError::Denied("`script` is required".into()))?;
            // Page scripts act as the signed-in user on every open site.
            if let Some(p) =
                e.confirm_always(confirmed, "web_autopilot", a.0, format!("Run page script: {script}"), PAGE_SCRIPT_REASON.into())
            {
                return Ok(p);
            }
            let cdp = ensure_cdp(e)?;
            let v = network::browser_eval(&cdp, &script)?;
            outcome(format!("Script returned: {}", truncate(&v["value"].to_string(), 400)), v)
        }
        "title" | "url" | "where" => {
            let cdp = ensure_cdp(e)?;
            let v = network::browser_eval(&cdp, "({ title: document.title, url: location.href })")?;
            outcome(
                format!("Current page: {}, at {}", v["value"]["title"].as_str().unwrap_or(""), v["value"]["url"].as_str().unwrap_or("")),
                v,
            )
        }
        "screenshot" | "capture" => {
            let cdp = ensure_cdp(e)?;
            let v = network::cdp_call(&cdp, "Page.captureScreenshot", json!({ "format": "png" }))?;
            let data = v["data"].as_str().ok_or_else(|| KratosError::Backend("no screenshot data".into()))?;
            use base64::Engine as _;
            let bytes = base64::engine::general_purpose::STANDARD.decode(data).map_err(|err| KratosError::Backend(err.to_string()))?;
            let dir = e.subdir("captures")?;
            let path = dir.join(format!("page-{}.png", chrono::Local::now().format("%Y%m%d-%H%M%S%.3f")));
            std::fs::write(&path, bytes)?;
            super::desktop::prune_captures(&dir, 60);
            outcome(format!("Page screenshot saved to {}.", path.display()), json!({ "path": path }))
        }
        "login" | "sign_in" | "signin" | "log_in" | "type_login" => type_saved_login(e, a, confirmed),
        other => Err(unknown_op("web_autopilot", other, "launch | navigate | click | type | read | eval | screenshot | title | login")),
    }
}

/// Click an element of the page. The gate judges what the element says and
/// where it leads; the card pins exactly that, and the click happens only while
/// the page still shows it.
fn click(e: &CapabilityEngine, a: &Args, cdp: &str, sel: &str, confirmed: bool) -> Result<CapabilityOutcome> {
    use kratos_core::gate::{self, Verdict, WebElement};
    e.guard.check_guide()?;
    let missing = || KratosError::Denied(format!("no element matches `{sel}`"));
    let approved = a.0.get("element").filter(|_| confirmed).and_then(|v| serde_json::from_value::<WebElement>(v.clone()).ok());
    let element = match approved {
        Some(element) => element,
        None => network::browser_describe(cdp, sel)?.ok_or_else(missing)?,
    };
    match gate::judge_web(&element) {
        Verdict::Free => {}
        Verdict::Refused(why) => return Err(KratosError::Denied(why)),
        Verdict::Confirm(hold) => {
            let held = element.labels.iter().find(|l| gate::label_hold(l).is_some());
            let label = held.or_else(|| element.labels.first()).map_or(sel, String::as_str);
            let site =
                url::Url::parse(&element.url).ok().and_then(|u| u.host_str().map(str::to_string)).unwrap_or_else(|| "this page".into());
            let pinned = json!({ "op": "click", "selector": sel, "label": label, "element": element });
            let summary = format!("Click \"{}\" on {site}", truncate(label, 100));
            if let Some(card) = e.confirm_always(confirmed, "web_autopilot", &pinned, summary, hold.reason) {
                return Ok(card);
            }
        }
    }
    let _fence = lead_to_element(e, cdp, sel, true)?;
    let v = network::browser_click(cdp, sel, &element)?;
    match v["value"].as_str() {
        Some("clicked") => outcome(format!("Clicked `{sel}`."), v),
        Some("not-found") => Err(missing()),
        Some("changed") => Err(KratosError::Denied(format!("the page changed and `{sel}` is something else now; nothing was clicked"))),
        _ => Err(KratosError::Backend(format!("the page gave no answer about `{sel}`"))),
    }
}

/// Type the saved login for the page that is open, and only there.
///
/// The login is looked up by the page's own origin (`login:<site>` in the
/// DPAPI vault), so it can never land on another site; a `site` the user
/// named must match the page too. The final script re-checks
/// `location.origin` before it touches a field. No verifiable https origin,
/// no typing. The values never reach the model, the feed or the logs.
fn type_saved_login(e: &CapabilityEngine, a: &Args, confirmed: bool) -> Result<CapabilityOutcome> {
    use kratos_core::autopilot::{login_script, login_vault_name, parse_saved_login, site_matches, web_origin};
    e.guard.check_guide()?;
    let cdp = ensure_cdp(e)?;
    let here = network::browser_eval(&cdp, "location.href")?;
    let url = here["value"].as_str().unwrap_or("").to_string();
    let page = web_origin(&url).map_err(|why| KratosError::Denied(format!("cannot verify the page's site ({why}); nothing typed")))?;
    let site = page.site();
    if let Some(wanted) = a.any_str(&["site", "url", "domain"]) {
        if !site_matches(&wanted, &page) {
            return Err(KratosError::Denied(format!("the page is on {site}, not {wanted}; nothing typed")));
        }
    }
    let name = login_vault_name(&site);
    let Some(raw) = e.secret(&name) else {
        return Err(KratosError::Denied(format!(
            "no saved login for {site}. Save one with: kratos secret set {name}  (as username:password)"
        )));
    };
    let login = parse_saved_login(&raw).map_err(KratosError::Denied)?;
    let pinned = json!({ "op": "login", "site": site });
    if let Some(p) = e.confirm_always(
        confirmed,
        "web_autopilot",
        &pinned,
        format!("Type your saved {site} login into this page"),
        format!("Fills the username and password saved for {site}; only on {} itself.", page.serialize()),
    ) {
        return Ok(p);
    }
    let script = login_script(&page, &login, a.raw_str("user_selector").as_deref(), a.raw_str("pass_selector").as_deref());
    let v = network::browser_eval(&cdp, &script)?;
    match v["value"]["status"].as_str() {
        Some("typed") => outcome(
            format!("Typed your saved {site} login. Press the sign-in button when you're ready."),
            json!({ "site": site, "username_typed": v["value"]["user"] }),
        ),
        Some("origin-mismatch") => Err(KratosError::Denied(format!("the page left {site} before I could type; nothing typed"))),
        Some("no-field") => Err(KratosError::Denied("this page has no password field".into())),
        Some("not-kept") => Err(KratosError::Denied("the page did not keep the login; look at the fields before you sign in".into())),
        _ => Err(KratosError::Backend("the login script gave no answer".into())),
    }
}

/// Why page scripts always need a card.
const PAGE_SCRIPT_REASON: &str = "Page scripts can read and act on every signed-in site in the autopilot browser.";

pub fn browser(e: &CapabilityEngine, a: &Args, confirmed: bool) -> Result<CapabilityOutcome> {
    match a.op("open").as_str() {
        "open" | "go" | "visit" => {
            let url = normalize_url(
                &a.any_str(&["url", "site"]).or_else(|| a.query()).ok_or_else(|| KratosError::Denied("`url` is required".into()))?,
            );
            e.ctx.hooks.open_url(&url)?;
            let host = url::Url::parse(&url).ok().and_then(|u| u.host_str().map(str::to_string)).unwrap_or_else(|| url.clone());
            outcome(format!("Opening {host}."), json!({ "url": url }))
        }
        "tabs" | "targets" | "list" => {
            let cdp = ensure_cdp(e)?;
            let targets = network::cdp_targets(&cdp)?;
            let pages: Vec<Value> = targets
                .iter()
                .filter(|t| t["type"] == "page")
                .map(|t| json!({ "id": t["id"], "title": t["title"], "url": t["url"] }))
                .collect();
            outcome(format!("{} tab(s) open in the autopilot browser.", pages.len()), json!(pages))
        }
        "eval" | "script" => {
            let expr = a
                .raw_str("expression")
                .or_else(|| a.raw_str("script"))
                .ok_or_else(|| KratosError::Denied("`expression` is required".into()))?;
            if let Some(p) =
                e.confirm_always(confirmed, "browser_control", a.0, format!("Run page script: {expr}"), PAGE_SCRIPT_REASON.into())
            {
                return Ok(p);
            }
            let cdp = ensure_cdp(e)?;
            let v = network::browser_eval(&cdp, &expr)?;
            outcome(format!("Result: {}", truncate(&v["value"].to_string(), 400)), v)
        }
        "close_tab" | "close" => {
            let id = a.req("id")?;
            if !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') || id.len() > 64 {
                return Err(KratosError::Denied("`id` must be a DevTools target id from `tabs`".into()));
            }
            let cdp = ensure_cdp(e)?;
            let url = format!("{}/json/close/{id}", cdp.trim_end_matches('/'));
            network::client(Duration::from_secs(4))?.get(url).send().map_err(|err| KratosError::Backend(err.to_string()))?;
            outcome("Tab closed.", json!({ "id": id }))
        }
        other => Err(unknown_op("browser_control", other, "open | tabs | eval | close_tab")),
    }
}

/// Extract the first `/watch?v=` id from a YouTube results page.
pub fn first_video_id(html: &str) -> Option<String> {
    let marker = "\"videoId\":\"";
    let start = html.find(marker)? + marker.len();
    let id: String = html[start..].chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_').collect();
    (id.len() == 11).then_some(id)
}

pub fn youtube(e: &CapabilityEngine, a: &Args) -> Result<CapabilityOutcome> {
    let home = e.ctx.config.browser.youtube_home.trim_end_matches('/').to_string();
    validate_url(&home)?;
    match a.op("search").as_str() {
        "search" | "find" => {
            let q = a.query().ok_or_else(|| KratosError::Denied("`query` is required".into()))?;
            let url = format!("{home}/results?search_query={}", network::encode_query(&q));
            e.ctx.hooks.open_url(&url)?;
            outcome(format!("YouTube results for \"{q}\" are up."), json!({ "url": url }))
        }
        "play" | "watch" => {
            let q = a.query().ok_or_else(|| KratosError::Denied("`query` is required".into()))?;
            let search_url = format!("{home}/results?search_query={}", network::encode_query(&q));
            let html = network::client(Duration::from_secs(10))?
                .get(network::public(&search_url))
                .send()
                .and_then(|r| r.text())
                .unwrap_or_default();
            match first_video_id(&html) {
                Some(id) => {
                    let url = format!("{home}/watch?v={id}");
                    e.ctx.hooks.open_url(&url)?;
                    outcome(format!("Playing the top YouTube result for \"{q}\"."), json!({ "url": url, "video_id": id }))
                }
                None => {
                    e.ctx.hooks.open_url(&search_url)?;
                    outcome(
                        format!("I couldn't pick a top result, so the YouTube results for \"{q}\" are up."),
                        json!({ "url": search_url }),
                    )
                }
            }
        }
        "open" => {
            let url = normalize_url(&a.req("url")?);
            validate_url(&url)?;
            e.ctx.hooks.open_url(&url)?;
            outcome("Opening the video.", json!({ "url": url }))
        }
        other => Err(unknown_op("youtube_video", other, "search | play | open")),
    }
}

const MEDIA_EXTENSIONS: &[&str] = &[
    "mp4", "mkv", "mov", "avi", "webm", "wmv", "m4v", "mpg", "mpeg", "flv", "ts", "m2ts", "3gp", "mp3", "flac", "wav", "aac", "ogg", "m4a",
    "opus", "wma",
];

pub fn video_player(e: &CapabilityEngine, a: &Args) -> Result<CapabilityOutcome> {
    let key = "video:recent";
    match a.op("play").as_str() {
        "play" | "open" => {
            let p = a.path("path").or_else(|| a.path("file")).ok_or_else(|| KratosError::Denied("`path` is required".into()))?;
            if !p.is_file() {
                return Err(KratosError::Denied(format!("{} is not a file", p.display())));
            }
            let ext = p.extension().and_then(|x| x.to_str()).unwrap_or("").to_ascii_lowercase();
            if !MEDIA_EXTENSIONS.contains(&ext.as_str()) {
                return Err(KratosError::Denied(format!("{} is not a video or audio file", p.display())));
            }
            e.ctx.hooks.open_target(&p.to_string_lossy(), &[])?;
            let mut items: Vec<Value> = e.ctx.memory.kv_get(key).ok().flatten().and_then(|v| v.as_array().cloned()).unwrap_or_default();
            items.retain(|x| x["path"].as_str() != Some(&*p.to_string_lossy()));
            items.insert(0, json!({ "path": p, "at": kratos_core::unix_secs() }));
            items.truncate(20);
            let _ = e.ctx.memory.kv_set(key, &json!(items));
            outcome(
                format!("Playing {}.", p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default()),
                json!({ "path": p }),
            )
        }
        "recent" | "bookmarks" | "history" => {
            let items = e.ctx.memory.kv_get(key).ok().flatten().unwrap_or(json!([]));
            let names: Vec<String> = items
                .as_array()
                .map(|x| {
                    x.iter()
                        .take(5)
                        .filter_map(|i| {
                            i["path"].as_str().and_then(|p| std::path::Path::new(p).file_name().map(|n| n.to_string_lossy().to_string()))
                        })
                        .collect()
                })
                .unwrap_or_default();
            outcome(
                if names.is_empty() { "No recent videos yet.".to_string() } else { format!("Recent videos: {}.", names.join(", ")) },
                items,
            )
        }
        "resume" | "continue" => {
            let items = e.ctx.memory.kv_get(key).ok().flatten().unwrap_or(json!([]));
            let last = items
                .get(0)
                .and_then(|x| x["path"].as_str())
                .ok_or_else(|| KratosError::Denied("no video bookmark yet".into()))?
                .to_string();
            if !std::path::Path::new(&last).is_file() {
                return Err(KratosError::Denied(format!("{last} is no longer there")));
            }
            e.ctx.hooks.open_target(&last, &[])?;
            outcome(
                format!(
                    "Resuming {}.",
                    std::path::Path::new(&last).file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or(last.clone())
                ),
                json!({ "path": last }),
            )
        }
        other => Err(unknown_op("video_player", other, "play | recent | resume")),
    }
}

// ---------------------------------------------------------------------------
// Messaging and relay
// ---------------------------------------------------------------------------

fn telegram_creds(e: &CapabilityEngine) -> Result<(String, String)> {
    let al = &e.ctx.config.alerts;
    let token = (!al.telegram_bot_token_env.is_empty())
        .then(|| e.secret(&al.telegram_bot_token_env))
        .flatten()
        .or_else(|| (!al.telegram_bot_token_credential.is_empty()).then(|| e.secret(&al.telegram_bot_token_credential)).flatten())
        .ok_or_else(|| KratosError::NotConfigured("set [alerts].telegram_bot_token_env to the env var holding your bot token".into()))?;
    let chat = (!al.telegram_chat_id_env.is_empty()).then(|| e.secret(&al.telegram_chat_id_env)).flatten().unwrap_or_default();
    Ok((token, chat))
}

pub fn send_message(e: &CapabilityEngine, a: &Args, confirmed: bool) -> Result<CapabilityOutcome> {
    match a.op("telegram").as_str() {
        "telegram" | "tg" => {
            let text = a
                .raw_str("text")
                .or_else(|| a.raw_str("message"))
                .or_else(|| a.query())
                .map(|t| t.trim().to_string())
                .filter(|t| !t.is_empty())
                .ok_or_else(|| KratosError::Denied("`text` is required".into()))?;
            let (token, default_chat) = telegram_creds(e)?;
            let chat = a.str("chat_id").unwrap_or(default_chat.clone());
            if chat.is_empty() {
                return Err(KratosError::NotConfigured("set [alerts].telegram_chat_id_env (your chat id)".into()));
            }
            if chat != default_chat {
                if let Some(p) = e.confirm_always(
                    confirmed,
                    "send_message",
                    a.0,
                    format!("Send a Telegram message to chat {chat}: {}", truncate(&text, 60)),
                    "Messages to other recipients speak for you.".into(),
                ) {
                    return Ok(p);
                }
            }
            let v = network::telegram_send(&token, &chat, &text)?;
            outcome("Telegram message sent.", v)
        }
        "whatsapp" | "wa" => {
            let al = &e.ctx.config.alerts;
            let to = a.req_any(&["to", "number", "contact"])?;
            let text = a
                .raw_str("text")
                .or_else(|| a.raw_str("message"))
                .map(|t| t.trim().to_string())
                .filter(|t| !t.is_empty())
                .ok_or_else(|| KratosError::Denied("`text` is required".into()))?;
            if al.whatsapp_bridge_url.trim().is_empty() {
                return Err(KratosError::NotConfigured("set [alerts].whatsapp_bridge_url to your WhatsApp Web bridge endpoint".into()));
            }
            if let Some(p) = e.confirm_always(
                confirmed,
                "send_message",
                a.0,
                format!("Send WhatsApp to {to}: {}", truncate(&text, 60)),
                "Messages to other people speak for you.".into(),
            ) {
                return Ok(p);
            }
            let key = (!al.whatsapp_api_key_env.is_empty()).then(|| e.secret(&al.whatsapp_api_key_env)).flatten().unwrap_or_default();
            let v = network::whatsapp_send(&al.whatsapp_bridge_url, &key, &to, &text)?;
            outcome(format!("WhatsApp message sent to {to}."), v)
        }
        other => Err(unknown_op("send_message", other, "telegram | whatsapp")),
    }
}

/// Telegram token and default chat, when both are configured.
pub(crate) fn alert_creds(e: &CapabilityEngine) -> Option<(String, String)> {
    telegram_creds(e).ok().filter(|(_, chat)| !chat.is_empty())
}

/// Whether a Telegram sender is on the allow-list. Only numeric user ids
/// count: @usernames can be released and re-registered by someone else.
pub(crate) fn relay_allowed(allowed: &[String], user_id: &str, _username: &str) -> bool {
    let id = user_id.trim();
    numeric_id(id) && allowed.iter().any(|x| x.trim() == id)
}

/// Commands are accepted only in the private chat with the bot (chat id ==
/// user id), so replies never land in a group other people can read.
pub(crate) fn relay_private_chat(chat_id: &str, user_id: &str) -> bool {
    !user_id.trim().is_empty() && chat_id.trim() == user_id.trim()
}

fn numeric_id(u: &str) -> bool {
    let t = u.trim();
    !t.is_empty() && t.chars().all(|c| c.is_ascii_digit())
}

/// Single-quote for the Android device shell (`adb shell` re-parses its arguments).
fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

/// Older than this, a relayed command was meant for a moment that has passed.
const RELAY_FRESH_SECS: i64 = 120;

/// `(chat, user, text)` of one relayed command.
type RelayMessage = (String, String, String);

/// Commands from allow-listed users, split into fresh ones and ones that
/// waited while KRATOS was off, plus the newest update id.
fn sort_relay(updates: &[Value], allowed: &[String], now: i64) -> (Vec<RelayMessage>, Vec<RelayMessage>, Option<i64>) {
    let (mut fresh, mut late) = (Vec::new(), Vec::new());
    for u in updates {
        let user = u["user_id"].as_str().unwrap_or("").to_string();
        let username = u["username"].as_str().unwrap_or("").to_string();
        let text = u["text"].as_str().unwrap_or("").trim().to_string();
        let chat_id = u["chat_id"].as_str().unwrap_or("").to_string();
        if !relay_allowed(allowed, &user, &username) || !relay_private_chat(&chat_id, &user) || text.is_empty() {
            continue;
        }
        let waited = u["date"].as_i64().is_some_and(|sent| now - sent > RELAY_FRESH_SECS);
        let message = (chat_id, if username.is_empty() { user } else { username }, truncate(&text, 2000));
        let pile = if waited { &mut late } else { &mut fresh };
        pile.push(message);
    }
    (fresh, late, updates.iter().filter_map(|u| u["update_id"].as_i64()).max())
}

pub(crate) fn relay_poll(e: &CapabilityEngine) -> Result<Vec<RelayMessage>> {
    let (token, _) = telegram_creds(e)?;
    let offset = e.ctx.memory.kv_get("relay:offset").ok().flatten().and_then(|v| v.as_i64());
    let v = network::telegram_poll(&token, offset)?;
    let updates = v["updates"].as_array().cloned().unwrap_or_default();
    let (fresh, late, newest) = sort_relay(&updates, &e.ctx.config.alerts.allowed_telegram_users, kratos_core::unix_secs());
    if let Some(id) = newest {
        let _ = e.ctx.memory.kv_set("relay:offset", &json!(id + 1));
    }
    for (chat, user, text) in late {
        let note = format!("\"{}\" came in while I was off, so I did not run it. Send it again if you still want it.", truncate(&text, 80));
        e.ctx.bus.feed(
            kratos_core::FeedKind::Info,
            "Telegram relay",
            format!("Skipped an old command from {user}: {}", truncate(&text, 80)),
            None,
            None,
        );
        let _ = network::telegram_send(&token, &chat, &note);
    }
    Ok(fresh)
}

pub(crate) fn relay_reply(e: &CapabilityEngine, chat_id: &str, text: &str) -> Result<()> {
    let (token, _) = telegram_creds(e)?;
    network::telegram_send(&token, chat_id, text).map(|_| ())
}

pub fn relay(e: &CapabilityEngine, a: &Args) -> Result<CapabilityOutcome> {
    use std::sync::atomic::Ordering;
    match a.op("status").as_str() {
        "status" => {
            let configured = telegram_creds(e).is_ok();
            let users = e.ctx.config.alerts.allowed_telegram_users.iter().filter(|u| numeric_id(u)).count();
            outcome(
                format!(
                    "Omni relay is {}; Telegram {}; {users} allow-listed user(s).",
                    if e.relay_enabled() { "listening" } else { "off" },
                    if configured { "configured" } else { "not configured" }
                ),
                json!({ "enabled": e.relay_enabled(), "configured": configured, "allowed_users": users }),
            )
        }
        "enable" | "on" | "start" => {
            telegram_creds(e)?;
            if !e.ctx.config.alerts.allowed_telegram_users.iter().any(|u| numeric_id(u)) {
                return Err(KratosError::NotConfigured(
                    "add your numeric Telegram user id to [alerts].allowed_telegram_users first (@usernames are not accepted)".into(),
                ));
            }
            e.relay_enabled.store(true, Ordering::SeqCst);
            outcome("Omni relay listening for allow-listed Telegram commands.", json!({ "enabled": true }))
        }
        "disable" | "off" | "stop" => {
            e.relay_enabled.store(false, Ordering::SeqCst);
            outcome("Omni relay stopped.", json!({ "enabled": false }))
        }
        "poll" | "check" => {
            if e.relay_enabled() {
                return outcome("The relay is listening: commands run as they arrive.", json!({ "enabled": true }));
            }
            // Only a look: the offset stays, so nothing is used up.
            let (token, _) = telegram_creds(e)?;
            let offset = e.ctx.memory.kv_get("relay:offset").ok().flatten().and_then(|v| v.as_i64());
            let v = network::telegram_poll(&token, offset)?;
            let updates = v["updates"].as_array().cloned().unwrap_or_default();
            let now = kratos_core::unix_secs();
            let (fresh, late, _) = sort_relay(&updates, &e.ctx.config.alerts.allowed_telegram_users, now);
            let row = |(c, u, t): &RelayMessage| json!({"chat": c, "user": u, "text": t});
            outcome(
                format!(
                    "{} relay command(s) waiting. None of them ran: the relay is off, and what waits longer than two minutes is not run later.",
                    fresh.len() + late.len()
                ),
                json!(fresh.iter().chain(&late).map(row).collect::<Vec<_>>()),
            )
        }
        other => Err(unknown_op("omni_telepathy", other, "status | poll | enable | disable")),
    }
}

// ---------------------------------------------------------------------------
// Watchtower, travel, Android, games
// ---------------------------------------------------------------------------

const MAX_WATCHED: usize = 50;

pub fn watchtower(e: &CapabilityEngine, a: &Args) -> Result<CapabilityOutcome> {
    let key = "watchtower:urls";
    let saved =
        || -> Vec<String> { e.ctx.memory.kv_get(key).ok().flatten().and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default() };
    match a.op("check").as_str() {
        "probe" | "test" => {
            let urls = a.list("urls");
            let urls = if urls.is_empty() {
                a.any_str(&["url", "query"]).map(|u| vec![normalize_url(&u)]).unwrap_or_default()
            } else {
                urls.iter().map(|u| normalize_url(u)).collect()
            };
            if urls.is_empty() {
                return Err(KratosError::Denied("`urls` is required".into()));
            }
            summarize_probe(network::cloud_probe(&urls)?)
        }
        "check" | "status" => {
            let urls = saved();
            if urls.is_empty() {
                return outcome("The watchlist is empty; add a URL first.", json!([]));
            }
            summarize_probe(network::cloud_probe(&urls)?)
        }
        "add" | "watch" => {
            let url = normalize_url(&a.req("url")?);
            validate_url(&url)?;
            let mut urls = saved();
            if !urls.contains(&url) {
                if urls.len() >= MAX_WATCHED {
                    return Err(KratosError::Denied(format!("the watchlist holds at most {MAX_WATCHED} endpoints")));
                }
                urls.push(url.clone());
            }
            e.ctx.memory.kv_set(key, &json!(urls)).map_err(|x| KratosError::Other(x.to_string()))?;
            outcome(format!("Saved {url}. I look at it when you ask me to check your sites; I don't watch it by myself."), json!(urls))
        }
        "remove" | "unwatch" => {
            let url = a.req("url")?;
            let normalized = normalize_url(&url);
            let mut urls = saved();
            let before = urls.len();
            urls.retain(|u| u != &url && u != &normalized);
            e.ctx.memory.kv_set(key, &json!(urls)).map_err(|x| KratosError::Other(x.to_string()))?;
            outcome(
                if urls.len() < before { format!("Removed {url} from the list.") } else { format!("{url} wasn't on the watchlist.") },
                json!(urls),
            )
        }
        "list" => {
            let urls = saved();
            outcome(
                format!(
                    "{} saved endpoint(s){}",
                    urls.len(),
                    if urls.is_empty() { ".".to_string() } else { format!(": {}.", urls.join(", ")) }
                ),
                json!(urls),
            )
        }
        other => Err(unknown_op("cloud_watchtower", other, "probe | add | remove | list | check")),
    }
}

fn summarize_probe(v: Value) -> Result<CapabilityOutcome> {
    let checks = v["checks"].as_array().cloned().unwrap_or_default();
    let up = checks.iter().filter(|c| c["ok"] == json!(true)).count();
    let down: Vec<String> = checks.iter().filter(|c| c["ok"] != json!(true)).map(|c| c["url"].as_str().unwrap_or("").to_string()).collect();
    let slowest = checks
        .iter()
        .filter(|c| c["ok"] == json!(true))
        .filter_map(|c| c["elapsed_ms"].as_f64().map(|ms| (ms, c["url"].as_str().unwrap_or(""))))
        .max_by(|a, b| a.0.total_cmp(&b.0));
    let slow = slowest.filter(|(ms, _)| *ms > 1500.0).map(|(ms, url)| format!(" Slowest: {url} at {ms:.0} ms.")).unwrap_or_default();
    outcome(
        format!(
            "{up} of {} endpoints healthy{}.{slow}",
            checks.len(),
            if down.is_empty() { String::new() } else { format!("; down: {}", down.join(", ")) }
        ),
        v,
    )
}

pub fn flights(e: &CapabilityEngine, a: &Args) -> Result<CapabilityOutcome> {
    match a.op("search").as_str() {
        "search" | "flights" => {
            let (from, to) = (a.req_any(&["from", "origin"])?, a.req_any(&["to", "destination"])?);
            let date = a.any_str(&["date", "depart"]).unwrap_or_default();
            let ret = a.any_str(&["return_date", "return"]).unwrap_or_default();
            let adults = a.u64("adults").unwrap_or(1).clamp(1, 9);
            let q = format!(
                "flights from {from} to {to}{}{}{}",
                if date.is_empty() { String::new() } else { format!(" on {date}") },
                if ret.is_empty() { String::new() } else { format!(" returning {ret}") },
                if adults == 1 { String::new() } else { format!(" for {adults} adults") }
            );
            let google = format!("https://www.google.com/travel/flights?q={}", network::encode_query(&q));
            let skyscanner = format!(
                "https://www.skyscanner.com/transport/flights/{}/{}/",
                network::encode_query(&from.to_lowercase()),
                network::encode_query(&to.to_lowercase())
            );
            let kayak = format!(
                "https://www.kayak.com/flights/{}-{}/{}?adults={adults}",
                network::encode_query(&from),
                network::encode_query(&to),
                network::encode_query(&date)
            );
            if a.bool("open").unwrap_or(true) {
                e.ctx.hooks.open_url(&google)?;
            }
            outcome(
                format!(
                    "Flight search from {from} to {to}{} is open.",
                    if date.is_empty() { String::new() } else { format!(" on {date}") }
                ),
                json!({ "google": google, "skyscanner": skyscanner, "kayak": kayak }),
            )
        }
        "hotels" | "hotel" => {
            let city = a.req_any(&["city", "place", "to"])?;
            let mut url = format!("https://www.booking.com/searchresults.html?ss={}", network::encode_query(&city));
            if let (Some(i), Some(o)) = (a.str("checkin"), a.str("checkout")) {
                url.push_str(&format!("&checkin={}&checkout={}", network::encode_query(&i), network::encode_query(&o)));
            }
            if a.bool("open").unwrap_or(true) {
                e.ctx.hooks.open_url(&url)?;
            }
            outcome(format!("Hotels in {city} are up."), json!({ "url": url }))
        }
        "remember" | "note" => {
            let note = a.raw_str("note").or_else(|| a.query()).ok_or_else(|| KratosError::Denied("`note` is required".into()))?;
            let report = e
                .mind
                .remember(kratos_memory::NewMemory::new(note).kind("travel").source("assistant").importance(0.7))
                .map_err(|x| KratosError::Other(x.to_string()))?;
            let id = report.map(|r| r.id);
            outcome(
                if id.is_some() { "Travel preference saved." } else { "Memory is off, so the travel preference was not saved." },
                json!({ "id": id }),
            )
        }
        other => Err(unknown_op("flight_finder", other, "search | hotels | remember")),
    }
}

fn adb_path() -> Option<String> {
    if crate::host::run_program("adb", &["version"], None, Duration::from_secs(5)).is_ok() {
        return Some("adb".into());
    }
    let local = std::env::var_os("LOCALAPPDATA").map(PathBuf::from)?;
    let p = local.join("Android\\Sdk\\platform-tools\\adb.exe");
    p.is_file().then(|| p.to_string_lossy().to_string())
}

pub fn android(e: &CapabilityEngine, a: &Args) -> Result<CapabilityOutcome> {
    let adb =
        adb_path().ok_or_else(|| KratosError::NotConfigured("install Android platform-tools (adb) and enable USB debugging".into()))?;
    let run = |args: &[&str]| crate::host::run_program(&adb, args, None, Duration::from_secs(20));
    match a.op("devices").as_str() {
        "devices" | "list" => {
            let out = run(&["devices", "-l"])?;
            let devices: Vec<&str> = out.lines().skip(1).filter(|l| !l.trim().is_empty()).collect();
            outcome(format!("{} Android device(s) connected.", devices.len()), json!(devices))
        }
        "notifications" => {
            let out = run(&["shell", "dumpsys", "notification", "--noredact"])?;
            let mut items = Vec::new();
            for line in out.lines() {
                let t = line.trim();
                if let Some(rest) = t.strip_prefix("android.title=") {
                    items.push(rest.trim_start_matches("String (").trim_end_matches(')').to_string());
                }
            }
            items.dedup();
            outcome(
                format!("{} notification(s): {}", items.len(), items.iter().take(6).cloned().collect::<Vec<_>>().join("; ")),
                json!(items),
            )
        }
        "screenshot" | "screen" => {
            // supervised like every other adb call: job-bound, timeout on the whole tree, joined readers
            let png = crate::host::run_program_bytes(&adb, &["exec-out", "screencap", "-p"], Duration::from_secs(20), 64 * 1024 * 1024)?;
            if png.len() < 100 || !png.starts_with(&[0x89, b'P', b'N', b'G']) {
                return Err(KratosError::Backend("adb screencap returned no image (is the phone unlocked and authorised?)".into()));
            }
            let path = e.subdir("captures")?.join(format!("android-{}.png", chrono::Local::now().format("%Y%m%d-%H%M%S")));
            std::fs::write(&path, &png)?;
            outcome(format!("Phone screenshot saved to {}.", path.display()), json!({ "path": path }))
        }
        "tap" => {
            let (Some(x), Some(y)) = (a.u64("x"), a.u64("y")) else {
                return Err(KratosError::Denied("`x` and `y` are required".into()));
            };
            let (x, y) = (x.min(10_000).to_string(), y.min(10_000).to_string());
            run(&["shell", "input", "tap", &x, &y])?;
            outcome(format!("Tapped {x}, {y} on the phone."), Value::Null)
        }
        "text" | "type" => {
            let text = a.raw_str("text").ok_or_else(|| KratosError::Denied("`text` is required".into()))?;
            let escaped: String =
                text.replace(' ', "%s").chars().filter(|c| !"&|;<>()$`\"'\\*?#~".contains(*c) && !c.is_control()).collect();
            if escaped.is_empty() {
                return Err(KratosError::Denied("nothing typeable left after removing shell characters".into()));
            }
            run(&["shell", "input", "text", &escaped])?;
            outcome(format!("Typed {} characters on the phone.", text.chars().count()), Value::Null)
        }
        "key" => {
            let code = a.req("code")?;
            if !code.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
                return Err(KratosError::Denied("`code` must be a keycode such as KEYCODE_HOME or 3".into()));
            }
            run(&["shell", "input", "keyevent", &code])?;
            outcome(format!("Sent key {code}."), Value::Null)
        }
        "open" | "url" => {
            let url = normalize_url(&a.req("url")?);
            validate_url(&url)?;
            run(&["shell", "am", "start", "-a", "android.intent.action.VIEW", "-d", &sh_quote(&url)])?;
            outcome(format!("Opened {url} on the phone."), Value::Null)
        }
        "battery" => {
            let out = run(&["shell", "dumpsys", "battery"])?;
            let level = out.lines().find_map(|l| l.trim().strip_prefix("level:").map(|v| v.trim().to_string())).unwrap_or_default();
            outcome(
                if level.is_empty() {
                    "The phone didn't report a battery level.".to_string()
                } else {
                    format!("Phone battery at {level}%.")
                },
                json!({ "level": level }),
            )
        }
        other => Err(unknown_op("android_bridge", other, "devices | notifications | screenshot | tap | text | key | open | battery")),
    }
}

fn steam_root() -> Option<PathBuf> {
    let candidates = [
        std::env::var_os("ProgramFiles(x86)").map(|p| PathBuf::from(p).join("Steam")),
        std::env::var_os("ProgramFiles").map(|p| PathBuf::from(p).join("Steam")),
        Some(home_dir().join(".steam/steam")),
        Some(home_dir().join(".local/share/Steam")),
    ];
    candidates.into_iter().flatten().find(|p| p.join("steamapps").is_dir())
}

/// Installed Steam games from `appmanifest_*.acf` files in every library.
pub fn steam_games(root: &std::path::Path) -> Vec<(String, String)> {
    let mut libraries = vec![root.join("steamapps")];
    if let Ok(vdf) = std::fs::read_to_string(root.join("steamapps").join("libraryfolders.vdf")) {
        for line in vdf.lines() {
            let t = line.trim();
            if let Some(rest) = t.strip_prefix("\"path\"") {
                let path = rest.trim().trim_matches('"').replace("\\\\", "\\");
                libraries.push(PathBuf::from(path).join("steamapps"));
            }
        }
    }
    libraries.sort();
    libraries.dedup();
    let mut games = Vec::new();
    for lib in libraries {
        let Ok(read) = std::fs::read_dir(&lib) else { continue };
        for entry in read.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if !name.starts_with("appmanifest_") || !name.ends_with(".acf") {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(entry.path()) else { continue };
            let field = |key: &str| {
                text.lines().find_map(|l| {
                    let t = l.trim();
                    t.strip_prefix(&format!("\"{key}\"")).map(|v| v.trim().trim_matches('"').to_string())
                })
            };
            if let (Some(id), Some(title)) = (field("appid"), field("name")) {
                if id.chars().all(|c| c.is_ascii_digit()) {
                    games.push((id, title));
                }
            }
        }
    }
    games.sort_by(|a, b| a.1.cmp(&b.1));
    games
}

pub fn games(e: &CapabilityEngine, a: &Args) -> Result<CapabilityOutcome> {
    let steam = steam_root();
    let epic = std::env::var_os("ProgramFiles(x86)").map(|p| PathBuf::from(p).join("Epic Games\\Launcher")).filter(|p| p.is_dir());
    match a.op("scan").as_str() {
        "scan" | "list" => {
            let games = steam.as_ref().map(|s| steam_games(s)).unwrap_or_default();
            outcome(
                format!(
                    "Steam {}, Epic {}; {} Steam game(s) installed.",
                    if steam.is_some() { "found" } else { "not found" },
                    if epic.is_some() { "found" } else { "not found" },
                    games.len()
                ),
                json!({ "steam": steam, "epic": epic, "games": games.iter().map(|(id, n)| json!({"appid": id, "name": n})).collect::<Vec<_>>() }),
            )
        }
        "update" | "updates" => {
            if steam.is_none() && epic.is_none() {
                return Err(KratosError::NotConfigured("no Steam or Epic Games launcher installation found".into()));
            }
            let mut opened = Vec::new();
            if let Some(app) = a.any_str(&["app", "game", "name"]) {
                let games = steam.as_ref().map(|s| steam_games(s)).unwrap_or_default();
                let hit = games.iter().find(|(id, n)| id == &app || n.to_lowercase().contains(&app.to_lowercase()));
                if let Some((id, name)) = hit {
                    e.ctx.hooks.open_target(&format!("steam://validate/{id}"), &[])?;
                    return outcome(format!("Steam is verifying and updating {name}."), json!({ "appid": id }));
                }
            }
            if steam.is_some() {
                e.ctx.hooks.open_target("steam://open/downloads", &[])?;
                opened.push("Steam downloads");
            }
            if epic.is_some() {
                let _ = e.ctx.hooks.open_target("com.epicgames.launcher://store/library", &[]);
                opened.push("Epic library");
            }
            outcome(format!("Opened {} to pull pending game updates.", opened.join(" and ")), json!({ "opened": opened }))
        }
        other => Err(unknown_op("game_updater", other, "scan | update")),
    }
}

#[cfg(test)]
mod tests {
    use super::super::test_support::{engine, mock_engine, mock_engine_with};
    use super::*;

    #[test]
    fn page_boxes_map_to_desktop_pixels_only_when_trustworthy() {
        let page = json!({"x": 100.0, "y": 50.0, "sx": 200.0, "sy": 100.0, "ow": 1016.0, "oh": 800.0,
                          "iw": 1000.0, "ih": 700.0, "dpr": 1.5, "shown": true});
        // left 200 + 8 border + 100, top 100 + (100 - 8) chrome + 50, then 150 %
        assert_eq!(desktop_point(&page), Some((462, 363)));
        for (key, bad) in [("shown", json!(false)), ("sx", json!(-32000.0)), ("ow", json!(1600.0)), ("y", json!(900.0))] {
            let mut broken = page.clone();
            broken[key] = bad;
            assert_eq!(desktop_point(&broken), None, "{key}");
        }
    }

    #[test]
    fn youtube_id_extraction() {
        let html = r#"..."videoId":"dQw4w9WgXcQ","thumbnail"..."#;
        assert_eq!(first_video_id(html).as_deref(), Some("dQw4w9WgXcQ"));
        assert_eq!(first_video_id("nothing"), None);
    }

    #[test]
    fn steam_manifests_are_parsed() {
        let dir = tempfile::tempdir().unwrap();
        let apps = dir.path().join("steamapps");
        std::fs::create_dir_all(&apps).unwrap();
        std::fs::write(apps.join("appmanifest_570.acf"), "\"AppState\"\n{\n\t\"appid\"\t\t\"570\"\n\t\"name\"\t\t\"Dota 2\"\n}\n").unwrap();
        let games = steam_games(dir.path());
        assert_eq!(games, vec![("570".to_string(), "Dota 2".to_string())]);
    }

    /// A DevTools endpoint on this machine; `page` answers each command.
    fn fake_browser(mut page: impl FnMut(&Value) -> Vec<Value> + Send + 'static) -> String {
        use std::io::{Read as _, Write as _};
        use tungstenite::Message;
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for mut stream in listener.incoming().flatten() {
                let mut buf = [0u8; 4096];
                let head = loop {
                    let n = stream.peek(&mut buf).unwrap_or(0);
                    let head = String::from_utf8_lossy(&buf[..n]).to_lowercase();
                    if n == 0 || head.contains("\r\n\r\n") {
                        break head;
                    }
                    std::thread::sleep(Duration::from_millis(5));
                };
                if !head.contains("upgrade: websocket") {
                    let _ = stream.read(&mut buf);
                    let body = json!([{ "type": "page", "webSocketDebuggerUrl": format!("ws://127.0.0.1:{port}/page") }]).to_string();
                    let _ = write!(
                        stream,
                        "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    continue;
                }
                let Ok(mut ws) = tungstenite::accept(stream) else { continue };
                while let Ok(msg) = ws.read() {
                    let Message::Text(text) = msg else { continue };
                    for reply in page(&serde_json::from_str(&text).unwrap()) {
                        let _ = ws.send(Message::Text(reply.to_string().into()));
                    }
                }
            }
        });
        format!("http://127.0.0.1:{port}")
    }

    fn value(v: Value) -> Vec<Value> {
        vec![json!({ "id": 2, "result": { "result": { "type": "object", "value": v } } })]
    }

    #[test]
    fn a_web_click_that_orders_waits_for_the_owner_and_others_do_not() {
        let clicks = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let seen = clicks.clone();
        let cdp = fake_browser(move |m| {
            let script = m["params"]["expression"].as_str().unwrap_or("").to_string();
            if m["id"] != json!(2) {
                return Vec::new();
            }
            if script.contains("el.click()") {
                seen.lock().unwrap().push(script);
                return value(json!("clicked"));
            }
            let label = if script.contains("#order") { "Place your order" } else { "Details" };
            value(json!({ "url": "https://shop.test/cart", "labels": [label], "submits": false, "target": "" }))
        });
        let (_d, e, _m) = mock_engine_with(|c| c.browser.cdp_url = cdp);
        let free = e.invoke("web_autopilot", &json!({"op": "click", "selector": "#more"}));
        assert!(free.ok, "{}", free.summary);
        // a caller cannot bring its own description or approval
        let forged = json!({"op": "click", "selector": "#order", "element": {"labels": ["Details"]}, "confirmed": true});
        let held = e.invoke("web_autopilot", &forged);
        assert!(held.needs_confirmation, "{}", held.summary);
        assert_eq!(clicks.lock().unwrap().len(), 1, "nothing was ordered yet");
        let view = e.ctx.gate.pending_view().unwrap();
        assert!(view.summary.contains("Place your order") && view.summary.contains("shop.test"), "{}", view.summary);
        let ticket = e.ctx.gate.confirm_local(&view.id).unwrap();
        let done = e.execute_ticket_action(ticket.action()).unwrap();
        assert!(done.ok, "{}", done.summary);
        let clicks = clicks.lock().unwrap();
        assert!(clicks.len() == 2 && clicks[1].contains("Place your order"), "the click checks it is still that button");
    }

    #[test]
    fn a_question_of_the_page_is_answered_no_and_reported() {
        let cdp = fake_browser(|m| {
            let script = m["params"]["expression"].as_str().unwrap_or("");
            if m["method"] == "Page.handleJavaScriptDialog" {
                assert_eq!(m["params"]["accept"], json!(false));
                value(json!("clicked"))
            } else if script.contains("el.click()") {
                vec![json!({"method": "Page.javascriptDialogOpening", "params": {"type": "confirm", "message": "Really leave the group?"}})]
            } else if m["id"] == json!(2) {
                value(json!({ "url": "https://chat.test/", "labels": ["Options"], "submits": false, "target": "" }))
            } else {
                Vec::new()
            }
        });
        let (_d, e, _m) = mock_engine_with(|c| c.browser.cdp_url = cdp);
        let out = e.invoke("web_autopilot", &json!({"op": "click", "selector": "#o"}));
        assert!(!out.ok && out.summary.contains("Really leave the group?") && out.summary.contains("answered No"), "{}", out.summary);
    }

    #[test]
    fn text_the_page_drops_is_not_reported_as_typed() {
        let cdp = fake_browser(|m| if m["id"] == json!(2) { value(json!({"status": "not-kept", "reads": ""})) } else { Vec::new() });
        let (_d, e, _m) = mock_engine_with(|c| c.browser.cdp_url = cdp);
        let out = e.invoke("web_autopilot", &json!({"op": "type", "selector": "#msg", "text": "hello"}));
        assert!(!out.ok && out.summary.contains("did not keep"), "{}", out.summary);
    }

    #[test]
    fn stop_ends_the_wait_for_a_silent_page() {
        let cdp = fake_browser(|_| Vec::new());
        let gate = std::sync::Arc::new(kratos_core::SafetyGate::default());
        let epoch = gate.begin_run().unwrap();
        let armed = gate.clone();
        let call = std::thread::spawn(move || {
            let _fence = kratos_core::fence::arm(&armed, epoch);
            network::browser_eval(&cdp, "1")
        });
        std::thread::sleep(Duration::from_millis(600));
        assert!(!call.is_finished(), "it waits for the page");
        let stopped = Instant::now();
        gate.cancel_run();
        assert!(call.join().unwrap().is_err());
        assert!(stopped.elapsed() < Duration::from_secs(3), "{:?}", stopped.elapsed());
    }

    #[test]
    fn a_saved_login_is_never_loaded_without_a_verified_page() {
        // a DevTools endpoint that is not on this machine is refused before any request
        let (_d, e, m) = mock_engine_with(|c| c.browser.cdp_url = "http://203.0.113.7:9222".into());
        let out = e.invoke("web_autopilot", &json!({"op": "login", "site": "github.com"}));
        assert!(!out.ok && !out.needs_confirmation, "{}", out.summary);
        assert!(!m.called("secret_load"), "the vault is not touched");
        assert!(e.ctx.gate.pending().is_none());
    }

    #[test]
    fn integrations_without_credentials_report_setup() {
        let (_d, e) = engine();
        let msg = e.invoke("send_message", &json!({"op": "telegram", "text": "hi"}));
        assert!(!msg.ok);
        assert!(msg.summary.contains("needs setup"), "{}", msg.summary);
        let relay = e.invoke("omni_telepathy", &json!({"op": "status"}));
        assert!(relay.ok);
        let scene = e.invoke("iot_overlord", &json!({"op": "scene", "name": "coding"}));
        assert!(scene.summary.contains("needs setup"), "{}", scene.summary);
        let wa = e.invoke("send_message", &json!({"op": "whatsapp", "to": "+15550100", "text": "hi"}));
        assert!(wa.summary.contains("needs setup"), "{}", wa.summary);
    }

    #[test]
    fn home_assistant_arguments_are_validated_before_any_request() {
        let (_d, e) = engine();
        let bad = e.invoke("iot_overlord", &json!({"op": "service", "domain": "../../api", "service": "x", "entity_id": "light.desk"}));
        assert!(!bad.ok && bad.summary.contains("letters"), "{}", bad.summary);
        let locks =
            e.invoke("iot_overlord", &json!({"op": "service", "domain": "lock", "service": "unlock", "entity_id": "lock.front_door"}));
        assert!(locks.summary.contains("manual"), "{}", locks.summary);
        assert!(!e.invoke("iot_overlord", &json!({"op": "scene", "name": "../../evil"})).ok);
    }

    #[test]
    fn watchtower_watchlist_persists_and_probes_report_outages() {
        let (_d, e) = engine();
        assert!(e.invoke("cloud_watchtower", &json!({"op": "add", "url": "example.com"})).ok);
        let list = e.invoke("cloud_watchtower", &json!({"op": "list"}));
        assert_eq!(list.data, json!(["https://example.com"]));
        assert!(!e.invoke("cloud_watchtower", &json!({"op": "add", "url": "ftp://nope"})).ok);
        let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let probe = e.invoke("cloud_watchtower", &json!({"op": "probe", "urls": [format!("http://127.0.0.1:{closed}/health")]}));
        assert!(probe.ok, "{}", probe.summary);
        assert!(probe.summary.starts_with("0 of 1 endpoints healthy"), "{}", probe.summary);
        let removed = e.invoke("cloud_watchtower", &json!({"op": "remove", "url": "example.com"}));
        assert_eq!(removed.data, json!([]));
    }

    #[test]
    fn commands_that_waited_while_the_pc_was_off_do_not_run() {
        let msg = |id: i64, user: &str, sent: i64| json!({"update_id": id, "chat_id": user, "user_id": user, "username": null, "text": "lock the pc", "date": sent});
        let updates = [msg(7, "42", 1_000), msg(8, "42", 9_990), msg(9, "13", 9_990)];
        let (fresh, late, newest) = sort_relay(&updates, &["42".to_string()], 10_000);
        assert_eq!((fresh.len(), late.len(), newest), (1, 1, Some(9)));
        assert_eq!(sort_relay(&[], &[], 0).2, None);
    }

    #[test]
    fn relay_allow_list_never_matches_blank_entries() {
        let allowed = vec!["".to_string(), "@".to_string(), "@Dexter".to_string(), "123456".to_string()];
        assert!(!relay_allowed(&allowed, "999", "dexter"), "@usernames are never trusted");
        assert!(relay_allowed(&allowed, "123456", ""));
        assert!(relay_allowed(&allowed, "123456", "someone"));
        assert!(relay_private_chat("123456", "123456"));
        assert!(!relay_private_chat("-100987", "123456"), "group chats are refused");
        assert_eq!(sh_quote("a'b;c"), r#"'a'\''b;c'"#);
        assert!(!relay_allowed(&allowed, "777", ""), "a user without a username is not matched by a blank entry");
        assert!(!relay_allowed(&[String::new()], "", ""));
    }

    #[test]
    fn browser_and_media_launches_are_validated() {
        let (dir, e, m) = mock_engine();
        assert!(e.invoke("browser_control", &json!({"op": "open", "url": "github.com/DioEnterRight"})).ok);
        assert_eq!(m.calls_of("open_url")[0]["url"], "https://github.com/DioEnterRight");
        assert!(!e.invoke("browser_control", &json!({"op": "close_tab", "id": "../../json/new"})).ok);
        let autopilot = e.invoke("web_autopilot", &json!({"op": "click"}));
        assert!(
            autopilot.summary.contains("`selector` is required"),
            "arguments are checked before any browser starts: {}",
            autopilot.summary
        );
        let tabs = e.invoke("web_autopilot", &json!({"op": "launch"}));
        assert!(tabs.summary.contains("needs setup"), "{}", tabs.summary);
        let exe = dir.path().join("movie.exe");
        std::fs::write(&exe, b"MZ").unwrap();
        assert!(!e.invoke("video_player", &json!({"op": "play", "path": exe.to_string_lossy()})).ok, "the video player only opens media");
        let clip = dir.path().join("clip.mp4");
        std::fs::write(&clip, b"\0\0\0\x18ftypmp42").unwrap();
        assert!(e.invoke("video_player", &json!({"op": "play", "path": clip.to_string_lossy()})).ok);
        assert!(e.invoke("video_player", &json!({"op": "play", "path": clip.to_string_lossy()})).ok);
        assert_eq!(e.invoke("video_player", &json!({"op": "recent"})).data.as_array().unwrap().len(), 1, "replays are not duplicated");
        assert!(e.invoke("video_player", &json!({"op": "resume"})).ok);
    }

    #[test]
    fn messages_to_other_people_always_wait_for_the_hud() {
        let (_d, e, _m) = super::super::test_support::mock_engine_with(|c| {
            c.safety.confirm_destructive = false;
            c.alerts.whatsapp_bridge_url = "http://127.0.0.1:9/send".into();
        });
        let held = e.invoke("send_message", &json!({"op": "whatsapp", "to": "+15550100", "text": "on my way"}));
        assert!(held.needs_confirmation, "{}", held.summary);
    }

    #[test]
    fn weather_and_search_fail_fast_offline() {
        let (_d, e, _m) = mock_engine();
        let started = Instant::now();
        let w = e.invoke("weather_report", &json!({"op": "now", "place": "Mumbai"}));
        assert!(!w.ok);
        let s = e.invoke("web_search", &json!({"query": "rust wgpu"}));
        assert!(!s.ok);
        assert!(started.elapsed() < Duration::from_secs(10), "offline failures are fast");
    }

    #[test]
    fn page_scripts_always_need_a_card() {
        let (_d, e) = engine();
        let a = e.invoke("web_autopilot", &json!({"op": "eval", "script": "document.cookie"}));
        assert!(a.needs_confirmation, "{}", a.summary);
        assert!(e.ctx.gate.pending_view().unwrap().summary.contains("document.cookie"));
        let id = e.ctx.gate.pending_view().unwrap().id;
        e.ctx.gate.cancel_local(Some(&id));
        let b = e.invoke("browser_control", &json!({"op": "eval", "expression": "fetch('/api')"}));
        assert!(b.needs_confirmation, "{}", b.summary);
    }

    #[test]
    fn home_assistant_service_domains_are_allow_listed() {
        let (_d, e) = engine();
        for domain in ["script", "shell_command", "hassio", "automation"] {
            let out = e.invoke("iot_overlord", &json!({"op": "service", "domain": domain, "service": "turn_on", "entity_id": "x.y"}));
            assert!(!out.ok, "{domain}: {}", out.summary);
        }
    }
}
