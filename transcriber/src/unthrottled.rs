use objc2::rc::Retained;
use objc2::runtime::{NSObjectProtocol, ProtocolObject};
use objc2_foundation::{NSActivityOptions, NSProcessInfo, NSString};

pub struct Unthrottled(Retained<ProtocolObject<dyn NSObjectProtocol>>);

unsafe impl Send for Unthrottled {}

impl Unthrottled {
    pub fn during(activity: &str) -> Self {
        let options = NSActivityOptions::UserInitiatedAllowingIdleSystemSleep | NSActivityOptions::LatencyCritical;
        Self(NSProcessInfo::processInfo().beginActivityWithOptions_reason(options, &NSString::from_str(activity)))
    }
}

impl Drop for Unthrottled {
    fn drop(&mut self) {
        unsafe { NSProcessInfo::processInfo().endActivity(&self.0) }
    }
}
