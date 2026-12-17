use std::ffi::c_void;
use std::fmt::Write;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use core_foundation::array::CFArray;
use core_foundation::base::{CFType, CFTypeRef, TCFType};
use core_foundation::boolean::CFBoolean;
use core_foundation::dictionary::{CFDictionary, CFDictionaryRef};
use core_foundation::string::{CFString, CFStringRef};
use core_foundation::url::CFURL;
use objc2_app_kit::NSRunningApplication;
use objc2_foundation::NSString;

const MOST_ELEMENTS: usize = 2000;
const LONGEST_READ: Duration = Duration::from_secs(2);
const ANSWER_WITHIN_S: f32 = 1.0;
const LONGEST_TEXT_SHOWN: usize = 90;
pub const WEB_PAGE: &str = "AXWebArea";
const WEB_CONTENT_SHOWN: &str = "AXEnhancedUserInterface";
const IDENTIFIER_IN_A_PAGE: &str = "AXDOMIdentifier";

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Element {
    pub role: String,
    pub title: String,
    pub value: String,
    pub description: String,
    pub identifier: String,
    pub url: String,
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
        let labels = [("t", &self.title), ("v", &self.value), ("d", &self.description), ("id", &self.identifier), ("u", &self.url)];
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
    fn AXUIElementSetAttributeValue(element: CFTypeRef, attribute: CFStringRef, value: CFTypeRef) -> i32;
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

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Identifiers {
    OfTheApp,
    AlsoOfItsPages,
}

pub fn deadline() -> Instant {
    Instant::now() + LONGEST_READ
}

pub fn of_app(bundle_id: &str, identifiers: Identifiers, until: Instant, depth_inside: impl Fn(&Element) -> usize) -> Windows {
    let running = running(bundle_id);
    if running.is_empty() || !may_read(true) {
        return Windows::default();
    }
    expect_answers_soon();
    let mut reader = Reader { read: 0, until, identifiers };
    let mut windows = Vec::new();
    let mut a_window_was_too_large = false;
    for pid in running {
        for window in reader.listed(&app(pid), "AXWindows") {
            reader.read = 0;
            let mut element = reader.labels(&window, false);
            let depth = depth_inside(&element);
            element.children = reader.children(&window, depth, false);
            a_window_was_too_large |= reader.read >= MOST_ELEMENTS;
            windows.push(element);
        }
    }
    Windows { windows, cut_short: a_window_was_too_large || Instant::now() >= reader.until }
}

#[derive(Debug, Default)]
pub struct WebContent {
    asked: Vec<(i32, String)>,
}

impl WebContent {
    pub fn show(&mut self, bundle_id: &str) -> bool {
        expect_answers_soon();
        let mut switched = false;
        for pid in running(bundle_id) {
            let app = app(pid);
            if !self.asked.iter().any(|(asked, _)| *asked == pid) && !shows_web_content(&app) {
                set_web_content_shown(&app, true);
                self.asked.push((pid, bundle_id.to_string()));
                switched |= shows_web_content(&app);
            }
        }
        switched
    }

    pub fn hide(&mut self, bundle_id: &str) {
        if !self.asked.iter().any(|(_, asked)| asked == bundle_id) {
            return;
        }
        let still_running = running(bundle_id);
        for (pid, _) in self.asked.iter().filter(|(pid, asked)| asked == bundle_id && still_running.contains(pid)) {
            set_web_content_shown(&app(*pid), false);
        }
        self.asked.retain(|(_, asked)| asked != bundle_id);
    }
}

impl Drop for WebContent {
    fn drop(&mut self) {
        let mut apps: Vec<String> = self.asked.iter().map(|(_, bundle_id)| bundle_id.clone()).collect();
        apps.dedup();
        for bundle_id in apps {
            self.hide(&bundle_id);
        }
    }
}

fn shows_web_content(app: &CFType) -> bool {
    let mut value: CFTypeRef = std::ptr::null();
    let name = CFString::new(WEB_CONTENT_SHOWN);
    let failed = unsafe { AXUIElementCopyAttributeValue(app.as_CFTypeRef(), name.as_concrete_TypeRef(), &mut value) };
    failed == 0 && !value.is_null() && unsafe { CFType::wrap_under_create_rule(value) }.downcast::<CFBoolean>().is_some_and(bool::from)
}

fn set_web_content_shown(app: &CFType, shown: bool) {
    let name = CFString::new(WEB_CONTENT_SHOWN);
    unsafe { AXUIElementSetAttributeValue(app.as_CFTypeRef(), name.as_concrete_TypeRef(), CFBoolean::from(shown).as_CFTypeRef()) };
}

fn app(pid: i32) -> CFType {
    unsafe { CFType::wrap_under_create_rule(AXUIElementCreateApplication(pid)) }
}

fn expect_answers_soon() {
    let every_app = unsafe { CFType::wrap_under_create_rule(AXUIElementCreateSystemWide()) };
    unsafe { AXUIElementSetMessagingTimeout(every_app.as_CFTypeRef(), ANSWER_WITHIN_S) };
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
    identifiers: Identifiers,
}

impl Reader {
    fn labels(&mut self, element: &CFType, in_a_page: bool) -> Element {
        self.read += 1;
        let role = self.text(element, "AXRole");
        let mut identifier = self.text(element, "AXIdentifier");
        if identifier.is_empty() && in_a_page && self.identifiers == Identifiers::AlsoOfItsPages {
            identifier = self.text(element, IDENTIFIER_IN_A_PAGE);
        }
        Element {
            url: if role == WEB_PAGE { self.url(element) } else { String::new() },
            role,
            title: self.text(element, "AXTitle"),
            value: self.text(element, "AXValue"),
            description: self.text(element, "AXDescription"),
            identifier,
            children: Vec::new(),
        }
    }

    fn children(&mut self, element: &CFType, depth: usize, in_a_page: bool) -> Vec<Element> {
        let mut children = Vec::new();
        if depth == 0 {
            return children;
        }
        for child in self.listed(element, "AXChildren") {
            if self.read >= MOST_ELEMENTS {
                break;
            }
            let mut found = self.labels(&child, in_a_page);
            if found.role != "AXApplication" {
                found.children = self.children(&child, depth - 1, in_a_page || found.role == WEB_PAGE);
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

    fn url(&self, element: &CFType) -> String {
        self.attribute(element, "AXURL").and_then(|value| value.downcast::<CFURL>()).map(|url| url.get_string().to_string()).unwrap_or_default()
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
                    "u" => &mut element.url,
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
