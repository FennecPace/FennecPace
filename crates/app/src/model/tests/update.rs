//! About in Settings: the update checker inside the model. Checks run without regard to the
//! belt; installing and restarting wait for the end of a run and for a still belt, and never
//! send anything to the treadmill.

use std::path::PathBuf;

use fennecpace_sim::SimConfig;
use fennecpace_update::checker::{CheckError, Failure};
use fennecpace_update::url::Policy;
use fennecpace_update::{Effect, Kind, Release};

use super::{Rig, running_free, secs};
use crate::model::settings::Settings;
use crate::model::{Command, Input, UiIntent};
use crate::update::Report;

const TAG: &str = "v0.7.2";

fn release() -> Release {
    let base = format!("https://github.com/FennecPace/FennecPace/releases/download/{TAG}");
    let body = format!(
        r#"{{"tag_name":"{TAG}","html_url":"https://github.com/FennecPace/FennecPace/releases/tag/{TAG}",
           "assets":[
           {{"name":"fennecpace-0.7.2-linux-x86_64.tar.gz","size":10,"browser_download_url":"{base}/fennecpace-0.7.2-linux-x86_64.tar.gz"}},
           {{"name":"SHA256SUMS","size":10,"browser_download_url":"{base}/SHA256SUMS"}},
           {{"name":"SHA256SUMS.asc","size":10,"browser_download_url":"{base}/SHA256SUMS.asc"}}]}}"#
    );
    fennecpace_update::release::parse_one(body.as_bytes()).expect("release")
}

fn with_updates(mut rig: Rig) -> Rig {
    rig.app = std::mem::replace(
        &mut rig.app,
        crate::model::App::new(super::agreed(Settings::default()), None),
    )
    .with_updates(Kind::LinuxArchive, Policy::default());
    rig
}

fn updates(rig: &Rig, from: usize) -> Vec<Effect> {
    rig.commands[from..]
        .iter()
        .filter_map(|c| match c {
            Command::Update(effect) => Some(effect.clone()),
            _ => None,
        })
        .collect()
}

/// A rig whose start check found the release.
fn offered(rig: Rig) -> Rig {
    let mut rig = with_updates(rig);
    rig.tick_model(secs(1));
    assert!(matches!(&updates(&rig, 0)[..], [Effect::Check { .. }]));
    rig.input(Input::Update(Report::Checked(Ok(Some(release())))));
    rig
}

#[test]
fn without_an_updater_nothing_is_asked() {
    let mut rig = Rig::new(SimConfig::full_control());
    rig.tick_model(secs(10 * 3600));
    rig.ui(UiIntent::CheckForUpdates);
    rig.ui(UiIntent::UpdateNow);
    assert!(updates(&rig, 0).is_empty());
    let view = rig.view().update;
    assert_eq!(view.version, format!("v{}", env!("CARGO_PKG_VERSION")));
    assert!(view.enabled);
    assert!(!view.can_check && !view.can_update && !view.has_page);
}

#[test]
fn a_copy_from_a_store_never_asks_for_updates() {
    let mut rig = Rig::new(SimConfig::full_control());
    rig.app = std::mem::replace(
        &mut rig.app,
        crate::model::App::new(super::agreed(Settings::default()), None),
    )
    .updated_by_store();
    rig.tick_model(secs(10 * 3600));
    rig.ui(UiIntent::SetCheckUpdates(true));
    rig.ui(UiIntent::CheckForUpdates);
    rig.ui(UiIntent::UpdateNow);
    rig.ui(UiIntent::OpenReleasePage);
    assert!(updates(&rig, 0).is_empty());
    assert!(
        !rig.commands
            .iter()
            .any(|c| matches!(c, Command::OpenReleasePage(_)))
    );
    assert!(rig.view().update.from_store);
}

#[test]
fn the_start_check_offers_a_newer_release() {
    let rig = offered(Rig::new(SimConfig::full_control()));
    let view = rig.view().update;
    assert_eq!(view.line, "Version 0.7.2 is available.");
    assert_eq!(view.note, "");
    assert!(view.can_update && view.has_page && view.can_check);
    assert!(!view.restart);
}

#[test]
fn the_switch_is_stored_and_stops_the_checks() {
    let mut rig = with_updates(Rig::new(SimConfig::full_control()));
    rig.ui(UiIntent::SetCheckUpdates(false));
    assert!(!rig.app.settings().check_updates);
    assert!(
        rig.commands
            .iter()
            .any(|c| matches!(c, Command::SaveSettings(s) if !s.check_updates))
    );
    rig.tick_model(secs(5 * 3600));
    assert!(updates(&rig, 0).is_empty());
    assert!(!rig.view().update.enabled);
    // "Check now" still works.
    rig.ui(UiIntent::CheckForUpdates);
    assert!(matches!(&updates(&rig, 0)[..], [Effect::Check { .. }]));
}

