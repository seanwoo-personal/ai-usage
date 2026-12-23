//! All Carbon registrations and run-loop sources are owned by the main thread.
use super::{
    capture::{request_access, CFRelease, Ref},
    ensure_exclusive, legacy, tr, trusted,
};
use block2::RcBlock;
use objc2::{rc::Retained, MainThreadMarker};
use objc2_app_kit::{NSAlert, NSApplication, NSEvent, NSEventMask, NSTextField};
use objc2_foundation::{NSSize, NSString, NSUserDefaults};
use std::{
    cell::RefCell,
    ptr::{null_mut, NonNull},
};

#[repr(C)]
struct Pair(u32, u32);
#[link(name = "Carbon", kind = "framework")]
extern "C" {
    fn GetApplicationEventTarget() -> Ref;
    fn InstallEventHandler(
        target: Ref,
        callback: extern "C" fn(Ref, Ref, Ref) -> i32,
        n: u32,
        event: &Pair,
        info: Ref,
        out: *mut Ref,
    ) -> i32;
    fn RegisterEventHotKey(
        code: u32,
        modifiers: u32,
        id: Pair,
        target: Ref,
        options: u32,
        hotkey: *mut Ref,
    ) -> i32;
    fn UnregisterEventHotKey(hotkey: Ref) -> i32;
}
#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    fn CGEventTapCreate(
        location: u32,
        place: u32,
        options: u32,
        mask: u64,
        callback: extern "C" fn(Ref, u32, Ref, Ref) -> Ref,
        info: Ref,
    ) -> Ref;
    fn CGEventTapEnable(port: Ref, enabled: bool);
    fn CGEventGetIntegerValueField(event: Ref, field: u32) -> i64;
    fn CGEventGetFlags(event: Ref) -> u64;
}
#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    static kCFRunLoopCommonModes: Ref;
    fn CFMachPortCreateRunLoopSource(allocator: Ref, port: Ref, order: isize) -> Ref;
    fn CFMachPortInvalidate(port: Ref);
    fn CFRunLoopGetMain() -> Ref;
    fn CFRunLoopAddSource(loop_ref: Ref, source: Ref, modes: Ref);
    fn CFRunLoopRemoveSource(loop_ref: Ref, source: Ref, modes: Ref);
}

const CMD: u32 = 1 << 8;
const SHIFT: u32 = 1 << 9;
const OPTION: u32 = 1 << 11;
const CONTROL: u32 = 1 << 12;
const FUNCTIONS: [u32; 20] = [
    122, 120, 99, 118, 96, 97, 98, 100, 101, 109, 103, 111, 105, 107, 113, 106, 64, 79, 80, 90,
];
const LETTERS: &[u8] = b"ASDFHGZXCV BQWERYT123465 97 80 OU IP LJ K    NM";
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Key(u32, u32);
const DEFAULT: Key = Key(17, CONTROL | OPTION);

impl Key {
    fn normalized(raw: u32, modifiers: u32) -> Self {
        let code = match raw {
            160 => 99,
            131 | 177 => 118,
            176 => 96,
            178 => 97,
            _ => raw,
        };
        Self(code, modifiers)
    }
    fn from_event(raw: u32, flags: u64) -> Self {
        let mut modifiers = 0;
        for (shift, carbon) in [(17, SHIFT), (18, CONTROL), (19, OPTION), (20, CMD)] {
            if flags & (1 << shift) != 0 {
                modifiers |= carbon
            }
        }
        Self::normalized(raw, modifiers)
    }
    fn special(self) -> bool {
        matches!(self.0, 99 | 118 | 96 | 97)
    }
    fn allowed(self) -> bool {
        if self.1 & !(CMD | SHIFT | OPTION | CONTROL) != 0 {
            return false;
        }
        if FUNCTIONS.contains(&self.0) {
            return true;
        }
        let plain = self.0 == 49
            || LETTERS
                .get(self.0 as usize)
                .is_some_and(u8::is_ascii_alphanumeric);
        plain && (self.1 & (CONTROL | OPTION) != 0 || self.1 == (CMD | SHIFT))
    }
    fn label(self) -> String {
        let mut label = String::new();
        for (flag, symbol) in [(CONTROL, '⌃'), (OPTION, '⌥'), (SHIFT, '⇧'), (CMD, '⌘')] {
            if self.1 & flag != 0 {
                label.push(symbol)
            }
        }
        if let Some(idx) = FUNCTIONS.iter().position(|c| *c == self.0) {
            label += &format!("F{}", idx + 1)
        } else if self.0 == 49 {
            label += "Space"
        } else if let Some(c) = LETTERS.get(self.0 as usize) {
            label.push(*c as char)
        }
        label
    }
    fn load() -> Self {
        let read = |prefs: &NSUserDefaults| {
            let value = |name: &str| {
                prefs
                    .stringForKey(&NSString::from_str(name))?
                    .to_string()
                    .parse()
                    .ok()
            };
            let key = Self::normalized(value("hotKeyCode")?, value("hotKeyModifiers")?);
            key.allowed().then_some(key)
        };
        read(&NSUserDefaults::standardUserDefaults())
            .or_else(|| read(&*legacy()?))
            .unwrap_or(DEFAULT)
    }
    fn save(self) {
        let prefs = NSUserDefaults::standardUserDefaults();
        prefs.setInteger_forKey(self.0 as isize, &NSString::from_str("hotKeyCode"));
        prefs.setInteger_forKey(self.1 as isize, &NSString::from_str("hotKeyModifiers"));
    }
}

