//! Reduced motion (DESIGN-POWER-FEATURES §1.4).
//!
//! The desktop's "animations off" preference (`org.gnome.desktop.interface enable-animations`,
//! honoured by GNOME, and by other desktops that ship the GSettings schema) is read once at
//! startup on a worker thread, with a timeout, so the first frame never waits on it. Until the
//! answer arrives animations are on. `MACSUITE_REDUCE_MOTION=1` forces reduced motion (tests).
//!
//! When reduced, new transitions replace slides with short cross-fades: use [`panel`] for the
//! motion of a panel toggled from the keyboard or a menu and check [`reduced`] to decide between
//! sliding and fading.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use ui::anim::{Bezier, Motion, Spring};

static REDUCED: AtomicBool = AtomicBool::new(false);

/// Whether animations should be replaced by cross-fades.
pub fn reduced() -> bool {
    REDUCED.load(Ordering::Relaxed)
}

/// Read the desktop preference in the background; `done` runs when it changed something.
pub fn init(done: impl FnOnce() + Send + 'static) {
    if let Ok(v) = std::env::var("MACSUITE_REDUCE_MOTION") {
        REDUCED.store(v == "1" || v.eq_ignore_ascii_case("true"), Ordering::Relaxed);
        return;
    }
    std::thread::Builder::new()
        .name("reduced-motion".into())
        .spawn(move || {
            if let Some(false) = gsettings_bool("org.gnome.desktop.interface", "enable-animations", Duration::from_millis(1500)) {
                REDUCED.store(true, Ordering::Relaxed);
                done();
            }
        })
        .ok();
}

/// `gsettings get <schema> <key>` as a bool, or None (no gsettings, no schema, timeout).
fn gsettings_bool(schema: &str, key: &str, timeout: Duration) -> Option<bool> {
    let exe = desktop::xdg::find_executable("gsettings")?;
    let mut child = std::process::Command::new(exe)
        .args(["get", schema, key])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .ok()?;
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if start.elapsed() < timeout => std::thread::sleep(Duration::from_millis(20)),
            _ => {
                child.kill().ok();
                child.wait().ok();
                return None;
            }
        }
    }
    let mut out = String::new();
    use std::io::Read;
    child.stdout.take()?.read_to_string(&mut out).ok()?;
    match out.trim() {
        "true" => Some(true),
        "false" => Some(false),
        _ => None,
    }
}

/// Panels shown or hidden from the keyboard or a menu: critically damped
/// (`response 0.35, damping 1.0`), or a 150 ms cross-fade curve when motion is reduced.
pub fn panel() -> Motion {
    if reduced() { fade() } else { Motion::Spring(Spring::new(0.35, 1.0)) }
}

/// The 150 ms cross-fade used instead of slides when motion is reduced.
pub fn fade() -> Motion {
    Motion::Curve { duration: 0.15, curve: Bezier::EASE_IN_OUT }
}

/// Something the user dragged and let go of (split divider): `response 0.3, damping 0.8`.
pub fn released() -> Motion {
    if reduced() { fade() } else { Motion::Spring(Spring::new(0.3, 0.8)) }
}

/// Apple's scroll-deceleration projection: how far a release at `velocity` (px/s) carries.
pub fn project(velocity: f32) -> f32 {
    const DECEL: f32 = 0.998;
    (velocity / 1000.0) * DECEL / (1.0 - DECEL)
}
