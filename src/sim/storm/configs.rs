//! Weather entity and active tornado configuration tables, ported from
//! `WeatherTypes.initWeatherTypes` and `ActiveTornadoConfig`.

/// One entry of `WeatherTypes.weatherEntTypes` (`WeatherEntityConfig`).
#[derive(Clone, Copy, Debug)]
pub struct WeatherEntityConfig {
    pub kind: i32,
    pub tornado_initial_speed: f32,
    pub tornado_pull_rate: f32,
    pub tornado_lift_rate: f32,
    pub rel_tornado_size: i32,
    pub tornado_base_size: i32,
    pub tornado_width_scale: f32,
    pub grab_dist: f64,
    pub tornado_time: i32,
    pub grabs_blocks: bool,
}

impl Default for WeatherEntityConfig {
    fn default() -> Self {
        Self {
            kind: 1,
            tornado_initial_speed: 0.0,
            tornado_pull_rate: 0.04,
            tornado_lift_rate: 0.05,
            rel_tornado_size: 0,
            tornado_base_size: 5,
            tornado_width_scale: 1.0,
            grab_dist: 120.0,
            tornado_time: 2500,
            grabs_blocks: true,
        }
    }
}

/// `WeatherTypes.initWeatherTypes()`: index 0 spout, 1..=5 F1..F5, 6 F6.
pub fn weather_entity_configs() -> Vec<WeatherEntityConfig> {
    let mut v = Vec::new();
    v.push(WeatherEntityConfig {
        kind: 0,
        tornado_initial_speed: 0.2,
        tornado_pull_rate: 0.04,
        tornado_lift_rate: 0.05,
        rel_tornado_size: 0,
        tornado_base_size: 3,
        tornado_width_scale: 1.0,
        grab_dist: 40.0,
        tornado_time: 4500,
        grabs_blocks: false,
    });
    v.push(WeatherEntityConfig {
        tornado_initial_speed: 0.2,
        rel_tornado_size: -20,
        tornado_width_scale: 1.5,
        ..Default::default()
    });
    v.push(WeatherEntityConfig {
        tornado_initial_speed: 0.2,
        tornado_lift_rate: 0.06,
        rel_tornado_size: -30,
        tornado_width_scale: 1.5,
        ..Default::default()
    });
    v.push(WeatherEntityConfig {
        tornado_lift_rate: 0.07,
        rel_tornado_size: -40,
        tornado_width_scale: 1.9,
        ..Default::default()
    });
    v.push(WeatherEntityConfig {
        tornado_lift_rate: 0.08,
        rel_tornado_size: -50,
        tornado_width_scale: 1.9,
        ..Default::default()
    });
    v.push(WeatherEntityConfig {
        tornado_lift_rate: 0.09,
        rel_tornado_size: -60,
        tornado_width_scale: 2.5,
        ..Default::default()
    });
    v.push(WeatherEntityConfig {
        tornado_pull_rate: 0.15,
        tornado_lift_rate: 0.10,
        rel_tornado_size: -95,
        tornado_width_scale: 3.5,
        ..Default::default()
    });
    v
}

/// `ActiveTornadoConfig`: funnel shape and entity pull range.
#[derive(Clone, Debug)]
pub struct TornadoConfig {
    pub radius_of_base: f32,
    pub radius_increase_per_layer: f32,
    pub height: f32,
    pub spin_speed: f32,
    pub entity_pull_dist_xz: f32,
    pub entity_pull_dist_xz_for_y: f32,
}

impl TornadoConfig {
    pub fn normal() -> Self {
        Self {
            radius_of_base: 10.0,
            radius_increase_per_layer: 0.2,
            height: 150.0,
            spin_speed: 360.0 / 20.0,
            entity_pull_dist_xz: 120.0,
            entity_pull_dist_xz_for_y: 90.0,
        }
    }

    pub fn baby() -> Self {
        Self {
            radius_of_base: 5.0,
            radius_increase_per_layer: 0.2,
            height: 20.0,
            spin_speed: 360.0 / 20.0,
            entity_pull_dist_xz: 20.0,
            entity_pull_dist_xz_for_y: 5.0,
        }
    }

    pub fn pet() -> Self {
        Self {
            radius_of_base: 0.5,
            radius_increase_per_layer: 0.02,
            height: 1.7,
            spin_speed: 360.0 / 20.0,
            entity_pull_dist_xz: 2.0,
            entity_pull_dist_xz_for_y: 2.0,
        }
    }
}
