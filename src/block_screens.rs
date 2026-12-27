//! Weather forecast and weather deflector screens: the screens the
//! `weather2:weather_forecast` and `weather2:weather_deflector` blocks open on
//! a right-click.
//!
//! The forecast screen ports the original 1.12 forecast display: a map of
//! storms within `FORECAST_RANGE` blocks of the block (1024, the original
//! range), coloured by kind, plus the forecast report lines (natural storm
//! rate, next event, odds, nearest storm and local wind). The deflector screen
//! ports the original two modes with a button that switches between them:
//! 0 "Turn storms away" (the default and the 1.20.1 behaviour) and 1 "Block
//! damage only" (storms pass, blocks stay safe from grabbing).
//!
//! Each screen has its own open payload (`weather2:forecast_open`,
//! `weather2:deflector_open`) and request/reply payload
//! (`weather2:forecast`, `weather2:deflector`). Requests and replies are plain
//! ASCII text lines, like the weather radar screen.

use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use mod_api::*;

use crate::radar_screen::{self, RadarSnapshot};
use crate::screen::{self, Screen};
use crate::sim::queries;

/// Id of the shared mod screen (`ClientHost::mod_screen`).
pub const SCREEN_ID: &str = "weather2";
/// Radius of the forecast map, in blocks: the original forecast range.
pub const FORECAST_RANGE: f64 = 1024.0;

const FORECAST_OPEN_CHANNEL: &str = "weather2:forecast_open";
const FORECAST_CHANNEL: &str = "weather2:forecast";
const DEFLECTOR_OPEN_CHANNEL: &str = "weather2:deflector_open";
const DEFLECTOR_CHANNEL: &str = "weather2:deflector";
const VERSION: &str = "1";

fn payload_id(channel: &str) -> PayloadId {
    PayloadId(channel.to_string())
}

// ---------------------------------------------------------------------------
// Forecast wire format
// ---------------------------------------------------------------------------

/// The request the client sends for the forecast at `pos`.
pub fn encode_forecast_request(pos: [i32; 3]) -> Vec<u8> {
    format!("forecast {} {} {}", pos[0], pos[1], pos[2]).into_bytes()
}

/// Read a forecast request: only `forecast <x> <y> <z>`.
pub fn parse_forecast_request(bytes: &[u8]) -> Option<[i32; 3]> {
    let text = std::str::from_utf8(bytes).ok()?.trim();
    let mut parts = text.split_whitespace();
    if parts.next()? != "forecast" {
        return None;
    }
    let x = parts.next()?.parse::<i32>().ok()?;
    let y = parts.next()?.parse::<i32>().ok()?;
    let z = parts.next()?.parse::<i32>().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some([x, y, z])
}

/// Snapshot reply for the forecast at `pos` in dimension `dim`: `gone` when no
/// forecast block is there, else the encoded radar-style snapshot (range,
/// storm blips, report lines).
pub fn forecast_reply_for(host: &mut dyn ServerHost, dim: &str, pos: [i32; 3]) -> String {
    let Some(level) = host.level(dim) else {
        return "gone".to_string();
    };
    let h: &dyn Host = &*host;
    let name = level
        .block(h, pos)
        .and_then(|key| host.block_states().name(key).ok().map(str::to_string));
    if name.as_deref() != Some("weather2:weather_forecast") {
        return "gone".to_string();
    }
    let center = [pos[0] as f64 + 0.5, pos[1] as f64, pos[2] as f64 + 0.5];
    let nearest = queries::nearest_storm_summary(host, dim, center, FORECAST_RANGE)
        .unwrap_or_else(|| "none within 1024 blocks".to_string());
    let game_time = host
        .level(dim)
        .and_then(|level| level.game_time(&*host))
        .unwrap_or(0);
    let last_formed = crate::state_for_dim(dim)
        .lock()
        .map(|s| s.last_storm_formed)
        .unwrap_or(0);
    let chosen = crate::sim::settings::get();
    let wait = crate::sim::natural::ticks_until_next_event(
        game_time,
        last_formed,
        chosen.storm_frequency,
    );
    let mut lines = queries::forecast_lines(
        chosen.natural_storms,
        chosen.storm_frequency,
        wait,
        &nearest,
    );
    let (wind, wind_angle) = queries::wind_reading(host, dim, pos);
    lines.push(format!(
        "Wind here: speed {:.2}, from the {}.",
        wind,
        queries::compass_name(wind_angle)
    ));
    let Ok(state) = crate::state_for_dim(dim).lock() else {
        return "gone".to_string();
    };
    let blips = queries::radar_blips(center, FORECAST_RANGE, &state.objects);
    radar_screen::encode_snapshot(FORECAST_RANGE, &blips, &lines)
}

// ---------------------------------------------------------------------------
// Deflector wire format
// ---------------------------------------------------------------------------

/// A request to the deflector screen: read the status, or set a mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeflectorRequest {
    Get([i32; 3]),
    Set([i32; 3], u8),
}

/// Request the deflector status at `pos`.
pub fn encode_deflector_get(pos: [i32; 3]) -> Vec<u8> {
    format!("deflector {} {} {}", pos[0], pos[1], pos[2]).into_bytes()
}

/// Request the deflector at `pos` to switch to `mode` (0 turns storms away,
/// 1 protects blocks only).
pub fn encode_deflector_set(pos: [i32; 3], mode: u8) -> Vec<u8> {
    format!(
        "deflector {} {} {} set {}",
        pos[0],
        pos[1],
        pos[2],
        if mode == 1 { 1 } else { 0 }
    )
    .into_bytes()
}

