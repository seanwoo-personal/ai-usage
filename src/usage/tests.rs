// No user defaults, real credentials, network, or wall-clock delays.
use super::{provider::*, *};
const NOW: i64 = 1_800_000_000;
type Call = (bool, Weak<()>, mpsc::Sender<Reply>);

fn tick(u: &mut Usage, seconds: i64, calls: &mut Vec<Call>) -> Value {
    u.tick_at(NOW + seconds, |_, manual, active, tx| {
        calls.push((manual, active, tx))
    })
}

fn connected() -> (Usage, Vec<Call>) {
    let mut u = Usage::new(false);
    u.enable("claude", true);
    let mut calls = Vec::new();
    tick(&mut u, 0, &mut calls);
    (u, calls)
}

#[test]
fn fake_status_round_trip() {
    let mut u = Usage::new(true);
    let rows = u.tick();
    assert_eq!(rows[0]["provider"], "claude");
    assert_eq!(rows[1]["provider"], "codex");
    assert_eq!(rows[0]["windows"][0]["kind"], "session_5h");
    assert_eq!(rows[0]["windows"][0]["remaining_percent"], 72.);
    assert_eq!(rows[0]["windows"][2]["label"], "주간 · Opus");
    assert_eq!(rows[1]["windows"][1]["window_minutes"], 10080);
    assert!(date(&rows[1]["fetched_at"]).is_some());
    u.set_korean(false);
    u.enable("claude", false);
    assert_eq!(u.tick()[0]["windows"][0]["label"], "5-hour session");
    u.enable("codex", false);
    u.refresh();
    assert_eq!(u.tick(), json!([]));
}

#[test]
fn disconnect_invalidates_queued_success_and_old_failure() {
    let (mut u, mut calls) = connected();
    u.refresh();
    u.refresh_if_stale();
    tick(&mut u, 1, &mut calls);
    assert_eq!(calls.len(), 1);
    calls[0].2.send(sample(Claude, NOW)).unwrap();
    u.enable("claude", false);
    u.refresh();
    assert_eq!(tick(&mut u, 2, &mut calls), json!([]));
    u.enable("claude", true);
    assert_eq!(tick(&mut u, 3, &mut calls)[0]["windows"], json!([]));
    u.enable("claude", false);
    u.enable("claude", true);
    tick(&mut u, 4, &mut calls);
    assert_eq!(calls[1].1.strong_count(), 0);
    assert!(calls[1].2.send(Err(Failure::Offline)).is_err());
    calls[2].2.send(sample(Claude, NOW + 4)).unwrap();
    let row = &tick(&mut u, 4, &mut calls)[0];
    assert_eq!(row["fetched_at"], iso(NOW + 4));
    assert!(row.get("error").is_none());
}

#[test]
fn timeout_and_keychain_manual_retry_ignore_superseded_requests() {
    let (mut u, mut calls) = connected();
    tick(&mut u, 45, &mut calls);
    assert_eq!(u.entries[0].1.error, Some(Failure::Timeout));
    u.refresh();
    tick(&mut u, 46, &mut calls);
    assert!(calls[0].2.send(sample(Claude, NOW)).is_err());
    calls[1].2.send(Err(Failure::Approval)).unwrap();
    tick(&mut u, 47, &mut calls);
    tick(&mut u, 227, &mut calls);
    assert!(!calls[2].0);
    u.refresh();
    tick(&mut u, 228, &mut calls);
    assert!(calls[3].0);
    assert!(calls[2].2.send(Err(Failure::Approval)).is_err());
}

#[test]
fn offline_keeps_previous_snapshot_and_retries() {
    let (mut u, mut calls) = connected();
    calls[0].2.send(sample(Claude, NOW)).unwrap();
    tick(&mut u, 0, &mut calls);
    u.refresh();
    tick(&mut u, 1, &mut calls);
    calls[1].2.send(Err(Failure::Offline)).unwrap();
    let row = &tick(&mut u, 2, &mut calls)[0];
    assert_eq!(row["windows"][0]["used_percent"], 28.);
    assert!(row["error"].is_string());
    tick(&mut u, 61, &mut calls);
    assert_eq!(calls.len(), 2);
    tick(&mut u, 62, &mut calls);
    assert!(!calls[2].0);
    calls[2].2.send(Err(Failure::Server(503))).unwrap();
    tick(&mut u, 63, &mut calls);
    u.refresh();
    tick(&mut u, 64, &mut calls);
    assert!(calls[3].0);
    calls[3].2.send(sample(Claude, NOW + 64)).unwrap();
    assert!(tick(&mut u, 64, &mut calls)[0].get("error").is_none());
}

