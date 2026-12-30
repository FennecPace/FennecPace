//! The map of a route: where its line, its place and the pictures of the map behind it lie on
//! screen, and which of those pictures (tiles) are needed.
//!
//! The usual web map projection: the world is a square of 256 × 2^zoom pixels, cut into tiles
//! of 256 × 256. The whole route is shown, or, during a run, the part around the runner
//! ([`Shown::Around`]). That view stands still while the runner crosses it and jumps on once
//! they come near its edge, so the map is not drawn anew all the time.
//!
//! Steps one after the other whose routes continue each other (a recorded run cut into its
//! kilometres) are shown as the one route they are ([`stretch`]).
//!
//! Without the map's pictures the line is drawn all the same. They come from another service,
//! so they are asked for only once the user has agreed ([`Settings::map_pictures`]), and only
//! for the part of the map that is on screen.
//!
//! [`Settings::map_pictures`]: super::settings::Settings::map_pictures

use std::borrow::Cow;
use std::collections::HashMap;
use std::f64::consts::PI;
use std::fmt::Write as _;
use std::path::PathBuf;
use std::time::Duration;

use fennecpace_core::workout::model::{Block, Step};
use fennecpace_core::workout::route::{Route, RoutePoint};

use super::view::{self, MapTile, RouteView, int};
use super::{App, Command};

/// Size of a tile, pixels.
const TILE: f64 = 256.0;

/// Closest and widest zoom shown.
const ZOOM: (f64, f64) = (1.0, 17.0);

/// The zoom around the runner: about 2 m to a pixel.
const NEAR_ZOOM: f64 = 16.0;

/// Room between the whole route and the edge, pixels.
const MARGIN: f64 = 24.0;

/// The part of the map's shorter side the runner crosses before the view moves on.
const CHUNK: f64 = 0.4;

/// Least height difference the hills are drawn over, 0.1 m, so a flat route looks flat.
const LEAST_RELIEF_DM: i32 = 300;

/// Most tiles asked for at once: more than the largest window shows.
const MAX_TILES: usize = 150;

/// How long a tile that could not be loaded is left alone.
const RETRY: Duration = Duration::from_secs(30);

/// Largest side of a map, pixels.
const MAX_SIDE: i32 = 4096;

/// Shown on the map while its pictures cannot be loaded.
pub const NOT_LOADED: &str = "The map could not be loaded.";

/// One picture of the map.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TileId {
    /// Zoom, 0 to 19.
    pub zoom: u8,
    /// Column from the west.
    pub x: u32,
    /// Row from the north.
    pub y: u32,
}

/// A tile that was asked for: where its picture is, or why there is none.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TileReport {
    /// The tile.
    pub id: TileId,
    /// Its picture's file.
    pub file: Result<PathBuf, String>,
}

/// The screen a map is on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place {
    /// The run screen.
    Run,
    /// The workout editor.
    Editor,
}

/// The size of a map and of the hills under it, pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Size {
    /// Width of both.
    pub width: i32,
    /// Height of the map.
    pub map: i32,
    /// Height of the hills.
    pub hills: i32,
}

/// What a map is asked to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MapIntent {
    /// The map is this large now.
    Sized(Place, Size),
    /// Load the map's pictures from now on.
    LoadPictures,
    /// Run screen: the whole route, or the part around the runner.
    ToggleWhole,
    /// The editor row marked on screen: its part of the route is marked too.
    Marked(Option<usize>),
}

/// Which part of a route is shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Shown {
    Whole,
    /// Around this place, metres from the start.
    Around(u32),
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Tile {
    Asked,
    Ready(PathBuf),
    /// Failed at this time since the start of the app.
    Failed(Duration),
}

/// The maps' state.
#[derive(Debug, Default)]
pub(super) struct Maps {
    run: Size,
    editor: Size,
    /// The marked row of the editor.
    marked: Option<usize>,
    /// The run screen shows the whole route.
    whole: bool,
    tiles: HashMap<TileId, Tile>,
    /// This platform can load and keep tiles.
    available: bool,
}

/// The part of the world on screen: a zoom, and the left and top edge in pixels of that zoom.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Frame {
    zoom: f64,
    left: f64,
    top: f64,
    width: f64,
    height: f64,
}

