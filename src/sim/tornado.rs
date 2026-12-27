//! Tornado helper: block ripping, entity spinning, sharknado shots and the
//! vortex math, ported from `TornadoHelper` and `StormObject` (`forceRotate`,
//! `spinObject`, `spinEntityv2`).
//!
//! The code is split by job: [`grab`] rips blocks and drives the block grab
//! tick, [`spin`] spins entities and handles sharknado shots, and [`vortex`]
//! holds the Rankine swirl, the suction vortices, the downshear funnel lean,
//! the loft of loose objects inside a funnel and the ground wind swirl read by
//! the wind field.
//!
//! A tornado itself never hurts a player or a mob. It lifts and swirls them
//! with the vortex (players through the player velocity call, because the
//! entity velocity call refuses players), sets no one on fire and places no
//! fire blocks (a firenado is particles only), a sharknado dolphin that
//! reaches the player does no damage, and hail skips a player the funnel
//! carries (`player_kept_safe`, `tick_player_safety`). While the funnel holds
//! a player its fall distance stays at zero; after the sling the vortex leaves
//! the entity to fall, and the landing can hurt by fall damage. A player or a
//! mob is only hurt by a tornado when a flying block from the funnel hits it
//! (`sim::debris`) or by fall damage when it lands after the funnel threw it.

mod grab;
mod spin;
mod vortex;

pub(crate) use spin::{player_kept_safe, tick_player_safety};
pub(super) use grab::tornado_helper_tick;
pub(crate) use vortex::{
    cyclonic_tangent, funnel_loft_velocity, funnel_tilt, intensity_amp, intensity_scale,
    rankine_profile, suction_vortex, SUCTION_SPIN_DEG, SUCTION_VORTICES,
};
