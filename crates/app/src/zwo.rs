//! `.zwo` workout files: the XML file Zwift keeps a custom workout in. One file holds one
//! workout.
//!
//! # Speeds are shares of a race pace
//!
//! A running step carries no speed. It carries `Power`, a share (1.0 = 100 %) of one of the
//! runner's race paces, and `pace`, which of them: 0 one mile, 1 5 km, 2 10 km, 3 half
//! marathon, 4 marathon. The race paces themselves are in the runner's Zwift profile, not in the
//! file, so reading or writing one needs the runner's own value: one race and its pace
//! ([`RacePace`]). This module writes shares of that pace; the other race paces in a file that
//! is read are derived from it ([`RACE_SPEED`]). A wrong pace scales every speed.
//!
//! # Lengths
//!
//! `durationType` is `time` (every `Duration` in seconds; also when missing) or `distance`
//! (metres), for the whole file. A workout that mixes both is written by time, its distance
//! steps at the time they take ([`changes`] says so).
//!
//! # Elements
//!
//! `SteadyState`, `Warmup`, `Cooldown` and `Ramp` (from `PowerLow` to `PowerHigh`),
//! `IntervalsT` (`Repeat` times on and off) and `FreeRide` (no speed). A ramp is read as
//! several short steps, because a step here has one speed. Repeat groups other than on/off
//! are written out step by step. `Incline` is a share as well (0.05 = 5 %).
//!
//! The layout is not published; it is written from public descriptions of the files and has
//! not been checked against Zwift itself.
//!
//! # A file from another person is hostile input
//!
//! At most [`crate::workout_file::MAX_FILE_BYTES`], no document type declaration (so no
//! entity expansion), at most [`MAX_NODES`] XML nodes, and the finished steps pass
//! [`crate::workout_file::check_blocks`] like those of every other import.

use std::fmt::Write as _;
use std::num::NonZeroU16;
use std::path::Path;
use std::time::Duration;

use fennecpace_core::units::{Distance, Incline, Pace, Speed};
use fennecpace_core::workout::model::{
    Block, Repeat, Step, StepEnd, StepKind, Target, Workout, WorkoutId,
};
use fennecpace_core::workout::plan::Plan;
use fennecpace_core::workout::zones::THRESHOLD_BOUNDS;
use roxmltree::{Document, Node, ParsingOptions};
use serde::{Deserialize, Serialize};

use crate::ext::StrExt as _;
use crate::model::fields::{MAX_NAME_CHARS, MAX_NOTE_CHARS, clean};
use crate::workout_file::check_blocks;

/// The file's extension, without the dot.
pub const EXTENSION: &str = "zwo";

/// MIME type of the file: not `text/xml`, so that no app on the way renames it to `.xml`.
pub const MIME: &str = "application/octet-stream";

/// Fastest and slowest race pace accepted, seconds per kilometre: 2:30 and 15:00 /km.
pub const PACE_BOUNDS: (u16, u16) = THRESHOLD_BOUNDS;

/// Most steps written to one file, repeat groups written out.
pub const MAX_STEPS_WRITTEN: u64 = 1000;

/// Most XML nodes read from one file.
pub const MAX_NODES: u32 = 20_000;

/// The races a runner's Zwift profile holds a pace for, in the order of `pace` (0 to 4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Race {
    /// One mile.
    Mile,
    /// 5 km.
    FiveKm,
    /// 10 km.
    #[default]
    TenKm,
    /// Half marathon.
    Half,
    /// Marathon.
    Marathon,
}

impl Race {
    /// All of them, in the file's order.
    pub const ALL: [Self; 5] = [
        Self::Mile,
        Self::FiveKm,
        Self::TenKm,
        Self::Half,
        Self::Marathon,
    ];

    /// The file's `pace`, and the index in [`Self::ALL`].
    #[must_use]
    pub const fn index(self) -> usize {
        self as usize
    }

