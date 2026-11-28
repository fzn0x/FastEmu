//! Real MIDlets through the launcher: each test compiles small Java
//! programs (see `tests/support`), packs them into a JAR, launches one
//! with `MidpLauncher`, drives it with keys and pointer events, and checks
//! its frames pixel by pixel and its log.

mod support;

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use fastemu_core::{
    InputEvent, Instance, InstanceStatus, Key, KeyAction, LaunchRequest, Launcher, LogLevel,
    Notify, PointerAction, builtin_profiles,
};
use fastemu_midp::MidpLauncher;
use support::{Running, classes, midlet, rgb, scratch, suite_entries, write_suite, zip};

/// The test suite's JAR in a fresh folder, or `None` without a JDK.
fn suite(name: &str) -> Option<PathBuf> {
    let classes = classes()?;
    Some(write_suite(classes, &scratch(name), "tests.jar", true))
}

/// The bar colour of the default theme.
const BAR: u32 = 0x20_2020;

#[test]
fn a_canvas_draws_shapes_text_and_images() {
    let Some(jar) = suite("shapes") else { return };
    let mut run = Running::launch(&jar, midlet::SHAPES);
    let line = run.wait_log("painted ");
    assert_eq!(line, "painted 240x320 font true clip 240x320");
    assert!(run.has("missing: IOException"), "{}", run.dump());
    assert!(!run.has("dot:"), "{}", run.dump());
    let frame = run.wait_frame(|f| rgb(f, 0, 0) == 0xFF_0000);
    assert_eq!((frame.width(), frame.height()), (240, 320));
    assert_eq!(rgb(&frame, 15, 15), 0x00_FF00, "fillRect");
    assert_eq!(rgb(&frame, 5, 50), 0x00_00FF, "drawLine");
    assert_eq!(rgb(&frame, 5, 51), 0xFF_0000, "one pixel thick");
    assert_eq!(rgb(&frame, 201, 201), 0x12_3456, "a mutable image");
    assert_eq!(rgb(&frame, 150, 150), 0xFF_0000, "the PNG's red pixel");
    assert_eq!(rgb(&frame, 151, 150), 0x00_FF00, "the PNG's green pixel");
    assert_eq!(rgb(&frame, 150, 151), 0x00_00FF, "the PNG's blue pixel");
    let blended = rgb(&frame, 151, 151);
    assert_eq!(blended >> 16, 0xFF, "half white over red keeps red");
    assert!((0x7E..=0x81).contains(&(blended & 0xFF)), "{blended:06X}");
    // Text is anti-aliased: count pixels the white glyphs lightened.
    let text_pixels = (100..140)
        .flat_map(|x| (100..120).map(move |y| (x, y)))
        .filter(|&(x, y)| rgb(&frame, x, y) & 0xFF > 0x80)
        .count();
    assert!(text_pixels > 10, "the text drew {text_pixels} light pixels");
    assert_eq!(rgb(&frame, 99, 99), 0xFF_0000, "nothing above the text");
    assert_eq!(run.instance.status(), InstanceStatus::Running);
}

#[test]
fn keys_and_pointer_events_reach_the_canvas() {
    let Some(jar) = suite("keys") else { return };
    let touch = builtin_profiles()
        .into_iter()
        .find(|p| p.touch)
        .expect("a touch profile");
    let mut run = Running::launch_on(&jar, midlet::KEYS, touch);
    run.wait_log("shown pointer true");
    // The first press throws; the event thread logs it and carries on.
    run.tap(Key::Num5);
    run.wait_log("Exception in keyPressed: java.lang.NullPointerException");
    run.wait_log("released 53");
    run.tap(Key::Fire);
    run.wait_log("pressed -5 action 8 name SELECT");
    run.wait_log("released -5");
    run.tap(Key::Num2);
    run.wait_log("pressed 50 action 1 name 2");
    // Held until it repeats, however late the event thread gets to it.
    run.key(Key::Up, KeyAction::Press);
    run.wait_log("repeated -1");
    run.key(Key::Up, KeyAction::Release);
    run.wait_log("released -1");
    let lines = run.lines();
    let pressed = lines.iter().position(|l| l.starts_with("pressed -1"));
    let repeated = lines.iter().position(|l| l == "repeated -1");
    assert!(
        pressed.is_some() && repeated > pressed,
        "a held key repeats after its press:\n{}",
        lines.join("\n")
    );
    let pointer = |action, x, y| InputEvent::Pointer { action, x, y };
    run.instance.send(pointer(PointerAction::Press, 10, 20));
    run.instance.send(pointer(PointerAction::Drag, 15, 25));
    run.instance.send(pointer(PointerAction::Drag, 15, 25));
    run.instance.send(pointer(PointerAction::Release, 15, 25));
    run.wait_log("pointerPressed 10 20");
    run.wait_log("pointerReleased 15 25");
    let drags = run
        .lines()
        .iter()
        .filter(|l| l.starts_with("pointerDragged"))
        .count();
    assert_eq!(drags, 1, "{}", run.dump());
    assert_eq!(run.instance.error_count(), 1);
    assert_eq!(run.instance.status(), InstanceStatus::Running);
}

