use crate::i18n::Text;
use serde::Deserialize;
use serde_json::Value;

use crate::settings::Language;

#[derive(Clone, Deserialize, PartialEq)]
pub(crate) struct Printer {
    pub(crate) dev_id: String,
    pub(crate) name: String,
    #[serde(default)]
    pub(crate) online: bool,
}

/// H2S print error for a failed filament cut.
const CUT_FAILED: u64 = 0x07ff_8001;

const CUTTER_DISTANCE: u64 = 0x0700_4500_0002_0002;
const COMMAND_REJECTED: u64 = 0x0500_0500_0001_0007;

fn hms_code(alarm: &Value) -> Option<u64> {
    let attr = u32::try_from(alarm["attr"].as_u64()?).ok()?;
    let code = u32::try_from(alarm["code"].as_u64()?).ok()?;
    Some((u64::from(attr) << 32) | u64::from(code))
}

#[derive(Clone, Default, Deserialize, PartialEq)]
#[serde(default)]
pub(crate) struct Status {
    pub(crate) gcode_state: String,
    pub(crate) subtask_name: String,
    pub(crate) mc_percent: Option<u8>,
    mc_remaining_time: Option<u32>,
    nozzle_temper: Option<f64>,
    bed_temper: Option<f64>,
    chamber_temper: Option<f64>,
    layer_num: Option<u32>,
    total_layer_num: Option<u32>,
    stg_cur: Option<i32>,
    #[serde(skip)]
    pub(crate) local: bool,
    #[serde(skip)]
    print_error: Option<u64>,
    #[serde(skip)]
    alarms: Vec<u64>,
}

impl Status {
    /// Starts a fresh, independent snapshot for the local subscription.
    pub(crate) fn local_report() -> Self {
        Self {
            local: true,
            ..Self::default()
        }
    }

    /// Creates a placeholder from the cloud discovery response.
    pub(crate) fn initial(printer: &Printer) -> Self {
        let mut status = Self::default();
        if !printer.online {
            status.gcode_state = "OFFLINE".into();
        }
        status
    }

    /// Applies one partial print report and returns whether the display changed.
    pub(crate) fn apply(&mut self, report: &Value) -> bool {
        let Ok(delta) = Self::deserialize(report) else {
            return false;
        };
        // The chamber controller packs the target above the measured low 16 bits.
        let chamber = report
            .pointer("/device/ctc/info/temp")
            .and_then(Value::as_u64)
            .map(|packed| f64::from((packed & 0xffff) as u16));
        let mut updated = Self {
            gcode_state: if delta.gcode_state.is_empty() {
                self.gcode_state.clone()
            } else {
                delta.gcode_state
            },
            subtask_name: if report.get("subtask_name").is_some() {
                delta.subtask_name
            } else {
                self.subtask_name.clone()
            },
            local: self.local,
            print_error: report["print_error"].as_u64().or(self.print_error),
            alarms: report["hms"].as_array().map_or_else(
                || self.alarms.clone(),
                |items| items.iter().filter_map(hms_code).collect(),
            ),
            layer_num: delta.layer_num.or(self.layer_num),
            total_layer_num: delta.total_layer_num.or(self.total_layer_num),
            stg_cur: delta.stg_cur.or(self.stg_cur),
            mc_percent: delta.mc_percent.or(self.mc_percent),
            mc_remaining_time: delta.mc_remaining_time.or(self.mc_remaining_time),
            nozzle_temper: delta.nozzle_temper.or(self.nozzle_temper),
            bed_temper: delta.bed_temper.or(self.bed_temper),
            chamber_temper: chamber.or(delta.chamber_temper).or(self.chamber_temper),
        };
        if self.gcode_state == "PAUSE" && updated.gcode_state != "PAUSE" {
            if report.get("print_error").is_none() {
                updated.print_error = None;
            }
            if report.get("hms").is_none() {
                updated.alarms.clear();
            }
        }
        if matches!(
            updated.gcode_state.as_str(),
            "IDLE" | "FINISH" | "FAILED" | "OFFLINE"
        ) {
            updated.mc_remaining_time = None;
            updated.stg_cur = None;
            if updated.gcode_state != "FINISH" {
                updated.layer_num = None;
                updated.total_layer_num = None;
            }
        }
        if updated.gcode_state == "IDLE" {
            updated.mc_percent = None;
            updated.subtask_name.clear();
        }
        if updated == *self {
            return false;
        }
        *self = updated;
        true
    }

    /// Returns a localized printer state, retaining unknown firmware states.
    pub(crate) fn label(&self, lang: Language) -> &str {
        match self.gcode_state.as_str() {
            "RUNNING" => lang.text(Text::Printing),
            "FINISH" => lang.text(Text::Complete),
            "FAILED" => lang.text(Text::Failed),
            "PAUSE" => lang.text(Text::Paused),
            "IDLE" => lang.text(Text::Ready),
            "OFFLINE" => lang.text(Text::Offline),
            "INIT" | "PREPARE" | "SLICING" => lang.text(Text::Preparing),
            "" => lang.text(Text::Waiting),
            other => other,
        }
    }

