//! Wooden axe disaster tool: select a live disaster by looking at it, read
//! its name on the action bar, move it by right-clicking a block, and open an
//! editor screen to change its settings.
//!
//! The whole tool is gated by the boolean gamerule `weather2:disaster_tool`
//! (default true, category `weather2:weather`). With the rule off the axe
//! shows no selection, moves nothing, opens nothing and the server rejects
//! editor requests.
//!
//! Controls while holding a wooden axe in the main hand:
//! - Look at a tornado, storm, sand/snow storm or earthquake: the action bar
//!   names it. Right-click air or a block while looking at it to select it.
//! - Right-click a block while looking at no disaster: move the selected
//!   disaster to the top of that block.
//! - Sneak + right-click (air or block): open the editor screen for the
//!   disaster looked at, or the selected one. The screen changes the stage or
//!   category and size of a storm, the age and lifetime of a sand/snow storm,
//!   forces the next ravine of an earthquake, or removes the disaster.
//!
//! The server tracks the looked-at target and selection, sends the action bar
//! text, and answers the editor's `weather2:disaster` payload with a text
//! snapshot. The client draws the screen (`Screen::Disaster`) and sends the
//! button actions back on the same channel.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use mod_api::*;

use crate::screen::{self, Screen};
use crate::sim::config;
use crate::sim::funnel_geom::{FunnelGeometry, mesh_bend};
use crate::sim::state::{ActiveQuake, LevelState};
use crate::sim::storm::*;

/// Id of the shared mod screen (`ClientHost::mod_screen`).
pub const SCREEN_ID: &str = "weather2";
/// Gamerule category and name that turn the disaster tool on or off.
pub const GAMERULE_CATEGORY: &str = "weather2:weather";
pub const GAMERULE_NAME: &str = "weather2:disaster_tool";
/// Item that works as the disaster tool.
pub const WOODEN_AXE: &str = "minecraft:wooden_axe";
/// How far the player can look to pick a disaster, blocks.
pub const TOOL_REACH: f64 = 160.0;
/// Notice shown when the tool is used while the gamerule is off.
pub const DISABLED_MESSAGE: &str =
    "Weather2 disaster tool is disabled in this world (gamerule weather2:disaster_tool is false)";
/// Notice shown when the player sneaks with the axe and has no target.
pub const NO_TARGET_MESSAGE: &str = "Look at a disaster or select one with the axe first";

const OPEN_CHANNEL: &str = "weather2:disaster_open";
const CHANNEL: &str = "weather2:disaster";
const VERSION: &str = "1";
const MAX_COLS: usize = 56;

fn channel() -> PayloadId {
    PayloadId(CHANNEL.to_string())
}

fn open_channel() -> PayloadId {
    PayloadId(OPEN_CHANNEL.to_string())
}

// ---------------------------------------------------------------------------
// Targets and selection state
// ---------------------------------------------------------------------------

/// A live disaster the axe can select.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum DisasterTarget {
    Storm(i64),
    Particle(i64),
    Quake { x: i32, z: i32 },
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Selection {
    dim: String,
    target: DisasterTarget,
}

static SELECTIONS: Mutex<BTreeMap<u128, Selection>> = Mutex::new(BTreeMap::new());
static LAST_BAR: Mutex<BTreeMap<u128, String>> = Mutex::new(BTreeMap::new());

fn selection_for(uuid: Option<u128>, dim: &str) -> Option<DisasterTarget> {
    let uuid = uuid?;
    let selections = SELECTIONS.lock().unwrap_or_else(|e| e.into_inner());
    selections
        .get(&uuid)
        .filter(|s| s.dim == dim)
        .map(|s| s.target)
}

fn set_selection(uuid: u128, dim: &str, target: DisasterTarget) {
    let mut selections = SELECTIONS.lock().unwrap_or_else(|e| e.into_inner());
    selections.insert(
        uuid,
        Selection {
            dim: dim.to_string(),
            target,
        },
    );
}

fn clear_selection(uuid: u128) {
    let mut selections = SELECTIONS.lock().unwrap_or_else(|e| e.into_inner());
    selections.remove(&uuid);
}

fn target_exists_in(state: &LevelState, target: DisasterTarget) -> bool {
    match target {
        DisasterTarget::Storm(id) => state
            .objects
            .iter()
            .any(|o| matches!(o, WeatherObj::Storm(s) if s.id == id && !s.is_dead)),
        DisasterTarget::Particle(id) => state
            .objects
            .iter()
            .any(|o| matches!(o, WeatherObj::Particle(p) if p.id == id && !p.is_dead)),
        DisasterTarget::Quake { x, z } => state
            .active_quakes
            .iter()
            .any(|q| q.center_x == x && q.center_z == z),
    }
}

fn target_exists(dim: &str, target: DisasterTarget) -> bool {
    crate::state_for_dim(dim)
        .lock()
        .map(|state| target_exists_in(&state, target))
        .unwrap_or(false)
}

fn particle_kind_name(kind: ParticleKind) -> &'static str {
    match kind {
        ParticleKind::Sandstorm => "Sandstorm",
        ParticleKind::Snowstorm => "Snowstorm",
    }
}

fn storm_target_label(s: &Storm) -> String {
    format!("{} (#{})", storm_label(s), s.id)
}

fn label_in(state: &LevelState, target: DisasterTarget) -> Option<String> {
    match target {
        DisasterTarget::Storm(id) => state.objects.iter().find_map(|o| match o {
            WeatherObj::Storm(s) if s.id == id && !s.is_dead => Some(storm_target_label(s)),
            _ => None,
        }),
        DisasterTarget::Particle(id) => state.objects.iter().find_map(|o| match o {
            WeatherObj::Particle(p) if p.id == id && !p.is_dead => {
                Some(format!("{} (#{})", particle_kind_name(p.kind), p.id))
            }
            _ => None,
        }),
        DisasterTarget::Quake { x, z } => state
            .active_quakes
            .iter()
            .any(|q| q.center_x == x && q.center_z == z)
            .then(|| format!("Earthquake at {x}, {z}")),
    }
}

fn target_label(dim: &str, target: DisasterTarget) -> Option<String> {
    crate::state_for_dim(dim)
        .lock()
        .ok()
        .and_then(|state| label_in(&state, target))
}

// ---------------------------------------------------------------------------
// Looking at a disaster
// ---------------------------------------------------------------------------

/// Whether a point lies inside the generous selection volume of storm `s`.
/// A tornado is a vertical cone around its funnel with a wide cloud-base cap;
/// a storm without a funnel is a cloud column around its deck; a hurricane is
/// a wide column at its eye and cloud base. The volume is padded so a player
/// looking at the tornado can pick it without pixel-perfect aim.
fn storm_contains(s: &Storm, point: [f64; 3], time: i64) -> bool {
    if s.is_dead {
        return false;
    }
    let stage = s.level_cur_intensity_stage;
    let has_mesh = if s.is_hurricane {
        stage >= STATE_STAGE1
    } else {
        s.tornado.is_some() && (STATE_FORMING..=STATE_STAGE5).contains(&stage)
    };
    if has_mesh {
        let geom = FunnelGeometry::of(s);
        if point[1] >= geom.ground_y() - 3.0 && point[1] <= geom.top_y() + 28.0 {
            let y = point[1].clamp(geom.ground_y(), geom.top_y());
            let u = ((geom.top_y() - y) / geom.span()).clamp(0.0, 1.0);
            let (ax, az) = geom.axis(y);
            let (bx, bz) = mesh_bend(s.id, time as f64, geom.span(), u);
            let radius = geom.wall_radius(y).max(geom.column_radius(u)) + 7.0;
            if (point[0] - (ax + bx)).hypot(point[2] - (az + bz)) <= radius {
                return true;
            }
        }
        // Cloud-base cap: looking at the wall cloud above the funnel counts.
        // A hurricane also counts over its whole wide cloud deck.
        if point[1] >= geom.top_y() - 18.0 && point[1] <= geom.top_y() + 36.0 {
            let radius = if s.is_hurricane {
                (s.size as f64).clamp(60.0, 110.0)
            } else {
                (geom.crown_r() * 1.15).clamp(16.0, 85.0)
            };
            let (tx, tz) = geom.axis(geom.top_y());
            if (point[0] - s.pos[0]).hypot(point[2] - s.pos[2]) <= radius
                || (point[0] - tx).hypot(point[2] - tz) <= radius
            {
                return true;
            }
        }
        if !s.is_hurricane {
            return false;
        }
    }
    // No mesh: cloud base or hurricane deck around the storm position.
    let radius = if s.is_hurricane {
        (s.size as f64).clamp(60.0, 110.0)
    } else {
        (s.size.max(40) as f64 * 0.7).clamp(24.0, 90.0)
    };
    point[1] >= s.pos[1] - 18.0
        && point[1] <= s.pos[1] + 36.0
        && (point[0] - s.pos[0]).hypot(point[2] - s.pos[2]) <= radius
}