struct Tap {
    port: Ref,
    source: Ref,
}
impl Tap {
    fn open() -> Option<Self> {
        if !trusted() {
            return None;
        }
        unsafe {
            let port = CGEventTapCreate(0, 0, 0, (1 << 10) | (1 << 11), tap_handler, null_mut());
            if port.is_null() {
                return None;
            }
            let source = CFMachPortCreateRunLoopSource(null_mut(), port, 0);
            if source.is_null() {
                CFMachPortInvalidate(port);
                CFRelease(port);
                return None;
            }
            CFRunLoopAddSource(CFRunLoopGetMain(), source, kCFRunLoopCommonModes);
            CGEventTapEnable(port, true);
            Some(Self { port, source })
        }
    }
}
impl Drop for Tap {
    fn drop(&mut self) {
        unsafe {
            CFRunLoopRemoveSource(CFRunLoopGetMain(), self.source, kCFRunLoopCommonModes);
            CFMachPortInvalidate(self.port);
            CFRelease(self.source);
            CFRelease(self.port);
        }
    }
}

struct Center {
    key: Key,
    carbon: Ref,
    tap: Option<Tap>,
    press: Option<fn()>,
    recording: Option<Retained<NSTextField>>,
    picked: Key,
    swallowed: Option<u32>,
}
thread_local! {
    static CENTER:RefCell<Center>=RefCell::new(Center{
        key:Key::load(),carbon:null_mut(),tap:None,press:None,recording:None,picked:DEFAULT,swallowed:None,
    });
}

impl Center {
    fn update_tap(&mut self) {
        if self.recording.is_some() || (self.key.special() && !self.carbon.is_null()) {
            if self.tap.is_none() {
                self.tap = Tap::open()
            }
        } else {
            self.tap = None;
            self.swallowed = None;
        }
    }
    fn register(&mut self, key: Key) -> Result<(), String> {
        if self.key == key && !self.carbon.is_null() {
            return Ok(());
        }
        let mut carbon = null_mut();
        unsafe {
            // Keep the old key registered until the new one succeeds.
            let status = RegisterEventHotKey(
                key.0,
                key.1,
                Pair(u32::from_be_bytes(*b"QTR1"), 1),
                GetApplicationEventTarget(),
                0,
                &mut carbon,
            );
            if status != 0 {
                return Err(format!(
                    "{} {} ({status})",
                    key.label(),
                    tr("단축키 등록 실패", "shortcut unavailable")
                ));
            }
            if !self.carbon.is_null() && UnregisterEventHotKey(self.carbon) != 0 {
                UnregisterEventHotKey(carbon);
                return Err(tr(
                    "이전 단축키 해제 실패",
                    "Cannot unregister the old shortcut",
                )
                .into());
            }
        }
        self.carbon = carbon;
        self.key = key;
        self.update_tap();
        Ok(())
    }
    fn pick(&mut self, key: Key) -> bool {
        if let Some(label) = &self.recording {
            if key.allowed() {
                self.picked = key;
                label.setStringValue(&NSString::from_str(&key.label()));
                return true;
            }
        }
        false
    }
}

// Carbon has matched the key already. A tap or simulated event must match it here.
fn dispatch(current: Key, key: Key, repeated: bool, press: Option<fn()>) -> bool {
    if current != key || !key.allowed() {
        return false;
    }
    if !repeated {
        if let Some(f) = press {
            f()
        }
    }
    true
}

/// Exercise the raw key mapping and shared dispatch without registering a shortcut.
pub fn fake_hotkey(f4: bool, press: fn()) -> bool {
    let (current, event) = if f4 {
        (Key(118, 0), Key::from_event(177, 0))
    } else {
        (DEFAULT, Key::from_event(17, (1 << 18) | (1 << 19)))
    };
    dispatch(current, event, false, Some(press))
}

