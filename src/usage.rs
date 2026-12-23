//! The main thread polls one reply channel per connected provider. Dropping that
//! channel also drops the generation, so an old reply cannot update a new login.
use chrono::{DateTime, Local, SecondsFormat, Utc};
use serde_json::{json, Value};
use std::sync::{mpsc, Arc, Weak};

pub(crate) static KEYCHAIN_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
mod provider;
#[cfg(test)]
mod tests;
mod web;
/// The web login window's layout, for screenshots (`provider`: "claude" or "codex").
pub fn preview_login(provider: &str, ko: bool) -> objc2::rc::Retained<objc2_app_kit::NSWindow> {
    web::preview_window(if provider == "codex" { Codex } else { Claude }, ko)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Provider {
    Claude,
    Codex,
}
use Provider::*;

impl Provider {
    fn name(self) -> &'static str {
        match self {
            Claude => "claude",
            Codex => "codex",
        }
    }
}

fn iso(timestamp: i64) -> String {
    DateTime::from_timestamp(timestamp, 0)
        .unwrap_or_default()
        .to_rfc3339_opts(SecondsFormat::Secs, true)
}

struct Window {
    used: f64,
    reset: Option<i64>,
    minutes: Option<i64>,
    model: Option<&'static str>,
}

impl Window {
    fn kind(&self) -> &'static str {
        match (self.minutes, self.model) {
            (_, Some(_)) => "weekly_model",
            (Some(240..=360), _) => "session_5h",
            (Some(9000..=11000), _) => "weekly",
            _ => "other",
        }
    }

    fn status(&self, now: i64, ko: bool) -> Value {
        let label = match (self.kind(), ko) {
            ("session_5h", true) => "5시간 세션".into(),
            ("session_5h", false) => "5-hour session".into(),
            ("weekly", true) => "주간 (7일)".into(),
            ("weekly", false) => "Weekly (7 days)".into(),
            ("weekly_model", _) => format!(
                "{} · {}",
                if ko { "주간" } else { "Weekly" },
                self.model.unwrap_or_default()
            ),
            _ => match (self.minutes.unwrap_or_default() / 60, ko) {
                (0, true) => "사용 한도".into(),
                (0, false) => "Usage limit".into(),
                (h, true) => format!("{h}시간 한도"),
                (h, false) => format!("{h}-hour limit"),
            },
        };
        let used = if self.reset.is_some_and(|r| r <= now) {
            0.0
        } else {
            self.used
        };
        let round = |v: f64| (v * 10.).round() / 10.;
        let mut item = json!({"kind":self.kind(), "label":label, "used_percent":round(used),
                              "remaining_percent":round((100.-used).max(0.))});
        if let Some(t) = self.reset.filter(|t| *t > now) {
            item["resets_at"] = iso(t).into();
        }
        if let Some(m) = self.minutes {
            item["window_minutes"] = m.into();
        }
        item
    }
}

struct Snapshot {
    windows: Vec<Window>,
    fetched: i64,
    logged: Option<i64>,
    plan: Option<String>,
    account_key: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Failure {
    Offline,
    Timeout,
    Server(u16),
    Limited(i64),
    Approval,
    Missing,
    Expired,
    Invalid,
    NoLimits,
    Login,
}
impl Failure {
    fn message(self, p: Provider, ko: bool) -> String {
        use Failure::*;
        let cli = if p == Claude {
            "Claude Code"
        } else {
            "Codex CLI"
        };
        match self {
            Login if ko => "웹 로그인이 만료됐습니다. 설정에서 다시 로그인해 주세요.".into(),
            Login => "Web login expired. Please sign in again in Settings.".into(),
            Offline if ko => "인터넷 연결을 확인해 주세요. 1분 후 다시 조회합니다.".into(),
            Offline => "Check your internet connection. Retrying in one minute.".into(),
            Timeout if ko => "응답 시간이 초과되어 1분 후 다시 조회합니다.".into(),
            Timeout => "Request timed out. Retrying in one minute.".into(),
            Server(n) if ko => format!("서버 오류({n})로 1분 후 다시 조회합니다."),
            Server(n) => format!("Server error ({n}). Retrying in one minute."),
            Limited(until) => {
                let time = DateTime::from_timestamp(until, 0)
                    .unwrap_or_default()
                    .with_timezone(&Local)
                    .format("%H:%M:%S")
                    .to_string();
                if ko {
                    format!("조회 횟수 제한으로 {time} 이후 다시 조회합니다.")
                } else {
                    format!("Rate limited. Retrying after {time}.")
                }
            }
            Approval if ko => {
                "Claude Code 로그인 정보를 읽으려면 새로고침을 누르고 키체인 접근을 허용해 주세요."
                    .into()
            }
            Approval => {
                "Press Refresh and allow Keychain access to read the Claude Code login.".into()
            }
            Missing if ko => {
                format!("{cli} 로그인 정보를 찾을 수 없습니다. {cli}에서 로그인해 주세요.")
            }
            Missing => format!("No {cli} login found. Sign in using {cli}."),
            Expired if ko => format!("{cli}에서 다시 로그인해 주세요."),
            Expired => format!("Sign in again using {cli}."),
            Invalid if ko => "로그인 정보 또는 사용량 응답을 읽을 수 없습니다.".into(),
            Invalid => "Could not read the login or usage response.".into(),
            NoLimits if ko => "이 계정에는 표시할 사용 한도가 없습니다.".into(),
            NoLimits => "This account has no usage limits to show.".into(),
        }
    }
}

type Reply = Result<Snapshot, Failure>;
struct Request {
    response: mpsc::Receiver<Reply>,
    deadline: i64,
    interactive: bool,
    _active: Arc<()>,
    check: Option<web::Check>,
}

#[derive(Default)]
struct Entry {
    enabled: bool,
    web: bool,
    login: Option<web::Login>,
    pending: Option<Request>,
    last: Option<Snapshot>,
    error: Option<Failure>,
    due: i64,
    blocked_until: i64,
    manual: bool,
}

impl Entry {
    fn trigger(&mut self, manual: bool) {
        if !self.enabled {
            return;
        }
        if let Some(req) = &self.pending {
            if !manual || req.interactive || self.error != Some(Failure::Approval) {
                return;
            }
            self.pending = None;
        }
        self.manual |= manual;
        self.due = 0;
    }

