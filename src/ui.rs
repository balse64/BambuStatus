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
    let errors = status.errors(lang);
    if !errors.is_empty() {
        let line = label(&errors, "warning");
        line.set_selectable(true);
        line.set_wrap(true);
        line.set_max_width_chars(38);
        line.set_ellipsize(gtk::pango::EllipsizeMode::None);
        panel.append(&line);
    }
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
    let more = status.details(lang);
    if !more.is_empty() {
        let line = label(&more, "body");
        line.set_wrap(true);
        line.set_ellipsize(gtk::pango::EllipsizeMode::None);
        line.set_max_width_chars(40);
        panel.append(&line);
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
    let access = Rc::new(RefCell::new(None::<crate::lan::Access>));
    let (camera, translate_camera) = crate::camera::preview(access.clone());
    let compact_size = Cell::new(None);
    let monitor = window.downgrade();
    camera.connect_expanded_notify(move |expander| {
        let Some(window) = monitor.upgrade() else {
            return;
        };
        if expander.is_expanded() {
            compact_size.set(Some(window.default_size()));
        } else if let Some((width, height)) = compact_size.take() {
            window.set_default_size(width, height);
        }
    });
    root.append(&camera);
    root.append(&message);
    let source = label("", "body");
    root.append(&source);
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
    lan_result.set_wrap(true);
    lan_result.set_max_width_chars(32);
    lan_result.set_ellipsize(gtk::pango::EllipsizeMode::None);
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
    let printers = Rc::new(RefCell::new(Vec::<crate::status::Printer>::new()));
    let code = gtk::PasswordEntry::builder().show_peek_icon(true).build();
    let pair = gtk::Button::new();
    let forget = gtk::Button::new();
    actions.append(&code);
    actions.append(&pair);
    actions.append(&forget);
    code.connect_activate(glib::clone!(
        #[weak]
        pair,
        move |_| pair.emit_clicked()
    ));
    pair.connect_clicked({
        let printers = printers.clone();
        let select = select.clone();
        let field = ip.clone();
        let password = code.clone();
        let commands = commands.clone();
        let result = lan_result.clone();
        let language = language.clone();
        let preferences = preferences.clone();
        let save = save.clone();
        move |_| {
            let lang = language.get();
            result.set_visible(true);
            let Ok(ip) = field.text().trim().parse::<IpAddr>() else {
                result.set_text(lang.text(Text::InvalidIp));
                return;
            };
            let Some(device) = printers.borrow().get(select.selected() as usize).cloned() else {
                result.set_text(lang.text(Text::Waiting));
                return;
            };
            let value = password.text();
            if value.trim().is_empty() {
                result.set_text(lang.text(Text::Access));
                return;
            }
            save(Settings {
                ip,
                ..preferences.get()
            });
            result.set_text(lang.text(Text::Checking));
            let _ = commands.send(Action::Pair(ip, device, value.trim().into()));
            password.set_text("");
        }
    });
    let reset = commands.clone();
    forget.connect_clicked(move |_| {
        let _ = reset.send(Action::Disable);
    });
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
    let refresh = {
        let access = access.clone();
        let printers = printers.clone();
        let select = select.clone();
        let camera = camera.clone();
        let source = source.clone();
        let statuses = statuses.clone();
        let language = language.clone();
        let message = message.clone();
        let last = last.clone();
        move || {
            let index = select.selected() as usize;
            let paired = access.borrow().as_ref().is_some_and(|a| {
                printers
                    .borrow()
                    .get(index)
                    .is_some_and(|p| p.dev_id == a.printer.dev_id)
            });
            if !paired {
                camera.set_expanded(false);
            }
            camera.set_visible(paired);
            let connected = matches!(last.get(), Message::Text(Text::Connected));
            let data = statuses.borrow();
            let current = data.get(index);

            let active = r##"<span foreground="#27ae60">●</span>"##;
            let inactive = r##"<span alpha="55%">○</span>"##;
            let via_lan = current.is_some_and(|s| s.local);
            message.set_visible(!connected && !via_lan);
            let via_cloud = connected
                && current.is_some_and(|s| {
                    !s.local && !s.gcode_state.is_empty() && s.gcode_state != "OFFLINE"
                });
            let indicator = |used| if used { active } else { inactive };
            let mut line = format!(
                "{} LAN     {} Cloud",
                indicator(via_lan),
                indicator(via_cloud)
            );
            if connected && !via_cloud && !via_lan && current.is_some() {
                line.push_str("   ");
                line.push_str(&glib::markup_escape_text(
                    language.get().text(Text::Waiting),
                ));
            }
            source.set_markup(&line);
        }
    };
    let on_selection = refresh.clone();
    select.connect_selected_notify(move |_| on_selection());
    let localize = {
        let refresh = refresh.clone();
        let details = details.clone();
        let select = select.clone();
        let statuses = statuses.clone();
        let tray_state = tray_state.clone();
        let message = message.clone();
        let warning = warning.clone();
        let check = check.clone();
        move |lang: Language| {
            translate_login(lang);
            translate_camera(lang);
            code.set_placeholder_text(Some(lang.text(Text::Access)));
            pair.set_label(lang.text(Text::Pair));
            forget.set_label(lang.text(Text::Disable));
            refresh();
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
        let mut cloud = Vec::<Status>::new();
        let mut local = None::<(String, Status)>;
        while let Some(update) = updates.recv().await {
            let update = match update {
                Update::Local(id, report) => {
                    local = report.map(|status| (id.clone(), status));
                    let index = printers.borrow().iter().position(|p| p.dev_id == id);
                    let Some(index) = index else { continue };
                    let Some(status) = local
                        .as_ref()
                        .map(|(_, status)| status.clone())
                        .or_else(|| cloud.get(index).cloned())
                    else {
                        continue;
                    };
                    Update::Report(index, status)
                }
                Update::Report(index, status) => {
                    if let Some(slot) = cloud.get_mut(index) {
                        *slot = status.clone();
                    }
                    if statuses.borrow().get(index).is_some_and(|s| s.local) {
                        continue;
                    }
                    Update::Report(index, status)
                }
                other => other,
            };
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
                Update::Local(..) => unreachable!(),
                Update::Pairing(key) => {
                    lan_result.set_visible(true);
                    lan_result.set_text(language.get().text(key));
                }
                Update::Camera(config) => {
                    camera.set_expanded(false);
                    if let Some(a) = &config {
                        lan_result.set_visible(true);
                        lan_result.set_text(language.get().text(Text::Local));
                        if printers.borrow().is_empty() {
                            let model = gtk::StringList::new(&[&a.printer.name]);
                            *printers.borrow_mut() = vec![a.printer.clone()];
                            *statuses.borrow_mut() = vec![Status::default()];
                            cloud = vec![Status::default()];
                            select.set_model(Some(&model));
                            select.set_selected(0);
                            select.set_visible(true);
                            form.set_visible(false);
                            details.set_visible(true);
                        }
                    } else {
                        lan_result.set_visible(false);
                    }
                    access.replace(config);
                }
                Update::Message(text) => feedback(text),
                Update::TemporarySession => warning.set_visible(true),
                Update::CloudExpired if local.is_some() => {
                    form.set_visible(true);
                    cloud.fill(Status::default());
                }
                Update::CloudExpired | Update::SignedOut => {
                    tray_state.send_replace(TrayState::initial(language.get()));
                    warning.set_visible(false);
                    printers.borrow_mut().clear();
                    cloud.clear();
                    local = None;
                    access.take();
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
                        cloud = devices.iter().map(Status::initial).collect();
                        let mut display = cloud.clone();
                        if let Some((id, status)) = &local
                            && let Some(index) = devices.iter().position(|d| d.dev_id == *id)
                        {
                            display[index] = status.clone();
                        }
                        *statuses.borrow_mut() = display;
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
            refresh();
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
                let (commands, _commands_rx) = tokio::sync::mpsc::unbounded_channel();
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
                    sender.send(Update::Message(Message::Text(Text::Connected))).expect("cloud connected");
                    let mut status = Status::default();
                    status.apply(
                        &json!({"gcode_state":"RUNNING","mc_percent":37,"mc_remaining_time":80,"chamber_temper":36}),
                    );
                    sender.send(Update::Report(0, status.clone())).expect("report");
                    glib::timeout_future(std::time::Duration::from_millis(100)).await;
                    assert!(!form.is_visible());
                    assert_eq!(current.borrow_and_update().remaining.as_deref(), Some("1 h 20 min"));
                    assert!(details.last_child().and_downcast::<gtk::Label>().expect("temperatures").text().contains("Kammer\u{a0}36\u{202f}°C"));
                    let mut sample = Status::default();
                    sample.apply(&json!({"nozzle_temper":140,"bed_temper":55,"chamber_temper":30}));
                    let temperatures = details.last_child().and_downcast::<gtk::Label>().expect("temperatures");
                    let layout = temperatures.create_pango_layout(Some(&sample.temperatures(Language::English)));
                    layout.set_width((345 - 32) * gtk::pango::SCALE);
                    assert_eq!(layout.line_count(), 1, "temperature row at compact width");
                    let camera = details.next_sibling().and_downcast::<gtk::Expander>().expect("camera");
                    let source = camera.next_sibling().and_then(|line|line.next_sibling())
                        .and_downcast::<gtk::Label>().expect("source");
                    assert!(source.is_visible());
                    assert_eq!(source.text(), "○ LAN     ● Cloud");
                    camera.set_visible(true);
                    glib::timeout_future(std::time::Duration::from_millis(100)).await;
                    let compact = (window.width(), window.height());
                    camera.set_expanded(true);
                    glib::timeout_future(std::time::Duration::from_millis(200)).await;
                    let picture = camera.child().and_then(|panel| panel.first_child())
                        .and_downcast::<gtk::Picture>().expect("preview");
                    let pixels = glib::Bytes::from_owned(vec![0u8; 720 * 405 * 3]);
                    let frame = gtk::gdk::MemoryTexture::new(
                        720, 405, gtk::gdk::MemoryFormat::R8g8b8, &pixels, 720 * 3,
                    );
                    picture.set_paintable(Some(&frame));
                    glib::timeout_future(std::time::Duration::from_millis(100)).await;
                    assert!(picture.width() >= 720 && picture.height() >= 405);
                    assert!(window.width() > compact.0 && window.height() >= compact.1 + 250);
                    camera.set_expanded(false);
                    glib::timeout_future(std::time::Duration::from_millis(200)).await;
                    assert_eq!((window.width(), window.height()), compact);
                    camera.set_visible(false);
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
                    let mut local=status.clone();
                    local.local=true;
                    local.apply(&json!({"mc_remaining_time":60}));
                    sender.send(Update::Local("P1S".into(),Some(local))).expect("LAN");
                    status.apply(&json!({"mc_remaining_time":78}));
                    sender.send(Update::Report(0,status.clone())).expect("cloud cache");
                    glib::timeout_future(std::time::Duration::from_millis(50)).await;
                    assert_eq!(current.borrow_and_update().remaining.as_deref(),Some("1 h 00 min"));
                    assert_eq!(source.text(), "● LAN     ○ Cloud");
                    sender.send(Update::Local("P1S".into(),None)).expect("fallback");
                    glib::timeout_future(std::time::Duration::from_millis(50)).await;
                    assert_eq!(current.borrow_and_update().remaining.as_deref(),Some("1 h 18 min"));
                    assert_eq!(source.text(), "○ LAN     ● Cloud");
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
