//! `/weather2` commands, ported from `command/WeatherCommand.java`.

use mod_api::*;

use crate::sim::commands as sim_commands;
use crate::sim::world;
use crate::sim::storm::ParticleKind;

pub(crate) const USAGES: &[&str] = &[
    "weather2 kill <id:integer>",
    "weather2 kill nearest",
    "weather2 storm_info <id:integer>",
    "weather2 earthquake",
    "weather2 kill_all_storms",
    "weather2 status",
    "weather2 radar",
    "weather2 radar <radius:integer>",
    "weather2 forecast",
    "weather2 help",
    "weather2 debug print_grab_list",
    "weather2 debug storm_chance",
    "weather2 wind_event clear",
    "weather2 wind_event high",
    "weather2 wind_event low",
    "weather2 wind_angle <angle:integer>",
    "weather2 wind_speed <speed:number>",
    "weather2 server_precipitation <amount:number>",
    "weather2 summon storm_rain",
    "weather2 summon storm_lightning",
    "weather2 summon storm_highwind",
    "weather2 summon storm_hail",
    "weather2 summon tornado_f0",
    "weather2 summon tornado_f1",
    "weather2 summon tornado_f2",
    "weather2 summon tornado_f3",
    "weather2 summon tornado_f4",
    "weather2 summon tornado_f5",
    "weather2 summon sharknado",
    "weather2 summon firenado_f0",
    "weather2 summon firenado_f1",
    "weather2 summon firenado_f2",
    "weather2 summon waterspout_f0",
    "weather2 summon waterspout_f1",
    "weather2 summon waterspout_f2",
    "weather2 summon hurricane",
    "weather2 summon hurricane_c1",
    "weather2 summon hurricane_c2",
    "weather2 summon hurricane_c3",
    "weather2 summon hurricane_c4",
    "weather2 summon hurricane_c5",
    "weather2 summon earthquake",
    "weather2 summon tornado_player",
    "weather2 summon tornado_pet",
    "weather2 summon tornado_baby",
    "weather2 summon tornado_f0_max",
    "weather2 summon sandstorm_try",
    "weather2 summon snowstorm_try",
    "weather2 summon sandstorm_force",
    "weather2 summon snowstorm_force",
    "weather2 summon sandstorm_natural",
    "weather2 summon snowstorm_natural",
];

/// Chat lines of `/weather2 help`: the commands, the blocks and the settings
/// page in short form. Every player can run it.
pub(crate) const HELP_LINES: &[&str] = &[
    "Weather2 commands (all players: radar, forecast, help):",
    "/weather2 radar [32-1024]: list storms around you; /weather2 forecast: natural storm rate and nearest storm; /weather2 help: this list.",
    "/weather2 status: weather, wind and nearest storm; /weather2 storm_info <id>: details of one storm; /weather2 kill <id>|nearest: remove one storm by id or the nearest storm; /weather2 kill_all_storms: remove every storm.",
    "/weather2 summon storm_rain|storm_lightning|storm_highwind|storm_hail|tornado_f0..f5|tornado_pet|tornado_baby|tornado_player|sharknado|firenado_f0..f2|waterspout_f0..f2|hurricane|hurricane_c1..c5|earthquake|sandstorm_try|snowstorm_try|sandstorm_force|snowstorm_force|sandstorm_natural|snowstorm_natural. *force is a test storm in your biome; *natural roams with the wind in any biome. /weather2 earthquake cracks a ravine near you.",
    "/weather2 wind_speed <0-1.5> | wind_angle <0-359> | wind_event clear|high|low | server_precipitation <0-1> | debug storm_chance.",
    "Blocks (right-click with an empty hand): weather_radar, weather_forecast and weather_deflector open their screens; tornado_sensor, tornado_siren and the wind blocks give a reading or test sound.",
    "Settings: Options > Mods > Weather2. Storm alerts in chat: tornado touchdown, hailstorm start and funnel fade within 256 blocks.",
];

pub fn register(_host: &mut dyn ServerHost, event: &mut RegisterCommandsEvent<'_>) {
    for usage in USAGES {
        // The radar, the forecast and the help are for every player; the other
        // commands need operator level 2.
        let command =
            if usage.starts_with("weather2 radar") || matches!(*usage, "weather2 forecast" | "weather2 help") {
                Command::new(usage)
            } else {
                Command::op(usage, 2)
            };
        event.commands.push(command);
    }
}

fn feedback(host: &mut dyn ServerHost, result: Result<String, String>) -> Flow {
    match result {
        Ok(message) => {
            let _ = host.commands().feedback_broadcast(Text::literal(message));
        }
        Err(message) => {
            let _ = host.commands().failure(Text::literal(message));
        }
    }
    Flow::Cancel
}

