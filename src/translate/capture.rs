//! Prefer accessibility selection. Use a reversible copy only when that fails.
use super::tr;
use objc2::{
    rc::Retained,
    runtime::{AnyObject, ProtocolObject},
};
use objc2_app_kit::{NSPasteboard, NSPasteboardItem, NSPasteboardTypeString, NSPasteboardWriting};
use objc2_foundation::{NSArray, NSDictionary, NSNumber, NSString};
use std::{ffi::c_void, ptr::null_mut, sync::Mutex, thread::sleep, time::Duration};

pub(super) type Ref = *mut c_void;

#[link(name = "ApplicationServices", kind = "framework")]
extern "C" {
    fn AXIsProcessTrusted() -> u8;
    fn AXIsProcessTrustedWithOptions(options: Option<&NSDictionary<NSString, AnyObject>>) -> u8;
    fn AXUIElementCreateSystemWide() -> Ref;
    fn AXUIElementCopyAttributeValue(element: Ref, key: &NSString, result: *mut Ref) -> i32;
    fn AXUIElementCopyParameterizedAttributeValue(
        element: Ref,
        key: &NSString,
        range: Ref,
        result: *mut Ref,
    ) -> i32;
    fn CGEventSourceFlagsState(state: i32) -> u64;
    fn CGEventCreateKeyboardEvent(source: Ref, key: u16, down: bool) -> Ref;
    fn CGEventSetFlags(event: Ref, flags: u64);
    fn CGEventPost(location: u32, event: Ref);
}
#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    pub(super) fn CFRelease(item: *const c_void);
    fn CFGetTypeID(item: *const c_void) -> usize;
    fn CFStringGetTypeID() -> usize;
}

pub fn trusted() -> bool {
    unsafe { AXIsProcessTrusted() != 0 }
}

/// A macOS 27.3 string constant. The app also runs on older systems, so it is looked up at run time.
fn constant(name: &std::ffi::CStr) -> Option<Retained<NSString>> {
    extern "C" {
        fn dlsym(handle: Ref, name: *const std::ffi::c_char) -> *const *mut NSString;
    }
    // -2 is RTLD_DEFAULT. The symbol points to an immortal CFString.
    unsafe {
        let symbol = dlsym(-2isize as Ref, name.as_ptr());
        symbol.as_ref().and_then(|s| Retained::retain(*s))
    }
}

fn access_options() -> Retained<NSDictionary<NSString, AnyObject>> {
    let prompt = NSString::from_str("AXTrustedCheckOptionPrompt");
    let yes = NSNumber::new_bool(true);
    let yes: &AnyObject = &yes;
    // From 27.3 a prompt must name its targets. A key tap needs access to all apps.
    if let (Some(target), Some(all)) = (
        constant(c"kAXTrustedCheckOptionTargetBundleIdentifier"),
        constant(c"kAXTrustedCheckTargetAllApplications"),
    ) {
        let all: &AnyObject = &all;
        NSDictionary::from_slices(&[&*prompt, &*target], &[yes, all])
    } else {
        NSDictionary::from_slices(&[&*prompt], &[yes])
    }
}

/// Without access, macOS asks the user and offers to open the right settings page.
pub(super) fn request_access() {
    unsafe { AXIsProcessTrustedWithOptions(Some(&access_options())) };
}

// Own one retain from each Create/Copy call, including early returns.
struct Owned(Ref);
impl Drop for Owned {
    fn drop(&mut self) {
        unsafe { CFRelease(self.0) }
    }
}
impl Owned {
    fn new(item: Ref) -> Option<Self> {
        (!item.is_null()).then(|| Self(item))
    }
    fn attr(&self, key: &str) -> Option<Self> {
        let mut item = null_mut();
        if unsafe { AXUIElementCopyAttributeValue(self.0, &NSString::from_str(key), &mut item) }
            != 0
        {
            return None;
        }
        Self::new(item)
    }
    fn text(self) -> Option<String> {
        // NSString and CFString are toll-free bridged.
        if unsafe { CFGetTypeID(self.0) != CFStringGetTypeID() } {
            return None;
        }
        let text = unsafe { &*self.0.cast::<NSString>() }.to_string();
        (!text.trim().is_empty()).then_some(text)
    }
}

fn selected() -> Option<String> {
    let system = Owned::new(unsafe { AXUIElementCreateSystemWide() })?;
    let focus = system.attr("AXFocusedUIElement")?;
    if let Some(s) = focus.attr("AXSelectedText").and_then(Owned::text) {
        return Some(s);
    }
    let range = focus.attr("AXSelectedTextRange")?;
    let mut value = null_mut();
    if unsafe {
        AXUIElementCopyParameterizedAttributeValue(
            focus.0,
            &NSString::from_str("AXStringForRange"),
            range.0,
            &mut value,
        )
    } != 0
    {
        return None;
    }
    Owned::new(value)?.text()
}

pub fn copy(text: &str) -> Result<(), String> {
    let pb = NSPasteboard::generalPasteboard();
    pb.clearContents();
    if !pb.setString_forType(&NSString::from_str(text), unsafe { NSPasteboardTypeString }) {
        return Err(tr("번역문 복사 실패", "Copy failed").into());
    }
    Ok(())
}

