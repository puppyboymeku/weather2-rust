//! Weather radar screen: the screen the `weather2:weather_radar` block opens on
//! a right-click.
//!
//! The block sends `weather2:radar_open` with its position to the player's
//! client. The client opens the shared mod screen (`crate::screen`) in radar
//! mode and asks the server for a snapshot on the `weather2:radar` payload
//! (`radar <x> <y> <z>`). The server checks that the block at that position is
//! still a weather radar, reads the storms and particle storms within
//! `RADAR_RANGE` blocks of it and replies with text: the radius (`R`), one
//! blip line per storm (`B <dx> <dz> <kind>`), and the text lines of
//! [`crate::sim::queries::radar_lines`] (`L <line>`). The screen asks again
//! every second while it is open.

use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use mod_api::*;

use crate::screen::{self, Screen};
use crate::sim::queries::{self, RadarBlip, RadarKind};

/// Id of the shared mod screen (`ClientHost::mod_screen`).
pub const SCREEN_ID: &str = "weather2";
/// Clientbound payload that opens the screen with the block position.
const OPEN_CHANNEL: &str = "weather2:radar_open";
/// Bidirectional payload: requests in, snapshot text out.
const CHANNEL: &str = "weather2:radar";
const VERSION: &str = "1";

/// Radius of the weather radar block screen, in blocks.
pub const RADAR_RANGE: f64 = 512.0;

const MAX_COLS: usize = 46;

fn channel() -> PayloadId {
    PayloadId(CHANNEL.to_string())
}

fn open_channel() -> PayloadId {
    PayloadId(OPEN_CHANNEL.to_string())
}

// ---------------------------------------------------------------------------
// Wire format: plain ASCII text lines
// ---------------------------------------------------------------------------

/// What the weather radar screen shows: the radius of the scope, the map
/// blips and the text list (nearest first).
#[derive(Clone, Debug, PartialEq)]
pub struct RadarSnapshot {
    pub radius: f64,
    pub blips: Vec<RadarBlip>,
    pub lines: Vec<String>,
}

/// Text the server sends for one snapshot, one item per line.
pub fn encode_snapshot(radius: f64, blips: &[RadarBlip], lines: &[String]) -> String {
    let mut out = format!("R {radius:.0}\n");
    for blip in blips {
        out.push_str(&format!(
            "B {:.1} {:.1} {}\n",
            blip.dx,
            blip.dz,
            blip.kind.key()
        ));
    }
    for line in lines {
        out.push_str("L ");
        out.push_str(line);
        out.push('\n');
    }
    out
}

/// Read a snapshot reply. Returns `None` for an empty reply, `gone`, or a
/// reply without a radius line.
pub fn parse_snapshot(text: &str) -> Option<RadarSnapshot> {
    let mut radius: Option<f64> = None;
    let mut blips = Vec::new();
    let mut lines = Vec::new();
    for row in text.lines() {
        let row = row.trim_end_matches('\r');
        if let Some(rest) = row.strip_prefix("R ") {
            radius = rest.trim().parse::<f64>().ok().filter(|r| r.is_finite() && *r > 0.0);
        } else if let Some(rest) = row.strip_prefix("B ") {
            let mut parts = rest.split_whitespace();
            let dx = parts.next()?.parse::<f64>().ok().filter(|v| v.is_finite())?;
            let dz = parts.next()?.parse::<f64>().ok().filter(|v| v.is_finite())?;
            let kind = RadarKind::from_key(parts.next()?)?;
            if parts.next().is_some() {
                return None;
            }
            blips.push(RadarBlip { dx, dz, kind });
        } else if let Some(rest) = row.strip_prefix("L ") {
            lines.push(rest.to_string());
        } else if !row.trim().is_empty() {
            return None;
        }
    }
    Some(RadarSnapshot {
        radius: radius?,
        blips,
        lines,
    })
}

/// The request the client sends for the radar at `pos`.
pub fn encode_request(pos: [i32; 3]) -> Vec<u8> {
    format!("radar {} {} {}", pos[0], pos[1], pos[2]).into_bytes()
}