    /// Formats remaining minutes, suppressing stale estimates after a job ends.
    pub(crate) fn remaining(&self) -> Option<String> {
        match self.gcode_state.as_str() {
            "RUNNING" | "PAUSE" | "PREPARE" => self
                .mc_remaining_time
                .map(|m| format!("{} h {:02} min", m / 60, m % 60)),
            _ => None,
        }
    }

    /// Lists reported print and HMS codes, with localized H2S descriptions where known.
    pub(crate) fn errors(&self, lang: Language) -> String {
        let mut lines = Vec::new();
        if let Some(error) = self.print_error.filter(|code| *code != 0) {
            let text = if error == CUT_FAILED {
                Text::CutFailed
            } else {
                Text::PrinterError
            };
            lines.push(format!("{} · {error:08X}", lang.text(text)));
        }
        for &alarm in &self.alarms {
            let code = format!(
                "{:04X}-{:04X}-{:04X}-{:04X}",
                alarm >> 48,
                (alarm >> 32) & 0xffff,
                (alarm >> 16) & 0xffff,
                alarm & 0xffff
            );
            let text = match alarm {
                CUTTER_DISTANCE => Text::CutterTravel,
                COMMAND_REJECTED => Text::Rejected,
                _ => Text::PrinterError,
            };
            lines.push(format!("{}\nHMS {code}", lang.text(text)));
        }
        lines.join("\n")
    }

    /// Formats available layer counts, local completion time and firmware stage.
    pub(crate) fn details(&self, lang: Language) -> String {
        let mut parts = Vec::new();
        if let (Some(layer), Some(total)) = (self.layer_num, self.total_layer_num)
            && total > 0
        {
            parts.push(format!("{} {layer}/{total}", lang.text(Text::Layer)));
        }
        if let Some(minutes) = self.mc_remaining_time
            && matches!(self.gcode_state.as_str(), "RUNNING" | "PREPARE")
            && let Ok(now) = gtk::glib::DateTime::now_local()
            && let Ok(minutes) = i32::try_from(minutes)
            && let Ok(end) = now.add_minutes(minutes)
            && let Ok(time) = end.format(if now.day_of_year() == end.day_of_year() {
                "%H:%M"
            } else {
                "%d.%m. %H:%M"
            })
        {
            parts.push(format!("{} {time}", lang.text(Text::FinishTime)));
        }
        if let Some(stage) = self.stg_cur.filter(|s| *s > 0 && *s != 255) {
            let key = match stage {
                1 => Text::Level,
                2 => Text::HeatBed,
                3 | 8 | 12 | 18 | 19 => Text::Calibrate,
                4 => Text::ChangeFilament,
                5 | 16 => Text::Paused,
                6 => Text::NoFilament,
                9 => Text::Scanning,
                10 => Text::FirstLayer,
                13 => Text::Homing,
                7 => Text::Heat,
                14 => Text::Clean,
                _ => Text::Phase,
            };
            if matches!(key, Text::Phase) {
                parts.push(format!("{} {stage}", lang.text(key)));
            } else {
                parts.push(lang.text(key).to_owned());
            }
        }
        parts.join("  ·  ")
    }

    /// Keeps each sensor name, reading and unit together when the panel wraps.
    pub(crate) fn temperatures(&self, lang: Language) -> String {
        let temp = |v: Option<f64>| v.map_or_else(|| "–".into(), |n| format!("{n:.0}\u{202f}°C"));
        format!(
            "{}\u{a0}{} · {}\u{a0}{} · {}\u{a0}{}",
            lang.text(Text::Nozzle),
            temp(self.nozzle_temper),
            lang.text(Text::Bed),
            temp(self.bed_temper),
            lang.text(Text::Chamber),
            temp(self.chamber_temper)
        )
    }