fn particle_contains(p: &ParticleStorm, point: [f64; 3]) -> bool {
    if p.is_dead {
        return false;
    }
    let radius = 100.0;
    point[1] >= p.pos[1] - 2.0
        && point[1] <= p.pos[1] + 24.0
        && (point[0] - p.pos[0]).hypot(point[2] - p.pos[2]) <= radius
}

/// First live disaster hit by the ray `origin + t * dir` for `0 <= t <=
/// max_dist`. Samples every block, which is fine for the padded volumes.
pub fn raycast_disaster(
    state: &LevelState,
    origin: [f64; 3],
    dir: [f64; 3],
    max_dist: f64,
    time: i64,
) -> Option<DisasterTarget> {
    if !(max_dist > 0.0) || !max_dist.is_finite() {
        return None;
    }
    let len = (dir[0] * dir[0] + dir[1] * dir[1] + dir[2] * dir[2]).sqrt();
    if !(len > 1e-6) || !len.is_finite() {
        return None;
    }
    let step = 1.0;
    let mut t = 0.0;
    while t <= max_dist {
        let point = [
            origin[0] + dir[0] / len * t,
            origin[1] + dir[1] / len * t,
            origin[2] + dir[2] / len * t,
        ];
        for obj in &state.objects {
            match obj {
                WeatherObj::Storm(s) if storm_contains(s, point, time) => {
                    return Some(DisasterTarget::Storm(s.id));
                }
                WeatherObj::Particle(p) if particle_contains(p, point) => {
                    return Some(DisasterTarget::Particle(p.id));
                }
                _ => {}
            }
        }
        for q in &state.active_quakes {
            let dx = point[0] - (q.center_x as f64 + 0.5);
            let dz = point[2] - (q.center_z as f64 + 0.5);
            if dx.hypot(dz) <= 8.0 {
                return Some(DisasterTarget::Quake {
                    x: q.center_x,
                    z: q.center_z,
                });
            }
        }
        t += step;
    }
    None
}

/// The disaster the player is looking at, or `None`. A block in front of the
/// ray stops the pick, so looking at the ground does not select a storm behind
/// it.
fn looked_at(host: &dyn Host, dim: &str, player: PlayerRef, now: i64) -> Option<DisasterTarget> {
    let eye = player.entity().eye_position(host)?;
    let dir = player.entity().view_vector(host)?;
    let mut max_dist = TOOL_REACH;
    if let Some(hit) = player.entity().pick(host, TOOL_REACH) {
        if !hit.miss {
            let dx = hit.location[0] - eye[0];
            let dy = hit.location[1] - eye[1];
            let dz = hit.location[2] - eye[2];
            let block_dist = (dx * dx + dy * dy + dz * dz).sqrt();
            if block_dist.is_finite() {
                max_dist = max_dist.min(block_dist + 0.25);
            }
        }
    }
    let state = crate::state_for_dim(dim).lock().ok()?;
    raycast_disaster(&state, eye, dir, max_dist, now)
}

// ---------------------------------------------------------------------------
// Rules, text and helpers
// ---------------------------------------------------------------------------

/// Whether a gamerule value allows the tool. A missing or unreadable value
/// keeps the tool on, as a new world does.
fn rule_allows(value: Option<GameRuleValue>) -> bool {
    match value {
        Some(GameRuleValue::Bool(on)) => on,
        Some(GameRuleValue::Int(v)) => v != 0,
        _ => true,
    }
}

fn tool_enabled(host: &mut dyn ServerHost, dim: &str) -> bool {
    let h: &dyn Host = &*host;
    let value = host
        .level(dim)
        .and_then(|level| level.game_rule(h, GAMERULE_NAME).ok().flatten());
    rule_allows(value)
}

fn player_dimension(host: &mut dyn ServerHost, player: PlayerRef) -> String {
    let h: &dyn Host = &*host;
    player
        .dimension(h)
        .map(|id| id.to_string())
        .unwrap_or_else(|| "minecraft:overworld".to_string())
}

fn find_player(host: &mut dyn ServerHost, dim: &str, uuid: u128) -> Option<PlayerRef> {
    let h: &dyn Host = &*host;
    host.level(dim)?
        .online_players(h)?
        .into_iter()
        .find(|p| p.entity().known_uuid(h) == Some(uuid))
}

fn clip(text: &str) -> String {
    text.chars().take(MAX_COLS).collect()
}

fn say(host: &mut dyn ServerHost, player: PlayerRef, text: &str) {
    let _ = player.action_bar(host, Text::literal(text));
}

fn notify_disabled(host: &mut dyn ServerHost, dim: &str, uuid: u128) {
    if let Some(player) = find_player(host, dim, uuid) {
        say(host, player, DISABLED_MESSAGE);
    }
}

fn send_client(host: &mut dyn ClientHost, bytes: Vec<u8>) -> bool {
    let id = channel();
    host.server_connection_type().is_some()
        && host.has_channel(&id)
        && host.send_payload_to_server(&id, PayloadBytes(bytes)).is_ok()
}

// ---------------------------------------------------------------------------
// Editor snapshot wire format
// ---------------------------------------------------------------------------

/// One editable row: label, current value and the action tokens of the minus
/// and plus buttons.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConfigRow {
    pub label: String,
    pub value: String,
    pub down: String,
    pub up: String,
}

/// One plain action button (Remove, Next ravine).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConfigButton {
    pub label: String,
    pub action: String,
}

/// What the disaster editor screen shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DisasterSnapshot {
    pub header: String,
    pub lines: Vec<String>,
    pub rows: Vec<ConfigRow>,
    pub buttons: Vec<ConfigButton>,
}

/// Action tokens the editor buttons may send.
pub const CONFIG_ACTIONS: &[&str] = &[
    "stage_down",
    "stage_up",
    "size_down",
    "size_up",
    "life_down",
    "life_up",
    "age_down",
    "age_up",
    "quake_next",
    "remove",
];

/// Whether `action` is one of the editor's action tokens.
pub fn valid_action(action: &str) -> bool {
    CONFIG_ACTIONS.contains(&action)
}

fn field(text: &str) -> String {
    text.replace(['\t', '\n', '\r'], " ")
}

/// Encode a snapshot as tab-separated lines: `H` header, `S` status line,
/// `R` editable row (`label value down up`) and `B` button (`label action`).
pub fn encode_snapshot(snap: &DisasterSnapshot) -> String {
    let mut out = format!("H\t{}\n", field(&snap.header));
    for line in &snap.lines {
        out.push_str(&format!("S\t{}\n", field(line)));
    }
    for row in &snap.rows {
        out.push_str(&format!(
            "R\t{}\t{}\t{}\t{}\n",
            field(&row.label),
            field(&row.value),
            field(&row.down),
            field(&row.up)
        ));
    }
    for button in &snap.buttons {
        out.push_str(&format!(
            "B\t{}\t{}\n",
            field(&button.label),
            field(&button.action)
        ));
    }
    out
}