/// A place in the world's square, 0 to 1 from the north-west corner.
fn unit(lat: f64, lon: f64) -> (f64, f64) {
    let lat = lat.to_radians();
    (
        (lon + 180.0) / 360.0,
        (1.0 - (lat.tan() + 1.0 / lat.cos()).ln() / PI) / 2.0,
    )
}

fn unit_of(point: &RoutePoint) -> (f64, f64) {
    unit(f64::from(point.lat_e5) / 1e5, f64::from(point.lon_e5) / 1e5)
}

/// `value` rounded, inside the numbers a pixel can have.
#[allow(clippy::cast_possible_truncation, reason = "clamped first")]
fn px(value: f64) -> i32 {
    value.round().clamp(-1e6, 1e6) as i32
}

impl Frame {
    fn new(route: &Route, shown: Shown, size: Size) -> Self {
        let (width, height) = (f64::from(size.width), f64::from(size.map));
        let (zoom, (x, y)) = match shown {
            Shown::Whole => {
                let (mut low, mut high) = ((1.0_f64, 1.0_f64), (0.0_f64, 0.0_f64));
                for (x, y) in route.points().iter().map(unit_of) {
                    low = (low.0.min(x), low.1.min(y));
                    high = (high.0.max(x), high.1.max(y));
                }
                let room = |side: f64| (side - 2.0 * MARGIN).max(side / 2.0);
                let across = (room(width) / (high.0 - low.0).max(1e-9))
                    .min(room(height) / (high.1 - low.1).max(1e-9));
                let zoom = (across / TILE).log2().clamp(ZOOM.0, ZOOM.1);
                (zoom, ((low.0 + high.0) / 2.0, (low.1 + high.1) / 2.0))
            }
            Shown::Around(metres) => {
                let (lat, _) = route.place_at(metres);
                let world_m = 40_075_016.7 * lat.to_radians().cos();
                let metres_per_px = world_m / (TILE * NEAR_ZOOM.exp2());
                let chunk = (width.min(height) * CHUNK * metres_per_px).max(20.0);
                let middle = ((f64::from(metres) / chunk).floor() + 0.5) * chunk;
                let (lat, lon) = route.place_at(px(middle).unsigned_abs());
                (NEAR_ZOOM, unit(lat, lon))
            }
        };
        let world = TILE * zoom.exp2();
        Self {
            zoom,
            left: x * world - width / 2.0,
            top: y * world - height / 2.0,
            width,
            height,
        }
    }

    fn at(&self, (x, y): (f64, f64)) -> (f64, f64) {
        let world = TILE * self.zoom.exp2();
        (x * world - self.left, y * world - self.top)
    }

    /// The tiles that cover the frame: each with its left, top, right and bottom edge.
    fn tiles(&self) -> Vec<(TileId, [i32; 4])> {
        let zoom = self.zoom.round();
        let side = TILE * (self.zoom - zoom).exp2();
        let count = px(zoom.exp2());
        let cells = |from: f64, length: f64| {
            px((from / side).floor())..=px(((from + length) / side).ceil()) - 1
        };
        let edge = |cell: i32, from: f64| px(f64::from(cell) * side - from);
        let zoom = u8::try_from(px(zoom)).unwrap_or(0);
        cells(self.top, self.height)
            .filter(|row| (0..count).contains(row))
            .flat_map(|row| cells(self.left, self.width).map(move |column| (column, row)))
            .take(MAX_TILES)
            .map(|(column, row)| {
                let id = TileId {
                    zoom,
                    x: column.rem_euclid(count).unsigned_abs(),
                    y: row.unsigned_abs(),
                };
                let edges = [
                    edge(column, self.left),
                    edge(row, self.top),
                    edge(column + 1, self.left),
                    edge(row + 1, self.top),
                ];
                (id, edges)
            })
            .collect()
    }

