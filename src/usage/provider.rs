use super::*;
use security_framework::{
    item::{ItemClass, ItemSearchOptions, SearchResult},
    os::macos::keychain::SecKeychain,
};
use sha2::{Digest, Sha256};
use std::{
    env,
    fs::{self, File},
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    time::{Duration, UNIX_EPOCH},
};

pub(super) fn account_key(p: Provider, id: Option<&str>) -> Option<String> {
    let clean = id?.trim();
    if clean.is_empty() || clean.chars().count() > 200 {
        return None;
    }
    let hash = Sha256::digest(format!(
        "ai-usage:account:v1:{}:{}",
        p.name(),
        clean.to_lowercase()
    ));
    Some(format!("{hash:x}")[..16].into())
}

fn number(v: &Value) -> Option<f64> {
    v.as_f64()
        .or_else(|| v.as_str()?.trim().parse().ok())
        .filter(|x| x.is_finite())
}

fn percent(v: &Value) -> Option<f64> {
    number(v).filter(|x| (0.0..=1000.0).contains(x))
}

fn valid(t: i64) -> Option<i64> {
    (946_684_800..=4_102_444_800).contains(&t).then_some(t)
}

pub(super) fn date(v: &Value) -> Option<i64> {
    if let Some(s) = v.as_str() {
        return valid(DateTime::parse_from_rfc3339(s).ok()?.timestamp());
    }
    let n = number(v)?;
    valid(if n > 10_000_000_000. { n / 1000. } else { n } as i64)
}

fn plan_name(v: &Value) -> Option<String> {
    let plan = v.as_str()?.trim();
    if plan.len() > 80 || plan.chars().any(char::is_control) {
        return None;
    }
    let mut chars = plan.chars();
    Some(chars.next()?.to_uppercase().to_string() + &chars.as_str().to_lowercase())
}

pub(super) fn claude_snapshot(v: &Value, plan: &Value, now: i64) -> Reply {
    if !v.is_object() {
        return Err(Failure::Invalid);
    }
    let windows: Vec<_> = [
        ("five_hour", 300, None),
        ("seven_day", 10080, None),
        ("seven_day_opus", 10080, Some("Opus")),
        ("seven_day_sonnet", 10080, Some("Sonnet")),
    ]
    .into_iter()
    .filter_map(|(key, minutes, model)| {
        let win = &v[key];
        Some(Window {
            used: percent(&win["utilization"])?,
            reset: date(&win["resets_at"]),
            minutes: Some(minutes),
            model,
        })
    })
    .collect();
    if windows.is_empty() {
        return Err(Failure::NoLimits);
    }
    Ok(Snapshot {
        windows,
        plan: plan_name(plan),
        fetched: now,
        logged: None,
        account_key: None,
    })
}

pub(super) fn codex_snapshot(v: &Value, now: i64, logged: Option<i64>) -> Reply {
    let (limits, keys, length, reset, after) = if logged.is_some() {
        (
            v,
            ["primary", "secondary"],
            "window_minutes",
            "resets_at",
            "resets_in_seconds",
        )
    } else {
        (
            &v["rate_limit"],
            ["primary_window", "secondary_window"],
            "limit_window_seconds",
            "reset_at",
            "reset_after_seconds",
        )
    };
    let mut windows: Vec<_> = keys
        .into_iter()
        .filter_map(|key| {
            let win = &limits[key];
            let minutes = number(&win[length])
                .map(|n| n as i64 / if logged.is_some() { 1 } else { 60 })
                .filter(|m| (1..=366 * 1440).contains(m));
            let reset = date(&win[reset]).or_else(|| {
                let seconds = number(&win[after]).filter(|s| (0.0..400. * 86400.).contains(s))?;
                valid(logged.unwrap_or(now) + seconds as i64)
            });
            Some(Window {
                used: percent(&win["used_percent"])?,
                reset,
                minutes,
                model: None,
            })
        })
        .collect();
    if windows.is_empty() {
        return Err(Failure::NoLimits);
    }
    windows.sort_by_key(|w| match w.kind() {
        "session_5h" => 0,
        "weekly" => 1,
        _ => 2,
    });
    Ok(Snapshot {
        windows,
        plan: plan_name(&v["plan_type"]),
        fetched: now,
        logged,
        account_key: None,
    })
}

// Only retain limit numbers. A cut UTF-8 sequence, partial write or corrupt
// line must never prevent the next event from being read.
pub(super) fn log_tail(bytes: &[u8], cut: bool, now: i64) -> Option<Snapshot> {
    bytes
        .split(|b| *b == b'\n')
        .skip(usize::from(cut))
        .filter_map(|line| {
            if !std::str::from_utf8(line).ok()?.contains("\"rate_limits\"") {
                return None;
            }
            let obj: Value = serde_json::from_slice(line).ok()?;
            let t = date(&obj["timestamp"])?;
            if t > now + 3600 {
                return None;
            }
            let limits = obj["payload"]
                .get("rate_limits")
                .unwrap_or(&obj["rate_limits"]);
            if limits["limit_id"].as_str().is_some_and(|id| id != "codex") {
                return None;
            }
            codex_snapshot(limits, now, Some(t)).ok()
        })
        .max_by_key(|s| s.logged)
}

