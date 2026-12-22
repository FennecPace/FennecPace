//! Quick entry: one line of shorthand builds a whole workout, and a workout prints back
//! in the same shorthand.
//!
//! ```text
//! 15:00@7:30 + 10x(0:40@5:30 + 3:00@9:00) + 10:00@7:30
//! 5x(1km@5:45 + 400m@8:30)
//! 5:00@8kmh,1% + 4:00@10.5kmh,3% + open@keep
//! ```
//!
//! # Grammar
//!
//! Whitespace is allowed between any two tokens and ignored. Keywords and units are matched
//! without regard to case.
//!
//! ```text
//! entry    = item { "+" item }
//! item     = repeat | step
//! repeat   = count "x" "(" member { "+" member } ")"
//! member   = repeat | step                              a group in a group, no deeper
//! step     = end "@" target [ "," incline ]
//! end      = time | distance | "open"
//! time     = minutes ":" ss | hours ":" mm ":" ss       ss, mm two digits, 00-59; a "." may
//!                                                       stand for each ":" ("6.30" is 6:30)
//! distance = number "m" | decimal "km"                  km with up to 3 decimals
//! target   = pace | speed | "keep" | "none" | zone | "#" hex
//!                                                       none: no target; hex: named pace id,
//!                                                       1-32 digits
//! zone     = "recovery" | "easy" | "steady" | "tempo"   a built-in pace zone, by its key
//!          | "threshold" | "interval" | "repetition" | "sprint"
//! pace     = minutes ( ":" | "." ) ss                     per kilometre; "5.30" is 5:30
//! speed    = decimal ( "kmh" | "km/h" )                 up to 2 decimals
//! incline  = [ "-" ] decimal "%"                        up to 1 decimal
//! count    = 1 to 65535
//! ```
//!
//! Zero values are refused where the model cannot run them: a count of 0, a time or distance of
//! 0, a pace of 0:00. A zero speed is allowed.
//!
//! # Step kinds
//!
//! Shorthand has no step kinds, so parsing infers them: when there is more than one top-level
//! item, a first single step is a warm-up and a last single step a cool-down; other single steps
//! are work. In a repeat group the last step is a recovery when the group has two or more steps,
//! the others are work. Repeat groups get *skip last recovery* on (the builder default).
//!
//! # Groups inside groups
//!
//! A group that holds a group is an outer group: `3x(4x(a + b) + c)`. Its last member is a
//! recovery when it is a single step and the group has two or more members, its other single
//! steps are work, and it gets *skip last recovery* on like any group.
//!
//! # Formatting
//!
//! The [`Display`](std::fmt::Display) output uses this grammar in a canonical form: ` + ` between
//! items, `m:ss` below an hour and `h:mm:ss` above, `km` only for whole kilometres, speeds and
//! inclines without trailing zeros, named paces as 32 hex digits, a built-in pace zone as its key.
//! An outer group that holds no repeat group prints like a repeat group and parses back as one.
//! Not printed: step kinds, notes, *skip last recovery*, sub-second parts of times, and a pace
//! zone of the user's own (its speed is printed instead, so the text runs anywhere). A parsed
//! zone carries the speed of the default zone table, and `none` the default walking speed, until
//! their owner prepares the workout. A workout whose kinds follow the convention
//! above, without notes, with *skip last recovery* on and whole-second times, parses back equal.

use std::fmt;
use std::num::NonZeroU16;
use std::str::FromStr;
use std::time::Duration;

use super::model::{
    Block, DEFAULT_WALKING_SPEED, OuterRepeat, PaceId, Repeat, Step, StepEnd, StepKind, Target,
};
use super::zones::{ZoneKey, ZoneRef, default_range};
use crate::units::{Distance, Incline, Pace, Speed};

/// Most repeat groups inside each other.
pub const MAX_DEPTH: usize = 2;

/// The blocks of a workout in quick-entry form. Parse with [`str::parse`], print with
/// [`ToString::to_string`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuickEntry {
    /// The parsed blocks.
    pub blocks: Vec<Block>,
}

/// A quick-entry parse failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ParseError {
    /// Byte offset in the input where the problem starts.
    pub position: usize,
    /// What is wrong.
    pub kind: ParseErrorKind,
}

