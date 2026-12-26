//! macOS platform glue: Finder "Open With" / double-click document events and clipboard.
//!
//! On macOS, LaunchServices already keeps a single running instance of an app
//! bundle and delivers documents to it as `kAEOpenDocuments` Apple Events
//! (never as command-line arguments), so this replaces the Windows mutex +
//! named-pipe forwarding used there.

use crate::ipc::IpcCommand;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject};
use objc2::{define_class, msg_send, sel, AllocAnyThread, DefinedClass};
use objc2_foundation::{NSAppleEventDescriptor, NSAppleEventManager, NSString};
use std::path::PathBuf;
use std::sync::{mpsc, Arc, Mutex};

const fn fourcc(s: &[u8; 4]) -> u32 {
    ((s[0] as u32) << 24) | ((s[1] as u32) << 16) | ((s[2] as u32) << 8) | (s[3] as u32)
}

const K_CORE_EVENT_CLASS: u32 = fourcc(b"aevt");
const K_AE_OPEN_DOCUMENTS: u32 = fourcc(b"odoc");
const KEY_DIRECT_OBJECT: u32 = fourcc(b"----");

pub struct OpenDocsIvars {
    tx: mpsc::Sender<IpcCommand>,
    ctx_slot: Arc<Mutex<Option<egui::Context>>>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[name = "DownstrokeOpenDocumentsHandler"]
    #[ivars = OpenDocsIvars]
    pub struct OpenDocsHandler;

    impl OpenDocsHandler {
        #[unsafe(method(handleOpenDocuments:withReplyEvent:))]
        fn handle_open_documents(&self, event: &NSAppleEventDescriptor, _reply: &NSAppleEventDescriptor) {
            let paths = document_paths(event);
            if paths.is_empty() {
                return;
            }
            let _ = self.ivars().tx.send(IpcCommand { focus: true, paths });
            if let Ok(guard) = self.ivars().ctx_slot.lock() {
                if let Some(ctx) = guard.as_ref() {
                    ctx.request_repaint();
                }
            }
        }

        /// AppKit installs its default open-documents handler while finishing launch,
        /// then delivers the document that launched the app. Re-registering here (the
        /// point Apple documents for overriding core Apple Event handlers) catches it.
        #[unsafe(method(appWillFinishLaunching:))]
        fn app_will_finish_launching(&self, _note: &AnyObject) {
            register_handler(self);
        }
    }
);

fn register_handler(handler: &OpenDocsHandler) {
    let manager = NSAppleEventManager::sharedAppleEventManager();
    unsafe {
        let _: () = msg_send![
            &*manager,
            setEventHandler: handler as &AnyObject,
            andSelector: sel!(handleOpenDocuments:withReplyEvent:),
            forEventClass: K_CORE_EVENT_CLASS,
            andEventID: K_AE_OPEN_DOCUMENTS
        ];
    }
}

fn document_paths(event: &NSAppleEventDescriptor) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let list: Option<Retained<NSAppleEventDescriptor>> =
        unsafe { msg_send![event, paramDescriptorForKeyword: KEY_DIRECT_OBJECT] };
    let Some(list) = list else {
        return out;
    };
    let count = list.numberOfItems();
    // A single dropped file may arrive as a bare descriptor rather than a list.
    let items: Vec<Retained<NSAppleEventDescriptor>> = if count == 0 {
        vec![list]
    } else {
        (1..=count).filter_map(|i| list.descriptorAtIndex(i)).collect()
    };
    for item in items {
        if let Some(url) = item.fileURLValue() {
            if let Some(path) = url.path() {
                out.push(PathBuf::from(path.to_string()));
            }
        }
    }
    out
}

/// Registers the open-documents Apple Event handler. Safe to call more than once
/// (later calls replace the handler); the handler object is intentionally leaked
/// because `NSAppleEventManager` does not retain it.
pub fn install_open_documents_handler(
    tx: mpsc::Sender<IpcCommand>,
    ctx_slot: Arc<Mutex<Option<egui::Context>>>,
) {
    let handler = OpenDocsHandler::alloc().set_ivars(OpenDocsIvars { tx, ctx_slot });
    let handler: Retained<OpenDocsHandler> = unsafe { msg_send![super(handler), init] };
    register_handler(&handler);
    unsafe {
        let center: Retained<AnyObject> =
            msg_send![objc2::class!(NSNotificationCenter), defaultCenter];
        let name = NSString::from_str("NSApplicationWillFinishLaunchingNotification");
        let _: () = msg_send![
            &*center,
            addObserver: &*handler as &AnyObject,
            selector: sel!(appWillFinishLaunching:),
            name: &*name,
            object: std::ptr::null::<AnyObject>()
        ];
    }
    std::mem::forget(handler);
}

pub fn read_clipboard_text() -> Option<String> {
    arboard::Clipboard::new().ok()?.get_text().ok()
}

/// Keeps dialog windows in front of the main window (as AppKit child windows), so a
/// dialog can sit anywhere on screen but never gets lost behind the editor.
pub fn attach_dialog_windows() {
    unsafe {
        let app: Option<&AnyObject> = msg_send![objc2::class!(NSApplication), sharedApplication];
        let Some(app) = app else { return };
        let windows: Retained<AnyObject> = msg_send![app, windows];
        let count: usize = msg_send![&*windows, count];
        // The editor window is the first one winit created; panels and menus are not winit's.
        let mut ours: Vec<(isize, Retained<AnyObject>)> = Vec::new();
        for i in 0..count {
            let win: Retained<AnyObject> = msg_send![&*windows, objectAtIndex: i];
            if win.class().name().to_string_lossy().contains("Winit") {
                let number: isize = msg_send![&*win, windowNumber];
                if number > 0 {
                    ours.push((number, win));
                }
            }
        }
        ours.sort_by_key(|(number, _)| *number);
        let Some(((_, main), dialogs)) = ours.split_first() else { return };
        for (_, win) in dialogs {
            let visible: bool = msg_send![&**win, isVisible];
            let parent: Option<Retained<AnyObject>> = msg_send![&**win, parentWindow];
            if visible && parent.is_none() {
                const NS_WINDOW_ABOVE: isize = 1;
                let _: () = msg_send![&**main, addChildWindow: &**win, ordered: NS_WINDOW_ABOVE];
            }
        }
    }
}
