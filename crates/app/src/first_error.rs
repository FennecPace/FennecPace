//! An output that only ever goes out (speech, the foot pod) never fails the run: its first
//! failure is said on stderr, the others are ignored.

/// Says the first failure of `what` on stderr.
#[derive(Debug)]
pub(crate) struct FirstError {
    what: &'static str,
    reported: bool,
}

impl FirstError {
    pub(crate) const fn of(what: &'static str) -> Self {
        Self {
            what,
            reported: false,
        }
    }

    /// Takes the result of one call.
    pub(crate) fn note(&mut self, result: Result<(), String>) {
        if let Err(error) = result
            && !std::mem::replace(&mut self.reported, true)
        {
            eprintln!("fennecpace: {}: {error}", self.what);
        }
    }

    /// Whether a failure has been said.
    pub(crate) const fn reported(&self) -> bool {
        self.reported
    }
}