/// Read a deflector request: `deflector <x> <y> <z>` or
/// `deflector <x> <y> <z> set <0|1>`.
pub fn parse_deflector_request(bytes: &[u8]) -> Option<DeflectorRequest> {
    let text = std::str::from_utf8(bytes).ok()?.trim();
    let mut parts = text.split_whitespace();
    if parts.next()? != "deflector" {
        return None;
    }
    let x = parts.next()?.parse::<i32>().ok()?;
    let y = parts.next()?.parse::<i32>().ok()?;
    let z = parts.next()?.parse::<i32>().ok()?;
    let pos = [x, y, z];
    let Some(word) = parts.next() else {
        return Some(DeflectorRequest::Get(pos));
    };
    if word != "set" {
        return None;
    }
    let mode = match parts.next()? {
        "0" => 0,
        "1" => 1,
        _ => return None,
    };
    if parts.next().is_some() {
        return None;
    }
    Some(DeflectorRequest::Set(pos, mode))
}

/// What the deflector screen shows: the current mode (0 or 1) and status
/// lines.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeflectorSnapshot {
    pub mode: u8,
    pub lines: Vec<String>,
}

/// Text the server sends for a deflector snapshot.
pub fn encode_deflector_snapshot(mode: u8, lines: &[String]) -> String {
    let mut out = format!("M {}\n", if mode == 1 { 1 } else { 0 });
    for line in lines {
        out.push_str("L ");
        out.push_str(line);
        out.push('\n');
    }
    out
}

/// Read a deflector snapshot reply. Needs the mode line and rejects unknown
/// rows or a mode outside 0 and 1.
pub fn parse_deflector_snapshot(text: &str) -> Option<DeflectorSnapshot> {
    let mut mode: Option<u8> = None;
    let mut lines = Vec::new();
    for row in text.lines() {
        let row = row.trim_end_matches('\r');
        if let Some(rest) = row.strip_prefix("M ") {
            mode = match rest.trim() {
                "0" => Some(0),
                "1" => Some(1),
                _ => return None,
            };
        } else if let Some(rest) = row.strip_prefix("L ") {
            lines.push(rest.to_string());
        } else if !row.trim().is_empty() {
            return None;
        }
    }
    Some(DeflectorSnapshot {
        mode: mode?,
        lines,
    })
}

/// Snapshot reply for the deflector at `pos`: `gone` when no deflector block
/// is there. With `set` it first switches the mode, then returns the new
/// state.
pub fn deflector_reply_for(
    host: &mut dyn ServerHost,
    dim: &str,
    pos: [i32; 3],
    set: Option<u8>,
) -> String {
    let Some(level) = host.level(dim) else {
        return "gone".to_string();
    };
    let h: &dyn Host = &*host;
    let name = level
        .block(h, pos)
        .and_then(|key| host.block_states().name(key).ok().map(str::to_string));
    if name.as_deref() != Some("weather2:weather_deflector") {
        return "gone".to_string();
    }
    let Ok(mut state) = crate::state_for_dim(dim).lock() else {
        return "gone".to_string();
    };
    state.register_deflector(pos);
    if let Some(mode) = set {
        state.set_deflector_mode(pos, mode);
    }
    let mode = state.deflector_mode(pos);
    let lines = queries::deflector_lines_for(&state, pos);
    encode_deflector_snapshot(mode, &lines)
}

// ---------------------------------------------------------------------------
// Small text helpers shared by the screens
// ---------------------------------------------------------------------------

/// Wrap `text` into lines of at most `max_chars` characters, breaking between
/// words and splitting a word longer than one line.
pub fn wrap_text(text: &str, max_chars: usize) -> Vec<String> {
    let max_chars = max_chars.max(1);
    let mut lines = Vec::new();
    let mut current = String::new();
    let push_long = |word: &str, lines: &mut Vec<String>, current: &mut String| {
        let chars: Vec<char> = word.chars().collect();
        let mut start = 0;
        while start < chars.len() {
            let end = (start + max_chars).min(chars.len());
            let chunk: String = chars[start..end].iter().collect();
            if end == chars.len() {
                current.clear();
                current.push_str(&chunk);
            } else {
                lines.push(chunk);
            }
            start = end;
        }
    };
    for word in text.split_whitespace() {
        let word_len = word.chars().count();
        if word_len > max_chars {
            if !current.is_empty() {
                lines.push(std::mem::take(&mut current));
            }
            push_long(word, &mut lines, &mut current);
        } else if current.is_empty() {
            current.push_str(word);
        } else if current.chars().count() + 1 + word_len <= max_chars {
            current.push(' ');
            current.push_str(word);
        } else {
            lines.push(std::mem::take(&mut current));
            current.push_str(word);
        }
    }
    if !current.is_empty() || lines.is_empty() {
        lines.push(current);
    }
    lines
}

/// All report lines of a forecast snapshot, wrapped to `max_chars` columns.
pub fn forecast_wrapped_lines(snapshot: &RadarSnapshot, max_chars: usize) -> Vec<String> {
    let mut out = Vec::new();
    for line in &snapshot.lines {
        out.extend(wrap_text(line, max_chars));
    }
    out
}

fn in_rect(r: [f32; 4], p: [f32; 2]) -> bool {
    p[0] >= r[0] && p[0] < r[0] + r[2] && p[1] >= r[1] && p[1] < r[1] + r[3]
}

fn should_show(mod_screen: Option<&str>, active: bool) -> bool {
    mod_screen == Some(SCREEN_ID) && active
}

fn set_message(slot: &Mutex<String>, text: impl Into<String>) {
    if let Ok(mut message) = slot.lock() {
        *message = text.into();
    }
}

fn message_of(slot: &Mutex<String>) -> String {
    slot.lock()
        .map(|m| m.clone())
        .unwrap_or_else(|e| e.into_inner().clone())
}

// ---------------------------------------------------------------------------
// Client state
// ---------------------------------------------------------------------------

