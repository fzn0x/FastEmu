//! `javax.microedition.midlet`: the MIDlet class and its lifecycle.
//!
//! Lifecycle calls (the constructor, `startApp`, `pauseApp`,
//! `destroyApp`) run on their own Java threads, never on the event
//! thread, so a game that never returns from `startApp` (it runs its game
//! loop there) still gets painted and receives keys. The instance's
//! control thread starts them; see [`crate::instance`].
//!
//! They run one at a time, in the order the control thread started them,
//! as on a phone's single lifecycle thread: each call has a turn, and its
//! thread waits until the call before it has returned. A `startApp` that
//! is still loading therefore sees no `pauseApp` and no second `startApp`
//! beside it. `destroyApp` alone does not wait, so a game that never
//! returns from `startApp` can still be stopped; the calls still waiting
//! then give up. A `startApp` whose turn comes while the app has the game
//! paused waits for the resume, so a frozen game never shows as running.
//!
//! `platformRequest` hands web links to the app, which asks the user
//! before it opens one; see [`platform_request`].

use std::sync::Arc;

use fastemu_core::{InstanceStatus, LogLevel, NetworkPolicy, is_web_link};
use fastemu_jvm::{
    Ctx, GlobalRef, JResult, NativeClass, ObjRef, Throw, Value, Wake, classfile::access,
};

use crate::env::env;
use crate::host::Control;
use crate::io::url::split_scheme;
use crate::lcdui::state::log_exception;
use crate::suite::attributes;

const CLASS: &str = "javax/microedition/midlet/MIDlet";
const STATE_CHANGE: &str = "javax/microedition/midlet/MIDletStateChangeException";
const NOT_FOUND: &str = "javax/microedition/io/ConnectionNotFoundException";

/// Which lifecycle method a lifecycle thread calls.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lifecycle {
    /// `startApp` again after a pause.
    Resume,
    /// `pauseApp`.
    Pause,
    /// `destroyApp(true)`.
    Destroy,
}

/// The instance's MIDlet, once constructed.
#[derive(Default)]
struct MidletState {
    midlet: Option<Arc<GlobalRef>>,
    /// Set while the runtime runs the MIDlet's constructor, the only time
    /// `MIDlet()` may run.
    constructing: bool,
    /// The turn of the lifecycle call that may run now; [`launch`] has
    /// turn 0.
    turn: u64,
    /// Set when `destroyApp` starts, so calls waiting for their turn give
    /// up.
    destroying: bool,
}

fn midlet_state<'a>(ctx: &'a mut Ctx<'_>) -> &'a mut MidletState {
    if ctx.extension::<MidletState>().is_none() {
        ctx.set_extension(MidletState::default());
    }
    ctx.extension_mut::<MidletState>().expect("installed above")
}

/// The instance's MIDlet object, if it has been constructed.
pub fn midlet(ctx: &mut Ctx<'_>) -> Option<ObjRef> {
    let global = midlet_state(ctx).midlet.clone();
    global.map(|g| g.get(ctx))
}

/// Logs `exception` and ends the instance as crashed with a message that
/// starts with `what`.
fn crash(ctx: &mut Ctx<'_>, what: &str, exception: ObjRef) {
    log_exception(ctx, what, exception);
    let description = ctx.describe_exception(exception);
    env(ctx)
        .host
        .control(Control::Crashed(format!("{what}: {description}")));
}

fn crash_with(ctx: &mut Ctx<'_>, message: String) {
    ctx.log(LogLevel::Err, message.clone());
    let host = &env(ctx).host;
    host.count_error();
    host.control(Control::Crashed(message));
}

/// Runs `f`, turning a Java exception into a crash described by `what`.
fn or_crash<T>(ctx: &mut Ctx<'_>, what: &str, result: JResult<T>) -> JResult<Option<T>> {
    match result {
        Ok(v) => Ok(Some(v)),
        Err(Throw::Stop) => Err(Throw::Stop),
        Err(Throw::Exception(e)) => {
            crash(ctx, what, e);
            Ok(None)
        }
    }
}