/// How long the test below keeps the event thread holding the VM lock.
const HOLD: Duration = Duration::from_millis(500);

/// The longest a send or a poll may take while the VM lock is held: far
/// under [`HOLD`], with room for a loaded CI machine. Each takes
/// microseconds.
const SEND_LIMIT: Duration = Duration::from_millis(100);

/// Holds the event thread for [`HOLD`] the first time it calls the
/// instance's notify function after [`Holder::arm`]. The VM's threads call
/// it with the VM lock held, so the lock stays held all that time, as when
/// a game thread runs Java for long or its OS thread is not scheduled.
#[derive(Default)]
struct Holder {
    armed: AtomicBool,
    holding: AtomicBool,
}

impl Holder {
    fn notify(self: &Arc<Self>) -> Notify {
        let holder = Arc::clone(self);
        Arc::new(move |_| {
            let event_thread = std::thread::current().name() == Some("java event");
            if event_thread && holder.armed.swap(false, Ordering::AcqRel) {
                holder.holding.store(true, Ordering::Release);
                std::thread::sleep(HOLD);
            }
        })
    }

    fn arm(&self) {
        self.armed.store(true, Ordering::Release);
    }
}

#[test]
fn input_never_waits_for_a_game_holding_its_vm_lock() {
    let Some(jar) = suite("held-lock") else {
        return;
    };
    let holder = Arc::new(Holder::default());
    let mut run = Running::start(LaunchRequest {
        midlet: midlet::KEYS,
        notify: Some(holder.notify()),
        ..LaunchRequest::new(&jar, jar.with_extension("data"))
    });
    run.wait_log("shown pointer");
    // The first press throws; the event thread logs it and carries on.
    run.tap(Key::Num5);
    run.wait_log("released 53");
    // The press's log line is the next news for the app: the event thread
    // logs it with the VM lock held, and the notify function holds it
    // there. Reading the frame lets the next news notify the app again; a
    // held key keeps making news with its repeats.
    holder.arm();
    let _ = run.instance.frame();
    run.key(Key::Num1, KeyAction::Press);
    let start = Instant::now();
    while !holder.holding.load(Ordering::Acquire) {
        assert!(
            start.elapsed() < support::TIMEOUT,
            "the event thread never held the VM lock:\n{}",
            run.dump()
        );
        let _ = run.instance.frame();
        std::thread::sleep(Duration::from_millis(1));
    }

    // The app's input returns at once while the lock is held.
    let started = Instant::now();
    run.key(Key::Num1, KeyAction::Release);
    let mut slowest = started.elapsed();
    let keys = [
        Key::Num2,
        Key::Num3,
        Key::Num4,
        Key::Num5,
        Key::Num6,
        Key::Num7,
        Key::Num8,
        Key::Num9,
    ];
    for key in keys {
        for action in [KeyAction::Press, KeyAction::Release] {
            let sent = Instant::now();
            run.key(key, action);
            slowest = slowest.max(sent.elapsed());
        }
    }
    // So do the calls the apps make for every game on every frame.
    let polled = Instant::now();
    let _ = run.instance.frame();
    let _ = run.instance.status();
    let _ = run.instance.wants_text();
    let _ = run.instance.take_link_request();
    let _ = run.lines();
    let poll = polled.elapsed();
    let asked = Instant::now();
    let _ = run.instance.heap_stats();
    let waited = asked.elapsed();
    assert!(
        slowest < SEND_LIMIT,
        "a send took {slowest:?} while a game thread held the VM lock"
    );
    assert!(
        poll < SEND_LIMIT,
        "a poll took {poll:?} while a game thread held the VM lock"
    );
    assert!(
        waited >= HOLD / 5,
        "the VM lock was free {waited:?} after the sends, so they proved nothing"
    );

    // Every event still reaches the game afterwards, in order.
    run.wait_log("released 57");
    let lines = run.lines();
    let keys: Vec<&str> = lines
        .iter()
        .filter(|l| l.starts_with("pressed ") || l.starts_with("released "))
        .map(|l| l.split(" action").next().unwrap_or(l))
        .collect();
    let from = keys
        .iter()
        .position(|&l| l == "pressed 49")
        .expect("the press that held the lock");
    let want: Vec<String> = std::iter::once("released 49".to_owned())
        .chain((50..=57).flat_map(|code| [format!("pressed {code}"), format!("released {code}")]))
        .collect();
    assert_eq!(keys[from + 1..], want, "{}", lines.join("\n"));
    assert_eq!(run.instance.error_count(), 1, "{}", run.dump());
    assert_eq!(run.instance.status(), InstanceStatus::Running);
}