    /// The race at `index` of [`Self::ALL`], as the UI names it; the 10 km for any other.
    #[must_use]
    pub fn at(index: i32) -> Self {
        usize::try_from(index)
            .ok()
            .and_then(|index| Self::ALL.get(index).copied())
            .unwrap_or_default()
    }

    /// Its speed in 1/10000 of the 10 km speed.
    const fn speed(self) -> u64 {
        RACE_SPEED[self.index()]
    }
}

/// A race and the runner's pace for it: what the shares of a file count in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RacePace {
    /// The race.
    pub race: Race,
    /// The runner's pace for it.
    pub pace: Pace,
}

impl RacePace {
    /// The pace this one suggests for `race`, inside [`PACE_BOUNDS`]: an estimate by the rule
    /// of [`RACE_SPEED`].
    #[must_use]
    pub fn estimate(self, race: Race) -> Pace {
        let secs = u64::from(self.pace.secs_per_km()) * self.race.speed();
        let secs = (secs + race.speed() / 2) / race.speed();
        let secs = u16::try_from(secs).unwrap_or(u16::MAX);
        Pace::from_secs_per_km(secs.clamp(PACE_BOUNDS.0, PACE_BOUNDS.1))
    }
}

/// Speed of each race (`pace` 0 to 4) in 1/10000 of the 10 km speed, by the common endurance
/// rule that the time grows with the distance to the power of 1.06.
const RACE_SPEED: [u64; 5] = [11_158, 10_425, 10_000, 9_562, 9_172];

/// A share of 1.0, in the unit shares are kept in (millionths).
const WHOLE: u32 = 1_000_000;

/// Highest share read: ten times a race pace.
const MAX_SHARE: u32 = 10 * WHOLE;

/// Length given to a step that ends only when skipped.
const OPEN_SECS: u64 = 300;
const OPEN_METRES: u64 = 1000;

/// Length of one step of a ramp that is read, and the most steps it becomes.
const RAMP_STEP_SECS: u32 = 60;
const RAMP_STEP_METRES: u32 = 200;
const MAX_RAMP_STEPS: u32 = 10;

/// Whether `file_name` has this file's extension.
#[must_use]
pub fn is_zwo_file_name(file_name: &str) -> bool {
    file_name.has_extension(EXTENSION)
}

/// The file name for a workout called `name`: `5-x-1-km.zwo`. Letters outside ASCII and signs
/// become `-`.
#[must_use]
pub fn file_name(name: &str) -> String {
    let mut stem = String::new();
    for c in name.chars() {
        if c.is_ascii_alphanumeric() {
            stem.push(c.to_ascii_lowercase());
        } else if !stem.is_empty() && !stem.ends_with('-') {
            stem.push('-');
        }
    }
    let stem = stem.trim_end_matches('-');
    format!(
        "{}.{EXTENSION}",
        if stem.is_empty() { "workout" } else { stem }
    )
}

/// `value` rounded into `0..=max`; 0 for anything that is not a number.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "clamped to the range of the result first; a NaN casts to 0"
)]
fn whole(value: f64, max: u32) -> u32 {
    value.round().clamp(0.0, f64::from(max)) as u32
}

/// The 10 km pace a threshold pace suggests, inside [`PACE_BOUNDS`]. The threshold pace is
/// about the pace of a race of one hour; the rule of [`RACE_SPEED`] carries it to 10 km. An
/// estimate to start from, not a measured value.
#[must_use]
pub fn estimate(threshold: Pace) -> Pace {
    let secs = f64::from(threshold.secs_per_km());
    // In an hour the runner covers 3600 / secs kilometres.
    let ten = whole(secs * (secs / 360.0).powf(0.06), u32::from(u16::MAX));
    let ten = u16::try_from(ten).unwrap_or(u16::MAX);
    Pace::from_secs_per_km(ten.clamp(PACE_BOUNDS.0, PACE_BOUNDS.1))
}

