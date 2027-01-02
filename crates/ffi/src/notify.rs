//! UserNotifications: the delegate that reports which notification was clicked.

use std::sync::OnceLock;

use block2::DynBlock;
use objc2::rc::Retained;
use objc2::runtime::{NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{define_class, msg_send, AllocAnyThread};
use objc2_user_notifications::{UNNotificationResponse, UNUserNotificationCenter, UNUserNotificationCenterDelegate};

type OnClick = Box<dyn Fn(&str) + Send + Sync>;

static ON_CLICK: OnceLock<OnClick> = OnceLock::new();

define_class!(
    // SAFETY: NSObject has no subclassing invariants, and this class does not implement `Drop`.
    #[unsafe(super(NSObject))]
    #[name = "MidtermNotificationDelegate"]
    struct Delegate;

    // SAFETY: satisfied by any NSObject subclass.
    unsafe impl NSObjectProtocol for Delegate {}

    // SAFETY: the method signature matches the protocol.
    unsafe impl UNUserNotificationCenterDelegate for Delegate {
        #[unsafe(method(userNotificationCenter:didReceiveNotificationResponse:withCompletionHandler:))]
        fn did_receive(
            &self,
            _center: &UNUserNotificationCenter,
            response: &UNNotificationResponse,
            handler: &DynBlock<dyn Fn()>,
        ) {
            if let Some(f) = ON_CLICK.get() {
                f(&response.notification().request().identifier().to_string());
            }
            handler.call(());
        }
    }
);

/// When a notification in `center` is clicked, `on_click` receives its identifier. Only the first call takes effect.
pub fn set_delegate(center: &UNUserNotificationCenter, on_click: impl Fn(&str) + Send + Sync + 'static) {
    if ON_CLICK.set(Box::new(on_click)).is_err() {
        return;
    }
    // SAFETY: `init` on an NSObject subclass with no fields to initialize.
    let delegate: Retained<Delegate> = unsafe { msg_send![Delegate::alloc(), init] };
    center.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
    // The center holds the delegate as a weak reference, so leak it for the lifetime of the process.
    std::mem::forget(delegate);
}

#[cfg(test)]
mod tests {
    use objc2::{sel, ClassType};

    #[test]
    fn the_delegate_class_answers_clicks() {
        let cls = super::Delegate::class();
        assert_eq!(cls.name().to_str(), Ok("MidtermNotificationDelegate"));
        let sel = sel!(userNotificationCenter:didReceiveNotificationResponse:withCompletionHandler:);
        assert!(cls.instance_method(sel).is_some());
    }
}