pub(super) fn latest_logs(base: &Path, now: i64) -> Option<Snapshot> {
    let mut dirs = vec![base.to_owned()];
    let mut files = vec![];
    let mut visited = 0;
    'scan: while let Some(dir) = dirs.pop() {
        let Ok(items) = fs::read_dir(dir) else {
            continue;
        };
        for item in items.flatten() {
            visited += 1;
            if visited > 20_000 {
                break 'scan;
            }
            let name = item.file_name();
            let name = name.to_string_lossy();
            if name.starts_with('.') {
                continue;
            }
            let Ok(kind) = item.file_type() else { continue };
            if kind.is_dir() {
                dirs.push(item.path());
                continue;
            }
            if !kind.is_file() || !name.starts_with("rollout-") || !name.ends_with(".jsonl") {
                continue;
            }
            let Ok(mtime) = item.metadata().and_then(|m| m.modified()) else {
                continue;
            };
            let Ok(age) = mtime.duration_since(UNIX_EPOCH) else {
                continue;
            };
            if age.as_secs() as i64 >= now - 8 * 86400 {
                files.push((mtime, item.path()));
            }
        }
    }
    files.sort_unstable_by_key(|f| std::cmp::Reverse(f.0));
    const TAIL: u64 = 1_000_000;
    files
        .into_iter()
        .take(40)
        .filter_map(|(_, path)| {
            let mut f = File::open(path).ok()?;
            let offset = f.metadata().ok()?.len().saturating_sub(TAIL);
            f.seek(SeekFrom::Start(offset)).ok()?;
            let mut bytes = vec![];
            f.take(TAIL).read_to_end(&mut bytes).ok()?;
            log_tail(&bytes, offset > 0, now)
        })
        .max_by_key(|s| s.logged)
}

pub(super) fn retry_at(header: Option<&str>, now: i64) -> i64 {
    let value = header.unwrap_or_default().trim();
    let wait = match value.parse::<i64>() {
        Ok(seconds) if seconds >= 0 => seconds,
        Ok(_) => 300,
        Err(_) => DateTime::parse_from_rfc2822(value)
            .map(|time| time.timestamp() - now)
            .unwrap_or(300),
    };
    now + wait.clamp(30, 3600)
}

pub(super) fn check_status(status: u16, header: Option<&str>, now: i64) -> Result<(), Failure> {
    match status {
        200 => Ok(()),
        401 | 403 => Err(Failure::Expired),
        429 => Err(Failure::Limited(retry_at(header, now))),
        _ => Err(Failure::Server(status)),
    }
}

// A token only goes to the provider's fixed HTTPS endpoint, never a redirect.
// Never include transport errors, response bodies or credentials in status.
fn request(p: Provider, token: &str, account: Option<&str>) -> Result<Value, Failure> {
    let config = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(20)))
        .max_redirects(0)
        .http_status_as_error(false)
        .build();
    let agent = ureq::Agent::new_with_config(config);
    let request = match p {
        Claude => agent
            .get("https://api.anthropic.com/api/oauth/usage")
            .header("anthropic-beta", "oauth-2025-04-20")
            .header("User-Agent", "AIUsage"),
        Codex => {
            let req = agent
                .get("https://chatgpt.com/backend-api/wham/usage")
                .header("User-Agent", "codex_cli_rs");
            if let Some(id) = account {
                req.header("ChatGPT-Account-Id", id)
            } else {
                req
            }
        }
    };
    let mut response = request
        .header("Accept", "application/json")
        .header("Authorization", format!("Bearer {token}"))
        .call()
        .map_err(|_| Failure::Offline)?;
    let header = response
        .headers()
        .get("retry-after")
        .and_then(|s| s.to_str().ok());
    check_status(response.status().as_u16(), header, Utc::now().timestamp())?;
    let bytes = response
        .body_mut()
        .with_config()
        .limit(1_000_000)
        .read_to_vec()
        .map_err(|_| Failure::Offline)?;
    serde_json::from_slice(&bytes).map_err(|_| Failure::Invalid)
}

fn read_json(file: &Path, limit: u64) -> Result<Value, Failure> {
    let f = File::open(file).map_err(|_| Failure::Missing)?;
    let meta = f.metadata().map_err(|_| Failure::Invalid)?;
    if !meta.is_file() || meta.len() >= limit {
        return Err(Failure::Invalid);
    }
    let mut bytes = vec![];
    f.take(limit)
        .read_to_end(&mut bytes)
        .map_err(|_| Failure::Invalid)?;
    serde_json::from_slice(&bytes).map_err(|_| Failure::Invalid)
}

