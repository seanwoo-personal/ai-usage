//! System WebKit owns the web session. A login window exists only while the
//! user signs in. A usage check owns a separate, short-lived, offscreen view.
use super::*;
use block2::RcBlock;
use objc2::{
    define_class, msg_send,
    rc::Retained as R,
    runtime::{AnyObject, ProtocolObject},
    AllocAnyThread, DefinedClass, MainThreadOnly,
};
use objc2_app_kit::{
    NSAutoresizingMaskOptions, NSBackingStoreType, NSButton, NSColor, NSFont, NSImage, NSTextField,
    NSView, NSWindow, NSWindowStyleMask,
};
use objc2_foundation::{
    MainThreadMarker, NSArray, NSError, NSObject, NSObjectProtocol, NSPoint, NSRect, NSSize,
    NSString, NSURLRequest, NSURL,
};
use objc2_web_kit::*;
use std::{cell::RefCell, ptr::NonNull};

fn host(p: Provider) -> &'static str {
    match p {
        Claude => "claude.ai",
        Codex => "chatgpt.com",
    }
}

fn authority(url: &str) -> Option<&str> {
    url.strip_prefix("https://")?
        .split(['/', '?', '#'])
        .next()
        .map(|s| s.strip_suffix(":443").unwrap_or(s))
        .filter(|s| {
            !s.is_empty()
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b".-".contains(&b))
        })
}

fn official(p: Provider, url: &str) -> bool {
    authority(url).is_some_and(|h| h.eq_ignore_ascii_case(host(p)))
}

fn current_url(view: &WKWebView) -> String {
    unsafe { view.URL() }
        .and_then(|u| u.absoluteString())
        .map(|s| s.to_string())
        .unwrap_or_default()
}

fn rect() -> NSRect {
    NSRect::new(NSPoint::new(0., 0.), NSSize::new(520., 720.))
}

fn view(m: MainThreadMarker, config: &WKWebViewConfiguration) -> R<WKWebView> {
    unsafe {
        let v = WKWebView::initWithFrame_configuration(WKWebView::alloc(m), rect(), config);
        v.setCustomUserAgent(Some(&NSString::from_str("Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.5 Safari/605.1.15")));
        v
    }
}

fn load(p: Provider, login: bool, m: MainThreadMarker) -> Option<R<WKWebView>> {
    let path = match (login, p) {
        (false, _) => "robots.txt",
        (true, Claude) => "login",
        (true, Codex) => "auth/login",
    };
    let url = NSURL::URLWithString(&NSString::from_str(&format!("https://{}/{path}", host(p))))?;
    let v = view(m, &*unsafe { WKWebViewConfiguration::new(m) });
    unsafe {
        v.loadRequest(&NSURLRequest::requestWithURL(&url))?;
    }
    Some(v)
}

// The isolated client world checks the origin again after navigation. Never
// return cookies, the session document or its bearer token to the application.
const SCRIPT: &str = include_str!("web.js");

fn evaluate(
    v: &WKWebView,
    p: Provider,
    login: bool,
    done: impl Fn(Result<Value, Failure>) + 'static,
) {
    let code = format!("const site='{}', loginOnly={login};\n{SCRIPT}", host(p));
    let block = RcBlock::new(move |value: *mut AnyObject, error: *mut NSError| {
        let result = if error.is_null() {
            unsafe { value.as_ref() }
                .and_then(|obj| obj.downcast_ref::<NSString>())
                .filter(|s| s.length() < 1_000_000)
                .and_then(|s| serde_json::from_str(&s.to_string()).ok())
                .ok_or(Failure::Invalid)
        } else {
            Err(Failure::Offline)
        };
        // A panic here would cross the Objective-C block boundary and abort the app.
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| done(result)));
    });
    unsafe {
        v.callAsyncJavaScript_arguments_inFrame_inContentWorld_completionHandler(
            &NSString::from_str(&code),
            None,
            None,
            &WKContentWorld::defaultClientWorld(v.mtm()),
            Some(&block),
        );
    }
}

fn parse(p: Provider, v: &Value, now: i64) -> Reply {
    let status = v["status"]
        .as_u64()
        .and_then(|s| u16::try_from(s).ok())
        .unwrap_or_default();
    match status {
        0 => return Err(Failure::Offline),
        401 | 403 => return Err(Failure::Login),
        404 => return Err(Failure::NoLimits),
        200 if !v["body"].is_object() => return Err(Failure::Login),
        _ => provider::check_status(status, v["retryAfter"].as_str(), now)?,
    }
    let mut snap = match p {
        Claude => provider::claude_snapshot(&v["body"], &v["plan"], now),
        Codex => provider::codex_snapshot(&v["body"], now, None),
    }?;
    snap.account_key = provider::account_key(p, v["account"].as_str());
    Ok(snap)
}

