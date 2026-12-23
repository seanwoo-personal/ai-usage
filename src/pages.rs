//! Popover pages laid out like the Swift 1.7.5 app: PopoverView (usage cards, inline settings,
//! connect panels) and SystemDetailView (one page per menu bar metric).
//! Static content is drawn on `look::Canvas`; buttons, checkboxes, pickers are real AppKit controls.
use super::*;
use look::{font, mono, primary, rounded, secondary, tertiary, Cmd, Paint, BOLD, MEDIUM, SEMIBOLD};
use objc2::{class, runtime::AnyObject, AllocAnyThread};

pub(crate) const WIDTH: f64 = 360.;
pub(crate) const DETAIL_WIDTH: f64 = 290.;

fn r(x: f64, y: f64, w: f64, h: f64) -> NSRect {
    rect(x, y, w, h)
}
fn line_h(f: &NSFont) -> f64 {
    look::measure("Ag", f).height
}
fn tw(s: &str, f: &NSFont) -> f64 {
    look::measure(s, f).width.ceil()
}
fn level_color(level: &Value) -> Option<R<NSColor>> {
    match level.as_str() {
        Some("warning") => Some(NSColor::systemOrangeColor()),
        Some("critical") => Some(NSColor::systemRedColor()),
        _ => None,
    }
}
/// SwiftUI `Int(v.rounded())` (half away from zero), not Rust's banker's rounding.
pub(crate) fn pct(v: &Value) -> String {
    v.as_f64()
        .filter(|x| x.is_finite())
        .map_or("–".into(), |x| format!("{}%", x.clamp(0., 100.).round() as i64))
}
fn celsius(v: &Value) -> String {
    v.as_f64().map_or("–".into(), |x| format!("{}°C", x.round() as i64))
}
fn bytes(v: &Value) -> String {
    v.as_f64().map_or("–".into(), |b| {
        let units = ["B", "KB", "MB", "GB", "TB", "PB"];
        let (mut v, mut i) = (b, 0);
        while v >= 1024. && i < units.len() - 1 {
            v /= 1024.;
            i += 1
        }
        if i == 0 {
            format!("{} B", v as i64)
        } else if v < 10. {
            format!("{v:.1} {}", units[i])
        } else {
            format!("{v:.0} {}", units[i])
        }
    })
}
/// SystemMath.rateText.
pub(crate) fn rate_text(v: &Value) -> String {
    let Some(b) = v.as_f64().filter(|b| b.is_finite() && *b >= 0.) else {
        return "– KB/s".into();
    };
    let kb = b / 1024.;
    if kb < 1000. {
        return format!("{} KB/s", kb.round() as i64);
    }
    let mb = kb / 1024.;
    if mb < 10. {
        format!("{mb:.1} MB/s")
    } else if mb < 1000. {
        format!("{} MB/s", mb.round() as i64)
    } else {
        format!("{:.1} GB/s", mb / 1024.)
    }
}
fn ts(v: &Value) -> Option<i64> {
    v.as_str()
        .and_then(|x| chrono::DateTime::parse_from_rfc3339(x).ok())
        .map(|d| d.timestamp())
}
fn minutes(secs: i64) -> i64 {
    secs.max(0) / 60
}
/// L.countdown: "3일 4시간 후" / "in 3d 4h".
fn countdown(k: bool, secs: i64) -> String {
    let m = minutes(secs);
    let (d, h, mm) = (m / 1440, m % 1440 / 60, m % 60);
    let body = match (d > 0, h > 0, k) {
        (true, _, true) => format!("{d}일 {h}시간"),
        (false, true, true) => format!("{h}시간 {mm}분"),
        (false, false, true) => format!("{mm}분"),
        (true, _, false) => format!("{d}d {h}h"),
        (false, true, false) => format!("{h}h {mm}m"),
        (false, false, false) => format!("{mm}m"),
    };
    if k {
        body + " 후"
    } else {
        format!("in {body}")
    }
}
/// L.ago.
fn ago(k: bool, secs: i64) -> String {
    let m = minutes(secs);
    if m < 1 {
        t(k, "방금", "just now").into()
    } else if m < 60 {
        if k { format!("{m}분 전") } else { format!("{m}m ago") }
    } else if m / 60 < 48 {
        if k { format!("{}시간 전", m / 60) } else { format!("{}h ago", m / 60) }
    } else if k {
        format!("{}일 전", m / 1440)
    } else {
        format!("{}d ago", m / 1440)
    }
}
fn uptime(k: bool, secs: i64) -> String {
    let m = minutes(secs);
    let (d, h, mm) = (m / 1440, m % 1440 / 60, m % 60);
    match (d > 0, h > 0, k) {
        (true, _, true) => format!("{d}일 {h}시간"),
        (true, _, false) => format!("{d}d {h}h"),
        (false, true, true) => format!("{h}시간 {mm}분"),
        (false, true, false) => format!("{h}h {mm}m"),
        (_, _, true) => format!("{mm}분"),
        _ => format!("{mm}m"),
    }
}
/// L.resetDate: localized "MMMdEEEjmm" in the current locale, like the Swift app.
fn reset_date(secs: i64) -> String {
    unsafe {
        let f: R<AnyObject> = msg_send![class!(NSDateFormatter), new];
        let locale: R<AnyObject> = msg_send![class!(NSLocale), currentLocale];
        let _: () = msg_send![&*f, setLocale: &*locale];
        let _: () = msg_send![&*f, setLocalizedDateFormatFromTemplate: &*s("MMMdEEEjmm")];
        let date: R<AnyObject> = msg_send![class!(NSDate), dateWithTimeIntervalSince1970: secs as f64];
        let out: R<NSString> = msg_send![&*f, stringFromDate: &*date];
        out.to_string()
    }
}

/// One control in a page and the values that decide whether it must be rebuilt.
pub(crate) struct Ctl {
    pub view: R<NSView>,
    pub sig: String,
}

/// Top-down layout cursor over a canvas.
pub(crate) struct B<'a> {
    pub cmds: Vec<Cmd>,
    pub ctls: Vec<Ctl>,
    pub y: f64,
    pub x: f64,
    pub w: f64,
    pub d: &'a Delegate,
    pub fade: f64,
}
impl<'a> B<'a> {
    pub fn new(d: &'a Delegate, x: f64, w: f64) -> Self {
        Self { cmds: vec![], ctls: vec![], y: x, x, w, d, fade: 1. }
    }
    fn c(&self, c: impl Into<Paint>) -> Paint {
        c.into().alpha(self.fade)
    }
    pub fn text_at(&mut self, x: f64, y: f64, s: &str, f: &R<NSFont>, color: impl Into<Paint>) -> f64 {
        let color = self.c(color);
        self.cmds.push(Cmd::Text { x, y, w: 0., s: s.into(), font: f.clone(), color, wrap: false });
        tw(s, f)
    }
    /// Right-aligned single line ending at `right`.
    pub fn text_right(&mut self, right: f64, y: f64, s: &str, f: &R<NSFont>, color: impl Into<Paint>) -> f64 {
        let w = tw(s, f);
        self.text_at(right - w, y, s, f, color);
        w
    }
    /// Wrapped paragraph at the cursor; returns its height (cursor not moved).
    pub fn para(&mut self, x: f64, w: f64, s: &str, f: &R<NSFont>, color: impl Into<Paint>) -> f64 {
        let color = self.c(color);
        let h = look::wrapped(s, f, w);
        self.cmds.push(Cmd::Text { x, y: self.y, w, s: s.into(), font: f.clone(), color, wrap: true });
        h
    }
    pub fn fill(&mut self, r: NSRect, radius: f64, color: impl Into<Paint>) {
        self.cmds.push(Cmd::Fill { r, radius, color: color.into() })
    }
    pub fn divider(&mut self) {
        self.fill(r(self.x, self.y, self.w, 1.), 0., NSColor::separatorColor());
        self.y += 1.;
    }
    fn image(&mut self, rr: NSRect, img: R<NSImage>) {
        self.cmds.push(Cmd::Image { r: rr, img })
    }
    /// SF Symbol tinted with `color`, centred vertically on `cy`. Returns its width.
    pub fn symbol(&mut self, x: f64, cy: f64, name: &str, size: f64, weight: f64, color: impl Into<Paint>) -> f64 {
        let Some(img) = look::symbol(name, size, weight) else { return 0. };
        let sz = img.size();
        let tinted = look::tinted(&img, &self.c(color), sz);
        self.image(r(x, cy - sz.height / 2., sz.width, sz.height), tinted);
        sz.width
    }
    pub fn add(&mut self, view: R<NSView>, frame: NSRect, sig: String) {
        view.setFrame(frame);
        self.ctls.push(Ctl { view, sig: format!("{sig}@{:.0},{:.0},{:.0},{:.0}", frame.origin.x, frame.origin.y, frame.size.width, frame.size.height) });
    }
}

// ---------------------------------------------------------------- controls
fn target(d: &Delegate) -> Option<&AnyObject> {
    Some(d)
}
pub(crate) fn push(d: &Delegate, tag: isize, title: &str, prominent: bool) -> R<NSButton> {
    let b = unsafe { NSButton::buttonWithTitle_target_action(&s(title), target(d), Some(sel!(press:)), mt()) };
    b.setTag(tag);
    b.setControlSize(NSControlSize::Small);
    b.setFont(Some(&NSFont::systemFontOfSize(11.)));
    if prominent {
        unsafe {
            let _: () = msg_send![&*b, setBezelColor: &*NSColor::controlAccentColor()];
        }
    }
    b.sizeToFit();
    b
}
fn plain(d: &Delegate, tag: isize, title: &str, size: f64, color: Option<R<NSColor>>) -> R<NSButton> {
    let b = unsafe { NSButton::buttonWithTitle_target_action(&s(title), target(d), Some(sel!(press:)), mt()) };
    b.setTag(tag);
    b.setBordered(false);
    let f = NSFont::systemFontOfSize(size);
    b.setFont(Some(&f));
    if let Some(c) = color {
        unsafe {
            let d: R<AnyObject> = msg_send![class!(NSMutableDictionary), new];
            let _: () = msg_send![&*d, setObject: &*f, forKey: &*s("NSFont")];
            let _: () = msg_send![&*d, setObject: &*c, forKey: &*s("NSColor")];
            let a: R<NSAttributedString> = msg_send![NSAttributedString::alloc(), initWithString: &*s(title), attributes: &*d];
            b.setAttributedTitle(&a);
        }
    }
    b.sizeToFit();
    b
}
/// A link-style button with a chevron.right / chevron.down symbol in front, like a SwiftUI Label.
fn disclosure(d: &Delegate, tag: isize, title: &str, size: f64, color: R<NSColor>, open: bool) -> R<NSButton> {
    let b = plain(d, tag, &format!(" {title}"), size, Some(color.clone()));
    if let Some(img) = look::symbol(if open { "chevron.down" } else { "chevron.right" }, size * 0.8, SEMIBOLD) {
        img.setTemplate(true);
        b.setImage(Some(&img));
        b.setImagePosition(NSCellImagePosition::ImageLeading);
        b.setContentTintColor(Some(&color));
        b.sizeToFit();
    }
    b
}
pub(crate) fn check(d: &Delegate, tag: isize, title: &str, on: bool) -> R<NSButton> {
    let b = unsafe { NSButton::checkboxWithTitle_target_action(&s(title), target(d), Some(sel!(press:)), mt()) };
    b.setTag(tag);
    b.setFont(Some(&NSFont::systemFontOfSize(12.)));
    b.setState(if on { NSControlStateValueOn } else { NSControlStateValueOff });
    b.sizeToFit();
    b
}
fn segmented(d: &Delegate, tag: isize, labels: &[&str], selected: usize, font_size: f64) -> R<NSView> {
    unsafe {
        let list: Vec<R<NSString>> = labels.iter().map(|x| s(x)).collect();
        let arr = NSArray::from_retained_slice(&list);
        let c: R<NSControl> = msg_send![class!(NSSegmentedControl), segmentedControlWithLabels: &*arr,
                                        trackingMode: 0usize, target: d, action: sel!(press:)];
        c.setTag(tag);
        c.setFont(Some(&NSFont::systemFontOfSize(font_size)));
        let _: () = msg_send![&*c, setSelectedSegment: selected as isize];
        // SwiftUI's segmented picker shows the choice in the accent colour.
        let _: () = msg_send![&*c, setSelectedSegmentBezelColor: &*NSColor::controlAccentColor()];
        c.sizeToFit();
        c.into_super()
    }
}
fn popup(d: &Delegate, tag: isize, items: &[String], selected: usize) -> R<NSPopUpButton> {
    let p = NSPopUpButton::initWithFrame_pullsDown(NSPopUpButton::alloc(mt()), r(0., 0., 100., 24.), false);
    let list: Vec<R<NSString>> = items.iter().map(|x| s(x)).collect();
    p.addItemsWithTitles(&NSArray::from_retained_slice(&list));
    p.selectItemAtIndex(selected as isize);
    p.setTag(tag);
    p.setFont(Some(&NSFont::systemFontOfSize(12.)));
    unsafe {
        p.setTarget(target(d));
        p.setAction(Some(sel!(press:)));
    }
    p.sizeToFit();
    p
}
fn icon_button(d: &Delegate, tag: isize, name: &str) -> Option<R<NSButton>> {
    let img = look::symbol(name, 13., 0.)?;
    let b = unsafe { NSButton::buttonWithImage_target_action(&img, target(d), Some(sel!(press:)), mt()) };
    b.setTag(tag);
    b.setBordered(false);
    b.setContentTintColor(Some(&NSColor::secondaryLabelColor()));
    b.sizeToFit();
    Some(b)
}
/// A small spinning ProgressView.
pub(crate) fn spinner() -> R<NSView> {
    unsafe {
        let p: R<NSView> = msg_send![class!(NSProgressIndicator), new];
        let _: () = msg_send![&*p, setStyle: 1usize]; // NSProgressIndicatorStyleSpinning
        let _: () = msg_send![&*p, setControlSize: 1usize]; // small
        let _: () = msg_send![&*p, setIndeterminate: true];
        let _: () = msg_send![&*p, startAnimation: std::ptr::null::<AnyObject>()];
        p
    }
}
fn size(v: &NSView) -> NSSize {
    v.frame().size
}

