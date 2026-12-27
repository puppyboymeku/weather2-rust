//! Which Weather2 screen the shared mod screen shows.
//!
//! Horizon has one mod screen per mod: `mod_screen()` returns the mod id, and
//! `mod_screen_open("weather2")` opens it. The weather radar, forecast,
//! deflector and disaster screens share that screen, so this flag picks the
//! one to draw and take clicks for.
//! The open payload of each screen sets it before the screen opens; a client
//! tick clears it when the screen is gone.

use std::sync::atomic::{AtomicU8, Ordering};

/// The Weather2 screen that is open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Screen {
    None,
    Radar,
    Forecast,
    Deflector,
    Disaster,
}

static OPEN: AtomicU8 = AtomicU8::new(Screen::None as u8);

pub fn set(screen: Screen) {
    OPEN.store(screen as u8, Ordering::Release);
}

pub fn is(screen: Screen) -> bool {
    OPEN.load(Ordering::Acquire) == screen as u8
}