pub(super) struct Check {
    p: Provider,
    view: R<WKWebView>,
    waiting: Option<mpsc::Sender<Reply>>,
    until: i64,
}

impl Check {
    pub(super) fn start(p: Provider, tx: mpsc::Sender<Reply>, now: i64) -> Option<Self> {
        let v = load(p, false, MainThreadMarker::new()?)?;
        Some(Self {
            p,
            view: v,
            waiting: Some(tx),
            until: now + 20,
        })
    }
    pub(super) fn deadline(&self) -> i64 {
        self.until
    }

    pub(super) fn poll(&mut self, now: i64) {
        if self.waiting.is_none()
            || (now < self.until
                && (unsafe { self.view.isLoading() } || current_url(&self.view).is_empty()))
        {
            return;
        }
        let Some(tx) = self.waiting.take() else {
            return;
        };
        let p = self.p;
        if now >= self.until {
            let _ = tx.send(Err(Failure::Timeout));
        } else if !official(p, &current_url(&self.view)) {
            let _ = tx.send(Err(Failure::Login));
        } else {
            self.until = now + 20;
            evaluate(&self.view, p, false, move |value| {
                let _ = tx.send(value.and_then(|v| parse(p, &v, Utc::now().timestamp())));
            });
        }
    }
}
impl Drop for Check {
    fn drop(&mut self) {
        unsafe {
            self.view.stopLoading();
        }
    }
}

fn window(v: &WKWebView) -> R<NSWindow> {
    let w = unsafe {
        let w = NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(v.mtm()),
            rect(),
            NSWindowStyleMask::Titled | NSWindowStyleMask::Closable | NSWindowStyleMask::Resizable,
            NSBackingStoreType::Buffered,
            false,
        );
        w.setReleasedWhenClosed(false);
        w
    };
    w.setContentView(Some(v));
    w.center();
    w
}