#[test]
fn input_keeps_its_place_among_pause_resume_and_stop() {
    let Some(jar) = suite("input-order") else {
        return;
    };
    let mut run = Running::launch(&jar, midlet::LIFECYCLE);
    run.wait_log("showNotify");
    // A key sent after pause is dropped, even before the pause is done.
    run.instance.pause();
    run.tap(Key::Num1);
    run.wait_status(|s| *s == InstanceStatus::Paused);
    // A key sent after resume comes after showNotify, even before the
    // resume is done.
    run.instance.resume();
    run.tap(Key::Num2);
    run.wait_log("keyPressed 50");
    let lines = run.lines();
    let shown = lines.iter().rposition(|l| l == "showNotify");
    let pressed = lines.iter().position(|l| l == "keyPressed 50");
    assert!(shown.is_some() && shown < pressed, "{}", lines.join("\n"));
    // A key sent after stop is dropped.
    run.instance.stop();
    run.tap(Key::Num3);
    run.wait_status(|s| *s == InstanceStatus::Exited);
    assert!(run.has("destroyApp true"), "{}", run.dump());
    assert!(!run.has("keyPressed 49"), "{}", run.dump());
    assert!(!run.has("keyPressed 51"), "{}", run.dump());
    assert_eq!(run.instance.error_count(), 0, "{}", run.dump());
}

#[test]
fn a_key_let_go_just_before_a_pause_is_released_in_the_game() {
    let Some(jar) = suite("release-pause") else {
        return;
    };
    let mut run = Running::launch(&jar, midlet::KEYS);
    run.wait_log("shown pointer");
    // The first press throws; the event thread logs it and carries on.
    run.tap(Key::Num5);
    run.wait_log("released 53");
    run.key(Key::Num1, KeyAction::Press);
    run.wait_log("pressed 49");
    // The apps let go of every key, then pause, back to back.
    run.key(Key::Num1, KeyAction::Release);
    run.instance.pause();
    run.wait_status(|s| *s == InstanceStatus::Paused);
    assert!(run.has("released 49"), "{}", run.dump());
    assert_eq!(run.instance.error_count(), 1, "{}", run.dump());
}

#[test]
fn service_repaints_on_a_game_thread_paints_before_returning() {
    let Some(jar) = suite("threads") else { return };
    let mut run = Running::launch(&jar, midlet::THREADS);
    run.wait_log("thread done 30");
    assert!(!run.has("returned early"), "{}", run.dump());
    run.wait_frame(|f| rgb(f, 0, 0) == 240 << 16);
}

#[test]
fn service_repaints_waits_for_a_paint_already_under_way() {
    let Some(jar) = suite("slow-paint") else {
        return;
    };
    let mut run = Running::launch(&jar, midlet::SLOW_PAINT);
    let line = run.wait_log("slow paint done");
    assert_eq!(line, "slow paint done early 0", "{}", run.dump());
}