/// Read a snapshot request. Only `radar <x> <y> <z>` is accepted.
pub fn parse_request(bytes: &[u8]) -> Option<[i32; 3]> {
    let text = std::str::from_utf8(bytes).ok()?.trim();
    let mut parts = text.split_whitespace();
    if parts.next()? != "radar" {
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

/// Read the open payload: the block position `"x y z"`.
pub fn parse_open(bytes: &[u8]) -> Option<[i32; 3]> {
    let text = std::str::from_utf8(bytes).ok()?.trim();
    let mut parts = text.split_whitespace();
    let x = parts.next()?.parse::<i32>().ok()?;
    let y = parts.next()?.parse::<i32>().ok()?;
    let z = parts.next()?.parse::<i32>().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some([x, y, z])
}

/// Snapshot reply for the radar at `pos` in dimension `dim`: `gone` when no
/// weather radar block is there, else the encoded snapshot.
pub fn reply_for(host: &mut dyn ServerHost, dim: &str, pos: [i32; 3]) -> String {
    let Some(level) = host.level(dim) else {
        return "gone".to_string();
    };
    let h: &dyn Host = &*host;
    let name = level
        .block(h, pos)
        .and_then(|key| host.block_states().name(key).ok().map(str::to_string));
    if name.as_deref() != Some("weather2:weather_radar") {
        return "gone".to_string();
    }
    let Ok(state) = crate::state_for_dim(dim).lock() else {
        return "gone".to_string();
    };
    // The block's center is the center of the scope.
    let center = [pos[0] as f64 + 0.5, pos[1] as f64, pos[2] as f64];
    let lines = queries::radar_lines(center, RADAR_RANGE, &state.objects);
    let blips = queries::radar_blips(center, RADAR_RANGE, &state.objects);
    encode_snapshot(RADAR_RANGE, &blips, &lines)
}

// ---------------------------------------------------------------------------
// Client state
// ---------------------------------------------------------------------------

static BLOCK_POS: Mutex<Option<[i32; 3]>> = Mutex::new(None);
static SNAPSHOT: Mutex<Option<RadarSnapshot>> = Mutex::new(None);
static MESSAGE: Mutex<String> = Mutex::new(String::new());
static WAS_OPEN: AtomicBool = AtomicBool::new(false);
static OPEN_TICKS: AtomicU32 = AtomicU32::new(0);

fn clip(text: &str) -> String {
    text.chars().take(MAX_COLS).collect()
}

fn set_message(text: impl Into<String>) {
    if let Ok(mut message) = MESSAGE.lock() {
        *message = text.into();
    }
}

fn store_reply(text: &str) {
    if text.trim() == "gone" {
        if let Ok(mut snapshot) = SNAPSHOT.lock() {
            *snapshot = None;
        }
        set_message("The radar block is gone.");
        return;
    }
    match parse_snapshot(text) {
        Some(snapshot) => {
            if let Ok(mut slot) = SNAPSHOT.lock() {
                *slot = Some(snapshot);
            }
            set_message("");
        }
        None => {
            if let Ok(mut snapshot) = SNAPSHOT.lock() {
                *snapshot = None;
            }
            set_message("No radar data from the server.");
        }
    }
}

// ---------------------------------------------------------------------------
// Layout and drawing
// ---------------------------------------------------------------------------

const PANEL_WIDTH: f32 = 380.0;
const PANEL_HEIGHT: f32 = 214.0;
const SCOPE_SIZE: f32 = 104.0;
const LINE_HEIGHT: f32 = 9.0;
const MAX_LIST_LINES: usize = 10;

/// The centered panel in the screen's own rectangle `[x, y, w, h]`.
pub fn panel_rect(window: [f32; 4]) -> [f32; 4] {
    let w = PANEL_WIDTH.min(window[2] - 8.0).max(140.0);
    let h = PANEL_HEIGHT.min(window[3] - 8.0).max(110.0);
    [
        window[0] + (window[2] - w) / 2.0,
        window[1] + (window[3] - h) / 2.0,
        w,
        h,
    ]
}

/// The square radar scope on the left of the panel.
pub fn scope_rect(panel: [f32; 4]) -> [f32; 4] {
    [panel[0] + 12.0, panel[1] + 22.0, SCOPE_SIZE, SCOPE_SIZE]
}

/// The storm list on the right of the panel.
pub fn list_rect(panel: [f32; 4]) -> [f32; 4] {
    let left = panel[0] + 128.0;
    [
        left,
        panel[1] + 22.0,
        (panel[0] + panel[2] - 8.0 - left).max(1.0),
        (panel[3] - 40.0).max(1.0),
    ]
}

/// Largest distance from the scope center that a blip can take, in pixels.
pub(crate) fn scope_radius(scope: [f32; 4]) -> f32 {
    scope[2] / 2.0 - 10.0
}

/// Point on the scope for a storm at offset `(dx, dz)` blocks from the radar:
/// east is right, north (-dz) is up, and `range` blocks reach the scope edge.
pub fn blip_pos(scope: [f32; 4], dx: f64, dz: f64, range: f64) -> [f32; 2] {
    let center = [scope[0] + scope[2] / 2.0, scope[1] + scope[3] / 2.0];
    let r = scope_radius(scope);
    let scale = if range > 0.0 { r as f64 / range } else { 0.0 };
    [
        center[0] + (dx * scale) as f32,
        center[1] + (dz * scale) as f32,
    ]
}

pub(crate) fn kind_color(kind: RadarKind) -> u32 {
    match kind {
        RadarKind::Tornado => 0xFFFF4030,
        RadarKind::Severe => 0xFF58A6FF,
        RadarKind::Cloud => 0xFFB8C4CC,
        RadarKind::Sandstorm => 0xFFFFD23F,
        RadarKind::Snowstorm => 0xFFFFFFFF,
        RadarKind::Hurricane => 0xFFC060FF,
    }
}

/// Legend rows under the scope: each kind with its marker colour.
pub const LEGEND: [(RadarKind, &str); 6] = [
    (RadarKind::Tornado, "Tornado - red"),
    (RadarKind::Severe, "Severe - blue"),
    (RadarKind::Cloud, "Cloud - grey"),
    (RadarKind::Sandstorm, "Sandstorm - yellow"),
    (RadarKind::Snowstorm, "Snowstorm - white"),
    (RadarKind::Hurricane, "Hurricane - violet"),
];

/// Client animation clock of the weather screens, in game ticks with partial
/// ticks. It advances by the frame's game time delta, so pausing or freezing
/// the game holds the sweep.
static SCREEN_CLOCK: AtomicU32 = AtomicU32::new(0);

/// Advance and return the screen animation clock in ticks.
pub fn advance_clock(draw: &dyn DrawContext) -> f32 {
    let delta = draw.game_time_delta_ticks();
    let delta = if delta.is_finite() && delta > 0.0 { delta } else { 0.0 };
    let time = f32::from_bits(SCREEN_CLOCK.load(Ordering::Relaxed)) + delta;
    SCREEN_CLOCK.store(time.to_bits(), Ordering::Relaxed);
    time
}

/// Radians the radar sweep turns per tick: one full turn in 4 seconds.
const SWEEP_SPEED: f32 = std::f32::consts::TAU / 80.0;

/// Radar sweep angle in radians for animation clock `time_ticks`.
pub fn sweep_angle(time_ticks: f32) -> f32 {
    (time_ticks * SWEEP_SPEED).rem_euclid(std::f32::consts::TAU)
}

fn draw_sweep_ray(
    draw: &mut dyn DrawContext,
    center: [f32; 2],
    radius: f32,
    angle: f32,
    argb: u32,
) {
    let half = 0.022;
    let a0 = angle - half;
    let a1 = angle + half;
    let r0 = radius * 0.12;
    let p = |a: f32, r: f32| [center[0] + r * a.cos(), center[1] + r * a.sin()];
    draw.quad([p(a0, r0), p(a0, radius), p(a1, radius), p(a1, r0)], argb);
}

/// Animated radar sweep on `scope`: a bright leading ray with fading trail
/// rays behind it, turning clockwise. `rgb` is 0xRRGGBB.
pub fn draw_sweep(draw: &mut dyn DrawContext, scope: [f32; 4], time_ticks: f32, rgb: u32) {
    let center = [scope[0] + scope[2] / 2.0, scope[1] + scope[3] / 2.0];
    let r = scope_radius(scope);
    let rgb = rgb & 0x00FF_FFFF;
    let lead = sweep_angle(time_ticks);
    let trails = 14usize;
    for i in (1..=trails).rev() {
        let angle = lead - i as f32 * 0.085;
        let fade = 1.0 - i as f32 / (trails as f32 + 1.0);
        let alpha = (fade * fade * 80.0) as u32;
        draw_sweep_ray(draw, center, r, angle, (alpha << 24) | rgb);
    }
    draw_sweep_ray(draw, center, r, lead, (176u32 << 24) | rgb);
}

/// Compass letters around the edge of a scope: N top, E right, S bottom, W
/// left. North is up and east is right.
pub fn draw_compass(draw: &mut dyn DrawContext, scope: [f32; 4], argb: u32) {
    let cx = scope[0] + scope[2] / 2.0;
    let cy = scope[1] + scope[3] / 2.0;
    draw.text("N", [cx - 3.0, scope[1] + 2.0], argb, false);
    draw.text("S", [cx - 3.0, scope[1] + scope[3] - 10.0], argb, false);
    draw.text("W", [scope[0] + 2.0, cy - 4.0], argb, false);
    draw.text("E", [scope[0] + scope[2] - 8.0, cy - 4.0], argb, false);
}

pub(crate) fn draw_ring(draw: &mut dyn DrawContext, center: [f32; 2], radius: f32, argb: u32) {
    let steps = ((radius * 2.6).ceil() as usize).max(12);
    for i in 0..steps {
        let a = std::f32::consts::TAU * i as f32 / steps as f32;
        let p = [center[0] + radius * a.cos(), center[1] + radius * a.sin()];
        draw.fill([p[0] - 1.0, p[1] - 1.0, 2.0, 2.0], argb);
    }
}

pub(crate) fn in_rect(r: [f32; 4], p: [f32; 2]) -> bool {
    p[0] >= r[0] && p[0] < r[0] + r[2] && p[1] >= r[1] && p[1] < r[1] + r[3]
}

// ---------------------------------------------------------------------------
// Client send and server handler
// ---------------------------------------------------------------------------

fn send_mutable(host: &mut dyn ClientHost, bytes: Vec<u8>) -> bool {
    let id = channel();
    host.server_connection_type().is_some()
        && host.has_channel(&id)
        && host.send_payload_to_server(&id, PayloadBytes(bytes)).is_ok()
}

fn send_request(host: &mut dyn ClientHost, pos: [i32; 3]) -> bool {
    send_mutable(host, encode_request(pos))
}

fn player_dimension(host: &mut dyn ServerHost, player: PlayerRef) -> String {
    let h: &dyn Host = &*host;
    player
        .dimension(h)
        .map(|id| id.to_string())
        .unwrap_or_else(|| "minecraft:overworld".to_string())
}

/// Send the open payload from a right-click to one player.
pub fn open_for(
    host: &mut dyn ServerHost,
    player: PlayerRef,
    pos: [i32; 3],
) -> Result<(), ()> {
    let bytes = format!("{} {} {}", pos[0], pos[1], pos[2]).into_bytes();
    player
        .send_payload(host, &open_channel(), PayloadBytes(bytes))
        .map(|_| ())
        .map_err(|_| ())
}

/// Server side of `weather2:radar`: answer a snapshot request.
struct RadarServerHandler;

impl IPayloadHandler for RadarServerHandler {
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
        let Some(pos) = parse_request(&payload.0) else {
            return Ok(());
        };
        let dim = player_dimension(host, player);
        let reply = reply_for(host, &dim, pos);
        let _ = player.send_payload(host, &channel(), PayloadBytes(reply.into_bytes()));
        Ok(())
    }
}

/// Client side of `weather2:radar`: store the snapshot text.
struct RadarClientHandler;

impl IPayloadHandler for RadarClientHandler {
    fn handle(
        &self,
        payload: PayloadBytes,
        context: &mut dyn IPayloadContext,
    ) -> Result<(), PayloadHandleError> {
        if context.client_host().is_err() {
            return Ok(());
        }
        let text = String::from_utf8_lossy(&payload.0);
        store_reply(&text);
        Ok(())
    }
}

/// Client side of `weather2:radar_open`: open the radar screen and ask for
/// the first snapshot.
struct OpenHandler;

impl IPayloadHandler for OpenHandler {
    fn handle(
        &self,
        payload: PayloadBytes,
        context: &mut dyn IPayloadContext,
    ) -> Result<(), PayloadHandleError> {
        let Ok(host) = context.client_host() else {
            return Ok(());
        };
        let Some(pos) = parse_open(&payload.0) else {
            return Ok(());
        };
        if let Ok(mut block_pos) = BLOCK_POS.lock() {
            *block_pos = Some(pos);
        }
        if let Ok(mut snapshot) = SNAPSHOT.lock() {
            *snapshot = None;
        }
        set_message("Requesting radar...");
        screen::set(Screen::Radar);
        if host.mod_screen_open(SCREEN_ID) {
            let _ = send_request(host, pos);
        }
        Ok(())
    }
}

/// Register the radar payloads. Call from `Hooks::register`.
pub fn register(r: &mut dyn Registrar) {
    let mut handlers = r.payload_handlers();
    handlers
        .registrar(VERSION)
        .optional()
        .play_to_client(open_channel(), Some(Arc::new(OpenHandler)));
    handlers
        .registrar(VERSION)
        .optional()
        .play_bidirectional(
            channel(),
            Arc::new(RadarServerHandler),
            Some(Arc::new(RadarClientHandler)),
        );
}

// ---------------------------------------------------------------------------
// Client hooks
// ---------------------------------------------------------------------------

/// Client tick: drop the open state when the screen is closed, and ask for a
/// fresh snapshot on the first tick after it opens and then once a second.
pub fn client_tick(host: &mut dyn ClientHost) {
    if host.mod_screen() != Some(SCREEN_ID) {
        if screen::is(Screen::Radar) {
            screen::set(Screen::None);
        }
        WAS_OPEN.store(false, Ordering::Release);
        OPEN_TICKS.store(0, Ordering::Release);
        return;
    }
    if !screen::is(Screen::Radar) {
        WAS_OPEN.store(false, Ordering::Release);
        OPEN_TICKS.store(0, Ordering::Release);
        return;
    }
    let pos = BLOCK_POS.lock().ok().and_then(|pos| *pos);
    let Some(pos) = pos else {
        return;
    };
    let was_open = WAS_OPEN.swap(true, Ordering::AcqRel);
    if !was_open {
        OPEN_TICKS.store(0, Ordering::Release);
        if !send_mutable(host, encode_request(pos)) {
            set_message("Not connected to a Weather2 server.");
        }
        return;
    }
    let ticks = OPEN_TICKS.fetch_add(1, Ordering::AcqRel).wrapping_add(1);
    if ticks % 20 == 0 {
        let _ = send_mutable(host, encode_request(pos));
    }
}

/// Whether the radar screen should draw and take clicks: the shared mod
/// screen is open (`mod_screen()`) and it is in radar mode. The title screen,
/// inventory, chat and the debug menu are all refused.
pub fn should_show(mod_screen: Option<&str>, radar_mode: bool) -> bool {
    mod_screen == Some(SCREEN_ID) && radar_mode
}

/// Draw the weather radar screen over the empty shared mod screen. This hook
/// runs for every screen (title screen, inventory, chat), so it draws only
/// while the Weather2 mod screen is open in radar mode.
pub fn screen_render(host: &dyn ClientHost, event: &mut ScreenRenderPostEvent<'_>) {
    if !should_show(host.mod_screen(), screen::is(Screen::Radar)) {
        return;
    }
    let window = event.screen.rect;
    let draw = &mut *event.draw;
    draw.draw_menu_background(window, true);
    let panel = panel_rect(window);
    draw.fill(panel, 0xE810141C);
    draw.fill([panel[0], panel[1], panel[2], 1.0], 0xFF4A90D9);
    draw.fill([panel[0], panel[1] + panel[3] - 1.0, panel[2], 1.0], 0xFF4A90D9);
    draw.text("Weather Radar", [panel[0] + 8.0, panel[1] + 5.0], 0xFFFFFFFF, false);

    let scope = scope_rect(panel);
    let center = [scope[0] + scope[2] / 2.0, scope[1] + scope[3] / 2.0];
    let time = advance_clock(draw);

    // Scope: dark green screen, three range rings, cross lines and center dot.
    draw.fill(scope, 0xFF081C10);
    draw.fill([scope[0], scope[1], scope[2], 1.0], 0xFF2FA85A);
    draw.fill([scope[0], scope[1] + scope[3] - 1.0, scope[2], 1.0], 0xFF2FA85A);
    draw.fill([scope[0], scope[1], 1.0, scope[3]], 0xFF2FA85A);
    draw.fill([scope[0] + scope[2] - 1.0, scope[1], 1.0, scope[3]], 0xFF2FA85A);
    let r = scope_radius(scope);
    for step in [1.0f32, 2.0, 3.0] {
        let ring = r * step / 3.0;
        draw_ring(draw, center, ring, 0xFF1D7A3D);
    }
    draw.fill([scope[0] + 4.0, center[1], scope[2] - 8.0, 1.0], 0x661D7A3D);
    draw.fill([center[0], scope[1] + 4.0, 1.0, scope[3] - 8.0], 0x661D7A3D);
    draw_sweep(draw, scope, time, 0x5BE08A);
    draw_compass(draw, scope, 0xFF9ADBB0);
    draw.fill([center[0] - 1.5, center[1] - 1.5, 3.0, 3.0], 0xFFE8FFF0);

    // Storm marks, newest snapshot first, pulsing gently with the sweep.
    let snapshot = SNAPSHOT.lock().ok().and_then(|s| s.clone());
    if let Some(snap) = &snapshot {
        for (i, blip) in snap.blips.iter().enumerate() {
            let p = blip_pos(scope, blip.dx, blip.dz, snap.radius);
            let pulse = 0.5 + 0.5 * (time * 0.13 + i as f32 * 0.9).sin();
            let size = 3.5 + 1.5 * pulse;
            let color = kind_color(blip.kind);
            draw.fill(
                [p[0] - size / 2.0, p[1] - size / 2.0, size, size],
                color,
            );
            if matches!(
                blip.kind,
                RadarKind::Tornado | RadarKind::Severe | RadarKind::Hurricane
            ) {
                let ring = 5.0 + 4.0 * pulse;
                let alpha = (110.0 * (1.0 - pulse) + 40.0) as u32;
                draw_ring(draw, p, ring, (alpha << 24) | (color & 0x00FF_FFFF));
            }
        }
    }

    // Legend under the scope.
    let legend_y = scope[1] + scope[3] + 7.0;
    for (i, (kind, label)) in LEGEND.iter().enumerate() {
        let y = legend_y + i as f32 * LINE_HEIGHT;
        draw.fill([scope[0], y + 1.0, 5.0, 5.0], kind_color(*kind));
        draw.text(label, [scope[0] + 8.0, y], 0xFFDCE6F0, false);
    }

    // Storm list on the right.
    let list = list_rect(panel);
    let _ = draw.push_clip(list);
    match &snapshot {
        Some(snap) => {
            for (i, line) in snap.lines.iter().take(MAX_LIST_LINES).enumerate() {
                let y = list[1] + i as f32 * LINE_HEIGHT;
                if y + LINE_HEIGHT > list[1] + list[3] + 0.5 {
                    break;
                }
                let color = if i == 0 { 0xFFFFE080 } else { 0xFFDCE6F0 };
                draw.text(&clip(line), [list[0], y], color, false);
            }
        }
        None => {
            let message = MESSAGE
                .lock()
                .map(|m| m.clone())
                .unwrap_or_else(|e| e.into_inner().clone());
            draw.text(&clip(&message), [list[0], list[1]], 0xFFDCE6F0, false);
        }
    }
    let _ = draw.pop_clip();

    let hint = format!(
        "Range {:.0} blocks. Refreshes every second. Escape closes.",
        RADAR_RANGE
    );
    draw.text(
        &hint,
        [panel[0] + 12.0, panel[1] + panel[3] - 11.0],
        0xFF9AA8B8,
        false,
    );
}

/// Take clicks on the radar panel so nothing below reacts. The screen has no
/// buttons: Escape or the Close Screen key closes it.
pub fn mouse_pressed(
    host: &dyn ClientHost,
    event: &mut ScreenMouseButtonPressedPreEvent<'_>,
) -> Flow {
    if !should_show(host.mod_screen(), screen::is(Screen::Radar)) || event.button != 0 {
        return Flow::Continue;
    }
    let panel = panel_rect(event.screen.rect);
    if in_rect(panel, event.screen.mouse) {
        Flow::Cancel
    } else {
        Flow::Continue
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_snapshot() -> RadarSnapshot {
        RadarSnapshot {
            radius: 512.0,
            blips: vec![
                RadarBlip { dx: 35.0, dz: -35.0, kind: RadarKind::Tornado },
                RadarBlip { dx: -120.5, dz: 0.0, kind: RadarKind::Snowstorm },
            ],
            lines: vec![
                "Weather radar: 2 within 512 blocks".to_string(),
                "Tornado F2 (#12): 49 blocks north-east".to_string(),
                "Snowstorm (#4): 121 blocks west".to_string(),
            ],
        }
    }

    #[test]
    fn radar_sweep_turns_one_full_circle_every_four_seconds() {
        assert!((sweep_angle(0.0)).abs() < 1e-6);
        // 80 game ticks = 4 seconds = one full turn.
        let full = sweep_angle(80.0);
        assert!(full.abs() < 0.02 || (std::f32::consts::TAU - full).abs() < 0.02);
        // A quarter turn (20 ticks) points right (east) on screen; 40 ticks
        // points down (south).
        let quarter = sweep_angle(20.0);
        assert!((quarter - std::f32::consts::FRAC_PI_2).abs() < 0.02);
        let half = sweep_angle(40.0);
        assert!((half - std::f32::consts::PI).abs() < 0.02);
        // The angle stays in 0..2pi and moves forward smoothly.
        let mut last = sweep_angle(0.0);
        for step in 1..500 {
            let a = sweep_angle(step as f32 * 0.5);
            assert!((0.0..std::f32::consts::TAU).contains(&a));
            let forward = (a - last).rem_euclid(std::f32::consts::TAU);
            assert!(forward > 0.0 && forward < 0.2, "step {step}: {last} -> {a}");
            last = a;
        }
    }

    #[test]
    fn radar_screen_shows_only_on_its_own_open_mod_screen() {
        // Title screen, inventory, chat and the debug menu never show the radar.
        assert!(!should_show(None, false));
        assert!(!should_show(None, true));
        assert!(!should_show(Some("weather2"), false));
        assert!(!should_show(Some("other_mod"), true));
        // Only the shared mod screen in radar mode shows it.
        assert!(should_show(Some("weather2"), true));
    }

    #[test]
    fn snapshots_round_trip_through_the_payload_text() {
        let snap = sample_snapshot();
        let text = encode_snapshot(snap.radius, &snap.blips, &snap.lines);
        let parsed = parse_snapshot(&text).expect("snapshot parses");
        assert_eq!(parsed.radius, 512.0);
        assert_eq!(parsed.blips, snap.blips);
        assert_eq!(parsed.lines, snap.lines);
        // Empty radar scope: heading only, no blips.
        let empty = encode_snapshot(512.0, &[], &["Weather radar: no storms within 512 blocks".to_string()]);
        let parsed = parse_snapshot(&empty).expect("empty snapshot parses");
        assert!(parsed.blips.is_empty());
        assert_eq!(parsed.lines.len(), 1);
    }

    #[test]
    fn damaged_or_gone_replies_are_refused() {
        assert_eq!(parse_snapshot(""), None);
        assert_eq!(parse_snapshot("gone"), None);
        assert_eq!(parse_snapshot("L Weather radar: no storms"), None);
        assert_eq!(parse_snapshot("R 0\n"), None);
        assert_eq!(parse_snapshot("R nan\n"), None);
        assert_eq!(parse_snapshot("R 512\nB 1 2 lava\n"), None);
        assert_eq!(parse_snapshot("R 512\nB 1 2 tornado extra\n"), None);
        assert_eq!(parse_snapshot("R 512\nhello\n"), None);
    }

    #[test]
    fn requests_and_open_payloads_parse_their_positions() {
        let pos = [100, 64, -250];
        let bytes = encode_request(pos);
        assert_eq!(parse_request(&bytes), Some(pos));
        // The open payload is the bare position.
        let open = bytes
            .strip_prefix(b"radar ")
            .expect("request begins with radar");
        assert_eq!(parse_open(open), Some(pos));
        assert_eq!(parse_open(b"1 2"), None);
        assert_eq!(parse_open(b"1 2 3 4"), None);
        assert_eq!(parse_request(b"radar 1 2"), None);
        assert_eq!(parse_request(b"status 1 2 3"), None);
        assert_eq!(parse_request(b"radar 1 2 x"), None);
        assert_eq!(parse_request(&[0xff, 0xfe]), None);
    }

    #[test]
    fn blips_map_east_right_and_north_up() {
        let scope = scope_rect([0.0, 0.0, 480.0, 270.0]);
        let center = blip_pos(scope, 0.0, 0.0, 512.0);
        assert!((center[0] - (scope[0] + scope[2] / 2.0)).abs() < 0.01);
        assert!((center[1] - (scope[1] + scope[3] / 2.0)).abs() < 0.01);
        // East (+dx) is to the right, south (+dz) is down, north (-dz) is up.
        let east = blip_pos(scope, 512.0, 0.0, 512.0);
        assert!(east[0] > center[0] && (east[1] - center[1]).abs() < 0.01);
        let north = blip_pos(scope, 0.0, -512.0, 512.0);
        assert!(north[1] < center[1] && (north[0] - center[0]).abs() < 0.01);
        let south = blip_pos(scope, 0.0, 512.0, 512.0);
        assert!(south[1] > center[1]);
        // A blip is placed at the scope edge at the radar range and scales
        // with distance, and every storm in range stays inside the scope.
        let edge = (east[0] - center[0]).abs();
        assert!((edge - scope_radius(scope)).abs() < 0.01);
        let half = blip_pos(scope, 256.0, 0.0, 512.0);
        assert!(((half[0] - center[0]) - edge / 2.0).abs() < 0.01);
        for dx in [-512.0f64, -300.0, 0.0, 300.0, 512.0] {
            let dz = (512.0f64.powi(2) - dx * dx).max(0.0).sqrt();
            let p = blip_pos(scope, dx, dz, 512.0);
            let dist = ((p[0] - center[0]).powi(2) + (p[1] - center[1]).powi(2)).sqrt();
            assert!(dist <= scope_radius(scope) + 0.05, "blip {dx},{dz} at {dist}");
            assert!(p[0] >= scope[0] && p[0] <= scope[0] + scope[2]);
            assert!(p[1] >= scope[1] && p[1] <= scope[1] + scope[3]);
        }
    }

    #[test]
    fn layout_fits_the_panel_and_keeps_the_list_clear_of_the_scope() {
        let panel = panel_rect([0.0, 0.0, 480.0, 270.0]);
        assert!(panel[0] >= 0.0 && panel[0] + panel[2] <= 480.0);
        assert!(panel[1] >= 0.0 && panel[1] + panel[3] <= 270.0);
        let scope = scope_rect(panel);
        let list = list_rect(panel);
        assert!(scope[0] >= panel[0] && scope[1] >= panel[1]);
        assert!(scope[0] + scope[2] <= panel[0] + panel[2]);
        assert!(list[0] >= scope[0] + scope[2], "list must start right of the scope");
        assert!(list[0] + list[2] <= panel[0] + panel[2]);
        assert!(list[1] + list[3] <= panel[1] + panel[3]);
        // The legend fits between the scope and the bottom hint line.
        let legend_bottom =
            scope[1] + scope[3] + 7.0 + (LEGEND.len() - 1) as f32 * LINE_HEIGHT + LINE_HEIGHT;
        let hint_y = panel[1] + panel[3] - 11.0;
        assert!(legend_bottom <= hint_y, "legend {legend_bottom} overlaps hint {hint_y}");
        // The list holds the 10 lines `radar_lines` can return.
        assert!(list[3] >= MAX_LIST_LINES as f32 * LINE_HEIGHT);
        // Every legend row is a short label.
        for (_, label) in LEGEND {
            assert!(label.chars().count() <= 18, "legend '{label}' is too long");
        }
    }
}