    /// The route as path commands, from and up to these metres if given. Parts that do not touch the
    /// frame and points closer than a pixel to the last are left out.
    fn line(&self, route: &Route, from: Option<u32>, until: Option<u32>) -> String {
        let place = |m: u32| {
            let (lat, lon) = route.place_at(m);
            unit(lat, lon)
        };
        let places = route
            .points()
            .iter()
            .skip_while(|p| from.is_some_and(|m| p.metres <= m))
            .take_while(|p| until.is_none_or(|m| p.metres < m))
            .map(unit_of);
        let places = from
            .map(place)
            .into_iter()
            .chain(places)
            .chain(until.map(place))
            .map(|place| self.at(place));
        let outside = |a: (f64, f64), b: (f64, f64)| {
            let far = MARGIN;
            (a.0 < -far && b.0 < -far)
                || (a.1 < -far && b.1 < -far)
                || (a.0 > self.width + far && b.0 > self.width + far)
                || (a.1 > self.height + far && b.1 > self.height + far)
        };
        let mut out = String::new();
        let mut last: Option<(f64, f64)> = None;
        let mut drawn = false;
        for place in places {
            let Some(from) = last else {
                last = Some(place);
                continue;
            };
            if (place.0 - from.0).abs() < 1.0 && (place.1 - from.1).abs() < 1.0 {
                continue;
            }
            if outside(from, place) {
                drawn = false;
            } else {
                if !drawn {
                    let _ = write!(out, "M {:.1} {:.1} ", from.0, from.1);
                }
                let _ = write!(out, "L {:.1} {:.1} ", place.0, place.1);
                drawn = true;
            }
            last = Some(place);
        }
        out
    }
}

/// The hills as a filled shape, `size.width` by `size.hills` pixels, as path commands.
fn hills(route: &Route, size: Size) -> String {
    let heights = || route.points().iter().map(|p| p.height_dm);
    let (low, high) = (heights().min().unwrap_or(0), heights().max().unwrap_or(0));
    let relief = f64::from((high - low).max(LEAST_RELIEF_DM));
    let (width, height) = (f64::from(size.width), f64::from(size.hills));
    let length = f64::from(route.length().metres()).max(1.0);
    let mut out = format!("M 0 {height:.1} ");
    let mut last = f64::MIN;
    for point in route.points() {
        let x = f64::from(point.metres) / length * width;
        if x - last < 1.0 && point.metres != route.length().metres() {
            continue;
        }
        last = x;
        // A strip stays under the lowest point, so there is always something to see.
        let up = 0.15 + 0.8 * f64::from(point.height_dm - low) / relief;
        let _ = write!(out, "L {x:.1} {:.1} ", height * (1.0 - up));
    }
    let _ = write!(out, "L {width:.1} {height:.1} Z");
    out
}

/// The route shown for the step at `current`: its own, joined with those of the steps before and
/// after it that continue it, and how far from the start of it the step begins, metres. Each of
/// `steps` with its route and whether it stands alone, outside of a repeat: the rounds of a
/// repeat are not joined, a loop would lie on itself.
fn stretch<'a>(
    steps: impl Iterator<Item = (Option<&'a Route>, bool)>,
    current: usize,
) -> Option<(Cow<'a, Route>, u32)> {
    let mut pieces: Vec<&Route> = Vec::new();
    let mut before = 0_u32;
    // The last piece stands alone.
    let mut open = false;
    for (index, (route, alone)) in steps.enumerate() {
        let goes_on = open
            && alone
            && pieces
                .last()
                .zip(route)
                .is_some_and(|(last, next)| last.leads_into(next));
        if !goes_on {
            if index > current {
                break;
            }
            pieces.clear();
            before = 0;
        }
        open = alone;
        if let Some(route) = route {
            pieces.push(route);
            if index < current {
                before = before.saturating_add(route.length().metres());
            }
        }
    }
    match pieces.as_slice() {
        [] => None,
        [only] => Some((Cow::Borrowed(*only), before)),
        pieces => Some((Cow::Owned(Route::joined(pieces)), before)),
    }
}

/// Where a part of a route begins and ends, metres from the route's start.
type Part = (u32, u32);

/// The position among the steps of `blocks` of the step in editor row `row`; `None` for a header.
fn step_in_row(blocks: &[Block], row: usize) -> Option<usize> {
    /// The rows of `blocks`: whether each is a step.
    fn rows(blocks: &[Block], out: &mut Vec<bool>) {
        for block in blocks {
            out.push(matches!(block, Block::Step(_)));
            match block {
                Block::Step(_) => {}
                Block::Repeat(repeat) => out.extend(repeat.steps.iter().map(|_| true)),
                Block::Outer(outer) => rows(&outer.blocks, out),
            }
        }
    }
    let mut steps = Vec::new();
    rows(blocks, &mut steps);
    steps.get(row).filter(|step| **step)?;
    Some(steps[..row].iter().filter(|step| **step).count())
}