/// LoginHeader from the Swift app: logo, two lines of guidance, Cancel, and a line that says
/// whether the page is the official one. Only layout; the checks are the ones `notice` uses.
struct Header {
    page: R<NSTextField>,
    page_icon: R<NSView>,
    spinner: R<NSView>,
}
const HEADER_H: f64 = 96.;
fn label(root: &NSView, text: &str, size: f64, weight: f64, color: &NSColor, frame: NSRect) -> R<NSTextField> {
    let m = root.mtm();
    let l = NSTextField::wrappingLabelWithString(&NSString::from_str(text), m);
    let f: R<NSFont> = unsafe { msg_send![objc2::class!(NSFont), systemFontOfSize: size, weight: weight] };
    l.setFont(Some(&f));
    l.setTextColor(Some(color));
    l.setFrame(frame);
    l.setAutoresizingMask(NSAutoresizingMaskOptions::ViewMinYMargin);
    root.addSubview(&l);
    l
}
fn symbol_view(root: &NSView, name: &str, size: f64, frame: NSRect) -> R<NSView> {
    unsafe {
        let img: Option<R<NSImage>> = msg_send![objc2::class!(NSImage), imageWithSystemSymbolName: &*NSString::from_str(name),
                                                 accessibilityDescription: std::ptr::null::<NSString>()];
        let cfg: R<AnyObject> = msg_send![objc2::class!(NSImageSymbolConfiguration), configurationWithPointSize: size, weight: 0.0f64];
        let img: Option<R<NSImage>> = img.and_then(|i| msg_send![&*i, imageWithSymbolConfiguration: &*cfg]);
        let v: R<NSView> = msg_send![objc2::class!(NSImageView), new];
        if let Some(img) = img {
            let _: () = msg_send![&*v, setImage: &*img];
        }
        let _: () = msg_send![&*v, setContentTintColor: &*NSColor::secondaryLabelColor()];
        v.setFrame(frame);
        v.setAutoresizingMask(NSAutoresizingMaskOptions::ViewMinYMargin);
        root.addSubview(&v);
        v
    }
}
fn login_window(v: &NSView, p: Provider, ko: bool) -> (R<NSWindow>, Header) {
    let m = v.mtm();
    let (w, h) = (520., 760.);
    let window = unsafe {
        let w = NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(m),
            NSRect::new(NSPoint::new(0., 0.), NSSize::new(w, h)),
            NSWindowStyleMask::Titled | NSWindowStyleMask::Closable | NSWindowStyleMask::Resizable,
            NSBackingStoreType::Buffered,
            false,
        );
        w.setReleasedWhenClosed(false);
        w
    };
    let name = if p == Claude { "Claude" } else { "Codex" };
    window.setTitle(&NSString::from_str(&if ko { format!("{name} 로그인 — AI Usage") } else { format!("{name} login — AI Usage") }));
    window.setLevel(3); // floating, as in the Swift app
    let root = window.contentView().unwrap();
    v.setFrame(NSRect::new(NSPoint::new(0., 0.), NSSize::new(w, h - HEADER_H)));
    v.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewHeightSizable);
    root.addSubview(v);
    // `.bar` background.
    let bar: R<NSView> = unsafe { msg_send![objc2::class!(NSVisualEffectView), new] };
    unsafe {
        let _: () = msg_send![&*bar, setMaterial: 3isize]; // titlebar
        let _: () = msg_send![&*bar, setBlendingMode: 1isize]; // within window
    }
    bar.setFrame(NSRect::new(NSPoint::new(0., h - HEADER_H), NSSize::new(w, HEADER_H)));
    bar.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewMinYMargin);
    root.addSubview(&bar);
    let top = h - 12.; // padding 12 from the top
    let site = host(p);
    let account = match (p, ko) {
        (Claude, true) => "Claude 계정",
        (Claude, false) => "Claude account",
        (_, true) => "ChatGPT 계정",
        (_, false) => "ChatGPT account",
    };
    // Logo 22 pt, then title (14 semibold) and subtitle (caption) at x = 16 + 22 + 10.
    let svg = [include_str!("../look/claude.svg"), include_str!("../look/codex.svg")][usize::from(p != Claude)];
    if let Some(img) = NSImage::initWithData(NSImage::alloc(), &objc2_foundation::NSData::with_bytes(svg.as_bytes())) {
        img.setTemplate(true);
        let iv: R<NSView> = unsafe { msg_send![objc2::class!(NSImageView), imageViewWithImage: &*img] };
        unsafe {
            let _: () = msg_send![&*iv, setImageScaling: 3isize]; // proportionally up or down
            let _: () = msg_send![&*iv, setContentTintColor: &*NSColor::labelColor()];
        }
        iv.setFrame(NSRect::new(NSPoint::new(16., h - 38.), NSSize::new(22., 22.)));
        iv.setAutoresizingMask(NSAutoresizingMaskOptions::ViewMinYMargin);
        root.addSubview(&iv);
    }
    let x = 16. + 22. + 10.;
    let cancel = unsafe {
        NSButton::buttonWithTitle_target_action(&NSString::from_str(if ko { "취소" } else { "Cancel" }), Some(&window), Some(objc2::sel!(performClose:)), m)
    };
    cancel.sizeToFit();
    let cs = cancel.frame().size;
    cancel.setFrame(NSRect::new(NSPoint::new(w - 16. - cs.width, top - 16. - cs.height / 2.), cs));
    cancel.setAutoresizingMask(NSAutoresizingMaskOptions::ViewMinXMargin | NSAutoresizingMaskOptions::ViewMinYMargin);
    root.addSubview(&cancel);
    let spinner: R<NSView> = unsafe { msg_send![objc2::class!(NSProgressIndicator), new] };
    unsafe {
        let _: () = msg_send![&*spinner, setStyle: 1usize];
        let _: () = msg_send![&*spinner, setControlSize: 1usize];
        let _: () = msg_send![&*spinner, startAnimation: std::ptr::null::<AnyObject>()];
    }
    spinner.setFrame(NSRect::new(NSPoint::new(w - 16. - cs.width - 8. - 16., top - 16. - 8.), NSSize::new(16., 16.)));
    spinner.setAutoresizingMask(NSAutoresizingMaskOptions::ViewMinXMargin | NSAutoresizingMaskOptions::ViewMinYMargin);
    root.addSubview(&spinner);
    let text_w = w - x - cs.width - 16. - 32.;
    let title = if ko { format!("{account}으로 로그인해 주세요") } else { format!("Log in with your {account}") };
    label(&root, &title, 14., 0.3, &NSColor::labelColor(), NSRect::new(NSPoint::new(x - 6., top - 18.), NSSize::new(text_w, 18.)));
    let sub = if ko { format!("평소처럼 {site}에 로그인하면 돼요. 로그인이 끝나면 이 창은 자동으로 닫혀요.") } else { format!("Log in to {site} as usual. This window closes by itself when you're done.") };
    label(&root, &sub, 10., 0., &NSColor::secondaryLabelColor(), NSRect::new(NSPoint::new(x - 6., top - 34.), NSSize::new(w - x - 16., 14.)));
    // Two caption2 notes with icons, 8 below the row (row height 30).
    let y1 = top - 52.5;
    let page_icon = symbol_view(&root, "lock.shield", 9., NSRect::new(NSPoint::new(11., y1), NSSize::new(14., 13.)));
    let page = label(&root, "", 10., 0., &NSColor::secondaryLabelColor(), NSRect::new(NSPoint::new(29., y1), NSSize::new(w - 45., 13.)));
    symbol_view(&root, "lightbulb", 9., NSRect::new(NSPoint::new(11., y1 - 19.), NSSize::new(14., 13.)));
    label(&root, if ko { "Google 로그인이 막히면 이메일로 로그인해 주세요." } else { "If Google sign-in is blocked, use email instead." },
          10., 0., &NSColor::secondaryLabelColor(), NSRect::new(NSPoint::new(29., y1 - 19.), NSSize::new(w - 45., 13.)));
    window.center();
    (window, Header { page, page_icon, spinner })
}
/// The header's page line: official page, an identity provider, or a page to distrust.
fn header_notice(h: &Header, url: &str, loading: bool, p: Provider, ko: bool) {
    let name = authority(url).unwrap_or("");
    let idp = matches!(name, "accounts.google.com" | "appleid.apple.com" | "auth.openai.com" | "login.microsoftonline.com" | "login.live.com");
    let site = host(p);
    let (text, icon, warn) = if official(p, url) {
        (if ko { format!("{site} 공식 페이지예요. 비밀번호는 이 페이지에 직접 입력되고, AI Usage는 읽거나 저장하지 않아요.") }
         else { format!("This is the official {site} page. Your password goes straight to it; AI Usage never reads or stores it.") }, "lock.shield", false)
    } else if idp {
        (if ko { format!("로그인을 위해 {name}(으)로 이동했어요. 끝나면 {site}로 돌아와요.") }
         else { format!("Signing in through {name}. You'll return to {site} afterwards.") }, "person.badge.key", false)
    } else {
        let shown = if name.is_empty() { if ko { "알 수 없음" } else { "unknown" } } else { name };
        (if ko { format!("지금 페이지({shown})는 {site}가 아니에요. 주소를 확인하기 전에는 로그인 정보를 입력하지 마세요.") }
         else { format!("This page ({shown}) isn't {site}. Don't enter your login until you've checked the address.") }, "exclamationmark.triangle", true)
    };
    if h.page.stringValue().to_string() != text {
        h.page.setStringValue(&NSString::from_str(&text));
        let color = if warn { NSColor::systemOrangeColor() } else { NSColor::secondaryLabelColor() };
        h.page.setTextColor(Some(&color));
        unsafe {
            let img: Option<R<NSImage>> = msg_send![objc2::class!(NSImage), imageWithSystemSymbolName: &*NSString::from_str(icon),
                                                     accessibilityDescription: std::ptr::null::<NSString>()];
            if let Some(img) = img {
                let _: () = msg_send![&*h.page_icon, setImage: &*img];
            }
            let _: () = msg_send![&*h.page_icon, setContentTintColor: &*color];
        }
    }
    h.spinner.setHidden(!loading);
}