// System callbacks cannot unwind. A busy or panicking handler passes the
// event through instead of aborting the app.
fn with_center<R>(f: impl FnOnce(&mut Center) -> R) -> Option<R> {
    CENTER.try_with(|c| borrow_guarded(c, f)).ok().flatten()
}
fn borrow_guarded<T, R>(cell: &RefCell<T>, f: impl FnOnce(&mut T) -> R) -> Option<R> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        cell.try_borrow_mut().ok().map(|mut v| f(&mut v))
    }))
    .ok()
    .flatten()
}

extern "C" fn carbon_handler(_: Ref, _: Ref, _: Ref) -> i32 {
    with_center(|center| {
        if !center.pick(center.key) {
            dispatch(center.key, center.key, false, center.press);
        }
    });
    0
}

extern "C" fn tap_handler(_: Ref, kind: u32, event: Ref, _: Ref) -> Ref {
    with_center(|center| {
        if !matches!(kind, 10 | 11) {
            center.swallowed = None;
            if let Some(tap) = &center.tap {
                unsafe { CGEventTapEnable(tap.port, true) }
            }
            return event;
        }
        let raw = unsafe { CGEventGetIntegerValueField(event, 9) } as u32;
        if kind == 11 {
            if center.swallowed == Some(raw) {
                center.swallowed = None;
                return null_mut();
            }
            return event;
        }
        let key = Key::from_event(raw, unsafe { CGEventGetFlags(event) });
        if center.recording.is_some() {
            if !MainThreadMarker::new()
                .is_some_and(|m| NSApplication::sharedApplication(m).isActive())
                || !center.pick(key)
            {
                return event;
            }
        } else if !center.key.special()
            || !dispatch(
                center.key,
                key,
                unsafe { CGEventGetIntegerValueField(event, 8) } != 0,
                center.press,
            )
        {
            return event;
        }
        center.swallowed = Some(raw);
        null_mut()
    })
    .unwrap_or(event)
}

pub fn install_hotkey(on_press: fn()) -> Result<(), String> {
    assert!(MainThreadMarker::new().is_some());
    CENTER.with_borrow_mut(|center| {
        if center.press.is_none() {
            let event = Pair(u32::from_be_bytes(*b"keyb"), 5);
            let status = unsafe {
                InstallEventHandler(
                    GetApplicationEventTarget(),
                    carbon_handler,
                    1,
                    &event,
                    null_mut(),
                    null_mut(),
                )
            };
            if status != 0 {
                return Err(format!(
                    "{} ({status})",
                    tr("단축키 초기화 실패", "Shortcut setup failed")
                ));
            }
        }
        center.press = Some(on_press);
        // A bare F3 to F6 only reaches us with Accessibility access. Ask before any
        // other access check: macOS drops a prompt that follows a silent check.
        if center.key.special() {
            request_access()
        }
        ensure_exclusive()?;
        center.register(center.key)
    })
}

pub fn retry_hotkey() {
    if MainThreadMarker::new().is_none() {
        return;
    }
    CENTER.with_borrow_mut(|center| {
        if center.press.is_none() || center.recording.is_some() {
            return;
        }
        // Quick Translator may start after us. Release both registrations until
        // it exits, including an existing event tap that would otherwise swallow F4.
        if ensure_exclusive().is_err() {
            center.tap = None;
            center.swallowed = None;
            if !center.carbon.is_null() && unsafe { UnregisterEventHotKey(center.carbon) } == 0 {
                center.carbon = null_mut();
            }
        } else if center.carbon.is_null() {
            let _ = center.register(center.key);
        } else {
            center.update_tap()
        }
    })
}
pub fn hotkey_label() -> String {
    CENTER.with_borrow(|center| {
        let mut label = center.key.label();
        if center.press.is_some() && center.carbon.is_null() {
            label += tr(" · 등록 대기", " · unavailable");
        } else if center.key.special() && center.tap.is_none() {
            label += tr(
                " · fn 또는 손쉬운 사용 권한 필요",
                " · use fn or enable Accessibility",
            )
        }
        label
    })
}

