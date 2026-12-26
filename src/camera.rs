use std::{cell::RefCell, rc::Rc, time::Duration};

use anyhow::{Context, Result};
use gstreamer::{self as gst, prelude::*};
use gstreamer_app::{AppSink, AppSinkCallbacks};
use gtk::{gio, glib, prelude::*};
use secrecy::ExposeSecret;

use crate::{i18n::Text, lan::Access, settings::Language};

struct Stream {
    pipeline: gst::Pipeline,
    timer: Option<glib::SourceId>,
}

impl Drop for Stream {
    fn drop(&mut self) {
        if let Some(timer) = self.timer.take() {
            timer.remove();
        }
        let _ = self.pipeline.set_state(gst::State::Null);
    }
}

fn start(access: &Access, picture: &gtk::Picture, hint: &gtk::Label) -> Result<Stream> {
    gst::init()?;
    let pipeline = gst::parse::launch(
        "rtspsrc name=source protocols=tcp latency=200 tcp-timeout=5000000 \
         ! rtph264depay ! h264parse ! avdec_h264 ! videoconvert ! videoscale \
         ! video/x-raw,format=RGB,width=720,height=405 \
         ! appsink name=frames sync=false max-buffers=1 drop=true",
    )?
    .downcast::<gst::Pipeline>()
    .map_err(|_| anyhow::anyhow!("Camera pipeline"))?;
    let source = pipeline.by_name("source").context("RTSP")?;
    let pin = access.pin.clone();
    source.connect("accept-certificate", false, move |args| {
        let valid = args[2]
            .get::<gio::TlsCertificate>()
            .ok()
            .and_then(|cert| cert.certificate())
            .is_some_and(|cert| openssl::sha::sha256(&cert) == pin.as_slice());
        Some(valid.to_value())
    });
    source.set_property(
        "location",
        format!(
            "rtsps://{}/streaming/live/1",
            std::net::SocketAddr::new(access.ip, 322)
        ),
    );
    source.set_property("user-id", "bblp");
    source.set_property("user-pw", access.code.expose_secret());
    let sink = pipeline
        .by_name("frames")
        .and_downcast::<AppSink>()
        .context("Camera sink")?;
    let (sender, mut frames) = tokio::sync::watch::channel(None);
    sink.set_callbacks(
        AppSinkCallbacks::builder()
            .new_sample(move |sink| {
                let sample = sink.pull_sample().map_err(|_| gst::FlowError::Eos)?;
                let map = sample
                    .buffer()
                    .ok_or(gst::FlowError::Error)?
                    .map_readable()
                    .map_err(|_| gst::FlowError::Error)?;
                sender.send_replace(Some(glib::Bytes::from_owned(map.as_slice().to_vec())));
                Ok(gst::FlowSuccess::Ok)
            })
            .build(),
    );
    let bus = pipeline.bus().context("Camera bus")?;
    pipeline.set_state(gst::State::Playing)?;
    let picture = picture.clone();
    let hint = hint.clone();
    let timer = glib::timeout_add_local(Duration::from_millis(66), move || {
        if frames.has_changed().unwrap_or(false)
            && let Some(data) = frames.borrow_and_update().as_ref()
        {
            let image = gtk::gdk::MemoryTexture::new(
                720,
                405,
                gtk::gdk::MemoryFormat::R8g8b8,
                data,
                720 * 3,
            );
            picture.set_paintable(Some(&image));
            hint.set_visible(false);
        }
        while let Some(event) = bus.pop() {
            if matches!(
                event.view(),
                gst::MessageView::Error(_) | gst::MessageView::Eos(_)
            ) {
                picture.set_paintable(None::<&gtk::gdk::Paintable>);
                hint.set_visible(true);
            }
        }
        glib::ControlFlow::Continue
    });
    Ok(Stream {
        pipeline,
        timer: Some(timer),
    })
}

/// Builds an inline preview. Mapping opens the stream and hiding it releases the camera.
pub(crate) fn preview(access: Rc<RefCell<Option<Access>>>) -> (gtk::Expander, impl Fn(Language)) {
    let camera = gtk::Expander::new(None);
    camera.set_visible(false);
    let content = gtk::Box::new(gtk::Orientation::Vertical, 4);
    let picture = gtk::Picture::new();
    picture.set_size_request(720, 405);
    let hint = gtk::Label::new(None);
    hint.set_wrap(true);
    hint.set_max_width_chars(36);
    content.append(&picture);
    content.append(&hint);
    camera.set_child(Some(&content));
    let stream = Rc::new(RefCell::new(None));
    let active = stream.clone();
    let error = hint.clone();
    picture.connect_map(move |widget| {
        if let Some(config) = access.borrow().as_ref() {
            error.set_visible(true);
            active.replace(start(config, widget, &error).ok());
        }
    });
    picture.connect_unmap(move |widget| {
        stream.take();
        widget.set_paintable(None::<&gtk::gdk::Paintable>);
    });
    let expander = camera.clone();
    (camera, move |lang: Language| {
        expander.set_label(Some(lang.text(Text::Camera)));
        hint.set_text(lang.text(Text::Liveview));
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn preview_pipeline_links_with_mock_video() {
        use super::*;
        gst::init().expect("GStreamer");
        let test = gst::parse::launch(
            "videotestsrc num-buffers=1 ! videoconvert ! videoscale \
             ! video/x-raw,format=RGB,width=720,height=405 ! fakesink",
        )
        .expect("pipeline");
        test.set_state(gst::State::Playing).expect("play");
        let event = test.bus().expect("bus").timed_pop_filtered(
            gst::ClockTime::from_seconds(3),
            &[gst::MessageType::Eos, gst::MessageType::Error],
        );
        test.set_state(gst::State::Null).expect("stop");
        assert!(event.is_some_and(|msg| msg.type_() == gst::MessageType::Eos));
    }
}
