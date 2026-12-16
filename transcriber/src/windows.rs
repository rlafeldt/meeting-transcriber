use std::ffi::c_void;
use std::fmt::Write;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use core_foundation::array::CFArray;
use core_foundation::base::{CFType, CFTypeRef, TCFType};
use core_foundation::boolean::CFBoolean;
use core_foundation::dictionary::{CFDictionary, CFDictionaryRef};
use core_foundation::string::{CFString, CFStringRef};
use objc2_app_kit::NSRunningApplication;
use objc2_foundation::NSString;

const MOST_ELEMENTS: usize = 2000;
const LONGEST_READ: Duration = Duration::from_secs(2);
const ANSWER_WITHIN_S: f32 = 1.0;
const LONGEST_TEXT_SHOWN: usize = 90;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Element {
    pub role: String,
    pub title: String,
    pub value: String,
    pub description: String,
    pub identifier: String,
    pub children: Vec<Element>,
}

impl Element {
    pub fn all(&self) -> Vec<&Element> {
        let mut found = vec![self];
        for child in &self.children {
            found.extend(child.all());
        }
        found
    }

    pub fn outline(&self) -> String {
        let mut text = String::new();
        self.outline_at(0, &mut text);
        text
    }

    fn outline_at(&self, depth: usize, text: &mut String) {
        let labels = [("t", &self.title), ("v", &self.value), ("d", &self.description), ("id", &self.identifier)];
        let shown: Vec<String> = labels
            .into_iter()
            .filter(|(_, label)| !label.is_empty())
            .map(|(key, label)| format!("{key}={}", label.chars().take(LONGEST_TEXT_SHOWN).collect::<String>().replace('\n', "⏎")))
            .collect();
        let _ = writeln!(text, "{}{}  {}", " ".repeat(depth), self.role, shown.join(" | "));
        for child in &self.children {
            child.outline_at(depth + 1, text);
        }
    }
}

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXUIElementCreateApplication(pid: i32) -> CFTypeRef;
    fn AXUIElementCreateSystemWide() -> CFTypeRef;
    fn AXUIElementCopyAttributeValue(element: CFTypeRef, attribute: CFStringRef, value: *mut CFTypeRef) -> i32;
    fn AXUIElementSetMessagingTimeout(element: CFTypeRef, seconds: f32) -> i32;
    fn AXIsProcessTrustedWithOptions(options: CFDictionaryRef) -> u8;
    static kAXTrustedCheckOptionPrompt: CFStringRef;
}

static ASKED_TO_READ_WINDOWS: AtomicBool = AtomicBool::new(false);

pub fn may_read(ask_once: bool) -> bool {
    let ask = ask_once && !ASKED_TO_READ_WINDOWS.swap(true, Ordering::Relaxed);
    let prompt = unsafe { CFString::wrap_under_get_rule(kAXTrustedCheckOptionPrompt) };
    let options = CFDictionary::from_CFType_pairs(&[(prompt, CFBoolean::from(ask))]);
    unsafe { AXIsProcessTrustedWithOptions(options.as_concrete_TypeRef()) != 0 }
}

#[derive(Debug, Default)]
pub struct Windows {
    pub windows: Vec<Element>,
    pub cut_short: bool,
}

pub fn of_app(bundle_id: &str, depth_inside: impl Fn(&Element) -> usize) -> Windows {
    let running = running(bundle_id);
    if running.is_empty() || !may_read(true) {
        return Windows::default();
    }
    let every_app = unsafe { CFType::wrap_under_create_rule(AXUIElementCreateSystemWide()) };
    unsafe { AXUIElementSetMessagingTimeout(every_app.as_CFTypeRef(), ANSWER_WITHIN_S) };
    let mut reader = Reader { read: 0, until: Instant::now() + LONGEST_READ };
    let mut windows = Vec::new();
    for pid in running {
        let app = unsafe { CFType::wrap_under_create_rule(AXUIElementCreateApplication(pid)) };
        for window in reader.listed(&app, "AXWindows") {
            let mut element = reader.labels(&window);
            let depth = depth_inside(&element);
            element.children = reader.children(&window, depth);
            windows.push(element);
        }
    }
    Windows { windows, cut_short: reader.read >= MOST_ELEMENTS || Instant::now() >= reader.until }
}