/// Puts a built page on `view`; controls are swapped only when their signatures changed.
pub(crate) fn apply(view: &look::Canvas, sigs: &mut Vec<String>, b: B) {
    let new: Vec<String> = b.ctls.iter().map(|c| c.sig.clone()).collect();
    if *sigs != new {
        for v in view.subviews().iter() {
            if !view.is_layer(&v) {
                v.removeFromSuperview()
            }
        }
        for c in &b.ctls {
            view.addSubview(&c.view)
        }
        *sigs = new;
    }
    view.set(b.cmds);
}

// ---------------------------------------------------------------- usage page
pub(crate) const CLI: [&str; 2] = ["Claude Code", "Codex CLI"];
const NAMES: [&str; 2] = ["Claude", "Codex"];

impl Ui {
    /// Builds the current page into the canvas. Controls are replaced only when their set,
    /// frames, titles or states changed, so typing in the key field or an open menu survives ticks.
    pub(crate) fn build(&mut self, d: &Delegate) {
        let detail = self.page != 0;
        let width = if detail { DETAIL_WIDTH } else { WIDTH };
        let mut b = B::new(d, 14., width - 28.);
        if detail {
            self.detail_page(&mut b);
        } else {
            self.usage_page(&mut b);
        }
        let height = (b.y + 14.).ceil();
        apply(&self.view, &mut self.ctl_sigs, b);
        let frame = self.view.frame();
        if frame.size.width != width || frame.size.height != height {
            self.view.setFrameSize(NSSize::new(width, height));
            self.pop.setContentSize(NSSize::new(width, height));
        }
    }

    fn usage_page(&self, b: &mut B) {
        let k = self.ko;
        let data = lock(&self.shared);
        let rows: Vec<Value> = if self.preview_unconnected { vec![] } else { data.ai.as_array().cloned().unwrap_or_default() };
        let error = data.error;
        drop(data);
        if self.preview_settings_only {
            // Test renders: the settings section alone, as the Swift harness draws SettingsSection.
            self.settings(b, error);
            return;
        }
        let now = chrono::Utc::now().timestamp();
        // Header: "AI Usage" (headline) and the refresh button.
        let head = font(13., BOLD);
        let hh = line_h(&head);
        let y0 = b.y;
        b.text_at(b.x, y0, "AI Usage", &head, NSColor::labelColor());
        let mut header_h = hh;
        let mut right = b.x + b.w;
        if !rows.is_empty() {
            if let Some(btn) = icon_button(b.d, 20, "arrow.clockwise") {
                let sz = size(&btn);
                header_h = header_h.max(sz.height);
                btn.setToolTip(Some(&s(t(k, "지금 새로고침 (⌘R)", "Refresh now (⌘R)"))));
                right -= sz.width;
                b.add(btn.into_super().into_super(), r(right, y0 + (hh - sz.height) / 2., sz.width, sz.height), "refresh".into());
                right -= 8.;
            }
        }
        if self.usage.loading() && !self.preview_unconnected {
            b.add(spinner(), r(right - 16., y0 + (hh - 16.) / 2., 16., 16.), "spin".into());
        }
        b.y += header_h;
        self.update_banner(b);
        if rows.is_empty() {
            b.y += 12.;
            let h = b.para(b.x, b.w, t(k, "Claude와 Codex의 남은 사용량과 리셋 시간을 메뉴 막대에서 바로 보여드려요.",
                "See how much Claude and Codex usage you have left, and when it resets, right in the menu bar."), &font(12., 0.), NSColor::labelColor());
            b.y += h;
        }
        for row in &rows {
            b.y += 12.;
            self.card(b, row, now);
        }
        let unconnected: Vec<usize> = (0..2).filter(|i| self.usage.connection(PROVIDERS[*i]) == "none" || self.preview_unconnected).collect();
        if !unconnected.is_empty() {
            if !rows.is_empty() {
                b.y += 12.;
                let f = font(10., 0.);
                b.text_at(b.x, b.y, t(k, "다른 서비스도 연결할 수 있어요", "You can also connect"), &f, secondary());
                b.y += line_h(&f);
            } else {
                b.y += 12.;
                self.trust(b, true);
            }
            for i in unconnected {
                b.y += 12.;
                self.connect(b, i, true);
            }
        }
        if self.show_settings {
            b.y += 12.;
            b.divider();
            b.y += 12.;
            self.settings(b, error);
        }
        b.y += 12.;
        b.divider();
        b.y += 12.;
        // Footer: Settings · Guide on the left, Quit on the right (borderless, secondary as in 1.7.5).
        let mut x = b.x;
        let mut fh: f64 = 0.;
        for (tag, title) in [
            (5, if self.show_settings { t(k, "설정 닫기", "Hide Settings").to_string() } else { t(k, "설정", "Settings").to_string() }),
            (8, t(k, "사용 안내", "Guide").to_string()),
        ] {
            let btn = plain(b.d, tag, &title, 12., Some(NSColor::secondaryLabelColor()));
            let sz = size(&btn);
            fh = fh.max(sz.height);
            b.add(btn.into_super().into_super(), r(x, b.y, sz.width, sz.height), title);
            x += sz.width + 14.;
        }
        let quit = plain(b.d, 21, t(k, "종료", "Quit"), 12., Some(NSColor::secondaryLabelColor()));
        let sz = size(&quit);
        b.add(quit.into_super().into_super(), r(b.x + b.w - sz.width, b.y, sz.width, sz.height), "quit".into());
        b.y += fh.max(sz.height);
    }

    /// UpdateBanner: shown when a newer version is out or an update is running.
    fn update_banner(&self, b: &mut B) {
        let k = self.ko;
        let Some(tag) = self.update.available() else { return };
        let version = tag.trim_start_matches('v');
        b.y += 12.;
        let (x0, w0, top) = (b.x, b.w, b.y);
        let bg = b.cmds.len();
        b.x += 10.;
        b.w -= 20.;
        b.y += 10.;
        let tf = font(12.5, SEMIBOLD);
        let cf = font(10., 0.);
        let installing = self.update.busy();
        let mut right = b.x + b.w;
        let row_h = 22.;
        if installing {
            b.add(spinner(), r(right - 16., b.y + (row_h - 16.) / 2., 16., 16.), "spin".into());
        } else {
            let up = push(b.d, 19, t(k, "업데이트", "Update"), true);
            up.setEnabled(self.update.can_install());
            let us = size(&up);
            right -= us.width;
            b.add(up.into_super().into_super(), r(right, b.y + (row_h - us.height) / 2., us.width, us.height), format!("upd{}", self.update.can_install()));
            let link = plain(b.d, 62, t(k, "바뀐 점", "What's new"), 10., Some(NSColor::linkColor()));
            let ls = size(&link);
            right -= ls.width + 8.;
            b.add(link.into_super().into_super(), r(right, b.y + (row_h - ls.height) / 2., ls.width, ls.height), "whatsnew".into());
        }
        let iw = b.symbol(b.x, b.y + row_h / 2., "arrow.down.circle", 12.5, SEMIBOLD, NSColor::labelColor()) + 6.;
        let title = if k { format!("새 버전 {version}이 나왔어요") } else { format!("Version {version} is available") };
        b.text_at(b.x + iw, b.y + (row_h - line_h(&tf)) / 2., &title, &tf, NSColor::labelColor());
        b.y += row_h;
        let note = if installing {
            Some(t(k, "확인하고 설치하는 중이에요. 끝나면 앱이 다시 열려요.", "Checking and installing. The app reopens when done."))
        } else if !self.update.can_install() {
            Some(t(k, "응용 프로그램 폴더에 설치된 앱에서 업데이트할 수 있어요.", "Updates run from the app in your Applications folder."))
        } else {
            None
        };
        if let Some(note) = note {
            b.y += 6.;
            b.y += b.para(b.x, b.w, note, &cf, secondary());
        }
        b.y += 10.;
        b.cmds.insert(bg, Cmd::Fill { r: r(x0, top, w0, b.y - top), radius: 8., color: Paint::from(NSColor::controlAccentColor()).alpha(0.1) });
        b.x = x0;
        b.w = w0;
    }