/// Waits until lifecycle call `turn` may run. Returns `false` when the
/// MIDlet is being destroyed instead.
fn wait_for_turn(ctx: &mut Ctx<'_>, turn: u64) -> JResult<bool> {
    loop {
        let st = midlet_state(ctx);
        if st.destroying {
            return Ok(false);
        }
        if st.turn == turn {
            return Ok(true);
        }
        match ctx.wait_until(None)? {
            Wake::Paused => ctx.yield_now()?,
            Wake::Interrupted => {
                ctx.take_interrupt();
            }
            Wake::Notified | Wake::TimedOut => {}
        }
    }
}

/// Lets the next lifecycle call run.
fn end_turn(ctx: &mut Ctx<'_>) {
    midlet_state(ctx).turn += 1;
    ctx.notify_waiters();
}

/// The body of the first lifecycle thread, turn 0: loads the MIDlet class
/// named `class_name` (a binary name such as `com.acme.Game`), runs its
/// constructor and then `startApp`. A missing class, a class that is not
/// a MIDlet, or an exception from the constructor crashes the instance.
pub fn launch(ctx: &mut Ctx<'_>, class_name: &str) -> JResult<()> {
    let result = construct_and_start(ctx, class_name);
    end_turn(ctx);
    result
}

fn construct_and_start(ctx: &mut Ctx<'_>, class_name: &str) -> JResult<()> {
    let internal = class_name.replace('.', "/");
    let loaded = ctx.find_class(&internal);
    let what = format!("loading the MIDlet class {}", shown(class_name));
    let Some(class) = or_crash(ctx, &what, loaded)? else {
        return Ok(());
    };
    let base = ctx.find_class(CLASS)?;
    if !ctx.is_assignable(class, base) {
        crash_with(ctx, format!("{class_name} does not extend MIDlet"));
        return Ok(());
    }
    midlet_state(ctx).constructing = true;
    let constructed = ctx.construct_in(class, "()V", &[]);
    midlet_state(ctx).constructing = false;
    let Some(midlet) = or_crash(ctx, "the MIDlet's constructor", constructed)? else {
        return Ok(());
    };
    let global = Arc::new(ctx.new_global(midlet));
    midlet_state(ctx).midlet = Some(global);
    start_app(ctx, midlet)
}

/// The start of a class name a suite chose, short enough for a message.
fn shown(class_name: &str) -> String {
    const MAX_SHOWN: usize = 100;
    match class_name.char_indices().nth(MAX_SHOWN) {
        Some((end, _)) => format!("{}...", &class_name[..end]),
        None => class_name.to_owned(),
    }
}

/// Calls `startApp`. A `MIDletStateChangeException` leaves the MIDlet
/// paused, as MIDP says; any other exception crashes the instance.
///
/// A `startApp` that comes while the app has the machine paused waits for
/// the resume before it marks the MIDlet running (see
/// `HostLink::set_running_unless`). A MIDlet that paused itself gets no
/// `pauseApp` when the app pauses it, so nothing else keeps a `startApp`
/// still on its way, such as one the MIDlet's own `resumeRequest` asked
/// for, from showing a frozen game as running.
fn start_app(ctx: &mut Ctx<'_>, midlet: ObjRef) -> JResult<()> {
    let host = env(ctx).host.clone();
    while !host.set_running_unless(|| ctx.is_paused()) {
        // A safepoint: it parks until the resume.
        ctx.yield_now()?;
    }
    match ctx.call_virtual(midlet, "startApp", "()V", &[]) {
        Ok(_) => Ok(()),
        Err(Throw::Stop) => Err(Throw::Stop),
        Err(Throw::Exception(e)) => {
            let refused = ctx
                .find_class(STATE_CHANGE)
                .is_ok_and(|c| ctx.is_instance(e, c));
            if refused {
                log_exception(ctx, "startApp, which asked to stay paused", e);
                env(ctx).host.set_status(InstanceStatus::Paused);
            } else {
                crash(ctx, "startApp", e);
            }
            Ok(())
        }
    }
}