    /// Returns a desktop notification only on a relevant state transition.
    pub(crate) fn notice(&self, previous: &str, lang: Language) -> Option<&str> {
        if previous.is_empty() || previous == "OFFLINE" || previous == self.gcode_state {
            return None;
        }
        match self.gcode_state.as_str() {
            "FINISH" | "FAILED" | "PAUSE" => Some(self.label(lang)),
            "RUNNING" if previous != "PAUSE" => Some(lang.text(Text::Started)),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn live_h2s_errors_survive_partial_updates_and_clear_when_printing() {
        let mut status = Status::default();
        status.apply(&json!({"gcode_state":"PAUSE","print_error":0x07ff8001,"hms":[{"attr":117458176,"code":131074},{"attr":83887360,"code":65543}]}));
        status.apply(&json!({"mc_percent":42}));
        let message = status.errors(Language::German);
        for part in [
            "07FF8001",
            "Schneidweg",
            "0700-4500-0002-0002",
            "MQTT",
            "0500-0500-0001-0007",
        ] {
            assert!(message.contains(part), "{part}");
        }
        status.apply(&json!({"gcode_state":"RUNNING"}));
        assert!(status.errors(Language::German).is_empty());
        status.apply(&json!({"print_error":27,"hms":[{"attr":1,"code":2}]}));
        assert!(
            status
                .errors(Language::English)
                .contains("0000-0001-0000-0002")
        );
        status.apply(&json!({"print_error":0,"hms":[]}));
        assert!(status.errors(Language::English).is_empty());
    }

    #[test]
    fn layers_and_phase_survive_partial_reports_and_clear_on_idle() {
        let mut status = Status::default();
        status.apply(&json!({"gcode_state":"RUNNING","layer_num":12,"total_layer_num":42,"mc_remaining_time":20,"stg_cur":7}));
        status.apply(&json!({"nozzle_temper":180}));
        let details = status.details(Language::English);
        assert!(
            details.contains("Layer 12/42")
                && details.contains("End ")
                && details.contains("Heating nozzle")
        );
        assert!(status.details(Language::German).contains("Schicht 12/42"));
        status.apply(&json!({"gcode_state":"IDLE"}));
        assert!(status.details(Language::English).is_empty());
    }

    #[test]
    fn english_job_labels_and_readings() {
        let mut status = Status::default();
        status.apply(&json!({"gcode_state":"RUNNING","chamber_temper":35}));
        assert_eq!(status.label(Language::English), "Printing");
        assert_eq!(
            status.notice("IDLE", Language::English),
            Some("Print started")
        );
        assert_eq!(
            status.temperatures(Language::English),
            "Nozzle\u{a0}– · Bed\u{a0}– · Chamber\u{a0}35\u{202f}°C"
        );
    }

    #[test]
    fn partial_reports_preserve_values() {
        let mut status = Status::default();
        assert!(
            status.apply(&json!({"gcode_state":"RUNNING","mc_remaining_time":125,"bed_temper":60}))
        );
        assert!(status.apply(&json!({"nozzle_temper":214.9})));
        assert!(!status.apply(&json!({"command":"push_status"})));
        assert!(!status.apply(&json!({"mc_percent":{}})));
        assert_eq!(
            status.temperatures(Language::German),
            "Düse\u{a0}215\u{202f}°C · Bett\u{a0}60\u{202f}°C · Kammer\u{a0}–"
        );
        assert_eq!(status.remaining().as_deref(), Some("2 h 05 min"));
    }

    #[test]
    fn chamber_reports_keep_the_measured_temperature_across_deltas() {
        let mut status = Status::default();
        assert!(status.apply(&json!({"chamber_temper":34.8})));
        assert!(status.apply(&json!({"nozzle_temper":215})));
        assert!(
            status
                .temperatures(Language::German)
                .ends_with("Kammer\u{a0}35\u{202f}°C")
        );
        let packed = (65_u32 << 16) | 39;
        assert!(
            status.apply(&json!({"device":{"ctc":{"info":{"temp":packed}}},"chamber_temper":0}))
        );
        assert!(
            status
                .temperatures(Language::German)
                .ends_with("Kammer\u{a0}39\u{202f}°C")
        );
    }

    #[test]
    fn offline_and_idle_do_not_display_previous_jobs() {
        let printer = Printer {
            dev_id: "A".into(),
            name: "P1S".into(),
            online: false,
        };
        let mut status = Status::initial(&printer);
        assert_eq!(status.label(Language::German), "Offline");
        assert!(
            status.apply(&json!({"gcode_state":"RUNNING","subtask_name":"part","mc_percent":15}))
        );
        assert_eq!(status.notice("OFFLINE", Language::German), None);
        assert!(status.apply(&json!({"gcode_state":"IDLE"})));
        assert!(status.subtask_name.is_empty());
        assert_eq!(status.mc_percent, None);
        assert!(!status.apply(&json!({"mc_percent":15})));
    }

    #[test]
    fn notify_once_and_hide_old_time() {
        let status: Status =
            serde_json::from_value(json!({"gcode_state":"FINISH","mc_remaining_time":9}))
                .expect("state");
        assert_eq!(status.notice("", Language::German), None);
        assert_eq!(
            status.notice("RUNNING", Language::German),
            Some("Druck fertig")
        );
        assert_eq!(status.notice("FINISH", Language::German), None);
        assert_eq!(status.remaining(), None);
        assert_eq!(
            Status::default().temperatures(Language::German),
            "Düse\u{a0}– · Bett\u{a0}– · Kammer\u{a0}–"
        );
    }
}