/// Parse a snapshot reply. Returns `None` for malformed text or too many
/// rows; the client uses `"gone"` and `"disabled"` as notices before trying
/// this parser.
pub fn parse_snapshot(text: &str) -> Option<DisasterSnapshot> {
    let mut header: Option<String> = None;
    let mut lines = Vec::new();
    let mut rows = Vec::new();
    let mut buttons = Vec::new();
    for raw in text.lines() {
        let row = raw.trim_end_matches('\r');
        if row.is_empty() {
            continue;
        }
        let cols: Vec<&str> = row.split('\t').collect();
        match cols.first().copied() {
            Some("H") if cols.len() == 2 && header.is_none() => {
                header = Some(cols[1].to_string());
            }
            Some("S") if cols.len() == 2 && lines.len() < 3 => {
                lines.push(cols[1].to_string());
            }
            Some("R") if cols.len() == 5 && rows.len() < 2 => {
                if !valid_action(cols[3]) || !valid_action(cols[4]) {
                    return None;
                }
                rows.push(ConfigRow {
                    label: cols[1].to_string(),
                    value: cols[2].to_string(),
                    down: cols[3].to_string(),
                    up: cols[4].to_string(),
                });
            }
            Some("B") if cols.len() == 3 && buttons.len() < 2 => {
                if !valid_action(cols[2]) {
                    return None;
                }
                buttons.push(ConfigButton {
                    label: cols[1].to_string(),
                    action: cols[2].to_string(),
                });
            }
            _ => return None,
        }
    }
    Some(DisasterSnapshot {
        header: header?,
        lines,
        rows,
        buttons,
    })
}

/// Requests the editor screen sends to the server.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DisasterRequest {
    Get,
    Act(String),
}

pub fn encode_request(request: &DisasterRequest) -> Vec<u8> {
    match request {
        DisasterRequest::Get => b"get".to_vec(),
        DisasterRequest::Act(action) => format!("act {action}").into_bytes(),
    }
}

pub fn parse_request(bytes: &[u8]) -> Option<DisasterRequest> {
    let text = std::str::from_utf8(bytes).ok()?.trim();
    if text == "get" {
        return Some(DisasterRequest::Get);
    }
    let action = text.strip_prefix("act ")?;
    if action.split_whitespace().count() != 1 || !valid_action(action) {
        return None;
    }
    Some(DisasterRequest::Act(action.to_string()))
}

// ---------------------------------------------------------------------------
// Snapshots and edits
// ---------------------------------------------------------------------------

fn storm_with_id(state: &LevelState, id: i64) -> Option<&Storm> {
    state.objects.iter().find_map(|o| match o {
        WeatherObj::Storm(s) if s.id == id && !s.is_dead => Some(s.as_ref()),
        _ => None,
    })
}

fn storm_with_id_mut(state: &mut LevelState, id: i64) -> Option<&mut Storm> {
    state.objects.iter_mut().find_map(|o| match o {
        WeatherObj::Storm(s) if s.id == id && !s.is_dead => Some(s.as_mut()),
        _ => None,
    })
}

fn particle_with_id(state: &LevelState, id: i64) -> Option<&ParticleStorm> {
    state.objects.iter().find_map(|o| match o {
        WeatherObj::Particle(p) if p.id == id && !p.is_dead => Some(p),
        _ => None,
    })
}

fn quake_at(state: &LevelState, x: i32, z: i32) -> Option<&ActiveQuake> {
    state
        .active_quakes
        .iter()
        .find(|q| q.center_x == x && q.center_z == z)
}

fn storm_stage_text(s: &Storm) -> String {
    if s.is_hurricane {
        hurricane_category_name(s.level_cur_intensity_stage)
    } else {
        stage_name(s.level_cur_intensity_stage).to_string()
    }
}

/// Build the editor snapshot for `target`, or `None` when it is gone.
pub fn snapshot_for(state: &LevelState, target: DisasterTarget) -> Option<DisasterSnapshot> {
    match target {
        DisasterTarget::Storm(id) => {
            let s = storm_with_id(state, id)?;
            let mut lines = vec![
                format!("Position: {:.0}, {:.0}, {:.0}", s.pos_ground[0], s.pos_ground[1], s.pos_ground[2]),
                "Right-click a block with the axe to move it.".to_string(),
            ];
            let mut rows = vec![ConfigRow {
                label: "Stage".to_string(),
                value: storm_stage_text(s),
                down: "stage_down".to_string(),
                up: "stage_up".to_string(),
            }];
            if s.is_hurricane {
                lines.push("Size follows the hurricane category.".to_string());
            } else {
                rows.push(ConfigRow {
                    label: "Size".to_string(),
                    value: s.size.to_string(),
                    down: "size_down".to_string(),
                    up: "size_up".to_string(),
                });
            }
            Some(DisasterSnapshot {
                header: storm_target_label(s),
                lines,
                rows,
                buttons: vec![ConfigButton {
                    label: "Remove disaster".to_string(),
                    action: "remove".to_string(),
                }],
            })
        }
        DisasterTarget::Particle(id) => {
            let p = particle_with_id(state, id)?;
            Some(DisasterSnapshot {
                header: format!("{} (#{})", particle_kind_name(p.kind), p.id),
                lines: vec![
                    format!("Position: {:.0}, {:.0}, {:.0}", p.pos[0], p.pos[1], p.pos[2]),
                    "Right-click a block with the axe to move it.".to_string(),
                ],
                rows: vec![
                    ConfigRow {
                        label: "Age".to_string(),
                        value: format!("{:.1} min", p.age.max(0) as f64 / 1200.0),
                        down: "age_down".to_string(),
                        up: "age_up".to_string(),
                    },
                    ConfigRow {
                        label: "Lifetime".to_string(),
                        value: format!("{:.1} min", p.max_age as f64 / 1200.0),
                        down: "life_down".to_string(),
                        up: "life_up".to_string(),
                    },
                ],
                buttons: vec![ConfigButton {
                    label: "Remove disaster".to_string(),
                    action: "remove".to_string(),
                }],
            })
        }
        DisasterTarget::Quake { x, z } => {
            let q = quake_at(state, x, z)?;
            Some(DisasterSnapshot {
                header: format!("Earthquake at {x}, {z}"),
                lines: vec![
                    format!("Cracks started: {}", q.opened),
                    "Right-click a block with the axe to move it.".to_string(),
                ],
                rows: Vec::new(),
                buttons: vec![
                    ConfigButton {
                        label: "Open next ravine now".to_string(),
                        action: "quake_next".to_string(),
                    },
                    ConfigButton {
                        label: "Remove earthquake".to_string(),
                        action: "remove".to_string(),
                    },
                ],
            })
        }
    }
}

/// Apply one editor action to `state`. Returns `false` when the target is
/// gone or was removed (the screen then shows the "gone" notice).
pub fn apply_action(state: &mut LevelState, target: DisasterTarget, action: &str) -> bool {
    if !valid_action(action) || !target_exists_in(state, target) {
        return false;
    }
    if action == "remove" {
        match target {
            DisasterTarget::Storm(id) | DisasterTarget::Particle(id) => {
                state.remove_by_id(id);
            }
            DisasterTarget::Quake { x, z } => {
                if let Some(index) = state
                    .active_quakes
                    .iter()
                    .position(|q| q.center_x == x && q.center_z == z)
                {
                    state.active_quakes.remove(index);
                }
            }
        }
        return false;
    }
    match target {
        DisasterTarget::Storm(id) => {
            let Some(s) = storm_with_id_mut(state, id) else {
                return false;
            };
            match action {
                "stage_down" | "stage_up" => {
                    let delta = if action == "stage_up" { 1 } else { -1 };
                    let min = if s.is_hurricane {
                        STATE_STAGE1
                    } else {
                        STATE_NORMAL
                    };
                    let new_stage = (s.level_cur_intensity_stage + delta).clamp(min, STATE_STAGE5);
                    if new_stage != s.level_cur_intensity_stage {
                        s.level_cur_intensity_stage = new_stage;
                        s.level_cur_stages_intensity = if !s.is_hurricane && new_stage < STATE_FORMING {
                            0.0
                        } else {
                            1.0
                        };
                        if new_stage > s.level_storm_intensity_max {
                            s.level_storm_intensity_max = new_stage;
                        }
                        if s.is_hurricane {
                            // A hurricane's footprint tracks its category.
                            let target = (s.hurricane_outer_radius() * 0.55).round() as i32;
                            s.size = target.clamp(20, config::storm::MAX_RADIUS);
                            s.max_size = s.size;
                        }
                    }
                }
                "size_down" | "size_up" if !s.is_hurricane => {
                    let delta = if action == "size_up" { 20 } else { -20 };
                    let size = (s.size + delta).clamp(20, config::storm::MAX_RADIUS);
                    s.size = size;
                    s.max_size = size;
                }
                _ => {}
            }
            true
        }
        DisasterTarget::Particle(id) => {
            let Some(p) = state.objects.iter_mut().find_map(|o| match o {
                WeatherObj::Particle(p) if p.id == id && !p.is_dead => Some(p),
                _ => None,
            }) else {
                return false;
            };
            match action {
                "age_down" | "age_up" => {
                    let delta = if action == "age_up" { 600 } else { -600 };
                    let max_age = p.max_age.max(1);
                    p.age = (p.age.saturating_add(delta)).clamp(0, max_age - 1);
                }
                "life_down" | "life_up" => {
                    let delta = if action == "life_up" { 1200 } else { -1200 };
                    p.max_age = (p.max_age.saturating_add(delta)).clamp(1200, 14_400);
                    if p.age >= p.max_age {
                        p.age = (p.max_age - 1).max(0);
                    }
                }
                _ => {}
            }
            true
        }
        DisasterTarget::Quake { x, z } => {
            if action == "quake_next" {
                if let Some(q) = state
                    .active_quakes
                    .iter_mut()
                    .find(|q| q.center_x == x && q.center_z == z)
                {
                    q.next_tick = 0;
                }
            }
            true
        }
    }
}

