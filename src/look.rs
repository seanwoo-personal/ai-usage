//! Drawing that reproduces the Swift 1.7.5 look: the two-line menu bar images
//! (StatusImage.swift) and a flipped canvas that draws the popover contents
//! (PopoverView.swift, SystemDetailView.swift) with the same fonts, colours and spacing.
use objc2::{
    class, define_class, msg_send,
    rc::Retained as R,
    runtime::{AnyObject, Bool},
    AllocAnyThread, DefinedClass, MainThreadMarker, MainThreadOnly,
};
use objc2_app_kit::*;
use objc2_foundation::*;
use std::cell::RefCell;

pub const MEDIUM: f64 = 0.23;
pub const SEMIBOLD: f64 = 0.3;
pub const BOLD: f64 = 0.4;

fn ns(s: &str) -> R<NSString> {
    NSString::from_str(s)
}
pub fn font(size: f64, weight: f64) -> R<NSFont> {
    unsafe { msg_send![class!(NSFont), systemFontOfSize: size, weight: weight] }
}
pub fn mono(size: f64, weight: f64) -> R<NSFont> {
    unsafe { msg_send![class!(NSFont), monospacedDigitSystemFontOfSize: size, weight: weight] }
}
/// SwiftUI `.system(size:weight:design: .rounded).monospacedDigit()`.
pub fn rounded(size: f64, weight: f64) -> R<NSFont> {
    let base = mono(size, weight);
    unsafe {
        let d: R<AnyObject> = msg_send![&*base, fontDescriptor];
        let r: Option<R<AnyObject>> =
            msg_send![&*d, fontDescriptorWithDesign: &*ns("NSCTFontUIFontDesignRounded")];
        r.and_then(|r| msg_send![class!(NSFont), fontWithDescriptor: &*r, size: size])
            .unwrap_or(base)
    }
}
pub fn rgb(r: f64, g: f64, b: f64) -> R<NSColor> {
    NSColor::colorWithSRGBRed_green_blue_alpha(r, g, b, 1.)
}
/// A colour and an opacity applied when drawn. Resolving `colorWithAlphaComponent` early would
/// freeze a semantic colour in the appearance current at that moment, not the view's.
#[derive(Clone)]
pub struct Paint(pub R<NSColor>, pub f64);
impl From<R<NSColor>> for Paint {
    fn from(c: R<NSColor>) -> Self {
        Paint(c, 1.)
    }
}
impl Paint {
    /// SwiftUI `.opacity(a)`: multiplies the colour's own alpha.
    pub fn alpha(&self, a: f64) -> Paint {
        Paint(self.0.clone(), self.1 * a)
    }
    /// The colour for the current drawing appearance.
    pub fn get(&self) -> R<NSColor> {
        if self.1 < 1. {
            self.0.colorWithAlphaComponent(self.0.alphaComponent() * self.1)
        } else {
            self.0.clone()
        }
    }
}
/// SwiftUI `Color.primary.opacity(a)`.
pub fn primary(a: f64) -> Paint {
    Paint(NSColor::textColor(), a)
}
pub fn secondary() -> Paint {
    NSColor::secondaryLabelColor().into()
}
pub fn tertiary() -> Paint {
    NSColor::tertiaryLabelColor().into()
}

fn attrs(f: &NSFont, c: &NSColor) -> R<AnyObject> {
    attrs_lines(f, c, 0.)
}
/// SwiftUI sets small (caption, 10 pt) Korean text on 13-point lines; AppKit's natural line is 12.
fn min_line(f: &NSFont) -> f64 {
    if f.pointSize() < 11. {
        13.
    } else {
        0.
    }
}
fn attrs_lines(f: &NSFont, c: &NSColor, line: f64) -> R<AnyObject> {
    unsafe {
        let d: R<AnyObject> = msg_send![class!(NSMutableDictionary), new];
        let _: () = msg_send![&*d, setObject: f, forKey: &*ns("NSFont")];
        let _: () = msg_send![&*d, setObject: c, forKey: &*ns("NSColor")];
        // SwiftUI wraps Korean at word boundaries (NSLineBreakStrategyStandard).
        let p: R<AnyObject> = msg_send![class!(NSMutableParagraphStyle), new];
        let _: () = msg_send![&*p, setLineBreakStrategy: 0xFFFFusize];
        if line > 0. {
            let _: () = msg_send![&*p, setMinimumLineHeight: line];
        }
        let _: () = msg_send![&*d, setObject: &*p, forKey: &*ns("NSParagraphStyle")];
        d
    }
}
/// Single-line size of `s`.
pub fn measure(s: &str, f: &NSFont) -> NSSize {
    unsafe { msg_send![&*ns(s), sizeWithAttributes: &*attrs(f, &NSColor::labelColor())] }
}
const WRAP: usize = 1 | 2; // UsesLineFragmentOrigin | UsesFontLeading
/// Height of `s` wrapped to `w` points.
pub fn wrapped(s: &str, f: &NSFont, w: f64) -> f64 {
    let r: NSRect = unsafe {
        msg_send![&*ns(s), boundingRectWithSize: NSSize::new(w, 1e5), options: WRAP,
                  attributes: &*attrs_lines(f, &NSColor::labelColor(), min_line(f)), context: std::ptr::null::<AnyObject>()]
    };
    r.size.height.ceil()
}