/// The body of a later lifecycle thread. `turn` is the call's place in
/// the order the control thread started lifecycle calls, counting
/// [`launch`] as 0; the call waits until every earlier one has returned.
/// `Lifecycle::Destroy` ignores it and runs at once. Without a MIDlet
/// (its constructor failed) the call does nothing.
pub fn lifecycle(ctx: &mut Ctx<'_>, which: Lifecycle, turn: u64) -> JResult<()> {
    if which == Lifecycle::Destroy {
        midlet_state(ctx).destroying = true;
        ctx.notify_waiters();
    } else if !wait_for_turn(ctx, turn)? {
        return Ok(());
    }
    let result = run_lifecycle(ctx, which);
    if which != Lifecycle::Destroy {
        end_turn(ctx);
    }
    result
}

fn run_lifecycle(ctx: &mut Ctx<'_>, which: Lifecycle) -> JResult<()> {
    let Some(midlet) = midlet(ctx) else {
        return Ok(());
    };
    match which {
        Lifecycle::Resume => start_app(ctx, midlet),
        Lifecycle::Pause => {
            let result = ctx.call_virtual(midlet, "pauseApp", "()V", &[]);
            or_crash(ctx, "pauseApp", result).map(drop)
        }
        Lifecycle::Destroy => {
            // Exceptions from destroyApp(true) are ignored: the MIDlet ends
            // whatever it throws.
            let result = ctx.call_virtual(midlet, "destroyApp", "(Z)V", &[Value::from(true)]);
            match result {
                Err(Throw::Exception(e)) => {
                    log_exception(ctx, "destroyApp", e);
                    Ok(())
                }
                other => other.map(drop),
            }
        }
    }
}

/// `getAppProperty`: the user's overrides first, then the JAD, then the
/// manifest; an exact name first, then one that differs in case.
fn app_property(ctx: &mut Ctx<'_>, key: &str) -> Option<String> {
    let env = env(ctx);
    attributes::lookup(&env.settings.properties, key)
        .or_else(|| attributes::lookup(&env.suite.properties, key))
        .map(str::to_owned)
}

/// `checkPermission`: network permissions follow the instance's network
/// policy; every other permission is denied.
fn permission(ctx: &mut Ctx<'_>, name: &str) -> i32 {
    if name.starts_with("javax.microedition.io.Connector.") {
        i32::from(env(ctx).settings.network == NetworkPolicy::Allow)
    } else {
        0
    }
}

/// `url` as a web link the app may offer to open, with its scheme in
/// lower case (Android matches schemes exactly), or `None` when it is not
/// one. A web link has the scheme `http` or `https`, in any case, and a
/// host after `//`. It holds only printable ASCII and no backslash, no
/// user name before the host, a port (when it has one) from 1 to 65535
/// and at most 4096 bytes, so the link the user reads is the page that
/// opens (see [`is_web_link`]). A link to a `.jad` or `.jar` asks the
/// phone to install a suite, which FastEmu does not do.
fn web_link(url: &str) -> Option<String> {
    if !is_web_link(url) {
        return None;
    }
    let (scheme, rest) = split_scheme(url).ok()?;
    let after = rest.strip_prefix("//")?;
    let host_end = after.find(['/', '?', '#']).unwrap_or(after.len());
    let path = &after[host_end..];
    let path = &path[..path.find(['?', '#']).unwrap_or(path.len())];
    let suite = path.rsplit_once('.').is_some_and(|(_, extension)| {
        extension.eq_ignore_ascii_case("jad") || extension.eq_ignore_ascii_case("jar")
    });
    if suite {
        return None;
    }
    Some(format!("{scheme}:{rest}"))
}