    fn card(&self, b: &mut B, row: &Value, now: i64) {
        let k = self.ko;
        let p = usize::from(row["provider"] == "codex");
        let (x0, w0) = (b.x, b.w);
        let top = b.y;
        let bg = b.cmds.len();
        b.x += 12.;
        b.w -= 24.;
        b.y += 12.;
        // Logo · name · plan capsule … source label.
        let name_f = font(13., SEMIBOLD);
        let nh = line_h(&name_f);
        let cy = b.y + nh / 2.;
        let mut x = b.x;
        if let Some(logo) = look::logo(p) {
            let img = look::tinted(&logo, &NSColor::labelColor().into(), NSSize::new(14., 14.));
            b.cmds.push(Cmd::Image { r: r(x, cy - 7., 14., 14.), img });
            x += 14. + 6.;
        }
        x += b.text_at(x, b.y, NAMES[p], &name_f, NSColor::labelColor()) + 6.;
        if let Some(plan) = row["plan"].as_str() {
            let f = font(10., MEDIUM);
            let (w, h) = (tw(plan, &f) + 12., line_h(&f) + 2.);
            b.fill(r(x, cy - h / 2., w, h), h / 2., secondary().alpha(0.15));
            b.text_at(x + 6., cy - h / 2. + 1., plan, &f, NSColor::labelColor());
        }
        let source = match (row["log_at"].is_string(), row["connection"].as_str()) {
            (true, _) => format!("{} · {}", t(k, "마지막 사용 기준", "From last use"), ago(k, now - ts(&row["log_at"]).unwrap_or(now))),
            (_, Some("web")) => format!("{} · {}", t(k, "웹 로그인", "Web"), ago(k, now - ts(&row["fetched_at"]).unwrap_or(now))),
            _ => format!("{} · {}", CLI[p], ago(k, now - ts(&row["fetched_at"]).unwrap_or(now))),
        };
        if row["fetched_at"].is_string() {
            let f = font(10., 0.);
            b.text_right(b.x + b.w, cy - line_h(&f) / 2., &source, &f, secondary());
        }
        b.y += nh;
        let windows = row["windows"].as_array().cloned().unwrap_or_default();
        let failed = row["error"].is_string();
        if failed {
            b.fade = 0.6;
        }
        for w in &windows {
            b.y += 10.;
            self.window_row(b, w, now);
        }
        b.fade = 1.;
        let has = |kind: &str| windows.iter().any(|w| w["kind"] == kind);
        if has("weekly") && has("session_5h") {
            b.y += 10.;
            let f = font(10., 0.);
            let label = t(k, "메뉴 막대에", "Menu bar");
            let seg = segmented(b.d, 57 + p as isize, &[t(k, "주간", "Weekly"), t(k, "5시간", "5-hour"), t(k, "둘 다", "Both")], self.modes[p], 13.);
            let sz = size(&seg);
            b.text_at(b.x, b.y + (sz.height - line_h(&f)) / 2., label, &f, secondary());
            let lx = b.x + tw(label, &f) + 8.;
            b.add(seg, r(lx, b.y, sz.width, sz.height), format!("seg{p}{}{k}", self.modes[p]));
            b.y += sz.height;
        } else if windows.is_empty() && !failed {
            b.y += 10.;
            let f = font(12., 0.);
            b.add(spinner(), r(b.x, b.y + (line_h(&f) - 16.) / 2., 16., 16.), "spin".into());
            b.text_at(b.x + 24., b.y, t(k, "사용량을 불러오고 있어요…", "Loading your usage…"), &f, secondary());
            b.y += line_h(&f);
        }
        if let Some(e) = row["error"].as_str() {
            b.y += 10.;
            self.error_banner(b, p, e, row["fetched_at"].as_str().and(ts(&row["fetched_at"])).map(|f| ago(k, now - f)));
        }
        b.y += 12.;
        b.cmds.insert(bg, Cmd::Fill { r: r(x0, top, w0, b.y - top), radius: 10., color: primary(0.05) });
        b.x = x0;
        b.w = w0;
    }

    fn window_row(&self, b: &mut B, w: &Value, now: i64) {
        let k = self.ko;
        let title = match w["kind"].as_str() {
            Some("session_5h") => t(k, "5시간 세션", "5-hour session").to_string(),
            Some("weekly") => t(k, "주간 (7일)", "Weekly (7 days)").to_string(),
            _ => w["label"].as_str().unwrap_or("").to_string(),
        };
        let remaining = w["remaining_percent"].as_f64().unwrap_or(0.);
        let shown = if self.remain { remaining } else { w["used_percent"].as_f64().unwrap_or(0.) };
        let (tf, pf, cf) = (font(12., MEDIUM), rounded(18., SEMIBOLD), font(10., 0.));
        // First-text-baseline row.
        let base = [&tf, &pf, &cf].iter().map(|f| f.ascender()).fold(0., f64::max);
        let below = [&tf, &pf, &cf].iter().map(|f| line_h(f) - f.ascender()).fold(0., f64::max);
        let y = b.y;
        b.text_at(b.x, y + base - tf.ascender(), &title, &tf, NSColor::labelColor());
        let unit = if self.remain { t(k, "남음", "left") } else { t(k, "사용", "used") };
        let uw = b.text_right(b.x + b.w, y + base - cf.ascender(), unit, &cf, secondary());
        b.text_right(b.x + b.w - uw - 8., y + base - pf.ascender(), &format!("{}%", shown.clamp(0., 999.).round() as i64), &pf, NSColor::labelColor());
        b.y += base + below + 5.;
        // Capsule bar with the even-pace tick.
        let tint = if remaining > 50. { NSColor::systemGreenColor() } else if remaining > 20. { NSColor::systemOrangeColor() } else { NSColor::systemRedColor() };
        let by = b.y;
        let fill = b.c(primary(0.1));
        b.fill(r(b.x, by, b.w, 6.), 3., fill);
        let fw = b.w * (shown.clamp(0., 100.) / 100.);
        let tint = b.c(tint);
        b.fill(r(b.x, by, fw, 6.), 3., tint);
        if let (Some(end), Some(m)) = (ts(&w["resets_at"]), w["window_minutes"].as_f64().filter(|m| *m > 0.)) {
            let elapsed = (1. - (end - now) as f64 / (m * 60.)).clamp(0., 1.);
            let pace = if self.remain { 1. - elapsed } else { elapsed };
            let tick = b.c(primary(0.55));
            b.fill(r(b.x + (b.w * pace - 0.75).max(0.), by - 2., 1.5, 10.), 0., tick);
        }
        b.y += 6. + 5.;
        let ch = line_h(&cf);
        let mut x = b.x;
        x += b.symbol(x, b.y + ch / 2., "arrow.triangle.2.circlepath", 7.5, 0., secondary()) + 4.;
        if let Some(end) = ts(&w["resets_at"]) {
            b.text_at(x, b.y, &format!("{} {}", t(k, "리셋", "Resets"), reset_date(end)), &cf, secondary());
            b.text_right(b.x + b.w, b.y, &countdown(k, end - now), &mono(10., 0.), secondary());
        } else {
            b.text_at(x, b.y, t(k, "리셋 시각 정보 없음", "Reset time unknown"), &cf, secondary());
        }
        b.y += ch;
    }

    fn error_banner(&self, b: &mut B, p: usize, message: &str, old: Option<String>) {
        let k = self.ko;
        let m = message.to_lowercase();
        // ponytail: kind is read from the localized message; add a kind field to the row if messages change.
        let (icon, quiet, action) = if m.contains("로그인") || m.contains("sign in") || m.contains("login") {
            ("person.crop.circle.badge.exclamationmark", false, Some((41 + 3 * p as isize, t(k, "다시 로그인", "Log in again"), true)))
        } else if m.contains("제한") || m.contains("rate") {
            ("hourglass", true, None)
        } else if m.contains("인터넷") || m.contains("internet") || m.contains("시간이 초과") || m.contains("timed out") {
            ("wifi.exclamationmark", true, Some((20, t(k, "다시 시도", "Try again"), false)))
        } else if m.contains("서버") || m.contains("server") {
            ("exclamationmark.icloud", true, Some((20, t(k, "다시 시도", "Try again"), false)))
        } else {
            ("exclamationmark.triangle", false, Some((20, t(k, "다시 시도", "Try again"), false)))
        };
        let tint: Paint = if quiet { secondary() } else { NSColor::systemOrangeColor().into() };
        let (x0, w0, top) = (b.x, b.w, b.y);
        let bg = b.cmds.len();
        b.x += 10.;
        b.w -= 20.;
        b.y += 10.;
        let f = font(10., 0.);
        let iw = b.symbol(b.x, b.y + line_h(&f) / 2., icon, 10., 0., tint.clone()) + 6.;
        let h = b.para(b.x + iw, b.w - iw, message, &f, tint.clone());
        b.y += h;
        if let Some(old) = old {
            b.y += 8.;
            let txt = if k { format!("위 수치는 {old}에 받은 값이에요.") } else { format!("The numbers above are from {old}.") };
            b.text_at(b.x, b.y, &txt, &f, secondary());
            b.y += line_h(&f);
        }
        if let Some((tag, title, prominent)) = action {
            b.y += 8.;
            let btn = push(b.d, tag, title, prominent);
            let sz = size(&btn);
            b.add(btn.into_super().into_super(), r(b.x, b.y, sz.width, sz.height), title.into());
            b.y += sz.height;
        }
        b.y += 10.;
        b.cmds.insert(bg, Cmd::Fill { r: r(x0, top, w0, b.y - top), radius: 8., color: tint.alpha(0.1) });
        b.x = x0;
        b.w = w0;
    }

    /// TrustBlock; `compact` in the popover, full size in the first-run guide.
    pub(crate) fn trust(&self, b: &mut B, compact: bool) {
        let k = self.ko;
        let (x0, w0, top) = (b.x, b.w, b.y);
        let bg = b.cmds.len();
        let pad = if compact { 10. } else { 14. };
        b.x += pad;
        b.w -= 2. * pad;
        b.y += pad;
        let hf = font(if compact { 12. } else { 13. }, SEMIBOLD);
        let iw = b.symbol(b.x, b.y + line_h(&hf) / 2., "lock.shield.fill", hf.pointSize(), 0., NSColor::systemGreenColor()) + 6.;
        b.text_at(b.x + iw, b.y, t(k, "안심하고 연결하세요", "Safe to connect"), &hf, NSColor::systemGreenColor());
        b.y += line_h(&hf);
        let f = font(if compact { 10. } else { 12. }, 0.);
        for line in [
            t(k, "가져오는 건 남은 사용량(%)과 리셋 시간뿐이에요. 대화 내용·파일·결제 정보는 저장하거나 보내지 않아요.",
              "Only remaining usage (%) and reset times are kept. Chats, files and billing details are never stored or sent."),
            t(k, "로그인 정보는 개발자에게 보내지 않아요. Anthropic·OpenAI 공식 서버에 로그인하고 사용량을 물어볼 때만 쓰여요. 이 앱에는 개발자 서버가 없어요.",
              "Your login is never sent to the developer. It's used only with Anthropic's and OpenAI's own servers, to sign in and ask for usage. This app has no server of its own."),
            t(k, "연결을 해제하면 앱 안에 저장된 그 서비스의 로그인이 지워져요. Claude Code·Codex 자체의 로그인은 그대로 둬요.",
              "Disconnecting erases that service's login saved in the app. Claude Code's and Codex's own logins are left as they are."),
        ] {
            b.y += if compact { 6. } else { 8. };
            let cw = b.symbol(b.x, b.y + line_h(&f) / 2., "checkmark", 9., BOLD, NSColor::systemGreenColor()) + 6.;
            b.y += b.para(b.x + cw, b.w - cw, line, &f, secondary());
        }
        b.y += pad;
        b.cmds.insert(bg, Cmd::Fill { r: r(x0, top, w0, b.y - top), radius: 10., color: Paint::from(NSColor::systemGreenColor()).alpha(0.08) });
        b.x = x0;
        b.w = w0;
    }