    fn poll(&mut self, now: i64, interval: i64) {
        let Some(req) = &mut self.pending else { return };
        if let Some(check) = &mut req.check {
            check.poll(now);
            req.deadline = check.deadline();
        }
        let reply = if now >= req.deadline {
            Err(Failure::Timeout)
        } else {
            match req.response.try_recv() {
                Ok(result) => result,
                Err(mpsc::TryRecvError::Empty) => return,
                Err(mpsc::TryRecvError::Disconnected) => Err(Failure::Offline),
            }
        };
        self.pending = None;
        self.due = now + interval;
        match reply {
            Ok(snapshot) => {
                self.last = Some(snapshot);
                self.error = None;
                self.blocked_until = 0;
            }
            Err(err) => {
                self.error = Some(err);
                match err {
                    Failure::Limited(t) => {
                        self.blocked_until = t;
                        self.due = t;
                    }
                    Failure::Offline | Failure::Timeout | Failure::Server(_) => self.due = now + 60,
                    _ => (),
                }
            }
        }
    }

    fn status(&self, p: Provider, now: i64, ko: bool) -> Value {
        let mut data = json!({"provider":p.name(), "connection":if self.web {"web"} else {"cli"}, "windows":[]});
        if let Some(snap) = &self.last {
            data["windows"] =
                Value::Array(snap.windows.iter().map(|w| w.status(now, ko)).collect());
            data["fetched_at"] = iso(snap.fetched).into();
            if let Some(k) = &snap.account_key {
                data["account_key"] = json!(k);
            }
            if let Some(plan) = &snap.plan {
                data["plan"] = json!(plan);
            }
            if let Some(t) = snap.logged {
                data["log_at"] = iso(t).into();
            }
        }
        if let Some(e) = self.error {
            data["error"] = e.message(p, ko).into();
        }
        data
    }
}

pub struct Usage {
    entries: [(Provider, Entry); 2],
    fake: bool,
    ko: bool,
    interval: i64,
    erasing: Vec<mpsc::Receiver<()>>,
}

impl Usage {
    pub fn new(fake: bool) -> Self {
        Self {
            entries: [Claude, Codex].map(|p| {
                (
                    p,
                    Entry {
                        enabled: fake,
                        ..Entry::default()
                    },
                )
            }),
            fake,
            ko: true,
            interval: 180,
            erasing: vec![],
        }
    }
    pub fn set_korean(&mut self, korean: bool) {
        self.ko = korean;
    }

    pub fn set_refresh_minutes(&mut self, minutes: i64) {
        let interval = match minutes {
            1 | 3 | 5 | 10 | 15 | 30 | 60 => minutes * 60,
            _ => 180,
        };
        if self.interval != interval {
            self.interval = interval;
            for (_, entry) in &mut self.entries {
                if entry.due != 0 && entry.error.is_none() {
                    entry.due = Utc::now().timestamp() + interval;
                }
            }
        }
    }

    pub fn connection(&self, provider: &str) -> &'static str {
        match self
            .entries
            .iter()
            .find(|(p, e)| p.name() == provider && e.enabled)
        {
            Some((_, e)) if e.web => "web",
            Some(_) => "cli",
            None => "none",
        }
    }

    /// Whether a request for a connected provider is in flight (read only, for the spinner).
    pub fn loading(&self) -> bool {
        self.entries.iter().any(|(_, e)| e.enabled && e.pending.is_some())
    }

