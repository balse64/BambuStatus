use std::sync::OnceLock;

use gtk::{gdk_pixbuf::Pixbuf, gio, glib};
use ksni::{TrayMethods, menu::StandardItem};
use tokio::sync::{mpsc::UnboundedSender, watch};

use crate::{APP_ID, cloud::Update, status::Status};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum PrintIcon {
    Printer,
    Running,
    Finished,
    Failed,
    Paused,
}

impl PrintIcon {
    /// Selects the tray glyph for a firmware state, using the printer for non-job states.
    fn from_state(state: &str) -> Self {
        match state {
            "RUNNING" => Self::Running,
            "FINISH" => Self::Finished,
            "FAILED" => Self::Failed,
            "PAUSE" => Self::Paused,
            _ => Self::Printer,
        }
    }

    /// Keeps the nozzle and printed layers visible above a lower-right status badge.
    fn svg(self) -> glib::Bytes {
        const PRINTER: &str = include_str!("../de.bambustatus.Monitor.svg");
        let (color, shape) = match self {
            Self::Printer => return glib::Bytes::from_static(PRINTER.as_bytes()),
            Self::Running => ("#4fc3ff", "M17 11 38 24 17 37Z"),
            Self::Finished => ("#45e490", "M8 24 13 19 21 27 35 12 40 17 21 37Z"),
            Self::Failed => ("#ff6565", "M19 9H29L27 28H21ZM20 32H28V40H20Z"),
            Self::Paused => ("#ffc04a", "M13 11H21V37H13ZM27 11H35V37H27Z"),
        };
        let badge = format!(
            r##"<g transform="translate(22 22) scale(0.55)">
                <circle cx="24" cy="24" r="22" fill="{color}" stroke="#19262e" stroke-width="3"/>
                <path fill="#10212a" d="{shape}"/>
            </g></svg>"##
        );
        glib::Bytes::from_owned(PRINTER.replace("</svg>", &badge).into_bytes())
    }

    /// Returns the localized tooltip for the current print state.
    fn description(self) -> &'static str {
        match self {
            Self::Printer => "",
            Self::Running => "Druck läuft",
            Self::Finished => "Druck fertig",
            Self::Failed => "Druck fehlgeschlagen",
            Self::Paused => "Pausiert",
        }
    }
}

/// Icon and formatted estimate for the selected printer.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct TrayState {
    icon: PrintIcon,
    pub(crate) remaining: Option<String>,
}

impl From<&Status> for TrayState {
    fn from(status: &Status) -> Self {
        Self {
            icon: PrintIcon::from_state(&status.gcode_state),
            remaining: status.remaining(),
        }
    }
}

impl Default for TrayState {
    fn default() -> Self {
        Self {
            icon: PrintIcon::Printer,
            remaining: None,
        }
    }
}

struct Tray {
    sender: UnboundedSender<Update>,
    state: TrayState,
}

/// Registers the notifier and forwards changes from the selected printer to Plasma.
pub(crate) async fn run(sender: UnboundedSender<Update>, mut changes: watch::Receiver<TrayState>) {
    let tray = Tray {
        sender: sender.clone(),
        state: changes.borrow_and_update().clone(),
    };
    let Ok(handle) = tray.spawn().await else {
        let _ = sender.send(Update::Tray(false));
        return;
    };
    let _ = sender.send(Update::Tray(true));
    while changes.changed().await.is_ok() {
        let current = changes.borrow_and_update().clone();
        if handle.update(|tray| tray.state = current).await.is_none() {
            break;
        }
    }
}

/// Renders the embedded printer once in the network-order ARGB format used by Plasma.
/// Returns no pixmap if the system SVG loader is unavailable.
fn tray_icon(state: PrintIcon) -> Option<&'static ksni::Icon> {
    static ICONS: [OnceLock<Option<ksni::Icon>>; 5] = [const { OnceLock::new() }; 5];
    let icon = &ICONS[state as usize];
    icon.get_or_init(|| {
        let bytes = state.svg();
        let stream = gio::MemoryInputStream::from_bytes(&bytes);
        let image = Pixbuf::from_stream(&stream, gio::Cancellable::NONE).ok()?;
        if !image.has_alpha() || image.n_channels() != 4 {
            return None;
        }
        let mut data = image.read_pixel_bytes().to_vec();
        for pixel in data.as_chunks_mut::<4>().0 {
            pixel.rotate_right(1);
        }
        Some(ksni::Icon {
            width: image.width(),
            height: image.height(),
            data,
        })
    })
    .as_ref()
}

