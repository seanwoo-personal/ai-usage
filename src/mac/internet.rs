//! Opt-in, per-interface reachability. No requests on the sampling thread.
use chrono::{SecondsFormat, Utc};
use serde_json::{json, Value};
use std::{
    process::{Command, Stdio},
    sync::mpsc::{self, Receiver},
    thread,
    time::{Duration, Instant},
};

#[derive(Default)]
pub(super) struct Probe {
    enabled: bool,
    last: Option<Instant>,
    pending: Option<Receiver<Value>>,
    base: Value,
    result: Value,
}
impl Probe {
    pub(super) fn set_enabled(&mut self, enabled: bool) {
        if enabled != self.enabled {
            *self = Self {
                enabled,
                ..Default::default()
            };
        }
    }
    pub(super) fn update(&mut self, internet: &mut Value, now: Instant) {
        if !self.enabled {
            return;
        }
        if self.base != *internet {
            self.base = internet.clone();
            self.result = Value::Null;
            self.pending = None;
            self.last = None;
        }
        if let Some(rx) = &self.pending {
            match rx.try_recv() {
                Ok(v) => {
                    self.result = v;
                    self.pending = None;
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.pending = None;
                }
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }
        if self.pending.is_none()
            && self
                .last
                .is_none_or(|t| now.duration_since(t).as_secs() >= 60)
        {
            let (tx, rx) = mpsc::channel();
            self.last = Some(now);
            self.pending = Some(rx);
            let mut snapshot = self.base.clone();
            thread::spawn(move || {
                check(&mut snapshot, measure);
                let _ = tx.send(snapshot);
            });
        }
        if self.result.is_object() {
            *internet = self.result.clone();
        }
        internet["check_enabled"] = true.into();
    }
}

fn classify(output: &str) -> (&'static str, Option<f64>) {
    let Some((body, metrics)) = output.rsplit_once('\n') else {
        return ("no_internet", None);
    };
    let Some((status, seconds)) = metrics.split_once(' ') else {
        return ("no_internet", None);
    };
    let Some(ms) = seconds
        .parse::<f64>()
        .ok()
        .map(|s| s * 1000.)
        .filter(|x| x.is_finite() && *x >= 0.)
    else {
        return ("no_internet", None);
    };
    if status == "000" {
        ("no_internet", None)
    } else if status == "200" && body.contains("<BODY>Success</BODY>") {
        ("ok", Some(super::rounded(ms)))
    } else {
        ("captive_portal", None)
    }
}

fn measure(iface: &str) -> (&'static str, Option<f64>) {
    // -q first disables .curlrc. No redirects, proxy, cookies, or inherited credentials.
    let output = super::run(
        Command::new("/usr/bin/curl")
            .env_clear()
            .args([
                "-q",
                "--silent",
                "--interface",
                &format!("if!{iface}"),
                "--noproxy",
                "*",
                "--max-time",
                "6",
                "--max-filesize",
                "4096",
                "--user-agent",
                "AIUsage",
                "--write-out",
                "\n%{response_code} %{time_connect}",
                "http://captive.apple.com/hotspot-detect.html",
            ])
            .stdout(Stdio::piped())
            .stderr(Stdio::null()),
        // curl's own --max-time is the normal limit. This one covers a hung DNS or kernel call.
        Duration::from_secs(10),
    );
    match output {
        Some(o) if o.status.success() => classify(&String::from_utf8_lossy(&o.stdout)),
        _ => ("no_internet", None),
    }
}

fn check(status: &mut Value, probe: fn(&str) -> (&'static str, Option<f64>)) {
    let Some(items) = status["connections"].as_array_mut() else {
        return;
    };
    let mut ok = false;
    let mut primary_failed = false;
    let mut warning = false;
    thread::scope(|scope| {
        let mut jobs = vec![];
        for c in items.iter_mut().filter(|c| c["connected"] == true) {
            let name = c["interface"].as_str().unwrap_or("").to_string();
            jobs.push((c, scope.spawn(move || probe(&name))));
        }
        for (c, job) in jobs {
            let (state, latency) = job.join().unwrap_or(("no_internet", None));
            let level = match state {
                "no_internet" => "critical",
                "captive_portal" => "warning",
                _ if latency.is_some_and(|x| x >= 500.) => "warning",
                _ => "normal",
            };
            c["internet"] = state.into();
            c["level"] = level.into();
            if let Some(ms) = latency {
                c["latency_ms"] = json!(ms);
            }
            c["checked_at"] = Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true).into();
            ok |= state == "ok";
            primary_failed |= c["is_primary"] == true && state != "ok";
            warning |= level != "normal";
        }
    });
    let (state, level) = if !ok {
        ("offline", "critical")
    } else if primary_failed {
        ("degraded", "warning")
    } else if warning {
        ("ok", "warning")
    } else {
        ("ok", "normal")
    };
    status["state"] = state.into();
    status["level"] = level.into();
    status["check_enabled"] = true.into();
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn fake_connections() {
        assert_eq!(
            classify("<BODY>Success</BODY>\n200 0.123456"),
            ("ok", Some(123.5))
        );
        assert_eq!(classify("login\n302 0.1"), ("captive_portal", None));
        assert_eq!(classify("garbage"), ("no_internet", None));
        let mut v = json!({"connections":[{"connected":true,"interface":"a","is_primary":true},{"connected":true,"interface":"b"},{"connected":false}]});
        check(&mut v, |i| {
            if i == "a" {
                ("no_internet", None)
            } else {
                ("ok", Some(1.))
            }
        });
        assert_eq!(v["state"], "degraded");
        assert_eq!(v["level"], "warning");
        assert_eq!(v["connections"][0]["level"], "critical");
        assert!(v["connections"][2]["checked_at"].is_null());
        check(&mut v, |_| ("captive_portal", None));
        assert_eq!(v["state"], "offline");
        check(&mut v, |_| ("ok", Some(500.)));
        assert_eq!(v["state"], "ok");
        assert_eq!(v["level"], "warning");
    }
}