fn running(bundle_id: &str) -> Vec<i32> {
    objc2::rc::autoreleasepool(|_| {
        let apps = NSRunningApplication::runningApplicationsWithBundleIdentifier(&NSString::from_str(bundle_id));
        apps.iter().map(|app| app.processIdentifier()).collect()
    })
}

struct Reader {
    read: usize,
    until: Instant,
}

impl Reader {
    fn labels(&mut self, element: &CFType) -> Element {
        self.read += 1;
        Element {
            role: self.text(element, "AXRole"),
            title: self.text(element, "AXTitle"),
            value: self.text(element, "AXValue"),
            description: self.text(element, "AXDescription"),
            identifier: self.text(element, "AXIdentifier"),
            children: Vec::new(),
        }
    }

    fn children(&mut self, element: &CFType, depth: usize) -> Vec<Element> {
        let mut children = Vec::new();
        if depth == 0 {
            return children;
        }
        for child in self.listed(element, "AXChildren") {
            if self.read >= MOST_ELEMENTS {
                break;
            }
            let mut found = self.labels(&child);
            if found.role != "AXApplication" {
                found.children = self.children(&child, depth - 1);
            }
            children.push(found);
        }
        children
    }

    fn attribute(&self, element: &CFType, name: &str) -> Option<CFType> {
        if Instant::now() >= self.until {
            return None;
        }
        let mut value: CFTypeRef = std::ptr::null();
        let name = CFString::new(name);
        let failed = unsafe { AXUIElementCopyAttributeValue(element.as_CFTypeRef(), name.as_concrete_TypeRef(), &mut value) };
        (failed == 0 && !value.is_null()).then(|| unsafe { CFType::wrap_under_create_rule(value) })
    }

    fn text(&self, element: &CFType, name: &str) -> String {
        self.attribute(element, name).and_then(|value| value.downcast::<CFString>()).map(|text| text.to_string()).unwrap_or_default()
    }

    fn listed(&self, element: &CFType, name: &str) -> Vec<CFType> {
        let Some(list) = self.attribute(element, name).and_then(|value| value.downcast::<CFArray<*const c_void>>()) else { return Vec::new() };
        list.iter().map(|item| unsafe { CFType::wrap_under_get_rule(*item) }).collect()
    }
}

#[cfg(test)]
pub(crate) fn from_outline(outline: &str) -> Vec<Element> {
    fn take(lines: &mut std::iter::Peekable<std::str::Lines>, depth: usize) -> Vec<Element> {
        let mut found = Vec::new();
        while let Some(line) = lines.peek().copied() {
            let indent = line.len() - line.trim_start_matches(' ').len();
            if indent < depth {
                break;
            }
            lines.next();
            let (role, labels) = line.trim_start_matches(' ').split_once("  ").unwrap_or((line.trim(), ""));
            let mut element = Element { role: role.into(), ..Element::default() };
            for (key, label) in labels.split(" | ").filter_map(|label| label.split_once('=')) {
                let field = match key {
                    "t" => &mut element.title,
                    "v" => &mut element.value,
                    "d" => &mut element.description,
                    "id" => &mut element.identifier,
                    other => panic!("unknown label {other} in {line}"),
                };
                *field = label.into();
            }
            element.children = take(lines, indent + 1);
            found.push(element);
        }
        found
    }
    take(&mut outline.lines().peekable(), 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_outline_reads_back_as_the_same_windows() {
        let button = Element { role: "AXButton".into(), description: "Ana Lima".into(), ..Element::default() };
        let tile = Element { role: "AXTabGroup".into(), description: "Ana Lima, Computer audio muted".into(), children: vec![button], ..Element::default() };
        let plain = Element { role: "AXGroup".into(), ..Element::default() };
        let window = Element {
            role: "AXWindow".into(),
            title: "Meeting".into(),
            identifier: "main".into(),
            children: vec![tile, plain],
            ..Element::default()
        };
        assert_eq!(from_outline(&window.outline()), std::slice::from_ref(&window));
        assert_eq!(window.all().len(), 4);
    }
}