    pub fn enable(&mut self, provider: &str, enabled: bool) {
        let clear_shared = !self
            .entries
            .iter()
            .any(|(p, e)| p.name() != provider && (e.web || e.login.is_some()));
        for (p, entry) in &mut self.entries {
            if p.name() != provider {
                continue;
            }
            entry.login = None;
            if entry.web || enabled != entry.enabled {
                let erase = entry.web && !self.fake;
                *entry = Entry {
                    enabled,
                    blocked_until: entry.blocked_until,
                    ..Entry::default()
                };
                if erase {
                    self.erasing.push(web::logout(*p, clear_shared));
                }
            }
        }
    }

    pub fn enable_web(&mut self, provider: &str) {
        for (p, entry) in &mut self.entries {
            if p.name() == provider && !entry.web {
                *entry = Entry {
                    enabled: true,
                    web: true,
                    blocked_until: entry.blocked_until,
                    ..Entry::default()
                };
            }
        }
    }

    pub fn web_login(&mut self, provider: &str) -> Result<(), String> {
        if self.fake {
            self.enable_web(provider);
            return Ok(());
        }
        if !self.erasing.is_empty() {
            return Err(if self.ko {
                "로그아웃 중입니다. 잠시 후 다시 시도해 주세요."
            } else {
                "Signing out. Please try again shortly."
            }
            .into());
        }
        if let Some((p, e)) = self.entries.iter_mut().find(|(p, _)| p.name() == provider) {
            if let Some(login) = &e.login {
                login.show();
            } else {
                e.login = Some(web::Login::open(*p, self.ko)?);
            }
            return Ok(());
        }
        Err("Unknown provider".into())
    }

    pub fn fake_failure(&mut self, limited: bool) {
        if !self.fake {
            return;
        }
        let now = Utc::now().timestamp();
        for (_, e) in &mut self.entries {
            if e.enabled {
                e.error = Some(if limited {
                    Failure::Limited(now + 300)
                } else {
                    Failure::Offline
                });
                e.blocked_until = if limited { now + 300 } else { 0 };
                e.due = if limited { now + 300 } else { now + 60 };
            }
        }
    }

    pub fn refresh(&mut self) {
        for (_, entry) in &mut self.entries {
            entry.trigger(true);
        }
    }

    pub fn refresh_if_stale(&mut self) {
        let now = Utc::now().timestamp();
        if self
            .entries
            .iter()
            .any(|(_, e)| e.enabled && e.last.as_ref().is_none_or(|s| now - s.fetched > 60))
        {
            for (_, entry) in &mut self.entries {
                entry.trigger(false);
            }
        }
    }

    pub fn tick(&mut self) -> Value {
        let now = Utc::now().timestamp();
        let fake = self.fake;
        self.tick_at(now, |p, manual, active, tx| {
            if fake {
                let _ = tx.send(provider::sample(p, now));
            } else {
                let _ = std::thread::Builder::new()
                    .name(format!("ai_usage_{}", p.name()))
                    .spawn(move || {
                        let _ = tx.send(provider::fetch(p, manual, active));
                    });
            }
        })
    }

    fn tick_at(
        &mut self,
        now: i64,
        mut start: impl FnMut(Provider, bool, Weak<()>, mpsc::Sender<Reply>),
    ) -> Value {
        self.erasing
            .retain(|r| matches!(r.try_recv(), Err(mpsc::TryRecvError::Empty)));
        let mut statuses = vec![];
        for (p, e) in &mut self.entries {
            if let Some(done) = e
                .login
                .as_mut()
                .and_then(|l| l.poll(now, &mut e.blocked_until))
            {
                e.login = None;
                if done {
                    *e = Entry {
                        enabled: true,
                        web: true,
                        blocked_until: e.blocked_until,
                        ..Entry::default()
                    };
                }
            }
            if !e.enabled {
                continue;
            }
            e.poll(now, self.interval);
            if e.pending.is_none() && now >= e.due {
                if now < e.blocked_until {
                    e.error = Some(Failure::Limited(e.blocked_until));
                    e.due = e.blocked_until;
                    e.manual = false;
                } else {
                    let (tx, response) = mpsc::channel();
                    let interactive = std::mem::take(&mut e.manual);
                    let active = Arc::new(());
                    let check = if e.web && !self.fake {
                        web::Check::start(*p, tx, now)
                    } else {
                        start(*p, interactive, Arc::downgrade(&active), tx);
                        None
                    };
                    e.pending = Some(Request {
                        response,
                        deadline: now + 45,
                        interactive,
                        _active: active,
                        check,
                    });
                    e.poll(now, self.interval);
                }
            }
            statuses.push(e.status(*p, now, self.ko));
        }
        Value::Array(statuses)
    }
}