    /// ConnectPanel (compact): web login and CLI, the recommended one first.
    pub(crate) fn connect(&self, b: &mut B, p: usize, compact: bool) {
        let k = self.ko;
        let ready = cli_ready(p);
        let (x0, w0, top) = (b.x, b.w, b.y);
        let bg = b.cmds.len();
        let pad = if compact { 12. } else { 14. };
        b.x += pad;
        b.w -= 2. * pad;
        b.y += pad;
        let (nf, cf) = (font(13., if compact { SEMIBOLD } else { BOLD }), font(10., 0.));
        let block = line_h(&nf) + 2. + line_h(&cf);
        let ls = if compact { 18. } else { 24. };
        if let Some(logo) = look::logo(p) {
            let img = look::tinted(&logo, &NSColor::labelColor().into(), NSSize::new(ls, ls));
            b.cmds.push(Cmd::Image { r: r(b.x, b.y + block / 2. - ls / 2., ls, ls), img });
        }
        b.text_at(b.x + ls + 10., b.y, NAMES[p], &nf, NSColor::labelColor());
        b.text_at(b.x + ls + 10., b.y + line_h(&nf) + 2., if p == 0 { t(k, "Pro·Max 구독의 5시간·주간 한도", "5-hour and weekly limits on Pro/Max") } else { t(k, "ChatGPT 요금제에 포함된 Codex 한도", "Codex limits on your ChatGPT plan") }, &cf, secondary());
        b.y += block;
        let site = ["claude.ai", "chatgpt.com"][p];
        let web = (
            "globe",
            if k { format!("{site} 계정으로 로그인") } else { format!("Log in with {site}") },
            None,
            if k { format!("{}를 쓰지 않아도 돼요. 평소 쓰는 계정으로 한 번만 로그인하면 끝이에요.", CLI[p]) } else { format!("No {} needed. Log in once with the account you already use.", CLI[p]) },
            40 + 3 * p as isize + 1,
            t(k, "로그인", "Log in"),
        );
        let cli = (
            "terminal",
            if k { format!("{}로 연결", CLI[p]) } else { format!("Connect with {}", CLI[p]) },
            ready.then(|| t(k, "이 Mac에 로그인되어 있어요", "Logged in on this Mac")),
            if ready { t(k, "버튼만 누르면 바로 연결돼요. 따로 로그인할 필요 없어요.", "One click and you're connected — no extra login.").to_string() }
            else if k { format!("이 Mac에서 {0} 로그인을 찾지 못했어요. {0}를 쓴다면 터미널에서 로그인한 뒤 연결할 수 있어요.", CLI[p]) }
            else { format!("No {} login on this Mac. If you use it, log in from Terminal first.", CLI[p]) },
            40 + 3 * p as isize,
            if ready { t(k, "바로 연결", "Connect") } else { t(k, "터미널에서 로그인", "Log in in Terminal") },
        );
        let order = if ready { [(cli, true), (web, false)] } else { [(web, true), (cli, false)] };
        for ((icon, title, badge, text, tag, button), prominent) in order {
            b.y += 10.;
            let (ox, ow, otop) = (b.x, b.w, b.y);
            b.x += 10.;
            b.w -= 20.;
            b.y += 10.;
            let btn = push(b.d, tag, button, prominent);
            let bs = size(&btn);
            let tx = b.x + 28.;
            let text_w = b.w - 28. - bs.width - 6.;
            let tf = font(12.5, SEMIBOLD);
            b.symbol(b.x + 9. - 7., b.y + 2. + 7., icon, 13., 0., secondary());
            b.add(btn.into_super().into_super(), r(b.x + b.w - bs.width, b.y, bs.width, bs.height), format!("{tag}{button}"));
            let y_start = b.y;
            b.text_at(tx, b.y, &title, &tf, NSColor::labelColor());
            b.y += line_h(&tf);
            if let Some(badge) = badge {
                b.y += 3.;
                let bf = font(10., MEDIUM);
                let iw = b.symbol(tx, b.y + line_h(&bf) / 2., "checkmark.circle.fill", 10., 0., NSColor::systemGreenColor()) + 4.;
                b.text_at(tx + iw, b.y, badge, &bf, NSColor::systemGreenColor());
                b.y += line_h(&bf);
            }
            b.y += 3.;
            let h = b.para(tx, text_w, &text, &cf, secondary());
            b.y += h + 3.;
            let open = self.details_open[p * 2 + usize::from(tag % 3 == 0)];
            let link_title = t(k, "무엇을 읽나요?", "What does it read?").to_string();
            let link = disclosure(b.d, 70 + (p * 2) as isize + isize::from(tag % 3 == 0), &link_title, 10., NSColor::linkColor(), open);
            let ls = size(&link);
            b.add(link.into_super().into_super(), r(tx - 2., b.y, ls.width, ls.height), format!("{link_title}{open}"));
            b.y += ls.height;
            if open {
                b.y += 3.;
                let detail = connect_details(k, p, tag % 3 == 0);
                let dh = look::wrapped(&detail, &cf, text_w - 16.);
                b.fill(r(tx, b.y, text_w, dh + 16.), 6., primary(0.05));
                b.y += 8.;
                b.para(tx + 8., text_w - 16., &detail, &cf, secondary());
                b.y += dh + 8.;
            }
            b.y = b.y.max(y_start + bs.height) + 10.;
            b.cmds.push(Cmd::Stroke { r: r(ox, otop, ow, b.y - otop), radius: 8., color: primary(if prominent { 0.18 } else { 0.08 }), width: 1. });
            b.x = ox;
            b.w = ow;
        }
        b.y += pad;
        b.cmds.insert(bg, Cmd::Fill { r: r(x0, top, w0, b.y - top), radius: 12., color: primary(0.05) });
        b.x = x0;
        b.w = w0;
    }

    /// SettingsSection, plus the translation and language settings this app adds.
    fn settings(&self, b: &mut B, error: bool) {
        let k = self.ko;
        let callout = font(12., 0.);
        let caption = font(10., 0.);
        let mut first = true;
        let mut gap = |b: &mut B, g: f64| {
            if !first {
                b.y += g
            }
            first = false;
        };
        for p in 0..2 {
            let mode = self.usage.connection(PROVIDERS[p]);
            if mode == "none" {
                continue;
            }
            gap(b, 10.);
            let btn = push(b.d, 40 + 3 * p as isize + 2, t(k, "연결 해제", "Disconnect"), false);
            let bs = size(&btn);
            let h = bs.height.max(line_h(&callout));
            if let Some(logo) = look::logo(p) {
                let img = look::tinted(&logo, &NSColor::labelColor().into(), NSSize::new(12., 12.));
                b.cmds.push(Cmd::Image { r: r(b.x, b.y + h / 2. - 6., 12., 12.), img });
            }
            let label = if mode == "web" {
                if k { format!("{} — 웹 로그인으로 연결됨", NAMES[p]) } else { format!("{} — connected via web login", NAMES[p]) }
            } else if k {
                format!("{} — {} 로그인 사용 중", NAMES[p], CLI[p])
            } else {
                format!("{} — using {} login", NAMES[p], CLI[p])
            };
            b.text_at(b.x + 20., b.y + (h - line_h(&callout)) / 2., &label, &callout, NSColor::labelColor());
            b.add(btn.into_super().into_super(), r(b.x + b.w - bs.width, b.y + (h - bs.height) / 2., bs.width, bs.height), format!("off{p}"));
            b.y += h;
        }
        // Picker rows: label, then the control.
        let picker = |b: &mut B, label: &str, view: R<NSView>, sig: String| {
            let sz = size(&view);
            b.text_at(b.x, b.y + (sz.height - line_h(&callout)) / 2., label, &callout, NSColor::labelColor());
            b.add(view, r(b.x + tw(label, &callout) + 8., b.y, sz.width, sz.height), sig);
            b.y += sz.height;
        };
        gap(b, 10.);
        let seg = segmented(b.d, 11, &[t(k, "남은 양", "Remaining"), t(k, "사용한 양", "Used")], usize::from(!self.remain), 13.);
        picker(b, t(k, "퍼센트", "Percent"), seg, format!("remain{}{k}", self.remain));
        gap(b, 10.);
        let choices = [1, 3, 5, 10, 15, 30, 60];
        let items: Vec<String> = choices.iter().map(|m| if k { format!("{m}분마다") } else { format!("Every {m} min") }).collect();
        let sel = choices.iter().position(|m| *m == self.interval).unwrap_or(1);
        let pop = popup(b.d, 13, &items, sel);
        picker(b, t(k, "새로고침", "Refresh"), pop.into_super().into_super().into_super(), format!("refresh{sel}{k}"));
        let toggle = |b: &mut B, tag: isize, title: &str, on: bool, indent: f64| {
            let c = check(b.d, tag, title, on);
            let sz = size(&c);
            b.add(c.into_super().into_super(), r(b.x + indent, b.y, sz.width, sz.height), format!("{tag}{on}{title}"));
            b.y += sz.height;
        };
        gap(b, 10.);
        toggle(b, 12, t(k, "메뉴 막대에 리셋까지 남은 시간 표시", "Show time to reset in menu bar"), self.show_reset, 0.);
        gap(b, 10.);
        toggle(b, 24, t(k, "Mac에 로그인하면 자동으로 실행", "Open at login"), self.login_on, 0.);
        // SystemSettings (spacing 6).
        gap(b, 10.);
        toggle(b, 9, t(k, "메뉴 막대에 시스템 상태 표시", "Show system status in the menu bar"), self.system, 0.);
        if self.system {
            b.y += 6.;
            let col = (b.w - 18.) / 3.;
            let order = [0, 4, 1, 2, 5, 3]; // CPU GPU RAM / SSD 온도 네트워크, as in the Swift grid
            let mut row_h: f64 = 0.;
            for (n, i) in order.iter().enumerate() {
                let name = match *i {
                    5 => t(k, "온도", "TEMP"),
                    3 => t(k, "네트워크", "Network"),
                    _ => METRICS[*i],
                };
                let c = check(b.d, 50 + *i as isize, name, self.metrics[*i]);
                let sz = size(&c);
                row_h = row_h.max(sz.height);
                b.add(c.into_super().into_super(), r(b.x + 18. + col * (n % 3) as f64, b.y, sz.width, sz.height), format!("m{i}{}{name}", self.metrics[*i]));
                if n % 3 == 2 {
                    b.y += row_h + if n == 2 { 4. } else { 0. };
                    row_h = 0.;
                }
            }
            b.y += 6.;
            toggle(b, 56, t(k, "상태가 나쁘면 노랑·빨강으로 표시", "Turn yellow or red when the Mac is under strain"), self.colors, 18.);
            b.y += 6.;
            let h = b.para(b.x + 18., b.w - 18., t(k, "1초마다 이 Mac의 CPU·메모리·디스크·네트워크 사용량을 읽어요. 어디로도 보내지 않아요.",
                "Reads this Mac's CPU, memory, disk and network every second. Nothing is sent anywhere."), &caption, secondary());
            b.y += h;
        }
        b.y += 6.;
        let internet = lock(&self.shared).internet;
        toggle(b, 23, t(k, "인터넷 연결 확인 (유선·Wi-Fi 따로)", "Check internet connection (wired and Wi-Fi)"), internet, 0.);
        b.y += 6.;
        toggle(b, 10, t(k, "다른 AI·도구가 이 Mac 상태를 읽을 수 있게 저장", "Save this Mac's status for other AI tools"), self.share, 0.);
        // UpdateSettings (spacing 6).
        b.y += 10.;
        toggle(b, 18, t(k, "새 버전 자동으로 확인 (하루 한 번)", "Check for new versions automatically (daily)"), self.update.auto, 0.);
        b.y += 6.;
        let btn = push(b.d, 19, self.update.action(k), false);
        let bs = size(&btn);
        b.add(btn.into_super().into_super(), r(b.x, b.y, bs.width, bs.height), format!("upd{}", self.update.action(k)));
        b.y += bs.height;
        // Translation and language, in the same controls.
        b.y += 10.;
        let hf = font(12., SEMIBOLD);
        // Header with "Translate now (shortcut)", the Quick Translator menu item, on the right.
        let now_title = format!("{} ({})", t(k, "지금 번역", "Translate now"), self.shortcut);
        let go = push(b.d, 30, &now_title, false);
        let gs = size(&go);
        b.text_at(b.x, b.y + (gs.height - line_h(&hf)) / 2., t(k, "한국어 번역", "Translate to Korean"), &hf, NSColor::labelColor());
        b.add(go.into_super().into_super(), r(b.x + b.w - gs.width, b.y, gs.width, gs.height), now_title);
        b.y += gs.height + 6.;
        let model = if self.fake { "Haiku 5.5" } else if k { tr::model().label } else { tr::model().label_en };
        let mut x = b.x;
        let mut rh: f64 = 0.;
        for (tag, title) in [
            (15, format!("{}  {}", t(k, "단축키", "Shortcut"), self.shortcut)),
            (16, format!("{}  {model}", t(k, "모델", "Model"))),
            (14, (if k { "English" } else { "한국어" }).to_string()),
        ] {
            let btn = push(b.d, tag, &title, false);
            let bs = size(&btn);
            rh = rh.max(bs.height);
            b.add(btn.into_super().into_super(), r(x, b.y, bs.width, bs.height), format!("{tag}{title}"));
            x += bs.width + 8.;
        }
        b.y += rh + 6.;
        let save = push(b.d, 17, t(k, "key 저장", "Save key"), false);
        let ss = size(&save);
        self.key.setControlSize(NSControlSize::Small);
        self.key.setFont(Some(&NSFont::systemFontOfSize(11.)));
        let kh = 22.;
        b.add(self.key.clone().into_super().into_super().into_super(), r(b.x, b.y, b.w - ss.width - 8., kh), "key".into());
        b.add(save.into_super().into_super(), r(b.x + b.w - ss.width, b.y + (kh - ss.height) / 2., ss.width, ss.height), "save".into());
        b.y += kh + 6.;
        let note = if self.fake || !tr::trusted() {
            t(k, "손쉬운 사용 권한이 없으면 클립보드의 글을 번역합니다.", "Without Accessibility access, translation uses the clipboard.")
        } else {
            t(k, "선택한 글이 없으면 클립보드의 글을 번역합니다.", "Uses the clipboard if no text is selected.")
        };
        let summary = if self.fake { String::new() } else { tr::usage_summary() };
        let text = if summary.is_empty() { note.to_string() } else { format!("{note}\n{summary}") };
        b.y += b.para(b.x, b.w, &text, &caption, secondary());
        let problem = if error { t(k, "상태 파일을 저장하지 못했습니다.", "Unable to save status.") } else { &self.notice };
        if !problem.is_empty() {
            b.y += 6.;
            b.y += b.para(b.x, b.w, problem, &caption, NSColor::systemOrangeColor());
        }
        b.y += 10.;
        let version = format!("AI Usage {} · {}", env!("CARGO_PKG_VERSION").trim_end_matches("-dev"), t(k, "만든 사람: Sean", "Made by Sean"));
        b.text_at(b.x, b.y, &version, &caption, tertiary());
        b.y += line_h(&caption);
    }

