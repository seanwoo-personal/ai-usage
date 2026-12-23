use ai_usage::{lock, mac, translate as tr, usage::Usage};
use objc2::{
    define_class, msg_send,
    rc::{autoreleasepool, Retained as R},
    runtime::{AnyObject, ProtocolObject},
    sel, AllocAnyThread, MainThreadOnly, Message,
};
use objc2_app_kit::*;
use objc2_foundation::*;
use serde_json::Value;
use std::{
    cell::RefCell,
    panic::{catch_unwind, AssertUnwindSafe},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc, Mutex,
    },
    time::{Duration, Instant},
};
mod look;
mod pages;
mod update;

static TRANSLATE: AtomicBool = AtomicBool::new(false);
static EXTERNAL: AtomicBool = AtomicBool::new(false);
fn metric_index(tag: isize) -> usize {
    if tag >= 25 {
        tag as usize - 21
    } else {
        tag as usize - 1
    }
}
/// Menu bar parts from left to right, as popover tags: CPU, GPU, RAM, SSD, temperature, network, usage.
const BAR: [isize; 7] = [1, 25, 2, 3, 26, 4, 0];
/// The part under `x`, or the nearest one when `x` falls in a gap or the padding.
fn part_at(parts: &[(isize, f64, f64)], x: f64) -> Option<(isize, f64, f64)> {
    let away = |&(_, left, width): &(isize, f64, f64)| (left - x).max(x - left - width).max(0.);
    parts.iter().copied().min_by(|a, b| away(a).total_cmp(&away(b)))
}
fn hotkey() {
    TRANSLATE.store(true, Ordering::Release)
}
fn s(x: &str) -> R<NSString> {
    NSString::from_str(x)
}
fn rect(x: f64, y: f64, w: f64, h: f64) -> NSRect {
    NSRect::new(NSPoint::new(x, y), NSSize::new(w, h))
}
fn mt() -> MainThreadMarker {
    MainThreadMarker::new().unwrap()
}
fn t<'a>(ko: bool, a: &'a str, b: &'a str) -> &'a str {
    if ko {
        a
    } else {
        b
    }
}
#[derive(Default)]
struct Shared {
    ai: Value,
    snap: Value,
    internet: bool,
    share: bool,
    error: bool,
}
// One measurement. The lock is never held while sampling.
fn sample_once(shared: &Mutex<Shared>, path: &Path, sample: &mut dyn FnMut(bool, Value) -> Value) {
    let (ai, internet) = {
        let data = lock(shared);
        (data.ai.clone(), data.internet)
    };
    if !ai.is_array() {
        return;
    }
    let snap = sample(internet, ai);
    let mut data = lock(shared);
    data.error = data.share && mac::save(path, &snap).is_err();
    data.snap = snap;
}
/// A failed measurement is logged by the panic hook and retried on the next tick.
fn guarded(f: impl FnOnce()) -> bool {
    catch_unwind(AssertUnwindSafe(f)).is_ok()
}
fn monitor(path: PathBuf, share: bool) -> Arc<Mutex<Shared>> {
    let state = Arc::new(Mutex::new(Shared {
        share,
        ..Default::default()
    }));
    let shared = state.clone();
    let spawned = std::thread::Builder::new()
        .name("ai_usage_monitor".into())
        .spawn(move || {
            let mut m = mac::Monitor::default();
            let mut deadline = Instant::now();
            loop {
                let ok = guarded(|| {
                    autoreleasepool(|_| {
                        sample_once(&shared, &path, &mut |internet, ai| {
                            m.set_internet_check(internet);
                            m.sample(ai)
                        })
                    })
                });
                if !ok {
                    // Rebuild cached counters and probes that the panic may have left half-updated.
                    m = mac::Monitor::default();
                }
                deadline += Duration::from_millis(500);
                if deadline < Instant::now() {
                    deadline = Instant::now() + Duration::from_millis(500)
                }
                std::thread::sleep(deadline.saturating_duration_since(Instant::now()));
            }
        });
    // Without this thread status.json never updates. Start-up cannot continue usefully.
    spawned.expect("cannot start the monitor thread");
    state
}
thread_local! {static UI: RefCell<Option<Ui>>=const{RefCell::new(None)};}
fn with_ui(f: impl FnOnce(&mut Ui)) {
    UI.with(|c| {
        if let Ok(mut u) = c.try_borrow_mut() {
            if let Some(u) = u.as_mut() {
                f(u)
            }
        }
    })
}
define_class!(
 #[unsafe(super=NSObject)]
 #[thread_kind=MainThreadOnly]
 struct Delegate;
 unsafe impl NSObjectProtocol for Delegate {}
 unsafe impl NSApplicationDelegate for Delegate {
 #[unsafe(method(applicationDidFinishLaunching:))]
 fn launched(&self,_:&NSNotification){
 // Without a UI the app would run invisibly. The panic hook has logged the cause.
 if !guarded(||{let ui=Ui::new(self);UI.with(|c|*c.borrow_mut()=Some(ui));}){std::process::exit(1)}
 unsafe{NSTimer::scheduledTimerWithTimeInterval_target_selector_userInfo_repeats(0.1,self,sel!(pulse:),None,true);}
 }
 #[unsafe(method(application:openURLs:))]
 fn urls(&self,_:&NSApplication,urls:&NSArray<NSURL>){
 guarded(||if urls.iter().any(|url|url.absoluteString().is_some_and(|u|u.to_string()=="quicktranslate://translate")){EXTERNAL.store(true,Ordering::Release)});
 }
 }
 impl Delegate {
 #[unsafe(method(pulse:))]
 fn pulse(&self,_:&NSTimer){
 // The e2e script must fail on any panic or broken assertion, not keep running.
 if !guarded(||with_ui(|u|u.tick(self)))&&e2e(){std::process::exit(101)}
 if !guarded(||exercise(self)){std::process::exit(101)}
 }
 #[unsafe(method(press:))]
 fn press(&self,b:&NSControl){guarded(||{
 // Pickers report their choice; buttons and menu bar items report -1.
 let value:isize=unsafe{if b.isKindOfClass(objc2::class!(NSSegmentedControl)){msg_send![b,selectedSegment]}else if b.isKindOfClass(objc2::class!(NSPopUpButton)){msg_send![b,indexOfSelectedItem]}else{-1}};
 with_ui(|u|{u.value=value;let tag=if b.isKindOfClass(objc2::class!(NSStatusBarButton)){u.clicked_part(b)}else{b.tag()};u.press(self,tag)})});}
 #[unsafe(method(wake:))]
 fn wake(&self,_:&NSNotification){guarded(||with_ui(|u|u.wake()));}
 #[unsafe(method(display:))]
 fn display(&self,_:&NSNotification){guarded(||with_ui(|u|u.reposition()));}
 #[unsafe(method(external:))]
 fn external(&self,_:&NSNotification){EXTERNAL.store(true,Ordering::Release)}
 #[unsafe(method(windowDidResignKey:))]
 fn resign(&self,_:&NSNotification){guarded(||with_ui(|u|u.close()));}
 }
);
fn label(view: &NSView, r: NSRect, text: &str, size: f64, bold: bool) -> R<NSTextField> {
    let l = NSTextField::wrappingLabelWithString(&s(text), mt());
    l.setFrame(r);
    let font = if bold {
        NSFont::boldSystemFontOfSize(size)
    } else {
        NSFont::systemFontOfSize(size)
    };
    l.setFont(Some(&font));
    view.addSubview(&l);
    l
}
fn button(view: &NSView, d: &Delegate, r: NSRect, tag: isize, text: &str) -> R<NSButton> {
    unsafe {
        let b =
            NSButton::buttonWithTitle_target_action(&s(text), Some(d), Some(sel!(press:)), mt());
        b.setTag(tag);
        b.setFrame(r);
        view.addSubview(&b);
        b
    }
}
const PROVIDERS: [&str; 2] = ["claude", "codex"];
const METRICS: [&str; 6] = ["CPU", "RAM", "SSD", "NET", "GPU", "TEMP"];
const KEYS: [&str; 6] = ["cpu", "memory", "disk", "network", "gpu", "sensors"];
const MODES: [&str; 3] = ["weekly", "session", "both"];
struct Ui {
    metrics: [bool; 6],
    colors: bool,
    modes: [usize; 2],
    fake: bool,
    test: bool,
    path: PathBuf,
    ko: bool,
    enabled: [bool; 2],
    web: [bool; 2],
    system: bool,
    share: bool,
    remain: bool,
    show_reset: bool,
    interval: i64,
    usage: Usage,
    shared: Arc<Mutex<Shared>>,
    /// One item for everything: macOS lets other apps' icons in between separate items.
    item: R<NSStatusItem>,
    /// Shown parts: popover tag, x and width in the item's image.
    parts: Vec<(isize, f64, f64)>,
    pop: R<NSPopover>,
    view: R<look::Canvas>,
    /// Control signatures of the shown page; controls are rebuilt only when these change.
    ctl_sigs: Vec<String>,
    /// What the menu bar item shows, so an unchanged image isn't set again.
    bar_key: String,
    show_settings: bool,
    /// Test renders only: lay out the connect panels as if nothing were connected.
    preview_unconnected: bool,
    /// Test renders only: the settings section without the cards around it.
    preview_settings_only: bool,
    /// "What does it read?" disclosures: [claude web, claude cli, codex web, codex cli].
    details_open: [bool; 4],
    sensors_open: bool,
    login_on: bool,
    /// Value of the picker that sent the last action (-1 for buttons).
    value: isize,
    /// First-run guide window: scrolling content above a fixed bottom bar.
    guide: R<NSWindow>,
    guide_content: R<look::Canvas>,
    guide_bar: R<look::Canvas>,
    guide_sigs: [Vec<String>; 2],
    guide_step: usize,
    guide_login: bool,
    panel_header: R<NSTextField>,
    panel_hint: R<NSTextField>,
    panel_warning: R<NSTextField>,
    panel_source: R<NSTextField>,
    panel_rule: R<NSTextField>,
    page: isize,
    key: R<NSSecureTextField>,
    panel: R<NSPanel>,
    output: R<NSTextView>,
    cost: R<NSTextField>,
    copy: R<NSButton>,
    result: String,
    events: Option<mpsc::Receiver<tr::Event>>,
    notice: String,
    top: Option<mpsc::Receiver<Value>>,
    processes: Vec<(String, String, i64)>,
    counter: usize,
    step: usize,
    update: update::Updater,
    missing: bool,
    shortcut: String,
}
impl Ui {
    fn new(d: &Delegate) -> Self {
        let m = mt();
        let path = path();
        let fake = fake();
        let test = e2e();
        let mut ko = true;
        let mut enabled = [fake; 2];
        let mut system = test;
        let mut share = true;
        let mut remain = true;
        let mut show_reset = true;
        let mut interval = 3;
        // New installs show CPU, RAM, SSD and network; the e2e run shows all six.
        let mut metrics = [true, true, true, true, test, test];
        let mut modes = [0; 2];
        let mut colors = true;
        let mut web = [false; 2];
        let mut auto = false;
        let mut internet = false;
        let mut notice = String::new();
        let mut shortcut = "⌃⌥T".to_owned();
        if !fake {
            let prefs = NSUserDefaults::standardUserDefaults();
            let flag = |key: &str, default: bool| {
                prefs
                    .objectForKey(&s(key))
                    .map_or(default, |_| prefs.boolForKey(&s(key)))
            };
            ko = flag(
                "useKorean",
                NSLocale::preferredLanguages()
                    .firstObject()
                    .is_some_and(|x| x.to_string().starts_with("ko")),
            );
            colors = flag("systemColors", true);
            if let Some(saved) = prefs.stringArrayForKey(&s("systemMetrics")) {
                metrics = KEYS.map(|key| saved.iter().any(|x| x.to_string() == key));
            }
            internet = flag("internetCheck", false);
            system = flag("showSystem", false);
            share = flag("shareStatus", true);
            remain = flag("showRemaining", true);
            show_reset = flag("showResetInBar", true);
            auto = flag("autoCheckUpdates", true);
            interval = match prefs.integerForKey(&s("refreshMinutes")) {
                x @ (1 | 3 | 5 | 10 | 15 | 30 | 60) => x as i64,
                _ => 3,
            };
            for (i, p) in PROVIDERS.iter().enumerate() {
                let mode = prefs
                    .stringForKey(&s(&format!("connection.{p}")))
                    .map(|v| v.to_string());
                if let Some(v) = prefs.stringForKey(&s(&format!("barMode.{p}"))) {
                    modes[i] = MODES.iter().position(|m| *m == v.to_string()).unwrap_or(0);
                }
                web[i] = mode.as_deref() == Some("web");
                enabled[i] = match mode.as_deref() {
                    Some("cli") => true,
                    None => prefs.boolForKey(&s(["connectedClaude", "connectedCodex"][i])),
                    _ => false,
                };
            }
            tr::set_korean(ko);
            shortcut = tr::hotkey_label();
            if let Err(e) = tr::install_hotkey(hotkey) {
                notice = e
            }
            unsafe {
                let ws = NSWorkspace::sharedWorkspace();
                ws.notificationCenter().addObserver_selector_name_object(
                    d,
                    sel!(wake:),
                    Some(NSWorkspaceDidWakeNotification),
                    None,
                );
                NSNotificationCenter::defaultCenter().addObserver_selector_name_object(
                    d,
                    sel!(display:),
                    Some(NSApplicationDidChangeScreenParametersNotification),
                    None,
                );
                let center: R<AnyObject> = msg_send![
                    objc2::class!(NSDistributedNotificationCenter),
                    defaultCenter
                ];
                let _: () = msg_send![&*center,addObserver:d,selector:sel!(external:),name:&*s("com.goqual.quicktranslate.trigger"),object:std::ptr::null::<AnyObject>()];
            }
        }
        let mut usage = Usage::new(fake);
        usage.set_korean(ko);
        usage.set_refresh_minutes(interval);
        for (i, p) in PROVIDERS.iter().enumerate() {
            if web[i] {
                usage.enable_web(p)
            } else {
                usage.enable(p, enabled[i])
            }
        }
        let shared = monitor(path.clone(), share);
        lock(&shared).internet = internet;
        lock(&shared).ai = usage.tick();
        let pop = NSPopover::new(m);
        pop.setBehavior(NSPopoverBehavior::Transient);
        pop.setAnimates(false);
        let vc = NSViewController::new(m);
        let view = look::Canvas::new(m, rect(0., 0., pages::WIDTH, 400.));
        vc.setView(&view);
        pop.setContentViewController(Some(&vc));
        let key = NSSecureTextField::initWithFrame(
            NSSecureTextField::alloc(m),
            rect(16., 139., 280., 24.),
        );
        key.setPlaceholderString(Some(&s("Anthropic API key")));
        // Quick Translator's panel: no visible title, sized to its content.
        let panel = NSPanel::initWithContentRect_styleMask_backing_defer(
            NSPanel::alloc(m),
            rect(0., 0., 440., 160.),
            // Quick Translator's mask: [.nonactivatingPanel, .titled, .fullSizeContentView, .utilityWindow].
            NSWindowStyleMask::NonactivatingPanel
                | NSWindowStyleMask::Titled
                | NSWindowStyleMask::FullSizeContentView
                | NSWindowStyleMask::UtilityWindow,
            NSBackingStoreType::Buffered,
            false,
        );
        unsafe {
            panel.setReleasedWhenClosed(false);
            let _: () = msg_send![&*panel,setDelegate:d];
        }
        panel.setTitleVisibility(NSWindowTitleVisibility::Hidden);
        panel.setTitlebarAppearsTransparent(true);
        panel.setMovableByWindowBackground(true);
        panel.setFloatingPanel(true);
        // Like Quick Translator: stays up while another app is active; resigning key still closes it.
        panel.setHidesOnDeactivate(false);
        panel.setCollectionBehavior(
            NSWindowCollectionBehavior::CanJoinAllSpaces | NSWindowCollectionBehavior::FullScreenAuxiliary,
        );
        let v = panel.contentView().unwrap();
        let scroll = NSScrollView::initWithFrame(NSScrollView::alloc(m), rect(14., 50., 412., 60.));
        scroll.setHasVerticalScroller(true);
        scroll.setDrawsBackground(false);
        let output = NSTextView::initWithFrame(NSTextView::alloc(m), rect(0., 0., 412., 60.));
        output.setEditable(false);
        output.setSelectable(true);
        output.setDrawsBackground(false);
        output.setFont(Some(&NSFont::systemFontOfSize(14.)));
        output.setTextContainerInset(NSSize::new(0., 0.));
        unsafe {
            let container: R<objc2::runtime::AnyObject> = msg_send![&*output, textContainer];
            let _: () = msg_send![&*container, setLineFragmentPadding: 0.0f64];
            let style: R<objc2::runtime::AnyObject> = msg_send![objc2::class!(NSMutableParagraphStyle), new];
            let _: () = msg_send![&*style, setLineSpacing: 3.0f64];
            let _: () = msg_send![&*output, setDefaultParagraphStyle: &*style];
        }
        output.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
        scroll.setDocumentView(Some(&output));
        v.addSubview(&scroll);
        let caption = |text: &str, size: f64, color: R<NSColor>| {
            let l = label(&v, rect(0., 0., 10., 10.), text, size, false);
            l.setTextColor(Some(&color));
            l
        };
        let panel_header = caption("", 10., NSColor::secondaryLabelColor());
        let panel_hint = caption("", 10., NSColor::tertiaryLabelColor());
        let panel_warning = caption("", 10., NSColor::systemOrangeColor());
        let panel_source = caption("", 12., NSColor::secondaryLabelColor());
        panel_source.setMaximumNumberOfLines(6);
        let panel_rule = caption("", 1., NSColor::secondaryLabelColor());
        panel_rule.setDrawsBackground(true);
        panel_rule.setBackgroundColor(Some(&NSColor::separatorColor()));
        let cost = caption("", 10., NSColor::tertiaryLabelColor());
        cost.setAlignment(NSTextAlignment::Right);
        let copy = pages::push(d, 31, "", false);
        v.addSubview(&copy);
        let guide = unsafe {
            let w = NSWindow::initWithContentRect_styleMask_backing_defer(
                NSWindow::alloc(m),
                rect(0., 0., pages::GUIDE_W, pages::GUIDE_H),
                NSWindowStyleMask::Titled | NSWindowStyleMask::Closable | NSWindowStyleMask::FullSizeContentView,
                NSBackingStoreType::Buffered,
                false,
            );
            w.setReleasedWhenClosed(false);
            w
        };
        guide.setTitlebarAppearsTransparent(true);
        // An app without a Dock icon can't always bring its windows forward.
        guide.setLevel(3); // NSFloatingWindowLevel
        let gv = guide.contentView().unwrap();
        let bar_h = 62.;
        let guide_bar = look::Canvas::new(m, rect(0., 0., pages::GUIDE_W, bar_h));
        gv.addSubview(&guide_bar);
        let gscroll = NSScrollView::initWithFrame(NSScrollView::alloc(m), rect(0., bar_h, pages::GUIDE_W, pages::GUIDE_H - bar_h));
        gscroll.setDrawsBackground(false);
        gscroll.setHasVerticalScroller(true);
        gscroll.setAutohidesScrollers(true);
        let guide_content = look::Canvas::new(m, rect(0., 0., pages::GUIDE_W, pages::GUIDE_H - bar_h));
        gscroll.setDocumentView(Some(&guide_content));
        gv.addSubview(&gscroll);
        let esc = button(&v, d, rect(0., 0., 0., 0.), 32, "");
        esc.setKeyEquivalent(&s("\u{1b}"));
        if !share && !fake {
            let _ = std::fs::remove_file(&path);
        }
        let mut ui = Self {
            metrics,
            colors,
            modes,
            fake,
            test,
            path,
            ko,
            enabled,
            web,
            system,
            share,
            remain,
            show_reset,
            interval,
            usage,
            shared,
            item: NSStatusBar::systemStatusBar().statusItemWithLength(-1.),
            parts: vec![],
            pop,
            view,
            ctl_sigs: vec![],
            bar_key: String::new(),
            show_settings: false,
            preview_unconnected: false,
            preview_settings_only: false,
            details_open: [false; 4],
            sensors_open: false,
            login_on: update::login_enabled(),
            value: -1,
            guide,
            guide_content,
            guide_bar,
            guide_sigs: [vec![], vec![]],
            guide_step: 0,
            guide_login: update::login_enabled() || update::can_install_here(),
            panel_header,
            panel_hint,
            panel_warning,
            panel_source,
            panel_rule,
            page: 0,
            key,
            panel,
            output,
            cost,
            copy,
            result: String::new(),
            events: None,
            notice,
            top: None,
            processes: vec![],
            counter: 0,
            step: 0,
            update: update::Updater::new(auto),
            missing: false,
            shortcut,
        };
        ui.bars(d);
        ui.layout(d);
        ui.render(d);
        if !fake && !NSUserDefaults::standardUserDefaults().boolForKey(&s("onboarded")) {
            ui.open_guide(d);
        }
        ui
    }
    fn bars(&mut self, d: &Delegate) {
        if !self.fake {
            self.item.setAutosaveName(Some(&s("AIUsage.usage")))
        }
        self.item.setVisible(true);
        if let Some(b) = self.item.button(mt()) {
            unsafe {
                b.setTarget(Some(d));
                b.setAction(Some(sel!(press:)))
            }
        }
    }
    /// A part's frame in the button, which centres the image.
    fn part_rect(&self, b: &NSView, (_, x, w): (isize, f64, f64)) -> NSRect {
        let bounds = b.bounds();
        let image = self.parts.last().map_or(0., |p| p.1 + p.2);
        rect((bounds.size.width - image) / 2. + x, bounds.origin.y, w, bounds.size.height)
    }
    /// The part that was clicked. Without a mouse event (VoiceOver, keyboard) it is the usage part.
    fn clicked_part(&self, b: &NSView) -> isize {
        let Some(e) = NSApplication::sharedApplication(mt()).currentEvent() else { return 0 };
        if ![NSEventType::LeftMouseDown, NSEventType::LeftMouseUp].contains(&e.r#type()) {
            return 0;
        }
        let x = b.convertPoint_fromView(e.locationInWindow(), None).x;
        let left = self.part_rect(b, (0, 0., 0.)).origin.x;
        part_at(&self.parts, x - left).map_or(0, |p| p.0)
    }
    fn layout(&mut self, d: &Delegate) {
        let k = self.ko;
        self.copy
            .setTitle(&s(t(k, "번역문 복사", "Copy translation")));
        self.panel_header
            .setStringValue(&s(&format!("{} · {}", t(k, "한국어 번역", "Translate to Korean"), self.model_label())));
        self.panel_hint.setStringValue(&s(t(k, "Esc 닫기", "Esc to close")));
        self.build(d);
    }
    /// Opens (or brings forward) the first-run guide at its first step.
    fn open_guide(&mut self, d: &Delegate) {
        self.pop.close();
        if !self.guide.isVisible() {
            self.guide_step = 0;
            self.guide.setTitle(&s(t(self.ko, "AI Usage 시작하기", "Welcome to AI Usage")));
            self.guide.center();
        }
        self.build_guide(d);
        if self.fake {
            self.guide.orderFront(None)
        } else {
            #[allow(deprecated)]
            NSApplication::sharedApplication(mt()).activateIgnoringOtherApps(true);
            self.guide.makeKeyAndOrderFront(None)
        }
    }
    fn build_guide(&mut self, d: &Delegate) {
        let ai = lock(&self.shared).ai.clone();
        let blocks = self.blocks(&ai);
        let (content, bar) = self.guide_pages(d, &blocks);
        let h = (content.y + 8.).max(pages::GUIDE_H - 62. - 32.);
        self.guide_content.setFrameSize(NSSize::new(pages::GUIDE_W, h));
        let [a, b] = &mut self.guide_sigs;
        pages::apply(&self.guide_content, a, content);
        pages::apply(&self.guide_bar, b, bar);
    }
    fn model_label(&self) -> &'static str {
        if self.fake {
            "Haiku 5.5"
        } else if self.ko {
            tr::model().label
        } else {
            tr::model().label_en
        }
    }
    /// The Claude / Codex menu bar blocks, as StatusImage.blocks builds them.
    fn blocks(&self, ai: &Value) -> Vec<look::Block> {
        let now = chrono::Utc::now().timestamp();
        let mut out = vec![];
        for row in ai.as_array().into_iter().flatten().take(2) {
            let p = usize::from(row["provider"] == "codex");
            let windows = row["windows"].as_array().map(Vec::as_slice).unwrap_or_default();
            let flag = if row["error"].is_string() { "!" } else { "" };
            let value = |w: &Value| pages::pct(&w[if self.remain { "remaining_percent" } else { "used_percent" }]);
            let countdown = |w: &Value| {
                w["resets_at"]
                    .as_str()
                    .filter(|_| self.show_reset)
                    .and_then(|v| chrono::DateTime::parse_from_rfc3339(v).ok())
                    .map(|d| {
                        let h = (d.timestamp() - now).max(0) / 3600;
                        format!("{}d {}h", h / 24, h % 24)
                    })
                    .unwrap_or_default()
            };
            let weekly = windows.iter().find(|w| w["kind"] == "weekly");
            let session = windows.iter().find(|w| w["kind"] == "session_5h");
            let block = |top: String, bottom: String, equal| look::Block { provider: p, top, bottom, equal };
            out.push(if !row["fetched_at"].is_string() {
                block(String::new(), (if flag.is_empty() { "…" } else { "!" }).into(), false)
            } else {
                match (self.modes[p], session, weekly) {
                    (2, Some(a), Some(b)) => block(format!("5h {}", value(a)), format!("7d {}{flag}", value(b)), true),
                    (1, Some(a), _) => block(countdown(a), format!("{}{flag}", value(a)), false),
                    _ => match weekly.or(session).or(windows.first()) {
                        Some(w) => block(countdown(w), format!("{}{flag}", value(w)), false),
                        None => block(String::new(), "…".into(), false),
                    },
                }
            });
        }
        out
    }
    /// Menu bar label, value and alert level for system item `i` (KEYS order).
    fn metric_view(&self, sys: &Value, i: usize) -> (String, String, Option<(String, String)>, Value) {
        let k = self.ko;
        let key = KEYS[i];
        let level = sys[key]["level"].clone();
        match key {
            "network" => {
                let n = &sys["network"];
                (
                    String::new(),
                    String::new(),
                    Some((pages::rate_text(&n["upload_bytes_per_second"]), pages::rate_text(&n["download_bytes_per_second"]))),
                    n["internet"]["level"].clone(),
                )
            }
            "sensors" => (
                t(k, "온도", "TEMP").into(),
                sys["sensors"]["cpu_max_c"].as_f64().filter(|x| x.is_finite()).map_or("–".into(), |x| format!("{}°", x.round() as i64)),
                None,
                level,
            ),
            _ => {
                let field = ["usage_percent", "used_percent", "used_percent", "", "utilization_percent"][i];
                (METRICS[i].into(), pages::pct(&sys[key][field]), None, level)
            }
        }
    }
    fn render(&mut self, d: &Delegate) {
        let (ai, snap) = {
            let data = lock(&self.shared);
            (data.ai.clone(), data.snap.clone())
        };
        let sys = &snap["system"];
        let blocks = self.blocks(&ai);
        if let Some(b) = self.item.button(mt()) {
            if self.fake && !self.test {
                if b.title().to_string() != "AI 시험" {
                    b.setTitle(&s("AI 시험"))
                }
            } else {
                self.render_bar(&b, sys, &blocks);
            }
        }
        if self.pop.isShown() || self.test {
            self.build(d);
        }
    }
    fn render_bar(&mut self, b: &NSStatusBarButton, sys: &Value, blocks: &[look::Block]) {
        let dark = look::is_dark(b);
        let mut key = format!("{blocks:?}{dark}{}", self.colors);
        let mut tips = vec![];
        let mut shown = vec![];
        for tag in BAR {
            if tag == 0 {
                tips.extend(blocks.iter().map(|x| format!("{} {} · {}", ["Claude", "Codex"][x.provider], x.bottom, x.top)));
                shown.push((tag, None));
                continue;
            }
            let i = metric_index(tag);
            if !self.system || !self.metrics[i] {
                continue;
            }
            let view = self.metric_view(sys, i);
            key += &format!("{tag}{view:?}");
            tips.push(match &view.2 {
                Some((up, down)) => format!("↑ {up}  ↓ {down}"),
                None => format!("{} {}", view.0, view.1),
            });
            shown.push((tag, Some(view)));
        }
        if self.bar_key == key {
            return;
        }
        let images: Vec<_> = shown
            .into_iter()
            .map(|(tag, view)| {
                let image = match view {
                    None => look::status_image(blocks, dark),
                    Some((label, value, net, level)) => {
                        let alert = if self.colors { level.as_str().and_then(|l| look::alert_color(l, dark)) } else { None };
                        look::system_image(&label, &value, net, alert, dark)
                    }
                };
                (tag, image)
            })
            .collect();
        let (image, parts) = look::strip(images);
        b.setTitle(&s(""));
        b.setImagePosition(NSCellImagePosition::ImageOnly);
        b.setImage(Some(&image));
        b.setToolTip(Some(&s(&tips.join("\n"))));
        self.parts = parts;
        self.bar_key = key;
    }
    fn press(&mut self, d: &Delegate, tag: isize) {
        let k = self.ko;
        let prefs = (!self.fake).then(NSUserDefaults::standardUserDefaults);
        let flag = |key: &str, b: bool| {
            if let Some(p) = &prefs {
                p.setBool_forKey(b, &s(key))
            }
        };
        match tag {
            0..=4 | 25 | 26 => {
                if self.pop.isShown() && self.page == tag {
                    self.pop.close();
                    return;
                }
                // Another part's popover closes first so the new one opens under its own part.
                if self.pop.isShown() {
                    self.pop.close();
                }
                self.page = tag;
                self.processes.clear();
                self.top = None;
                if (1..=4).contains(&tag) && !self.fake {
                    self.refresh_top(tag);
                }
                self.usage.refresh_if_stale();
                self.layout(d);
                let part = self.parts.iter().copied().find(|p| p.0 == tag).or(self.parts.last().copied());
                if let (false, Some(b)) = (self.pop.isShown(), self.item.button(mt())) {
                    // As the Swift app: active, so pickers and default buttons show the accent colour.
                    if !self.fake {
                        #[allow(deprecated)]
                        NSApplication::sharedApplication(mt()).activateIgnoringOtherApps(true);
                    }
                    self.pop.showRelativeToRect_ofView_preferredEdge(
                        part.map_or(b.bounds(), |p| self.part_rect(&b, p)),
                        &b,
                        NSRectEdge::MinY,
                    );
                    if !self.fake {
                        if let Some(w) = self.view.window() {
                            w.makeKeyWindow()
                        }
                    }
                }
                self.render(d);
                return;
            }
            5 => {
                self.show_settings = !self.show_settings;
                self.login_on = update::login_enabled();
            }
            60 if !self.fake => {
                NSWorkspace::sharedWorkspace().openURL(&NSURL::fileURLWithPath(&s(
                    "/System/Applications/Utilities/Activity Monitor.app",
                )));
            }
            61 => self.sensors_open = !self.sensors_open,
            8 => {
                self.open_guide(d);
                return;
            }
            80 => self.guide_step = self.guide_step.saturating_sub(1),
            81 if self.guide_step < 2 => self.guide_step += 1,
            81 => {
                if self.update.can_install() && self.guide_login != update::login_enabled() && !self.fake {
                    self.notice = update::toggle_login(k).into();
                    self.login_on = update::login_enabled();
                }
                flag("onboarded", true);
                self.guide.orderOut(None);
            }
            82 => self.guide_step = 2,
            83 => self.guide_login = !self.guide_login,
            62 if !self.fake => {
                if let Some(tag) = self.update.available() {
                    let url = format!("https://github.com/seanwoo-personal/ai-usage/releases/tag/{tag}");
                    if let Some(url) = NSURL::URLWithString(&s(&url)) {
                        NSWorkspace::sharedWorkspace().openURL(&url);
                    }
                }
            }
            70..=73 => self.details_open[tag as usize - 70] = !self.details_open[tag as usize - 70],
            50..=55 => {
                let i = tag as usize - 50;
                self.metrics[i] = !self.metrics[i];
                if let Some(p) = prefs {
                    let list: Vec<_> = KEYS
                        .iter()
                        .enumerate()
                        .filter(|(i, _)| self.metrics[*i])
                        .map(|(_, k)| s(k))
                        .collect();
                    unsafe {
                        p.setObject_forKey(
                            Some(&NSArray::from_retained_slice(&list)),
                            &s("systemMetrics"),
                        )
                    }
                }
            }
            56 => {
                self.colors = !self.colors;
                flag("systemColors", self.colors)
            }
            57 | 58 => {
                let i = tag as usize - 57;
                self.modes[i] = if (0..3).contains(&self.value) {
                    self.value as usize
                } else {
                    (self.modes[i] + 1) % 3
                };
                if let Some(p) = prefs {
                    unsafe {
                        p.setObject_forKey(
                            Some(&s(MODES[self.modes[i]])),
                            &s(&format!("barMode.{}", PROVIDERS[i])),
                        )
                    }
                }
            }

            23 if !self.fake => {
                let mut data = lock(&self.shared);
                data.internet = !data.internet;
                flag("internetCheck", data.internet)
            }
            24 if !self.fake => {
                self.notice = update::toggle_login(k).into();
                self.login_on = update::login_enabled();
            }
            40..=45 => {
                let i = (tag as usize - 40) / 3;
                let p = PROVIDERS[i];
                if (tag - 40) % 3 == 1 {
                    self.notice = self.usage.web_login(p).err().unwrap_or_default()
                } else {
                    self.usage.enable(p, (tag - 40) % 3 == 0)
                }
                self.sync_connections();
            }
            9 => {
                self.system = !self.system;
                flag("showSystem", self.system);
            }
            10 => {
                self.share = !self.share;
                flag("shareStatus", self.share);
                let mut data = lock(&self.shared);
                data.share = self.share;
                if !self.share {
                    if let Err(e) = std::fs::remove_file(&self.path) {
                        data.error = e.kind() != std::io::ErrorKind::NotFound
                    }
                }
            }
            11 => {
                self.remain = if (0..2).contains(&self.value) {
                    self.value == 0
                } else {
                    !self.remain
                };
                flag("showRemaining", self.remain)
            }
            12 => {
                self.show_reset = !self.show_reset;
                flag("showResetInBar", self.show_reset)
            }
            13 => {
                const CHOICES: [i64; 7] = [1, 3, 5, 10, 15, 30, 60];
                self.interval = match self.interval {
                    _ if (0..7).contains(&self.value) => CHOICES[self.value as usize],
                    1 => 3,
                    3 => 5,
                    5 => 10,
                    10 => 15,
                    15 => 30,
                    30 => 60,
                    _ => 1,
                };
                self.usage.set_refresh_minutes(self.interval);
                if let Some(p) = prefs {
                    p.setInteger_forKey(self.interval as isize, &s("refreshMinutes"))
                }
            }
            14 => {
                self.ko = !k;
                flag("useKorean", self.ko);
                self.usage.set_korean(self.ko);
                tr::set_korean(self.ko)
            }
            15 if !self.fake => {
                self.pop.close();
                self.notice = tr::edit_hotkey().err().unwrap_or_default();
                self.shortcut = tr::hotkey_label()
            }
            16 if !self.fake => {
                let i = tr::MODELS
                    .iter()
                    .position(|x| x.id == tr::model().id)
                    .unwrap_or(0);
                tr::set_model((i + 1) % tr::MODELS.len())
            }
            17 if !self.fake => {
                let key = self.key.stringValue().to_string();
                self.key.setStringValue(&s(""));
                self.notice = tr::save_key(key.trim())
                    .err()
                    .unwrap_or_else(|| t(k, "저장했습니다.", "Saved.").into())
            }
            18 => {
                self.update.auto = !self.update.auto;
                flag("autoCheckUpdates", self.update.auto)
            }
            19 if !self.fake => self.notice = self.update.request(k),
            20 => self.usage.refresh(),
            21 => NSApplication::sharedApplication(mt()).terminate(None),
            30 => {
                self.pop.close();
                hotkey();
                return;
            }
            31 if !self.result.is_empty() => {
                if !self.fake {
                    if let Err(e) = tr::copy(&self.result) {
                        self.panel_warning.setStringValue(&s(&e));
                        self.fit_panel();
                        return;
                    }
                }
                self.close();
                return;
            }
            32 => {
                self.close();
                return;
            }
            _ => return,
        }
        self.layout(d);
        self.render(d);
        if self.guide.isVisible() {
            self.build_guide(d)
        }
    }
    fn refresh_top(&mut self, tag: isize) {
        let (tx, rx) = mpsc::channel();
        self.top = Some(rx);
        std::thread::spawn(move || {
            let _ = tx.send(mac::top(
                ["cpu", "memory", "disk", "network"][tag as usize - 1],
                5,
            ));
        });
    }
    fn sync_connections(&mut self) {
        for (i, p) in PROVIDERS.iter().enumerate() {
            let mode = self.usage.connection(p);
            if self.web[i] != (mode == "web") || self.enabled[i] != (mode == "cli") {
                self.web[i] = mode == "web";
                self.enabled[i] = mode == "cli";
                if !self.fake {
                    unsafe {
                        NSUserDefaults::standardUserDefaults()
                            .setObject_forKey(Some(&s(mode)), &s(&format!("connection.{p}")))
                    }
                }
            }
        }
    }
    fn reposition(&self) {
        let pt = NSEvent::mouseLocation();
        for screen in NSScreen::screens(mt()).iter() {
            let f = screen.visibleFrame();
            let a = f.origin;
            let w = f.size;
            if pt.x >= a.x && pt.y >= a.y && pt.x <= a.x + w.width && pt.y <= a.y + w.height {
                let size = self.panel.frame().size;
                self.panel.setFrameOrigin(NSPoint::new(
                    (pt.x + 12.).min(a.x + w.width - size.width).max(a.x),
                    (pt.y - size.height - 12.)
                        .max(a.y)
                        .min(a.y + w.height - size.height),
                ));
                return;
            }
        }
        self.panel.center()
    }
    fn close(&mut self) {
        self.events = None;
        self.panel.orderOut(None);
        self.output.setString(&s(""));
        self.panel_source.setStringValue(&s(""));
        self.panel_warning.setStringValue(&s(""));
        self.result.clear()
    }
    /// TranslateView layout: header, warning, source, rule, translation, copy · usage footer.
    /// The panel grows with the text up to 600 points, then scrolls; its top edge stays put.
    fn fit_panel(&self) {
        let (w, pad) = (440., 14.);
        let inner = w - 2. * pad;
        let fit = |l: &NSTextField| {
            l.setPreferredMaxLayoutWidth(inner);
            let size: NSSize = unsafe { msg_send![l, fittingSize] };
            size.height.ceil()
        };
        let text_h = unsafe {
            let lm: R<objc2::runtime::AnyObject> = msg_send![&*self.output, layoutManager];
            let tc: R<objc2::runtime::AnyObject> = msg_send![&*self.output, textContainer];
            let _: () = msg_send![&*lm, ensureLayoutForTextContainer: &*tc];
            let used: NSRect = msg_send![&*lm, usedRectForTextContainer: &*tc];
            used.size.height.ceil().max(17.)
        };
        let warning = !self.panel_warning.stringValue().to_string().is_empty();
        let source = !self.panel_source.stringValue().to_string().is_empty();
        self.panel_warning.setHidden(!warning);
        self.panel_source.setHidden(!source);
        self.panel_rule.setHidden(!source);
        let head_h = fit(&self.panel_header);
        let warn_h = if warning { fit(&self.panel_warning) + 10. } else { 0. };
        let src_h = if source { fit(&self.panel_source) + 10. + 1. + 10. } else { 0. };
        self.copy.sizeToFit();
        let copy = self.copy.frame().size;
        let fixed = pad + head_h + warn_h + 10. + src_h + 10. + copy.height + pad;
        let body = text_h.min(600. - fixed).max(17.);
        // The content view runs under the transparent title bar; lay out below it, as SwiftUI does.
        let bar = (self.panel.frame().size.height - self.panel.contentLayoutRect().size.height).max(0.);
        let height = fixed + body + bar;
        // Place from the top in AppKit's bottom-up coordinates.
        let mut top = height - bar - pad;
        let put = |v: &NSView, top: f64, x: f64, h: f64, width: f64| {
            v.setFrame(rect(x, top - h, width, h));
        };
        put(&self.panel_header, top, pad, head_h, inner);
        let hint: NSSize = unsafe { msg_send![&*self.panel_hint, fittingSize] };
        self.panel_hint.setFrame(rect(w - pad - hint.width.ceil(), top - head_h, hint.width.ceil(), head_h));
        top -= head_h + 10.;
        if warning {
            put(&self.panel_warning, top, pad, warn_h - 10., inner);
            top -= warn_h;
        }
        if source {
            let h = src_h - 21.;
            put(&self.panel_source, top, pad, h, inner);
            top -= h + 10.;
            put(&self.panel_rule, top, pad, 1., inner);
            top -= 11.;
        }
        if let Some(scroll) = self.output.enclosingScrollView() {
            scroll.setFrame(rect(pad, top - body, inner, body));
            scroll.setHasVerticalScroller(text_h > body);
        }
        self.output.setFrameSize(NSSize::new(inner, text_h.max(body)));
        top -= body + 10.;
        self.copy.setFrame(rect(pad, top - copy.height, copy.width, copy.height));
        let cost_h = fit(&self.cost);
        self.cost.setFrame(rect(pad + copy.width + 8., top - copy.height / 2. - cost_h / 2., inner - copy.width - 8., cost_h));
        let old = self.panel.frame();
        self.panel.setContentSize(NSSize::new(w, height));
        let new = self.panel.frame();
        if self.panel.isVisible() {
            self.panel.setFrameOrigin(NSPoint::new(old.origin.x, old.origin.y + old.size.height - new.size.height));
        }
    }
    fn wake(&mut self) {
        self.usage.refresh_if_stale();
        self.reposition();
        if !self.fake {
            tr::retry_hotkey()
        }
    }
    fn tick(&mut self, d: &Delegate) {
        self.counter += 1;
        if self.counter % 5 == 1 {
            let ai = self.usage.tick();
            self.sync_connections();
            lock(&self.shared).ai = ai;
            if !self.fake {
                if self.pop.isShown()
                    && (1..=4).contains(&self.page)
                    && self.top.is_none()
                    && self.counter % 30 == 1
                {
                    self.refresh_top(self.page)
                }
                if self.counter % 20 == 1 {
                    tr::retry_hotkey();
                    self.shortcut = tr::hotkey_label()
                }
                if let Some(msg) = self.update.poll(self.ko) {
                    self.notice = msg;
                    if self.show_settings {
                        self.layout(d)
                    }
                }
            }
            if let Some(v) = self.top.as_ref().and_then(|rx| rx.try_recv().ok()) {
                self.top = None;
                self.processes = v["processes"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|p| {
                        (
                            p["name"].as_str().unwrap_or("").to_string(),
                            p["display"].as_str().unwrap_or("").to_string(),
                            p["pid"].as_i64().unwrap_or(0),
                        )
                    })
                    .collect();
            }
            self.render(d);
        }
        if EXTERNAL.swap(false, Ordering::AcqRel) && !self.fake {
            let alert = NSAlert::new(mt());
            alert.setMessageText(&s(t(
                self.ko,
                "선택한 글 또는 클립보드 내용을 Anthropic에 보내 번역할까요?",
                "Send selected or clipboard text to Anthropic for translation?",
            )));
            alert.addButtonWithTitle(&s(t(self.ko, "취소", "Cancel")));
            alert.addButtonWithTitle(&s(t(self.ko, "번역", "Translate")));
            if alert.runModal() == 1001 {
                hotkey()
            }
        }
        if TRANSLATE.swap(false, Ordering::AcqRel) {
            self.result.clear();
            self.copy.setEnabled(false);
            self.output.setTextColor(Some(&NSColor::secondaryLabelColor()));
            self.output
                .setString(&s(t(self.ko, "번역 중…", "Translating…")));
            self.cost.setStringValue(&s(""));
            self.panel_warning.setStringValue(&s(""));
            self.panel_source.setStringValue(&s(""));
            self.fit_panel();
            self.events = Some(if self.fake {
                tr::fake_start(self.missing, false)
            } else {
                tr::start()
            });
        }
        while let Some(e) = self.events.as_ref().and_then(|rx| rx.try_recv().ok()) {
            match e {
                tr::Event::Source(source) => self.panel_source.setStringValue(&s(&source)),
                tr::Event::Partial(text) => {
                    self.output.setTextColor(Some(&NSColor::labelColor()));
                    self.output.setString(&s(&text))
                }
                tr::Event::Warning(text) => self.panel_warning.setStringValue(&s(&text)),
                tr::Event::Error(text) => {
                    self.output.setTextColor(Some(&NSColor::systemOrangeColor()));
                    self.output.setString(&s(&text));
                    self.events = None
                }
                tr::Event::Done { text, footer } => {
                    self.output.setTextColor(Some(&NSColor::labelColor()));
                    self.output.setString(&s(&text));
                    self.result = text;
                    self.copy.setEnabled(true);
                    self.cost.setStringValue(&s(&footer));
                    self.events = None
                }
            }
            self.fit_panel();
            if !self.panel.isVisible() {
                self.reposition();
                if self.fake {
                    self.panel.orderBack(None)
                } else {
                    #[allow(deprecated)]
                    NSApplication::sharedApplication(mt()).activateIgnoringOtherApps(true);
                    self.panel.makeKeyAndOrderFront(None)
                }
            }
        }
    }
}
fn e2e() -> bool {
    std::env::args().nth(1).as_deref() == Some("--e2e")
}
fn fake() -> bool {
    matches!(std::env::args().nth(1).as_deref(), Some("--e2e" | "--soak"))
}
fn path() -> PathBuf {
    if let Some(dir) = std::env::var_os("AIUSAGE_TEST_DIR").filter(|_| {
        fake()
            || std::env::args()
                .nth(1)
                .is_some_and(|a| matches!(a.as_str(), "mcp" | "status" | "top"))
    }) {
        return PathBuf::from(dir).join("status.json");
    }
    assert!(!fake(), "isolated directory required");
    PathBuf::from(std::env::var_os("HOME").expect("HOME"))
        .join("Library/Application Support/AI Usage/status.json")
}
const PANIC_LOG_LIMIT: u64 = 1 << 20;
fn panic_log() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("AIUSAGE_TEST_DIR") {
        return Some(PathBuf::from(dir).join("panic.log"));
    }
    if fake() {
        return None;
    }
    Some(PathBuf::from(std::env::var_os("HOME")?).join("Library/Logs/AI Usage/panic.log"))
}
/// Keeps each file at most `limit` bytes. The previous file is kept as `.1`.
fn append_capped(path: &Path, line: &str, limit: u64) -> std::io::Result<()> {
    use std::{
        io::Write,
        os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    };
    let mut end = line.len().min(limit as usize);
    while !line.is_char_boundary(end) {
        end -= 1;
    }
    let line = &line[..end];
    if let Some(dir) = path.parent() {
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)?;
    }
    let size = std::fs::metadata(path).map_or(0, |m| m.len());
    if size + line.len() as u64 > limit {
        let mut old = path.as_os_str().to_owned();
        old.push(".1");
        if std::fs::rename(path, old).is_err() {
            std::fs::write(path, "")?;
        }
    }
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(path)?
        .write_all(line.as_bytes())
}
fn panic_line(thread: Option<&str>, location: &str, payload: &dyn std::any::Any) -> String {
    let message = payload
        .downcast_ref::<&str>()
        .copied()
        .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
        .unwrap_or("non-string panic payload");
    let message: String = message.chars().take(4000).collect();
    format!(
        "{} thread={} at {location}: {}\n",
        chrono::Local::now().to_rfc3339(),
        thread.unwrap_or("unnamed"),
        message.replace('\n', " | ")
    )
}
// Never panics itself. A failed write still leaves the default stderr message.
fn install_panic_hook() {
    let default = std::panic::take_hook();
    let log = panic_log();
    std::panic::set_hook(Box::new(move |info| {
        if let Some(path) = &log {
            let location = info
                .location()
                .map_or_else(|| "unknown".into(), |l| l.to_string());
            let line = panic_line(std::thread::current().name(), &location, info.payload());
            let _ = append_capped(path, &line, PANIC_LOG_LIMIT);
        }
        default(info)
    }));
}
fn main() {
    install_panic_hook();
    let args: Vec<_> = std::env::args().skip(1).collect();
    if !args.is_empty() && !fake() && !args[0].starts_with("-psn_") && !args[0].starts_with("-NS") {
        // CLI and MCP end quietly when the reader closes the pipe instead of panicking in println!.
        unsafe { libc::signal(libc::SIGPIPE, libc::SIG_DFL) };
        std::process::exit(mac::cli(&args, &path()))
    }
    let app = NSApplication::sharedApplication(mt());
    if !fake()
        && NSRunningApplication::runningApplicationsWithBundleIdentifier(&s("com.sean.aiusage"))
            .iter()
            .any(|other| other.processIdentifier() != std::process::id() as i32)
    {
        eprintln!("AI Usage is already running.");
        return;
    }
    if fake() {
        // AIUSAGE_APPEARANCE=light shows the isolated run in the light appearance (screenshots).
        let light = std::env::var("AIUSAGE_APPEARANCE").is_ok_and(|v| v == "light");
        let name = unsafe { if light { NSAppearanceNameAqua } else { NSAppearanceNameDarkAqua } };
        app.setAppearance(NSAppearance::appearanceNamed(name).as_deref());
    }
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    let d: R<Delegate> = unsafe { msg_send![Delegate::alloc(mt()), init] };
    app.setDelegate(Some(ProtocolObject::from_ref(&*d)));
    app.run()
}

