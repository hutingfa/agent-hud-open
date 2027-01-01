use super::*;
use objc2_app_kit::NSWorkspace;

#[link(name = "ApplicationServices", kind = "framework")]
extern "C" {
    fn AXValueGetValue(value: CFTypeRef, kind: u32, result: *mut std::ffi::c_void) -> bool;
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Pair {
    x: f64,
    y: f64,
}

#[derive(Clone, Copy)]
struct Rect {
    left: f64,
    top: f64,
    right: f64,
    bottom: f64,
}

impl Rect {
    fn of(node: &CFType) -> Option<Self> {
        let position = attribute(node, "AXPosition")?;
        let size = attribute(node, "AXSize")?;
        let mut point = Pair::default();
        let mut extent = Pair::default();
        // AXValueType CGPoint and CGSize respectively.
        let valid = unsafe {
            AXValueGetValue(position.as_CFTypeRef(), 1, (&mut point as *mut Pair).cast())
                && AXValueGetValue(size.as_CFTypeRef(), 2, (&mut extent as *mut Pair).cast())
        };
        (valid && extent.x > 0.0 && extent.y > 0.0).then_some(Self {
            left: point.x,
            top: point.y,
            right: point.x + extent.x,
            bottom: point.y + extent.y,
        })
    }

    fn intersect(self, other: Self) -> Option<Self> {
        let rect = Self {
            left: self.left.max(other.left),
            top: self.top.max(other.top),
            right: self.right.min(other.right),
            bottom: self.bottom.min(other.bottom),
        };
        (rect.left < rect.right && rect.top < rect.bottom).then_some(rect)
    }

    fn shows_start(self, text: Self) -> bool {
        self.intersect(text).is_some_and(|clip| {
            clip.left <= text.left + 2.0 && clip.top <= text.top + 2.0
                && clip.bottom - clip.top >= (text.bottom - text.top).min(14.0)
        })
    }
}

/// Read visible labels from the focused WorkBuddy window only. Labels are
/// matched in memory against pending replies; no transcript is exported.
pub fn workbuddy_visible_labels() -> Result<Vec<String>, String> {
    // macOS can grant access to WorkBuddy alone. A process-wide AX
    // trust check cannot express that grant; the target's first AX
    // attribute read below remains subject to the OS's per-app check.
    let app = NSWorkspace::sharedWorkspace().frontmostApplication().ok_or("no-frontmost-app")?;
    if app.bundleIdentifier().ok_or("no-frontmost-bundle")?.to_string() != "com.tencent.workbuddy.mac" {
        return Err("workbuddy-not-frontmost".into());
    }
    let pid = app.processIdentifier();
    let raw = unsafe { AXUIElementCreateApplication(pid) };
    if raw.is_null() {
        return Err("ax-application-unavailable".into());
    }
    let root = unsafe { CFType::wrap_under_create_rule(raw) };
    unsafe { AXUIElementSetMessagingTimeout(root.as_CFTypeRef(), 0.15) };
    let window = focused_window(&root)?;
    let frame = Rect::of(&window).ok_or("window-frame-unavailable")?;
    let mut stack = vec![(window, frame)];
    let mut labels = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(2);
    while let Some((node, mut clip)) = stack.pop() {
        if Instant::now() >= deadline {
            return Err(format!("ax-timeout-after-{}-visible-labels", labels.len()));
        }
        unsafe { AXUIElementSetMessagingTimeout(node.as_CFTypeRef(), 0.15) };
        let role = text(&node, "AXRole");
        match role.as_deref() {
            Some("AXStaticText") => {
                if Rect::of(&node).is_some_and(|rect| clip.shows_start(rect)) {
                    if let Some(label) = text(&node, "AXValue") {
                        labels.push(label);
                    }
                }
                continue;
            }
            Some("AXButton" | "AXTextArea" | "AXTextField" | "AXToolbar") => continue,
            Some("AXScrollArea") => {
                let Some(visible) = Rect::of(&node).and_then(|frame| clip.intersect(frame)) else {
                    continue;
                };
                clip = visible;
            }
            _ => {}
        }
        let visible = children(&node, "AXChildren");
        stack.extend(visible.into_iter().rev().map(|child| (child, clip)));
    }
    let current = NSWorkspace::sharedWorkspace().frontmostApplication();
    if !current.is_some_and(|app| app.processIdentifier() == pid) {
        return Err("foreground-changed".into());
    }
    Ok(labels)
}

fn focused_window(root: &CFType) -> Result<CFType, String> {
    let mut raw = std::ptr::null();
    let code = unsafe {
        AXUIElementCopyAttributeValue(
            root.as_CFTypeRef(),
            CFString::new("AXFocusedWindow").as_concrete_TypeRef(),
            &mut raw,
        )
    };
    if code == 0 && !raw.is_null() {
        return Ok(unsafe { CFType::wrap_under_create_rule(raw) });
    }
    // Electron can supply its main window while the focused element is
    // changing. The caller still requires WorkBuddy to remain foreground.
    attribute(root, "AXMainWindow").ok_or_else(|| format!("ax-window-error-{code}"))
}