#[test]
fn retry_after_is_bounded_and_survives_reconnection() {
    for (header, expected) in [
        (None, 300),
        (Some("soon"), 300),
        (Some("-1"), 300),
        (Some(" 120 "), 120),
        (Some("0"), 30),
        (Some("9999999999"), 3600),
    ] {
        assert_eq!(retry_at(header, NOW), NOW + expected);
    }
    let base = DateTime::parse_from_rfc2822("Fri, 15 Jan 2027 08:05:00 GMT")
        .unwrap()
        .timestamp();
    assert_eq!(
        retry_at(Some("Fri, 15 Jan 2027 08:07:00 GMT"), base),
        base + 120
    );
    let (mut u, mut calls) = connected();
    calls[0]
        .2
        .send(Err(check_status(429, None, NOW).unwrap_err()))
        .unwrap();
    tick(&mut u, 0, &mut calls);
    u.refresh();
    tick(&mut u, 1, &mut calls);
    u.enable("claude", false);
    u.enable("claude", true);
    u.refresh_if_stale();
    u.set_refresh_minutes(1);
    tick(&mut u, 299, &mut calls);
    assert_eq!(calls.len(), 1);
    tick(&mut u, 300, &mut calls);
    tick(&mut u, 300, &mut calls);
    assert_eq!(calls.len(), 2);
    assert!(!calls[1].0);
}

#[test]
fn malformed_values_and_reset() {
    for bad in [
        json!(true),
        json!("NaN"),
        json!("1e999"),
        json!(-1),
        json!(1001),
    ] {
        assert!(matches!(
            claude_snapshot(&json!({"five_hour":{"utilization":bad}}), &Value::Null, NOW),
            Err(Failure::NoLimits)
        ));
    }
    assert_eq!(date(&json!(NOW * 1000)), Some(NOW));
    assert_eq!(date(&json!("2027-01-15T08:00:00.123456Z")), Some(NOW));
    assert_eq!(date(&json!(1e99)), None);
    let snap=codex_snapshot(&json!({"rate_limit":{
      "primary_window":{"limit_window_seconds":604800,"used_percent":" 123.46 ","reset_at":NOW+1},
      "secondary_window":{"limit_window_seconds":18000,"used_percent":10,"reset_after_seconds":20}
    }}),NOW,None).unwrap();
    assert_eq!(snap.windows[0].kind(), "session_5h");
    assert_eq!(snap.windows[0].reset, Some(NOW + 20));
    let w = &snap.windows[1];
    assert_eq!(w.status(NOW, true)["used_percent"], 123.5);
    assert_eq!(w.status(NOW, true)["remaining_percent"], 0.);
    assert_eq!(w.status(NOW + 1, true)["remaining_percent"], 100.);
    assert!(w.status(NOW + 1, true).get("resets_at").is_none());
}

#[test]
fn credentials_are_read_only_and_old_tokens_never_reused() {
    let login = |token: &str| json!({"claudeAiOauth":{"accessToken":token,"refreshToken":"not-used","expiresAt":NOW+60}});
    let mut sessions = [login("A"), login("B")].into_iter();
    let mut attempts = vec![];
    fetch_claude(
        || Ok(sessions.next().unwrap()),
        |token| {
            attempts.push(token.to_owned());
            if token == "A" {
                return Err(Failure::Expired);
            }
            Ok(json!({"seven_day":{"utilization":80}}))
        },
        || NOW,
    )
    .unwrap();
    assert_eq!(attempts, ["A", "B"]);
    let mut reads = 0;
    let result = fetch_claude(
        || {
            reads += 1;
            if reads == 1 {
                Ok(login("A"))
            } else {
                Err(Failure::Approval)
            }
        },
        |_| Err(Failure::Expired),
        || NOW,
    );
    assert!(matches!(result, Err(Failure::Approval)));
    let mut expired = login("C");
    expired["claudeAiOauth"]["expiresAt"] = json!(NOW - 10);
    assert!(matches!(
        fetch_claude(
            || Ok(expired.clone()),
            |_| panic!("expired credential was used"),
            || NOW
        ),
        Err(Failure::Expired)
    ));
}

fn event(time: i64, used: i64) -> String {
    json!({"timestamp":time,"message":"private sample","payload":{"rate_limits":{"limit_id":"codex","primary":{"used_percent":used,"window_minutes":300,"resets_in_seconds":120}}}}).to_string()
}

#[test]
fn codex_logs_tolerate_truncated_utf8_and_choose_event_time() {
    let text = format!(
        "한글\r\n{{oops}}\n{}\r\n{}\n{}\n{}",
        event(NOW + 4000, 99),
        event(NOW, 90).replace("codex", "other"),
        event(NOW - 3, 37),
        event(NOW - 10, 10)
    );
    let s = log_tail(&text.as_bytes()[1..], true, NOW).unwrap();
    assert_eq!(s.logged, Some(NOW - 3));
    assert_eq!(s.windows[0].used, 37.);
    assert_eq!(s.windows[0].reset, Some(NOW + 117));
    assert!(log_tail(
        b"{\"rate_limits\":{\"primary\":{\"used_percent\":5}}}",
        false,
        NOW
    )
    .is_none());
}

