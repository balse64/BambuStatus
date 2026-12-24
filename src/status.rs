use serde::Deserialize;
use serde_json::Value;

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
        };
        if updated.gcode_state == "IDLE" {
            updated.mc_percent = None;
            updated.subtask_name.clear();
            updated.mc_remaining_time = None;
        }
        if updated == *self {
            return false;
        }
        *self = updated;
        true
    }

    /// Returns a localized printer state, retaining unknown firmware states.
    pub(crate) fn label(&self) -> &str {
        match self.gcode_state.as_str() {
            "RUNNING" => "Druck läuft",
            "FINISH" => "Druck fertig",
            "FAILED" => "Druck fehlgeschlagen",
            "PAUSE" => "Pausiert",
            "IDLE" => "Bereit",
            "OFFLINE" => "Offline",
            "INIT" | "PREPARE" | "SLICING" => "Vorbereitung",
            "" => "Warte auf Status …",
            other => other,
        }
    }

    /// Formats remaining minutes, suppressing stale estimates after a job ends.
    pub(crate) fn remaining(&self) -> String {
        match (self.gcode_state.as_str(), self.mc_remaining_time) {
            ("RUNNING" | "PAUSE" | "PREPARE", Some(m)) => format!("{} h {:02} min", m / 60, m % 60),
            _ => "–".into(),
        }
    }

    /// Returns measured nozzle and bed temperatures in Celsius.
    pub(crate) fn temperatures(&self) -> String {
        let temp = |v: Option<f64>| v.map_or_else(|| "–".into(), |n| format!("{n:.0} °C"));
        format!(
            "Düse  {}     ·     Bett  {}",
            temp(self.nozzle_temper),
            temp(self.bed_temper)
        )
    }

    /// Returns a desktop notification only on a relevant state transition.
    pub(crate) fn notice(&self, previous: &str) -> Option<&str> {
        if previous.is_empty() || previous == "OFFLINE" || previous == self.gcode_state {
            return None;
        }
        match self.gcode_state.as_str() {
            "FINISH" | "FAILED" | "PAUSE" => Some(self.label()),
            "RUNNING" if previous != "PAUSE" => Some("Druck gestartet"),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn partial_reports_preserve_values() {
        let mut status = Status::default();
        assert!(
            status.apply(&json!({"gcode_state":"RUNNING","mc_remaining_time":125,"bed_temper":60}))
        );
        assert!(status.apply(&json!({"nozzle_temper":214.9})));
        assert!(!status.apply(&json!({"command":"push_status"})));
        assert!(!status.apply(&json!({"mc_percent":{}})));
        assert_eq!(status.temperatures(), "Düse  215 °C     ·     Bett  60 °C");
        assert_eq!(status.remaining(), "2 h 05 min");
    }

    #[test]
    fn offline_and_idle_do_not_display_previous_jobs() {
        let printer = Printer {
            dev_id: "A".into(),
            name: "P1S".into(),
            online: false,
        };
        let mut status = Status::initial(&printer);
        assert_eq!(status.label(), "Offline");
        assert!(
            status.apply(&json!({"gcode_state":"RUNNING","subtask_name":"part","mc_percent":15}))
        );
        assert_eq!(status.notice("OFFLINE"), None);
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
        assert_eq!(status.notice(""), None);
        assert_eq!(status.notice("RUNNING"), Some("Druck fertig"));
        assert_eq!(status.notice("FINISH"), None);
        assert_eq!(status.remaining(), "–");
        assert_eq!(
            Status::default().temperatures(),
            "Düse  –     ·     Bett  –"
        );
    }
}
