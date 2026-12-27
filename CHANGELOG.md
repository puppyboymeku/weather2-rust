# Weather2 changelog

All notable changes to the Weather2 Rust port for Horizon.

## 1.20.1-2.8.3 (2026-12-27)

### Tornado rendering
- The tornado funnel is now a volumetric ray-marched render (`weather2:tornado_volume`), not a flat mesh or particle cone. It has real depth and volume, and it is hidden behind blocks with scene depth.
- The old quad mesh and particle funnel stay as a fallback when the new pipeline is not available. The mesh particle wrap and water swirl stay in both modes.
- Up to 8 nearby funnels can be drawn. Only live storms are sent. The shader data also carries the day phase, so the funnel light follows the time of day.
- The funnel uses the cloud look: the same sun, moon, dawn and dusk light, the same storm grey day and night colours, a lit side, a dark base and inner wall, and a warm dusk tint on the lit crests.
- The funnel is a solid cloud volume, not a thin wall shell. The cloud noise shape fills the funnel with soft puffs, and the texture turns with the funnel.
- Extra texture layers: a finer 3D puff layer, a thin grain layer, darker crevices, brighter puff faces, and 44 ray steps per funnel.
- Real-life look: a slim, pale condensation veil near the cloud base that grows thicker and darker down the column, a calmer hollow core, spiral cloud bands that show the spin in the texture, and a wide, ragged dust cloud that turns around the foot of the funnel.
- Firenadoes still glow orange by themselves.

### Tornado behaviour
- A player sealed in blocks is now safe from the funnel. The mod reads the real collision shapes on all four sides and above the player's body. With all five closed, the tornado does not pull, lift, spin or throw the player. A floor is not needed.
- Tornadoes can grab more blocks in each tick: the per-tick limit went from 5 to 16, the grab range from 2 to 6 blocks, and the grab loop from 750 to 3000 blocks per stage (water storms 4).
- The debris limit went from 64 to 128.

### Mod package
- New mod icon `icon.png` (256x256 pixel art: storm cloud, tornado, dust cloud and lightning), packed in the mod file root.
- The debug menu is removed from this build: its screen, keybind, `/weather2 menu` and `/weather2 debug menu` commands, network messages and `weather2:debug_menu` game rule are gone. The weather radar, forecast, deflector and disaster screens stay. The `weather2:weather` game rule category stays for the disaster tool rule.
- Code clean-up: unused code removed, including the unused debug screen flag in the shared screen state. The build gives no compiler warnings.
- Tests updated for the new code. 286 library tests pass.

### Notes
- `weather2.hmod` and `weather2-horizon-mod.zip` are built with the pinned Horizon build `c666da0` for game `26.3`.
- The new tornado shader was checked by the mod tools, but it has not been compiled or viewed in game yet.