/// What is wrong with a quick entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ParseErrorKind {
    /// The input holds no step.
    Empty,
    /// Something else was expected here (end of input included).
    Expected(Expected),
    /// A number has more decimals than this field allows.
    TooManyDecimals,
    /// A number is too large for its field.
    TooLarge,
    /// Seconds or minutes of a time are 60 or more.
    FieldOutOfRange,
    /// A time or distance of zero.
    ZeroLength,
    /// A pace of 0:00.
    ZeroPace,
    /// A repeat count of zero.
    ZeroCount,
    /// More than [`MAX_DEPTH`] repeat groups inside each other.
    TooDeep,
    /// A repeat group with nothing inside.
    EmptyRepeat,
}

/// The token the parser was looking for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Expected {
    /// A step or a repeat group.
    Item,
    /// A step: time, distance or `open`.
    Step,
    /// `+` or the end of the input.
    PlusOrEnd,
    /// `+` or `)`.
    PlusOrClose,
    /// `(` after the repeat count.
    Open,
    /// `@` before the target.
    At,
    /// A target: pace, speed, `keep`, `none`, `#id` or the key of a built-in zone.
    Target,
    /// A digit.
    Digit,
    /// A unit after a number (`m`, `km`, `kmh`, `km/h`, `%`).
    Unit,
    /// An incline after `,`.
    Incline,
}

impl fmt::Display for Expected {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Item => "a step or a repeat group",
            Self::Step => "a step (time, distance or open)",
            Self::PlusOrEnd => "'+' or the end",
            Self::PlusOrClose => "'+' or ')'",
            Self::Open => "'('",
            Self::At => "'@'",
            Self::Target => {
                let zones = ZoneKey::ALL.map(ZoneKey::key).join(", ");
                return write!(
                    f,
                    "a pace, a speed, 'keep', 'none', '#id' or a zone ({zones})"
                );
            }
            Self::Digit => "a digit",
            Self::Unit => "a unit",
            Self::Incline => "an incline such as 2.5%",
        })
    }
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let at = self.position;
        match self.kind {
            ParseErrorKind::Empty => f.write_str("no steps given"),
            ParseErrorKind::Expected(what) => write!(f, "expected {what} at position {at}"),
            ParseErrorKind::TooManyDecimals => write!(f, "too many decimals at position {at}"),
            ParseErrorKind::TooLarge => write!(f, "number too large at position {at}"),
            ParseErrorKind::FieldOutOfRange => {
                write!(f, "minutes and seconds must be below 60 at position {at}")
            }
            ParseErrorKind::ZeroLength => write!(f, "zero-length step at position {at}"),
            ParseErrorKind::ZeroPace => write!(f, "pace of zero at position {at}"),
            ParseErrorKind::ZeroCount => write!(f, "repeat count of zero at position {at}"),
            ParseErrorKind::TooDeep => write!(
                f,
                "repeat groups nest {MAX_DEPTH} levels only, at position {at}"
            ),
            ParseErrorKind::EmptyRepeat => write!(f, "empty repeat group at position {at}"),
        }
    }
}

impl std::error::Error for ParseError {}

impl FromStr for QuickEntry {
    type Err = ParseError;

    fn from_str(s: &str) -> std::result::Result<Self, Self::Err> {
        let mut parser = Parser {
            input: s.as_bytes(),
            pos: 0,
        };
        parser.entry().map(|blocks| Self { blocks })
    }
}

/// A step or a repeat group before step kinds are assigned.
enum Item {
    Step(Step),
    Repeat(NonZeroU16, Vec<Item>),
}

struct Parser<'a> {
    input: &'a [u8],
    pos: usize,
}

type Result<T> = std::result::Result<T, ParseError>;