    // ------------------------------------------------------------ detail pages
    fn detail_page(&self, b: &mut B) {
        let k = self.ko;
        let data = lock(&self.shared);
        let snap = data.snap.clone();
        drop(data);
        let sys = &snap["system"];
        let i = metric_index(self.page);
        let h = &sys["history"];
        let series = |key: &str| -> Vec<f64> { h[key].as_array().into_iter().flatten().filter_map(Value::as_f64).collect() };
        let blue = NSColor::systemBlueColor();
        let red = NSColor::systemRedColor();
        match i {
            0 => {
                let cpu = &sys["cpu"];
                header(b, "CPU", &pct(&cpu["usage_percent"]), level_color(&cpu["level"]), None);
                chart(b, &[(series("cpu_percent"), NSColor::controlAccentColor())], Some(100.));
                section(b, t(k, "사용량", "Usage"));
                row(b, t(k, "시스템", "System"), &pct(&cpu["system_percent"]), Some(red), None);
                row(b, t(k, "사용자", "User"), &pct(&cpu["user_percent"]), Some(blue), None);
                row(b, t(k, "유휴", "Idle"), &pct(&cpu["idle_percent"]), Some(NSColor::secondaryLabelColor()), None);
                let cores: Vec<f64> = cpu["cores_percent"].as_array().into_iter().flatten().map(|v| v.as_f64().unwrap_or(0.)).collect();
                if !cores.is_empty() {
                    section(b, t(k, "코어별", "Cores"));
                    let types: Vec<String> = cpu["core_types"].as_array().into_iter().flatten().map(|v| v.as_str().unwrap_or("").to_string()).collect();
                    core_bars(b, &cores, &types);
                    for g in cpu["core_groups"].as_array().into_iter().flatten() {
                        let kind = g["kind"].as_str().unwrap_or("");
                        let n = g["count"].as_i64().unwrap_or(0);
                        let label = match (kind, k) {
                            ("efficiency", true) => format!("효율 코어 {n}개"),
                            ("efficiency", false) => format!("Efficiency cores ({n})"),
                            ("performance", true) => format!("성능 코어 {n}개"),
                            ("performance", false) => format!("Performance cores ({n})"),
                            ("super", true) => format!("슈퍼 코어 {n}개"),
                            ("super", false) => format!("Super cores ({n})"),
                            _ => format!("{kind} ({n})"),
                        };
                        row(b, &label, &pct(&g["usage_percent"]), Some(core_color(kind)), None);
                    }
                }
                section(b, t(k, "정보", "Details"));
                if !sys["sensors"]["cpu_max_c"].is_null() {
                    row(b, t(k, "온도 (가장 뜨거운 곳)", "Temperature (hottest)"), &celsius(&sys["sensors"]["cpu_max_c"]), None, level_color(&sys["sensors"]["level"]));
                }
                let load: Vec<String> = cpu["load_average"].as_array().into_iter().flatten().filter_map(Value::as_f64).map(|x| format!("{x:.2}")).collect();
                row(b, t(k, "평균 부하", "Load average"), &if load.is_empty() { "–".into() } else { load.join(" · ") }, None, None);
                let up = snap["host"]["uptime_seconds"].as_i64().unwrap_or(0);
                row(b, t(k, "가동 시간", "Uptime"), &if up > 0 { uptime(k, up) } else { "–".into() }, None, None);
                self.top_list(b, t(k, "CPU를 많이 쓰는 프로세스", "Top processes"), t(k, "불러오는 중…", "Loading…"));
            }
            1 => {
                let m = &sys["memory"];
                let caption = format!("{} / {}", bytes(&m["used_bytes"]), bytes(&m["total_bytes"]));
                header(b, t(k, "메모리", "Memory"), &pct(&m["used_percent"]), level_color(&m["level"]), Some(&caption));
                chart(b, &[(series("memory_percent"), NSColor::systemGreenColor())], Some(100.));
                section(b, t(k, "사용량", "Usage"));
                row(b, t(k, "앱", "App"), &bytes(&m["app_bytes"]), Some(blue), None);
                row(b, t(k, "고정", "Wired"), &bytes(&m["wired_bytes"]), Some(NSColor::systemOrangeColor()), None);
                row(b, t(k, "압축", "Compressed"), &bytes(&m["compressed_bytes"]), Some(NSColor::systemPinkColor()), None);
                row(b, t(k, "캐시", "Cached files"), &bytes(&m["cached_bytes"]), Some(NSColor::secondaryLabelColor()), None);
                row(b, t(k, "여유", "Free"), &bytes(&m["free_bytes"]), Some(NSColor::clearColor()), None);
                section(b, t(k, "정보", "Details"));
                let pressure = m["pressure_free_percent"].as_i64().filter(|x| (0..=100).contains(x)).map_or("–".into(), |free| {
                    let word = match m["level"].as_str() {
                        Some("warning") => t(k, "주의", "Warning"),
                        Some("critical") => t(k, "위험", "Critical"),
                        _ => t(k, "정상", "Normal"),
                    };
                    if k { format!("{word} (여유 {free}%)") } else { format!("{word} ({free}% free)") }
                });
                row(b, t(k, "메모리 압력", "Memory pressure"), &pressure, None, level_color(&m["level"]));
                let swap = if m["swap_total_bytes"].as_f64() == Some(0.) { t(k, "사용 안 함", "Not in use").to_string() } else if m["swap_used_bytes"].is_null() { "–".into() } else { format!("{} / {}", bytes(&m["swap_used_bytes"]), bytes(&m["swap_total_bytes"])) };
                row(b, t(k, "스왑", "Swap"), &swap, None, None);
                self.top_list(b, t(k, "메모리를 많이 쓰는 프로세스", "Top processes"), t(k, "불러오는 중…", "Loading…"));
            }
            2 => {
                let dk = &sys["disk"];
                let used = dk["total_bytes"].as_f64().zip(dk["free_bytes"].as_f64()).map(|(a, f)| Value::from(a - f)).unwrap_or(Value::Null);
                let caption = (!dk["total_bytes"].is_null()).then(|| format!("{} / {}", bytes(&used), bytes(&dk["total_bytes"])));
                header(b, t(k, "디스크", "Disk"), &pct(&dk["used_percent"]), level_color(&dk["level"]), caption.as_deref());
                chart(b, &[(series("disk_read_bytes_per_second"), blue.clone()), (series("disk_write_bytes_per_second"), red.clone())], None);
                section(b, t(k, "속도", "Speed"));
                row(b, t(k, "읽기", "Read"), &rate_text(&dk["read_bytes_per_second"]), Some(blue), None);
                row(b, t(k, "쓰기", "Write"), &rate_text(&dk["write_bytes_per_second"]), Some(red), None);
                section(b, t(k, "정보", "Details"));
                row(b, t(k, "전체 용량", "Total capacity"), &bytes(&dk["total_bytes"]), None, None);
                row(b, t(k, "여유 공간", "Available"), &bytes(&dk["free_bytes"]), None, None);
                row(b, t(k, "부팅 후 읽음", "Read since startup"), &bytes(&dk["read_since_boot_bytes"]), None, None);
                row(b, t(k, "부팅 후 씀", "Written since startup"), &bytes(&dk["written_since_boot_bytes"]), None, None);
                let drives = sys["drives"].as_array().cloned().unwrap_or_default();
                for dr in &drives {
                    let title = if drives.len() > 1 { format!("{} · {}", t(k, "SSD 건강 상태", "SSD health"), dr["model"].as_str().unwrap_or("")) } else { t(k, "SSD 건강 상태", "SSD health").into() };
                    section(b, &title);
                    let state = match dr["level"].as_str() {
                        Some("warning") => t(k, "주의", "Warning"),
                        Some("critical") => t(k, "위험", "Critical"),
                        _ => t(k, "정상", "Good"),
                    };
                    let n = |key: &str| dr[key].as_i64().map_or("–".into(), |x| x.to_string());
                    row(b, t(k, "상태", "Status"), state, None, level_color(&dr["level"]));
                    row(b, t(k, "사용한 수명", "Life used"), &dr["percentage_used"].as_i64().map_or("–".into(), |x| format!("{x}%")), None, None);
                    row(b, t(k, "예비 공간", "Available spare"), &dr["available_spare_percent"].as_i64().map_or("–".into(), |x| format!("{x}%")), None, None);
                    if let Some(c) = dr["temperature_c"].as_i64() {
                        row(b, t(k, "온도", "Temperature"), &format!("{c}°C"), None, None);
                    }
                    row(b, t(k, "사용 시간", "Power-on hours"), &if k { format!("{}시간", n("power_on_hours")) } else { format!("{} h", n("power_on_hours")) }, None, None);
                    row(b, t(k, "전원 켠 횟수", "Power cycles"), &n("power_cycles"), None, None);
                    row(b, t(k, "비정상 종료", "Unsafe shutdowns"), &n("unsafe_shutdowns"), None, None);
                    let errors = dr["media_errors"].as_i64().unwrap_or(0);
                    row(b, t(k, "미디어 오류", "Media errors"), &n("media_errors"), None, (errors > 0).then(NSColor::systemOrangeColor));
                    row(b, t(k, "평생 읽음 · 씀", "Lifetime read · written"), &format!("{} · {}", bytes(&dr["data_read_bytes"]), bytes(&dr["data_written_bytes"])), None, None);
                }
                let volumes = sys["volumes"].as_array().cloned().unwrap_or_default();
                if !volumes.is_empty() {
                    section(b, t(k, "연결된 디스크", "Volumes"));
                    for v in &volumes {
                        row_gap(b, v["name"].as_str().unwrap_or(""), &pct(&v["used_percent"]), None, None, 5.);
                        row_gap(b, t(k, "전체 용량", "Total capacity"), &bytes(&v["total_bytes"]), None, None, 3.);
                        row_gap(b, t(k, "여유 공간", "Available"), &bytes(&v["free_bytes"]), None, None, 3.);
                    }
                }
                self.top_list(b, t(k, "디스크를 많이 쓰는 프로세스", "Top processes"), t(k, "지금 디스크를 쓰는 프로세스가 없어요.", "No process is using the disk right now."));
            }
            3 => {
                let n = &sys["network"];
                header(b, t(k, "네트워크", "Network"), &format!("↓ {}", rate_text(&n["download_bytes_per_second"])), None, Some(&format!("↑ {}", rate_text(&n["upload_bytes_per_second"]))));
                chart(b, &[(series("download_bytes_per_second"), blue.clone()), (series("upload_bytes_per_second"), red.clone())], None);
                section(b, t(k, "속도", "Speed"));
                row(b, t(k, "다운로드", "Download"), &rate_text(&n["download_bytes_per_second"]), Some(blue), None);
                row(b, t(k, "업로드", "Upload"), &rate_text(&n["upload_bytes_per_second"]), Some(red), None);
                section(b, t(k, "정보", "Details"));
                row(b, t(k, "연결", "Interface"), n["interface"].as_str().unwrap_or("–"), None, None);
                row(b, t(k, "내부 IP", "Local IP"), n["local_ip"].as_str().unwrap_or("–"), None, None);
                row(b, t(k, "부팅 후 받음", "Received since startup"), &bytes(&n["received_since_boot_bytes"]), None, None);
                row(b, t(k, "부팅 후 보냄", "Sent since startup"), &bytes(&n["sent_since_boot_bytes"]), None, None);
                let net = &n["internet"];
                let conns = net["connections"].as_array().cloned().unwrap_or_default();
                if !conns.is_empty() {
                    section(b, t(k, "인터넷 연결", "Internet"));
                    let check = net["check_enabled"] == true;
                    let live = conns.iter().filter(|c| c["connected"] == true).count();
                    for c in &conns {
                        let name = format!("{}{}", c["name"].as_str().unwrap_or(""), if c["is_primary"] == true && live > 1 { t(k, " (주 연결)", " (main)") } else { "" });
                        let state = if c["connected"] != true {
                            t(k, "연결 안 됨", "Not connected").to_string()
                        } else {
                            match c["internet"].as_str() {
                                Some("ok") => format!("{}{}", t(k, "인터넷 정상", "Online"), c["latency_ms"].as_f64().map_or(String::new(), |m| format!(" · {m:.0} ms"))),
                                Some("no_internet") => t(k, "인터넷 안 됨", "No internet").into(),
                                Some("captive_portal") => t(k, "로그인 필요", "Login page").into(),
                                _ if check => t(k, "확인 중…", "Checking…").into(),
                                _ => t(k, "연결됨", "Connected").into(),
                            }
                        };
                        row(b, &name, &state, None, level_color(&c["level"]));
                    }
                    if !check {
                        b.y += 5.;
                        let f = font(10., 0.);
                        b.y += b.para(b.x, b.w, t(k, "설정에서 \"인터넷 연결 확인\"을 켜면 연결마다 인터넷이 되는지와 응답 속도를 확인해요.",
                            "Turn on \"Check internet connection\" in Settings to test each connection and its response time."), &f, secondary());
                    }
                }
                let w = &sys["wifi"];
                if !w.is_null() {
                    section(b, "Wi-Fi");
                    row(b, t(k, "신호", "Signal"), &w["rssi_dbm"].as_i64().map_or(t(k, "연결 안 됨", "Not connected").into(), |x| format!("{x} dBm")), None, None);
                    if let Some(x) = w["noise_dbm"].as_i64() {
                        row(b, t(k, "잡음", "Noise"), &format!("{x} dBm"), None, None);
                    }
                    if let Some(c) = w["channel"].as_i64() {
                        let band = w["band_ghz"].as_f64().map_or(String::new(), |g| if g == 2.4 { format!(" · {g:.1} GHz") } else { format!(" · {g:.0} GHz") });
                        row(b, t(k, "채널", "Channel"), &format!("{c}{band}"), None, None);
                    }
                    if let Some(x) = w["transmit_rate_mbps"].as_f64() {
                        row(b, t(k, "전송 속도", "Transmit rate"), &format!("{x:.0} Mbps"), None, None);
                    }
                }
                self.top_list(b, t(k, "네트워크를 많이 쓰는 프로세스", "Top processes"), t(k, "측정 중… (약 5초)", "Measuring… (about 5 s)"));
            }
            4 => {
                let g = &sys["gpu"];
                let mut cap = vec![];
                if let Some(m) = g["model"].as_str() {
                    cap.push(m.to_string())
                }
                if let Some(c) = g["cores"].as_i64() {
                    cap.push(if k { format!("{c}코어") } else { format!("{c} cores") })
                }
                let cap = (!g.is_null()).then(|| cap.join(" · "));
                header(b, "GPU", &pct(&g["utilization_percent"]), level_color(&g["level"]), cap.as_deref());
                chart(b, &[(series("gpu_percent"), NSColor::systemPurpleColor())], Some(100.));
                section(b, t(k, "사용량", "Usage"));
                row(b, t(k, "전체", "Device"), &pct(&g["utilization_percent"]), Some(NSColor::systemPurpleColor()), None);
                row(b, t(k, "렌더러", "Renderer"), &pct(&g["renderer_percent"]), None, None);
                row(b, t(k, "타일러", "Tiler"), &pct(&g["tiler_percent"]), None, None);
                row(b, t(k, "사용 중인 메모리", "Memory in use"), &bytes(&g["memory_in_use_bytes"]), None, None);
                if g.is_null() {
                    b.y += 12.;
                    let f = font(11., 0.);
                    b.text_at(b.x, b.y, t(k, "이 Mac에서는 GPU 사용량을 읽을 수 없어요.", "GPU usage isn't available on this Mac."), &f, secondary());
                    b.y += line_h(&f);
                }
            }
            _ => {
                let sn = &sys["sensors"];
                let bat = &sys["battery"];
                header(b, t(k, "온도", "Temperature"), &celsius(&sn["cpu_max_c"]), level_color(&sn["level"]), Some(t(k, "CPU에서 가장 뜨거운 곳", "Hottest CPU sensor")));
                chart(b, &[(series("cpu_temperature_c"), NSColor::systemOrangeColor())], Some(110.));
                section(b, t(k, "온도", "Temperatures"));
                row(b, t(k, "CPU 평균", "CPU average"), &celsius(&sn["cpu_average_c"]), Some(NSColor::systemOrangeColor()), None);
                row(b, t(k, "CPU 최고", "CPU hottest"), &celsius(&sn["cpu_max_c"]), None, None);
                if !sn["ssd_c"].is_null() {
                    row(b, "SSD", &celsius(&sn["ssd_c"]), None, None);
                }
                if !sn["battery_c"].is_null() {
                    row(b, t(k, "배터리", "Battery"), &celsius(&sn["battery_c"]), None, None);
                }
                let fans = sn["fans"].as_array().cloned().unwrap_or_default();
                if !sn.is_null() && (!fans.is_empty() || !sn["system_power_watts"].is_null()) {
                    section(b, t(k, "팬·전력", "Fans and power"));
                    for f in &fans {
                        let i = f["index"].as_i64().unwrap_or(0);
                        let name = if fans.len() > 1 { if k { format!("팬 {}", i + 1) } else { format!("Fan {}", i + 1) } } else { t(k, "팬", "Fan").into() };
                        let max = f["max_rpm"].as_f64().map_or(String::new(), |m| format!(" / {}", m as i64));
                        row(b, &name, &format!("{} rpm{max}", f["rpm"].as_f64().unwrap_or(0.) as i64), None, None);
                    }
                    if let Some(w) = sn["system_power_watts"].as_f64() {
                        row(b, t(k, "시스템 전력", "System power"), &format!("{w:.1} W"), None, None);
                    }
                }
                if !bat.is_null() {
                    section(b, t(k, "배터리", "Battery"));
                    row(b, t(k, "충전량", "Charge"), &bat["percent"].as_i64().map_or("–".into(), |x| format!("{x}%")), None, None);
                    let state = if bat["charging"] == true { t(k, "충전 중", "Charging") } else if bat["plugged_in"] == true { t(k, "전원 연결됨", "Plugged in") } else { t(k, "배터리 사용 중", "On battery") };
                    row(b, t(k, "상태", "State"), state, None, None);
                    if let Some(h) = bat["health_percent"].as_f64() {
                        row(b, t(k, "배터리 성능", "Health"), &format!("{h:.0}%"), None, None);
                    }
                    if let Some(c) = bat["cycle_count"].as_i64() {
                        row(b, t(k, "충전 횟수", "Cycles"), &c.to_string(), None, None);
                    }
                }
                let temps = sn["temperatures"].as_array().cloned().unwrap_or_default();
                if !temps.is_empty() {
                    b.y += 12.;
                    let title = if k { format!("센서 전체 {}개", temps.len()) } else { format!("All {} sensors", temps.len()) };
                    let link = disclosure(b.d, 61, &title, 11., NSColor::labelColor(), self.sensors_open);
                    let ls = size(&link);
                    b.add(link.into_super().into_super(), r(b.x - 2., b.y, ls.width, ls.height), format!("{title}{}", self.sensors_open));
                    // DisclosureGroup's row is 22 points tall.
                    b.y += ls.height.max(22.);
                    if self.sensors_open {
                        b.y += 4.;
                        for (n, tmp) in temps.iter().enumerate() {
                            row_gap(b, tmp["name"].as_str().unwrap_or(""), &celsius(&tmp["celsius"]), None, None, if n == 0 { 0. } else { 3. });
                        }
                    }
                }
                if sn.is_null() && bat.is_null() {
                    b.y += 12.;
                    let f = font(11., 0.);
                    b.text_at(b.x, b.y, t(k, "이 Mac에서는 온도 센서를 읽을 수 없어요.", "Temperature sensors aren't available on this Mac."), &f, secondary());
                    b.y += line_h(&f);
                }
            }
        }
        b.y += 12.;
        b.divider();
        b.y += 12.;
        let link = plain(b.d, 60, t(k, "활성 상태 보기 열기", "Open Activity Monitor"), 11., Some(NSColor::linkColor()));
        let ls = size(&link);
        b.add(link.into_super().into_super(), r(b.x - 2., b.y, ls.width, ls.height), "activity".into());
        b.y += ls.height;
    }