/// One SF Symbol at a point size, or None on systems without it.
pub fn symbol(name: &str, size: f64, weight: f64) -> Option<R<NSImage>> {
    unsafe {
        let img: Option<R<NSImage>> = msg_send![class!(NSImage), imageWithSystemSymbolName: &*ns(name),
                                                 accessibilityDescription: std::ptr::null::<NSString>()];
        let cfg: R<AnyObject> = msg_send![class!(NSImageSymbolConfiguration),
                                          configurationWithPointSize: size, weight: weight];
        img.and_then(|i| msg_send![&*i, imageWithSymbolConfiguration: &*cfg])
    }
}
/// `img` drawn in `color` (alpha kept), resolved when drawn so semantic colours follow the appearance.
pub fn tinted(img: &R<NSImage>, color: &Paint, size: NSSize) -> R<NSImage> {
    let (img, color) = (img.clone(), color.clone());
    let block = block2::RcBlock::new(move |r: NSRect| -> Bool {
        img.drawInRect(r);
        color.get().set();
        NSRectFillUsingOperation(r, NSCompositingOperation::SourceAtop);
        Bool::YES
    });
    NSImage::imageWithSize_flipped_drawingHandler(size, false, &block)
}

/// Brand marks (Simple Icons, CC0), the same SVG as Logos.swift. None where SVG can't be read.
pub fn logo(provider: usize) -> Option<R<NSImage>> {
    thread_local! {static CACHE: RefCell<[Option<Option<R<NSImage>>>; 2]> = const {RefCell::new([None, None])};}
    CACHE.with(|c| {
        c.borrow_mut()[provider]
            .get_or_insert_with(|| {
                let svg = [include_str!("look/claude.svg"), include_str!("look/codex.svg")][provider];
                let data = NSData::with_bytes(svg.as_bytes());
                NSImage::initWithData(NSImage::alloc(), &data).filter(|i| i.isValid())
            })
            .clone()
    })
}

/// Orange for Claude, green for Codex. Dark bars use lighter shades.
pub fn provider_color(provider: usize, dark: bool) -> R<NSColor> {
    match (provider, dark) {
        (0, true) => rgb(0.91, 0.51, 0.29),
        (0, false) => rgb(0.72, 0.30, 0.13),
        (_, true) => rgb(0.32, 0.76, 0.50),
        (_, false) => rgb(0.12, 0.43, 0.25),
    }
}
/// Menu bar value colour for "warning" / "critical"; light bars get darker shades.
pub fn alert_color(level: &str, dark: bool) -> Option<R<NSColor>> {
    match (level, dark) {
        ("warning", true) => Some(rgb(1., 0.84, 0.04)),
        ("warning", false) => Some(rgb(0.85, 0.5, 0.)),
        ("critical", true) => Some(rgb(1., 0.32, 0.3)),
        ("critical", false) => Some(rgb(0.85, 0.1, 0.1)),
        _ => None,
    }
}

/// One provider in the menu bar: logo, small top line, larger bottom line.
#[derive(PartialEq, Clone, Debug)]
pub struct Block {
    pub provider: usize,
    pub top: String,
    pub bottom: String,
    pub equal: bool,
}