#[test]
fn codex_no_fallback_on_429_and_no_secrets_in_status() {
    let auth = json!({"tokens":{"access_token":"fake-access","account_id":"private-id"}});
    let result = fetch_codex(
        Ok(auth.clone()),
        |_, _| Err(Failure::Limited(NOW + 60)),
        || panic!("429 must not fall back to logs"),
    );
    assert!(matches!(result, Err(Failure::Limited(_))));
    let s = fetch_codex(
        Ok(auth),
        |token, id| {
            assert_eq!(token, "fake-access");
            assert_eq!(id, Some("private-id"));
            Err(Failure::Offline)
        },
        || log_tail(event(NOW, 42).as_bytes(), false, NOW),
    )
    .unwrap();
    let item = Entry {
        last: Some(s),
        ..Entry::default()
    }
    .status(Codex, NOW, true);
    assert_eq!(item["log_at"], iso(NOW));
    assert_eq!(item["account_key"].as_str().unwrap().len(), 16);
    for secret in ["fake-access", "private-id", "private sample"] {
        assert!(!item.to_string().contains(secret));
    }
    let org = " 3F2A9C1E-7B4D-4E8A-9C2B-1D5E6F7A8B9C\n";
    assert_eq!(
        account_key(Claude, Some(org)).as_deref(),
        Some("ab1ed2f992c42d65")
    );
    assert_ne!(
        account_key(Codex, Some(org)),
        account_key(Claude, Some(org))
    );
    assert!(account_key(Codex, Some(&"x".repeat(201))).is_none());
}

#[test]
fn fake_connection_changes_and_injected_errors_never_use_webkit() {
    let mut u = Usage::new(true);
    u.enable_web("claude");
    assert_eq!(u.connection("claude"), "web");
    assert_eq!(u.tick()[0]["connection"], "web");
    u.fake_failure(false);
    assert!(u.tick()[0]["error"].is_string());
    u.refresh();
    assert!(u.tick()[0].get("error").is_none());
    u.fake_failure(true);
    u.enable("claude", false);
    assert_eq!(u.connection("claude"), "none");
    u.enable("claude", true);
    u.refresh();
    let row = &u.tick()[0];
    assert_eq!(row["connection"], "cli");
    assert!(row["error"].is_string());
    assert_eq!(row["windows"], json!([]));
}

#[test]
fn codex_resumed_log_in_old_folder_and_partial_tail() {
    use std::{
        env, fs,
        time::{Duration, UNIX_EPOCH},
    };
    let base = env::temp_dir().join(format!(
        "ai_usage_test_logs_{}_{}",
        std::process::id(),
        Utc::now().timestamp_micros()
    ));
    fs::create_dir(&base).unwrap();
    let old = base.join("2001/01/01");
    fs::create_dir_all(&old).unwrap();
    let write = |file: &std::path::Path, body: String, at: i64| {
        fs::write(file, body).unwrap();
        fs::File::open(file)
            .unwrap()
            .set_modified(UNIX_EPOCH + Duration::from_secs(at as u64))
            .unwrap();
    };
    let mut text = "한".repeat(334_000);
    text.push_str(&format!("\r\n{}\r\n{{", event(NOW - 20, 76)));
    write(&old.join("rollout-resumed.jsonl"), text, NOW - 10);
    write(&base.join("rollout-recent.jsonl"), event(NOW - 90, 15), NOW);
    write(
        &base.join("rollout-old.jsonl"),
        event(NOW, 33),
        NOW - 9 * 86400,
    );
    write(&base.join("other.jsonl"), event(NOW, 2), NOW);
    let result = latest_logs(&base, NOW);
    fs::remove_dir_all(&base).unwrap();
    let s = result.unwrap();
    assert_eq!(s.logged, Some(NOW - 20));
    assert_eq!(s.windows[0].used, 76.);
}

#[test]
fn shuffled_triggers_keep_one_request_and_only_current_generation() {
    for seed in 1..=150u64 {
        let (mut u, mut calls) = connected();
        let mut state = seed;
        let mut latest = None;
        for step in 1..=30 {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            match state % 7 {
                0 => u.refresh(),
                1 => u.refresh_if_stale(),
                2 => {
                    u.enable("claude", false);
                    latest = None;
                }
                3 => u.enable("claude", true),
                4 | 5 => {
                    let i = state as usize % calls.len();
                    if calls[i].2.send(sample(Claude, NOW + step)).is_ok() {
                        latest = Some(iso(NOW + step));
                    }
                }
                _ => {
                    let _ = calls.last().unwrap().2.send(Err(Failure::Offline));
                }
            }
            let rows = tick(&mut u, step, &mut calls);
            assert!(calls.iter().filter(|c| c.1.strong_count() > 0).count() <= 1);
            if u.connection("claude") == "none" {
                assert_eq!(rows, json!([]));
            } else {
                assert_eq!(rows[0]["fetched_at"].as_str(), latest.as_deref());
            }
        }
    }
}