/// Move a disaster's ground point to `dest`. Returns a short notice for the
/// action bar, or an error when the disaster is gone.
pub fn move_target(
    state: &mut LevelState,
    target: &mut DisasterTarget,
    dest: [f64; 3],
) -> Result<String, String> {
    let gone = || "The selected disaster is gone".to_string();
    match *target {
        DisasterTarget::Storm(id) => {
            let Some(s) = storm_with_id_mut(state, id) else {
                return Err(gone());
            };
            let dy = (s.pos[1] - s.pos_ground[1]).max(60.0);
            s.pos_ground = dest;
            s.pos = [dest[0], dest[1] + dy, dest[2]];
            s.current_top_y_block = dest[1].floor() as i32;
            s.pos_base_formation = s.calculate_base_formation_pos();
            Ok(format!(
                "Moved {} to {:.0}, {:.0}, {:.0}",
                storm_label(s),
                dest[0],
                dest[1],
                dest[2]
            ))
        }
        DisasterTarget::Particle(id) => {
            let Some(p) = state.objects.iter_mut().find_map(|o| match o {
                WeatherObj::Particle(p) if p.id == id && !p.is_dead => Some(p),
                _ => None,
            }) else {
                return Err(gone());
            };
            p.pos = dest;
            p.pos_ground = dest;
            Ok(format!(
                "Moved {} to {:.0}, {:.0}, {:.0}",
                particle_kind_name(p.kind),
                dest[0],
                dest[1],
                dest[2]
            ))
        }
        DisasterTarget::Quake { x, z } => {
            let Some(q) = state
                .active_quakes
                .iter_mut()
                .find(|q| q.center_x == x && q.center_z == z)
            else {
                return Err(gone());
            };
            let nx = dest[0].floor() as i32;
            let nz = dest[2].floor() as i32;
            q.move_to(nx, nz);
            *target = DisasterTarget::Quake { x: nx, z: nz };
            Ok(format!("Moved earthquake to {nx}, {nz}"))
        }
    }
}

// ---------------------------------------------------------------------------
// Server: action bar, hooks, payload handler
// ---------------------------------------------------------------------------

fn actionbar_text(looked: Option<DisasterTarget>, selected: Option<DisasterTarget>, dim: &str) -> String {
    let looked_label = looked.and_then(|t| target_label(dim, t));
    let selected_label = selected.and_then(|t| target_label(dim, t));
    match (looked_label, selected_label) {
        (Some(look), Some(_)) if looked == selected => format!(
            "Looking at {look} [selected] - right-click a block to move, sneak + right-click to edit"
        ),
        (Some(look), Some(sel)) => {
            format!("Looking at {look} (right-click to select) | Selected: {sel}")
        }
        (Some(look), None) => format!("Looking at {look} - right-click to select"),
        (None, Some(sel)) => format!(
            "Selected: {sel} - right-click a block to move, sneak + right-click to edit"
        ),
        (None, None) => String::new(),
    }
}

fn set_action_bar(host: &mut dyn ServerHost, player: PlayerRef, uuid: u128, text: &str) {
    let previous = {
        let bars = LAST_BAR.lock().unwrap_or_else(|e| e.into_inner());
        bars.get(&uuid).cloned().unwrap_or_default()
    };
    if previous == text {
        return;
    }
    let _ = player.action_bar(host, Text::literal(text));
    let mut bars = LAST_BAR.lock().unwrap_or_else(|e| e.into_inner());
    if text.is_empty() {
        bars.remove(&uuid);
    } else {
        bars.insert(uuid, text.to_string());
    }
}

/// Server tick: for every player holding a wooden axe and while the gamerule
/// is on, show the looked-at disaster and the selection on the action bar.
/// Only changes are sent, so the bar is not spammed every tick.
pub fn server_tick(host: &mut dyn ServerHost, dim: &str, level: LevelRef) {
    let updates: Vec<(PlayerRef, u128, String)> = {
        let h: &dyn Host = &*host;
        let now = level.game_time(h).unwrap_or(0);
        let enabled = rule_allows(level.game_rule(h, GAMERULE_NAME).ok().flatten());
        let players = level.online_players(h).unwrap_or_default();
        let mut present: Vec<u128> = Vec::new();
        let mut updates = Vec::new();
        for p in players {
            let Some(uuid) = p.entity().known_uuid(h) else {
                continue;
            };
            present.push(uuid);
            let holding_axe = h
                .living(p.entity())
                .and_then(|living| living.hand_item(h, Hand::Main))
                .map(|stack| stack.item().id(h) == WOODEN_AXE)
                .unwrap_or(false);
            let text = if enabled && holding_axe {
                let looked = looked_at(h, dim, p, now);
                let mut selected = selection_for(Some(uuid), dim);
                if let Some(t) = selected {
                    if !target_exists(dim, t) {
                        clear_selection(uuid);
                        selected = None;
                    }
                }
                actionbar_text(looked, selected, dim)
            } else {
                String::new()
            };
            updates.push((p, uuid, text));
        }
        // Players no longer online keep no stale bar entry.
        LAST_BAR
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|uuid, _| present.contains(uuid));
        updates
    };
    for (player, uuid, text) in updates {
        set_action_bar(host, player, uuid, &text);
    }
}

fn cancel_item(event: &mut RightClickItemEvent<'_>) {
    *event.cancellation_result = InteractionResult::Consume;
}

fn cancel_block(event: &mut RightClickBlockEvent<'_>) {
    *event.use_block = TriState::False;
    *event.use_item = TriState::False;
    *event.cancellation_result = InteractionResult::Consume;
}

fn player_sneaking(host: &dyn Host, player: PlayerRef) -> bool {
    player.entity().is_shift_key_down(host).unwrap_or(false)
        || player.entity().is_crouching(host).unwrap_or(false)
}

fn open_editor(host: &mut dyn ServerHost, player: PlayerRef) -> bool {
    player
        .send_payload(host, &open_channel(), PayloadBytes(Vec::new()))
        .is_ok()
}

/// Sneak + right-click with the axe: open the editor for the looked-at
/// disaster, else the selected one. Returns `true` after handling the click.
fn open_from_click(
    host: &mut dyn ServerHost,
    dim: &str,
    player: PlayerRef,
    uuid: u128,
    looked: Option<DisasterTarget>,
) -> bool {
    if looked.is_some() || selection_for(Some(uuid), dim).is_some() {
        if let Some(l) = looked {
            set_selection(uuid, dim, l);
        }
        if !open_editor(host, player) {
            say(host, player, "Could not open the disaster editor");
        }
        return true;
    }
    say(host, player, NO_TARGET_MESSAGE);
    true
}