fn claude_login(home: &Path, manual: bool, active: &Weak<()>) -> Result<Value, Failure> {
    // SecKeychain's interaction preference is process-wide. Serialize just
    // this query and restore the previous setting before leaving the scope.
    let result = {
        let _lock = crate::lock(&KEYCHAIN_LOCK);
        if active.strong_count() == 0 {
            return Err(Failure::Timeout);
        }
        let _silent =
            if !manual && SecKeychain::user_interaction_allowed().map_err(|_| Failure::Approval)? {
                Some(SecKeychain::disable_user_interaction().map_err(|_| Failure::Approval)?)
            } else {
                None
            };
        ItemSearchOptions::new()
            .class(ItemClass::generic_password())
            .service("Claude Code-credentials")
            .limit(1)
            .load_data(true)
            .search()
    };
    match result {
        Ok(items) => match items.first() {
            Some(SearchResult::Data(bytes)) => {
                serde_json::from_slice(bytes).map_err(|_| Failure::Invalid)
            }
            _ => Err(Failure::Invalid),
        },
        // errSecItemNotFound. Denied access must never select an old file login.
        Err(e) if e.code() == -25300 => {
            read_json(&home.join(".claude/.credentials.json"), 1_000_000)
        }
        Err(_) => Err(Failure::Approval),
    }
}

fn env_dir(name: &str) -> Option<PathBuf> {
    env::var_os(name)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
}

// Re-read the CLI login on every check. No refresh-token exchange and no
// persistent token cache that could outlive a logout or account change.
pub(super) fn fetch_claude(
    mut read: impl FnMut() -> Result<Value, Failure>,
    mut send: impl FnMut(&str) -> Result<Value, Failure>,
    now: impl Fn() -> i64,
) -> Reply {
    let mut previous = None;
    for _ in 0..2 {
        let credentials = read()?;
        let oauth = &credentials["claudeAiOauth"];
        let token = oauth["accessToken"]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or(Failure::Invalid)?;
        if date(&oauth["expiresAt"]).is_some_and(|exp| exp < now())
            || previous.as_deref() == Some(token)
        {
            continue;
        }
        match send(token) {
            Err(Failure::Expired) => previous = Some(token.to_owned()),
            other => return claude_snapshot(&other?, &oauth["subscriptionType"], now()),
        }
    }
    Err(Failure::Expired)
}

pub(super) fn fetch_codex(
    auth: Result<Value, Failure>,
    send: impl FnOnce(&str, Option<&str>) -> Result<Value, Failure>,
    logs: impl FnOnce() -> Option<Snapshot>,
) -> Reply {
    let mut account = None;
    let live = match &auth {
        Err(e) => Err(*e),
        Ok(data) => {
            let tokens = &data["tokens"];
            account = tokens["account_id"].as_str();
            tokens["access_token"]
                .as_str()
                .filter(|s| !s.is_empty())
                .ok_or(Failure::NoLimits)
                .and_then(|token| send(token, account))
                .and_then(|v| codex_snapshot(&v, Utc::now().timestamp(), None))
        }
    };
    let mut snap = match live {
        Ok(s) => s,
        Err(e @ Failure::Limited(_)) => return Err(e),
        Err(e) => logs().ok_or(e)?,
    };
    snap.account_key = account_key(Codex, account);
    Ok(snap)
}

pub(super) fn fetch(p: Provider, manual: bool, active: Weak<()>) -> Reply {
    if active.strong_count() == 0 {
        return Err(Failure::Timeout);
    }
    let home = env_dir("HOME").ok_or(Failure::Missing)?;
    let send = |token: &str, account: Option<&str>| {
        if active.strong_count() == 0 {
            return Err(Failure::Timeout);
        }
        request(p, token, account)
    };
    match p {
        Claude => {
            let mut snap = fetch_claude(
                || claude_login(&home, manual, &active),
                |token| send(token, None),
                || Utc::now().timestamp(),
            )?;
            let config = env_dir("CLAUDE_CONFIG_DIR")
                .unwrap_or(home)
                .join(".claude.json");
            if let Ok(v) = read_json(&config, 50_000_000) {
                snap.account_key = account_key(p, v["oauthAccount"]["organizationUuid"].as_str());
            }
            Ok(snap)
        }
        Codex => {
            let dir = env_dir("CODEX_HOME").unwrap_or_else(|| home.join(".codex"));
            fetch_codex(read_json(&dir.join("auth.json"), 1_000_000), send, || {
                if active.strong_count() == 0 {
                    return None;
                }
                latest_logs(&dir.join("sessions"), Utc::now().timestamp())
            })
        }
    }
}

pub(super) fn sample(p: Provider, now: i64) -> Reply {
    match p {
        Claude => claude_snapshot(
            &json!({
                "five_hour":{"utilization":28,"resets_at":now+9300},
                "seven_day":{"utilization":42,"resets_at":now+285000},
                "seven_day_opus":{"utilization":18,"resets_at":now+285000},
                "seven_day_sonnet":{"utilization":9,"resets_at":now+285000}
            }),
            &json!("max"),
            now,
        ),
        Codex => codex_snapshot(
            &json!({"plan_type":"pro","rate_limit":{
                "primary_window":{"used_percent":12,"limit_window_seconds":18000,"reset_after_seconds":11900},
                "secondary_window":{"used_percent":35,"limit_window_seconds":604800,"reset_after_seconds":398000}
            }}),
            now,
            None,
        ),
    }
}