    fn top_list(&self, b: &mut B, title: &str, empty: &str) {
        section(b, title);
        let f = font(12., 0.);
        b.y += 5.;
        if self.processes.is_empty() {
            let cf = font(11., 0.);
            b.text_at(b.x, b.y, empty, &cf, secondary());
            b.y += line_h(&cf);
            return;
        }
        for (n, (name, value, pid)) in self.processes.iter().enumerate() {
            if n > 0 {
                b.y += 5.;
            }
            let h = line_h(&f);
            b.cmds.push(Cmd::Image { r: r(b.x, b.y + h / 2. - 7., 14., 14.), img: process_icon(*pid) });
            let vw = b.text_right(b.x + b.w, b.y, value, &mono(12., 0.), NSColor::labelColor());
            let max = b.w - 20. - vw - 8.;
            // Middle truncation, like `.truncationMode(.middle)`.
            let chars: Vec<char> = name.chars().collect();
            let mut keep = chars.len();
            let mut shown = name.clone();
            while keep > 2 && tw(&shown, &f) > max {
                keep -= 1;
                let head = keep.div_ceil(2);
                shown = chars[..head].iter().chain(['…'].iter()).chain(&chars[chars.len() - (keep - head)..]).collect();
            }
            b.text_at(b.x + 20., b.y, &shown, &f, NSColor::labelColor());
            b.y += h;
        }
    }
}

