//! What the command-line tools share: reading options by hand (a handful of them does not justify
//! a parser dependency) and starting the async runtime.

use std::iter::Peekable;
use std::process::ExitCode;
use std::str::FromStr;
use std::time::Duration;

use fennecpace_ble::{Adapter, Advertisement, BleError, Connection};
use tokio::runtime::{Builder, Runtime};

use crate::abort::Abort;
use crate::sim::Profile;

/// Connects the chosen device and says so. After `abort` the platform is asked to drop the
/// attempt, so the machine is free for the next program, and the answer is "interrupted".
///
/// # Errors
///
/// In words: interrupted, or why there is no connection.
pub async fn connect(
    adapter: &Adapter,
    device: &Advertisement,
    abort: &Abort,
) -> Result<Connection, String> {
    eprintln!(
        "connecting to {} ...",
        device.name.as_deref().unwrap_or(&device.address)
    );
    let mut cancel = abort.clone();
    adapter
        .connect_unless(&device.id, async move { cancel.wait().await })
        .await
        .map_err(|error| match error {
            BleError::Cancelled => "interrupted".to_owned(),
            other => other.to_string(),
        })
}

/// The arguments after the program name, read one option at a time. A value is accepted as
/// `--name value` and as `--name=value`.
#[derive(Debug)]
pub struct Options {
    rest: Peekable<std::vec::IntoIter<String>>,
    /// The option being read, without its value.
    name: String,
    /// The value given with `=`.
    inline: Option<String>,
}

impl Options {
    /// Reads `args`, the program name left out.
    pub fn new<I, S>(args: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        let args: Vec<String> = args.into_iter().map(Into::into).collect();
        Self {
            rest: args.into_iter().peekable(),
            name: String::new(),
            inline: None,
        }
    }

    /// Moves on to the next option and gives its name; `None` at the end.
    pub fn next_name(&mut self) -> Option<String> {
        let arg = self.rest.next()?;
        (self.name, self.inline) = match arg.split_once('=') {
            Some((name, value)) if name.starts_with("--") => {
                (name.to_owned(), Some(value.to_owned()))
            }
            _ => (arg, None),
        };
        Some(self.name.clone())
    }

    /// Whether the option came without `=`: a switch takes no value.
    #[must_use]
    pub const fn is_switch(&self) -> bool {
        self.inline.is_none()
    }

    /// The option's value.
    ///
    /// # Errors
    ///
    /// There is none.
    pub fn value(&mut self) -> Result<String, String> {
        self.inline
            .take()
            .or_else(|| self.rest.next())
            .ok_or_else(|| format!("{} needs a value", self.name))
    }

    /// The option's value as a `T`; `what` says what it should be ("an index").
    fn parsed<T: FromStr>(&mut self, what: &str) -> Result<T, String> {
        let value = self.value()?;
        value
            .parse()
            .map_err(|_| format!("{} needs {what}, got {value:?}", self.name))
    }

    /// The option's value as an index.
    ///
    /// # Errors
    ///
    /// There is no value, or it is not an index.
    pub fn index(&mut self) -> Result<usize, String> {
        self.parsed("an index")
    }

    /// The option's value as whole seconds from `min` to `max`.
    ///
    /// # Errors
    ///
    /// There is no value, it is not a whole number, or it is out of range.
    pub fn seconds(&mut self, min: u64, max: u64) -> Result<Duration, String> {
        let secs: u64 = self.parsed("whole seconds")?;
        if (min..=max).contains(&secs) {
            Ok(Duration::from_secs(secs))
        } else {
            let name = &self.name;
            Err(format!("{name} must be {min} to {max} seconds, got {secs}"))
        }
    }

    /// The simulator profile; [`Profile::FullControl`] when none is named.
    ///
    /// # Errors
    ///
    /// The name is not one of a profile.
    pub fn profile(&mut self) -> Result<Profile, String> {
        let name = self
            .inline
            .take()
            .or_else(|| self.rest.next_if(|next| !next.starts_with('-')));
        name.map_or(Ok(Profile::FullControl), |name| {
            Profile::parse(&name).ok_or_else(|| {
                format!(
                    "unknown simulator profile {name:?}; use one of: {}",
                    Profile::ALL.map(Profile::name).join(", ")
                )
            })
        })
    }

    /// The message for an option the tool does not know, as it was typed.
    #[must_use]
    pub fn unknown(&self) -> String {
        let value = self.inline.as_ref().map(|v| format!("={v}"));
        let arg = format!("{}{}", self.name, value.unwrap_or_default());
        format!("unknown option {arg:?}")
    }
}

/// Starts the async runtime with its timers and I/O; says why on stderr when it cannot.
///
/// # Errors
///
/// The exit code of the program.
pub fn start_runtime(builder: &mut Builder) -> Result<Runtime, ExitCode> {
    builder.enable_all().build().map_err(|e| {
        eprintln!("error: cannot start the async runtime: {e}");
        ExitCode::FAILURE
    })
}
