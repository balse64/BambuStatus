use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use gtk::{
    Box as Panel,
    Orientation::{Horizontal, Vertical},
    gio, glib,
    prelude::*,
};
use tokio::sync::{
    mpsc::{UnboundedReceiver, UnboundedSender},
    watch,
};

use crate::{
    cloud::{Action, LAN, Update},
    status::Status,
    tray::TrayState,
};

fn label(text: &str, style: &str) -> gtk::Label {
    let line = gtk::Label::new(Some(text));
    line.set_xalign(0.0);
    line.set_ellipsize(gtk::pango::EllipsizeMode::End);
    line.add_css_class(style);
    line
}

fn render(panel: &Panel, status: &Status, tray: &watch::Sender<TrayState>) {
    let state = TrayState::from(status);
    while let Some(child) = panel.first_child() {
        panel.remove(&child);
    }
    panel.append(&label(status.label(), "title-2"));
    if !status.subtask_name.is_empty() {
        panel.append(&label(&status.subtask_name, "dim-label"));
    }
    if let Some(percent) = status.mc_percent {
        let progress = gtk::ProgressBar::new();
        let percent = percent.min(100);
        progress.set_fraction(f64::from(percent) / 100.0);
        let row = Panel::new(Horizontal, 8);
        let value = label(&format!("{percent} %"), "heading");
        value.set_hexpand(true);
        row.append(&value);
        row.append(&label(
            &format!("Restzeit  {}", state.remaining.as_deref().unwrap_or("–")),
            "body",
        ));
        panel.append(&row);
        panel.append(&progress);
    }
    let temperatures = label(&status.temperatures(), "body");
    temperatures.set_ellipsize(gtk::pango::EllipsizeMode::None);
    temperatures.set_wrap(true);
    panel.append(&temperatures);
    if *tray.borrow() != state {
        tray.send_replace(state);
    }
}

fn login_form(commands: &UnboundedSender<Action>, message: &gtk::Label) -> Panel {
    let form = Panel::new(Vertical, 8);
    form.append(&label("Bambu Cloud", "title-2"));
    let email = gtk::Entry::builder()
        .placeholder_text("E-Mail-Adresse")
        .input_purpose(gtk::InputPurpose::Email)
        .build();
    let request = gtk::Button::with_label("Code anfordern");
    let row = Panel::new(Horizontal, 6);
    email.set_hexpand(true);
    row.append(&email);
    row.append(&request);
    form.append(&row);
    let code = gtk::PasswordEntry::builder()
        .placeholder_text("E-Mail-Code")
        .show_peek_icon(true)
        .hexpand(true)
        .build();
    let submit = gtk::Button::with_label("Anmelden");
    submit.add_css_class("suggested-action");
    let row = Panel::new(Horizontal, 6);
    row.append(&code);
    row.append(&submit);
    form.append(&row);
    let sender = commands.clone();
    let address = email.clone();
    let feedback = message.clone();
    request.connect_clicked(move |_| {
        let email = address.text().trim().to_owned();
        if email.contains('@') {
            feedback.set_text("Code wird angefordert …");
            let _ = sender.send(Action::Code(email));
        } else {
            feedback.set_text("Bitte E-Mail-Adresse eingeben.");
        }
    });
    let sender = commands.clone();
    let feedback = message.clone();
    code.connect_activate(glib::clone!(
        #[weak]
        submit,
        move |_| {
            submit.emit_clicked();
        }
    ));
    submit.connect_clicked(move |_| {
        let email = email.text().trim().to_owned();
        let value = code.text();
        if !email.contains('@') || value.trim().is_empty() {
            feedback.set_text("E-Mail und Code eingeben.");
            return;
        }
        feedback.set_text("Anmeldung läuft …");
        let _ = sender.send(Action::Login(email, value.trim().into()));
        code.set_text("");
    });
    form
}

