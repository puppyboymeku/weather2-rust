//! Right-moving storm steering: storms in the northern hemisphere drift right
//! of the mean wind, and aimed storms keep a bounded rightward turn.

use super::{
    STATE_FORMING, STATE_HAIL, STATE_HIGHWIND, STATE_STAGE1, STATE_STAGE2, STATE_STAGE3,
    STATE_STAGE4, STATE_STAGE5,
};

/// Largest rightward turn given to an aimed tornado (one that aims at a
/// player or away from a deflector), in degrees.
pub const AIMED_RIGHT_TURN_MAX: f32 = 12.0;

/// Steering bias in degrees added to the storm movement angle. A storm that
/// steers with the wind gets the full right-moving supercell split; a storm
/// whose angle is overridden (aimed at a player, away from a deflector) gets
/// a bounded rightward turn, so its track still curves right.
pub fn steering_bias(stage: i32, aimed: bool) -> f32 {
    let bias = right_mover_deviation(stage);
    if aimed {
        bias.min(AIMED_RIGHT_TURN_MAX)
    } else {
        bias
    }
}

/// Rightward steering bias in degrees for a northern-hemisphere supercell:
/// severe storms move to the right of the mean wind, and the split grows as
/// the storm intensifies. Zero below high-wind stage.
pub fn right_mover_deviation(stage: i32) -> f32 {
    if stage >= STATE_STAGE5 {
        24.0
    } else if stage >= STATE_STAGE4 {
        21.0
    } else if stage >= STATE_STAGE3 {
        18.0
    } else if stage >= STATE_STAGE2 {
        15.0
    } else if stage >= STATE_STAGE1 {
        12.0
    } else if stage >= STATE_FORMING {
        9.0
    } else if stage >= STATE_HAIL {
        6.0
    } else if stage >= STATE_HIGHWIND {
        3.0
    } else {
        0.0
    }
}

#[cfg(test)]
mod tests {
    use super::super::{STATE_NORMAL, STATE_THUNDER};
    use super::*;

    #[test]
    fn severe_storms_drift_further_right_of_the_wind() {
        assert_eq!(right_mover_deviation(STATE_NORMAL), 0.0);
        assert_eq!(right_mover_deviation(STATE_THUNDER), 0.0);
        assert_eq!(right_mover_deviation(STATE_HIGHWIND), 3.0);
        assert_eq!(right_mover_deviation(STATE_HAIL), 6.0);
        assert_eq!(right_mover_deviation(STATE_FORMING), 9.0);
        assert_eq!(right_mover_deviation(STATE_STAGE5), 24.0);
        // The bias grows with every stage from high wind to F5.
        let mut last = 0.0;
        for stage in STATE_HIGHWIND..=STATE_STAGE5 {
            let bias = right_mover_deviation(stage);
            assert!(bias > last, "stage {stage}");
            last = bias;
        }
    }

    #[test]
    fn aimed_storms_get_a_bounded_right_turn() {
        // Steering storms get the full split.
        assert_eq!(steering_bias(STATE_STAGE5, false), 24.0);
        assert_eq!(steering_bias(STATE_HAIL, false), 6.0);
        // Aimed storms keep a rightward turn, capped at 12 degrees.
        assert_eq!(steering_bias(STATE_THUNDER, true), 0.0);
        assert_eq!(steering_bias(STATE_HIGHWIND, true), 3.0);
        assert_eq!(steering_bias(STATE_HAIL, true), 6.0);
        assert_eq!(steering_bias(STATE_FORMING, true), 9.0);
        assert_eq!(steering_bias(STATE_STAGE1, true), 12.0);
        assert_eq!(steering_bias(STATE_STAGE5, true), 12.0);
    }
}