static FORECAST_BLOCK_POS: Mutex<Option<[i32; 3]>> = Mutex::new(None);
static FORECAST_SNAPSHOT: Mutex<Option<RadarSnapshot>> = Mutex::new(None);
static FORECAST_MESSAGE: Mutex<String> = Mutex::new(String::new());
static FORECAST_WAS_OPEN: AtomicBool = AtomicBool::new(false);
static FORECAST_TICKS: AtomicU32 = AtomicU32::new(0);

static DEFLECTOR_BLOCK_POS: Mutex<Option<[i32; 3]>> = Mutex::new(None);
static DEFLECTOR_SNAPSHOT: Mutex<Option<DeflectorSnapshot>> = Mutex::new(None);
static DEFLECTOR_MESSAGE: Mutex<String> = Mutex::new(String::new());
static DEFLECTOR_WAS_OPEN: AtomicBool = AtomicBool::new(false);
static DEFLECTOR_TICKS: AtomicU32 = AtomicU32::new(0);
/// Mode the player asked for with the Switch mode button; `client_tick` sends
/// it because the click hook cannot use the sending side of the client host.
static DEFLECTOR_PENDING_SET: Mutex<Option<u8>> = Mutex::new(None);

fn store_forecast_reply(text: &str) {
    if text.trim() == "gone" {
        if let Ok(mut slot) = FORECAST_SNAPSHOT.lock() {
            *slot = None;
        }
        set_message(&FORECAST_MESSAGE, "The forecast block is gone.");
        return;
    }
    match radar_screen::parse_snapshot(text) {
        Some(snapshot) => {
            if let Ok(mut slot) = FORECAST_SNAPSHOT.lock() {
                *slot = Some(snapshot);
            }
            set_message(&FORECAST_MESSAGE, "");
        }
        None => {
            if let Ok(mut slot) = FORECAST_SNAPSHOT.lock() {
                *slot = None;
            }
            set_message(&FORECAST_MESSAGE, "No forecast data from the server.");
        }
    }
}

fn store_deflector_reply(text: &str) {
    if text.trim() == "gone" {
        if let Ok(mut slot) = DEFLECTOR_SNAPSHOT.lock() {
            *slot = None;
        }
        set_message(&DEFLECTOR_MESSAGE, "The deflector block is gone.");
        return;
    }
    match parse_deflector_snapshot(text) {
        Some(snapshot) => {
            if let Ok(mut slot) = DEFLECTOR_SNAPSHOT.lock() {
                *slot = Some(snapshot);
            }
            set_message(&DEFLECTOR_MESSAGE, "");
        }
        None => {
            if let Ok(mut slot) = DEFLECTOR_SNAPSHOT.lock() {
                *slot = None;
            }
            set_message(&DEFLECTOR_MESSAGE, "No deflector data from the server.");
        }
    }
}

// ---------------------------------------------------------------------------
// Layout and drawing: forecast
// ---------------------------------------------------------------------------

const FORECAST_PANEL_WIDTH: f32 = 440.0;
const FORECAST_PANEL_HEIGHT: f32 = 236.0;
const FORECAST_MAP_SIZE: f32 = 136.0;
const LINE_HEIGHT: f32 = 9.0;
const FORECAST_MAX_CHARS: usize = 44;

/// The centered forecast panel in the screen rectangle `[x, y, w, h]`.
pub fn forecast_panel_rect(window: [f32; 4]) -> [f32; 4] {
    let w = FORECAST_PANEL_WIDTH.min(window[2] - 8.0).max(160.0);
    let h = FORECAST_PANEL_HEIGHT.min(window[3] - 8.0).max(120.0);
    [
        window[0] + (window[2] - w) / 2.0,
        window[1] + (window[3] - h) / 2.0,
        w,
        h,
    ]
}

/// The storm map on the left of the forecast panel.
pub fn forecast_map_rect(panel: [f32; 4]) -> [f32; 4] {
    [
        panel[0] + 12.0,
        panel[1] + 22.0,
        FORECAST_MAP_SIZE,
        FORECAST_MAP_SIZE,
    ]
}

/// The forecast text column on the right of the panel.
pub fn forecast_text_rect(panel: [f32; 4]) -> [f32; 4] {
    let left = panel[0] + 12.0 + FORECAST_MAP_SIZE + 10.0;
    [
        left,
        panel[1] + 22.0,
        (panel[0] + panel[2] - 8.0 - left).max(1.0),
        (panel[3] - 40.0).max(1.0),
    ]
}

/// Legend rows under the forecast map.
pub const FORECAST_LEGEND: [(queries::RadarKind, &str); 6] = [
    (queries::RadarKind::Tornado, "Tornado"),
    (queries::RadarKind::Severe, "Severe storm"),
    (queries::RadarKind::Cloud, "Cloud storm"),
    (queries::RadarKind::Sandstorm, "Sandstorm"),
    (queries::RadarKind::Snowstorm, "Snowstorm"),
    (queries::RadarKind::Hurricane, "Hurricane"),
];

