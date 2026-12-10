//! Drives a simulated treadmill end to end, without an async runtime.
//!
//! Subscribe, request control, start, set speed and incline, then advance virtual time and print
//! the decoded Treadmill Data once per virtual second. Ends with a console override and a link
//! drop. Run with `cargo run -p fennecpace-sim --example belt`.
#![expect(
    clippy::expect_used,
    reason = "an example should stop loudly at the first unexpected error"
)]

use std::pin::pin;
use std::task::{Context, Poll, Waker};
use std::time::Duration;

use fennecpace_ftms::codec::control_point::{Request, Response};
use fennecpace_ftms::codec::status::Status;
use fennecpace_ftms::codec::treadmill_data::TreadmillData;
use fennecpace_ftms::transport::{Transport, TransportError};
use fennecpace_ftms::uuid;
use fennecpace_sim::{SimConfig, SimLink, SimulatedTreadmill};

const DATA: u128 = uuid::expand(uuid::TREADMILL_DATA);
const CP: u128 = uuid::expand(uuid::FITNESS_MACHINE_CONTROL_POINT);
const STATUS: u128 = uuid::expand(uuid::FITNESS_MACHINE_STATUS);

/// Polls a future once. Simulator futures complete at once unless they wait for a notification
/// that is not there yet; then this returns `None`.
fn poll_now<F: Future>(future: F) -> Option<F::Output> {
    match pin!(future).poll(&mut Context::from_waker(Waker::noop())) {
        Poll::Ready(output) => Some(output),
        Poll::Pending => None,
    }
}

/// Runs a future that must complete at once.
fn block_on<F: Future>(future: F) -> F::Output {
    poll_now(future).expect("simulator future completes on its first poll")
}

/// Prints every queued notification, decoded.
fn print_pending(link: &mut SimLink) {
    while let Some(result) = poll_now(link.next_notification()) {
        match result {
            Ok(n) if n.characteristic == DATA => match TreadmillData::decode(&n.value) {
                Ok(d) => println!(
                    "  data   t={:>3}s  speed={:>5.2} km/h  incline={:>4.1} %  distance={:>4} m",
                    d.elapsed_time.unwrap_or_default(),
                    f64::from(d.instantaneous_speed.unwrap_or_default()) / 100.0,
                    f64::from(d.inclination.map_or(0, |i| i.inclination)) / 10.0,
                    d.total_distance.map_or(0, |m| m.get()),
                ),
                Err(e) => println!("  data   undecodable: {e}"),
            },
            Ok(n) if n.characteristic == CP => {
                println!("  reply  {:?}", Response::decode(&n.value))
            }
            Ok(n) if n.characteristic == STATUS => {
                println!("  status {:?}", Status::decode(&n.value))
            }
            Ok(n) => println!("  other  {:02x?}", n.value),
            Err(e) => {
                println!("  link   {e}");
                return;
            }
        }
    }
}

fn command(link: &mut SimLink, request: Request) {
    println!("> {request:?}  {:02x?}", request.encode());
    block_on(link.write(CP, &request.encode())).expect("control point write");
    print_pending(link);
}

fn run_seconds(sim: &SimulatedTreadmill, link: &mut SimLink, seconds: u32) {
    for _ in 0..seconds {
        sim.advance(Duration::from_secs(1));
        print_pending(link);
    }
}

fn main() {
    let sim = SimulatedTreadmill::new(SimConfig::full_control());
    let mut link = sim.connect();
    for characteristic in [CP, DATA, STATUS] {
        block_on(link.subscribe(characteristic)).expect("subscribe");
    }

    command(&mut link, Request::RequestControl);
    command(&mut link, Request::StartOrResume);
    command(&mut link, Request::SetTargetSpeed(900));
    command(&mut link, Request::SetTargetInclination(20));
    run_seconds(&sim, &mut link, 10);

    command(&mut link, Request::SetTargetSpeed(1700));
    run_seconds(&sim, &mut link, 9);

    println!("> console: user sets 12.00 km/h");
    sim.console_set_speed(1200);
    run_seconds(&sim, &mut link, 4);

    println!("> link drops");
    sim.drop_link();
    print_pending(&mut link);
    match block_on(link.read(uuid::expand(uuid::FITNESS_MACHINE_FEATURE))) {
        Err(TransportError::Disconnected) => println!("  read after drop: disconnected"),
        other => println!("  read after drop: {other:?}"),
    }
    sim.advance(Duration::from_secs(5));
    let state = sim.state();
    println!(
        "  machine after 5 s without link: {:?} at {:.2} km/h, {} m",
        state.belt,
        f64::from(state.speed) / 100.0,
        state.total_distance.get()
    );
}