/// The route the editor shows: the one the step in row `marked` is on, with where that step
/// begins and ends on it, else the first of the workout.
fn route_of(blocks: &[Block], marked: Option<usize>) -> Option<(Cow<'_, Route>, Option<Part>)> {
    let steps = || {
        blocks.iter().flat_map(|block| {
            let alone = matches!(block, Block::Step(_));
            let steps = block.steps().into_iter();
            steps.map(move |step| (step.route.as_deref(), alone))
        })
    };
    let first = steps().position(|(route, _)| route.is_some())?;
    let of_marked = marked
        .and_then(|row| step_in_row(blocks, row))
        .and_then(|index| Some((index, steps().nth(index)?.0?)));
    let (route, before) = stretch(steps(), of_marked.map_or(first, |(index, _)| index))?;
    let part = of_marked
        .map(|(_, own)| (before, before.saturating_add(own.length().metres())))
        // The whole route needs no mark.
        .filter(|(from, to)| *from > 0 || *to < route.length().metres());
    Some((route, part))
}

impl Maps {
    fn view(&self, route: &Route, size: Size, at: Option<u32>, pictures: bool) -> RouteView {
        let length = route.length().metres();
        let mut view = RouteView {
            visible: true,
            length_m: int(length),
            climb_m: int(route.climb()),
            has_hills: route.has_heights(),
            can_load: self.available && !pictures,
            whole: self.whole,
            ..RouteView::default()
        };
        if size.width <= 0 || size.map <= 0 {
            return view;
        }
        let frame = Frame::new(route, self.shown(at), size);
        if pictures {
            for (id, [left, top, right, bottom]) in frame.tiles() {
                match self.tiles.get(&id) {
                    Some(Tile::Ready(file)) => view.tiles.push(MapTile {
                        left,
                        top,
                        width: right - left,
                        height: bottom - top,
                        file: file.clone(),
                    }),
                    Some(Tile::Failed(_)) => NOT_LOADED.clone_into(&mut view.note),
                    Some(Tile::Asked) | None => {}
                }
            }
        }
        view.line = frame.line(route, None, None);
        let spot = |metres: u32| {
            let (lat, lon) = route.place_at(metres);
            let (x, y) = frame.at(unit(lat, lon));
            view::MapSpot { x: px(x), y: px(y) }
        };
        view.start = spot(0);
        view.end = spot(length);
        if let Some(at) = at {
            let at = at.min(length);
            view.done = frame.line(route, None, Some(at));
            view.on_way = true;
            view.here = spot(at);
            view.here_m = int(at);
            view.hills_here = px(f64::from(at) / f64::from(length.max(1)) * f64::from(size.width));
        }
        if route.has_heights() && size.hills > 0 {
            view.hills = hills(route, size);
        }
        view
    }

    const fn shown(&self, at: Option<u32>) -> Shown {
        match at {
            Some(at) if !self.whole => Shown::Around(at),
            _ => Shown::Whole,
        }
    }

    /// The tiles of a map that are neither here nor asked for.
    fn missing(&self, route: &Route, size: Size, at: Option<u32>, now: Duration) -> Vec<TileId> {
        if size.width <= 0 || size.map <= 0 {
            return Vec::new();
        }
        Frame::new(route, self.shown(at), size)
            .tiles()
            .into_iter()
            .map(|(id, _)| id)
            .filter(|id| match self.tiles.get(id) {
                None => true,
                Some(Tile::Failed(then)) => now.saturating_sub(*then) >= RETRY,
                Some(Tile::Asked | Tile::Ready(_)) => false,
            })
            .collect()
    }
}

impl App {
    /// The same model on a platform that can load the map's pictures and keep them.
    #[must_use]
    pub const fn with_map_pictures(mut self, available: bool) -> Self {
        self.maps.available = available;
        self
    }

    /// The step of the run that is on a route, the route it is shown on, and how far on it the
    /// runner is.
    fn step_on_route(&self) -> Option<(&Step, Cow<'_, Route>, u32)> {
        let w = self.run.as_ref()?.workout.as_ref()?;
        let step = w.engine.current_step()?;
        let own = step.route.as_deref()?.length().metres();
        let snapshot = w.engine.snapshot();
        let steps = w.engine.plan().steps();
        let (route, before) = stretch(
            steps.map(|s| (s.step.route.as_deref(), s.repeat.is_none())),
            usize::try_from(snapshot.current?.index).ok()?,
        )?;
        let at = before.saturating_add(snapshot.step_distance.metres().min(own));
        Some((step, route, at))
    }