// --- writing ------------------------------------------------------------------------------------

/// What the file cannot hold as it is, for the user, before the export. Empty: nothing.
#[must_use]
pub fn changes(workout: &Workout) -> Vec<&'static str> {
    let steps: Vec<&Step> = workout.blocks.iter().flat_map(Block::steps).collect();
    let by_time = by_time(workout);
    let mut out = Vec::new();
    if by_time && steps.iter().any(|s| matches!(s.end, StepEnd::Distance(_))) {
        out.push("Distance steps become time steps of the same length.");
    }
    if let Some(first) = steps.iter().position(|s| s.route.is_some()) {
        out.push(if steps[..=first].iter().any(|s| asked(s).is_some()) {
            "A route becomes one step per slope, without its map."
        } else {
            "A route without a speed becomes a free ride, without its hills and its map."
        });
    }
    if steps.iter().any(|s| s.end == StepEnd::Open) {
        out.push(if by_time {
            "Steps without an end become 5 minutes long."
        } else {
            "Steps without an end become 1 km long."
        });
    }
    out
}

/// Whether the file is written by time: only a workout without any time step and with a
/// distance step is written by distance.
fn by_time(workout: &Workout) -> bool {
    let mut distance = false;
    for step in workout.blocks.iter().flat_map(Block::steps) {
        match step.end {
            StepEnd::Time(_) => return true,
            StepEnd::Distance(_) => distance = true,
            StepEnd::Open => {}
        }
    }
    !distance
}

/// The speed a step asks for; `None`: it keeps the speed there is.
fn asked(step: &Step) -> Option<Speed> {
    match step.target {
        Target::Pace(pace) => pace.to_speed(Speed::from_centi_kmh(1)),
        Target::Speed(speed) | Target::Zone { speed, .. } | Target::NoTarget { speed } => {
            Some(speed)
        }
        Target::Named(_) | Target::Keep => None,
    }
    .filter(|speed| speed.centi_kmh() > 0)
}

/// The steps a step is written as, after steps at `speed`: one per slope of its route. The file
/// has no incline for a step without a speed; then the hills are left out.
fn written_as(step: &Step, speed: Option<Speed>) -> Vec<Step> {
    if asked(step).or(speed).is_some() {
        step.by_slopes()
    } else {
        vec![Step {
            route: None,
            ..step.clone()
        }]
    }
}

struct Writer {
    out: String,
    by_time: bool,
    own: RacePace,
    /// The speed of the step before, for a step that keeps it.
    speed: Option<Speed>,
    /// The incline the steps before leave the deck at, if they set one.
    incline: Option<Incline>,
}

/// The file of `workout` for a runner with the race pace `own`.
///
/// # Errors
///
/// The workout cannot be shared at all ([`check_blocks`]) or has more than
/// [`MAX_STEPS_WRITTEN`] steps once its groups are written out.
pub fn export(workout: &Workout, own: RacePace) -> Result<Vec<u8>, String> {
    let refused = |why: String| format!("“{}” cannot be exported: {why}", workout.name);
    check_blocks(&workout.blocks).map_err(refused)?;
    let mut written = 0u64;
    let (mut incline, mut speed) = (None, None);
    let parts: Vec<Part<'_>> = workout
        .blocks
        .iter()
        .map(|block| {
            let part = part(block, incline);
            let steps = match &part {
                Part::OnOff { on, off, .. } => {
                    incline = off.incline.or(on.incline).or(incline);
                    speed = asked(off);
                    1
                }
                Part::Steps(plan) => {
                    // More steps than that are refused below.
                    if plan.total_steps() <= MAX_STEPS_WRITTEN {
                        let mut count = 0;
                        for planned in plan.steps() {
                            for step in written_as(planned.step, speed) {
                                count += 1;
                                incline = step.incline.or(incline);
                            }
                            speed = asked(planned.step).or(speed);
                        }
                        count
                    } else {
                        plan.total_steps()
                    }
                }
            };
            written = written.saturating_add(steps);
            part
        })
        .collect();
    if written > MAX_STEPS_WRITTEN {
        return Err(refused(format!(
            "it has {written} steps with its repeats and hills written out; at most {MAX_STEPS_WRITTEN} fit"
        )));
    }
    let by_time = by_time(workout);
    let mut writer = Writer {
        out: format!(
            "<workout_file>\n    <author>FennecPace</author>\n    <name>{}</name>\n    \
             <description></description>\n    <sportType>run</sportType>\n    \
             <durationType>{}</durationType>\n    <tags></tags>\n    <workout>\n",
            escaped(&workout.name),
            if by_time { "time" } else { "distance" }
        ),
        by_time,
        own,
        speed: None,
        incline: None,
    };
    for part in &parts {
        match part {
            Part::OnOff { count, on, off } => writer.on_off(*count, on, off),
            Part::Steps(plan) => {
                for planned in plan.steps() {
                    for step in written_as(planned.step, writer.speed) {
                        writer.step(&step);
                    }
                }
            }
        }
    }
    writer.out.push_str("    </workout>\n</workout_file>\n");
    Ok(writer.out.into_bytes())
}

