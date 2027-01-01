use block2::RcBlock;
use objc2::mutability::MainThreadOnly;
use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::Sel;
use objc2::{ClassType, DeclaredClass, declare_class, msg_send, msg_send_id, sel};
use objc2_app_kit::{
    NSApplication, NSApplicationDidFinishLaunchingNotification, NSEventModifierFlags, NSMenu,
    NSMenuItem,
};
use objc2_foundation::{
    MainThreadMarker, NSAppleEventDescriptor, NSAppleEventManager, NSNotification,
    NSNotificationCenter, NSObject, NSOperationQueue, NSString,
};
use std::cell::OnceCell;
use std::ptr::NonNull;

const GET_URL: u32 = u32::from_be_bytes(*b"GURL");
const DIRECT_OBJECT: u32 = u32::from_be_bytes(*b"----");

thread_local! {
    static HANDLER: OnceCell<Retained<AppKitHandler>> = const { OnceCell::new() };
}

declare_class!(
    struct AppKitHandler;

    unsafe impl ClassType for AppKitHandler {
        type Super = NSObject;
        type Mutability = MainThreadOnly;
        const NAME: &'static str = "HexuUiAppKit";
    }

    impl DeclaredClass for AppKitHandler {
        type Ivars = ();
    }

    unsafe impl AppKitHandler {
        #[method(command:)]
        fn command(&self, item: &NSMenuItem) {
            // SAFETY: AppKit calls the action on its main thread with its menu item.
            let key = unsafe { item.keyEquivalent() }.to_string();
            if let Some(letter) = key.bytes().next() {
                crate::mac_menu::menu_key(letter);
            }
        }

        #[method(handleGetURL:withReplyEvent:)]
        fn handle_get_url(&self, event: &NSAppleEventDescriptor, _reply: Option<&NSAppleEventDescriptor>) {
            // SAFETY: The selector takes an AEKeyword (u32) and returns an optional descriptor.
            let descriptor: Option<Retained<NSAppleEventDescriptor>> =
                unsafe { msg_send_id![event, paramDescriptorForKeyword: DIRECT_OBJECT] };
            if let Some(descriptor) = descriptor {
                // SAFETY: This is the direct object descriptor of the Apple Event.
                if let Some(url) = unsafe { descriptor.stringValue() } {
                    crate::deep_link::queue_macos_url(&url.to_string());
                }
            }
        }
    }
);

pub fn install() {
    let mtm = MainThreadMarker::new().expect("AppKit starts on the main thread");
    autoreleasepool(|_| {
        HANDLER.with(|handler| {
            let handler = handler.get_or_init(|| {
                let allocated = mtm.alloc::<AppKitHandler>().set_ivars(());
                // SAFETY: NSObject initializes the class after its Rust ivars have been set.
                unsafe { msg_send_id![super(allocated), init] }
            });
            let after_launch = RcBlock::new(|_: NonNull<NSNotification>| {
                dispatch::Queue::main().exec_async(install_menus);
            });

            // SAFETY: AppKit registration runs on the main thread. The handler stays retained
            // for the application lifetime, and the notification center copies the block.
            unsafe {
                let events = NSAppleEventManager::sharedAppleEventManager();
                let _: () = msg_send![
                    &*events,
                    setEventHandler: &**handler,
                    andSelector: sel!(handleGetURL:withReplyEvent:),
                    forEventClass: GET_URL,
                    andEventID: GET_URL
                ];
                let center = NSNotificationCenter::defaultCenter();
                center.addObserverForName_object_queue_usingBlock(
                    Some(NSApplicationDidFinishLaunchingNotification),
                    None,
                    Some(&NSOperationQueue::mainQueue()),
                    &after_launch,
                );
            }
        });
    });
}

fn install_menus() {
    let mtm = MainThreadMarker::new().expect("AppKit installs menus on the main thread");
    let app = NSApplication::sharedApplication(mtm);

    // SAFETY: The application has finished launching, and all menu calls run on the main thread.
    unsafe {
        let Some(bar) = app.mainMenu() else {
            return;
        };
        HANDLER.with(|handler| {
            let Some(handler) = handler.get() else {
                return;
            };

            let file = add_menu(mtm, &bar, "File");
            add_command(&file, handler, "New Agent", "n");
            add_command(&file, handler, "New Agent in Workspace", "t");

            let view = add_menu(mtm, &bar, "View");
            add_command(&view, handler, "Command Palette", "k");
            add_command(&view, handler, "Find File", "p");
            view.addItem(&NSMenuItem::separatorItem(mtm));
            add_command(&view, handler, "Toggle Sidebar", "b");
            add_command(&view, handler, "Toggle Explorer", "e");
            add_command(&view, handler, "Focus Composer", "l");

            let window = add_menu(mtm, &bar, "Window");
            add_item(&window, "Minimize", Some(sel!(performMiniaturize:)), "m");
            add_item(&window, "Zoom", Some(sel!(performZoom:)), "");
            let fullscreen = add_item(
                &window,
                "Enter Full Screen",
                Some(sel!(toggleFullScreen:)),
                "f",
            );
            fullscreen.setKeyEquivalentModifierMask(
                NSEventModifierFlags::NSEventModifierFlagControl
                    | NSEventModifierFlags::NSEventModifierFlagCommand,
            );
            app.setWindowsMenu(Some(&window));
        });
    }
}

fn add_menu(mtm: MainThreadMarker, parent: &NSMenu, title: &str) -> Retained<NSMenu> {
    let item = add_item(parent, title, None, "");
    // SAFETY: The allocated AppKit menu is initialized on the main thread.
    let menu = unsafe { NSMenu::initWithTitle(mtm.alloc(), &NSString::from_str(title)) };
    item.setSubmenu(Some(&menu));
    menu
}

fn add_item(menu: &NSMenu, title: &str, action: Option<Sel>, key: &str) -> Retained<NSMenuItem> {
    // SAFETY: Each selector is a one-argument AppKit menu action.
    unsafe {
        menu.addItemWithTitle_action_keyEquivalent(
            &NSString::from_str(title),
            action,
            &NSString::from_str(key),
        )
    }
}

fn add_command(menu: &NSMenu, handler: &AppKitHandler, title: &str, key: &str) {
    let item = add_item(menu, title, Some(sel!(command:)), key);
    // SAFETY: The handler implements command: and is retained in HANDLER.
    unsafe { item.setTarget(Some(handler)) };
}
