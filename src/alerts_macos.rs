use block2::{Block, RcBlock};
use objc2::mutability::InteriorMutable;
use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::{Bool, ProtocolObject};
use objc2::{ClassType, DeclaredClass, declare_class, msg_send_id};
use objc2_foundation::{NSArray, NSBundle, NSError, NSObject, NSObjectProtocol, NSString};
use objc2_user_notifications::{
    UNAuthorizationOptions, UNMutableNotificationContent, UNNotification,
    UNNotificationPresentationOptions, UNNotificationRequest, UNNotificationResponse,
    UNNotificationSound, UNUserNotificationCenter, UNUserNotificationCenterDelegate,
};
use std::sync::OnceLock;

declare_class!(
    struct NotificationDelegate;

    unsafe impl ClassType for NotificationDelegate {
        type Super = NSObject;
        type Mutability = InteriorMutable;
        const NAME: &'static str = "HexuUiNotificationDelegate";
    }

    impl DeclaredClass for NotificationDelegate {
        type Ivars = ();
    }

    unsafe impl NSObjectProtocol for NotificationDelegate {}

    unsafe impl UNUserNotificationCenterDelegate for NotificationDelegate {
        #[method(userNotificationCenter:willPresentNotification:withCompletionHandler:)]
        #[allow(non_snake_case)]
        fn userNotificationCenter_willPresentNotification_withCompletionHandler(
            &self,
            _center: &UNUserNotificationCenter,
            _notification: &UNNotification,
            completion: &Block<dyn Fn(UNNotificationPresentationOptions)>,
        ) {
            completion.call((
                UNNotificationPresentationOptions::UNNotificationPresentationOptionBanner
                    | UNNotificationPresentationOptions::UNNotificationPresentationOptionSound,
            ));
        }

        #[method(userNotificationCenter:didReceiveNotificationResponse:withCompletionHandler:)]
        #[allow(non_snake_case)]
        fn userNotificationCenter_didReceiveNotificationResponse_withCompletionHandler(
            &self,
            _center: &UNUserNotificationCenter,
            response: &UNNotificationResponse,
            completion: &Block<dyn Fn()>,
        ) {
            // SAFETY: UserNotifications supplies an initialized response for this callback.
            let id = unsafe { response.notification().request().identifier() }.to_string();
            if !id.is_empty() {
                crate::alerts::macos_alert_clicked(&id);
            }
            completion.call(());
        }
    }
);

// SAFETY: The delegate has no mutable state. The alert router synchronizes access to its state.
unsafe impl Send for NotificationDelegate {}
unsafe impl Sync for NotificationDelegate {}

static DELEGATE: OnceLock<Retained<NotificationDelegate>> = OnceLock::new();

fn notification_center() -> Option<Retained<UNUserNotificationCenter>> {
    // SAFETY: A bundle identifier and .app bundle are required before requesting notifications.
    unsafe {
        let bundle = NSBundle::mainBundle();
        if !bundle.bundleIdentifier().is_some_and(|id| !id.is_empty())
            || !bundle.bundlePath().to_string().ends_with(".app")
        {
            return None;
        }

        let center = UNUserNotificationCenter::currentNotificationCenter();
        DELEGATE.get_or_init(|| {
            let delegate: Retained<NotificationDelegate> =
                msg_send_id![super(NotificationDelegate::alloc().set_ivars(())), init];
            center.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
            let completion = RcBlock::new(|_: Bool, _: *mut NSError| {});
            center.requestAuthorizationWithOptions_completionHandler(
                UNAuthorizationOptions::UNAuthorizationOptionAlert
                    | UNAuthorizationOptions::UNAuthorizationOptionSound,
                &completion,
            );
            delegate
        });
        Some(center)
    }
}

pub fn notify(id: &str, title: &str, body: &str, play_sound: bool) -> bool {
    if id.is_empty() || [id, title, body].iter().any(|s| s.contains('\0')) {
        return false;
    }
    autoreleasepool(|_| {
        let Some(center) = notification_center() else {
            return false;
        };
        // SAFETY: The initialized content and identifier stay alive while the request is submitted.
        unsafe {
            let content = UNMutableNotificationContent::new();
            content.setTitle(&NSString::from_str(title));
            content.setBody(&NSString::from_str(body));
            if play_sound {
                content.setSound(Some(&UNNotificationSound::defaultSound()));
            }
            let request = UNNotificationRequest::requestWithIdentifier_content_trigger(
                &NSString::from_str(id),
                &content,
                None,
            );
            let completion = RcBlock::new(|_: *mut NSError| {});
            center.addNotificationRequest_withCompletionHandler(&request, Some(&completion));
        }
        true
    })
}

pub fn dismiss(id: &str) {
    if id.is_empty() || id.contains('\0') {
        return;
    }
    autoreleasepool(|_| {
        let Some(center) = notification_center() else {
            return;
        };
        let ids = NSArray::from_id_slice(&[NSString::from_str(id)]);
        // SAFETY: The array contains the identifier string for both removal calls.
        unsafe {
            center.removeDeliveredNotificationsWithIdentifiers(&ids);
            center.removePendingNotificationRequestsWithIdentifiers(&ids);
        }
    });
}