/// `platformRequest(url)`. FastEmu handles a request beside the running
/// MIDlet, so the MIDlet need not exit first and the answer is `false`.
///
/// - A web link (see [`web_link`]) waits on the instance's [`HostLink`]
///   for the app, in place of one the app has not taken yet, and the app
///   is told. The app asks the user before it opens it, as MIDP requires.
/// - An empty URL cancels a link the app has not taken yet.
/// - Anything else (a call, a message, a file, a suite to install, another
///   app's scheme) throws `ConnectionNotFoundException`, which MIDP allows
///   for requests the phone cannot handle. FastEmu never hands those to
///   the host: opening files or other apps' schemes is not safe.
///
/// A `null` URL throws `NullPointerException` before this runs, as in the
/// reference implementation and J2ME Loader: MIDP cancels with an empty
/// string, "not null".
///
/// [`HostLink`]: crate::host::HostLink
fn platform_request(ctx: &mut Ctx<'_>, url: &str) -> JResult<Value> {
    let host = env(ctx).host.clone();
    if url.is_empty() {
        if host.cancel_link() {
            ctx.log(
                LogLevel::Info,
                "the game took back its request to open a link",
            );
        }
        return Ok(Value::from(false));
    }
    let Some(link) = web_link(url) else {
        ctx.log(
            LogLevel::Warn,
            format!("the game asked to open {url:?}; FastEmu opens only web links"),
        );
        let message = format!("this phone opens only web links: {url}");
        return ctx.throw(NOT_FOUND, &message);
    };
    ctx.log(LogLevel::Info, format!("the game asked to open {link}"));
    host.request_link(link);
    Ok(Value::from(false))
}

fn string_arg(ctx: &mut Ctx<'_>, v: Value) -> JResult<String> {
    let s = ctx.non_null(v)?;
    ctx.string(s)
}