// Exercise the real AppKit controls on the run loop without synthesizing global input.
/// Draws `view` and its controls on a solid popover background at 2x, in the given appearance.
fn capture_png(view: &NSView, file: &Path, dark: bool) {
    use objc2::runtime::AnyObject;
    let names = unsafe { [NSAppearanceNameAqua, NSAppearanceNameDarkAqua] };
    let old = view.appearance();
    view.setAppearance(NSAppearance::appearanceNamed(names[usize::from(dark)]).as_deref());
    view.layoutSubtreeIfNeeded();
    let size = view.bounds().size;
    unsafe {
        let rep: R<NSBitmapImageRep> = msg_send![NSBitmapImageRep::alloc(), initWithBitmapDataPlanes: std::ptr::null_mut::<*mut u8>(),
            pixelsWide: (size.width * 2.) as isize, pixelsHigh: (size.height * 2.) as isize,
            bitsPerSample: 8isize, samplesPerPixel: 4isize, hasAlpha: true, isPlanar: false,
            colorSpaceName: &*s("NSDeviceRGBColorSpace"), bytesPerRow: 0isize, bitsPerPixel: 0isize];
        rep.setSize(size);
        let ctx: R<AnyObject> = msg_send![objc2::class!(NSGraphicsContext), graphicsContextWithBitmapImageRep: &*rep];
        let _: () = msg_send![objc2::class!(NSGraphicsContext), saveGraphicsState];
        let _: () = msg_send![objc2::class!(NSGraphicsContext), setCurrentContext: &*ctx];
        NSColor::colorWithWhite_alpha(if dark { 0.16 } else { 0.97 }, 1.).setFill();
        NSRectFill(NSRect::new(NSPoint::ZERO, size));
        look::set_flat(true);
        let _: () = msg_send![view, displayRectIgnoringOpacity: view.bounds(), inContext: &*ctx];
        look::set_flat(false);
        let _: () = msg_send![objc2::class!(NSGraphicsContext), restoreGraphicsState];
        let png = rep.representationUsingType_properties(NSBitmapImageFileType::PNG, &NSDictionary::new()).unwrap();
        std::fs::write(file, png.to_vec()).unwrap();
    }
    view.setAppearance(old.as_deref());
}
/// A menu bar image on a 22-point light or dark strip, the way the Swift harness draws StatusImage.
fn capture_bar(img: &NSImage, file: &Path, dark: bool) {
    let size = img.size();
    let strip = look::Canvas::new(mt(), rect(0., 0., size.width + 8., 22.));
    let bg = NSColor::colorWithWhite_alpha(if dark { 0.15 } else { 0.93 }, 1.);
    strip.set(vec![
        look::Cmd::Fill { r: rect(0., 0., size.width + 8., 22.), radius: 0., color: bg.into() },
        look::Cmd::Image { r: rect(4., 0., size.width, size.height), img: img.retain() },
    ]);
    capture_png(&strip, file, dark);
}
fn capture(view: &NSView, name: &str) {
    capture_png(view, &path().with_file_name(name), true);
}
/// AIUSAGE_RENDER=<dir>: every page, the menu bar items and the translation panel, light and dark.
fn render_all(u: &mut Ui, d: &Delegate, dir: &Path) {
    let ko = u.ko;
    u.ko = true;
    let side = |dark: bool| if dark { "dark" } else { "light" };
    for (name, page, settings, empty) in [
        ("popover", 0, false, false),
        ("settings", 0, true, false),
        ("popover_empty", 0, false, true),
        ("detail_cpu", 1, false, false),
        ("detail_memory", 2, false, false),
        ("detail_disk", 3, false, false),
        ("detail_network", 4, false, false),
        ("detail_gpu", 25, false, false),
        ("detail_sensors", 26, false, false),
    ] {
        (u.page, u.show_settings, u.preview_unconnected) = (page, settings, empty);
        u.preview_settings_only = name == "settings";
        // Default menu bar items (the e2e run turns all six on), as in the Swift harness.
        if name == "settings" {
            u.metrics = [true, true, true, true, false, false];
        }
        u.processes.clear();
        if (1..=4).contains(&page) {
            let v = mac::top(["cpu", "memory", "disk", "network"][page as usize - 1], 5);
            u.processes = v["processes"].as_array().into_iter().flatten()
                .map(|p| (p["name"].as_str().unwrap_or("").into(), p["display"].as_str().unwrap_or("").into(), p["pid"].as_i64().unwrap_or(0)))
                .collect();
        }
        for dark in [false, true] {
            u.build(d);
            capture_png(&u.view, &dir.join(format!("{name}_{}.png", side(dark))), dark);
        }
    }
    (u.page, u.show_settings, u.preview_unconnected, u.preview_settings_only) = (0, false, false, false);
    u.metrics = [true; 6];
    // Same fixture as the Swift harness.
    let blocks = [
        look::Block { provider: 0, top: "3d 7h".into(), bottom: "58%".into(), equal: false },
        look::Block { provider: 1, top: "4d 14h".into(), bottom: "65%".into(), equal: false },
    ];
    for dark in [false, true] {
        capture_bar(&look::status_image(&blocks, dark), &dir.join(format!("menubar_ai_{}.png", side(dark))), dark);
        for (name, label, value, level) in [
            ("cpu", "CPU", "43%", ""),
            ("gpu", "GPU", "68%", ""),
            ("ram", "RAM", "84%", ""),
            ("ssd", "SSD", "87%", ""),
            ("temp", "온도", "92°", "warning"),
        ] {
            let img = look::system_image(label, value, None, look::alert_color(level, dark), dark);
            capture_bar(&img, &dir.join(format!("menubar_{name}_{}.png", side(dark))), dark);
        }
        let net = Some((pages::rate_text(&Value::from(42000.)), pages::rate_text(&Value::from(32000.))));
        capture_bar(&look::system_image("", "", net, None, dark), &dir.join(format!("menubar_net_{}.png", side(dark))), dark);
    }
    u.panel_header.setStringValue(&s("한국어 번역 · Haiku 4.5"));
    u.panel_hint.setStringValue(&s("Esc 닫기"));
    u.panel_source.setStringValue(&s("Hello, how are you?"));
    u.panel_warning.setStringValue(&s(""));
    u.output.setTextColor(Some(&NSColor::labelColor()));
    u.output.setString(&s("안녕하세요, 어떻게 지내세요?"));
    u.copy.setTitle(&s("번역문 복사"));
    u.copy.setEnabled(true);
    u.cost.setStringValue(&s("이번 달 12회 · $0.01"));
    u.fit_panel();
    for dark in [false, true] {
        capture_png(&u.panel.contentView().unwrap(), &dir.join(format!("translation_{}.png", side(dark))), dark);
    }
    // First-run guide, each step, the whole window content.
    let step = u.guide_step;
    for n in 0..3 {
        u.guide_step = n;
        u.build_guide(d);
        for dark in [false, true] {
            capture_png(&u.guide.contentView().unwrap(), &dir.join(format!("onboarding_step{n}_{}.png", side(dark))), dark);
        }
    }
    u.guide_step = step;
    // Web login window: header over an empty view (no WebKit session).
    let login = ai_usage::usage::preview_login("claude", true);
    for dark in [false, true] {
        capture_png(&login.contentView().unwrap(), &dir.join(format!("web_login_{}.png", side(dark))), dark);
    }
    login.close();
    u.ko = ko;
    u.processes.clear();
    u.close();
    u.layout(d);
}
/// Sends this app a mouse click on one part of the item; the real pointer doesn't move.
fn click_part(u: &Ui, tag: isize) {
    let b = u.item.button(mt()).unwrap();
    let r = u.part_rect(&b, *u.parts.iter().find(|p| p.0 == tag).unwrap());
    let centre = NSPoint::new(r.origin.x + r.size.width / 2., r.origin.y + r.size.height / 2.);
    let at = b.convertPoint_toView(centre, None);
    let app = NSApplication::sharedApplication(mt());
    for kind in [NSEventType::LeftMouseDown, NSEventType::LeftMouseUp] {
        let time = NSProcessInfo::processInfo().systemUptime();
        let e = NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
            kind, at, NSEventModifierFlags::empty(), time, b.window().unwrap().windowNumber(), None, 0, 1, 1.,
        );
        app.postEvent_atStart(&e.unwrap(), false);
    }
}
fn exercise(d: &Delegate) {
    let mut click: Option<R<NSButton>> = None;
    let mut simulate_wake = false;
    let mut resign = false;
    with_ui(|u| {
        if !u.test {
            return;
        }
        // AIUSAGE_E2E_PAUSE=<seconds> holds each step so a person or screencapture can see it.
        let pause = std::env::var("AIUSAGE_E2E_PAUSE").ok().and_then(|v| v.parse::<f64>().ok()).unwrap_or(0.);
        if u.counter > 180 + (pause * 10. * 17.) as usize {
            eprintln!("E2E timeout at {}", u.step);
            std::process::exit(2)
        }
        if u.counter % 2 != 0 {
            return;
        }
        thread_local! {static LAST: std::cell::Cell<Option<Instant>> = const {std::cell::Cell::new(None)};}
        if pause > 0. && LAST.get().is_some_and(|t| t.elapsed().as_secs_f64() < pause) {
            return;
        }
        let tag = match u.step {
            0 => {
                if !u.path.exists() || u.counter < 12 {
                    return;
                }
                // The item is an image now; its tooltip carries the same text.
                assert_eq!(u.parts.iter().map(|p| p.0).collect::<Vec<_>>(), BAR);
                assert!(u.item
                    .button(mt())
                    .unwrap()
                    .toolTip()
                    .is_some_and(|t| t.to_string().contains("58%")));
                0
            }
            1 => {
                assert!(u.pop.isShown());
                assert!(u.view.text().contains("72%"));
                capture(&u.view, "usage.png");
                // Before the offline / 429 steps, so the pages show fresh usage.
                if let Some(dir) = std::env::var_os("AIUSAGE_RENDER") {
                    render_all(u, d, Path::new(&dir));
                    println!("rendered pages to {}", Path::new(&dir).display());
                }
                5
            }
            2 => {
                assert!(u.show_settings);
                capture(&u.view, "settings.png");
                14
            }
            3 => {
                assert!(!u.ko);
                assert_eq!(
                    u.view
                        .viewWithTag(14)
                        .unwrap()
                        .downcast::<NSButton>()
                        .unwrap()
                        .title()
                        .to_string(),
                    "한국어"
                );
                14
            }
            // "Translate now" sits in the settings' translation group, as the footer matches 1.7.5.
            4 => 30,
            5 => {
                if u.result.is_empty() {
                    return;
                }
                assert!(u.panel.isVisible());
                assert!(u.output.string().to_string().contains("안녕하세요"));
                capture(&u.panel.contentView().unwrap(), "translation.png");
                31
            }
            6 => {
                assert!(!u.panel.isVisible());
                u.missing = true;
                assert!(tr::fake_hotkey(true, hotkey));
                -1
            }
            7 => {
                assert!(!u.copy.isEnabled());
                assert!(u.output.string().to_string().contains("API"));
                u.close();
                1
            }
            8 => {
                simulate_wake = true;
                assert_eq!(u.page, 1);
                capture(&u.view, "cpu.png");
                2
            }
            // Every other detail popover, opened from its own part of the menu bar item.
            9 => {
                assert_eq!(u.page, 2);
                3
            }
            10 => {
                assert_eq!(u.page, 3);
                4
            }
            11 => {
                assert_eq!(u.page, 4);
                25
            }
            12 => {
                assert_eq!(u.page, 25);
                26
            }
            13 => {
                assert_eq!(u.page, 26);
                u.pop.close();
                u.open_guide(d);
                -1
            }
            // First-run guide: three steps, then Done closes it.
            14 => {
                assert!(u.guide.isVisible() && u.guide_step == 0);
                81
            }
            15 => {
                assert_eq!(u.guide_step, 1);
                81
            }
            16 => {
                assert_eq!(u.guide_step, 2);
                81
            }
            17 => {
                assert!(!u.guide.isVisible());
                assert!(tr::fake_hotkey(false, hotkey));
                -1
            }
            18 => {
                assert!(u.panel.isVisible());
                resign = true;
                u.usage.fake_failure(false);
                -1
            }
            19 => {
                let ai = u.usage.tick();
                assert!(ai[0]["error"].as_str().unwrap().contains("인터넷"));
                assert_eq!(ai[0]["windows"][0]["remaining_percent"], 72.0);
                u.usage.fake_failure(true);
                u.usage.refresh();
                -1
            }
            20 => {
                let ai = u.usage.tick();
                assert!(ai[0]["error"].as_str().unwrap().contains("제한"));
                println!("offline and 429 retained previous usage, refresh blocked");
                println!("AppKit controls, popover, settings, details, guide, translation, missing key, simulated wake and screen change passed");
                std::process::exit(0)
            }
            _ => unreachable!(),
        };
        u.step += 1;
        LAST.set(Some(Instant::now()));
        if tag >= 0 {
            if BAR.contains(&tag) {
                click_part(u, tag);
                return;
            }
            click = Some(if tag == 31 {
                u.copy.clone()
            } else if (80..=83).contains(&tag) {
                u.guide_bar.viewWithTag(tag).unwrap().downcast::<NSButton>().unwrap()
            } else {
                u.view
                    .viewWithTag(tag)
                    .unwrap()
                    .downcast::<NSButton>()
                    .unwrap()
            });
        }
    });
    if resign {
        let n = unsafe { NSNotification::notificationWithName_object(&s("Test"), None) };
        unsafe {
            let _: () = msg_send![d,windowDidResignKey:&*n];
        }
        with_ui(|u| assert!(!u.panel.isVisible()));
    }
    if simulate_wake {
        let n = unsafe { NSNotification::notificationWithName_object(&s("Test"), None) };
        unsafe {
            let _: () = msg_send![d,wake:&*n];
        }
        unsafe {
            let _: () = msg_send![d,display:&*n];
        }
    }
    if let Some(b) = click {
        unsafe { b.performClick(None) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "aiusage-{name}-{}-{}",
            std::process::id(),
            unsafe { libc::arc4random() }
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }
    fn ready(share: bool) -> Mutex<Shared> {
        Mutex::new(Shared {
            ai: serde_json::json!([]),
            share,
            ..Default::default()
        })
    }

    #[test]
    fn sampling_continues_after_poison_and_panic() {
        let dir = temp("monitor");
        let path = dir.join("status.json");
        let shared = Arc::new(ready(true));
        let held = shared.clone();
        let _ = std::thread::spawn(move || {
            let _g = held.lock();
            panic!("poison on purpose");
        })
        .join();
        assert!(shared.is_poisoned());
        let mut n = 0;
        let mut sample = |_: bool, _: Value| {
            n += 1;
            if n == 2 {
                panic!("one bad measurement");
            }
            serde_json::json!({ "n": n })
        };
        for _ in 0..3 {
            guarded(|| sample_once(&shared, &path, &mut sample));
        }
        assert_eq!(n, 3);
        let data = lock(&shared);
        assert_eq!(data.snap["n"], 3);
        assert!(!data.error);
        let saved: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(saved["n"], 3);
        drop(data);
        // No usage yet: nothing is measured or written.
        let idle = Mutex::new(Shared::default());
        sample_once(&idle, &dir.join("idle.json"), &mut |_, _| unreachable!());
        assert!(!dir.join("idle.json").exists());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn clicks_open_the_part_under_the_pointer() {
        let parts = [(1, 0., 30.), (25, 42., 30.), (0, 84., 100.)];
        let tag = |x| part_at(&parts, x).unwrap().0;
        assert_eq!([-5., 15., 35., 37., 57., 90., 500.].map(tag), [1, 1, 1, 25, 25, 0, 0]);
        assert!(part_at(&[], 1.).is_none());
    }

    #[test]
    fn panic_log_is_capped() {
        let dir = temp("panic");
        let path = dir.join("logs/panic.log");
        let payload: Box<dyn std::any::Any + Send> = Box::new(String::from("bad\nthing"));
        let line = panic_line(Some("ai_usage_monitor"), "src/main.rs:1:2", &*payload);
        assert!(line.contains("thread=ai_usage_monitor at src/main.rs:1:2: bad | thing"));
        assert!(panic_line(None, "x", &5u8).contains("thread=unnamed at x: non-string"));
        for _ in 0..40 {
            append_capped(&path, &line, 512).unwrap();
        }
        let size = std::fs::metadata(&path).unwrap().len();
        assert!(size > 0 && size <= 512);
        assert!(
            std::fs::metadata(dir.join("logs/panic.log.1"))
                .unwrap()
                .len()
                <= 512
        );
        append_capped(&path, &"가".repeat(400), 512).unwrap();
        assert!(std::fs::metadata(&path).unwrap().len() <= 512);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