fn image(w: f64, h: f64, draw: impl Fn() + 'static) -> R<NSImage> {
    let block = block2::RcBlock::new(move |_: NSRect| -> Bool {
        draw();
        Bool::YES
    });
    NSImage::imageWithSize_flipped_drawingHandler(NSSize::new(w.ceil(), h), false, &block)
}
fn draw_at(s: &str, a: &AnyObject, x: f64, y: f64) {
    unsafe { msg_send![&*ns(s), drawAtPoint: NSPoint::new(x, y), withAttributes: a] }
}
fn size_with(s: &str, a: &AnyObject) -> NSSize {
    unsafe { msg_send![&*ns(s), sizeWithAttributes: a] }
}

/// StatusImage.render: the Claude / Codex item.
pub fn status_image(blocks: &[Block], dark: bool) -> R<NSImage> {
    let h = 22.;
    let ink = if dark { NSColor::whiteColor() } else { NSColor::blackColor() };
    if blocks.is_empty() {
        if let Some(img) = symbol("gauge.with.dots.needle.33percent", 13., 0.) {
            let size = img.size();
            return tinted(&img, &ink.into(), size);
        }
    }
    let top_a = attrs(&mono(9., SEMIBOLD), &ink);
    let bottom_a = attrs(&mono(11., SEMIBOLD), &ink);
    let equal_a = attrs(&mono(9.5, SEMIBOLD), &ink);
    let (logo_size, logo_gap, block_gap, pad) = (15., 4., 10., 1.);
    struct Laid {
        logo: Option<R<NSImage>>,
        fallback: Option<(String, R<AnyObject>)>,
        top: String,
        bottom: String,
        a: R<AnyObject>,
        b: R<AnyObject>,
        logo_w: f64,
        text_w: f64,
    }
    let laid: Vec<Laid> = blocks
        .iter()
        .map(|blk| {
            let color = provider_color(blk.provider, dark);
            let logo = logo(blk.provider).map(|l| tinted(&l, &color.clone().into(), NSSize::new(logo_size, logo_size)));
            let fallback = logo.is_none().then(|| {
                (["CL", "CO"][blk.provider.min(1)].to_string(), attrs(&font(7., BOLD), &color))
            });
            let (a, b) = if blk.equal {
                (equal_a.clone(), equal_a.clone())
            } else {
                (top_a.clone(), bottom_a.clone())
            };
            let logo_w = if logo.is_some() {
                logo_size
            } else {
                fallback.as_ref().map_or(0., |(s, a)| size_with(s, a).width.ceil())
            };
            let text_w = size_with(&blk.top, &a).width.max(size_with(&blk.bottom, &b).width).ceil();
            Laid { logo, fallback, top: blk.top.clone(), bottom: blk.bottom.clone(), a, b, logo_w, text_w }
        })
        .collect();
    let width = pad * 2.
        + laid.iter().map(|l| l.logo_w + logo_gap + l.text_w).sum::<f64>()
        + (laid.len().max(1) - 1) as f64 * block_gap;
    image(width, h, move || {
        let mut x = pad;
        for l in &laid {
            if let Some(logo) = &l.logo {
                logo.drawInRect(NSRect::new(
                    NSPoint::new(x, (h - logo_size) / 2.),
                    NSSize::new(logo_size, logo_size),
                ));
            } else if let Some((s, a)) = &l.fallback {
                draw_at(s, a, x, (h - size_with(s, a).height) / 2.);
            }
            x += l.logo_w + logo_gap;
            if !l.top.is_empty() {
                draw_at(&l.top, &l.a, x, 11.);
                let bh = size_with(&l.bottom, &l.b).height;
                draw_at(&l.bottom, &l.b, x, if bh < 13. { 0.5 } else { -0.5 });
            } else {
                draw_at(&l.bottom, &l.b, x, (h - size_with(&l.bottom, &l.b).height) / 2.);
            }
            x += l.text_w + block_gap;
        }
    })
}