#[test]
fn a_quiet_failure_says_nothing_and_a_manual_one_says_so() {
    let mut rig = with_updates(Rig::new(SimConfig::full_control()));
    rig.tick_model(secs(1));
    rig.input(Input::Update(Report::Checked(Err(CheckError::Failed))));
    assert_eq!(rig.view().update.line, "");
    rig.ui(UiIntent::CheckForUpdates);
    rig.input(Input::Update(Report::Checked(Ok(None))));
    assert_eq!(rig.view().update.line, "Could not check for updates.");
}

#[test]
fn a_run_blocks_the_update_but_not_the_check() {
    let rig = running_free();
    let mut rig = offered(rig);
    let writes = rig.write_count();
    let view = rig.view().update;
    assert!(!view.can_update);
    assert_eq!(view.note, "Finish the run first.");
    let from = rig.commands.len();
    rig.ui(UiIntent::UpdateNow);
    assert!(updates(&rig, from).is_empty(), "nothing downloaded");
    // The check itself runs.
    rig.ui(UiIntent::CheckForUpdates);
    assert!(matches!(&updates(&rig, from)[..], [Effect::Check { .. }]));
    // Nothing of it reached the treadmill beyond the run's own writes.
    assert!(
        rig.writes_since(writes)
            .iter()
            .all(|w| !format!("{w:?}").contains("Reset")),
    );
}

#[test]
fn a_moving_belt_without_a_run_blocks_the_update() {
    let mut rig = offered(Rig::connected());
    rig.advance(secs(3));
    assert!(rig.view().update.can_update, "a still belt allows it");
    rig.start_belt();
    rig.advance(secs(3));
    assert!(rig.app.update_blocked());
    assert!(!rig.view().update.can_update);
    let from = rig.commands.len();
    rig.ui(UiIntent::UpdateNow);
    assert!(updates(&rig, from).is_empty());
}

#[test]
fn a_download_that_ends_during_a_run_waits_for_the_next_tap() {
    let mut rig = offered(Rig::connected());
    rig.advance(secs(3));
    let from = rig.commands.len();
    rig.ui(UiIntent::UpdateNow);
    assert!(matches!(
        &updates(&rig, from)[..],
        [Effect::Download { .. }]
    ));
    rig.input(Input::Update(Report::Progress(42, 100)));
    assert_eq!(rig.view().update.line, "Downloading… 42 %");
    // A run starts meanwhile.
    rig.ui(UiIntent::StartFreeRun);
    let from = rig.commands.len();
    rig.input(Input::Update(Report::Downloaded(Ok(PathBuf::from(
        "/tmp/x",
    )))));
    assert!(updates(&rig, from).is_empty(), "not applied during a run");
    assert_eq!(rig.view().update.line, "Version 0.7.2 is downloaded.");
    assert_eq!(rig.view().update.note, "Finish the run first.");
}

#[test]
fn a_damaged_download_says_nothing_changed() {
    let mut rig = offered(Rig::new(SimConfig::full_control()));
    rig.ui(UiIntent::UpdateNow);
    let from = rig.commands.len();
    rig.input(Input::Update(Report::Downloaded(Err(Failure::Damaged))));
    assert!(updates(&rig, from).is_empty());
    let view = rig.view().update;
    assert_eq!(view.line, "The download was damaged.");
    assert_eq!(view.note, "Nothing was changed.");
}

#[test]
fn an_installed_update_offers_restart_and_restart_closes_the_window() {
    let mut rig = offered(Rig::new(SimConfig::full_control()));
    rig.ui(UiIntent::UpdateNow);
    rig.input(Input::Update(Report::Downloaded(Ok(PathBuf::from(
        "/tmp/x",
    )))));
    rig.input(Input::Update(Report::Applied(Ok(()))));
    let view = rig.view().update;
    assert!(view.restart && view.can_update);
    assert_eq!(view.line, "Version 0.7.2 is installed.");
    assert_eq!(view.note, "Restart to use it.");
    let from = rig.commands.len();
    rig.ui(UiIntent::UpdateNow);
    assert_eq!(updates(&rig, from), vec![Effect::Restart]);
    assert!(!rig.view().quit);
    rig.input(Input::Update(Report::Restarted(Ok(()))));
    assert!(rig.view().quit);
}

#[test]
fn discord_opens_on_a_press_only() {
    let mut rig = Rig::new(SimConfig::full_control());
    assert!(!rig.commands.contains(&Command::OpenDiscord));
    rig.ui(UiIntent::OpenDiscord);
    assert!(rig.commands.contains(&Command::OpenDiscord));
}

#[test]
fn the_release_page_opens_only_the_repository_page() {
    let mut rig = offered(Rig::new(SimConfig::full_control()));
    rig.ui(UiIntent::OpenReleasePage);
    assert!(rig.commands.iter().any(|c| matches!(
        c,
        Command::OpenReleasePage(url) if url == "https://github.com/FennecPace/FennecPace/releases/tag/v0.7.2"
    )));
}
