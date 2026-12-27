//! Blocks and items declared in code, mirroring `WeatherBlocks` /
//! `WeatherItems` from the Java mod.

use mod_api::*;

fn stone_block(id: &str) -> Block {
    let mut block = Block::new(id, "minecraft:stone");
    block.properties.hardness = Some(0.5);
    block.properties.explosion_resistance = Some(6.0);
    // `sounds` names a vanilla block whose sound type this block uses.
    block.properties.sounds = Some("minecraft:stone".to_string());
    block.properties.render_shape = Some(RenderShape::Model);
    // The original blocks use `Properties.of()` without
    // `requiresCorrectToolForDrops`, so they drop themselves when broken by
    // hand. The stone template requires a pickaxe unless this is overridden.
    block.properties.requires_tool = Some(false);
    block
}

/// All block declarations of the mod, in registration order.
pub fn declarations() -> Vec<Block> {
    let mut blocks = Vec::new();
    blocks.push(stone_block("weather2:weather_deflector"));
    blocks.push(stone_block("weather2:weather_forecast"));
    // Weather radar: right-click opens the radar screen (see `radar_screen`).
    blocks.push(stone_block("weather2:weather_radar"));
    // The wind-measuring blocks are thin models, not full cubes: a block that
    // occludes hides the faces of the block it stands on, which made that
    // block invisible. `occludes = false` keeps the faces of neighbours shown
    // (the sand layer template-shaped block sets it for the same reason).
    for id in ["weather2:anemometer", "weather2:wind_turbine"] {
        let mut wind = stone_block(id);
        wind.properties.occludes = Some(false);
        blocks.push(wind);
    }
    // Wind vane: `direction` is the compass side the wind comes from in 64
    // steps of 5.625 degrees (0 north, 16 east, 32 south, 48 west). The
    // blockstate picks the model rotation for it, so the vane turns through
    // the full 360 degrees.
    let mut wind_vane = stone_block("weather2:wind_vane");
    wind_vane.properties.occludes = Some(false);
    wind_vane.state_properties.insert(
        "direction".to_string(),
        BlockStateProperty::Enum {
            values: (0..64).map(|i| i.to_string()).collect(),
        },
    );
    wind_vane
        .default_state
        .insert("direction".to_string(), "0".to_string());
    blocks.push(wind_vane);

    // Tornado sensor: `powered` boolean drives the redstone output.
    let mut sensor = stone_block("weather2:tornado_sensor");
    sensor
        .state_properties
        .insert("powered".to_string(), BlockStateProperty::Boolean);
    sensor
        .default_state
        .insert("powered".to_string(), "false".to_string());
    blocks.push(sensor);

    // Tornado siren: same block shape; the siren logic runs in its block entity.
    blocks.push(stone_block("weather2:tornado_siren"));

    // Sand layer: copies the vanilla snow layer block (`minecraft:snow`), the
    // same class the original `SandLayerBlock` mirrors. The template provides
    // the `layers` 1..=8 property, thin layer shapes, layer merging on top-face
    // placement, the support rule, and the random-tick melt under block light
    // above 11 (with item drops). The original block's own properties are
    // overlaid here: sand sound, weak, non-occluding.
    let mut sand = Block::new("weather2:sand_layer", "minecraft:snow");
    sand.properties.hardness = Some(0.1);
    sand.properties.explosion_resistance = Some(0.1);
    sand.properties.sounds = Some("minecraft:sand".to_string());
    sand.properties.render_shape = Some(RenderShape::Model);
    sand.properties.occludes = Some(false);
    // The original copies dirt properties, so a sand layer drops by hand; the
    // snow template otherwise requires a shovel for drops.
    sand.properties.requires_tool = Some(false);
    sand.properties.random_ticks = Some(RandomTicks::All(true));
    // Further overrides for the original dirt-copied block: sand map color
    // (`MapColor.SAND` = id 2), normal piston push (the snow template pops),
    // and not replaceable as a raw block property. Layer merging and replacing
    // still follow the snow layer placement rules, not this property.
    sand.properties.map_color = Some(2);
    sand.properties.push_reaction = Some(PushReaction::PushPull);
    sand.properties.replaceable = Some(false);
    sand.default_state
        .insert("layers".to_string(), "1".to_string());
    blocks.push(sand);
    blocks
}

