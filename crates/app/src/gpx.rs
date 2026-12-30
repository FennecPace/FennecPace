//! `.gpx` files: routes and recorded tracks, as watches, bike computers and route planners write
//! them. Every track of a file (`trk`, its segments one after the other) and every planned route
//! (`rte`) becomes a workout of one step that is run on that [`Route`].
//!
//! Places, heights and times are read, nothing else: no heart rates, no waypoints.
//!
//! # The pace of a recorded run
//!
//! A track with usable times ([`Timing`]) can also be run as it was once: the whole way at its
//! average pace, or a step for every km at the pace of that km ([`Paced`]); the user chooses in
//! the import sheet. Pauses do not count. A last piece under 100 m belongs to the one before.
//! A track so long that this makes more steps than a workout may have gets longer pieces. Times
//! that are missing, broken or run backwards refuse nothing: that track then only has its way.
//!
//! # A file from another person is hostile input
//!
//! At most [`MAX_FILE_BYTES`], no document type declaration (so no entity expansion), at most
//! [`MAX_NODES`] XML nodes and [`MAX_WORKOUTS`] tracks; the finished step passes
//! [`check_blocks`] like those of every other import.

use std::path::Path;

use fennecpace_core::units::Pace;
use fennecpace_core::workout::model::{Block, Step, Target};
use fennecpace_core::workout::route::{MIN_LENGTH_M, Route, Timing, TrackPoint};
use fennecpace_scan::time::iso_millis;
use roxmltree::{Document, Node, ParsingOptions};

use crate::ext::{PathExt as _, StrExt as _};
use crate::model::fields::{MAX_NAME_CHARS, clean};
use crate::workout_file::{
    Incoming, MAX_PACE_S_PER_KM, MAX_STEPS, MAX_WORKOUTS, MIN_PACE_S_PER_KM, Paced, WorkoutFile,
    check_blocks,
};

/// The file's extension, without the dot.
pub const EXTENSION: &str = "gpx";

/// Largest file read: 20 MB. A day's run recorded every second takes about 10 MB.
pub const MAX_FILE_BYTES: u64 = 20 * 1024 * 1024;

/// Most XML nodes read from one file.
const MAX_NODES: u32 = 2_000_000;

/// Lengths of the pieces a run is cut into, km: the first that makes few enough steps.
const PIECES_KM: [u32; 4] = [1, 2, 5, 10];

const NOT_GPX: &str = "this is not a GPX file";

/// Whether `file_name` has this file's extension.
#[must_use]
pub fn is_gpx_file_name(file_name: &str) -> bool {
    file_name.has_extension(EXTENSION)
}

/// Reads and checks the file at `path`; `file_name` names a track without a name of its own.
///
/// # Errors
///
/// It cannot be read, is too big, is not text or fails [`parse`].
pub fn read(path: &Path, file_name: &str) -> Result<WorkoutFile, String> {
    let text = path.read_text(MAX_FILE_BYTES, "a GPX file", NOT_GPX)?;
    let base = file_name.rsplit(['/', '\\']).next().unwrap_or(file_name);
    parse(&text, base.rsplit_once('.').map_or(base, |(stem, _)| stem))
}

/// Reads a file's text. A track that cannot be run is listed with the reason, the others can
/// be imported. `fallback` names a track without a name.
///
/// # Errors
///
/// What is wrong with the file as a whole, in plain words: not this kind of file, no track, too
/// many.
pub fn parse(text: &str, fallback: &str) -> Result<WorkoutFile, String> {
    let text = text.without_bom().trim();
    if text.is_empty() {
        return Err("the file is empty".to_owned());
    }
    let options = ParsingOptions {
        allow_dtd: false,
        nodes_limit: MAX_NODES,
        ..ParsingOptions::default()
    };
    let document =
        Document::parse_with_options(text, options).map_err(|e| format!("{NOT_GPX} ({e})"))?;
    let root = document.root_element();
    if !root.has_tag_name("gpx") {
        return Err(NOT_GPX.to_owned());
    }
    let tracks: Vec<_> = root
        .children()
        .filter(|n| n.has_tag_name("trk") || n.has_tag_name("rte"))
        .collect();
    if tracks.is_empty() {
        return Err("it holds no track or route".to_owned());
    }
    if tracks.len() > MAX_WORKOUTS {
        return Err(format!(
            "the file holds {} tracks; at most {MAX_WORKOUTS} can be imported at once",
            tracks.len()
        ));
    }
    let title = root
        .children()
        .find(|n| n.has_tag_name("metadata"))
        .and_then(|n| name_of(&n))
        .unwrap_or_else(|| clean(fallback, MAX_NAME_CHARS));
    let routes: Vec<_> = tracks.iter().map(route).collect();
    let longest = routes
        .iter()
        .flatten()
        .filter(|(_, timing)| timing.is_some())
        .map(|(route, _)| route.length().metres())
        .max()
        .unwrap_or(0);
    let piece_km = piece_km(longest);
    let workouts = tracks
        .iter()
        .zip(routes)
        .map(|(track, read)| {
            let name = name_of(track).unwrap_or_else(|| title.clone());
            let (blocks, paced) = match read {
                Ok((route, timing)) => {
                    let paced = timing.and_then(|t| paced(&route, &t, piece_km));
                    let blocks = vec![Block::Step(Step::on_route(route))];
                    (check_blocks(&blocks).map(|()| blocks), paced)
                }
                Err(why) => (Err(why), None),
            };
            Incoming {
                name,
                paced: paced.filter(|_| blocks.is_ok()).map(Box::new),
                blocks,
            }
        })
        .collect();
    Ok(WorkoutFile { workouts })
}