    /// The map of the run screen; not visible in a step without a route.
    pub(super) fn run_route_view(&self) -> RouteView {
        let Some((step, route, at)) = self.step_on_route() else {
            return RouteView::default();
        };
        let held = step.follows_hills()
            && self
                .run
                .as_ref()
                .and_then(|r| r.workout.as_ref())
                .is_some_and(|w| w.engine.snapshot().incline_overridden);
        RouteView {
            held,
            ..self
                .maps
                .view(&route, self.maps.run, Some(at), self.settings.map_pictures)
        }
    }

    fn editor_route(&self) -> Option<(Cow<'_, Route>, Option<Part>)> {
        route_of(&self.catalogue.selected()?.workout.blocks, self.maps.marked)
    }

    /// The map of the selected workout's (first) route.
    pub(super) fn editor_route_view(&self) -> RouteView {
        self.editor_route()
            .map_or_else(RouteView::default, |(route, part)| {
                let size = self.maps.editor;
                let mut view = self
                    .maps
                    .view(&route, size, None, self.settings.map_pictures);
                if let Some((from, to)) = part.filter(|_| size.width > 0 && size.map > 0) {
                    let length = f64::from(route.length().metres().max(1));
                    let across = |m: u32| px(f64::from(m) / length * f64::from(size.width));
                    view.part =
                        Frame::new(&route, Shown::Whole, size).line(&route, Some(from), Some(to));
                    view.hills_part = view::MapSpot {
                        x: across(from),
                        y: across(to),
                    };
                }
                view
            })
    }

    pub(super) fn map_intent(&mut self, intent: MapIntent) {
        match intent {
            MapIntent::Sized(place, size) => {
                let size = Size {
                    width: size.width.clamp(0, MAX_SIDE),
                    map: size.map.clamp(0, MAX_SIDE),
                    hills: size.hills.clamp(0, MAX_SIDE),
                };
                match place {
                    Place::Run => self.maps.run = size,
                    Place::Editor => self.maps.editor = size,
                }
            }
            MapIntent::Marked(row) => self.maps.marked = row,
            MapIntent::LoadPictures => {
                if self.maps.available {
                    self.change_settings(|s| s.map_pictures = true);
                }
            }
            MapIntent::ToggleWhole => self.maps.whole = !self.maps.whole,
        }
    }

    pub(super) fn tile_loaded(&mut self, report: TileReport) {
        let tile = match report.file {
            Ok(file) => Tile::Ready(file),
            Err(_) => Tile::Failed(self.uptime),
        };
        self.maps.tiles.insert(report.id, tile);
    }

    /// Asks for the pictures of the map on screen that are not here yet: the run's during a
    /// run, else the editor's.
    pub(super) fn want_tiles(&mut self) {
        if !self.maps.available || !self.settings.map_pictures {
            return;
        }
        let missing = if self.run.is_some() {
            self.step_on_route()
                .map_or_else(Vec::new, |(_, route, at)| {
                    self.maps
                        .missing(&route, self.maps.run, Some(at), self.uptime)
                })
        } else {
            self.editor_route().map_or_else(Vec::new, |(route, _)| {
                self.maps
                    .missing(&route, self.maps.editor, None, self.uptime)
            })
        };
        if missing.is_empty() {
            return;
        }
        for id in &missing {
            self.maps.tiles.insert(*id, Tile::Asked);
        }
        self.out.push(Command::LoadTiles(missing));
    }

    /// The user set the incline by hand on a route: it stays there until the step ends or the
    /// user goes back to the hills, or the next hill would undo it a few metres on.
    pub(super) fn hold_incline(&mut self) {
        if let Some(run) = &mut self.run
            && let Some(w) = &mut run.workout
            && w.engine.current_step().is_some_and(Step::follows_hills)
        {
            w.console_override(super::toasts::Axis::Incline);
        }
    }

    /// Back to the route's hills after [`Self::hold_incline`] or a change on the console.
    pub(super) fn follow_hills(&mut self) {
        if self.can_request()
            && let Some(run) = &mut self.run
            && let Some(w) = &mut run.workout
            && w.engine.incline_to_plan().is_ok()
        {
            w.sent_incline = None;
        }
    }
}

#[cfg(test)]
mod tests;