/// SystemStatusImage.render for one metric: small label on top, value below.
/// `net` = (upload, download) text draws the network item instead.
pub fn system_image(label: &str, value: &str, net: Option<(String, String)>, alert: Option<R<NSColor>>, dark: bool) -> R<NSImage> {
    let ink = if dark { NSColor::whiteColor() } else { NSColor::blackColor() };
    let label_a = attrs(&font(8.5, SEMIBOLD), &ink.colorWithAlphaComponent(0.85));
    let value_font = mono(11., SEMIBOLD);
    let net_font = mono(9., SEMIBOLD);
    let color = alert.unwrap_or(ink.clone());
    let (top, bottom, ta, ba, width, is_net) = match net {
        Some((up, down)) => {
            let a = attrs(&net_font, &color);
            let w = size_with("↓ 999 KB/s", &attrs(&net_font, &ink)).width.ceil();
            (format!("↑ {up}"), format!("↓ {down}"), a.clone(), a, w, true)
        }
        None => {
            let percent = size_with("100%", &attrs(&value_font, &ink)).width.ceil();
            let w = percent.max(size_with(label, &label_a).width.ceil());
            (label.to_string(), value.to_string(), label_a, attrs(&value_font, &color), w, false)
        }
    };
    image(width + 2., 22., move || {
        draw_at(&top, &ta, 1., if is_net { 10.5 } else { 11. });
        draw_at(&bottom, &ba, 1., if is_net { 0. } else { -0.5 });
    })
}

/// Joins the parts into the one menu bar image; also returns each part's tag, x and width.
pub fn strip(images: Vec<(isize, R<NSImage>)>) -> (R<NSImage>, Vec<(isize, f64, f64)>) {
    let (gap, h) = (12., 22.);
    let mut x = 0.;
    let mut parts = vec![];
    for (tag, img) in &images {
        let w = img.size().width;
        parts.push((*tag, x, w));
        x += w + gap;
    }
    let at = parts.clone();
    let joined = image((x - gap).max(1.), h, move || {
        for ((_, img), (_, x, w)) in images.iter().zip(&at) {
            let ih = img.size().height;
            img.drawInRect(NSRect::new(NSPoint::new(*x, (h - ih) / 2.), NSSize::new(*w, ih)));
        }
    });
    (joined, parts)
}

/// Whether the menu bar behind `view` is dark.
pub fn is_dark(view: &NSView) -> bool {
    let names = unsafe { NSArray::from_slice(&[NSAppearanceNameDarkAqua, NSAppearanceNameAqua]) };
    view.effectiveAppearance()
        .bestMatchFromAppearancesWithNames(&names)
        .is_some_and(|n| &*n == unsafe { NSAppearanceNameDarkAqua })
}

// ---------------------------------------------------------------- canvas