fn name_of(node: &Node<'_, '_>) -> Option<String> {
    let name = node.children().find(|n| n.has_tag_name("name"))?.text()?;
    Some(clean(name, MAX_NAME_CHARS)).filter(|name| !name.is_empty())
}

/// The way of a `trk` or `rte`, and how fast it was run, if its times say so.
fn route(track: &Node<'_, '_>) -> Result<(Route, Option<Timing>), String> {
    let mut points = Vec::new();
    if track.has_tag_name("rte") {
        add_points(track, "rtept", &mut points)?;
    } else {
        for segment in track.children().filter(|n| n.has_tag_name("trkseg")) {
            add_points(&segment, "trkpt", &mut points)?;
        }
    }
    let route = Route::from_track(&points).map_err(|e| e.to_string())?;
    Ok((route, Timing::from_track(&points)))
}

/// The pieces for a run of `metres`: as short as the steps of a workout allow.
fn piece_km(metres: u32) -> u32 {
    let most = u32::try_from(MAX_STEPS).unwrap_or(u32::MAX);
    PIECES_KM
        .into_iter()
        .find(|km| metres.div_ceil(km * 1000) <= most)
        .unwrap_or(PIECES_KM[PIECES_KM.len() - 1])
}

/// Where the pieces of a way of `metres` begin and end.
fn pieces(metres: u32, piece_km: u32) -> Vec<(u32, u32)> {
    let piece = piece_km * 1000;
    let mut count = metres / piece;
    if metres % piece >= MIN_LENGTH_M || count == 0 {
        count += 1;
    }
    (0..count)
        .map(|i| {
            (
                i * piece,
                if i + 1 == count {
                    metres
                } else {
                    (i + 1) * piece
                },
            )
        })
        .collect()
}

/// What the hills of a piece are like, as the note of its step: "Uphill 4 %, up to 12 %". The
/// first figure is the whole piece from its start to its end, the second its steepest stretch.
fn hills_note(route: &Route) -> Option<String> {
    let (first, last) = (route.points().first()?, route.points().last()?);
    if !route.has_heights() {
        return None;
    }
    let whole = |deci: i32| (deci.abs() + 5) / 10 * deci.signum();
    // Decimetres over metres are tenths; times 100 they are 0.1 %.
    let metres = i32::try_from(route.length().metres()).ok()?.max(1);
    let mean = whole((last.height_dm - first.height_dm) * 100 / metres);
    let (up, down) = route.incline_range();
    let (up, down) = (
        whole(i32::from(up.deci_percent())),
        whole(i32::from(down.deci_percent())),
    );
    let sloped = |name: &str, steepest: i32| {
        let mean = mean.abs();
        if steepest > mean + 1 {
            format!("{name} {mean} %, up to {steepest} %")
        } else {
            format!("{name} {mean} %")
        }
    };
    Some(match mean {
        1.. => sloped("Uphill", up),
        ..=-1 => sloped("Downhill", -down),
        0 if up >= 2 || down <= -2 => format!("Up and down, {down} to {up} %"),
        0 => "Flat".to_owned(),
    })
}

/// `route` at the pace it was run at.
fn paced(route: &Route, timing: &Timing, piece_km: u32) -> Option<Paced> {
    let metres = route.length().metres();
    let average = timing.pace(0, metres)?;
    let step = |route: Route, pace: Pace| {
        let held = pace
            .secs_per_km()
            .clamp(MIN_PACE_S_PER_KM, MAX_PACE_S_PER_KM);
        Block::Step(Step {
            target: Target::Pace(Pace::from_secs_per_km(held)),
            ..Step::on_route(route)
        })
    };
    let at_average = vec![step(route.clone(), average)];
    let by_piece = pieces(metres, piece_km)
        .into_iter()
        .map(|(from, to)| {
            // A piece without a pace of its own was only stood in.
            let pace = timing.pace(from, to).unwrap_or(average);
            let piece = route.cut(from, to).ok()?;
            let note = hills_note(&piece);
            let Block::Step(on_it) = step(piece, pace) else {
                return None;
            };
            Some(Block::Step(Step { note, ..on_it }))
        })
        .collect::<Option<Vec<_>>>()?;
    check_blocks(&at_average).ok()?;
    check_blocks(&by_piece).ok()?;
    Some(Paced {
        average,
        at_average,
        by_piece,
        piece_km,
    })
}

/// The points of `line`, after a gap if there are some already.
fn add_points(line: &Node<'_, '_>, tag: &str, points: &mut Vec<TrackPoint>) -> Result<(), String> {
    let mut gap = !points.is_empty();
    for node in line.children().filter(|n| n.has_tag_name(tag)) {
        let degrees = |name: &str| {
            node.attribute(name)
                .and_then(|v| v.trim().parse::<f64>().ok())
                .filter(|v| v.is_finite())
                .ok_or_else(|| "a point of the route has no usable place".to_owned())
        };
        let text = |name: &str| node.children().find(|n| n.has_tag_name(name))?.text();
        points.push(TrackPoint {
            lat: degrees("lat")?,
            lon: degrees("lon")?,
            height: text("ele").and_then(|t| t.trim().parse::<f64>().ok()),
            gap: std::mem::take(&mut gap),
            time_ms: text("time").and_then(iso_millis),
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests;
