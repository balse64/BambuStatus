use std::{
    cell::{Cell, RefCell},
    net::IpAddr,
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
    cloud::{Action, LAN_PORT, Message, Update},
    i18n::Text,
    settings::{Language, Settings},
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

fn render(panel: &Panel, status: &Status, tray: &watch::Sender<TrayState>, lang: Language) {
    let state = TrayState::for_printer(status, lang);
    while let Some(child) = panel.first_child() {
        panel.remove(&child);
    }
    panel.append(&label(status.label(lang), "title-2"));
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
            &format!(
                "{}  {}",
                lang.text(Text::TimeLeft),
                state.remaining.as_deref().unwrap_or("–")
            ),
            "body",
        ));
        panel.append(&row);
        panel.append(&progress);
    }
    let temperatures = label(&status.temperatures(lang), "body");
    temperatures.set_ellipsize(gtk::pango::EllipsizeMode::None);
    temperatures.set_wrap(true);
    panel.append(&temperatures);
    if *tray.borrow() != state {
        tray.send_replace(state);
    }
}

fn login_form(
    commands: UnboundedSender<Action>,
    feedback: impl Fn(Message) + Clone + 'static,
) -> (Panel, impl Fn(Language)) {
    let form = Panel::new(Vertical, 8);
    form.append(&label("Bambu Cloud", "title-2"));
    let email = gtk::Entry::builder()
        .input_purpose(gtk::InputPurpose::Email)
        .build();
    let request = gtk::Button::new();
    let row = Panel::new(Horizontal, 6);
    email.set_hexpand(true);
    row.append(&email);
    row.append(&request);
    form.append(&row);
    let code = gtk::PasswordEntry::builder()
        .show_peek_icon(true)
        .hexpand(true)
        .build();
    let submit = gtk::Button::new();
    submit.add_css_class("suggested-action");
    let row = Panel::new(Horizontal, 6);
    row.append(&code);
    row.append(&submit);
    form.append(&row);
    let sender = commands.clone();
    let address = email.clone();
    let progress = feedback.clone();
    request.connect_clicked(move |_| {
        let email = address.text().trim().to_owned();
        if email.contains('@') {
            progress(Message::Text(Text::Requesting));
            let _ = sender.send(Action::Code(email));
        } else {
            progress(Message::Text(Text::EnterEmail));
        }
    });
    let sender = commands.clone();
    code.connect_activate(glib::clone!(
        #[weak]
        submit,
        move |_| {
            submit.emit_clicked();
        }
    ));
    let address = email.clone();
    let password = code.clone();
    submit.connect_clicked(move |_| {
        let email = address.text().trim().to_owned();
        let value = password.text();
        if !email.contains('@') || value.trim().is_empty() {
            feedback(Message::Text(Text::EnterBoth));
            return;
        }
        feedback(Message::Text(Text::SigningIn));
        let _ = sender.send(Action::Login(email, value.trim().into()));
        password.set_text("");
    });
    let translate = move |lang: Language| {
        email.set_placeholder_text(Some(lang.text(Text::Email)));
        request.set_label(lang.text(Text::Request));
        code.set_placeholder_text(Some(lang.text(Text::EmailCode)));
        submit.set_label(lang.text(Text::SignIn));
    };
    (form, translate)
}

/// Startup preferences and the persistence callback used by the window menu.
pub(crate) struct Startup {
    pub(crate) minimized: bool,
    pub(crate) settings: Settings,
    pub(crate) save: fn(Settings) -> anyhow::Result<()>,
}