/// One drawing step of a popover page, in flipped (top-left) coordinates.
pub enum Cmd {
    Text { x: f64, y: f64, w: f64, s: String, font: R<NSFont>, color: Paint, wrap: bool },
    Fill { r: NSRect, radius: f64, color: Paint },
    Stroke { r: NSRect, radius: f64, color: Paint, width: f64 },
    Oval { r: NSRect, color: Paint, ring: Option<Paint> },
    Line { pts: Vec<NSPoint>, color: Paint, width: f64, fill_to: Option<f64> },
    Image { r: NSRect, img: R<NSImage> },
    Clip { r: NSRect, radius: f64 },
    /// Left-to-right gradient in a rounded rectangle.
    Gradient { r: NSRect, radius: f64, from: R<NSColor>, to: R<NSColor> },
    Unclip,
}
impl Cmd {
    /// A copy of a text command (the only kind the vibrant layer draws).
    fn copy(&self) -> Cmd {
        match self {
            Cmd::Text { x, y, w, s, font, color, wrap } => {
                Cmd::Text { x: *x, y: *y, w: *w, s: s.clone(), font: font.clone(), color: color.clone(), wrap: *wrap }
            }
            _ => Cmd::Unclip,
        }
    }
}
fn rounded_path(r: NSRect, radius: f64) -> R<AnyObject> {
    unsafe { msg_send![class!(NSBezierPath), bezierPathWithRoundedRect: r, xRadius: radius, yRadius: radius] }
}
impl Cmd {
    fn draw(&self) {
        unsafe {
            match self {
                Cmd::Text { x, y, w, s, font, color, wrap } => {
                    let a = attrs_lines(font, &color.get(), if *wrap { min_line(font) } else { 0. });
                    if *wrap {
                        let r = NSRect::new(NSPoint::new(*x, *y), NSSize::new(*w, 1e5));
                        let _: () = msg_send![&*ns(s), drawWithRect: r, options: WRAP, attributes: &*a,
                                              context: std::ptr::null::<AnyObject>()];
                    } else {
                        draw_at(s, &a, *x, *y)
                    }
                }
                Cmd::Fill { r, radius, color } => {
                    color.get().setFill();
                    let _: () = msg_send![&*rounded_path(*r, *radius), fill];
                }
                Cmd::Stroke { r, radius, color, width } => {
                    color.get().setStroke();
                    let inset = NSRect::new(
                        NSPoint::new(r.origin.x + width / 2., r.origin.y + width / 2.),
                        NSSize::new(r.size.width - width, r.size.height - width),
                    );
                    let p = rounded_path(inset, *radius);
                    let _: () = msg_send![&*p, setLineWidth: *width];
                    let _: () = msg_send![&*p, stroke];
                }
                Cmd::Oval { r, color, ring } => {
                    let p: R<AnyObject> = msg_send![class!(NSBezierPath), bezierPathWithOvalInRect: *r];
                    color.get().setFill();
                    let _: () = msg_send![&*p, fill];
                    if let Some(ring) = ring {
                        ring.get().setStroke();
                        let _: () = msg_send![&*p, stroke];
                    }
                }
                Cmd::Line { pts, color, width, fill_to } => {
                    let Some(first) = pts.first() else { return };
                    let p: R<AnyObject> = msg_send![class!(NSBezierPath), new];
                    if let Some(base) = fill_to {
                        let _: () = msg_send![&*p, moveToPoint: NSPoint::new(first.x, *base)];
                        for q in pts {
                            let _: () = msg_send![&*p, lineToPoint: *q];
                        }
                        let _: () = msg_send![&*p, lineToPoint: NSPoint::new(pts[pts.len() - 1].x, *base)];
                        let _: () = msg_send![&*p, closePath];
                        color.get().setFill();
                        let _: () = msg_send![&*p, fill];
                        return;
                    }
                    let _: () = msg_send![&*p, moveToPoint: *first];
                    for q in &pts[1..] {
                        let _: () = msg_send![&*p, lineToPoint: *q];
                    }
                    let _: () = msg_send![&*p, setLineWidth: *width];
                    let _: () = msg_send![&*p, setLineJoinStyle: 1usize];
                    color.get().setStroke();
                    let _: () = msg_send![&*p, stroke];
                }
                Cmd::Image { r, img } => {
                    let _: () = msg_send![&**img, drawInRect: *r, fromRect: NSRect::ZERO, operation: 2usize,
                                          fraction: 1.0f64, respectFlipped: true,
                                          hints: std::ptr::null::<AnyObject>()];
                }
                Cmd::Gradient { r, radius, from, to } => {
                    let g: objc2::rc::Allocated<AnyObject> = msg_send![class!(NSGradient), alloc];
                    let g: Option<R<AnyObject>> = msg_send![g, initWithStartingColor: &**from, endingColor: &**to];
                    if let Some(g) = g {
                        let _: () = msg_send![&*g, drawInBezierPath: &*rounded_path(*r, *radius), angle: 0.0f64];
                    }
                }
                Cmd::Clip { r, radius } => {
                    let _: () = msg_send![class!(NSGraphicsContext), saveGraphicsState];
                    let _: () = msg_send![&*rounded_path(*r, *radius), addClip];
                }
                Cmd::Unclip => {
                    let _: () = msg_send![class!(NSGraphicsContext), restoreGraphicsState];
                }
            }
        }
    }
}

/// Opaque CGContextRef, typed so the Objective-C return encoding matches `^{CGContext=}`.
#[repr(C)]
struct CGContext {
    _private: [u8; 0],
}
unsafe impl objc2::encode::RefEncode for CGContext {
    const ENCODING_REF: objc2::encode::Encoding =
        objc2::encode::Encoding::Pointer(&objc2::encode::Encoding::Struct("CGContext", &[]));
}
#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    fn CGContextSetAllowsFontSmoothing(c: *mut CGContext, allow: bool);
    fn CGContextSetShouldSmoothFonts(c: *mut CGContext, smooth: bool);
}
/// SwiftUI text is drawn with font smoothing; AppKit string drawing in a view is not by default.
fn smooth_fonts() {
    unsafe {
        let g: Option<R<AnyObject>> = msg_send![class!(NSGraphicsContext), currentContext];
        if let Some(g) = g {
            let c: *mut CGContext = msg_send![&*g, CGContext];
            if !c.is_null() {
                CGContextSetAllowsFontSmoothing(c, true);
                CGContextSetShouldSmoothFonts(c, true);
            }
        }
    }
}