/// How a block is written.
enum Part<'a> {
    /// A repeat group of two plain steps: one `IntervalsT`.
    OnOff {
        count: NonZeroU16,
        on: &'a Step,
        off: &'a Step,
    },
    /// Step by step.
    Steps(Plan),
}

/// `before` is the incline the steps before the block leave the deck at. A group on a hill is
/// written step by step: the one element for a group holds no incline.
fn part(block: &Block, before: Option<Incline>) -> Part<'_> {
    let flat = |step: &Step, before: Option<Incline>| match step.incline {
        None => before.is_none_or(is_flat),
        // Flat is what a missing incline says, but only after a step that had one.
        Some(own) => is_flat(own) && before.is_some(),
    };
    if let Block::Repeat(repeat) = block
        && repeat.steps.iter().all(|step| step.route.is_none())
        && let [on, off] = repeat.steps.as_slice()
        && !(repeat.skip_last_recovery && off.kind == StepKind::Recover)
        && flat(on, before)
        && flat(off, on.incline.or(before))
        && [on, off]
            .into_iter()
            .all(|step| step.note.is_none() && step.end != StepEnd::Open && asked(step).is_some())
    {
        return Part::OnOff {
            count: repeat.count,
            on,
            off,
        };
    }
    Part::Steps(Plan::new(&Workout {
        id: WorkoutId::from_u128(0),
        name: String::new(),
        blocks: vec![block.clone()],
    }))
}

impl Writer {
    /// A step's `Duration`, at least 1, in the file's unit.
    fn length(&self, end: StepEnd, speed: Option<Speed>) -> u64 {
        let length = match end {
            StepEnd::Time(time) => (time.as_millis() + 500) / 1000,
            StepEnd::Distance(distance) if self.by_time => {
                let metres = u64::from(distance.metres());
                // Without a speed of its own: the time at the race pace.
                let secs = speed.map_or_else(
                    || metres * u64::from(self.own.pace.secs_per_km()) / 1000,
                    |v| {
                        let v = u64::from(v.centi_kmh());
                        (metres * 360 + v / 2) / v
                    },
                );
                u128::from(secs)
            }
            StepEnd::Distance(distance) => u128::from(distance.metres()),
            StepEnd::Open if self.by_time => u128::from(OPEN_SECS),
            StepEnd::Open => u128::from(OPEN_METRES),
        };
        u64::try_from(length).unwrap_or(u64::MAX).max(1)
    }

    /// `speed` as a share of the race speed: `0.923077`.
    fn share(&self, speed: Speed) -> String {
        // speed / (360000 / pace), in millionths.
        let product = u64::from(speed.centi_kmh()) * u64::from(self.own.pace.secs_per_km());
        decimal((product * 25 + 4) / 9)
    }

