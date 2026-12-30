//! The pace the runs of a `.gpx` file are imported at: the runner's own while running, the one
//! they were recorded at, or that of every km ([`crate::workout_file::Paced`]).

use crate::workout_file::{Incoming, WorkoutFile};

/// Which pace the workouts of the file get.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RoutePace {
    /// None: the runner sets the speed during the run.
    #[default]
    Own,
    /// The average of the recorded run.
    Average,
    /// A step for every km (or longer piece) at the pace of it.
    Pieces,
}

impl RoutePace {
    /// In the order the sheet shows them.
    const ALL: [Self; 3] = [Self::Own, Self::Average, Self::Pieces];

    /// The one at `index` of the sheet's choice.
    #[must_use]
    pub fn at(index: i32) -> Self {
        usize::try_from(index)
            .ok()
            .and_then(|i| Self::ALL.get(i).copied())
            .unwrap_or_default()
    }

    /// Its place in the sheet's choice.
    #[must_use]
    pub const fn index(self) -> i32 {
        self as i32
    }
}

/// The file behind the import sheet: its workouts follow the pace chosen there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaceReview {
    /// The file as read.
    pub file: WorkoutFile,
    /// The pace chosen.
    pub pace: RoutePace,
}

impl PaceReview {
    /// The review of a file with a recorded pace; `None` for any other file.
    #[must_use]
    pub fn new(file: &WorkoutFile) -> Option<Self> {
        file.workouts
            .iter()
            .any(|w| w.paced.is_some())
            .then(|| Self {
                file: file.clone(),
                pace: RoutePace::default(),
            })
    }

    /// The names of the choice.
    #[must_use]
    pub fn options(&self) -> Vec<String> {
        let km = self
            .file
            .workouts
            .iter()
            .find_map(|w| Some(w.paced.as_ref()?.piece_km))
            .unwrap_or(1);
        vec![
            "Your speed".to_owned(),
            "Average".to_owned(),
            match km {
                1 => "Per km".to_owned(),
                km => format!("Per {km} km"),
            },
        ]
    }

    /// The file's workouts at the pace chosen; one without a recorded pace stays as it is.
    #[must_use]
    pub fn workouts(&self) -> WorkoutFile {
        let at_pace = |w: &Incoming| {
            let mut w = w.clone();
            if let Some(paced) = &w.paced {
                match self.pace {
                    RoutePace::Own => {}
                    RoutePace::Average => w.blocks = Ok(paced.at_average.clone()),
                    RoutePace::Pieces => w.blocks = Ok(paced.by_piece.clone()),
                }
            }
            w
        };
        WorkoutFile {
            workouts: self.file.workouts.iter().map(at_pace).collect(),
        }
    }
}