fn process_icon(pid: i64) -> R<NSImage> {
    unsafe {
        let app: Option<R<AnyObject>> = msg_send![class!(NSRunningApplication), runningApplicationWithProcessIdentifier: pid as i32];
        let icon: Option<R<NSImage>> = app.and_then(|a| msg_send![&*a, icon]);
        icon.unwrap_or_else(|| {
            let ws = NSWorkspace::sharedWorkspace();
            let ty: R<AnyObject> = msg_send![class!(UTType), typeWithIdentifier: &*s("public.unix-executable")];
            msg_send![&*ws, iconForContentType: &*ty]
        })
    }
}
fn core_color(kind: &str) -> R<NSColor> {
    match kind {
        "efficiency" => NSColor::systemGreenColor(),
        "super" => NSColor::systemPurpleColor(),
        _ => NSColor::controlAccentColor(),
    }
}
/// Whether the CLI looks logged in on this Mac (files only; no Keychain read).
pub(crate) fn cli_ready(p: usize) -> bool {
    let Some(home) = std::env::var_os("HOME").map(std::path::PathBuf::from) else { return false };
    if p == 0 {
        home.join(".claude/.credentials.json").exists() || home.join(".claude.json").exists()
    } else {
        let codex = std::env::var_os("CODEX_HOME").filter(|v| !v.is_empty()).map_or(home.join(".codex"), std::path::PathBuf::from);
        codex.join("auth.json").exists() || codex.join("sessions").exists()
    }
}
fn connect_details(k: bool, p: usize, cli: bool) -> String {
    let site = ["claude.ai", "chatgpt.com"][p];
    match (cli, p, k) {
        (true, 0, true) => "Claude Code가 macOS 키체인에 저장해 둔 로그인 정보를 읽기만 해요. 수정하거나 다른 곳에 복사·저장하지 않고, Anthropic 공식 서버(api.anthropic.com)에 남은 사용량을 물어볼 때만 써요. macOS가 허용 여부를 물으면 '항상 허용'을 눌러 주세요 — 그래야 다시 묻지 않아요.".into(),
        (true, 0, false) => "Reads — never changes, copies or stores — the login Claude Code keeps in your macOS Keychain, only to ask Anthropic's own server (api.anthropic.com) for your remaining usage. If macOS asks, choose “Always Allow” so it won't ask again.".into(),
        (true, _, true) => "Codex CLI가 저장해 둔 로그인 파일(~/.codex/auth.json)을 읽기만 해요. 수정하거나 다른 곳에 복사·저장하지 않고, OpenAI 공식 서버(chatgpt.com)에 남은 사용량을 물어볼 때만 써요. 서버 조회가 안 될 때는 Codex 대화 기록 파일(~/.codex/sessions)의 끝부분을 읽어 사용량 숫자만 꺼내요. 대화 내용은 저장하거나 보내지 않아요.".into(),
        (true, _, false) => "Reads — never changes, copies or stores — the login file Codex CLI keeps (~/.codex/auth.json), only to ask OpenAI's own server (chatgpt.com) for your remaining usage. If that check fails, it reads the end of Codex's conversation logs (~/.codex/sessions) to pick out the usage numbers only; conversation text is never stored or sent.".into(),
        (false, _, true) => format!("{site} 공식 로그인 페이지가 그대로 열려요. 비밀번호는 그 페이지에 직접 입력되고, AI Usage는 읽거나 저장하지 않아요. 로그인 상태는 Safari처럼 이 앱 전용 저장공간에 보관되고, '연결 해제'를 누르면 지워져요. Google·Apple로 로그인했다면 그 로그인 상태는 두 서비스가 함께 쓰므로, 웹으로 연결된 서비스를 모두 해제할 때 함께 지워져요."),
        (false, _, false) => format!("The official {site} login page opens as-is. Your password goes straight into that page; AI Usage never reads or stores it. The login is kept in this app's own storage, the way Safari keeps it, and “Disconnect” erases it. A Google or Apple sign-in is shared by both services, so it's erased once no service is connected through the web."),
    }
}

// ---------------------------------------------------------------- detail pieces
fn header(b: &mut B, title: &str, value: &str, level: Option<R<NSColor>>, caption: Option<&str>) {
    let (tf, vf, cf) = (font(13., SEMIBOLD), mono(20., SEMIBOLD), mono(11., 0.));
    let base = tf.ascender().max(vf.ascender());
    b.text_at(b.x, b.y + base - tf.ascender(), title, &tf, NSColor::labelColor());
    b.text_right(b.x + b.w, b.y + base - vf.ascender(), value, &vf, level.unwrap_or_else(NSColor::labelColor));
    let mut h = base + (line_h(&vf) - vf.ascender()).max(line_h(&tf) - tf.ascender());
    if let Some(c) = caption {
        b.text_right(b.x + b.w, b.y + h + 1., c, &cf, secondary());
        h += 1. + line_h(&cf);
    }
    b.y += h;
}
fn chart(b: &mut B, series: &[(Vec<f64>, R<NSColor>)], max: Option<f64>) {
    b.y += 12.;
    let (x, y, w, h) = (b.x, b.y, b.w, 56.);
    let area = r(x, y, w, h);
    b.fill(area, 6., secondary().alpha(0.06));
    b.cmds.push(Cmd::Clip { r: area, radius: 6. });
    for i in 1..=3 {
        let gy = y + h * i as f64 / 4.;
        b.cmds.push(Cmd::Line { pts: vec![NSPoint::new(x, gy), NSPoint::new(x + w, gy)], color: secondary().alpha(0.15), width: 0.5, fill_to: None });
    }
    let top = max.unwrap_or_else(|| series.iter().flat_map(|s| s.0.iter().copied()).fold(0., f64::max).max(1.));
    let capacity = 240.;
    let step = w / (capacity - 1.);
    for (values, color) in series {
        if values.len() < 2 || top <= 0. {
            continue;
        }
        let start = x + w - step * (values.len() - 1) as f64;
        let pts: Vec<NSPoint> = values.iter().enumerate().map(|(i, v)| {
            let f = (v / top).clamp(0., 1.);
            NSPoint::new(start + step * i as f64, y + (h - 1.) - f * (h - 3.))
        }).collect();
        b.cmds.push(Cmd::Line { pts: pts.clone(), color: Paint::from(color.clone()).alpha(0.12), width: 0., fill_to: Some(y + h) });
        b.cmds.push(Cmd::Line { pts, color: color.clone().into(), width: 1.4, fill_to: None });
    }
    b.cmds.push(Cmd::Unclip);
    b.y += h;
}
fn section(b: &mut B, title: &str) {
    b.y += 12.;
    let f = font(11., SEMIBOLD);
    b.text_at(b.x, b.y, title, &f, secondary());
    b.y += line_h(&f);
}
fn row(b: &mut B, label: &str, value: &str, dot: Option<R<NSColor>>, value_color: Option<R<NSColor>>) {
    row_gap(b, label, value, dot, value_color, 5.)
}
fn row_gap(b: &mut B, label: &str, value: &str, dot: Option<R<NSColor>>, value_color: Option<R<NSColor>>, gap: f64) {
    b.y += gap;
    let f = font(12., 0.);
    let h = line_h(&f);
    let mut x = b.x;
    if let Some(dot) = dot {
        let clear = dot.alphaComponent() == 0.;
        b.cmds.push(Cmd::Oval { r: r(x, b.y + h / 2. - 3.5, 7., 7.), color: dot.into(), ring: clear.then(|| secondary().alpha(0.6)) });
        x += 7. + 6.;
    }
    b.text_at(x, b.y, label, &f, NSColor::labelColor());
    b.text_right(b.x + b.w, b.y, value, &mono(12., 0.), value_color.unwrap_or_else(NSColor::labelColor));
    b.y += h;
}
fn core_bars(b: &mut B, values: &[f64], types: &[String]) {
    b.y += 5.;
    let n = values.len() as f64;
    let w = (b.w - 3. * (n - 1.)) / n;
    for (i, v) in values.iter().enumerate() {
        let x = b.x + i as f64 * (w + 3.);
        b.fill(r(x, b.y, w, 30.), 2., secondary().alpha(0.12));
        let h = (30. * v / 100.).max(1.);
        b.fill(r(x, b.y + 30. - h, w, h), 2., core_color(types.get(i).map_or("", String::as_str)));
    }
    b.y += 30.;
}