impl Parser<'_> {
    fn err<T>(&self, kind: ParseErrorKind) -> Result<T> {
        self.err_at(self.pos, kind)
    }

    fn err_at<T>(&self, position: usize, kind: ParseErrorKind) -> Result<T> {
        Err(ParseError { position, kind })
    }

    fn peek(&self) -> Option<u8> {
        self.input.get(self.pos).copied()
    }

    fn skip_ws(&mut self) {
        while self.peek().is_some_and(|b| b.is_ascii_whitespace()) {
            self.pos += 1;
        }
    }

    /// Consumes `byte` (after whitespace) if it is next.
    fn eat(&mut self, byte: u8) -> bool {
        self.skip_ws();
        if self.peek() == Some(byte) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    /// Consumes `word` (ASCII, any case) if it is next. Does not skip whitespace.
    fn eat_word(&mut self, word: &str) -> bool {
        let end = self.pos.saturating_add(word.len());
        match self.input.get(self.pos..end) {
            Some(found) if found.eq_ignore_ascii_case(word.as_bytes()) => {
                self.pos = end;
                true
            }
            _ => false,
        }
    }

    fn entry(&mut self) -> Result<Vec<Block>> {
        self.skip_ws();
        if self.peek().is_none() {
            return self.err(ParseErrorKind::Empty);
        }
        let mut items = vec![self.item(0)?];
        loop {
            self.skip_ws();
            if self.peek().is_none() {
                break;
            }
            if !self.eat(b'+') {
                return self.err(ParseErrorKind::Expected(Expected::PlusOrEnd));
            }
            items.push(self.item(0)?);
        }
        Ok(assign_kinds(items))
    }

    /// Whether a repeat count (`digits` then `x`) starts at the current position.
    fn at_repeat(&mut self) -> bool {
        self.skip_ws();
        let mut i = self.pos;
        while self.input.get(i).is_some_and(u8::is_ascii_digit) {
            i += 1;
        }
        if i == self.pos {
            return false;
        }
        while self.input.get(i).is_some_and(u8::is_ascii_whitespace) {
            i += 1;
        }
        matches!(self.input.get(i), Some(b'x' | b'X'))
    }

    /// A step or a repeat group, `depth` groups down.
    fn item(&mut self, depth: usize) -> Result<Item> {
        if !self.at_repeat() {
            return if self
                .peek()
                .is_some_and(|b| b.is_ascii_digit() || b == b'o' || b == b'O')
            {
                self.step().map(Item::Step)
            } else {
                self.err(ParseErrorKind::Expected(Expected::Item))
            };
        }
        let count_at = self.pos;
        if depth == MAX_DEPTH {
            return self.err(ParseErrorKind::TooDeep);
        }
        let count = self.integer()?;
        let count = match u16::try_from(count) {
            Ok(0) => return self.err_at(count_at, ParseErrorKind::ZeroCount),
            Ok(n) => NonZeroU16::new(n).unwrap_or(NonZeroU16::MIN),
            Err(_) => return self.err_at(count_at, ParseErrorKind::TooLarge),
        };
        self.skip_ws();
        self.pos += 1; // the 'x' found by at_repeat
        if !self.eat(b'(') {
            return self.err(ParseErrorKind::Expected(Expected::Open));
        }
        let open_at = self.pos;
        if self.eat(b')') {
            return self.err_at(open_at, ParseErrorKind::EmptyRepeat);
        }
        let mut members = Vec::new();
        loop {
            members.push(if self.at_repeat() {
                self.item(depth + 1)?
            } else {
                Item::Step(self.step()?)
            });
            if self.eat(b')') {
                break;
            }
            if !self.eat(b'+') {
                return self.err(ParseErrorKind::Expected(Expected::PlusOrClose));
            }
        }
        Ok(Item::Repeat(count, members))
    }

    fn step(&mut self) -> Result<Step> {
        self.skip_ws();
        let end = self.end()?;
        if !self.eat(b'@') {
            return self.err(ParseErrorKind::Expected(Expected::At));
        }
        self.skip_ws();
        let target = self.target()?;
        let mut step = Step::new(StepKind::Work, end, target);
        if self.eat(b',') {
            self.skip_ws();
            step.incline = Some(self.incline()?);
        }
        Ok(step)
    }

    fn end(&mut self) -> Result<StepEnd> {
        let start = self.pos;
        if self.eat_word("open") {
            return Ok(StepEnd::Open);
        }
        if !self.peek().is_some_and(|b| b.is_ascii_digit()) {
            return self.err(ParseErrorKind::Expected(Expected::Step));
        }
        // A time has a ':' right after its first number; a distance has a unit.
        let first = self.integer()?;
        if self.peek() == Some(b':') || self.clock_with_point_ahead(&[b"km", b"m"]) {
            let secs = self.clock(first, true)?;
            if secs == 0 {
                return self.err_at(start, ParseErrorKind::ZeroLength);
            }
            return Ok(StepEnd::Time(Duration::from_secs(secs)));
        }
        self.pos = start;
        let (value, unit_at) = self.decimal(3)?;
        self.skip_ws();
        let metres = if self.eat_word("km") {
            value
        } else if self.eat_word("m") {
            if value % 1000 != 0 {
                return self.err_at(unit_at, ParseErrorKind::TooManyDecimals);
            }
            value / 1000
        } else {
            return self.err(ParseErrorKind::Expected(Expected::Unit));
        };
        let Ok(metres) = u32::try_from(metres) else {
            return self.err_at(start, ParseErrorKind::TooLarge);
        };
        if metres == 0 {
            return self.err_at(start, ParseErrorKind::ZeroLength);
        }
        Ok(StepEnd::Distance(Distance::from_metres(metres)))
    }

    /// Reads `:ss` or `:mm:ss` after a first number already read. With `allow_hours` false only
    /// `:ss` is accepted. Returns total seconds.
    fn clock(&mut self, first: u64, allow_hours: bool) -> Result<u64> {
        let second = self.two_digits()?;
        let mut total = first.checked_mul(60).and_then(|m| m.checked_add(second));
        if allow_hours && matches!(self.peek(), Some(b':' | b'.')) {
            let minutes = second;
            let secs = self.two_digits()?;
            total = first
                .checked_mul(3600)
                .and_then(|h| h.checked_add(minutes * 60 + secs));
        }
        match total {
            Some(total) => Ok(total),
            None => self.err(ParseErrorKind::TooLarge),
        }
    }

    /// Reads the separator and exactly two digits below 60.
    fn two_digits(&mut self) -> Result<u64> {
        self.pos += 1; // the separator checked by the caller
        let at = self.pos;
        let digit = |p: &Self, i: usize| {
            p.input
                .get(i)
                .filter(|b| b.is_ascii_digit())
                .map(|b| u64::from(b - b'0'))
        };
        let (Some(tens), Some(ones)) = (digit(self, at), digit(self, at + 1)) else {
            let missing = if digit(self, at).is_some() {
                at + 1
            } else {
                at
            };
            return self.err_at(missing, ParseErrorKind::Expected(Expected::Digit));
        };
        if tens >= 6 {
            return self.err_at(at, ParseErrorKind::FieldOutOfRange);
        }
        self.pos = at + 2;
        Ok(tens * 10 + ones)
    }

    /// Reads ASCII digits as an integer.
    fn integer(&mut self) -> Result<u64> {
        let start = self.pos;
        let mut value: u64 = 0;
        while let Some(b) = self.peek().filter(u8::is_ascii_digit) {
            value = match value
                .checked_mul(10)
                .and_then(|v| v.checked_add(u64::from(b - b'0')))
            {
                Some(v) => v,
                None => return self.err_at(start, ParseErrorKind::TooLarge),
            };
            self.pos += 1;
        }
        if self.pos == start {
            return self.err(ParseErrorKind::Expected(Expected::Digit));
        }
        Ok(value)
    }

    /// Reads `digits[.digits]` as a fixed-point value with `scale` decimals. Returns the value and
    /// the position after the number.
    fn decimal(&mut self, scale: u32) -> Result<(u64, usize)> {
        let start = self.pos;
        let whole = self.integer()?;
        let mut value = whole.checked_mul(10u64.pow(scale));
        if self.peek() == Some(b'.') {
            self.pos += 1;
            let frac_at = self.pos;
            let mut place = 10u64.pow(scale);
            while let Some(b) = self.peek().filter(u8::is_ascii_digit) {
                place /= 10;
                if place == 0 {
                    return self.err_at(frac_at, ParseErrorKind::TooManyDecimals);
                }
                value = value.and_then(|v| v.checked_add(u64::from(b - b'0') * place));
                self.pos += 1;
            }
            if self.pos == frac_at {
                return self.err(ParseErrorKind::Expected(Expected::Digit));
            }
        }
        match value {
            Some(value) => Ok((value, self.pos)),
            None => self.err_at(start, ParseErrorKind::TooLarge),
        }
    }

    fn target(&mut self) -> Result<Target> {
        let start = self.pos;
        if self.eat_word("keep") {
            return Ok(Target::Keep);
        }
        if self.eat_word("none") {
            return Ok(Target::NoTarget {
                speed: DEFAULT_WALKING_SPEED,
            });
        }
        if self.peek() == Some(b'#') {
            self.pos += 1;
            return self.pace_id().map(Target::Named);
        }
        for zone in ZoneKey::ALL {
            if self.eat_word(zone.key()) {
                // The speed of the default table; the owner of the zones replaces it with the
                // zone's own when the workout is prepared.
                return Ok(Target::Zone {
                    zone: ZoneRef::Builtin(zone),
                    speed: default_range(zone).mid_speed(),
                });
            }
        }
        if !self.peek().is_some_and(|b| b.is_ascii_digit()) {
            return self.err(ParseErrorKind::Expected(Expected::Target));
        }
        let first = self.integer()?;
        if self.peek() == Some(b':') || self.clock_with_point_ahead(&[b"km"]) {
            let secs = self.clock(first, false)?;
            return match u16::try_from(secs) {
                Ok(0) => self.err_at(start, ParseErrorKind::ZeroPace),
                Ok(secs) => Ok(Target::Pace(Pace::from_secs_per_km(secs))),
                Err(_) => self.err_at(start, ParseErrorKind::TooLarge),
            };
        }
        self.pos = start;
        let (centi, _) = self.decimal(2)?;
        self.skip_ws();
        if !(self.eat_word("kmh") || self.eat_word("km/h")) {
            return self.err(ParseErrorKind::Expected(Expected::Unit));
        }
        match u16::try_from(centi) {
            Ok(centi) => Ok(Target::Speed(Speed::from_centi_kmh(centi))),
            Err(_) => self.err_at(start, ParseErrorKind::TooLarge),
        }
    }

    /// Whether minutes and seconds typed with a point are next ("5.30" for 5:30): a point,
    /// exactly two digits, and none of `units` after them. With a unit the number is a decimal
    /// ("5.30 kmh", "1.25 km").
    fn clock_with_point_ahead(&self, units: &[&[u8]]) -> bool {
        let digit = |i: usize| self.input.get(i).is_some_and(u8::is_ascii_digit);
        let at = self.pos;
        if self.peek() != Some(b'.') || !digit(at + 1) || !digit(at + 2) || digit(at + 3) {
            return false;
        }
        let mut rest = at + 3;
        while self.input.get(rest).is_some_and(u8::is_ascii_whitespace) {
            rest += 1;
        }
        !units.iter().any(|unit| {
            self.input
                .get(rest..rest + unit.len())
                .is_some_and(|found| found.eq_ignore_ascii_case(unit))
        })
    }

    fn pace_id(&mut self) -> Result<PaceId> {
        let start = self.pos;
        let mut value: u128 = 0;
        while let Some(digit) = self.peek().and_then(|b| char::from(b).to_digit(16)) {
            if self.pos - start == 32 {
                return self.err_at(start, ParseErrorKind::TooLarge);
            }
            value = (value << 4) | u128::from(digit);
            self.pos += 1;
        }
        if self.pos == start {
            return self.err(ParseErrorKind::Expected(Expected::Digit));
        }
        Ok(PaceId::from_u128(value))
    }

    fn incline(&mut self) -> Result<Incline> {
        let start = self.pos;
        let negative = self.peek() == Some(b'-');
        if negative {
            self.pos += 1;
        }
        if !self.peek().is_some_and(|b| b.is_ascii_digit()) {
            return self.err(ParseErrorKind::Expected(Expected::Incline));
        }
        let (deci, _) = self.decimal(1)?;
        if !self.eat(b'%') {
            return self.err(ParseErrorKind::Expected(Expected::Unit));
        }
        let deci = i64::try_from(deci).unwrap_or(i64::MAX);
        let signed = if negative { -deci } else { deci };
        match i16::try_from(signed) {
            Ok(deci) => Ok(Incline::from_deci_percent(deci)),
            Err(_) => self.err_at(start, ParseErrorKind::TooLarge),
        }
    }
}

