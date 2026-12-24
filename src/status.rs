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
}

impl Status {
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
            mc_percent: delta.mc_percent.or(self.mc_percent),
            mc_remaining_time: delta.mc_remaining_time.or(self.mc_remaining_time),
            nozzle_temper: delta.nozzle_temper.or(self.nozzle_temper),
            bed_temper: delta.bed_temper.or(self.bed_temper),
            chamber_temper: chamber.or(delta.chamber_temper).or(self.chamber_temper),
        };
        if matches!(
            updated.gcode_state.as_str(),
            "IDLE" | "FINISH" | "FAILED" | "OFFLINE"
        ) {
            updated.mc_remaining_time = None;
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

    /// Returns measured nozzle, bed and chamber temperatures in Celsius.
    pub(crate) fn temperatures(&self, lang: Language) -> String {
        let temp = |v: Option<f64>| v.map_or_else(|| "–".into(), |n| format!("{n:.0} °C"));
        format!(
            "{} {}   ·   {} {}   ·   {} {}",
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
            "Nozzle –   ·   Bed –   ·   Chamber 35 °C"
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
            "Düse 215 °C   ·   Bett 60 °C   ·   Kammer –"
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
                .ends_with("Kammer 35 °C")
        );
        let packed = (65_u32 << 16) | 39;
        assert!(
            status.apply(&json!({"device":{"ctc":{"info":{"temp":packed}}},"chamber_temper":0}))
        );
        assert!(
            status
                .temperatures(Language::German)
                .ends_with("Kammer 39 °C")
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
            "Düse –   ·   Bett –   ·   Kammer –"
        );
    }
}
