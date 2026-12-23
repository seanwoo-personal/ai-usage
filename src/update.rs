use super::t;
use std::{
    path::PathBuf,
    sync::mpsc,
    time::{Duration, Instant},
};

pub struct Updater {
    pub auto: bool,
    next: Instant,
    pending: Option<mpsc::Receiver<Result<Option<String>, ()>>>,
    tag: Option<String>,
}
fn newer(tag: &str, current: &str) -> bool {
    fn version(x: &str) -> Option<[u32; 3]> {
        let parts = x
            .split('.')
            .map(|p| {
                if p.bytes().all(|b| b.is_ascii_digit()) {
                    p.parse().ok()
                } else {
                    None
                }
            })
            .collect::<Option<Vec<_>>>()?;
        parts.try_into().ok()
    }
    let Some(v) = tag.strip_prefix('v').and_then(version) else {
        return false;
    };
    version(current).is_some_and(|c| v > c)
}
fn installed() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let home = PathBuf::from(std::env::var_os("HOME")?);
    [PathBuf::from("/Applications"), home.join("Applications")]
        .into_iter()
        .map(|p| p.join("AI Usage.app/Contents"))
        .find(|p| p.join("MacOS/AIUsage") == exe)
}
impl Updater {
    pub fn new(auto: bool) -> Self {
        Self {
            auto,
            next: Instant::now() + Duration::from_secs(20),
            pending: None,
            tag: None,
        }
    }
    /// The newer release tag, once a check found one (read only).
    pub fn available(&self) -> Option<&str> {
        self.tag.as_deref()
    }
    /// A check or an installation is running.
    pub fn busy(&self) -> bool {
        self.pending.is_some()
    }
    /// Updates run only from the app in an Applications folder.
    pub fn can_install(&self) -> bool {
        installed().is_some()
    }
    pub fn action(&self, k: bool) -> &'static str {
        if self.pending.is_some() {
            t(k, "확인 중…", "Checking…")
        } else if self.tag.is_some() {
            t(k, "업데이트 설치", "Install update")
        } else {
            t(k, "지금 확인", "Check now")
        }
    }
    pub fn request(&mut self, k: bool) -> String {
        if self.pending.is_some() {
            return self.action(k).into();
        }
        let dir = installed();
        if let Some(tag) = self.tag.clone() {
            let Some(dir) = dir else {
                return t(
                    k,
                    "설치된 앱에서만 업데이트할 수 있습니다.",
                    "Only installed apps can update.",
                )
                .into();
            };
            let (tx, rx) = mpsc::channel();
            self.pending = Some(rx);
            std::thread::spawn(move || {
                // install.sh downloads with curl --max-time 300 and two retries.
                // Past this limit the update is treated as failed instead of "Checking…" forever.
                let result = ai_usage::mac::run(
                    std::process::Command::new("/bin/bash")
                        .arg(dir.join("Resources/install.sh"))
                        .env_clear()
                        .env("HOME", std::env::var_os("HOME").unwrap_or_default())
                        .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin")
                        .env("AIUSAGE_VERSION", tag),
                    Duration::from_secs(30 * 60),
                );
                let _ = tx.send(if result.is_some_and(|o| o.status.success()) {
                    Ok(None)
                } else {
                    Err(())
                });
            });
        } else {
            let (tx, rx) = mpsc::channel();
            self.pending = Some(rx);
            self.next = Instant::now() + Duration::from_secs(86400);
            std::thread::spawn(move || {
                let check = || {
                    let agent: ureq::Agent = ureq::Agent::config_builder()
                        .timeout_global(Some(Duration::from_secs(20)))
                        .build()
                        .into();
                    let mut response=agent.get("https://api.github.com/repos/seanwoo-personal/ai-usage/releases/latest").call().map_err(|_|())?;
                    let body = response
                        .body_mut()
                        .with_config()
                        .limit(1024 * 1024)
                        .read_to_vec()
                        .map_err(|_| ())?;
                    let data: serde_json::Value = serde_json::from_slice(&body).map_err(|_| ())?;
                    let tag = data["tag_name"].as_str().ok_or(())?;
                    Ok(
                        newer(tag, option_env!("AIUSAGE_BUILD_VERSION").unwrap_or("2.0.0"))
                            .then(|| tag.to_owned()),
                    )
                };
                let _ = tx.send(check());
            });
        }
        self.action(k).into()
    }
    pub fn poll(&mut self, k: bool) -> Option<String> {
        if self.auto && self.tag.is_none() && self.pending.is_none() && Instant::now() >= self.next
        {
            return Some(self.request(k));
        }
        let r = self.pending.as_ref()?.try_recv().ok()?;
        self.pending = None;
        Some(match r {
            Ok(v) => {
                self.tag = v;
                if let Some(tag) = &self.tag {
                    format!("{} {tag}", t(k, "새 버전", "New version"))
                } else {
                    t(k, "최신 버전입니다.", "Up to date.").into()
                }
            }
            Err(()) => t(
                k,
                "업데이트 확인 또는 설치에 실패했습니다.",
                "Update check or installation failed.",
            )
            .into(),
        })
    }
}
#[test]
fn pinned() {
    assert!(newer("v2.10.0", "2.9.9"));
    for bad in ["v2.0.0", "v3.0.0/sh", "v3.0.0-rc", "v1.9.0"] {
        assert!(!newer(bad, "2.0.0"))
    }
}

#[link(name = "ServiceManagement", kind = "framework")]
extern "C" {}
/// Whether this copy runs from an Applications folder (where launch at login can be set).
pub fn can_install_here() -> bool {
    installed().is_some()
}
/// Whether launch at login is on now (read only).
pub fn login_enabled() -> bool {
    if installed().is_none() {
        return false;
    }
    use objc2::{class, msg_send, rc::Retained, runtime::AnyObject};
    unsafe {
        let app: Retained<AnyObject> = msg_send![class!(SMAppService), mainAppService];
        let status: isize = msg_send![&*app, status];
        status == 1
    }
}
pub fn toggle_login(k: bool) -> &'static str {
    if installed().is_none() {
        return t(
            k,
            "응용 프로그램 폴더에 설치한 뒤 변경하세요.",
            "Install in Applications before changing this.",
        );
    }
    use objc2::{class, msg_send, rc::Retained, runtime::AnyObject};
    unsafe {
        let app: Retained<AnyObject> = msg_send![class!(SMAppService), mainAppService];
        let status: isize = msg_send![&*app, status];
        let mut error: *mut objc2_foundation::NSError = std::ptr::null_mut();
        let ok: bool = if status == 1 || status == 2 {
            msg_send![&*app,unregisterAndReturnError:&mut error]
        } else {
            msg_send![&*app,registerAndReturnError:&mut error]
        };
        let current: isize = msg_send![&*app, status];
        match (ok, current) {
            (true, 1) => t(k, "자동 실행을 켰습니다.", "Launch at login enabled."),
            (true, 0) => t(k, "자동 실행을 껐습니다.", "Launch at login disabled."),
            _ => t(
                k,
                "시스템 설정의 로그인 항목을 확인하세요.",
                "Check Login Items in System Settings.",
            ),
        }
    }
}