    fn on_off(&mut self, count: NonZeroU16, on: &Step, off: &Step) {
        let (Some(on_speed), Some(off_speed)) = (asked(on), asked(off)) else {
            return;
        };
        let _ = writeln!(
            self.out,
            "        <IntervalsT Repeat=\"{count}\" OnDuration=\"{}\" OffDuration=\"{}\" \
             OnPower=\"{}\" OffPower=\"{}\" pace=\"{}\"/>",
            self.length(on.end, Some(on_speed)),
            self.length(off.end, Some(off_speed)),
            self.share(on_speed),
            self.share(off_speed),
            self.own.race.index(),
        );
        self.speed = Some(off_speed);
        self.incline = off.incline.or(on.incline).or(self.incline);
    }

    fn step(&mut self, step: &Step) {
        self.speed = asked(step).or(self.speed);
        let length = self.length(step.end, self.speed);
        // A step without an incline keeps the deck where it is; in the file it would be flat,
        // so the incline it runs at is written.
        self.incline = step.incline.or(self.incline);
        let incline = self
            .incline
            .filter(|i| !is_flat(*i) || step.incline.is_some());
        let hill = incline.is_some_and(|i| !is_flat(i));
        let element = match (self.speed, step.kind) {
            (None, _) => "FreeRide",
            // A warm-up and a cool-down are known to hold no incline.
            (Some(_), StepKind::Warmup) if !hill => "Warmup",
            (Some(_), StepKind::Cooldown) if !hill => "Cooldown",
            (Some(_), _) => "SteadyState",
        };
        let _ = write!(self.out, "        <{element} Duration=\"{length}\"");
        if let Some(speed) = self.speed {
            let share = self.share(speed);
            let _ = if element == "SteadyState" {
                write!(self.out, " Power=\"{share}\"")
            } else {
                write!(self.out, " PowerLow=\"{share}\" PowerHigh=\"{share}\"")
            };
            let _ = write!(self.out, " pace=\"{}\"", self.own.race.index());
        } else {
            self.out.push_str(" FlatRoad=\"0\"");
        }
        if let Some(incline) = incline
            && element == "SteadyState"
        {
            let deci = incline.deci_percent();
            let sign = if deci < 0 { "-" } else { "" };
            let deci = deci.unsigned_abs();
            let _ = write!(
                self.out,
                " Incline=\"{sign}{}.{:03}\"",
                deci / 1000,
                deci % 1000
            );
        }
        match &step.note {
            Some(note) => {
                let offset = if self.by_time {
                    "timeoffset"
                } else {
                    "distoffset"
                };
                let _ = writeln!(
                    self.out,
                    ">\n            <textevent {offset}=\"0\" message=\"{}\"/>\n        </{element}>",
                    escaped(note)
                );
            }
            None => self.out.push_str("/>\n"),
        }
    }
}

/// Millionths as a decimal number.
fn decimal(millionths: u64) -> String {
    format!("{}.{:06}", millionths / 1_000_000, millionths % 1_000_000)
}

/// Text for an element or an attribute; control characters, which XML cannot hold, are
/// dropped.
fn escaped(text: &str) -> String {
    let plain: String = text.chars().filter(|c| !c.is_control()).collect();
    fennecpace_fit::tcx::escape(&plain)
}

// --- reading ------------------------------------------------------------------------------------

/// A share of one of the race speeds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Share {
    /// Millionths of the race speed.
    millionths: u32,
    /// The race.
    race: Race,
}

/// What a step of the file asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ask {
    Steady(Share),
    Ramp(Share, Share),
    Free,
}

/// One element of the file.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Element {
    Step {
        kind: StepKind,
        length: u32,
        ask: Ask,
        incline: Option<Incline>,
        note: Option<String>,
    },
    OnOff {
        count: NonZeroU16,
        on: (u32, Share),
        off: (u32, Share),
        note: Option<String>,
    },
}