#[test]
fn call_serially_queues_and_lets_paints_through() {
    let Some(jar) = suite("serial") else { return };
    let mut run = Running::launch(&jar, midlet::SERIAL);
    let line = run.wait_log("serial done 2000");
    let paints: u32 = line
        .rsplit(' ')
        .next()
        .and_then(|n| n.parse().ok())
        .expect("a paint count");
    assert!(paints >= 4, "{line}");
    assert_eq!(run.instance.error_count(), 0, "{}", run.dump());
}

#[test]
fn a_game_looping_in_start_app_still_gets_events() {
    let Some(jar) = suite("looper") else { return };
    let mut run = Running::launch(&jar, midlet::LOOPER);
    run.wait_frame(|f| f.serial() >= 3);
    run.tap(Key::Fire);
    run.wait_log("key in loop -5");
    run.wait_log("loop sees key");
    run.instance.stop();
    run.wait_status(|s| *s == InstanceStatus::Exited);
    assert!(run.has("destroyApp true"), "{}", run.dump());
}

#[test]
fn one_command_shows_in_the_bar_and_takes_both_soft_keys() {
    let Some(jar) = suite("one-command") else {
        return;
    };
    let mut run = Running::launch(&jar, midlet::COMMANDS);
    let size = run.wait_log("size ");
    let height: i32 = size
        .trim_start_matches("size 240x")
        .parse()
        .expect("a height");
    assert!(height < 320, "{size}");
    assert!(
        run.has(&format!("sizeChanged 240x{height}")),
        "{}",
        run.dump()
    );
    let frame = run.wait_frame(|f| rgb(f, 0, 0) == 0x00_FF00);
    assert_eq!(rgb(&frame, 0, height as u32 - 1), 0x00_FF00);
    assert_eq!(rgb(&frame, 0, height as u32), BAR, "the soft key bar");
    assert_eq!(rgb(&frame, 0, 319), BAR);
    let label = (0..60)
        .flat_map(|x| (height as u32..320).map(move |y| (x, y)))
        .filter(|&(x, y)| rgb(&frame, x, y) != BAR)
        .count();
    assert!(label > 10, "the label drew {label} pixels");
    run.tap(Key::SoftRight);
    run.wait_log("command Exit");
    run.wait_status(|s| *s == InstanceStatus::Exited);
    assert!(!run.has("pressed -7"), "{}", run.dump());
}

