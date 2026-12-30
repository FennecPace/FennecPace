#![expect(
    clippy::expect_used,
    clippy::panic,
    reason = "test code: a failed expectation is a failed test"
)]

use std::fmt::Write as _;

use fennecpace_core::workout::model::{StepEnd, Target};

use super::*;

/// `count` points going north, about 11 m apart, each `rise` metres higher than the last.
fn points(tag: &str, count: u32, rise: Option<f64>) -> String {
    let mut out = String::new();
    for i in 0..count {
        let lat = 47.0 + f64::from(i) * 0.0001;
        let _ = write!(out, "<{tag} lat=\"{lat}\" lon=\"8.5\">");
        if let Some(rise) = rise {
            let _ = write!(out, "<ele>{}</ele>", 400.0 + f64::from(i) * rise);
        }
        let _ = write!(out, "<time>2026-01-01T00:00:00Z</time></{tag}>");
    }
    out
}

fn gpx(inside: &str) -> String {
    format!(
        "<?xml version=\"1.0\"?>\n<gpx version=\"1.1\" \
         xmlns=\"http://www.topografix.com/GPX/1/1\">{inside}</gpx>"
    )
}

fn step(incoming: &Incoming) -> &Step {
    match incoming.blocks.as_deref() {
        Ok([Block::Step(step)]) => step,
        other => panic!("one step: {other:?}"),
    }
}

#[test]
fn a_track_becomes_one_step_on_its_hills() {
    let text = gpx(&format!(
        "<trk><name>Hill</name><trkseg>{}</trkseg></trk>",
        points("trkpt", 101, Some(0.5))
    ));
    let file = parse(&text, "file").expect("read");
    assert_eq!(file.workouts.len(), 1);
    assert_eq!(file.workouts[0].name, "Hill");
    let step = step(&file.workouts[0]);
    let StepEnd::Distance(length) = step.end else {
        panic!("ends by distance");
    };
    assert!((1110..=1114).contains(&length.metres()), "{length:?}");
    assert_eq!(step.target, Target::Keep, "the pace is the runner's");
    // 0.5 m up every 11.1 m.
    let middle = step.incline_at(500).map(|i| i.deci_percent());
    assert_eq!(middle, Some(45));
}

#[test]
fn segments_join_without_the_way_between_them() {
    let far = points("trkpt", 11, None).replace("lon=\"8.5\"", "lon=\"9.5\"");
    let text = gpx(&format!(
        "<trk><trkseg>{}</trkseg><trkseg>{far}</trkseg></trk>",
        points("trkpt", 11, None)
    ));
    let file = parse(&text, "Morning loop").expect("read");
    assert_eq!(
        file.workouts[0].name, "Morning loop",
        "named after the file"
    );
    let StepEnd::Distance(length) = step(&file.workouts[0]).end else {
        panic!("ends by distance");
    };
    assert!((220..=224).contains(&length.metres()), "{length:?}");
}

#[test]
fn a_planned_route_without_heights_is_flat() {
    let text = gpx(&format!(
        "<metadata><name> Plan </name></metadata><rte>{}</rte>",
        points("rtept", 30, None)
    ));
    let file = parse(&text, "x").expect("read");
    assert_eq!(file.workouts[0].name, "Plan");
    assert_eq!(step(&file.workouts[0]).incline_at(0), None);
}

#[test]
fn a_bad_track_is_listed_and_the_others_are_kept() {
    let good = format!("<trk><trkseg>{}</trkseg></trk>", points("trkpt", 30, None));
    let text = gpx(&format!(
        "{good}<trk><name>Short</name><trkseg>{}</trkseg></trk>\
         <trk><name>Nowhere</name><trkseg><trkpt lat=\"NaN\" lon=\"1\"/></trkseg></trk>",
        points("trkpt", 3, None)
    ));
    let file = parse(&text, "x").expect("read");
    let why = |i: usize| file.workouts[i].blocks.clone().expect_err("refused");
    assert!(file.workouts[0].blocks.is_ok());
    assert_eq!(why(1), "the route is shorter than 100 m");
    assert_eq!(why(2), "a point of the route has no usable place");
}

#[test]
fn other_files_are_refused_in_plain_words() {
    let why = |text: &str| parse(text, "x").expect_err("refused");
    assert_eq!(why(" "), "the file is empty");
    assert!(why("{}").starts_with(NOT_GPX));
    assert_eq!(why("<workout_file/>"), NOT_GPX);
    assert_eq!(
        why(&gpx("<wpt lat=\"1\" lon=\"1\"/>")),
        "it holds no track or route"
    );
    let bomb = "<!DOCTYPE gpx [<!ENTITY a \"aaaa\">]><gpx>&a;</gpx>";
    assert!(why(bomb).starts_with(NOT_GPX));
    let many = gpx(&"<trk/>".repeat(MAX_WORKOUTS + 1));
    assert!(why(&many).contains("at most 100"));
}

/// A track of about 11 m a point, each reached after the seconds `secs` gives.
fn timed(count: u32, secs: impl Fn(u32) -> u32) -> String {
    let mut out = String::from("<trk><trkseg>");
    for i in 0..count {
        let (lat, at) = (47.0 + f64::from(i) * 0.0001, secs(i));
        let _ = write!(
            out,
            "<trkpt lat=\"{lat}\" lon=\"8.5\"><ele>{}</ele>\
             <time>2026-01-01T{:02}:{:02}:{:02}.000Z</time></trkpt>",
            400.0 + f64::from(i) * 0.5,
            at / 3600,
            at / 60 % 60,
            at % 60
        );
    }
    out + "</trkseg></trk>"
}