/// A file as read. Its speeds are known once a race pace of the runner is ([`Zwo::blocks`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Zwo {
    /// The workout's name, cut to the app's bound; may be empty.
    pub name: String,
    by_time: bool,
    elements: Vec<Element>,
}

/// Reads and checks the file at `path`.
///
/// # Errors
///
/// It cannot be read, is too big, is not text or fails [`parse`].
pub fn read(path: &Path) -> Result<Zwo, String> {
    let text = crate::workout_file::read_text(path, NOT_ZWO)?;
    parse(&text)
}

const NOT_ZWO: &str = "this is not a Zwift workout file";

/// Reads a file's text.
///
/// # Errors
///
/// What is wrong with the file, in plain words: not this kind of file, not a run, no steps,
/// or a step that cannot be read.
pub fn parse(text: &str) -> Result<Zwo, String> {
    let text = text.trim_start_matches('\u{feff}').trim();
    if text.is_empty() {
        return Err("the file is empty".to_owned());
    }
    let options = ParsingOptions {
        allow_dtd: false,
        nodes_limit: MAX_NODES,
        ..ParsingOptions::default()
    };
    let document =
        Document::parse_with_options(text, options).map_err(|e| format!("{NOT_ZWO} ({e})"))?;
    let root = document.root_element();
    if !root.has_tag_name("workout_file") {
        return Err(NOT_ZWO.to_owned());
    }
    let value = |tag: &str| {
        root.children()
            .find(|n| n.has_tag_name(tag))
            .and_then(|n| n.text())
            .unwrap_or_default()
            .trim()
    };
    // A file without a sport is a ride.
    if !value("sportType").eq_ignore_ascii_case("run") {
        return Err("it is not a running workout".to_owned());
    }
    let by_time = match value("durationType").to_ascii_lowercase().as_str() {
        "" | "time" => true,
        "distance" => false,
        _ => return Err("it measures its steps in a way this app does not know".to_owned()),
    };
    let elements = root
        .children()
        .find(|n| n.has_tag_name("workout"))
        .into_iter()
        .flat_map(|workout| workout.children())
        .filter(Node::is_element)
        // Messages between the steps belong to no step.
        .filter(|n| !is_message(n))
        .map(|n| element(&n))
        .collect::<Result<Vec<_>, _>>()?;
    if elements.is_empty() {
        return Err("it has no steps".to_owned());
    }
    Ok(Zwo {
        name: clean(value("name"), MAX_NAME_CHARS),
        by_time,
        elements,
    })
}

fn is_message(node: &Node<'_, '_>) -> bool {
    let name = node.tag_name().name();
    ["textevent", "textnotification"]
        .iter()
        .any(|m| name.eq_ignore_ascii_case(m))
}

/// The attribute `name`, whatever its case: files write both `pace` and `Pace`.
fn attribute<'a>(node: &Node<'a, '_>, name: &str) -> Option<&'a str> {
    node.attributes()
        .find(|a| a.name().eq_ignore_ascii_case(name))
        .map(|a| a.value().trim())
}

/// A finite number of zero or more.
fn number(node: &Node<'_, '_>, name: &str) -> Option<f64> {
    attribute(node, name)?
        .parse::<f64>()
        .ok()
        .filter(|v| v.is_finite() && *v >= 0.0)
}