fn render_forecast(event: &mut ScreenRenderPostEvent<'_>) {
    let window = event.screen.rect;
    let draw = &mut *event.draw;
    draw.draw_menu_background(window, true);
    let time = radar_screen::advance_clock(draw);
    let panel = forecast_panel_rect(window);
    draw.fill(panel, 0xE810141C);
    draw.fill([panel[0], panel[1], panel[2], 1.0], 0xFF4A90D9);
    draw.fill([panel[0], panel[1] + panel[3] - 1.0, panel[2], 1.0], 0xFF4A90D9);
    draw.text("Weather Forecast", [panel[0] + 8.0, panel[1] + 5.0], 0xFFFFFFFF, false);

    let map = forecast_map_rect(panel);
    let center = [map[0] + map[2] / 2.0, map[1] + map[3] / 2.0];

    // Map: dark blue screen, three range rings, cross lines, sweep and labels.
    draw.fill(map, 0xFF081820);
    draw.fill([map[0], map[1], map[2], 1.0], 0xFF3D7EC8);
    draw.fill([map[0], map[1] + map[3] - 1.0, map[2], 1.0], 0xFF3D7EC8);
    draw.fill([map[0], map[1], 1.0, map[3]], 0xFF3D7EC8);
    draw.fill([map[0] + map[2] - 1.0, map[1], 1.0, map[3]], 0xFF3D7EC8);
    let r = radar_screen::scope_radius(map);
    for step in [1.0f32, 2.0, 3.0] {
        radar_screen::draw_ring(draw, center, r * step / 3.0, 0xFF1D5A85);
    }
    draw.fill([map[0] + 4.0, center[1], map[2] - 8.0, 1.0], 0x661D5A85);
    draw.fill([center[0], map[1] + 4.0, 1.0, map[3] - 8.0], 0x661D5A85);
    radar_screen::draw_sweep(draw, map, time, 0xFF5BC0FF);
    radar_screen::draw_compass(draw, map, 0xFFA8D4F0);
    draw.fill([center[0] - 1.5, center[1] - 1.5, 3.0, 3.0], 0xFFFFFFFF);

    // Storm marks within the 1024-block range, pulsing with the sweep.
    let snapshot = FORECAST_SNAPSHOT.lock().ok().and_then(|s| s.clone());
    if let Some(snap) = &snapshot {
        for (i, blip) in snap.blips.iter().enumerate() {
            let p = radar_screen::blip_pos(map, blip.dx, blip.dz, snap.radius);
            let pulse = 0.5 + 0.5 * (time * 0.13 + i as f32 * 0.9).sin();
            let size = 3.5 + 1.5 * pulse;
            let color = radar_screen::kind_color(blip.kind);
            draw.fill([p[0] - size / 2.0, p[1] - size / 2.0, size, size], color);
            if matches!(
                blip.kind,
                queries::RadarKind::Tornado | queries::RadarKind::Severe | queries::RadarKind::Hurricane
            ) {
                let ring = 5.0 + 4.0 * pulse;
                let alpha = (110.0 * (1.0 - pulse) + 40.0) as u32;
                radar_screen::draw_ring(
                    draw,
                    p,
                    ring,
                    (alpha << 24) | (color & 0x00FF_FFFF),
                );
            }
        }
    }

    // Legend under the map.
    let legend_y = map[1] + map[3] + 7.0;
    for (i, (kind, label)) in FORECAST_LEGEND.iter().enumerate() {
        let y = legend_y + i as f32 * LINE_HEIGHT;
        draw.fill(
            [map[0], y + 1.0, 5.0, 5.0],
            radar_screen::kind_color(*kind),
        );
        draw.text(label, [map[0] + 8.0, y], 0xFFDCE6F0, false);
    }

    // Report text on the right.
    let text_rect = forecast_text_rect(panel);
    let _ = draw.push_clip(text_rect);
    match &snapshot {
        Some(snap) => {
            let wrapped = forecast_wrapped_lines(snap, FORECAST_MAX_CHARS);
            for (i, line) in wrapped.iter().enumerate() {
                let y = text_rect[1] + i as f32 * LINE_HEIGHT;
                if y + LINE_HEIGHT > text_rect[1] + text_rect[3] + 0.5 {
                    break;
                }
                let color = if i == 0 || line.starts_with("Nearest storm:") || line.starts_with("Wind here:") {
                    0xFFFFE080
                } else {
                    0xFFDCE6F0
                };
                draw.text(line, [text_rect[0], y], color, false);
            }
        }
        None => {
            let message = message_of(&FORECAST_MESSAGE);
            draw.text(&message, [text_rect[0], text_rect[1]], 0xFFDCE6F0, false);
        }
    }
    let _ = draw.pop_clip();

    let hint = format!(
        "Range {:.0} blocks. Refreshes every second. Escape closes.",
        FORECAST_RANGE
    );
    draw.text(
        &hint,
        [panel[0] + 12.0, panel[1] + panel[3] - 11.0],
        0xFF9AA8B8,
        false,
    );
}

// ---------------------------------------------------------------------------
// Layout and drawing: deflector
// ---------------------------------------------------------------------------

const DEFLECTOR_PANEL_WIDTH: f32 = 360.0;
const DEFLECTOR_PANEL_HEIGHT: f32 = 184.0;
const DEFLECTOR_BUTTON_WIDTH: f32 = 140.0;
const DEFLECTOR_BUTTON_HEIGHT: f32 = 20.0;
const DEFLECTOR_MAX_CHARS: usize = 52;

/// The centered deflector panel in the screen rectangle `[x, y, w, h]`.
pub fn deflector_panel_rect(window: [f32; 4]) -> [f32; 4] {
    let w = DEFLECTOR_PANEL_WIDTH.min(window[2] - 8.0).max(160.0);
    let h = DEFLECTOR_PANEL_HEIGHT.min(window[3] - 8.0).max(110.0);
    [
        window[0] + (window[2] - w) / 2.0,
        window[1] + (window[3] - h) / 2.0,
        w,
        h,
    ]
}

/// The "Switch mode" button at the bottom of the deflector panel.
pub fn deflector_button_rect(panel: [f32; 4]) -> [f32; 4] {
    [
        panel[0] + (panel[2] - DEFLECTOR_BUTTON_WIDTH) / 2.0,
        panel[1] + panel[3] - DEFLECTOR_BUTTON_HEIGHT - 14.0,
        DEFLECTOR_BUTTON_WIDTH,
        DEFLECTOR_BUTTON_HEIGHT,
    ]
}