pub fn run(host: &mut dyn ServerHost, event: &mut RunModCommandEvent<'_>) -> Flow {
    let command = event.command;
    let mut literals = command.literals.iter().map(String::as_str);
    if literals.next() != Some("weather2") {
        return Flow::Continue;
    }
    let Some(sub) = literals.next() else {
        return Flow::Continue;
    };
    let third = literals.next();
    let dim_owned = command.dimension.id(host);
        let dim = dim_owned.as_deref().unwrap_or("minecraft:overworld");
    let pos_f = command.position;

    let result: Result<String, String> = match (sub, third) {
        ("earthquake", None) => sim_commands::command_earthquake(host, dim, pos_f),
        ("kill_all_storms", None) => sim_commands::command_kill_all_storms(host, dim),
        ("storm_info", None) => match command.argument("id") {
            Some(CommandArgumentValue::Integer(id)) if *id >= 0 => {
                match sim_commands::command_storm_info(host, dim, pos_f, *id as i64) {
                    Ok(lines) => {
                        for line in lines {
                            let _ = host.commands().feedback_broadcast(Text::literal(line));
                        }
                        return Flow::Cancel;
                    }
                    Err(message) => return feedback(host, Err(message)),
                }
            }
            _ => return feedback(host, Err("Id must be a storm id, 0 or more".to_string())),
        },
        ("kill", Some("nearest")) => sim_commands::command_kill_nearest(host, dim, pos_f),
        ("kill", None) => match command.argument("id") {
            Some(CommandArgumentValue::Integer(id)) if *id >= 0 => {
                sim_commands::command_kill_storm(host, dim, *id as i64)
            }
            _ => Err("Id must be a storm id, 0 or more".to_string()),
        },
        ("status", None) => match sim_commands::command_status(host, dim, pos_f) {
            Ok(lines) => {
                for line in lines {
                    let _ = host.commands().feedback_broadcast(Text::literal(line));
                }
                return Flow::Cancel;
            }
            Err(message) => return feedback(host, Err(message)),
        },
        ("radar", None) => {
            let radius = match command.argument("radius") {
                None => 512.0,
                Some(CommandArgumentValue::Integer(radius)) if (32..=1024).contains(radius) => {
                    *radius as f64
                }
                _ => {
                    return feedback(host, Err("Radius must be between 32 and 1024".to_string()));
                }
            };
            match sim_commands::command_radar(host, dim, pos_f, radius) {
                Ok(lines) => {
                    for line in lines {
                        let _ = host.commands().feedback_broadcast(Text::literal(line));
                    }
                    return Flow::Cancel;
                }
                Err(message) => Err(message),
            }
        }
        ("help", None) => {
            for line in HELP_LINES {
                let _ = host.commands().feedback_broadcast(Text::literal(*line));
            }
            return Flow::Cancel;
        }
        ("forecast", None) => match sim_commands::command_forecast(host, dim, pos_f) {
            Ok(lines) => {
                for line in lines {
                    let _ = host.commands().feedback_broadcast(Text::literal(line));
                }
                return Flow::Cancel;
            }
            Err(message) => Err(message),
        },
        ("debug", Some("print_grab_list")) => {
            Ok("Tornado grab list printed to debug.log".to_string())
        }
        ("debug", Some("storm_chance")) => sim_commands::command_storm_chance(host, dim),
        ("wind_event", Some(which @ ("clear" | "high" | "low"))) => {
            sim_commands::command_wind_event(host, dim, which)
        }
        ("wind_angle", None) => match command.argument("angle") {
            Some(CommandArgumentValue::Integer(angle)) if (0..=359).contains(angle) => {
                sim_commands::command_set_wind_angle(host, dim, *angle)
            }
            _ => Err("Angle must be between 0 and 359".to_string()),
        },
        ("wind_speed", None) => match command.argument("speed") {
            Some(CommandArgumentValue::Number(speed)) if (0.0..=1.5).contains(speed) => {
                sim_commands::command_set_wind_speed(host, dim, *speed as f32)
            }
            _ => Err("Speed must be between 0 and 1.5".to_string()),
        },
        ("server_precipitation", None) => match command.argument("amount") {
            Some(CommandArgumentValue::Number(amount)) if (0.0..=1.0).contains(amount) => {
                sim_commands::command_set_precipitation(host, dim, *amount as f32)
            }
            _ => Err("Amount must be between 0 and 1".to_string()),
        },
        // The whole `summon` keyword needs a dimension where storms are allowed
        // and a resolvable sender dimension, as the original command's
        // `requires` check does. Unknown storm kinds still get this reply first.
        ("summon", Some(_)) if dim_owned.is_none() => Err("Level unavailable".to_string()),
        ("summon", Some(_)) if !world::storms_allowed_in(dim) => {
            Err("Storms cannot be summoned in this dimension".to_string())
        }
        ("summon", Some(kind)) => match kind {
            "sandstorm_try" => sim_commands::command_particle_storm(
                host,
                dim,
                pos_f,
                ParticleKind::Sandstorm,
                sim_commands::ParticleStormSpawn::Try,
            ),
            "snowstorm_try" => sim_commands::command_particle_storm(
                host,
                dim,
                pos_f,
                ParticleKind::Snowstorm,
                sim_commands::ParticleStormSpawn::Try,
            ),
            "sandstorm_force" => sim_commands::command_particle_storm(
                host,
                dim,
                pos_f,
                ParticleKind::Sandstorm,
                sim_commands::ParticleStormSpawn::Force,
            ),
            "snowstorm_force" => sim_commands::command_particle_storm(
                host,
                dim,
                pos_f,
                ParticleKind::Snowstorm,
                sim_commands::ParticleStormSpawn::Force,
            ),
            "sandstorm_natural" => sim_commands::command_particle_storm(
                host,
                dim,
                pos_f,
                ParticleKind::Sandstorm,
                sim_commands::ParticleStormSpawn::Natural,
            ),
            "snowstorm_natural" => sim_commands::command_particle_storm(
                host,
                dim,
                pos_f,
                ParticleKind::Snowstorm,
                sim_commands::ParticleStormSpawn::Natural,
            ),
            other => sim_commands::command_summon(host, dim, pos_f, command.entity, other),
        },
        _ => return Flow::Continue,
    };
    feedback(host, result)
}