fn metres_and_paces(blocks: &[Block]) -> Vec<(u32, u16)> {
    blocks
        .iter()
        .map(|block| match block {
            Block::Step(Step {
                end: StepEnd::Distance(d),
                target: Target::Pace(p),
                route: Some(route),
                ..
            }) => {
                assert_eq!(route.length(), *d, "each step has its part of the way");
                assert!(route.has_heights());
                (d.metres(), p.secs_per_km())
            }
            other => panic!("a step on a route at a pace: {other:?}"),
        })
        .collect()
}

#[test]
fn a_recorded_run_offers_its_pace_per_km_and_on_average() {
    // 2.5 km: 4 s a point, 5 s after the first km, and five minutes on the spot at 1.1 km.
    let track = timed(226, |i| {
        i * 4 + i.saturating_sub(90) + if i > 100 { 300 } else { 0 }
    });
    let file = parse(&gpx(&track), "x").expect("read");
    assert_eq!(step(&file.workouts[0]).target, Target::Keep);
    let paced = file.workouts[0].paced.as_deref().expect("times");
    assert_eq!(paced.piece_km, 1);
    let pieces = metres_and_paces(&paced.by_piece);
    assert_eq!(pieces.len(), 3);
    assert_eq!((pieces[0].0, pieces[1].0), (1000, 1000));
    assert!((360..=361).contains(&pieces[0].1), "{pieces:?}");
    assert!((449..=451).contains(&pieces[1].1), "{pieces:?}");
    assert!((449..=451).contains(&pieces[2].1), "{pieces:?}");
    let whole = metres_and_paces(&paced.at_average);
    assert_eq!(whole.len(), 1);
    assert_eq!(whole[0].1, paced.average.secs_per_km());
    assert!((410..=418).contains(&whole[0].1), "{whole:?}");
}

#[test]
fn a_short_rest_belongs_to_the_last_piece() {
    assert_eq!(pieces(2099, 1), [(0, 1000), (1000, 2099)]);
    assert_eq!(pieces(2100, 1), [(0, 1000), (1000, 2000), (2000, 2100)]);
    assert_eq!(pieces(2000, 1), [(0, 1000), (1000, 2000)]);
    assert_eq!(pieces(400, 1), [(0, 400)]);
}

#[test]
fn a_very_long_run_gets_longer_pieces() {
    assert_eq!(piece_km(500_000), 1);
    assert_eq!(piece_km(500_001), 2);
    assert_eq!(piece_km(1_000_000), 2);
}

#[test]
fn times_that_cannot_be_used_leave_the_route_alone() {
    let good = timed(50, |i| i * 4);
    for (bad, why) in [
        (good.replacen("2026", "soon", 1), "broken"),
        (good.replacen("2026", "2027", 1), "backwards"),
        (
            good.replacen("<time>", "<when>", 1)
                .replacen("</time>", "</when>", 1),
            "missing",
        ),
    ] {
        let file = parse(&gpx(&format!("{good}{bad}")), "x").expect("read");
        assert!(file.workouts[0].paced.is_some());
        assert_eq!(file.workouts[1].paced, None, "{why}");
        assert_eq!(file.workouts[1].blocks, file.workouts[0].blocks, "{why}");
    }
}

#[test]
fn each_piece_notes_its_hills() {
    let note = |height: fn(f64) -> Option<f64>| {
        let track: Vec<_> = (0..=100_u32)
            .map(|i| TrackPoint {
                lat: 47.0 + f64::from(i * 10) / 111_195.08,
                lon: 8.0,
                height: height(f64::from(i * 10)),
                gap: false,
                time_ms: None,
            })
            .collect();
        hills_note(&Route::from_track(&track).expect("a route"))
    };
    assert_eq!(note(|m| Some(m * 0.04)).as_deref(), Some("Uphill 4 %"));
    assert_eq!(note(|m| Some(m * -0.05)).as_deref(), Some("Downhill 5 %"));
    assert_eq!(note(|_| Some(400.0)).as_deref(), Some("Flat"));
    assert_eq!(note(|_| None), None, "no heights");
    let steep = note(|m| Some((m - 500.0).max(0.0) * 0.12));
    assert_eq!(steep.as_deref(), Some("Uphill 6 %, up to 12 %"));
    let both = note(|m| Some((m - 500.0).abs() * 0.06));
    assert_eq!(both.as_deref(), Some("Up and down, -6 to 6 %"));
}

#[test]
fn the_steps_of_a_run_per_km_carry_the_note() {
    let file = parse(&gpx(&timed(226, |i| i * 4)), "x").expect("read");
    let paced = file.workouts[0].paced.as_deref().expect("times");
    for block in &paced.by_piece {
        let Block::Step(step) = block else {
            panic!("a step")
        };
        // 4.5 % on the ground: a hair decides which way it is rounded.
        let note = step.note.as_deref();
        assert!(
            matches!(note, Some("Uphill 4 %" | "Uphill 5 %")),
            "{note:?}"
        );
    }
}