fn assign_kinds(items: Vec<Item>) -> Vec<Block> {
    let count = items.len();
    items
        .into_iter()
        .enumerate()
        .map(|(i, item)| match item {
            Item::Step(mut step) => {
                step.kind = match i {
                    0 if count > 1 => StepKind::Warmup,
                    i if count > 1 && i + 1 == count => StepKind::Cooldown,
                    _ => StepKind::Work,
                };
                Block::Step(step)
            }
            Item::Repeat(rounds, members) => group(rounds, members),
        })
        .collect()
}

/// The block of one repeat group: a [`Repeat`] when it holds only steps, else an
/// [`OuterRepeat`]. In both the last member is a recovery when it is a single step and the
/// group has two or more members.
fn group(rounds: NonZeroU16, members: Vec<Item>) -> Block {
    let len = members.len();
    let recover_last = |i: usize, step: &mut Step| {
        if len >= 2 && i + 1 == len {
            step.kind = StepKind::Recover;
        }
    };
    if members.iter().any(|m| matches!(m, Item::Repeat(..))) {
        let blocks = members
            .into_iter()
            .enumerate()
            .map(|(i, member)| match member {
                Item::Step(mut step) => {
                    recover_last(i, &mut step);
                    Block::Step(step)
                }
                Item::Repeat(count, inner) => group(count, inner),
            })
            .collect();
        return Block::Outer(OuterRepeat {
            count: rounds,
            blocks,
            skip_last_recovery: true,
        });
    }
    let steps = members
        .into_iter()
        .enumerate()
        .filter_map(|(i, member)| match member {
            Item::Step(mut step) => {
                recover_last(i, &mut step);
                Some(step)
            }
            Item::Repeat(..) => None,
        })
        .collect();
    Block::Repeat(Repeat {
        count: rounds,
        steps,
        skip_last_recovery: true,
    })
}