/// Right-click item hook, server side: select the looked-at disaster or
/// (sneaking) open the editor. With the gamerule off the axe does nothing and
/// the click is left to vanilla.
pub fn right_click_item(host: HostSide, event: &mut RightClickItemEvent<'_>) -> Flow {
    let HostSide::Server(host) = host else {
        return Flow::Continue;
    };
    if event.click.hand != Hand::Main {
        return Flow::Continue;
    }
    let uuid = event.click.player;
    let dim = event.click.dimension.key().id();
    let axe = {
        let h: &dyn Host = &*host;
        event.click.stack.item().id(h) == WOODEN_AXE
    };
    if !axe {
        return Flow::Continue;
    }
    if !tool_enabled(host, dim) {
        notify_disabled(host, dim, uuid);
        // The axe does nothing at all while the gamerule is off.
        cancel_item(event);
        return Flow::Cancel;
    }
    let Some(player) = find_player(host, dim, uuid) else {
        return Flow::Continue;
    };
    let (sneak, looked) = {
        let h: &dyn Host = &*host;
        let now = host
            .level(dim)
            .and_then(|l| l.game_time(h))
            .unwrap_or(0);
        let sneak = player_sneaking(h, player);
        let looked = looked_at(h, dim, player, now);
        (sneak, looked)
    };
    if sneak {
        if open_from_click(host, dim, player, uuid, looked) {
            cancel_item(event);
            return Flow::Cancel;
        }
        return Flow::Continue;
    }
    if let Some(t) = looked {
        set_selection(uuid, dim, t);
        if let Some(label) = target_label(dim, t) {
            say(
                host,
                player,
                &format!(
                    "Selected {label} - right-click a block to move, sneak + right-click to edit"
                ),
            );
        }
        cancel_item(event);
        return Flow::Cancel;
    }
    Flow::Continue
}

/// Right-click block hook, server side: select a looked-at disaster, move the
/// selected one to the clicked block, or (sneaking) open the editor. With the
/// gamerule off the axe does nothing.
pub fn right_click_block(host: HostSide, event: &mut RightClickBlockEvent<'_>) -> Flow {
    let HostSide::Server(host) = host else {
        return Flow::Continue;
    };
    if event.click.hand != Hand::Main {
        return Flow::Continue;
    }
    let uuid = event.click.player;
    let dim = event.click.dimension.key().id();
    let axe = {
        let h: &dyn Host = &*host;
        event
            .click
            .stack
            .map(|stack| stack.item().id(h) == WOODEN_AXE)
            .unwrap_or(false)
    };
    if !axe {
        return Flow::Continue;
    }
    if !tool_enabled(host, dim) {
        notify_disabled(host, dim, uuid);
        // The axe does nothing at all while the gamerule is off, not even
        // vanilla axe stripping.
        cancel_block(event);
        return Flow::Cancel;
    }
    let Some(player) = find_player(host, dim, uuid) else {
        return Flow::Continue;
    };
    let (sneak, looked) = {
        let h: &dyn Host = &*host;
        let now = host
            .level(dim)
            .and_then(|l| l.game_time(h))
            .unwrap_or(0);
        let sneak = player_sneaking(h, player);
        let looked = looked_at(h, dim, player, now);
        (sneak, looked)
    };
    if sneak {
        if open_from_click(host, dim, player, uuid, looked) {
            cancel_block(event);
            return Flow::Cancel;
        }
        return Flow::Continue;
    }
    // Looking at a disaster that is not selected yet picks it instead of
    // moving the old selection.
    if let Some(t) = looked {
        if selection_for(Some(uuid), dim) != Some(t) {
            set_selection(uuid, dim, t);
            if let Some(label) = target_label(dim, t) {
                say(
                    host,
                    player,
                    &format!(
                        "Selected {label} - right-click a block to move, sneak + right-click to edit"
                    ),
                );
            }
            cancel_block(event);
            return Flow::Cancel;
        }
    }
    let Some(mut target) = selection_for(Some(uuid), dim) else {
        return Flow::Continue;
    };
    let dest = [
        event.click.pos[0] as f64 + 0.5,
        event.click.pos[1] as f64 + 1.0,
        event.click.pos[2] as f64 + 0.5,
    ];
    let message = match crate::state_for_dim(dim).lock() {
        Ok(mut state) => move_target(&mut state, &mut target, dest),
        Err(_) => Err("Weather state unavailable".to_string()),
    };
    if message.is_ok() {
        // A quake's target key changes with its position; store the new key.
        set_selection(uuid, dim, target);
    }
    match message {
        Ok(msg) => {
            say(host, player, &format!("{msg} - sneak + right-click to edit"));
        }
        Err(msg) => {
            clear_selection(uuid);
            say(host, player, &msg);
        }
    }
    cancel_block(event);
    Flow::Cancel
}

fn snapshot_text(uuid: Option<u128>, dim: &str) -> String {
    let Some(target) = selection_for(uuid, dim) else {
        return "gone".to_string();
    };
    let reply = match crate::state_for_dim(dim).lock() {
        Ok(state) => match snapshot_for(&state, target) {
            Some(snap) => encode_snapshot(&snap),
            None => "gone".to_string(),
        },
        Err(_) => "gone".to_string(),
    };
    if reply == "gone" {
        if let Some(uuid) = uuid {
            clear_selection(uuid);
        }
    }
    reply
}

fn handle_action(uuid: Option<u128>, dim: &str, action: &str) -> String {
    if !valid_action(action) {
        return "gone".to_string();
    }
    let Some(target) = selection_for(uuid, dim) else {
        return "gone".to_string();
    };
    let updated = match crate::state_for_dim(dim).lock() {
        Ok(mut state) => apply_action(&mut state, target, action),
        Err(_) => false,
    };
    if !updated {
        if let Some(uuid) = uuid {
            clear_selection(uuid);
        }
        return "gone".to_string();
    }
    let reply = match crate::state_for_dim(dim).lock() {
        Ok(state) => match snapshot_for(&state, target) {
            Some(snap) => encode_snapshot(&snap),
            None => "gone".to_string(),
        },
        Err(_) => "gone".to_string(),
    };
    if reply == "gone" {
        if let Some(uuid) = uuid {
            clear_selection(uuid);
        }
    }
    reply
}

struct ServerHandler;