fn render_deflector(frame: &mut ScreenRenderPostEvent<'_>) {
    let window = frame.screen.rect;
    let mouse = frame.screen.mouse;
    let draw = &mut *frame.draw;
    draw.draw_menu_background(window, true);
    let time = radar_screen::advance_clock(draw);
    let panel = deflector_panel_rect(window);
    draw.fill(panel, 0xE810141C);
    draw.fill([panel[0], panel[1], panel[2], 1.0], 0xFF4A90D9);
    draw.fill([panel[0], panel[1] + panel[3] - 1.0, panel[2], 1.0], 0xFF4A90D9);
    draw.text("Weather Deflector", [panel[0] + 8.0, panel[1] + 5.0], 0xFFFFFFFF, false);

    let snapshot = DEFLECTOR_SNAPSHOT.lock().ok().and_then(|s| s.clone());

    // Pulsing mode light in the title bar: red while turning storms away,
    // blue while only blocking block damage.
    if let Some(snap) = &snapshot {
        let pulse = 0.5 + 0.5 * (time * 0.12).sin();
        let color = if snap.mode == 0 { 0xFFFF6040 } else { 0xFF58A6FF };
        let size = 4.0 + 3.0 * pulse;
        let at = [panel[0] + panel[2] - 18.0, panel[1] + 7.0];
        draw.fill([at[0] - size / 2.0, at[1] - size / 2.0, size, size], color);
        let ring = 6.0 + 5.0 * pulse;
        let alpha = (100.0 * (1.0 - pulse) + 30.0) as u32;
        radar_screen::draw_ring(
            draw,
            [at[0], at[1]],
            ring,
            (alpha << 24) | (color & 0x00FF_FFFF),
        );
    }

    // Status text, wrapped to the panel width.
    let text_left = panel[0] + 12.0;
    let text_top = panel[1] + 22.0;
    let button = deflector_button_rect(panel);
    let max_y = button[1] - 5.0;
    let _ = draw.push_clip([text_left, text_top, (panel[2] - 24.0).max(1.0), (max_y - text_top).max(1.0)]);
    match &snapshot {
        Some(snap) => {
            let mut y = text_top;
            for (line_index, line) in snap.lines.iter().enumerate() {
                for wrapped in wrap_text(line, DEFLECTOR_MAX_CHARS) {
                    if y + LINE_HEIGHT > max_y + 0.5 {
                        break;
                    }
                    let color = if line_index == 0 {
                        0xFFFFE080
                    } else if line_index == 1 {
                        0xFFDCE6F0
                    } else {
                        0xFFA8B8C8
                    };
                    draw.text(&wrapped, [text_left, y], color, false);
                    y += LINE_HEIGHT;
                }
            }
        }
        None => {
            let message = message_of(&DEFLECTOR_MESSAGE);
            draw.text(&message, [text_left, text_top], 0xFFDCE6F0, false);
        }
    }
    let _ = draw.pop_clip();

    let active = snapshot.is_some();
    let highlighted = active && in_rect(button, mouse);
    let _ = draw.widget_button(
        button,
        &Text::literal("Switch mode"),
        active,
        highlighted,
    );
}

// ---------------------------------------------------------------------------
// Client send and server handlers
// ---------------------------------------------------------------------------

fn send_client(host: &mut dyn ClientHost, channel: &str, bytes: Vec<u8>) -> bool {
    let id = payload_id(channel);
    host.server_connection_type().is_some()
        && host.has_channel(&id)
        && host.send_payload_to_server(&id, PayloadBytes(bytes)).is_ok()
}

fn player_dimension(host: &mut dyn ServerHost, player: PlayerRef) -> String {
    let h: &dyn Host = &*host;
    player
        .dimension(h)
        .map(|id| id.to_string())
        .unwrap_or_else(|| "minecraft:overworld".to_string())
}

/// Send the forecast open payload from a right-click to one player.
pub fn open_forecast_for(
    host: &mut dyn ServerHost,
    player: PlayerRef,
    pos: [i32; 3],
) -> Result<(), ()> {
    let bytes = format!("{} {} {}", pos[0], pos[1], pos[2]).into_bytes();
    player
        .send_payload(host, &payload_id(FORECAST_OPEN_CHANNEL), PayloadBytes(bytes))
        .map(|_| ())
        .map_err(|_| ())
}

/// Send the deflector open payload from a right-click to one player.
pub fn open_deflector_for(
    host: &mut dyn ServerHost,
    player: PlayerRef,
    pos: [i32; 3],
) -> Result<(), ()> {
    let bytes = format!("{} {} {}", pos[0], pos[1], pos[2]).into_bytes();
    player
        .send_payload(host, &payload_id(DEFLECTOR_OPEN_CHANNEL), PayloadBytes(bytes))
        .map(|_| ())
        .map_err(|_| ())
}

struct ForecastServerHandler;

impl IPayloadHandler for ForecastServerHandler {
    fn handle(
        &self,
        payload: PayloadBytes,
        context: &mut dyn IPayloadContext,
    ) -> Result<(), PayloadHandleError> {
        let Ok(player) = context.player() else {
            return Ok(());
        };
        let Ok(host) = context.server_host() else {
            return Ok(());
        };
        let Some(pos) = parse_forecast_request(&payload.0) else {
            return Ok(());
        };
        let dim = player_dimension(host, player);
        let reply = forecast_reply_for(host, &dim, pos);
        let _ = player.send_payload(
            host,
            &payload_id(FORECAST_CHANNEL),
            PayloadBytes(reply.into_bytes()),
        );
        Ok(())
    }
}

struct ForecastClientHandler;

impl IPayloadHandler for ForecastClientHandler {
    fn handle(
        &self,
        payload: PayloadBytes,
        context: &mut dyn IPayloadContext,
    ) -> Result<(), PayloadHandleError> {
        if context.client_host().is_err() {
            return Ok(());
        }
        let text = String::from_utf8_lossy(&payload.0);
        store_forecast_reply(&text);
        Ok(())
    }
}

struct ForecastOpenHandler;