fn notice(w: &NSWindow, v: &WKWebView, p: Provider, ko: bool) {
    let url = current_url(v);
    let name = authority(&url).unwrap_or("?");
    let known = official(p, &url)
        || matches!(
            name,
            "accounts.google.com"
                | "appleid.apple.com"
                | "auth.openai.com"
                | "login.microsoftonline.com"
                | "login.live.com"
        );
    let message = match (known, ko) {
        (true, true) => "로그인",
        (true, false) => "Sign in",
        (false, true) => "주소 확인 전 로그인 금지",
        (false, false) => "Check the address before signing in",
    };
    w.setTitle(&NSString::from_str(&format!(
        "{message} · {name} · AI Usage"
    )));
}

type Popups = RefCell<Vec<(R<NSWindow>, R<WKWebView>)>>;
define_class!(
    #[unsafe(super=NSObject)]
    #[thread_kind=MainThreadOnly]
    #[ivars=Popups]
    struct UsageLoginDelegate;
    unsafe impl NSObjectProtocol for UsageLoginDelegate {}
    unsafe impl WKUIDelegate for UsageLoginDelegate {
        #[unsafe(method_id(webView:createWebViewWithConfiguration:forNavigationAction:windowFeatures:))]
        #[allow(non_snake_case)]
        unsafe fn webView_createWebViewWithConfiguration_forNavigationAction_windowFeatures(
            &self,
            _parent: &WKWebView,
            config: &WKWebViewConfiguration,
            _action: &WKNavigationAction,
            _features: &WKWindowFeatures,
        ) -> Option<R<WKWebView>> {
            let child = view(self.mtm(), config);
            child.setUIDelegate(Some(ProtocolObject::from_ref(self)));
            let w = window(&child);
            self.ivars().borrow_mut().push((w.clone(), child.clone()));
            w.makeKeyAndOrderFront(None);
            Some(child)
        }

        #[unsafe(method(webViewDidClose:))]
        #[allow(non_snake_case)]
        unsafe fn webViewDidClose(&self, child: &WKWebView) {
            let popup = self
                .ivars()
                .borrow()
                .iter()
                .find(|(_, v)| std::ptr::eq(&**v, child))
                .map(|(w, _)| w.clone());
            if let Some(w) = popup {
                w.close();
            }
        }
    }
);