fn clipboard(pb: &NSPasteboard) -> Result<String, String> {
    if pb.types().is_some_and(|types| {
        types
            .iter()
            .any(|t| t.to_string() == "org.nspasteboard.ConcealedType")
    }) {
        return Err(tr(
            "비밀로 표시된 클립보드는 번역할 수 없습니다.",
            "The clipboard contains concealed data.",
        )
        .into());
    }
    Ok(pb
        .stringForType(unsafe { NSPasteboardTypeString })
        .map(|s| s.to_string().trim().to_owned())
        .unwrap_or_default())
}
fn snapshot(
    pb: &NSPasteboard,
) -> Option<Retained<NSArray<ProtocolObject<dyn NSPasteboardWriting>>>> {
    let mut saved = Vec::new();
    if let Some(items) = pb.pasteboardItems() {
        for old in items.iter() {
            let item = NSPasteboardItem::new();
            for kind in old.types().iter() {
                if !item.setData_forType(&*old.dataForType(&kind)?, &kind) {
                    return None;
                }
            }
            saved.push(ProtocolObject::from_retained(item));
        }
    } else if pb.types().is_some_and(|types| !types.is_empty()) {
        return None;
    }
    Some(NSArray::from_retained_slice(&saved))
}

fn send_copy() -> Option<()> {
    unsafe {
        let down = Owned::new(CGEventCreateKeyboardEvent(null_mut(), 8, true))?;
        let up = Owned::new(CGEventCreateKeyboardEvent(null_mut(), 8, false))?;
        for event in [down, up] {
            CGEventSetFlags(event.0, 1 << 20);
            CGEventPost(0, event.0)
        }
    }
    Some(())
}
// Keep decision-making independent of permission-sensitive OS calls.
pub(super) fn source(
    trusted: bool,
    selected: impl FnOnce() -> Option<String>,
    clipboard: impl FnOnce(bool) -> Result<String, String>,
) -> Result<String, String> {
    if trusted {
        if let Some(text) = selected().filter(|s| !s.trim().is_empty()) {
            return Ok(text);
        }
    }
    clipboard(trusted)
}

pub(super) fn selected_or_clipboard(trusted: bool) -> Result<String, String> {
    static CAPTURE: Mutex<()> = Mutex::new(());
    let _guard = crate::try_lock(&CAPTURE).ok_or_else(|| {
        tr(
            "선택한 텍스트를 가져오는 중입니다.",
            "Already capturing text.",
        )
    })?;
    source(trusted, selected, read_or_copy)
}

fn read_or_copy(trusted: bool) -> Result<String, String> {
    let pb = NSPasteboard::generalPasteboard();
    if !trusted {
        return clipboard(&pb);
    }
    let busy = tr(
        "보조 키를 놓고 다시 시도해 주세요.",
        "Release the modifier keys and try again.",
    );
    for _ in 0..30 {
        if unsafe { CGEventSourceFlagsState(0) } & (15 << 17) == 0 {
            break;
        }
        sleep(Duration::from_millis(20));
    }
    if unsafe { CGEventSourceFlagsState(0) } & (15 << 17) != 0 {
        return Err(busy.into());
    }
    let before = pb.changeCount();
    let changed = tr(
        "클립보드가 변경됐습니다. 다시 시도해 주세요.",
        "Clipboard changed. Try again.",
    );
    let saved = snapshot(&pb).ok_or(tr(
        "클립보드를 보존할 수 없어 복사를 중단했습니다.",
        "Cannot safely back up the clipboard.",
    ))?;
    if pb.changeCount() != before {
        return Err(changed.into());
    }
    send_copy().ok_or(tr("선택 내용 복사 실패", "Cannot copy selection."))?;
    sleep(Duration::from_millis(250));
    let after = pb.changeCount();
    let text = clipboard(&pb);
    restore_if_changed(before, after, pb.changeCount(), || {
        pb.clearContents();
        saved.is_empty() || pb.writeObjects(&saved)
    })?;
    text
}

fn restore_if_changed(
    before: isize,
    after: isize,
    current: isize,
    restore: impl FnOnce() -> bool,
) -> Result<(), String> {
    if current != after {
        return Err(tr(
            "클립보드가 변경됐습니다. 다시 시도해 주세요.",
            "Clipboard changed. Try again.",
        )
        .into());
    }
    if before != after && !restore() {
        return Err(tr("클립보드 복원 실패", "Could not restore the clipboard.").into());
    }
    Ok(())
}

#[test]
fn selection_access_and_restore() {
    assert_eq!(
        source(true, || Some("선택".into()), |_| panic!()).unwrap(),
        "선택"
    );
    assert_eq!(
        source(
            false,
            || panic!(),
            |can_copy| {
                assert!(!can_copy);
                Ok("기존".into())
            }
        )
        .unwrap(),
        "기존"
    );
    assert_eq!(
        source(
            true,
            || None,
            |can_copy| {
                assert!(can_copy);
                Ok("복사".into())
            }
        )
        .unwrap(),
        "복사"
    );
    let mut restored = false;
    restore_if_changed(1, 2, 2, || {
        restored = true;
        true
    })
    .unwrap();
    assert!(restored);
    restore_if_changed(1, 1, 1, || panic!()).unwrap();
    assert!(restore_if_changed(1, 2, 3, || panic!()).is_err());
    assert!(restore_if_changed(1, 2, 2, || false).is_err());
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn access_request_names_all_apps_when_supported() {
        let supported = constant(c"kAXTrustedCheckTargetAllApplications").is_some();
        assert!(constant(c"kAXNoSuchConstant").is_none());
        assert_eq!(access_options().count(), if supported { 2 } else { 1 });
    }
}