/// The classes of this module.
pub fn classes() -> Vec<NativeClass> {
    let protected = access::PROTECTED;
    let final_method = access::PUBLIC | access::FINAL;
    let midlet = NativeClass::new(CLASS)
        .abstract_class()
        .method_with("<init>", "()V", protected, |ctx, _| {
            if midlet_state(ctx).constructing {
                Ok(Value::Void)
            } else {
                ctx.throw(
                    "java/lang/SecurityException",
                    "only the application manager creates MIDlets",
                )
            }
        })
        .abstract_method_with("startApp", "()V", protected)
        .abstract_method_with("pauseApp", "()V", protected)
        .abstract_method_with("destroyApp", "(Z)V", protected)
        .method_with("notifyDestroyed", "()V", final_method, |ctx, _| {
            env(ctx).host.control(Control::Exited);
            Ok(Value::Void)
        })
        .method_with("notifyPaused", "()V", final_method, |ctx, _| {
            // Logged when it pauses the MIDlet, not on every call of a game
            // that calls it in a loop.
            if env(ctx).host.set_status(InstanceStatus::Paused) {
                ctx.log(LogLevel::Info, "the MIDlet paused itself");
            }
            Ok(Value::Void)
        })
        .method_with("resumeRequest", "()V", final_method, |ctx, _| {
            env(ctx).host.control(Control::ResumeRequest);
            Ok(Value::Void)
        })
        .method_with(
            "getAppProperty",
            "(Ljava/lang/String;)Ljava/lang/String;",
            final_method,
            |ctx, a| {
                let key = string_arg(ctx, a[1])?;
                match app_property(ctx, &key) {
                    Some(value) => Ok(ctx.new_string(&value)?.into()),
                    None => Ok(Value::NULL),
                }
            },
        )
        .method_with(
            "platformRequest",
            "(Ljava/lang/String;)Z",
            final_method,
            |ctx, a| {
                let url = string_arg(ctx, a[1])?;
                platform_request(ctx, &url)
            },
        )
        .method_with(
            "checkPermission",
            "(Ljava/lang/String;)I",
            final_method,
            |ctx, a| {
                let name = string_arg(ctx, a[1])?;
                Ok(Value::Int(permission(ctx, &name)))
            },
        );
    let state_change = NativeClass::new(STATE_CHANGE)
        .extends("java/lang/Exception")
        .method("<init>", "()V", |ctx, a| {
            let this = ctx.non_null(a[0])?;
            ctx.call_special("java/lang/Exception", this, "<init>", "()V", &[])?;
            Ok(Value::Void)
        })
        .method("<init>", "(Ljava/lang/String;)V", |ctx, a| {
            let this = ctx.non_null(a[0])?;
            ctx.call_special(
                "java/lang/Exception",
                this,
                "<init>",
                "(Ljava/lang/String;)V",
                &[a[1]],
            )?;
            Ok(Value::Void)
        });
    vec![midlet, state_change]
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use fastemu_core::link::MAX_LINK_BYTES;
    use fastemu_jvm::{MemorySource, Vm, VmConfig};

    use super::*;
    use crate::env::InstanceEnv;
    use crate::host::HostLink;

    /// A machine whose MIDlet, already made, is all natives: its
    /// `startApp` counts the calls in `starts`.
    fn machine(starts: Arc<AtomicUsize>) -> (Vm, HostLink) {
        let env = InstanceEnv::for_tests("unused");
        let host = env.host.clone();
        let mut classes = crate::classes(&fastemu_core::default_profile());
        classes.push(
            NativeClass::new("t/Natives")
                .extends(CLASS)
                .method("<init>", "()V", |_, _| Ok(Value::Void))
                .method("startApp", "()V", move |_, _| {
                    starts.fetch_add(1, Ordering::SeqCst);
                    Ok(Value::Void)
                })
                .method("pauseApp", "()V", |_, _| Ok(Value::Void))
                .method("destroyApp", "(Z)V", |_, _| Ok(Value::Void)),
        );
        let config = VmConfig {
            log: host.log_sink(),
            ..VmConfig::default()
        };
        let vm = Vm::new(config, Arc::new(MemorySource::new()), classes);
        vm.attach("test", move |ctx| -> JResult<()> {
            ctx.set_extension(env);
            let made = ctx.construct("t/Natives", "()V", &[])?;
            let global = Arc::new(ctx.new_global(made));
            midlet_state(ctx).midlet = Some(global);
            Ok(())
        })
        .expect("making the MIDlet");
        (vm, host)
    }

    #[test]
    fn a_start_app_that_comes_while_the_app_has_the_game_paused_waits_for_the_resume() {
        let starts = Arc::new(AtomicUsize::new(0));
        let (vm, host) = machine(Arc::clone(&starts));
        // As the control thread leaves a game the app paused while a
        // startApp the game asked for was on its way.
        vm.pause();
        host.set_status(InstanceStatus::Paused);
        let watch = {
            let (vm, host, starts) = (vm.clone(), host.clone(), Arc::clone(&starts));
            move || {
                // This takes the VM lock, so it runs once the startApp
                // below has let go of it: parked for the pause, or done.
                vm.thread_count();
                let seen = (host.peek_status(), starts.load(Ordering::SeqCst));
                vm.resume();
                seen
            }
        };
        let watcher = vm.attach("MIDlet", move |ctx| {
            let watcher = std::thread::spawn(watch);
            lifecycle(ctx, Lifecycle::Resume, 0).expect("startApp");
            watcher
        });
        let seen = watcher.join().expect("the watcher");
        assert_eq!(
            seen,
            (InstanceStatus::Paused, 0),
            "during the pause: the status and the startApp calls"
        );
        assert_eq!(host.peek_status(), InstanceStatus::Running);
        assert_eq!(starts.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn notify_paused_logs_only_when_it_pauses_the_midlet() {
        let (vm, host) = machine(Arc::default());
        let notify = |times: usize| {
            vm.attach("test", |ctx| -> JResult<()> {
                let midlet = midlet(ctx).expect("the MIDlet");
                for _ in 0..times {
                    ctx.call_virtual(midlet, "notifyPaused", "()V", &[])?;
                }
                Ok(())
            })
            .expect("notifyPaused");
        };
        let logged = || {
            host.drain_log()
                .iter()
                .filter(|l| l.text == "the MIDlet paused itself")
                .count()
        };
        host.set_status(InstanceStatus::Running);
        notify(1000);
        assert_eq!(logged(), 1, "one pause, one line");
        assert_eq!(host.peek_status(), InstanceStatus::Paused);
        host.set_status(InstanceStatus::Running);
        notify(1000);
        assert_eq!(logged(), 1, "the next pause has its own line");
    }

    #[test]
    fn web_links_are_http_or_https_with_a_host() {
        assert_eq!(
            web_link("http://example.com").as_deref(),
            Some("http://example.com")
        );
        assert_eq!(
            web_link("HTTPS://Example.com/a?b=c#d").as_deref(),
            Some("https://Example.com/a?b=c#d"),
            "the scheme in lower case, the rest kept"
        );
        assert_eq!(
            web_link("http://[::1]:8080/x").as_deref(),
            Some("http://[::1]:8080/x")
        );
        assert_eq!(
            web_link("http://example.com:8080/x?y=z").as_deref(),
            Some("http://example.com:8080/x?y=z")
        );
        assert_eq!(
            web_link("https://example.com:65535/").as_deref(),
            Some("https://example.com:65535/")
        );
        assert_eq!(
            web_link("https://example.com/game.jad.html").as_deref(),
            Some("https://example.com/game.jad.html")
        );
        for refused in [
            "tel:+15550100",
            "sms:+15550100",
            "mailto:a@example.com",
            "file:///c:/windows/system32/calc.exe",
            "localapp://jam/launch?midlet-name=Game",
            "javascript:alert(1)",
            "ftp://example.com/",
            "http:example.com",
            "http://",
            "http:///path",
            "http://:80/",
            "http://user@example.com/",
            "http://example.com/a b",
            "http://example.com/\n",
            "http://example.com/\u{202e}",
            "http://good.com\\.evil.com/",
            "http://example.com/a\\b",
            "http://example.com:99999/",
            "http://example.com:abc/",
            "http://example.com:0/",
            "http://example.com:/",
            "http://[::1]:70000/",
            "https://example.com/game.jad",
            "https://example.com/dir/Game.JAR?v=2",
            "noscheme",
        ] {
            assert_eq!(web_link(refused), None, "{refused:?}");
        }
        let long = format!("http://example.com/{}", "a".repeat(MAX_LINK_BYTES));
        assert_eq!(web_link(&long), None, "too long");
    }

    /// SECURITY.md, known limits: links to `localhost`, private addresses
    /// and downloads other than a `.jad` or `.jar` are still offered. Each
    /// reaches the app as the game wrote it, and the app asks the user
    /// before it opens one.
    #[test]
    fn links_to_this_computer_its_network_and_other_downloads_are_still_offered() {
        for url in [
            "http://localhost:8080/admin",
            "http://127.0.0.1/",
            "http://[::1]:8000/",
            "http://10.0.0.1/",
            "http://192.168.0.1/reboot",
            "http://169.254.169.254/latest/meta-data/",
            "https://example.com/setup.exe",
            "https://example.com/game.apk",
        ] {
            assert_eq!(web_link(url).as_deref(), Some(url), "{url}");
        }
        // The one kind of download that is not offered: a suite.
        for url in ["http://example.com/game.jad", "http://example.com/game.jar"] {
            assert_eq!(web_link(url), None, "{url}");
        }
    }
}