pub(super) struct Login {
    p: Provider,
    ko: bool,
    view: R<WKWebView>,
    window: R<NSWindow>,
    header: Header,
    delegate: R<UsageLoginDelegate>,
    pending: Option<mpsc::Receiver<Result<bool, i64>>>,
    next: i64,
}

impl Login {
    pub(super) fn open(p: Provider, ko: bool) -> Result<Self, String> {
        let v = MainThreadMarker::new()
            .and_then(|m| load(p, true, m))
            .ok_or_else(|| {
                if ko {
                    "로그인 창을 열지 못했습니다."
                } else {
                    "Could not open sign-in window."
                }
                .to_string()
            })?;
        let delegate: R<UsageLoginDelegate> = unsafe {
            let d = UsageLoginDelegate::alloc(v.mtm()).set_ivars(RefCell::new(Vec::new()));
            msg_send![super(d), init]
        };
        unsafe {
            v.setUIDelegate(Some(ProtocolObject::from_ref(&*delegate)));
        }
        let (w, header) = login_window(&v, p, ko);
        header_notice(&header, &current_url(&v), true, p, ko);
        w.makeKeyAndOrderFront(None);
        Ok(Self {
            p,
            ko,
            view: v,
            window: w,
            header,
            delegate,
            pending: None,
            next: 0,
        })
    }
    pub(super) fn show(&self) {
        self.window.makeKeyAndOrderFront(None);
    }
    pub(super) fn poll(&mut self, now: i64, blocked_until: &mut i64) -> Option<bool> {
        if !self.window.isVisible() {
            return Some(false);
        }
        header_notice(&self.header, &current_url(&self.view), unsafe { self.view.isLoading() }, self.p, self.ko);
        self.delegate.ivars().borrow_mut().retain(|(w, v)| {
            notice(w, v, self.p, self.ko);
            w.isVisible()
        });
        let valid = official(self.p, &current_url(&self.view));
        if let Some(rx) = &self.pending {
            match rx.try_recv() {
                Ok(Ok(true)) if valid => return Some(true),
                Ok(Err(until)) => {
                    *blocked_until = (*blocked_until).max(until);
                    self.pending = None;
                }
                Err(mpsc::TryRecvError::Empty) if now < self.next + 13 => return None,
                _ => self.pending = None,
            }
        }
        if now >= self.next.max(*blocked_until) && valid && !unsafe { self.view.isLoading() } {
            let (tx, rx) = mpsc::channel();
            self.pending = Some(rx);
            self.next = now + 2;
            evaluate(&self.view, self.p, true, move |r| {
                let state = match r {
                    Ok(v) if v["status"] == 429 => Err(provider::retry_at(
                        v["retryAfter"].as_str(),
                        Utc::now().timestamp(),
                    )),
                    Ok(v) => Ok(v["authenticated"] == true),
                    Err(_) => Ok(false),
                };
                let _ = tx.send(state);
            });
        }
        None
    }
}