impl IPayloadHandler for ForecastOpenHandler {
    fn handle(
        &self,
        payload: PayloadBytes,
        context: &mut dyn IPayloadContext,
    ) -> Result<(), PayloadHandleError> {
        let Ok(host) = context.client_host() else {
            return Ok(());
        };
        let Some(pos) = radar_screen::parse_open(&payload.0) else {
            return Ok(());
        };
        if let Ok(mut block_pos) = FORECAST_BLOCK_POS.lock() {
            *block_pos = Some(pos);
        }
        if let Ok(mut snapshot) = FORECAST_SNAPSHOT.lock() {
            *snapshot = None;
        }
        set_message(&FORECAST_MESSAGE, "Requesting forecast...");
        screen::set(Screen::Forecast);
        if host.mod_screen_open(SCREEN_ID) {
            let _ = send_client(host, FORECAST_CHANNEL, encode_forecast_request(pos));
        }
        Ok(())
    }
}

struct DeflectorServerHandler;

impl IPayloadHandler for DeflectorServerHandler {
    fn handle(
        &self,
        payload: PayloadBytes,
        context: &mut dyn IPayloadContext,
    ) -> Result<(), PayloadHandleError> {
        let Ok(player) = context.player() else {
            return Ok(());
        };
        let Ok(host) = context.server_host() else {
            return Ok(());
        };
        let Some(request) = parse_deflector_request(&payload.0) else {
            return Ok(());
        };
        let dim = player_dimension(host, player);
        let (pos, set) = match request {
            DeflectorRequest::Get(pos) => (pos, None),
            DeflectorRequest::Set(pos, mode) => (pos, Some(mode)),
        };
        let reply = deflector_reply_for(host, &dim, pos, set);
        let _ = player.send_payload(
            host,
            &payload_id(DEFLECTOR_CHANNEL),
            PayloadBytes(reply.into_bytes()),
        );
        Ok(())
    }
}

struct DeflectorClientHandler;

impl IPayloadHandler for DeflectorClientHandler {
    fn handle(
        &self,
        payload: PayloadBytes,
        context: &mut dyn IPayloadContext,
    ) -> Result<(), PayloadHandleError> {
        if context.client_host().is_err() {
            return Ok(());
        }
        let text = String::from_utf8_lossy(&payload.0);
        store_deflector_reply(&text);
        Ok(())
    }
}

struct DeflectorOpenHandler;

impl IPayloadHandler for DeflectorOpenHandler {
    fn handle(
        &self,
        payload: PayloadBytes,
        context: &mut dyn IPayloadContext,
    ) -> Result<(), PayloadHandleError> {
        let Ok(host) = context.client_host() else {
            return Ok(());
        };
        let Some(pos) = radar_screen::parse_open(&payload.0) else {
            return Ok(());
        };
        if let Ok(mut block_pos) = DEFLECTOR_BLOCK_POS.lock() {
            *block_pos = Some(pos);
        }
        if let Ok(mut snapshot) = DEFLECTOR_SNAPSHOT.lock() {
            *snapshot = None;
        }
        if let Ok(mut pending) = DEFLECTOR_PENDING_SET.lock() {
            *pending = None;
        }
        set_message(&DEFLECTOR_MESSAGE, "Requesting deflector...");
        screen::set(Screen::Deflector);
        if host.mod_screen_open(SCREEN_ID) {
            let _ = send_client(host, DEFLECTOR_CHANNEL, encode_deflector_get(pos));
        }
        Ok(())
    }
}

/// Register the forecast and deflector payloads. Call from `Hooks::register`.
pub fn register(r: &mut dyn Registrar) {
    let mut handlers = r.payload_handlers();
    handlers
        .registrar(VERSION)
        .optional()
        .play_to_client(
            payload_id(FORECAST_OPEN_CHANNEL),
            Some(Arc::new(ForecastOpenHandler)),
        );
    handlers
        .registrar(VERSION)
        .optional()
        .play_bidirectional(
            payload_id(FORECAST_CHANNEL),
            Arc::new(ForecastServerHandler),
            Some(Arc::new(ForecastClientHandler)),
        );
    handlers
        .registrar(VERSION)
        .optional()
        .play_to_client(
            payload_id(DEFLECTOR_OPEN_CHANNEL),
            Some(Arc::new(DeflectorOpenHandler)),
        );
    handlers
        .registrar(VERSION)
        .optional()
        .play_bidirectional(
            payload_id(DEFLECTOR_CHANNEL),
            Arc::new(DeflectorServerHandler),
            Some(Arc::new(DeflectorClientHandler)),
        );
}

// ---------------------------------------------------------------------------
// Client hooks
// ---------------------------------------------------------------------------

fn reset_forecast() {
    FORECAST_WAS_OPEN.store(false, Ordering::Release);
    FORECAST_TICKS.store(0, Ordering::Release);
}

fn reset_deflector() {
    DEFLECTOR_WAS_OPEN.store(false, Ordering::Release);
    DEFLECTOR_TICKS.store(0, Ordering::Release);
    if let Ok(mut pending) = DEFLECTOR_PENDING_SET.lock() {
        *pending = None;
    }
}