/// Secondary and tertiary text: SwiftUI draws these hierarchical styles vibrant inside a popover.
fn is_vibrant(c: &Cmd) -> bool {
    match c {
        Cmd::Text { color, .. } => {
            color.1 >= 1.
                && (color.0.isEqual(Some(&NSColor::secondaryLabelColor())) || color.0.isEqual(Some(&NSColor::tertiaryLabelColor())))
        }
        _ => false,
    }
}
fn draw_all<'a>(cmds: impl Iterator<Item = &'a Cmd>) {
    // A drawing fault must not take the app down; the panic hook logs it.
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        smooth_fonts();
        for c in cmds {
            c.draw()
        }
    }));
}

thread_local! {static FLAT: std::cell::Cell<bool> = const {std::cell::Cell::new(false)};}
/// Off-screen captures: AppKit skips vibrant subviews when drawing into a bitmap, so the canvas
/// draws its secondary text itself while this is on.
pub fn set_flat(on: bool) {
    FLAT.set(on)
}

pub struct CanvasState {
    cmds: RefCell<Vec<Cmd>>,
    layer: RefCell<Option<R<VibrantLayer>>>,
}
define_class!(
    #[unsafe(super(NSView, NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = RefCell<Vec<Cmd>>]
    /// Transparent layer over a canvas that draws its secondary text with vibrancy. Never takes clicks.
    pub struct VibrantLayer;
    impl VibrantLayer {
        #[unsafe(method(isFlipped))]
        fn flipped(&self) -> bool {
            true
        }
        #[unsafe(method(allowsVibrancy))]
        fn vibrant(&self) -> bool {
            true
        }
        #[unsafe(method(hitTest:))]
        fn hit(&self, _p: NSPoint) -> *mut NSView {
            std::ptr::null_mut()
        }
        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty: NSRect) {
            if let (false, Ok(cmds)) = (FLAT.get(), self.ivars().try_borrow()) {
                draw_all(cmds.iter())
            }
        }
    }
);
define_class!(
    #[unsafe(super(NSView, NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = CanvasState]
    /// A flipped view that draws a list of `Cmd`s. Controls are ordinary subviews on top.
    pub struct Canvas;
    impl Canvas {
        #[unsafe(method(isFlipped))]
        fn flipped(&self) -> bool {
            true
        }
        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty: NSRect) {
            if let Ok(cmds) = self.ivars().cmds.try_borrow() {
                let flat = FLAT.get();
                draw_all(cmds.iter().filter(|c| flat || !is_vibrant(c)))
            }
        }
    }
);
impl Canvas {
    pub fn new(mtm: MainThreadMarker, frame: NSRect) -> R<Self> {
        let this = Self::alloc(mtm).set_ivars(CanvasState { cmds: RefCell::new(vec![]), layer: RefCell::new(None) });
        let this: R<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };
        let layer = VibrantLayer::alloc(mtm).set_ivars(RefCell::new(vec![]));
        let layer: R<VibrantLayer> = unsafe { msg_send![super(layer), initWithFrame: this.bounds()] };
        layer.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewHeightSizable);
        this.addSubview(&layer);
        *this.ivars().layer.borrow_mut() = Some(layer);
        this
    }
    /// Whether `v` is this canvas's own vibrant layer (kept when controls are swapped).
    pub fn is_layer(&self, v: &NSView) -> bool {
        self.ivars().layer.borrow().as_ref().is_some_and(|l| std::ptr::eq(&***l as *const NSView, v as *const NSView))
    }
    pub fn set(&self, cmds: Vec<Cmd>) {
        if let Some(layer) = self.ivars().layer.borrow().as_ref() {
            // Same text, same positions: the layer copies the vibrant commands only.
            let vibrant = cmds.iter().filter(|c| is_vibrant(c)).map(Cmd::copy).collect();
            *layer.ivars().borrow_mut() = vibrant;
            layer.setNeedsDisplay(true);
        }
        *self.ivars().cmds.borrow_mut() = cmds;
        self.setNeedsDisplay(true);
    }
/// Every string drawn on the canvas, for tests.
    pub fn text(&self) -> String {
        self.ivars()
            .cmds
            .borrow()
            .iter()
            .filter_map(|c| match c {
                Cmd::Text { s, .. } => Some(s.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n")
    }
}