pub fn blocks(_context: &RegistrationContext, event: &mut BlocksEvent<'_>) {
    event.blocks.extend(declarations());
}

pub fn items(_context: &RegistrationContext, event: &mut ItemsEvent<'_>) {
    let mut weather_item = Item::new("weather2:weather_item", "minecraft:paper");
    weather_item.max_stack_size = Some(64);
    event.items.push(weather_item);
}

#[cfg(test)]
mod tests {
    use super::declarations;
    use mod_api::{PushReaction, RandomTicks};

    #[test]
    fn sand_layer_uses_the_snow_layer_template() {
        let blocks = declarations();
        let sand = blocks
            .iter()
            .find(|b| b.id == "weather2:sand_layer")
            .expect("sand layer is declared");
        // The snow layer template supplies `layers`, merging, shapes, support
        // and melting; declaring `layers` again would be refused at admission.
        assert_eq!(sand.template, "minecraft:snow");
        assert!(!sand.state_properties.contains_key("layers"));
        assert_eq!(
            sand.default_state.get("layers").map(String::as_str),
            Some("1")
        );
        assert!(matches!(sand.properties.random_ticks, Some(RandomTicks::All(true))));
        assert_eq!(sand.properties.sounds.as_deref(), Some("minecraft:sand"));
        assert_eq!(sand.properties.hardness, Some(0.1));
        assert_eq!(sand.properties.occludes, Some(false));
        // Dirt-copied block properties: sand map color, normal piston push,
        // and not a raw replaceable block (layers merge through the snow layer
        // placement rules instead).
        assert_eq!(sand.properties.map_color, Some(2));
        assert_eq!(sand.properties.push_reaction, Some(PushReaction::PushPull));
        assert_eq!(sand.properties.replaceable, Some(false));
    }

    #[test]
    fn sounds_name_the_vanilla_block_whose_sounds_each_block_uses() {
        // The game looks `sounds` up as a vanilla block id. A sound event id
        // such as `minecraft:block.stone` stops the game at start with
        // "sounds minecraft:block.stone is not a block".
        for block in declarations() {
            let expected = if block.id == "weather2:sand_layer" {
                "minecraft:sand"
            } else {
                "minecraft:stone"
            };
            assert_eq!(
                block.properties.sounds.as_deref(),
                Some(expected),
                "{} must use the sound type of {expected}",
                block.id
            );
        }
    }

    #[test]
    fn wind_vane_has_a_direction_property() {
        use mod_api::BlockStateProperty;
        let blocks = declarations();
        let vane = blocks
            .iter()
            .find(|b| b.id == "weather2:wind_vane")
            .expect("wind vane is declared");
        assert_eq!(
            vane.state_properties.get("direction"),
            Some(&BlockStateProperty::Enum {
                values: (0..64).map(|i| i.to_string()).collect(),
            })
        );
        assert_eq!(vane.default_state.get("direction").map(String::as_str), Some("0"));
        // The other wind blocks have no state property: their models are still.
        for id in ["weather2:anemometer", "weather2:wind_turbine"] {
            let block = blocks
                .iter()
                .find(|b| b.id == id)
                .expect("wind block is declared");
            assert!(block.state_properties.is_empty(), "{id} has no state property");
        }
    }

    #[test]
    fn thin_wind_blocks_do_not_hide_neighbours() {
        // A model that does not fill its block must not occlude: the game then
        // culls the faces of the block below it and that block turns invisible.
        for id in ["weather2:anemometer", "weather2:wind_vane", "weather2:wind_turbine"] {
            let block = declarations()
                .into_iter()
                .find(|b| b.id == id)
                .expect("wind block is declared");
            assert_eq!(
                block.properties.occludes,
                Some(false),
                "{id} must not occlude its neighbours"
            );
        }
    }

    #[test]
    fn every_block_drops_by_hand() {
        // Original block properties never set `requiresCorrectToolForDrops`.
        // Both templates (stone and snow) require a tool unless overridden.
        for block in declarations() {
            assert_eq!(
                block.properties.requires_tool,
                Some(false),
                "{} must not require a tool for drops",
                block.id
            );
        }
    }
}