/// Waits until the machine of `run`'s game, which has ended, is freed,
/// while the test still holds the instance, as a tile holds a game that
/// ended.
fn wait_freed(run: &mut Running) {
    let start = Instant::now();
    while !run.instance.vm_freed() {
        assert!(
            start.elapsed() <= support::TIMEOUT,
            "the machine of a game that ended is still held:\n{}",
            run.dump()
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn a_game_that_exits_frees_its_machine_and_keeps_its_screen() {
    let Some(jar) = suite("exit-frees") else {
        return;
    };
    let mut run = Running::launch(&jar, midlet::COMMANDS);
    run.wait_frame(|f| rgb(f, 0, 0) == 0x00_FF00);
    assert!(!run.instance.vm_freed(), "a running game holds its machine");
    assert!(run.instance.heap_stats().is_some());
    run.tap(Key::SoftRight);
    run.wait_log("command Exit");
    run.wait_status(|s| *s == InstanceStatus::Exited);
    wait_freed(&mut run);
    assert!(run.instance.heap_stats().is_none());
    let frame = run.instance.frame().expect("the last frame stays");
    assert_eq!(rgb(&frame, 0, 0), 0x00_FF00);
    assert_eq!(run.instance.status(), InstanceStatus::Exited);

    // A restart, as the app makes one: the ended instance goes, and a new
    // one on the same folder runs.
    drop(run);
    let mut again = Running::launch(&jar, midlet::COMMANDS);
    again.wait_frame(|f| rgb(f, 0, 0) == 0x00_FF00);
    assert_eq!(again.instance.status(), InstanceStatus::Running);
}

#[test]
fn a_link_asked_for_just_before_the_end_outlives_the_machine() {
    let Some(jar) = suite("link-after-end") else {
        return;
    };
    let mut run = Running::launch(&jar, midlet::LINKS);
    run.wait_log("links ready");
    run.tap(Key::Num1);
    run.wait_log("first false");
    run.instance.stop();
    run.wait_status(|s| *s == InstanceStatus::Exited);
    wait_freed(&mut run);
    assert_eq!(
        run.instance.take_link_request().as_deref(),
        Some("http://Example.com/first")
    );
    assert_eq!(run.instance.take_link_request(), None, "taken once");
}

#[test]
fn more_commands_open_a_menu() {
    let Some(jar) = suite("menu") else { return };
    let mut run = Running::launch(&jar, midlet::MANY_COMMANDS);
    let size = run.wait_log("size ");
    let height: u32 = size
        .trim_start_matches("size 240x")
        .parse()
        .expect("a height");
    let before = run.wait_frame(|f| rgb(f, 0, 0) == 0x00_FF00);
    run.tap(Key::SoftLeft);
    let menu = run.wait_frame(|f| f.serial() > before.serial());
    let covered = (0..240)
        .filter(|&x| rgb(&menu, x, height - 2) != 0x00_FF00)
        .count();
    assert!(covered > 200, "the menu covers the canvas above the bar");
    run.tap(Key::Down);
    run.tap(Key::Fire);
    run.wait_log("command Alpha");
    assert!(
        !run.has("pressed"),
        "keys went to the menu:\n{}",
        run.dump()
    );
    run.tap(Key::SoftRight);
    run.wait_log("command Exit");
    run.wait_status(|s| *s == InstanceStatus::Exited);
}

#[test]
fn full_screen_commands_leave_the_right_soft_key_to_the_game() {
    let Some(jar) = suite("full-command") else {
        return;
    };
    let mut run = Running::launch(&jar, midlet::FULL_COMMANDS);
    run.wait_log("size 240x320");
    let before = run.wait_frame(|f| rgb(f, 0, 319) == 0x00_FF00);
    run.tap(Key::SoftRight);
    run.wait_log("pressed -7");
    run.tap(Key::SoftLeft);
    run.wait_frame(|f| f.serial() > before.serial() && rgb(f, 0, 319) == BAR);
    run.tap(Key::Fire);
    run.wait_log("command Alpha");
    assert!(!run.has("pressed -6"), "{}", run.dump());
    assert!(!run.has("pressed -5"), "{}", run.dump());
}

#[test]
fn pause_resume_and_stop_drive_the_lifecycle() {
    let Some(jar) = suite("lifecycle") else {
        return;
    };
    let mut run = Running::launch(&jar, midlet::LIFECYCLE);
    run.wait_log("startApp 1");
    run.wait_log("property 3 Tests null");
    let platform = run.wait_log("platform ");
    assert!(platform.starts_with("platform Nokia6300"), "{platform}");
    assert!(platform.ends_with(" os null"), "{platform}");
    run.wait_log("showNotify");
    run.wait_frame(|f| rgb(f, 0, 0) == 0x00_00FF);
    run.instance.pause();
    run.wait_status(|s| *s == InstanceStatus::Paused);
    assert!(
        run.has("hideNotify") && run.has("pauseApp"),
        "{}",
        run.dump()
    );
    run.instance.resume();
    run.wait_log("startApp 2");
    run.wait_status(|s| *s == InstanceStatus::Running);
    let start = std::time::Instant::now();
    while run.lines().iter().filter(|l| *l == "showNotify").count() < 2 {
        assert!(start.elapsed() < support::TIMEOUT, "{}", run.dump());
        std::thread::sleep(Duration::from_millis(5));
    }
    run.instance.stop();
    run.wait_status(|s| *s == InstanceStatus::Exited);
    assert!(run.has("destroyApp true"), "{}", run.dump());
}

#[test]
fn stopping_a_paused_instance_still_destroys_the_midlet() {
    let Some(jar) = suite("stop-paused") else {
        return;
    };
    let mut run = Running::launch(&jar, midlet::LIFECYCLE);
    run.wait_log("showNotify");
    run.instance.pause();
    run.wait_status(|s| *s == InstanceStatus::Paused);
    // Input sent while paused is dropped, not delivered on resume.
    run.tap(Key::Fire);
    run.instance.stop();
    run.wait_status(|s| *s == InstanceStatus::Exited);
    assert!(run.has("destroyApp true"), "{}", run.dump());
    assert!(!run.has("keyPressed"), "{}", run.dump());
    assert_eq!(run.instance.error_count(), 0, "{}", run.dump());
}

#[test]
fn lifecycle_calls_wait_for_a_start_app_still_running() {
    let Some(jar) = suite("slow-start") else {
        return;
    };
    let mut run = Running::launch(&jar, midlet::SLOW_START);
    run.wait_log("start enter 1");
    run.instance.pause();
    run.wait_status(|s| *s == InstanceStatus::Paused);
    run.instance.resume();
    run.wait_log("start exit 2");
    let lines = run.lines();
    let at = |needle: &str| lines.iter().position(|l| l == needle);
    assert!(
        !lines.iter().any(|l| l.starts_with("overlap")),
        "{}",
        lines.join("\n")
    );
    assert!(
        at("start exit 1") < at("pauseApp") && at("pauseApp") < at("start enter 2"),
        "pauseApp and the second startApp follow the first:\n{}",
        lines.join("\n")
    );
    run.instance.stop();
    run.wait_status(|s| *s == InstanceStatus::Exited);
    assert!(run.has("destroyApp true"), "{}", run.dump());
}

#[test]
fn a_crash_in_start_app_ends_the_instance() {
    let Some(jar) = suite("crash") else { return };
    let mut run = Running::launch(&jar, midlet::CRASH);
    let status = run.wait_status(InstanceStatus::is_finished);
    match status {
        InstanceStatus::Crashed { message } => {
            assert!(message.contains("startApp"), "{message}");
            assert!(message.contains("boom"), "{message}");
        }
        other => panic!("expected a crash, got {other:?}"),
    }
    assert!(run.has("destroyApp after crash"), "{}", run.dump());
}

#[test]
fn platform_requests_hand_only_web_links_to_the_app() {
    let Some(jar) = suite("links") else { return };
    let mut run = Running::launch(&jar, midlet::LINKS);
    run.wait_log("links ready");
    assert_eq!(run.instance.take_link_request(), None);

    // A web link waits for the app, which takes it once; the MIDlet need
    // not exit. The scheme comes in lower case.
    run.tap(Key::Num1);
    run.wait_log("first false");
    assert_eq!(
        run.instance.take_link_request().as_deref(),
        Some("http://Example.com/first")
    );
    assert_eq!(run.instance.take_link_request(), None, "taken once");
    let asked = run.line("the game asked to open http://Example.com/first");
    assert_eq!(asked.map(|l| l.level), Some(LogLevel::Info));

    // A second request replaces one the app has not taken.
    run.tap(Key::Num2);
    run.wait_log("third false");
    assert!(run.has("second false"), "{}", run.dump());
    assert_eq!(
        run.instance.take_link_request().as_deref(),
        Some("https://example.com/third?x=1")
    );
    assert_eq!(run.instance.take_link_request(), None);

    // An empty URL takes back a link the app has not taken.
    run.tap(Key::Num1);
    run.tap(Key::Num3);
    run.wait_log("cancel false");
    assert_eq!(run.instance.take_link_request(), None, "{}", run.dump());

    // Anything but a web link fails as the spec allows, and never reaches
    // the app; null is not a URL at all.
    run.tap(Key::Num4);
    run.wait_log("refused all");
    let not_found = "javax.microedition.io.ConnectionNotFoundException: \
                     this phone opens only web links: ";
    for (name, url) in [
        ("tel", "tel:+15550100"),
        ("sms", "sms:+15550100"),
        ("file", "file:///c:/game.txt"),
        ("install", "http://example.com/game.jad"),
        ("app", "localapp://jam/launch?midlet-name=Game"),
    ] {
        let line = format!("{name} {not_found}{url}");
        assert!(run.has(&line), "{line}\n{}", run.dump());
        let warned = run.line(&format!("the game asked to open {url:?}"));
        assert_eq!(warned.map(|l| l.level), Some(LogLevel::Warn), "{url}");
    }
    assert!(
        run.has("null java.lang.NullPointerException"),
        "{}",
        run.dump()
    );
    assert_eq!(run.instance.take_link_request(), None);
    assert_eq!(run.instance.status(), InstanceStatus::Running);
    assert_eq!(run.instance.error_count(), 0, "{}", run.dump());
}

#[test]
fn a_jar_without_a_central_directory_still_runs() {
    let Some(classes) = classes() else { return };
    let jar = write_suite(classes, &scratch("broken"), "broken.jar", false);
    let mut run = Running::launch(&jar, midlet::SHAPES);
    run.wait_log("painted 240x320");
    run.wait_frame(|f| rgb(f, 15, 15) == 0x00_FF00);
}

#[test]
fn a_jad_with_odd_formatting_names_its_jar_and_overrides_the_manifest() {
    let Some(classes) = classes() else { return };
    let dir = scratch("jad");
    std::fs::create_dir_all(dir.join("files")).unwrap();
    write_suite(classes, &dir.join("files"), "tests.jar", true);
    let jad = dir.join("game.jad");
    std::fs::write(
        &jad,
        b"\xEF\xBB\xBFMIDlet-Name: JAD Tests\r\n\
MIDlet-Jar-URL: files/tests.jar\r\n\
MIDlet-Jar-Size: 1\r\n\
MIDlet-1: Life, , t.Life\r\n cycle\r\n\
\r\n\
Game-Speed:5\r\n",
    )
    .unwrap();
    let info = MidpLauncher::new(None)
        .inspect(&jad)
        .expect("inspecting the JAD");
    assert_eq!(info.name, "JAD Tests");
    assert_eq!(info.midlets[0].class_name, "t.Lifecycle");
    assert_eq!(
        info.vendor, "FastEmu",
        "the manifest fills what the JAD lacks"
    );
    let mut run = Running::launch(&jad, 0);
    run.wait_log("property 5 JAD Tests null");
    assert!(
        run.has("the JAD says MIDlet-Name"),
        "the mismatch is logged:\n{}",
        run.dump()
    );
}

#[test]
fn launching_a_missing_midlet_or_suite_fails_cleanly() {
    let Some(jar) = suite("missing") else { return };
    let launcher = MidpLauncher::new(None);
    let request = fastemu_core::LaunchRequest {
        midlet: 42,
        ..fastemu_core::LaunchRequest::new(&jar, jar.with_extension("data"))
    };
    assert!(matches!(
        launcher.launch(request),
        Err(fastemu_core::LaunchError::NoSuchMidlet(42))
    ));
    let nowhere = fastemu_core::LaunchRequest::new(jar.with_extension("nope"), "unused");
    assert!(matches!(
        launcher.launch(nowhere),
        Err(fastemu_core::LaunchError::Io(_))
    ));
}

/// The shared test programs that misbehave on purpose, in a suite of their
/// own.
const HOSTILE_MANIFEST: &str = "Manifest-Version: 1.0\r\n\
MIDlet-Name: Hostile\r\n\
MIDlet-Vendor: FastEmu\r\n\
MIDlet-Version: 1.0\r\n\
MIDlet-1: DestroyLoop, , t.DestroyLoop\r\n\
MIDlet-2: DestroyFinally, , t.DestroyFinally\r\n\
MIDlet-3: WrongArray, , t.WrongArray\r\n";

/// Which `MIDlet-<n>` (from zero) of [`HOSTILE_MANIFEST`] runs each program.
mod hostile {
    pub const DESTROY_LOOP: usize = 0;
    pub const DESTROY_FINALLY: usize = 1;
    pub const WRONG_ARRAY: usize = 2;
}

/// The hostile suite's JAR in a fresh folder, after `change` had its way
/// with the entries, or `None` without a JDK.
fn hostile_suite(name: &str, change: impl FnOnce(&mut [(String, Vec<u8>)])) -> Option<PathBuf> {
    let classes = classes()?;
    let mut entries = suite_entries(classes, HOSTILE_MANIFEST);
    change(entries.as_mut_slice());
    let path = scratch(name).join("hostile.jar");
    std::fs::write(&path, zip(&entries, true)).expect("writing the JAR");
    Some(path)
}

/// Stops MIDlet `index` of the hostile suite, whose `destroyApp` never
/// returns, and gives how long the stop took to end the game.
fn stop_a_game_whose_destroy_app_never_returns(name: &str, index: usize) -> Option<Duration> {
    let jar = hostile_suite(name, |_| {})?;
    let mut run = Running::launch(&jar, index);
    run.wait_log("startApp");
    run.wait_status(|s| *s == InstanceStatus::Running);
    let asked = Instant::now();
    run.instance.stop();
    run.wait_status(InstanceStatus::is_finished);
    let took = asked.elapsed();
    // destroyApp ran, and the loop it never left did not keep the game
    // from ending as a stop ends it.
    assert!(run.has("destroyApp true"), "{}", run.dump());
    assert_eq!(
        run.instance.status(),
        InstanceStatus::Exited,
        "{}",
        run.dump()
    );
    Some(took)
}

/// SECURITY.md, known limits: `destroyApp` gets one second. A game whose
/// `destroyApp` loops for ever keeps it for that second, and the game
/// still ends. Only a bound from below: the second is real time, so no
/// machine is quicker, and the wait for the status bounds a failure.
#[test]
fn a_destroy_app_that_loops_for_ever_gets_one_second_and_the_game_ends() {
    let Some(took) =
        stop_a_game_whose_destroy_app_never_returns("destroy-loop", hostile::DESTROY_LOOP)
    else {
        return;
    };
    assert!(took >= Duration::from_millis(900), "the stop took {took:?}");
}

/// The same with the loop in the `finally` block of a `destroyApp` that
/// threw: a loop inside an exception handler ends the same way.
#[test]
fn a_destroy_app_that_loops_in_a_finally_block_gets_one_second_and_the_game_ends() {
    let Some(took) =
        stop_a_game_whose_destroy_app_never_returns("destroy-finally", hostile::DESTROY_FINALLY)
    else {
        return;
    };
    assert!(took >= Duration::from_millis(900), "the stop took {took:?}");
}

/// Turns the one `newarray byte` of a class into `newarray int`: the
/// opcode 0xBC takes the element type, 8 for byte and 10 for int.
fn make_the_byte_array_an_int_array(class: &mut [u8]) {
    let at: Vec<usize> = (1..class.len())
        .filter(|&i| class[i - 1] == 0xBC && class[i] == 8)
        .collect();
    assert_eq!(at.len(), 1, "t.WrongArray makes one byte array");
    class[at[0]] = 10;
}

/// SECURITY.md, known limits: there is no type verifier. A crafted class
/// can hand a runtime call an object of the wrong type. That stops only
/// its own game, which shows as crashed with an internal error.
///
/// `t.WrongArray` hands `new String(byte[])` an `int[]`. The native's
/// panic prints on the test's output; the panic is what the limit is
/// about, and it ends that game alone. A game beside it plays on.
#[test]
fn a_runtime_call_handed_an_array_of_the_wrong_type_crashes_only_its_own_game() {
    let Some(neighbour_jar) = suite("wrong-array-neighbour") else {
        return;
    };
    let Some(jar) = hostile_suite("wrong-array", |entries| {
        let (_, class) = entries
            .iter_mut()
            .find(|(name, _)| name == "t/WrongArray.class")
            .expect("t.WrongArray in the suite");
        make_the_byte_array_an_int_array(class);
    }) else {
        return;
    };
    let mut neighbour = Running::launch(&neighbour_jar, midlet::LOOPER);
    neighbour.wait_frame(|_| true);
    let mut run = Running::launch(&jar, hostile::WRONG_ARRAY);
    match run.wait_status(InstanceStatus::is_finished) {
        InstanceStatus::Crashed { message } => {
            assert!(
                message.starts_with("internal error in the virtual machine"),
                "{message}"
            );
            assert!(message.contains("as an array of"), "{message}");
        }
        other => panic!("expected a crash, got {other:?}; the log:\n{}", run.dump()),
    }
    assert!(run.has("handing over"), "{}", run.dump());
    assert!(!run.has("wrong array accepted"), "{}", run.dump());
    // The game beside it still runs and still draws.
    let seen = neighbour
        .instance
        .frame()
        .map(|f| f.serial())
        .expect("the neighbour drew a frame");
    neighbour.wait_frame(|f| f.serial() > seen);
    assert_eq!(
        neighbour.instance.status(),
        InstanceStatus::Running,
        "{}",
        neighbour.dump()
    );
}