fn element(node: &Node<'_, '_>) -> Result<Element, String> {
    let tag = node.tag_name().name();
    let missing = |what: &str| format!("a step ({}) has no usable {what}", clean(tag, 40));
    let length = |name: &str| {
        number(node, name)
            .map(|v| whole(v, u32::MAX))
            .filter(|v| *v > 0)
            .ok_or_else(|| missing(name))
    };
    // A race this app does not know (some files hold junk here) is taken for the 10 km.
    let race = attribute(node, "pace")
        .and_then(|v| v.parse::<usize>().ok())
        .and_then(|index| Race::ALL.get(index).copied())
        .unwrap_or_default();
    let share = |name: &str| {
        number(node, name).map(|v| Share {
            millionths: whole(v * f64::from(WHOLE), MAX_SHARE),
            race,
        })
    };
    let middle = |low: &str, high: &str| {
        share(low).zip(share(high)).map(|(low, high)| Share {
            millionths: u32::midpoint(low.millionths, high.millionths),
            race,
        })
    };
    let note = node
        .children()
        .filter(is_message)
        .find_map(|n| attribute(&n, "message"))
        .map(|m| clean(m, MAX_NOTE_CHARS))
        .filter(|m| !m.is_empty());
    let (kind, ask) = match tag {
        "SteadyState" | "SolidState" => {
            let share = share("Power")
                .or_else(|| middle("PowerLow", "PowerHigh"))
                .ok_or_else(|| missing("Power"))?;
            (StepKind::Work, Ask::Steady(share))
        }
        "Warmup" | "Cooldown" | "Ramp" => {
            let kind = match tag {
                "Warmup" => StepKind::Warmup,
                "Cooldown" => StepKind::Cooldown,
                _ => StepKind::Other,
            };
            let one = share("Power");
            let from = share("PowerLow")
                .or(one)
                .ok_or_else(|| missing("PowerLow"))?;
            let to = share("PowerHigh")
                .or(one)
                .ok_or_else(|| missing("PowerHigh"))?;
            (kind, Ask::Ramp(from, to))
        }
        "FreeRide" | "Freeride" | "MaxEffort" => (StepKind::Other, Ask::Free),
        "IntervalsT" => {
            let count = number(node, "Repeat")
                .and_then(|v| u16::try_from(whole(v, u32::MAX)).ok())
                .and_then(NonZeroU16::new)
                .ok_or_else(|| missing("Repeat"))?;
            let on = share("OnPower")
                .or_else(|| middle("PowerOnLow", "PowerOnHigh"))
                .ok_or_else(|| missing("OnPower"))?;
            let off = share("OffPower")
                .or_else(|| middle("PowerOffLow", "PowerOffHigh"))
                .ok_or_else(|| missing("OffPower"))?;
            return Ok(Element::OnOff {
                count,
                on: (length("OnDuration")?, on),
                off: (length("OffDuration")?, off),
                note,
            });
        }
        _ => {
            return Err(format!(
                "it holds a step this app does not know ({})",
                clean(tag, 40)
            ));
        }
    };
    Ok(Element::Step {
        kind,
        length: length("Duration")?,
        ask,
        incline: incline(node),
        note,
    })
}

fn is_flat(incline: Incline) -> bool {
    incline.deci_percent() == 0
}

/// `Incline`, a share that may be negative; `None` when it is missing or no number.
fn incline(node: &Node<'_, '_>) -> Option<Incline> {
    let share = attribute(node, "Incline")?.parse::<f64>().ok()?;
    if share.is_nan() {
        return None;
    }
    let deci = i16::try_from(whole(share.abs() * 1000.0, i16::MAX.unsigned_abs().into())).ok()?;
    Some(Incline::from_deci_percent(if share < 0.0 {
        -deci
    } else {
        deci
    }))
}