// ---------------------------------------------------------------- first-run guide
/// OnboardingView: what it is → connect → where to look, 560 × 720.
pub(crate) const GUIDE_W: f64 = 560.;
/// SwiftUI lays the 720-point view out below the 32-point title bar, so the window is 752 tall.
pub(crate) const GUIDE_H: f64 = 752.;
impl Ui {
    /// Content (scrolls) and the bottom bar (step dots and buttons) of the guide.
    pub(crate) fn guide_pages<'a>(&self, d: &'a Delegate, blocks: &[look::Block]) -> (B<'a>, B<'a>) {
        let k = self.ko;
        let mut b = B::new(d, 36., GUIDE_W - 72.);
        b.y = 44.;
        let connected: Vec<usize> = (0..2).filter(|i| self.usage.connection(PROVIDERS[*i]) != "none").collect();
        let title = |b: &mut B, text: &str, size: f64, sub: &str, sub_size: f64| {
            let f = font(size, BOLD);
            b.y += b.para(b.x, b.w, text, &f, NSColor::labelColor());
            b.y += 8.;
            let sf = font(sub_size, 0.);
            // SwiftUI wraps the 15-point lead paragraph at about 320 points in this window
            // (measured on the 1.7.5 guide); the 13-point one uses the full width.
            let w = if sub_size > 14. { b.w.min(320.) } else { b.w };
            b.y += b.para(b.x, w, sub, &sf, secondary());
        };
        match self.guide_step {
            0 => {
                title(&mut b, t(k, "AI 사용량을 한눈에", "Your AI usage at a glance"), 26.,
                    t(k, "Claude와 Codex를 얼마나 더 쓸 수 있는지, 언제 다시 채워지는지 메뉴 막대에서 바로 보여드려요.",
                      "See how much Claude and Codex you have left, and when it refills — right in your menu bar."), 15.);
                b.y += 22.;
                let sample = [
                    look::Block { provider: 0, top: "5d 21h".into(), bottom: "76%".into(), equal: false },
                    look::Block { provider: 1, top: "6d 1h".into(), bottom: "75%".into(), equal: false },
                ];
                menubar_preview(&mut b, &sample);
                b.y += 22.;
                for (n, (icon, head, text)) in [
                    ("gauge.with.dots.needle.67percent", t(k, "남은 사용량", "What's left"), t(k, "5시간 세션 한도와 주간(7일) 한도를 퍼센트로 보여줘요.", "5-hour session and weekly limits, as a percentage.")),
                    ("clock.arrow.circlepath", t(k, "리셋까지 남은 시간", "Time until reset"), t(k, "한도가 언제 다시 채워지는지 알려줘요.", "When each limit refills.")),
                    ("lock.shield", t(k, "안전하게", "Private by design"), t(k, "로그인 정보는 개발자에게 보내지 않아요. Anthropic·OpenAI 공식 서버에 로그인하고 사용량을 물어볼 때만 쓰여요. 이 앱에는 개발자 서버가 없어요.",
                        "Your login is never sent to the developer. It's used only with Anthropic's and OpenAI's own servers, to sign in and ask for usage. This app has no server of its own.")),
                ].into_iter().enumerate() {
                    if n > 0 {
                        b.y += 14.;
                    }
                    feature(&mut b, icon, head, text);
                }
            }
            1 => {
                title(&mut b, t(k, "쓰고 있는 서비스를 연결하세요", "Connect the services you use"), 24.,
                    t(k, "서비스마다 편한 방법을 고르면 돼요. 하나만 연결해도 되고, 나중에 메뉴 막대에서 연결해도 돼요.",
                      "Pick whichever way is easier for each service. One is enough, and you can do this later from the menu bar."), 13.);
                b.y += 16.;
                self.trust(&mut b, false);
                for p in 0..2 {
                    b.y += 16.;
                    if connected.contains(&p) {
                        self.connected_card(&mut b, p);
                    } else {
                        self.connect(&mut b, p, false);
                    }
                }
                b.y += 8.;
            }
            _ => {
                let none = connected.is_empty();
                title(&mut b, if none { t(k, "거의 다 됐어요", "Almost there") } else { t(k, "준비 완료!", "You're all set!") }, 26.,
                    if none { t(k, "화면 오른쪽 위 메뉴 막대의 게이지 아이콘을 누르면 언제든 연결할 수 있어요.", "Click the gauge icon at the top right of your screen any time to connect.") }
                    else { t(k, "이제 화면 오른쪽 위 메뉴 막대에 이렇게 보여요.", "Look at the top right of your screen — it now shows:") }, 15.);
                if !none {
                    b.y += 20.;
                    menubar_preview(&mut b, blocks);
                    b.y += 20.;
                    for (n, (icon, head, text)) in [
                        ("arrow.up", t(k, "윗줄", "Top line"), t(k, "한도가 다시 채워지기까지 남은 시간 (예: 5d 21h = 5일 21시간)", "Time until the limit refills (e.g. 5d 21h)")),
                        ("arrow.down", t(k, "아랫줄", "Bottom line"), t(k, "남은 사용량. 0%가 되면 리셋될 때까지 쓸 수 없어요.", "What's left. At 0% you wait for the reset.")),
                        ("cursorarrow.click", t(k, "클릭하면", "Click it"), t(k, "한도별 자세한 정보와 설정을 볼 수 있어요.", "for details per limit and settings.")),
                    ].into_iter().enumerate() {
                        if n > 0 {
                            b.y += 12.;
                        }
                        feature(&mut b, icon, head, text);
                    }
                }
                b.y += 20.;
                let can = self.update.can_install();
                let c = check(d, 83, t(k, "Mac에 로그인하면 자동으로 실행", "Open automatically when I log in"), self.guide_login);
                c.setFont(Some(&NSFont::systemFontOfSize(13.)));
                c.sizeToFit();
                c.setEnabled(can);
                let cs = size(&c);
                b.add(c.into_super().into_super(), r(b.x, b.y, cs.width, cs.height), format!("login{}{can}", self.guide_login));
                b.y += cs.height;
                if !can {
                    b.y += 20.;
                    let f = font(10., 0.);
                    b.y += b.para(b.x, b.w, t(k, "앱을 응용 프로그램 폴더로 옮기면 켤 수 있어요.", "Move the app to your Applications folder to turn this on."), &f, secondary());
                }
            }
        }
        // Bottom bar: dots left; skip, back, primary right; padding 20.
        let mut bar = B::new(d, 20., GUIDE_W - 40.);
        bar.y = 20.;
        let primary_title = [t(k, "시작하기", "Get started"), t(k, "다음", "Next"), t(k, "완료", "Done")][self.guide_step.min(2)];
        let go = unsafe { NSButton::buttonWithTitle_target_action(&s(primary_title), Some(d), Some(sel!(press:)), mt()) };
        go.setTag(81);
        go.setKeyEquivalent(&s("\r"));
        go.setEnabled(!(self.guide_step == 1 && connected.is_empty()));
        go.sizeToFit();
        let gs = size(&go);
        let h = gs.height;
        let mut right = bar.x + bar.w - gs.width;
        bar.add(go.into_super().into_super(), r(right, bar.y, gs.width, h), format!("go{primary_title}{}", connected.is_empty()));
        if self.guide_step > 0 {
            let back = unsafe { NSButton::buttonWithTitle_target_action(&s(t(k, "이전", "Back")), Some(d), Some(sel!(press:)), mt()) };
            back.setTag(80);
            back.sizeToFit();
            let bs = size(&back);
            right -= bs.width + 8.;
            bar.add(back.into_super().into_super(), r(right, bar.y, bs.width, bs.height), "back".into());
        }
        if self.guide_step == 1 && connected.is_empty() {
            let skip = plain(d, 82, t(k, "나중에 할게요", "Skip for now"), 13., Some(NSColor::secondaryLabelColor()));
            let ss = size(&skip);
            right -= ss.width + 14.;
            bar.add(skip.into_super().into_super(), r(right, bar.y + (h - ss.height) / 2., ss.width, ss.height), "skip".into());
        }
        let mut x = bar.x;
        for i in 0..3 {
            let w = if i == self.guide_step { 18. } else { 6. };
            let color: Paint = if i == self.guide_step { NSColor::controlAccentColor().into() } else { secondary().alpha(0.3) };
            bar.fill(r(x, bar.y + h / 2. - 3., w, 6.), 3., color);
            x += w + 6.;
        }
        bar.y += h + 20.;
        (b, bar)
    }

    /// OnboardingConnectCard for a connected service.
    fn connected_card(&self, b: &mut B, p: usize) {
        let k = self.ko;
        let row = lock(&self.shared).ai.as_array().into_iter().flatten().find(|r| r["provider"] == PROVIDERS[p]).cloned().unwrap_or_default();
        let (x0, w0, top) = (b.x, b.w, b.y);
        let bg = b.cmds.len();
        b.x += 14.;
        b.w -= 28.;
        b.y += 14.;
        let (nf, cf) = (font(13., BOLD), font(10., 0.));
        let block = line_h(&nf) + 2. + line_h(&cf);
        if let Some(logo) = look::logo(p) {
            let img = look::tinted(&logo, &NSColor::labelColor().into(), NSSize::new(24., 24.));
            b.cmds.push(Cmd::Image { r: r(b.x, b.y + block / 2. - 12., 24., 24.), img });
        }
        b.text_at(b.x + 36., b.y, NAMES[p], &nf, NSColor::labelColor());
        let via = if self.usage.connection(PROVIDERS[p]) == "web" { ["claude.ai", "chatgpt.com"][p] } else { CLI[p] };
        b.text_at(b.x + 36., b.y + line_h(&nf) + 2., &if k { format!("{via} 로그인으로 연결") } else { format!("Connected via {via}") }, &cf, secondary());
        if row["fetched_at"].is_string() {
            let lf = font(12., MEDIUM);
            let w = b.text_right(b.x + b.w, b.y + block / 2. - line_h(&lf) / 2., t(k, "연결됨", "Connected"), &lf, NSColor::systemGreenColor());
            b.symbol(b.x + b.w - w - 18., b.y + block / 2., "checkmark.circle.fill", 12., MEDIUM, NSColor::systemGreenColor());
        } else if !row["error"].is_string() {
            b.add(spinner(), r(b.x + b.w - 16., b.y + block / 2. - 8., 16., 16.), "spin".into());
        }
        b.y += block;
        let windows = row["windows"].as_array().cloned().unwrap_or_default();
        if let Some(w) = windows.iter().find(|w| w["kind"] == "weekly").or(windows.first()) {
            b.y += 10.;
            let kind = match w["kind"].as_str() {
                Some("session_5h") => t(k, "5시간 세션", "5-hour session").to_string(),
                Some("weekly") => t(k, "주간 (7일)", "Weekly (7 days)").to_string(),
                _ => w["label"].as_str().unwrap_or("").to_string(),
            };
            let left = w["remaining_percent"].as_f64().unwrap_or(0.).round() as i64;
            let text = if k { format!("지금 {kind} 한도가 {left}% 남았어요.") } else { format!("{left}% of your {kind} limit is left.") };
            b.y += b.para(b.x, b.w, &text, &cf, secondary());
        } else if let Some(e) = row["error"].as_str() {
            b.y += 10.;
            self.error_banner(b, p, e, None);
            b.y += 10.;
            let link = plain(b.d, 40 + 3 * p as isize + 2, t(k, "다른 방법으로 연결하기", "Connect another way"), 10., Some(NSColor::linkColor()));
            let ls = size(&link);
            b.add(link.into_super().into_super(), r(b.x - 2., b.y, ls.width, ls.height), "another".into());
            b.y += ls.height;
        }
        b.y += 14.;
        b.cmds.insert(bg, Cmd::Fill { r: r(x0, top, w0, b.y - top), radius: 12., color: primary(0.05) });
        b.x = x0;
        b.w = w0;
    }
}

/// MenuBarPreview: a dark strip with the real status image in white, Wi-Fi and the time.
fn menubar_preview(b: &mut B, blocks: &[look::Block]) {
    let (x, y, w, h) = (b.x, b.y, b.w, 30.);
    b.cmds.push(Cmd::Gradient { r: r(x, y, w, h), radius: 8., from: look::rgb(0.16, 0.2, 0.3), to: look::rgb(0.1, 0.12, 0.2) });
    let white = NSColor::whiteColor();
    let time = unsafe {
        let f: R<AnyObject> = msg_send![class!(NSDateFormatter), new];
        let locale: R<AnyObject> = msg_send![class!(NSLocale), currentLocale];
        let _: () = msg_send![&*f, setLocale: &*locale];
        let _: () = msg_send![&*f, setLocalizedDateFormatFromTemplate: &*s("jmm")];
        let date: R<AnyObject> = msg_send![class!(NSDate), date];
        let out: R<NSString> = msg_send![&*f, stringFromDate: &*date];
        out.to_string()
    };
    let tf = font(12., MEDIUM);
    let mut right = x + w - 14.;
    right -= b.text_right(right, y + (h - line_h(&tf)) / 2., &time, &tf, Paint::from(white.clone()).alpha(0.9)) + 8.;
    if let Some(wifi) = look::symbol("wifi", 13., 0.) {
        let sz = wifi.size();
        right -= sz.width;
        b.symbol(right, y + h / 2., "wifi", 13., 0., Paint::from(white.clone()).alpha(0.8));
        right -= 8.;
    }
    let img = look::status_image(blocks, false);
    let sz = img.size();
    let tinted = look::tinted(&img, &white.into(), sz);
    b.cmds.push(Cmd::Image { r: r(right - sz.width, y + (h - sz.height) / 2., sz.width, sz.height), img: tinted });
    b.y += h;
}
/// Feature row: accent icon (16 pt in a 24-point column), bold title, secondary text.
fn feature(b: &mut B, icon: &str, title: &str, text: &str) {
    let tf = font(13., SEMIBOLD);
    if let Some(img) = look::symbol(icon, 16., 0.) {
        let sz = img.size();
        let tinted = look::tinted(&img, &NSColor::controlAccentColor().into(), sz);
        b.cmds.push(Cmd::Image { r: r(b.x + 12. - sz.width / 2., b.y + line_h(&tf) / 2. - sz.height / 2. + 1., sz.width, sz.height), img: tinted });
    }
    let x = b.x + 36.;
    b.text_at(x, b.y, title, &tf, NSColor::labelColor());
    b.y += line_h(&tf) + 2.;
    b.y += b.para(x, b.w - 36., text, &font(12., 0.), secondary());
}