pub fn edit_hotkey() -> Result<(), String> {
    ensure_exclusive()?;
    let mt = MainThreadMarker::new().unwrap();
    let alert = NSAlert::new(mt);
    alert.setMessageText(&NSString::from_str(tr(
        "새 단축키를 누르세요",
        "Press a new shortcut",
    )));
    let mut help = tr(
        "F키 하나 또는 ⌃, ⌥, ⌘⇧와 글자나 숫자를 조합하세요.",
        "Use a function key or combine ⌃, ⌥ or ⌘⇧ with a letter or number.",
    )
    .to_owned();
    if !trusted() {
        help += tr(
            "\nF3~F6은 fn과 함께 누르거나 손쉬운 사용 권한을 켜세요.",
            "\nFor F3 to F6 hold fn or enable Accessibility.",
        )
    }
    alert.setInformativeText(&NSString::from_str(&help));
    alert.addButtonWithTitle(&NSString::from_str(tr("저장", "Save")));
    alert
        .addButtonWithTitle(&NSString::from_str(tr("취소", "Cancel")))
        .setKeyEquivalent(&NSString::from_str("\u{1b}"));
    alert.addButtonWithTitle(&NSString::from_str(tr("기본값 ⌃⌥T", "Reset to ⌃⌥T")));
    let label = NSTextField::labelWithString(
        &NSString::from_str(&CENTER.with_borrow(|c| c.key.label())),
        mt,
    );
    label.setFrameSize(NSSize::new(260., 25.));
    alert.setAccessoryView(Some(&label));
    CENTER.with_borrow_mut(|c| {
        c.picked = c.key;
        c.recording = Some(label);
        c.update_tap()
    });
    let block = RcBlock::new(|event: NonNull<NSEvent>| {
        let e = unsafe { event.as_ref() };
        let key = Key::from_event(e.keyCode().into(), e.modifierFlags().bits() as u64);
        if with_center(|c| c.pick(key)).unwrap_or(false) {
            null_mut()
        } else {
            event.as_ptr()
        }
    });
    let local = unsafe {
        NSEvent::addLocalMonitorForEventsMatchingMask_handler(NSEventMask::KeyDown, &block)
    };
    NSApplication::sharedApplication(mt).activate();
    let response = alert.runModal();
    if let Some(monitor) = local {
        unsafe { NSEvent::removeMonitor(&monitor) }
    }
    CENTER.with_borrow_mut(|center| {
        center.recording = None;
        center.update_tap();
        let key = match response {
            1000 => center.picked,
            1002 => DEFAULT,
            _ => return Ok(()),
        };
        center.register(key)?;
        key.save();
        Ok(())
    })
}

#[test]
fn carbon_and_top_row() {
    let f4 = Key(118, 0);
    for raw in [177, 131, 118] {
        assert_eq!(Key::from_event(raw, 1 << 23), f4);
        assert_ne!(Key::from_event(raw, 1 << 20), f4);
    }
    assert_eq!(f4.label(), "F4");
    assert!(f4.special() && f4.allowed());
    for (raw, name) in [(160, "F3"), (176, "F5"), (178, "F6")] {
        assert_eq!(Key::from_event(raw, 0).label(), name);
    }
    assert_eq!(Key::from_event(17, (1 << 19) | (1 << 18)), DEFAULT);
    assert_eq!(DEFAULT.label(), "⌃⌥T");
    for key in [
        Key(8, CMD),
        Key(0, 0),
        Key(0, SHIFT),
        Key(36, 0),
        Key(53, 0),
        Key(118, u32::MAX),
        Key(u32::MAX, CONTROL),
    ] {
        assert!(!key.allowed())
    }
    assert_eq!(Key(2, SHIFT | CMD).label(), "⇧⌘D");
    assert!(Key(2, SHIFT | CMD).allowed());
    assert_eq!((0..128).filter(|n| Key(*n, CONTROL).allowed()).count(), 57);
}

#[test]
fn simulated_shortcuts_dispatch_exactly_once() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static FIRED: AtomicUsize = AtomicUsize::new(0);
    fn press() {
        FIRED.fetch_add(1, Ordering::Relaxed);
    }
    assert!(fake_hotkey(true, press));
    assert!(fake_hotkey(false, press));
    assert!(!dispatch(DEFAULT, Key(118, 0), false, Some(press)));
    assert!(dispatch(DEFAULT, DEFAULT, true, Some(press)));
    assert_eq!(FIRED.load(Ordering::Relaxed), 2);
}

#[test]
fn callbacks_survive_busy_state_and_panics() {
    let cell = RefCell::new(1);
    assert_eq!(borrow_guarded(&cell, |v| *v + 1), Some(2));
    let held = cell.borrow_mut();
    assert_eq!(borrow_guarded(&cell, |_| ()), None);
    drop(held);
    assert_eq!(
        borrow_guarded(&cell, |_| -> () { panic!("handler bug") }),
        None
    );
    assert_eq!(borrow_guarded(&cell, |v| *v), Some(1));
}
