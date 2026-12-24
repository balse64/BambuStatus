mod cloud;
mod status;
mod tray;
mod ui;

use std::{cell::Cell, rc::Rc, time::Duration};

use anyhow::{Context, Result};
use gtk::{glib, prelude::*};
use tokio::sync::{mpsc, watch};

const APP_ID: &str = "de.bambustatus.Monitor";

/// Registers the tray launch option and returns its value after local option parsing.
fn startup_option(app: &gtk::Application) -> Rc<Cell<bool>> {
    app.add_main_option(
        "minimized",
        b'm'.into(),
        glib::OptionFlags::NONE,
        glib::OptionArg::None,
        "Minimiert im Systembereich starten",
        None,
    );
    let minimized = Rc::new(Cell::new(false));
    let flag = minimized.clone();
    app.connect_handle_local_options(move |_, options| {
        flag.set(options.contains("minimized"));
        std::ops::ControlFlow::Continue(())
    });
    minimized
}

fn main() -> Result<()> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .context("Hintergrunddienst starten")?;
    let http = reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .redirect(reqwest::redirect::Policy::none())
        .user_agent("BambuStatus/0.1 (Linux)")
        .build()
        .context("HTTPS initialisieren")?;
    let app = gtk::Application::builder().application_id(APP_ID).build();
    let minimized = startup_option(&app);
    let (tx, rx) = mpsc::unbounded_channel();
    let (commands, actions) = mpsc::unbounded_channel();
    let (tray_state, changes) = watch::channel(tray::TrayState::default());
    let lan_sender = tx.clone();
    let worker = runtime.handle().clone();
    let updates = std::cell::RefCell::new(Some(rx));
    app.connect_activate(move |app| {
        if let Some(receiver) = updates.take() {
            let sender = lan_sender.clone();
            let handle = worker.clone();
            ui::open(
                app,
                minimized.get(),
                commands.clone(),
                receiver,
                tray_state.clone(),
                move || {
                    handle.spawn(cloud::check_lan(sender.clone()));
                },
            );
        } else if let Some(window) = app.windows().first() {
            window.present();
        }
    });
    std::thread::spawn(move || {
        runtime.block_on(async move {
            tokio::spawn(tray::run(tx.clone(), changes));
            cloud::run(http, actions, tx).await;
        })
    });
    let _ = app.run();
    Ok(())
}
