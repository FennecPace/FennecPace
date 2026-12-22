//! What the Bluetooth layer knows about a link, for a report or a log: its trace and what ended
//! it. Without them a report says only that the link was gone. Shared by the scan tool, the dev
//! tool and the app's check; addresses are removed from every text here.

use fennecpace_ble::{BleTransport, trace};

use crate::privacy::{scrub_addresses, scrub_trace};
use crate::report::StepError;

/// Most lines of the Bluetooth trace in one report: an inspection is a few dozen steps, so this
/// only bounds the file when something loops.
pub const TRACE_LINES: usize = 500;

/// The Bluetooth trace since `mark` ([`trace::mark`]): addresses removed, at most
/// [`TRACE_LINES`] lines, the newest kept (the end of a link is what a report is read for).
#[must_use]
pub fn trace_lines(mark: u64) -> Vec<String> {
    newest(&trace::lines(&trace::since(mark)))
}

fn newest(lines: &[String]) -> Vec<String> {
    let skipped = lines.len().saturating_sub(TRACE_LINES);
    let left_out = (skipped > 0).then(|| format!("({skipped} earlier line(s) left out)"));
    left_out
        .into_iter()
        .chain(lines.iter().skip(skipped).map(|line| scrub_trace(line)))
        .collect()
}

/// What the transport knows about the link's end, as entries for a report's `errors`.
#[must_use]
pub fn notes(transport: &BleTransport) -> Vec<StepError> {
    notes_of(transport.link_end(), transport.stale_disconnect_events())
}

fn notes_of(link_end: Option<&str>, stale: u32) -> Vec<StepError> {
    let ended = link_end.map(|why| StepError::new("link ended", scrub_addresses(why)));
    let ignored = (stale > 0).then(|| {
        StepError::new(
            "link",
            format!("ignored {stale} disconnect event(s) of an earlier link; the link was up"),
        )
    });
    ended.into_iter().chain(ignored).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trace_lines_are_bounded_to_the_newest_and_scrubbed() {
        assert!(newest(&[]).is_empty());
        let mut lines: Vec<String> = (0..TRACE_LINES).map(|i| format!("line {i}")).collect();
        assert_eq!(newest(&lines), lines);
        lines.push("lost AA:BB:CC:DD:EE:FF".to_owned());
        let kept = newest(&lines);
        assert_eq!(kept.len(), TRACE_LINES + 1);
        assert_eq!(
            kept.first().map(String::as_str),
            Some("(1 earlier line(s) left out)")
        );
        assert_eq!(kept.get(1).map(String::as_str), Some("line 1"));
        assert_eq!(kept.last().map(String::as_str), Some("lost redacted"));
    }

    #[test]
    fn notes_name_the_end_and_the_events_of_an_earlier_link() {
        assert!(notes_of(None, 0).is_empty());
        let notes = notes_of(Some("device aa:bb:cc:dd:ee:ff went away"), 2);
        assert_eq!(
            notes,
            [
                StepError::new("link ended", "device redacted went away"),
                StepError::new(
                    "link",
                    "ignored 2 disconnect event(s) of an earlier link; the link was up"
                ),
            ]
        );
    }
}