impl Zwo {
    /// The workout's steps for a runner with the race pace `own`, speeds to 0.1 km/h.
    ///
    /// # Errors
    ///
    /// They break a bound every imported workout has to keep ([`check_blocks`]).
    pub fn blocks(&self, own: RacePace) -> Result<Vec<Block>, String> {
        let mut blocks = Vec::new();
        // Whether the step before left the deck up or down. In the app a step without an incline
        // keeps the deck there, in the file it is flat.
        let mut hill = false;
        let mut incline_of = |own: Option<Incline>| {
            let asked = own.or_else(|| hill.then(|| Incline::from_deci_percent(0)));
            hill = asked.is_some_and(|i| !is_flat(i));
            asked
        };
        for element in &self.elements {
            match element {
                Element::OnOff {
                    count,
                    on,
                    off,
                    note,
                } => {
                    let mut work = Step::new(StepKind::Work, self.end(on.0), target(on.1, own));
                    work.note.clone_from(note);
                    work.incline = incline_of(None);
                    let rest = Step::new(StepKind::Recover, self.end(off.0), target(off.1, own));
                    blocks.push(Block::Repeat(Repeat {
                        count: *count,
                        steps: vec![work, rest],
                        skip_last_recovery: false,
                    }));
                }
                Element::Step {
                    kind,
                    length,
                    ask,
                    incline,
                    note,
                } => {
                    let first = blocks.len();
                    let incline = incline_of(*incline);
                    match ask {
                        Ask::Free => {
                            blocks.push(Block::Step(Step::new(
                                *kind,
                                self.end(*length),
                                Target::Keep,
                            )));
                        }
                        Ask::Steady(share) => blocks.push(Block::Step(Step::new(
                            *kind,
                            self.end(*length),
                            target(*share, own),
                        ))),
                        Ask::Ramp(from, to) => {
                            self.ramp(&mut blocks, *kind, *length, (*from, *to), own);
                        }
                    }
                    for (i, block) in blocks.iter_mut().skip(first).enumerate() {
                        for step in block.steps_mut() {
                            step.incline = incline;
                            if i == 0 {
                                step.note.clone_from(note);
                            }
                        }
                    }
                }
            }
        }
        check_blocks(&blocks)?;
        Ok(blocks)
    }

    const fn end(&self, length: u32) -> StepEnd {
        if self.by_time {
            StepEnd::Time(Duration::from_secs(length as u64))
        } else {
            StepEnd::Distance(Distance::from_metres(length))
        }
    }

    /// A ramp as steps of about a minute (or 200 m), each at the ramp's speed in its middle.
    /// The lengths add up to the ramp's.
    fn ramp(
        &self,
        blocks: &mut Vec<Block>,
        kind: StepKind,
        length: u32,
        (from, to): (Share, Share),
        own: RacePace,
    ) {
        let one = if self.by_time {
            RAMP_STEP_SECS
        } else {
            RAMP_STEP_METRES
        };
        let count = if from == to {
            1
        } else {
            (length / one).clamp(1, MAX_RAMP_STEPS)
        };
        let mut done = 0;
        for i in 0..count {
            let until = u64::from(length) * u64::from(i + 1) / u64::from(count);
            let until = u32::try_from(until).unwrap_or(length);
            // The share at (i + 1/2) / count of the way.
            let way = u64::from(2 * i + 1);
            let all = u64::from(2 * count);
            let share =
                (u64::from(from.millionths) * (all - way) + u64::from(to.millionths) * way) / all;
            let share = Share {
                millionths: u32::try_from(share).unwrap_or(MAX_SHARE),
                race: from.race,
            };
            blocks.push(Block::Step(Step::new(
                kind,
                self.end(until - done),
                target(share, own),
            )));
            done = until;
        }
    }
}

/// The speed of `share` for a runner with the race pace `own`, to 0.1 km/h and never 0.
fn target(share: Share, own: RacePace) -> Target {
    let race = share.race.speed();
    // 360000 / pace is the 10 km speed in 0.01 km/h.
    let over = u64::from(own.pace.secs_per_km()).max(1) * own.race.speed() * u64::from(WHOLE);
    let centi = (360_000 * race * u64::from(share.millionths) + over / 2) / over;
    let tenth = Speed::from_centi_kmh(10);
    let speed = Speed::from_centi_kmh(u16::try_from(centi).unwrap_or(u16::MAX));
    Target::Speed(speed.snap(tenth).max(tenth))
}

#[cfg(test)]
mod tests;
