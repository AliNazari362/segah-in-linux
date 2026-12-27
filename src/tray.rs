//! StatusNotifierItem tray icon (the Linux equivalent of the Windows tray
//! icon and its menu), via the pure-D-Bus `ksni` crate: visible in KDE,
//! XFCE and other panels natively, and in GNOME with the AppIndicator
//! extension. Clicking the icon toggles the popover at the click point;
//! the menu offers the same commands as the Windows tray menu had.
//!
//! The tray runs on its own thread with its own Tokio runtime and talks to
//! the window thread over an mpsc channel, so it adds no latency to the UI.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};

use ksni::{MenuItem, TrayMethods};

#[derive(Clone, Debug)]
pub enum TrayMsg {
    /// Icon activated at screen coordinates (x, y).
    Activate(i32, i32),
    TogglePopover,
    ShowAbout,
    ToggleAutostart,
    Exit,
}

const ICON_ARGB: &[u8] = include_bytes!("../assets/tray-icon.argb");
const ICON_SIZE: i32 = 48;

struct SegahTray {
    tx: mpsc::Sender<TrayMsg>,
    autostart: Arc<AtomicBool>,
}

impl SegahTray {
    fn send(&self, msg: TrayMsg) {
        let _ = self.tx.send(msg);
    }
}

impl TrayMethods for SegahTray {
    fn icon_pixmap(&self) -> Vec<ksni::Icon> {
        vec![ksni::Icon {
            width: ICON_SIZE,
            height: ICON_SIZE,
            data: ICON_ARGB.iter().map(|&b| b as i8).collect(),
        }]
    }

    fn title(&self) -> String {
        "Segah".to_string()
    }

    fn activate(&mut self, x: i32, y: i32) {
        self.send(TrayMsg::Activate(x, y));
    }

    fn secondary_activate(&mut self, x: i32, y: i32) {
        self.send(TrayMsg::Activate(x, y));
    }

    fn menu(&mut self) -> Vec<MenuItem<Self>> {
        let tx_dates = self.tx.clone();
        let tx_about = self.tx.clone();
        let tx_start = self.tx.clone();
        let tx_exit = self.tx.clone();
        vec![
            MenuItem::Item {
                label: "Show dates".to_string(),
                activate: Box::new(move |_| {
                    let _ = tx_dates.send(TrayMsg::TogglePopover);
                }),
                submenu: Vec::new(),
            },
            MenuItem::CheckmarkItem {
                label: "Start at login".to_string(),
                checked: self.autostart.load(Ordering::SeqCst),
                activate: Box::new(move |_| {
                    let _ = tx_start.send(TrayMsg::ToggleAutostart);
                }),
            },
            MenuItem::Item {
                label: "About".to_string(),
                activate: Box::new(move |_| {
                    let _ = tx_about.send(TrayMsg::ShowAbout);
                }),
                submenu: Vec::new(),
            },
            MenuItem::Separator,
            MenuItem::Item {
                label: "Exit".to_string(),
                activate: Box::new(move |_| {
                    let _ = tx_exit.send(TrayMsg::Exit);
                }),
                submenu: Vec::new(),
            },
        ]
    }
}

/// Spawns the tray on a background thread. Messages arrive on `tx`'s
/// channel; `autostart` is shared with the app so the menu's checkmark
/// always reflects reality.
pub fn spawn(
    tx: mpsc::Sender<TrayMsg>,
    autostart: Arc<AtomicBool>,
) -> Option<std::thread::JoinHandle<()>> {
    std::thread::Builder::new()
        .name("segah-tray".to_string())
        .spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .ok()?;
            let _ = runtime.block_on(async move {
                let tray = SegahTray { tx, autostart };
                if let Ok(tray) = ksni::Tray::new(tray) {
                    let _ = tray.spawn().await;
                    std::future::pending::<()>().await;
                }
            });
            Some(())
        })
        .ok()
    .map(|h| h)
}