impl fmt::Display for QuickEntry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write_blocks(f, &self.blocks)
    }
}

fn write_blocks(f: &mut fmt::Formatter<'_>, blocks: &[Block]) -> fmt::Result {
    for (i, block) in blocks.iter().enumerate() {
        if i > 0 {
            f.write_str(" + ")?;
        }
        match block {
            Block::Step(step) => write_step(f, step)?,
            Block::Repeat(repeat) => {
                write!(f, "{}x(", repeat.count)?;
                for (j, step) in repeat.steps.iter().enumerate() {
                    if j > 0 {
                        f.write_str(" + ")?;
                    }
                    write_step(f, step)?;
                }
                f.write_str(")")?;
            }
            Block::Outer(outer) => {
                write!(f, "{}x(", outer.count)?;
                write_blocks(f, &outer.blocks)?;
                f.write_str(")")?;
            }
        }
    }
    Ok(())
}

fn write_step(f: &mut fmt::Formatter<'_>, step: &Step) -> fmt::Result {
    match step.end {
        StepEnd::Time(time) => {
            let secs = time.as_secs();
            if secs >= 3600 {
                write!(f, "{}:{:02}:{:02}", secs / 3600, secs / 60 % 60, secs % 60)?;
            } else {
                write!(f, "{}:{:02}", secs / 60, secs % 60)?;
            }
        }
        StepEnd::Distance(d) => {
            let m = d.metres();
            if m > 0 && m % 1000 == 0 {
                write!(f, "{}km", m / 1000)?;
            } else {
                write!(f, "{m}m")?;
            }
        }
        StepEnd::Open => f.write_str("open")?,
    }
    f.write_str("@")?;
    match step.target {
        Target::Pace(p) => {
            let s = p.secs_per_km();
            write!(f, "{}:{:02}", s / 60, s % 60)?;
        }
        Target::Named(id) => write!(f, "#{:032x}", id.as_u128())?,
        Target::Speed(speed) => {
            write_fixed(f, u64::from(speed.centi_kmh()), 2)?;
            f.write_str("kmh")?;
        }
        Target::Zone {
            zone: ZoneRef::Builtin(zone),
            ..
        } => f.write_str(zone.key())?,
        // A zone of the user's own has no word: its speed is printed, so the text runs
        // anywhere.
        Target::Zone {
            zone: ZoneRef::Custom(_),
            speed,
        } => {
            write_fixed(f, u64::from(speed.centi_kmh()), 2)?;
            f.write_str("kmh")?;
        }
        Target::Keep => f.write_str("keep")?,
        Target::NoTarget { .. } => f.write_str("none")?,
    }
    if let Some(incline) = step.incline {
        let deci = incline.deci_percent();
        f.write_str(",")?;
        if deci < 0 {
            f.write_str("-")?;
        }
        write_fixed(f, u64::from(deci.unsigned_abs()), 1)?;
        f.write_str("%")?;
    }
    Ok(())
}

/// Writes a fixed-point value with `scale` decimals, trailing zeros and a bare point dropped.
fn write_fixed(f: &mut fmt::Formatter<'_>, value: u64, scale: u32) -> fmt::Result {
    let unit = 10u64.pow(scale);
    write!(f, "{}", value / unit)?;
    let mut frac = value % unit;
    if frac == 0 {
        return Ok(());
    }
    let mut digits = scale;
    while frac.is_multiple_of(10) {
        frac /= 10;
        digits -= 1;
    }
    write!(f, ".{frac:0width$}", width = digits as usize)
}

#[cfg(test)]
mod tests;