/// Creates the app window, keeping it hidden on a minimized launch until requested or the tray fails.
/// Forwards account commands and LAN checks and receives worker updates on the GTK main thread.
pub(crate) fn open(
    app: &gtk::Application,
    startup: Startup,
    commands: UnboundedSender<Action>,
    mut updates: UnboundedReceiver<Update>,
    tray_state: watch::Sender<TrayState>,
    check_lan: impl Fn(IpAddr) + 'static,
) {
    let Startup {
        minimized,
        settings,
        save: persist,
    } = startup;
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
    let system = Language::system();
    let language = Rc::new(Cell::new(settings.language.unwrap_or(system)));
    let preferences = Rc::new(Cell::new(settings));
    let message = label("", "dim-label");
    message.set_ellipsize(gtk::pango::EllipsizeMode::None);
    message.set_wrap(true);
    message.set_max_width_chars(40);
    let last = Rc::new(Cell::new(Message::Text(Text::Session)));
    let feedback = {
        let line = message.clone();
        let latest = last.clone();
        let language = language.clone();
        move |text: Message| {
            latest.set(text);
            line.set_text(&text.localized(language.get()));
        }
    };
    let (form, translate_login) = login_form(commands.clone(), feedback.clone());
    root.append(&form);
    let select = gtk::DropDown::from_strings(&[]);
    select.set_visible(false);
    root.append(&select);
    let details = Panel::new(Vertical, 9);
    root.append(&details);
    root.append(&message);
    let warning = label("", "warning");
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
    let language_label = label("", "heading");
    actions.append(&language_label);
    let languages = gtk::StringList::new(&[
        language.get().text(Text::Automatic),
        "English",
        "Deutsch",
        "Français",
        "Italiano",
        "Español",
    ]);
    let picker = gtk::DropDown::new(Some(languages.clone()), None::<gtk::Expression>);
    let options = Language::CHOICES;
    picker.set_selected(
        options
            .iter()
            .position(|choice| *choice == settings.language)
            .unwrap_or_default() as u32,
    );
    actions.append(&picker);
    let lan_label = label("", "heading");
    actions.append(&lan_label);
    let ip = gtk::Entry::builder()
        .text(settings.ip.to_string())
        .input_purpose(gtk::InputPurpose::FreeForm)
        .build();
    actions.append(&ip);
    let check = gtk::Button::new();
    actions.append(&check);
    let lan_result = label("", "dim-label");
    lan_result.set_visible(false);
    actions.append(&lan_result);
    let save_error = label("", "error");
    save_error.set_wrap(true);
    save_error.set_visible(false);
    actions.append(&save_error);
    let save = {
        let preferences = preferences.clone();
        let error = save_error.clone();
        move |value: Settings| {
            if value != preferences.get() {
                let result = persist(value);
                error.set_visible(result.is_err());
                if result.is_ok() {
                    preferences.set(value);
                }
            }
        }
    };
    let pin = gtk::Label::new(None);
    pin.set_wrap(true);
    pin.set_max_width_chars(32);
    pin.set_xalign(0.0);
    actions.append(&pin);
    let logout = gtk::Button::new();
    logout.connect_clicked(move |_| {
        let _ = commands.send(Action::Logout);
    });
    actions.append(&logout);
    let quit = gtk::Button::new();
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
    let selected_language = language.clone();
    select.connect_selected_notify(move |dropdown| {
        if let Some(status) = cache.borrow().get(dropdown.selected() as usize) {
            render(&panel, status, &selected_tray, selected_language.get());
        }
    });
    let localize = {
        let details = details.clone();
        let select = select.clone();
        let statuses = statuses.clone();
        let tray_state = tray_state.clone();
        let message = message.clone();
        let warning = warning.clone();
        let check = check.clone();
        move |lang: Language| {
            translate_login(lang);
            message.set_text(&last.get().localized(lang));
            warning.set_text(lang.text(Text::Temporary));
            language_label.set_text(lang.text(Text::Language));
            let auto = lang.text(Text::Automatic);
            if languages.string(0).as_deref() != Some(auto) {
                languages.splice(0, 1, &[auto]);
            }
            lan_label.set_text(&format!("{} {LAN_PORT}", lang.text(Text::PrinterIp)));
            check.set_label(lang.text(Text::CheckLan));
            save_error.set_text(lang.text(Text::SaveError));
            pin.set_text(lang.text(Text::KeepAbove));
            logout.set_label(lang.text(Text::SignOut));
            quit.set_label(lang.text(Text::Quit));
            if let Some(status) = statuses.borrow().get(select.selected() as usize) {
                render(&details, status, &tray_state, lang);
            } else {
                tray_state.send_replace(TrayState::initial(lang));
            }
        }
    };
    localize(language.get());
    picker.connect_selected_notify({
        let language = language.clone();
        let preferences = preferences.clone();
        let save = save.clone();
        let result = lan_result.clone();
        move |dropdown| {
            let Some(&choice) = options.get(dropdown.selected() as usize) else {
                return;
            };
            let lang = choice.unwrap_or(system);
            language.set(lang);
            localize(lang);
            result.set_visible(false);
            save(Settings {
                language: choice,
                ..preferences.get()
            });
        }
    });
    ip.connect_changed(glib::clone!(
        #[weak]
        lan_result,
        move |_| lan_result.set_visible(false)
    ));
    ip.connect_activate(glib::clone!(
        #[weak]
        check,
        move |_| {
            if check.is_sensitive() {
                check.emit_clicked();
            }
        }
    ));
    check.connect_clicked({
        let language = language.clone();
        let result = lan_result.clone();
        let field = ip.clone();
        move |button| {
            let lang = language.get();
            result.set_visible(true);
            let Ok(ip) = field.text().trim().parse::<IpAddr>() else {
                result.set_text(lang.text(Text::InvalidIp));
                return;
            };
            save(Settings {
                ip,
                ..preferences.get()
            });
            button.set_sensitive(false);
            field.set_sensitive(false);
            result.set_text(lang.text(Text::Checking));
            check_lan(ip);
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
                Update::Lan(ok) => {
                    let lang = language.get();
                    check.set_sensitive(true);
                    ip.set_sensitive(true);
                    lan_result.set_text(if ok {
                        lang.text(Text::Reachable)
                    } else {
                        lang.text(Text::Unreachable)
                    });
                    lan_result.set_visible(true);
                }
                Update::Message(text) => feedback(text),
                Update::TemporarySession => warning.set_visible(true),
                Update::SignedOut => {
                    tray_state.send_replace(TrayState::initial(language.get()));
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
                        render(&details, current, &tray_state, language.get());
                    }
                }
                Update::Report(index, status) => {
                    let mut data = statuses.borrow_mut();
                    let Some(previous) = data.get_mut(index) else {
                        continue;
                    };
                    if let Some(text) = status.notice(&previous.gcode_state, language.get()) {
                        let notice = gio::Notification::new(&printers.borrow()[index].name);
                        notice.set_body(Some(text));
                        app.send_notification(Some(&format!("printer-{index}")), &notice);
                    }
                    if index == select.selected() as usize {
                        render(&details, &status, &tray_state, language.get());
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

    fn find_menu(widget: &gtk::Widget) -> Option<gtk::MenuButton> {
        if let Some(menu) = widget.downcast_ref::<gtk::MenuButton>() {
            return Some(menu.clone());
        }
        let mut current = widget.first_child();
        while let Some(child) = current {
            if let Some(menu) = find_menu(&child) {
                return Some(menu);
            }
            current = child.next_sibling();
        }
        None
    }

    #[test]
    #[ignore = "Requires a graphical session"]
    fn simulated_session() {
        for args in [vec!["bambustatus"], vec!["bambustatus", "--minimized"]] {
            let app = gtk::Application::builder()
                .application_id("de.bambustatus.Monitor.Test")
                .flags(gio::ApplicationFlags::NON_UNIQUE)
                .build();
            let minimized = crate::startup_option(&app, Language::German);
            let expected = args.len() == 2;
            app.connect_activate(move |app| {
                assert_eq!(minimized.get(), expected);
                let (commands, _actions) = tokio::sync::mpsc::unbounded_channel();
                let (sender, updates) = tokio::sync::mpsc::unbounded_channel();
                let (tray_changes, mut current) = watch::channel(TrayState::initial(Language::German));
                let prefs = Startup {
                    minimized: minimized.get(),
                    settings: Settings { language: Some(Language::German), ..Settings::default() },
                    save: |_| Ok(()),
                };
                let checked = Rc::new(Cell::new(None));
                let requested_ip = checked.clone();
                open(app, prefs, commands, updates, tray_changes, move |ip| requested_ip.set(Some(ip)));
                let window = app.windows().pop().expect("window");
                let bar = window.titlebar().expect("header");
                let (_, height, _, _) = bar.measure(Vertical, 345);
                assert!(height <= 34, "Header height: {height} px");
                assert_eq!(window.is_visible(), !expected);
                let menu = find_menu(&bar).expect("window menu");
                let actions = menu.popover().and_then(|pop| pop.child()).expect("menu controls");
                let language_label = actions.first_child().and_downcast::<gtk::Label>().expect("language label");
                let picker = language_label.next_sibling().and_downcast::<gtk::DropDown>().expect("language");
                let ip = picker.next_sibling().and_then(|label| label.next_sibling()).and_downcast::<gtk::Entry>().expect("IP");
                let check = ip.next_sibling().and_downcast::<gtk::Button>().expect("check");
                let result = check.next_sibling().and_downcast::<gtk::Label>().expect("result");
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
                    assert_eq!(ip.text(), Settings::default().ip.to_string());
                    ip.set_text("printer:8883");
                    check.emit_clicked();
                    assert!(checked.get().is_none());
                    assert_eq!(result.text(), "Bitte eine gültige IP-Adresse eingeben.");
                    ip.set_text("192.168.1.50");
                    check.emit_clicked();
                    assert_eq!(checked.get(), "192.168.1.50".parse::<IpAddr>().ok());
                    sender.send(Update::Lan(true)).expect("mock LAN");
                    glib::timeout_future(std::time::Duration::from_millis(40)).await;
                    assert!(check.is_sensitive());
                    assert_eq!(result.text(), "Erreichbar");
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
                    for (index, title, printing, chamber, lang) in [
                        (1, "Language", "Printing", "Chamber", Language::English),
                        (3, "Langue", "Impression en cours", "Chambre", Language::French),
                        (4, "Lingua", "Stampa in corso", "Camera", Language::Italian),
                        (5, "Idioma", "Imprimiendo", "Cámara", Language::Spanish),
                        (2, "Sprache", "Druck läuft", "Kammer", Language::German),
                    ] {
                        picker.set_selected(index);
                        assert_eq!(language_label.text(), title);
                        assert_eq!(details.first_child().and_downcast::<gtk::Label>().expect("job state").text(), printing);
                        assert!(details.last_child().and_downcast::<gtk::Label>().expect("temperatures").text().contains(chamber));
                        assert_eq!(*current.borrow_and_update(), TrayState::for_printer(&status,lang));
                    }
                    picker.set_selected(0);
                    assert_eq!(*current.borrow_and_update(), TrayState::for_printer(&status, Language::system()));
                    picker.set_selected(2);
                    assert_eq!(*current.borrow_and_update(), TrayState::for_printer(&status, Language::German));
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
                        assert_eq!(*current.borrow_and_update(), TrayState::for_printer(&other, Language::German));
                        selector.set_selected(0);
                        assert_eq!(*current.borrow_and_update(), TrayState::for_printer(&status, Language::German));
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
                    assert_eq!(*current.borrow(), TrayState::initial(Language::German));
                    assert!(!details.is_visible());
                    sender.send(Update::Quit).expect("quit");
                });
            });
            assert_eq!(app.run_with_args(&args), glib::ExitCode::SUCCESS);
        }
    }
}
