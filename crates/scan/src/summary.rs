//! The short human-readable summary printed on stdout. The JSON report is the full record.

use crate::report::Report;

fn kmh(v: &serde_json::Value, key: &str) -> String {
    v.get(key)
        .and_then(serde_json::Value::as_f64)
        .map_or_else(|| "?".to_owned(), |x| format!("{x:.2}"))
}

fn pct(v: &serde_json::Value, key: &str) -> String {
    v.get(key)
        .and_then(serde_json::Value::as_f64)
        .map_or_else(|| "?".to_owned(), |x| format!("{x:.1}"))
}

fn set_bits(v: &serde_json::Value) -> String {
    let names: Vec<&str> = v
        .get("bits")
        .and_then(serde_json::Value::as_array)
        .map(|bits| {
            bits.iter()
                .filter(|b| b.get("set").and_then(serde_json::Value::as_bool) == Some(true))
                .filter_map(|b| b.get("name").and_then(serde_json::Value::as_str))
                .collect()
        })
        .unwrap_or_default();
    let raw = v
        .get("raw")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("?");
    if names.is_empty() {
        format!("{raw} (none)")
    } else {
        format!("{raw} ({})", names.join(", "))
    }
}

/// Renders the summary.
#[must_use]
pub fn render(report: &Report, path: Option<&str>) -> String {
    Summary { report, path }.to_string()
}

/// The summary of `report`, with the report file `path` if it was written.
struct Summary<'a> {
    report: &'a Report,
    path: Option<&'a str>,
}

impl std::fmt::Display for Summary<'_> {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let Self { report, path } = *self;
        let source = match &report.simulator_profile {
            Some(p) => format!("simulator {p}"),
            None => report.source.to_owned(),
        };
        writeln!(
            out,
            "{} {} ({source}, {})",
            report.tool.name, report.tool.version, report.mode
        )?;
        writeln!(out, "Devices seen: {}", report.scan.devices.len())?;
        for d in &report.scan.devices {
            let mut flags = Vec::new();
            if d.flags.ftms {
                flags.push("FTMS");
            }
            if d.flags.rsc {
                flags.push("RSC");
            }
            if d.flags.heart_rate {
                flags.push("HR");
            }
            writeln!(
                out,
                "  {:<32} {:<20} rssi {:>4}  [{}]",
                d.name.as_deref().unwrap_or("(no name)"),
                d.address,
                d.rssi.map_or_else(|| "n/a".to_owned(), |r| r.to_string()),
                flags.join(" ")
            )?;
        }
        if let Some(d) = &report.selected_device {
            writeln!(
                out,
                "Inspected: {} {}",
                d.name.as_deref().unwrap_or("(no name)"),
                d.address
            )?;
        }
        if let Some(g) = &report.gatt {
            let chars: usize = g.services.iter().map(|s| s.characteristics.len()).sum();
            writeln!(
                out,
                "GATT: {} services, {chars} characteristics, {} read",
                g.services.len(),
                report.reads.len()
            )?;
        }
        for r in &report.reads {
            if let Some(t) = &r.text {
                writeln!(
                    out,
                    "  {}: {t}",
                    r.characteristic.name.unwrap_or(&r.characteristic.uuid)
                )?;
            }
        }
        let f = &report.ftms;
        if let Some(v) = f.feature.as_ref().and_then(|v| v.decoded.as_ref()) {
            writeln!(
                out,
                "Machine features: {}",
                set_bits(&v["fitness_machine_features"])
            )?;
            writeln!(
                out,
                "Target setting:   {}",
                set_bits(&v["target_setting_features"])
            )?;
        }
        if let Some(v) = f.speed_range.as_ref().and_then(|v| v.decoded.as_ref()) {
            writeln!(
                out,
                "Speed range: {} to {} km/h, step {}",
                kmh(v, "minimum_kmh"),
                kmh(v, "maximum_kmh"),
                kmh(v, "increment_kmh")
            )?;
        }
        if let Some(v) = f
            .inclination_range
            .as_ref()
            .and_then(|v| v.decoded.as_ref())
        {
            writeln!(
                out,
                "Inclination range: {} to {} %, step {}",
                pct(v, "minimum_percent"),
                pct(v, "maximum_percent"),
                pct(v, "increment_percent")
            )?;
        }
        let l = &report.listen;
        if l.ended_by != "not_run" {
            let counts: Vec<String> = l.counts.iter().map(|(k, v)| format!("{k} {v}")).collect();
            writeln!(
                out,
                "Listened {:.1} s (ended by {}). Packets, all phases: {}. \
                 Treadmill Data length mismatches: {}",
                Duration(l.listened_ms),
                l.ended_by,
                if counts.is_empty() {
                    "no packets".to_owned()
                } else {
                    counts.join(", ")
                },
                l.treadmill_data_length_mismatches
            )?;
        }
        if let Some(c) = &report.control {
            writeln!(out, "Control test:")?;
            for s in &c.steps {
                let what = match (&s.response, &s.skipped_reason, &s.error, s.timed_out) {
                    (Some(r), _, _, _) => format!(
                        "{} -> {} {} ({} ms)",
                        s.request_hex.as_deref().unwrap_or(""),
                        r.result_code.as_deref().unwrap_or("?"),
                        r.result.unwrap_or("?"),
                        r.latency_ms
                    ),
                    (None, Some(reason), _, _) => format!("skipped: {reason}"),
                    (None, None, Some(e), _) => format!("error: {e}"),
                    (None, None, None, true) => "timed out".to_owned(),
                    (None, None, None, false) => "ok".to_owned(),
                };
                writeln!(out, "  {:<24} {what}", s.action)?;
            }
            if let Some(reason) = &c.stopped_early {
                writeln!(out, "  stopped: {reason}")?;
            }
        }
        let k = &report.classification;
        writeln!(out, "Outcome: {} - {}", k.outcome, k.summary)?;
        for e in &k.evidence {
            writeln!(out, "  - {e}")?;
        }
        if report.errors.is_empty() {
            writeln!(out, "Errors: none")?;
        } else {
            writeln!(out, "Errors:")?;
            for e in &report.errors {
                writeln!(out, "  {}: {}", e.step, e.message)?;
            }
        }
        if let Some(p) = path {
            writeln!(out, "Report: {p}")?;
        }
        Ok(())
    }
}

/// Milliseconds shown as seconds.
struct Duration(u64);

impl std::fmt::Display for Duration {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Precision loss only above 2^53 ms.
        #[expect(clippy::cast_precision_loss, reason = "display only")]
        let secs = self.0 as f64 / 1000.0;
        std::fmt::Display::fmt(&secs, f)
    }
}