/// Creates the app window, keeping it hidden on a minimized launch until requested or the tray fails.
/// Forwards account commands and LAN checks and receives worker updates on the GTK main thread.
pub(crate) fn open(
    app: &gtk::Application,
    minimized: bool,
    commands: UnboundedSender<Action>,
    mut updates: UnboundedReceiver<Update>,
    tray_state: watch::Sender<TrayState>,
    check_lan: impl Fn() + 'static,
) {
    let window = gtk::ApplicationWindow::builder()
        .application(app)
        .icon_name(crate::APP_ID)
        .title("BambuStatus")
        .default_width(345)
        .build();
    let root = Panel::new(Vertical, 12);
    root.set_margin_top(14);
    root.set_margin_bottom(14);
    root.set_margin_start(16);
    root.set_margin_end(16);
    let message = label("Lokale Anmeldung wird geprüft …", "dim-label");
    message.set_ellipsize(gtk::pango::EllipsizeMode::None);
    message.set_wrap(true);
    message.set_max_width_chars(40);
    let form = login_form(&commands, &message);
    root.append(&form);
    let select = gtk::DropDown::from_strings(&[]);
    select.set_visible(false);
    root.append(&select);
    let details = Panel::new(Vertical, 9);
    root.append(&details);
    root.append(&message);
    let warning = label(
        "Nur für diese Sitzung angemeldet. KDE Wallet prüfen.",
        "warning",
    );
    warning.set_visible(false);
    warning.set_max_width_chars(40);
    warning.set_wrap(true);
    warning.set_ellipsize(gtk::pango::EllipsizeMode::None);
    root.append(&warning);
    let header = gtk::HeaderBar::new();
    header.add_css_class("bambu-compact");
    let style = gtk::CssProvider::new();
    style.load_from_string(
        "headerbar.bambu-compact { min-height: 30px; padding: 0 6px; }
         headerbar.bambu-compact windowcontrols,
         headerbar.bambu-compact .title { margin: 0; padding: 0; }
         headerbar.bambu-compact windowcontrols button,
         headerbar.bambu-compact menubutton.bambu-menu > button {
             min-width: 24px; min-height: 24px; padding: 1px; margin: 1px 2px;
         }",
    );
    gtk::style_context_add_provider_for_display(
        &gtk::prelude::WidgetExt::display(&window),
        &style,
        gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
    );
    let menu = gtk::MenuButton::builder()
        .icon_name("open-menu-symbolic")
        .build();
    menu.add_css_class("bambu-menu");
    let pop = gtk::Popover::new();
    let actions = Panel::new(Vertical, 8);
    let pin = gtk::Label::new(Some(
        "Immer im Vordergrund\nAlt+F3 → Weitere Aktionen →\nImmer im Vordergrund",
    ));
    pin.set_xalign(0.0);
    actions.append(&pin);
    let check = gtk::Button::with_label(&format!("LAN prüfen · {LAN}"));
    check.connect_clicked(move |button| {
        button.set_label("Prüfe Verbindung …");
        check_lan();
    });
    actions.append(&check);
    let logout = gtk::Button::with_label("Abmelden");
    logout.connect_clicked(move |_| {
        let _ = commands.send(Action::Logout);
    });
    actions.append(&logout);
    let quit = gtk::Button::with_label("Beenden");
    quit.connect_clicked(glib::clone!(
        #[weak]
        app,
        move |_| app.quit()
    ));
    actions.append(&quit);
    pop.set_child(Some(&actions));
    menu.set_popover(Some(&pop));
    header.pack_end(&menu);
    window.set_titlebar(Some(&header));
    window.set_child(Some(&root));

    let statuses = Rc::new(RefCell::new(Vec::<Status>::new()));
    let cache = statuses.clone();
    let panel = details.clone();
    let selected_tray = tray_state.clone();
    select.connect_selected_notify(move |dropdown| {
        if let Some(status) = cache.borrow().get(dropdown.selected() as usize) {
            render(&panel, status, &selected_tray);
        }
    });
    let printers = RefCell::new(Vec::new());
    let tray = Rc::new(Cell::new(false));
    let available = tray.clone();
    window.connect_close_request(move |win| {
        if available.get() {
            win.set_visible(false);
            glib::Propagation::Stop
        } else {
            glib::Propagation::Proceed
        }
    });
    if !minimized {
        window.present();
    }
    let app = app.clone();
    glib::spawn_future_local(async move {
        while let Some(update) = updates.recv().await {
            match update {
                Update::Tray(ready) => {
                    tray.set(ready);
                    if !ready {
                        window.present();
                    }
                }
                Update::Show => window.present(),
                Update::Quit => {
                    app.quit();
                    break;
                }
                Update::Lan(ok) => check.set_label(&format!(
                    "{LAN} · {}",
                    if ok { "erreichbar" } else { "nicht erreichbar" }
                )),
                Update::Message(text) => message.set_text(&text),
                Update::TemporarySession => warning.set_visible(true),
                Update::SignedOut => {
                    tray_state.send_replace(TrayState::default());
                    warning.set_visible(false);
                    printers.borrow_mut().clear();
                    statuses.borrow_mut().clear();
                    select.set_model(None::<&gio::ListModel>);
                    select.set_visible(false);
                    details.set_visible(false);
                    form.set_visible(true);
                    window.present();
                }
                Update::Devices(devices) => {
                    form.set_visible(false);
                    details.set_visible(true);
                    if *printers.borrow() != devices {
                        let model = gtk::StringList::new(&[]);
                        for printer in &devices {
                            model.append(&printer.name);
                        }
                        *statuses.borrow_mut() = devices.iter().map(Status::initial).collect();
                        select.set_model(Some(&model));
                        select.set_selected(
                            devices.iter().position(|d| d.online).unwrap_or_default() as u32,
                        );
                        select.set_visible(true);
                        *printers.borrow_mut() = devices;
                    }
                    if let Some(current) = statuses.borrow().get(select.selected() as usize) {
                        render(&details, current, &tray_state);
                    }
                }
                Update::Report(index, status) => {
                    let mut data = statuses.borrow_mut();
                    let Some(previous) = data.get_mut(index) else {
                        continue;
                    };
                    if let Some(text) = status.notice(&previous.gcode_state) {
                        let notice = gio::Notification::new(&printers.borrow()[index].name);
                        notice.set_body(Some(text));
                        app.send_notification(Some(&format!("printer-{index}")), &notice);
                    }
                    if index == select.selected() as usize {
                        render(&details, &status, &tray_state);
                    }
                    *previous = status;
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::status::Printer;
    use serde_json::json;

    #[test]
    #[ignore = "Requires a graphical session"]
    fn simulated_session() {
        for args in [vec!["bambustatus"], vec!["bambustatus", "--minimized"]] {
            let app = gtk::Application::builder()
                .application_id("de.bambustatus.Monitor.Test")
                .flags(gio::ApplicationFlags::NON_UNIQUE)
                .build();
            let minimized = crate::startup_option(&app);
            let expected = args.len() == 2;
            app.connect_activate(move |app| {
                assert_eq!(minimized.get(), expected);
                let (commands, _actions) = tokio::sync::mpsc::unbounded_channel();
                let (sender, updates) = tokio::sync::mpsc::unbounded_channel();
                let (icons, mut current) = watch::channel(TrayState::default());
                open(app, minimized.get(), commands, updates, icons, || {});
                let window = app.windows().pop().expect("window");
                let bar = window.titlebar().expect("header");
                let (_, height, _, _) = bar.measure(Vertical, 345);
                assert!(height <= 34, "Header height: {height} px");
                assert_eq!(window.is_visible(), !expected);
                let root = window.child().and_downcast::<Panel>().expect("panel");
                let form = root.first_child().expect("login");
                let selector = form
                    .next_sibling()
                    .and_downcast::<gtk::DropDown>()
                    .expect("printers");
                let details = selector
                    .next_sibling()
                    .and_downcast::<Panel>()
                    .expect("status");
                glib::spawn_future_local(async move {
                    if expected {
                        sender.send(Update::Tray(true)).expect("tray available");
                        glib::timeout_future(std::time::Duration::from_millis(50)).await;
                        assert!(!window.is_visible());
                        sender.send(Update::Show).expect("show from tray");
                        glib::timeout_future(std::time::Duration::from_millis(50)).await;
                        assert!(window.is_visible());
                        window.close();
                        assert!(!window.is_visible());
                        sender.send(Update::Tray(false)).expect("tray unavailable");
                        glib::timeout_future(std::time::Duration::from_millis(50)).await;
                        assert!(window.is_visible());
                    }
                    assert!(form.is_visible());
                    let devices = ["P1S", "A1"]
                        .into_iter()
                        .map(|name| Printer {
                            dev_id: name.to_owned(),
                            name: name.to_owned(),
                            online: true,
                        })
                        .collect();
                    sender.send(Update::Devices(devices)).expect("devices");
                    let mut status = Status::default();
                    status.apply(
                        &json!({"gcode_state":"RUNNING","mc_percent":37,"mc_remaining_time":80,"chamber_temper":36}),
                    );
                    sender.send(Update::Report(0, status.clone())).expect("report");
                    glib::timeout_future(std::time::Duration::from_millis(100)).await;
                    assert!(!form.is_visible());
                    assert_eq!(current.borrow_and_update().remaining.as_deref(), Some("1 h 20 min"));
                    assert!(details.last_child().and_downcast::<gtk::Label>().expect("temperatures").text().contains("Kammer 36 °C"));
                    status.apply(&json!({"mc_remaining_time":79}));
                    sender.send(Update::Report(0, status.clone())).expect("updated estimate");
                    glib::timeout_future(std::time::Duration::from_millis(50)).await;
                    assert_eq!(current.borrow_and_update().remaining.as_deref(), Some("1 h 19 min"));
                    let mut other = Status::default();
                    for state in ["PAUSE", "RUNNING", "FAILED", "FINISH"] {
                        other.apply(&json!({"gcode_state":state}));
                        sender
                            .send(Update::Report(1, other.clone()))
                            .expect("other printer");
                        glib::timeout_future(std::time::Duration::from_millis(30)).await;
                        assert!(!current.has_changed().expect("unchanged selection"));
                        selector.set_selected(1);
                        assert_eq!(*current.borrow_and_update(), TrayState::from(&other));
                        selector.set_selected(0);
                        assert_eq!(*current.borrow_and_update(), TrayState::from(&status));
                    }
                    assert_eq!(
                        details
                            .first_child()
                            .and_downcast::<gtk::Label>()
                            .expect("state")
                            .text(),
                        "Druck läuft"
                    );
                    selector.set_selected(1);
                    assert_eq!(
                        details
                            .first_child()
                            .and_downcast::<gtk::Label>()
                            .expect("state")
                            .text(),
                        "Druck fertig"
                    );
                    sender.send(Update::SignedOut).expect("logout");
                    glib::timeout_future(std::time::Duration::from_millis(100)).await;
                    assert!(form.is_visible());
                    assert_eq!(*current.borrow(), TrayState::default());
                    assert!(!details.is_visible());
                    sender.send(Update::Quit).expect("quit");
                });
            });
            assert_eq!(app.run_with_args(&args), glib::ExitCode::SUCCESS);
        }
    }
}