/// Client tick: close the state when the screen is gone, ask for a fresh
/// snapshot on open and once a second while open, and send a mode switch
/// asked for by the deflector screen button.
pub fn client_tick(host: &mut dyn ClientHost) {
    if host.mod_screen() != Some(SCREEN_ID) {
        if screen::is(Screen::Forecast) || screen::is(Screen::Deflector) {
            screen::set(Screen::None);
        }
        reset_forecast();
        reset_deflector();
        return;
    }
    if !screen::is(Screen::Forecast) {
        reset_forecast();
    }
    if !screen::is(Screen::Deflector) {
        reset_deflector();
    }

    if screen::is(Screen::Forecast) {
        let pos = FORECAST_BLOCK_POS.lock().ok().and_then(|pos| *pos);
        if let Some(pos) = pos {
            let was_open = FORECAST_WAS_OPEN.swap(true, Ordering::AcqRel);
            if !was_open {
                FORECAST_TICKS.store(0, Ordering::Release);
                if !send_client(host, FORECAST_CHANNEL, encode_forecast_request(pos)) {
                    set_message(&FORECAST_MESSAGE, "Not connected to a Weather2 server.");
                }
            } else {
                let ticks = FORECAST_TICKS.fetch_add(1, Ordering::AcqRel).wrapping_add(1);
                if ticks >= 20 {
                    FORECAST_TICKS.store(0, Ordering::Release);
                    let _ = send_client(host, FORECAST_CHANNEL, encode_forecast_request(pos));
                }
            }
        }
    }

    if screen::is(Screen::Deflector) {
        let pos = DEFLECTOR_BLOCK_POS.lock().ok().and_then(|pos| *pos);
        if let Some(pos) = pos {
            // A mode switch from the button goes first so the reply shows the
            // new mode at once.
            let pending = DEFLECTOR_PENDING_SET
                .lock()
                .ok()
                .and_then(|mut slot| slot.take());
            let sent_set = if let Some(mode) = pending {
                if send_client(host, DEFLECTOR_CHANNEL, encode_deflector_set(pos, mode)) {
                    set_message(&DEFLECTOR_MESSAGE, "Switching mode...");
                    true
                } else {
                    set_message(&DEFLECTOR_MESSAGE, "Not connected to a Weather2 server.");
                    false
                }
            } else {
                false
            };
            if sent_set {
                DEFLECTOR_WAS_OPEN.store(true, Ordering::Release);
                return;
            }
            let was_open = DEFLECTOR_WAS_OPEN.swap(true, Ordering::AcqRel);
            if !was_open {
                DEFLECTOR_TICKS.store(0, Ordering::Release);
                if !send_client(host, DEFLECTOR_CHANNEL, encode_deflector_get(pos)) {
                    set_message(&DEFLECTOR_MESSAGE, "Not connected to a Weather2 server.");
                }
            } else {
                let ticks = DEFLECTOR_TICKS.fetch_add(1, Ordering::AcqRel).wrapping_add(1);
                if ticks >= 20 {
                    DEFLECTOR_TICKS.store(0, Ordering::Release);
                    let _ = send_client(host, DEFLECTOR_CHANNEL, encode_deflector_get(pos));
                }
            }
        }
    }
}

/// Draw the open forecast or deflector screen.
pub fn screen_render(host: &dyn ClientHost, event: &mut ScreenRenderPostEvent<'_>) {
    if should_show(host.mod_screen(), screen::is(Screen::Forecast)) {
        render_forecast(event);
    } else if should_show(host.mod_screen(), screen::is(Screen::Deflector)) {
        render_deflector(event);
    }
}