impl Drop for Login {
    fn drop(&mut self) {
        for (w, v) in self.delegate.ivars().take() {
            unsafe {
                v.setUIDelegate(None);
                v.stopLoading();
            }
            w.close();
        }
        unsafe {
            self.view.setUIDelegate(None);
            self.view.stopLoading();
        }
        self.window.close();
    }
}

fn should_remove(domain: &str, p: Provider, shared: bool) -> bool {
    let own = match p {
        Claude => ["claude.ai", "anthropic.com"],
        Codex => ["chatgpt.com", "openai.com"],
    };
    let common = [
        "google.com",
        "apple.com",
        "live.com",
        "microsoftonline.com",
        "microsoft.com",
    ];
    let matches = |base: &&str| {
        domain == *base || domain.strip_suffix(base).is_some_and(|s| s.ends_with('.'))
    };
    own.iter().any(matches) || (shared && common.iter().any(matches))
}

pub(super) fn logout(p: Provider, shared: bool) -> mpsc::Receiver<()> {
    let (tx, rx) = mpsc::channel();
    let Some(m) = MainThreadMarker::new() else {
        return rx;
    };
    unsafe {
        let store = WKWebsiteDataStore::defaultDataStore(m);
        let types = WKWebsiteDataStore::allWebsiteDataTypes(m);
        let finish = RcBlock::new(move || {
            let _ = tx.send(());
        });
        let callback = RcBlock::new(move |list: NonNull<NSArray<WKWebsiteDataRecord>>| {
            let records: Vec<_> = list
                .as_ref()
                .iter()
                .filter(|r| should_remove(&r.displayName().to_string(), p, shared))
                .collect();
            store.removeDataOfTypes_forDataRecords_completionHandler(
                &types,
                &NSArray::from_retained_slice(&records),
                &finish,
            );
        });
        WKWebsiteDataStore::defaultDataStore(m).fetchDataRecordsOfTypes_completionHandler(
            &WKWebsiteDataStore::allWebsiteDataTypes(m),
            &callback,
        );
    }
    rx
}

/// Test renders only: the login window's header over an empty view (no WebKit, no website data).
pub fn preview_window(p: Provider, ko: bool) -> R<NSWindow> {
    let m = MainThreadMarker::new().expect("main thread");
    let blank = NSView::new(m);
    let (w, h) = login_window(&blank, p, ko);
    header_notice(&h, &format!("https://{}/login", host(p)), false, p, ko);
    w
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn trust_exact_origin_and_delete_only_owned_domains() {
        assert!(official(Codex, "https://chatgpt.com:443/"));
        assert!(official(Claude, "https://CLAUDE.ai/login"));
        for url in [
            "https://chatgpt.com.evil.com/",
            "https://notchatgpt.com",
            "https://sub.chatgpt.com",
            "http://chatgpt.com",
            "https://user:pw@chatgpt.com:443",
            "https://chatgpt.com:8080",
            "https://accounts.google.com/",
            "file:///tmp/",
            "javascript:alert(1)",
            "https://claude.ai",
        ] {
            assert!(!official(Codex, url));
        }
        assert!(should_remove("login.claude.ai", Claude, false));
        assert!(!should_remove("evilclaude.ai", Claude, true));
        assert!(!should_remove("chatgpt.com", Claude, true));
        assert!(!should_remove("accounts.google.com", Codex, false));
        assert!(should_remove("accounts.google.com", Codex, true));
    }
    #[test]
    fn web_reply_shares_cli_parser_and_never_serializes_account() {
        let now = 1_800_000_000;
        let result = json!({"status":200,"plan":"max","account":"example","body":{"five_hour":{"utilization":20}}});
        let snap = parse(Claude, &result, now).unwrap();
        assert_eq!(
            snap.account_key,
            provider::account_key(Claude, Some("example"))
        );
        assert_eq!(snap.windows[0].used, 20.);
        assert_eq!(snap.plan.as_deref(), Some("Max"));
        for (code, expected) in [
            (0, Failure::Offline),
            (401, Failure::Login),
            (403, Failure::Login),
            (200, Failure::Login),
            (404, Failure::NoLimits),
            (429, Failure::Limited(now + 120)),
            (503, Failure::Server(503)),
        ] {
            assert_eq!(
                parse(Codex, &json!({"status":code,"retryAfter":"120"}), now).err(),
                Some(expected)
            );
        }
    }
}