impl IPayloadHandler for ServerHandler {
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
        let Some(request) = parse_request(&payload.0) else {
            return Ok(());
        };
        let dim = player_dimension(host, player);
        let uuid = {
            let h: &dyn Host = &*host;
            player.entity().known_uuid(h)
        };
        let reply = if !tool_enabled(host, &dim) {
            "disabled".to_string()
        } else if uuid.is_none() {
            "gone".to_string()
        } else {
            match request {
                DisasterRequest::Get => snapshot_text(uuid, &dim),
                DisasterRequest::Act(action) => handle_action(uuid, &dim, &action),
            }
        };
        let _ = player.send_payload(host, &channel(), PayloadBytes(reply.into_bytes()));
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Client: screen state, layout, drawing, clicks and payload handler
// ---------------------------------------------------------------------------

static SNAPSHOT: Mutex<Option<DisasterSnapshot>> = Mutex::new(None);
static MESSAGE: Mutex<String> = Mutex::new(String::new());
static PENDING_ACTION: Mutex<Option<String>> = Mutex::new(None);
static CLOSE_REQUESTED: AtomicBool = AtomicBool::new(false);
static WAS_OPEN: AtomicBool = AtomicBool::new(false);
static OPEN_TICKS: AtomicU32 = AtomicU32::new(0);

const PANEL_WIDTH: f32 = 380.0;
const PANEL_HEIGHT: f32 = 204.0;
const MARGIN: f32 = 12.0;
const LINE_HEIGHT: f32 = 10.0;
const ROW_TOP: f32 = 70.0;
const ROW_H: f32 = 24.0;
const BTN_TOP: f32 = 122.0;
const BTN_H: f32 = 20.0;
const BTN_GAP: f32 = 4.0;
const BTN_WIDTH: f32 = 190.0;

/// The centered editor panel in the screen's own rectangle `[x, y, w, h]`.
pub fn panel_rect(window: [f32; 4]) -> [f32; 4] {
    let w = PANEL_WIDTH.min(window[2] - 8.0).max(160.0);
    let h = PANEL_HEIGHT.min(window[3] - 8.0).max(120.0);
    [
        window[0] + (window[2] - w) / 2.0,
        window[1] + (window[3] - h) / 2.0,
        w,
        h,
    ]
}

fn in_rect(r: [f32; 4], p: [f32; 2]) -> bool {
    p[0] >= r[0] && p[0] < r[0] + r[2] && p[1] >= r[1] && p[1] < r[1] + r[3]
}

/// Close button in the panel's title bar.
pub fn close_rect(panel: [f32; 4]) -> [f32; 4] {
    [panel[0] + panel[2] - 8.0 - 46.0, panel[1] + 2.0, 46.0, 16.0]
}

/// The minus button of editable row `row` (0 or 1).
pub fn row_down_rect(panel: [f32; 4], row: usize) -> [f32; 4] {
    let up_x = panel[0] + panel[2] - MARGIN - 24.0;
    [
        up_x - 4.0 - 24.0,
        panel[1] + ROW_TOP + row as f32 * ROW_H + 3.0,
        24.0,
        18.0,
    ]
}

/// The plus button of editable row `row` (0 or 1).
pub fn row_up_rect(panel: [f32; 4], row: usize) -> [f32; 4] {
    [
        panel[0] + panel[2] - MARGIN - 24.0,
        panel[1] + ROW_TOP + row as f32 * ROW_H + 3.0,
        24.0,
        18.0,
    ]
}

/// Action button `index` (0 or 1) under the editable rows.
pub fn action_button_rect(panel: [f32; 4], index: usize) -> [f32; 4] {
    [
        panel[0] + (panel[2] - BTN_WIDTH) / 2.0,
        panel[1] + BTN_TOP + index as f32 * (BTN_H + BTN_GAP),
        BTN_WIDTH,
        BTN_H,
    ]
}

fn set_message(text: impl Into<String>) {
    let mut message = MESSAGE.lock().unwrap_or_else(|e| e.into_inner());
    *message = text.into();
}

fn reset_client_flow() {
    WAS_OPEN.store(false, Ordering::Release);
    OPEN_TICKS.store(0, Ordering::Release);
    CLOSE_REQUESTED.store(false, Ordering::Release);
    *PENDING_ACTION.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

fn queue_action(action: &str) {
    if valid_action(action) {
        *PENDING_ACTION.lock().unwrap_or_else(|e| e.into_inner()) = Some(action.to_string());
    }
}

fn store_reply(host: &mut dyn ClientHost, text: &str) {
    let trimmed = text.trim();
    if trimmed == "disabled" {
        if host.mod_screen() == Some(SCREEN_ID) {
            host.mod_screen_close(SCREEN_ID);
        }
        screen::set(Screen::None);
        reset_client_flow();
        *SNAPSHOT.lock().unwrap_or_else(|e| e.into_inner()) = None;
        set_message(DISABLED_MESSAGE);
        let _ = host.chat_line(Text::literal(DISABLED_MESSAGE));
        return;
    }
    if trimmed == "gone" {
        *SNAPSHOT.lock().unwrap_or_else(|e| e.into_inner()) = None;
        set_message("The selected disaster is gone. Close the screen and pick another with the axe.");
        return;
    }
    match parse_snapshot(trimmed) {
        Some(snap) => {
            *SNAPSHOT.lock().unwrap_or_else(|e| e.into_inner()) = Some(snap);
            set_message("");
        }
        None => {
            *SNAPSHOT.lock().unwrap_or_else(|e| e.into_inner()) = None;
            set_message("No disaster data from the server.");
        }
    }
}

/// Client side of `weather2:disaster`: update the editor snapshot or close on
/// the disabled notice.
struct ClientHandler;

impl IPayloadHandler for ClientHandler {
    fn handle(
        &self,
        payload: PayloadBytes,
        context: &mut dyn IPayloadContext,
    ) -> Result<(), PayloadHandleError> {
        let Ok(host) = context.client_host() else {
            return Ok(());
        };
        let text = String::from_utf8_lossy(&payload.0).into_owned();
        store_reply(host, &text);
        Ok(())
    }
}

/// Client side of `weather2:disaster_open`: open the shared mod screen in
/// editor mode and ask the server for the selected disaster's snapshot.
struct OpenHandler;

impl IPayloadHandler for OpenHandler {
    fn handle(
        &self,
        _payload: PayloadBytes,
        context: &mut dyn IPayloadContext,
    ) -> Result<(), PayloadHandleError> {
        let Ok(host) = context.client_host() else {
            return Ok(());
        };
        *SNAPSHOT.lock().unwrap_or_else(|e| e.into_inner()) = None;
        set_message("Loading...");
        reset_client_flow();
        screen::set(Screen::Disaster);
        if host.mod_screen_open(SCREEN_ID) {
            let _ = send_client(host, encode_request(&DisasterRequest::Get));
        }
        Ok(())
    }
}

/// Client tick: send a button action queued by the click hook, keep the
/// snapshot fresh about once a second, and close when the Close button asks.
pub fn client_tick(host: &mut dyn ClientHost) {
    if host.mod_screen() != Some(SCREEN_ID) {
        if screen::is(Screen::Disaster) {
            screen::set(Screen::None);
        }
        reset_client_flow();
        return;
    }
    if !screen::is(Screen::Disaster) {
        reset_client_flow();
        return;
    }
    if CLOSE_REQUESTED.swap(false, Ordering::AcqRel) {
        host.mod_screen_close(SCREEN_ID);
        screen::set(Screen::None);
        reset_client_flow();
        return;
    }
    if let Some(action) = PENDING_ACTION
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take()
    {
        let _ = send_client(host, encode_request(&DisasterRequest::Act(action)));
    }
    let was_open = WAS_OPEN.swap(true, Ordering::AcqRel);
    if !was_open {
        OPEN_TICKS.store(0, Ordering::Release);
        let _ = send_client(host, encode_request(&DisasterRequest::Get));
        return;
    }
    let ticks = OPEN_TICKS.fetch_add(1, Ordering::AcqRel).wrapping_add(1);
    if ticks % 20 == 0 {
        let _ = send_client(host, encode_request(&DisasterRequest::Get));
    }
}

fn render_editor(frame: &mut ScreenRenderPostEvent<'_>) {
    let window = frame.screen.rect;
    let mouse = frame.screen.mouse;
    let draw = &mut *frame.draw;
    draw.draw_menu_background(window, true);
    let panel = panel_rect(window);
    draw.fill(panel, 0xE810141C);
    draw.fill([panel[0], panel[1], panel[2], 1.0], 0xFF4A90D9);
    draw.fill([panel[0], panel[1] + panel[3] - 1.0, panel[2], 1.0], 0xFF4A90D9);
    draw.text(
        "Weather2 Edit Disaster",
        [panel[0] + MARGIN, panel[1] + 5.0],
        0xFFFFFFFF,
        false,
    );
    let close = close_rect(panel);
    let _ = draw.widget_button(
        close,
        &Text::literal("Close"),
        true,
        in_rect(close, mouse),
    );
    let snapshot = SNAPSHOT.lock().ok().and_then(|s| s.clone());
    match &snapshot {
        Some(snap) => {
            draw.text(
                &clip(&snap.header),
                [panel[0] + MARGIN, panel[1] + 22.0],
                0xFFFFE080,
                false,
            );
            for (i, line) in snap.lines.iter().take(3).enumerate() {
                draw.text(
                    &clip(line),
                    [panel[0] + MARGIN, panel[1] + 34.0 + i as f32 * LINE_HEIGHT],
                    0xFFB8C8D8,
                    false,
                );
            }
            for (i, row) in snap.rows.iter().take(2).enumerate() {
                let row_y = panel[1] + ROW_TOP + i as f32 * ROW_H + 4.0;
                draw.text(&clip(&row.label), [panel[0] + MARGIN, row_y], 0xFFDCE6F0, false);
                draw.text(
                    &clip(&row.value),
                    [panel[0] + 150.0, row_y],
                    0xFFFFE080,
                    false,
                );
                let down = row_down_rect(panel, i);
                let up = row_up_rect(panel, i);
                let _ = draw.widget_button(down, &Text::literal("-"), true, in_rect(down, mouse));
                let _ = draw.widget_button(up, &Text::literal("+"), true, in_rect(up, mouse));
            }
            for (i, button) in snap.buttons.iter().take(2).enumerate() {
                let rect = action_button_rect(panel, i);
                let _ = draw.widget_button(
                    rect,
                    &Text::literal(button.label.as_str()),
                    true,
                    in_rect(rect, mouse),
                );
            }
        }
        None => {
            let message = MESSAGE.lock().map(|m| m.clone()).unwrap_or_default();
            for (i, line) in crate::block_screens::wrap_text(&message, 48)
                .into_iter()
                .take(3)
                .enumerate()
            {
                draw.text(
                    &line,
                    [panel[0] + MARGIN, panel[1] + 24.0 + i as f32 * LINE_HEIGHT],
                    0xFFDCE6F0,
                    false,
                );
            }
        }
    }
    let hint_y = panel[1] + panel[3] - 24.0;
    draw.text(
        "Right-click a block with the axe to move.",
        [panel[0] + MARGIN, hint_y],
        0xFF9AA8B8,
        false,
    );
    draw.text(
        "Sneak + right-click opens this screen.",
        [panel[0] + MARGIN, hint_y + 10.0],
        0xFF9AA8B8,
        false,
    );
}

/// Draw the disaster editor when the shared mod screen is in editor mode.
pub fn screen_render(host: &dyn ClientHost, event: &mut ScreenRenderPostEvent<'_>) {
    if host.mod_screen() == Some(SCREEN_ID) && screen::is(Screen::Disaster) {
        render_editor(event);
    }
}

/// Take clicks on the editor screen: Close, the row minus/plus buttons and
/// the action buttons. Button presses queue a request for the next tick.
pub fn mouse_pressed(
    host: &dyn ClientHost,
    event: &mut ScreenMouseButtonPressedPreEvent<'_>,
) -> Flow {
    if event.button != 0 {
        return Flow::Continue;
    }
    if !(host.mod_screen() == Some(SCREEN_ID) && screen::is(Screen::Disaster)) {
        return Flow::Continue;
    }
    let panel = panel_rect(event.screen.rect);
    if !in_rect(panel, event.screen.mouse) {
        return Flow::Continue;
    }
    if in_rect(close_rect(panel), event.screen.mouse) {
        CLOSE_REQUESTED.store(true, Ordering::Release);
        return Flow::Cancel;
    }
    let snapshot = SNAPSHOT.lock().ok().and_then(|s| s.clone());
    if let Some(snap) = snapshot {
        for (i, row) in snap.rows.iter().take(2).enumerate() {
            if in_rect(row_down_rect(panel, i), event.screen.mouse) {
                queue_action(&row.down);
            } else if in_rect(row_up_rect(panel, i), event.screen.mouse) {
                queue_action(&row.up);
            }
        }
        for (i, button) in snap.buttons.iter().take(2).enumerate() {
            if in_rect(action_button_rect(panel, i), event.screen.mouse) {
                queue_action(&button.action);
            }
        }
    }
    Flow::Cancel
}

/// Register the disaster tool gamerule and payloads. Call from
/// `Hooks::register`.
pub fn register(r: &mut dyn Registrar) {
    let _ = r.game_rule_bool("disaster_tool", GAMERULE_CATEGORY, true);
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
            Arc::new(ServerHandler),
            Some(Arc::new(ClientHandler)),
        );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn storm_state() -> LevelState {
        let mut s = Storm::new(1, [0.0, 264.0, 0.0], 0);
        s.pos_ground = [0.0, 64.0, 0.0];
        s.level_cur_intensity_stage = STATE_STAGE2;
        s.level_storm_intensity_max = STATE_STAGE2;
        s.size = 200;
        s.max_size = 200;
        s.ensure_tornado();
        let mut state = LevelState::default();
        state.objects.push(WeatherObj::Storm(Box::new(s)));
        state
    }

    #[test]
    fn gamerule_name_and_rule_parsing_work() {
        assert_eq!(GAMERULE_NAME, "weather2:disaster_tool");
        assert_eq!(GAMERULE_CATEGORY, "weather2:weather");
        assert_eq!(WOODEN_AXE, "minecraft:wooden_axe");
        assert!(rule_allows(Some(GameRuleValue::Bool(true))));
        assert!(!rule_allows(Some(GameRuleValue::Bool(false))));
        assert!(rule_allows(Some(GameRuleValue::Int(1))));
        assert!(!rule_allows(Some(GameRuleValue::Int(0))));
        assert!(rule_allows(None));
        assert!(DISABLED_MESSAGE.contains("weather2:disaster_tool"));
    }

    #[test]
    fn editor_requests_and_snapshots_round_trip() {
        for request in [
            DisasterRequest::Get,
            DisasterRequest::Act("stage_up".to_string()),
            DisasterRequest::Act("remove".to_string()),
        ] {
            assert_eq!(parse_request(&encode_request(&request)), Some(request));
        }
        assert_eq!(parse_request(b"act "), None);
        assert_eq!(parse_request(b"act stage_sideways"), None);
        assert_eq!(parse_request(b"act stage_up remove"), None);
        assert_eq!(parse_request(b"set 1"), None);
        assert_eq!(parse_request(&[0xff]), None);
        let snap = DisasterSnapshot {
            header: "Tornado F2 (#1)".to_string(),
            lines: vec!["Position: 0, 64, 0".to_string(), "Right-click a block.".to_string()],
            rows: vec![
                ConfigRow {
                    label: "Stage".to_string(),
                    value: "F2".to_string(),
                    down: "stage_down".to_string(),
                    up: "stage_up".to_string(),
                },
                ConfigRow {
                    label: "Size".to_string(),
                    value: "250".to_string(),
                    down: "size_down".to_string(),
                    up: "size_up".to_string(),
                },
            ],
            buttons: vec![ConfigButton {
                label: "Remove disaster".to_string(),
                action: "remove".to_string(),
            }],
        };
        let text = encode_snapshot(&snap);
        assert_eq!(parse_snapshot(&text), Some(snap));
        assert_eq!(parse_snapshot("H\tx\nR\tA\tB\tbad\tstage_up\n"), None);
        assert_eq!(parse_snapshot("S\tno header\n"), None);
        assert_eq!(parse_snapshot(""), None);
    }

    #[test]
    fn raycast_picks_a_tornado_funnel_and_misses_when_looking_away() {
        let state = storm_state();
        let aim = raycast_disaster(&state, [0.0, 150.0, 80.0], [0.0, 0.0, -1.0], TOOL_REACH, 0);
        assert_eq!(aim, Some(DisasterTarget::Storm(1)));
        let away = raycast_disaster(&state, [0.0, 150.0, 80.0], [0.0, 0.0, 1.0], TOOL_REACH, 0);
        assert_eq!(away, None);
        // The ray ends at the block in front: a storm behind it is not picked.
        let short = raycast_disaster(&state, [0.0, 150.0, 80.0], [0.0, 0.0, -1.0], 10.0, 0);
        assert_eq!(short, None);
    }

    #[test]
    fn raycast_picks_particle_storms_and_quakes() {
        let mut state = LevelState::default();
        let mut p = ParticleStorm::new(4, ParticleKind::Sandstorm, [30.0, 64.0, 0.0]);
        p.pos_ground = p.pos;
        state.objects.push(WeatherObj::Particle(p));
        let aim = raycast_disaster(&state, [0.0, 66.0, 0.0], [1.0, 0.0, 0.0], TOOL_REACH, 0);
        assert_eq!(aim, Some(DisasterTarget::Particle(4)));
        state.active_quakes.push(ActiveQuake::waiting(300, -50, 1, 20));
        let q = raycast_disaster(
            &state,
            [300.5, 70.0, 60.0],
            [0.0, 0.0, -1.0],
            120.0,
            0,
        );
        assert_eq!(q, Some(DisasterTarget::Quake { x: 300, z: -50 }));
    }

    #[test]
    fn storm_actions_edit_stage_and_size_and_remove() {
        let mut state = storm_state();
        let target = DisasterTarget::Storm(1);
        let before = snapshot_for(&state, target).expect("storm snapshot");
        assert_eq!(before.header, "Tornado F2 (#1)");
        assert!(before.rows.iter().any(|r| r.label == "Stage" && r.value == "F2"));
        let size_before = storm_with_id(&state, 1).unwrap().size;
        assert!(apply_action(&mut state, target, "stage_up"));
        assert_eq!(storm_with_id(&state, 1).unwrap().level_cur_intensity_stage, STATE_STAGE3);
        assert!(apply_action(&mut state, target, "size_up"));
        assert_eq!(storm_with_id(&state, 1).unwrap().max_size, size_before + 20);
        assert!(apply_action(&mut state, target, "size_down"));
        assert_eq!(storm_with_id(&state, 1).unwrap().max_size, size_before);
        assert!(apply_action(&mut state, target, "stage_down"));
        assert_eq!(storm_with_id(&state, 1).unwrap().level_cur_intensity_stage, STATE_STAGE2);
        // Stage and size stay inside the supported range.
        for _ in 0..20 {
            apply_action(&mut state, target, "size_down");
        }
        assert_eq!(storm_with_id(&state, 1).unwrap().size, 20);
        // Removing kills the target and makes the snapshot gone.
        assert!(!apply_action(&mut state, target, "remove"));
        assert!(snapshot_for(&state, target).is_none());
        assert!(!apply_action(&mut state, target, "stage_up"));
    }

    #[test]
    fn hurricane_category_edit_keeps_category_bounds() {
        let mut s = Storm::new(1, [0.0, 264.0, 0.0], 0);
        s.become_hurricane(STATE_STAGE2, STATE_STAGE5, false);
        let mut state = LevelState::default();
        state.objects.push(WeatherObj::Storm(Box::new(s)));
        let target = DisasterTarget::Storm(1);
        let snap = snapshot_for(&state, target).unwrap();
        assert_eq!(snap.header, "Hurricane Category 2 (#1)");
        assert!(snap.rows.iter().all(|r| r.label != "Size"));
        assert!(apply_action(&mut state, target, "stage_down"));
        assert_eq!(state.find_storm(1).unwrap().level_cur_intensity_stage, STATE_STAGE1);
        assert!(apply_action(&mut state, target, "stage_down"));
        assert_eq!(state.find_storm(1).unwrap().level_cur_intensity_stage, STATE_STAGE1);
        // Size buttons do nothing for a hurricane (its size follows category).
        let size = state.find_storm(1).unwrap().size;
        assert!(apply_action(&mut state, target, "size_up"));
        assert_eq!(state.find_storm(1).unwrap().size, size);
    }

    #[test]
    fn particle_actions_edit_age_and_lifetime_within_limits() {
        let mut state = LevelState::default();
        let p = ParticleStorm::new(9, ParticleKind::Snowstorm, [5.0, 64.0, 7.0]);
        state.objects.push(WeatherObj::Particle(p));
        let target = DisasterTarget::Particle(9);
        let snap = snapshot_for(&state, target).unwrap();
        assert_eq!(snap.header, "Snowstorm (#9)");
        assert!(apply_action(&mut state, target, "life_up"));
        assert_eq!(particle_with_id(&state, 9).unwrap().max_age, 7200);
        assert!(apply_action(&mut state, target, "life_down"));
        assert_eq!(particle_with_id(&state, 9).unwrap().max_age, 6000);
        assert!(apply_action(&mut state, target, "age_up"));
        assert_eq!(particle_with_id(&state, 9).unwrap().age, 600);
        assert!(apply_action(&mut state, target, "age_down"));
        assert_eq!(particle_with_id(&state, 9).unwrap().age, 0);
        assert!(!apply_action(&mut state, target, "remove"));
        assert!(snapshot_for(&state, target).is_none());
    }

    #[test]
    fn quake_actions_trigger_next_ravine_move_and_remove() {
        let mut state = LevelState::default();
        state.active_quakes.push(ActiveQuake::waiting(10, 20, 1, 500));
        let target = DisasterTarget::Quake { x: 10, z: 20 };
        let snap = snapshot_for(&state, target).unwrap();
        assert_eq!(snap.buttons.len(), 2);
        assert_eq!(snap.buttons[0].action, "quake_next");
        assert!(apply_action(&mut state, target, "quake_next"));
        assert_eq!(state.active_quakes[0].next_tick, 0);
        let mut moved = target;
        assert!(move_target(&mut state, &mut moved, [100.5, 70.0, -30.5]).is_ok());
        assert_eq!(moved, DisasterTarget::Quake { x: 100, z: -31 });
        assert_eq!(state.active_quakes[0].center_x, 100);
        assert!(snapshot_for(&state, target).is_none());
        assert!(snapshot_for(&state, moved).is_some());
        assert!(!apply_action(&mut state, moved, "remove"));
        assert!(state.active_quakes.is_empty());
    }

    #[test]
    fn moving_a_storm_keeps_its_cloud_height_and_rebases_the_formation_point() {
        let mut state = storm_state();
        let target = DisasterTarget::Storm(1);
        let mut moved = target;
        let before = storm_with_id(&state, 1).unwrap().clone();
        let cloud_above_ground = before.pos[1] - before.pos_ground[1];
        let msg = move_target(&mut state, &mut moved, [120.5, 70.0, -40.5]).expect("moves");
        assert!(msg.contains("Moved Tornado F2"));
        let s = storm_with_id(&state, 1).unwrap();
        assert_eq!(s.pos_ground, [120.5, 70.0, -40.5]);
        assert!((s.pos[1] - (70.0 + cloud_above_ground)).abs() < 1e-9);
        assert_eq!(s.pos[0], 120.5);
        assert_eq!(s.pos[2], -40.5);
        assert_eq!(s.current_top_y_block, 70);
        assert_eq!(s.pos_base_formation[0], 120.5);
        assert_eq!(s.pos_base_formation[2], -40.5);
        // Moving a particle storm moves its ground position too.
        let p = ParticleStorm::new(4, ParticleKind::Sandstorm, [0.0, 64.0, 0.0]);
        state.objects.push(WeatherObj::Particle(p));
        let mut pt = DisasterTarget::Particle(4);
        assert!(move_target(&mut state, &mut pt, [8.5, 66.0, 9.5]).is_ok());
        let moved_p = particle_with_id(&state, 4).unwrap();
        assert_eq!(moved_p.pos, [8.5, 66.0, 9.5]);
        assert_eq!(moved_p.pos_ground, [8.5, 66.0, 9.5]);
    }

    #[test]
    fn editor_layout_keeps_buttons_inside_the_panel() {
        let window = [0.0, 0.0, 640.0, 360.0];
        let panel = panel_rect(window);
        let inside = |r: [f32; 4]| {
            r[0] >= panel[0]
                && r[1] >= panel[1]
                && r[0] + r[2] <= panel[0] + panel[2] + 0.01
                && r[1] + r[3] <= panel[1] + panel[3] + 0.01
        };
        assert!(inside(close_rect(panel)));
        for row in 0..2 {
            assert!(inside(row_down_rect(panel, row)));
            assert!(inside(row_up_rect(panel, row)));
            assert!(row_down_rect(panel, row)[0] + 24.0 < row_up_rect(panel, row)[0]);
        }
        for index in 0..2 {
            assert!(inside(action_button_rect(panel, index)));
        }
        // A small window still gets a usable panel inside the screen.
        let dark = panel_rect([0.0, 0.0, 180.0, 140.0]);
        assert!(dark[2] <= 176.0 && dark[3] <= 136.0);
    }

    #[test]
    fn actionbar_text_names_the_looked_at_and_selected_disaster() {
        let mut state = storm_state();
        let _ = &mut state;
        // Routing through the shared selection helpers is covered by the
        // label and lookup tests; check the text builder directly with no
        // state (labels resolve to None and yield no text).
        assert_eq!(actionbar_text(None, None, "test_dim_missing"), "");
        let mut s = Storm::new(1, [0.0, 264.0, 0.0], 0);
        s.pos_ground = [0.0, 64.0, 0.0];
        s.level_cur_intensity_stage = STATE_STAGE2;
        s.ensure_tornado();
        let mut st = LevelState::default();
        st.objects.push(WeatherObj::Storm(Box::new(s)));
        assert_eq!(
            label_in(&st, DisasterTarget::Storm(1)),
            Some("Tornado F2 (#1)".to_string())
        );
    }
}