/// Take clicks on the forecast and deflector screens. A left click on the
/// "Switch mode" button of the deflector screen queues the mode switch for the
/// next client tick.
pub fn mouse_pressed(
    host: &dyn ClientHost,
    event: &mut ScreenMouseButtonPressedPreEvent<'_>,
) -> Flow {
    if event.button != 0 {
        return Flow::Continue;
    }
    if should_show(host.mod_screen(), screen::is(Screen::Forecast)) {
        let panel = forecast_panel_rect(event.screen.rect);
        return if in_rect(panel, event.screen.mouse) {
            Flow::Cancel
        } else {
            Flow::Continue
        };
    }
    if should_show(host.mod_screen(), screen::is(Screen::Deflector)) {
        let panel = deflector_panel_rect(event.screen.rect);
        if !in_rect(panel, event.screen.mouse) {
            return Flow::Continue;
        }
        let button = deflector_button_rect(panel);
        if in_rect(button, event.screen.mouse) {
            let current = DEFLECTOR_SNAPSHOT.lock().ok().and_then(|s| s.clone());
            if let Some(snap) = current {
                let next = if snap.mode == 0 { 1 } else { 0 };
                if let Ok(mut pending) = DEFLECTOR_PENDING_SET.lock() {
                    *pending = Some(next);
                }
            }
        }
        return Flow::Cancel;
    }
    Flow::Continue
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_forecast() -> RadarSnapshot {
        RadarSnapshot {
            radius: 1024.0,
            blips: vec![
                queries::RadarBlip { dx: 100.0, dz: -50.0, kind: queries::RadarKind::Tornado },
                queries::RadarBlip { dx: -400.0, dz: 250.0, kind: queries::RadarKind::Sandstorm },
            ],
            lines: vec![
                "Natural storms in this world:".to_string(),
                "Nearest storm: Tornado F2 (#3), 112 blocks north-east".to_string(),
                "Wind here: speed 0.50, from the east.".to_string(),
            ],
        }
    }

    #[test]
    fn forecast_requests_round_trip() {
        let pos = [12, 70, -340];
        assert_eq!(parse_forecast_request(&encode_forecast_request(pos)), Some(pos));
        assert_eq!(parse_forecast_request(b"forecast 1 2"), None);
        assert_eq!(parse_forecast_request(b"forecast 1 2 3 4"), None);
        assert_eq!(parse_forecast_request(b"radar 1 2 3"), None);
        assert_eq!(parse_forecast_request(b"forecast 1 2 x"), None);
        assert_eq!(parse_forecast_request(&[0xff]), None);
    }

    #[test]
    fn forecast_snapshot_uses_the_radar_wire_format() {
        let snap = sample_forecast();
        let text = radar_screen::encode_snapshot(snap.radius, &snap.blips, &snap.lines);
        let parsed = radar_screen::parse_snapshot(&text).expect("forecast snapshot parses");
        assert_eq!(parsed.radius, 1024.0);
        assert_eq!(parsed.blips, snap.blips);
        assert_eq!(parsed.lines, snap.lines);
    }

    #[test]
    fn forecast_text_wraps_to_the_column_width() {
        let wrapped = wrap_text("one two three four five six", 9);
        assert_eq!(wrapped, vec!["one two", "three", "four five", "six"]);
        for line in &wrapped {
            assert!(line.chars().count() <= 9);
        }
        // A word longer than a line is split instead of overflowing.
        let long = wrap_text("abcdefghij klm", 4);
        assert_eq!(long, vec!["abcd", "efgh", "ij", "klm"]);
        assert!(long.iter().all(|l| l.chars().count() <= 4));
        assert_eq!(wrap_text("", 10), vec![""]);
        let snap = sample_forecast();
        let lines = forecast_wrapped_lines(&snap, 32);
        assert!(lines.iter().all(|l| l.chars().count() <= 32));
        assert!(lines.iter().any(|l| l == "Natural storms in this world:"));
    }

    #[test]
    fn deflector_requests_round_trip() {
        let pos = [5, 64, -7];
        assert_eq!(
            parse_deflector_request(&encode_deflector_get(pos)),
            Some(DeflectorRequest::Get(pos))
        );
        assert_eq!(
            parse_deflector_request(&encode_deflector_set(pos, 1)),
            Some(DeflectorRequest::Set(pos, 1))
        );
        // Out-of-range modes snap to 0 on send.
        assert_eq!(
            parse_deflector_request(&encode_deflector_set(pos, 9)),
            Some(DeflectorRequest::Set(pos, 0))
        );
        assert_eq!(parse_deflector_request(b"deflector 1 2"), None);
        assert_eq!(parse_deflector_request(b"deflector 1 2 3 set"), None);
        assert_eq!(parse_deflector_request(b"deflector 1 2 3 set 2"), None);
        assert_eq!(parse_deflector_request(b"deflector 1 2 3 toggle"), None);
        assert_eq!(parse_deflector_request(b"forecast 1 2 3"), None);
        assert_eq!(parse_deflector_request(&[0xfe]), None);
    }

    #[test]
    fn deflector_snapshots_round_trip_and_reject_damage() {
        let lines = vec![
            "Mode: Block damage only".to_string(),
            "Weather deflector: block protection only, storms pass".to_string(),
        ];
        let text = encode_deflector_snapshot(1, &lines);
        let parsed = parse_deflector_snapshot(&text).expect("deflector snapshot parses");
        assert_eq!(parsed.mode, 1);
        assert_eq!(parsed.lines, lines);
        let mode0 = parse_deflector_snapshot(&encode_deflector_snapshot(0, &lines)).unwrap();
        assert_eq!(mode0.mode, 0);
        assert_eq!(parse_deflector_snapshot(""), None);
        assert_eq!(parse_deflector_snapshot("L only a line\n"), None);
        assert_eq!(parse_deflector_snapshot("M 2\n"), None);
        assert_eq!(parse_deflector_snapshot("M x\n"), None);
        assert_eq!(parse_deflector_snapshot("M 0\nhello\n"), None);
        assert_eq!(parse_deflector_snapshot("gone"), None);
    }

    #[test]
    fn forecast_layout_fits_the_panel_and_keeps_the_columns_apart() {
        let panel = forecast_panel_rect([0.0, 0.0, 480.0, 270.0]);
        assert!(panel[0] >= 0.0 && panel[0] + panel[2] <= 480.0);
        assert!(panel[1] >= 0.0 && panel[1] + panel[3] <= 270.0);
        let map = forecast_map_rect(panel);
        let text = forecast_text_rect(panel);
        assert!(map[0] >= panel[0] && map[1] >= panel[1]);
        assert!(map[0] + map[2] <= panel[0] + panel[2]);
        assert!(text[0] >= map[0] + map[2], "text starts right of the map");
        assert!(text[0] + text[2] <= panel[0] + panel[2]);
        assert!(text[1] + text[3] <= panel[1] + panel[3]);
        // The legend fits between the map and the bottom hint line.
        let legend_bottom =
            map[1] + map[3] + 7.0 + (FORECAST_LEGEND.len() - 1) as f32 * LINE_HEIGHT + LINE_HEIGHT;
        let hint_y = panel[1] + panel[3] - 11.0;
        assert!(legend_bottom <= hint_y, "legend {legend_bottom} overlaps hint {hint_y}");
        // The text column holds the wrapped report lines of a normal forecast.
        let wrapped = forecast_wrapped_lines(&sample_forecast(), FORECAST_MAX_CHARS);
        assert!(wrapped.len() as f32 * LINE_HEIGHT <= text[3]);
    }

    #[test]
    fn deflector_layout_fits_the_panel() {
        let panel = deflector_panel_rect([0.0, 0.0, 480.0, 270.0]);
        assert!(panel[0] >= 0.0 && panel[0] + panel[2] <= 480.0);
        assert!(panel[1] >= 0.0 && panel[1] + panel[3] <= 270.0);
        let button = deflector_button_rect(panel);
        assert!(button[0] >= panel[0] && button[1] >= panel[1]);
        assert!(button[0] + button[2] <= panel[0] + panel[2]);
        assert!(button[1] + button[3] <= panel[1] + panel[3]);
        // Four status lines fit above the button.
        let top = panel[1] + 22.0;
        let bottom = button[1] - 5.0;
        let lines = 4.0 + 2.0; // a little room for wrapped lines
        assert!(top + lines * LINE_HEIGHT <= bottom);
        for (_, label) in FORECAST_LEGEND {
            assert!(label.chars().count() <= 14);
        }
    }

    #[test]
    fn forecast_and_deflector_show_only_on_their_own_mod_screen() {
        assert!(!should_show(None, true));
        assert!(!should_show(Some("weather2"), false));
        assert!(!should_show(Some("other_mod"), true));
        assert!(should_show(Some("weather2"), true));
    }
}