impl ksni::Tray for Tray {
    fn id(&self) -> String {
        "bambustatus".into()
    }
    fn title(&self) -> String {
        "BambuStatus".into()
    }
    fn tool_tip(&self) -> ksni::ToolTip {
        let label = self.state.icon.description();
        let description = match &self.state.remaining {
            Some(time) if label.is_empty() => format!("Restdruckzeit: {time}"),
            Some(time) => format!("{label} · Restdruckzeit: {time}"),
            None => label.into(),
        };
        ksni::ToolTip {
            title: self.title(),
            description,
            ..Default::default()
        }
    }
    fn icon_name(&self) -> String {
        if tray_icon(self.state.icon).is_some() {
            String::new()
        } else {
            APP_ID.into()
        }
    }
    fn icon_pixmap(&self) -> Vec<ksni::Icon> {
        tray_icon(self.state.icon).into_iter().cloned().collect()
    }
    fn activate(&mut self, _: i32, _: i32) {
        let _ = self.sender.send(Update::Show);
    }
    fn watcher_online(&self) {
        let _ = self.sender.send(Update::Tray(true));
    }
    fn watcher_offline(&self, _: ksni::OfflineReason) -> bool {
        let _ = self.sender.send(Update::Tray(false));
        true
    }
    fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
        vec![
            StandardItem {
                label: "BambuStatus öffnen".into(),
                activate: Box::new(|tray: &mut Self| {
                    let _ = tray.sender.send(Update::Show);
                }),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: "Beenden".into(),
                activate: Box::new(|tray: &mut Self| {
                    let _ = tray.sender.send(Update::Quit);
                }),
                ..Default::default()
            }
            .into(),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ksni::Tray as _;
    use tokio::sync::mpsc;

    #[test]
    fn tray_actions_reach_ui() {
        let (sender, mut receiver) = mpsc::unbounded_channel();
        let mut tray = Tray {
            sender,
            state: TrayState::default(),
        };
        assert_eq!(tray.id(), "bambustatus");
        assert_eq!(tray.title(), "BambuStatus");
        tray.activate(0, 0);
        assert!(matches!(receiver.try_recv(), Ok(Update::Show)));
        tray.watcher_online();
        assert!(matches!(receiver.try_recv(), Ok(Update::Tray(true))));
        if let ksni::MenuItem::Standard(item) = &tray.menu()[1] {
            (item.activate)(&mut tray);
        }
        assert!(matches!(receiver.try_recv(), Ok(Update::Quit)));
    }

    #[test]
    fn tooltip_tracks_estimates_and_clears_after_completion() {
        let (sender, _) = mpsc::unbounded_channel();
        let mut status = Status::default();
        let mut tray = Tray {
            sender,
            state: TrayState::default(),
        };
        for (report, text) in [
            (serde_json::json!({"gcode_state":"RUNNING"}), "Druck läuft"),
            (
                serde_json::json!({"mc_remaining_time":80}),
                "Druck läuft · Restdruckzeit: 1 h 20 min",
            ),
            (
                serde_json::json!({"mc_remaining_time":79}),
                "Druck läuft · Restdruckzeit: 1 h 19 min",
            ),
            (
                serde_json::json!({"gcode_state":"PAUSE"}),
                "Pausiert · Restdruckzeit: 1 h 19 min",
            ),
            (serde_json::json!({"gcode_state":"FINISH"}), "Druck fertig"),
            (serde_json::json!({"gcode_state":"RUNNING"}), "Druck läuft"),
        ] {
            assert!(status.apply(&report));
            tray.state = TrayState::from(&status);
            assert_eq!(tray.tool_tip().description, text);
        }
    }

    #[test]
    fn print_states_have_distinct_pixels_and_tooltips() {
        let (sender, _) = mpsc::unbounded_channel();
        let mut tray = Tray {
            sender,
            state: TrayState::default(),
        };
        let mut images = std::collections::HashSet::new();
        let printer = tray_icon(PrintIcon::Printer).expect("printer");
        for (state, description) in [
            ("RUNNING", "Druck läuft"),
            ("FINISH", "Druck fertig"),
            ("FAILED", "Druck fehlgeschlagen"),
            ("PAUSE", "Pausiert"),
            ("IDLE", ""),
        ] {
            tray.state.icon = PrintIcon::from_state(state);
            assert_eq!(tray.tool_tip().description, description);
            let icon = tray.icon_pixmap().pop().expect("status pixmap");
            assert_eq!((icon.width, icon.height), (48, 48));
            assert_eq!(icon.data.len(), 48 * 48 * 4);
            // The open frame and print head must survive every badge change.
            assert_eq!(&icon.data[..22 * 48 * 4], &printer.data[..22 * 48 * 4]);
            assert!(icon.data.as_chunks::<4>().0.contains(&[255, 56, 220, 137]));
            assert!(images.insert(icon.data), "duplicate icon for {state}");
        }
        assert_eq!(PrintIcon::from_state("OFFLINE"), PrintIcon::Printer);
        assert_eq!(PrintIcon::from_state(""), PrintIcon::Printer);
    }

    #[test]
    fn tray_supplies_printer_pixels_without_a_theme_lookup() {
        let (sender, _) = mpsc::unbounded_channel();
        let tray = Tray {
            sender,
            state: TrayState::default(),
        };
        let icons = tray.icon_pixmap();
        let icon = icons.first().expect("embedded printer");
        assert!(tray.icon_name().is_empty());
        assert_eq!((icon.width, icon.height), (48, 48));
        assert_eq!(icon.data.len(), 48 * 48 * 4);
        assert_eq!(&icon.data[..4], &[0, 0, 0, 0]);
        assert!(icon.data.as_chunks::<4>().0.contains(&[255, 56, 220, 137]));
    }
}
