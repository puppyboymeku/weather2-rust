//! Turning parts of the wind turbine and the anemometer, copied from the
//! original Weather2 1.20.1 block entity renderers (`WindTurbineModel`,
//! `AnemometerModel`, `WindTurbineEntityRenderer`, `AnemometerEntityRenderer`).
//!
//! The fixed bases are block models (`wind_turbine_base`, `anemometer_base`).
//! The block entity renderer draws the turning parts above them. All boxes use
//! model texels (16 to a block) with the model UVs of the original 128x128
//! turbine texture and 16x16 anemometer texture.

use mod_api::*;

/// One box in model texels (16 to a block) with the UVs of its six faces in
/// the order down, up, north, south, west, east.
pub struct Box3 {
    pub from: [f32; 3],
    pub to: [f32; 3],
    pub faces: [Option<[f32; 4]>; 6],
}

/// One twisted blade of the wind turbine: its pivot in blocks, its three
/// Euler angles in degrees (X, Y, Z as a `PartPose`) and its box in model
/// texels before the tilt is applied.
pub struct Fin {
    pub pivot: [f32; 3],
    pub euler_deg: [f32; 3],
    pub from: [f32; 3],
    pub to: [f32; 3],
    pub faces: [Option<[f32; 4]>; 6],
}

/// Sprite of the wind turbine on the block atlas.
pub const TURBINE_SPRITE: &str = "weather2:block/wind_turbine";
/// Sprite of the anemometer on the block atlas.
pub const ANEMOMETER_SPRITE: &str = "weather2:block/anemometer";

/// Turning shaft, hub, cross bars and shaft hubs of the wind turbine, from the
/// original block model's `shaft` group.
pub const TURBINE_ROTOR: &[Box3] = &[
    Box3 { from: [7.0, 2.0, 7.0], to: [9.0, 31.0, 9.0], faces: [Some([0.75, 4.375, 0.5, 4.625]), Some([0.5, 4.625, 0.25, 4.375]), Some([0.25, 4.625, 0.5, 8.25]), Some([0.75, 4.625, 1.0, 8.25]), Some([0.5, 4.625, 0.75, 8.25]), Some([0.0, 4.625, 0.25, 8.25])] },
    Box3 { from: [6.0, 28.0, 6.0], to: [10.0, 30.0, 10.0], faces: [Some([1.5, 2.5, 1.0, 3.0]), Some([1.0, 3.0, 0.5, 2.5]), Some([0.5, 3.0, 1.0, 3.25]), Some([1.5, 3.0, 2.0, 3.25]), Some([1.0, 3.0, 1.5, 3.25]), Some([0.0, 3.0, 0.5, 3.25])] },
    Box3 { from: [-1.0, 28.5, 7.5], to: [17.0, 29.5, 8.5], faces: [Some([4.625, 4.125, 2.375, 4.25]), Some([2.375, 4.25, 0.125, 4.125]), Some([0.125, 4.25, 2.375, 4.375]), Some([2.5, 4.25, 4.75, 4.375]), Some([2.375, 4.25, 2.5, 4.375]), Some([0.0, 4.25, 0.125, 4.375])] },
    Box3 { from: [7.5, 28.5, -1.0], to: [8.5, 29.5, 17.0], faces: [Some([2.5, 1.75, 2.375, 4.0]), Some([2.375, 4.0, 2.25, 1.75]), Some([2.25, 4.0, 2.375, 4.125]), Some([4.625, 4.0, 4.75, 4.125]), Some([2.375, 4.0, 4.625, 4.125]), Some([0.0, 4.0, 2.25, 4.125])] },
    Box3 { from: [7.5, 12.5, 0.0], to: [8.5, 13.5, 16.0], faces: [Some([2.5, 2.0, 2.375, 4.0]), Some([2.375, 4.0, 2.25, 2.0]), Some([2.25, 4.0, 2.375, 4.125]), Some([4.375, 4.0, 4.5, 4.125]), Some([2.375, 4.0, 4.375, 4.125]), Some([0.25, 4.0, 2.25, 4.125])] },
    Box3 { from: [0.0, 12.5, 7.5], to: [16.0, 13.5, 8.5], faces: [Some([8.625, 0.0, 6.625, 0.125]), Some([6.625, 0.125, 4.625, 0.0]), Some([4.625, 0.125, 6.625, 0.25]), Some([6.75, 0.125, 8.75, 0.25]), Some([6.625, 0.125, 6.75, 0.25]), Some([4.5, 0.125, 4.625, 0.25])] },
    Box3 { from: [7.5, 12.5, 0.0], to: [8.5, 13.5, 16.0], faces: [Some([2.5, 2.0, 2.375, 4.0]), Some([2.375, 4.0, 2.25, 2.0]), Some([2.25, 4.0, 2.375, 4.125]), Some([4.375, 4.0, 4.5, 4.125]), Some([2.375, 4.0, 4.375, 4.125]), Some([0.25, 4.0, 2.25, 4.125])] },
    Box3 { from: [6.0, 12.0, 6.0], to: [10.0, 14.0, 10.0], faces: [Some([1.5, 1.75, 1.0, 2.25]), Some([1.0, 2.25, 0.5, 1.75]), Some([0.5, 2.25, 1.0, 2.5]), Some([1.5, 2.25, 2.0, 2.5]), Some([1.0, 2.25, 1.5, 2.5]), Some([0.0, 2.25, 0.5, 2.5])] },
];

/// The four tilted blades of the wind turbine (`fin_r1` to `fin_r4` of
/// `WindTurbineModel`).
pub const TURBINE_FINS: &[Fin] = &[
    Fin {
        pivot: [0.5, 0.8125, 0.0],
        euler_deg: [-23.8465, 10.6742, 22.7407],
        from: [6.0, 12.0, -1.0],
        to: [10.0, 34.0, 1.0],
        faces: [Some([2.25, 4.375, 1.75, 4.625]), Some([1.75, 4.625, 1.25, 4.375]), Some([1.25, 4.625, 1.75, 7.375]), Some([2.0, 4.625, 2.5, 7.375]), Some([1.75, 4.625, 2.0, 7.375]), Some([1.0, 4.625, 1.25, 7.375])],
    },
    Fin {
        pivot: [0.5, 0.8125, 1.0],
        euler_deg: [23.858, 11.8889, -24.981],
        from: [6.0, 12.0, 15.0],
        to: [10.0, 34.0, 17.0],
        faces: [Some([2.25, 4.375, 1.75, 4.625]), Some([1.75, 4.625, 1.25, 4.375]), Some([1.25, 4.625, 1.75, 7.375]), Some([2.0, 4.625, 2.5, 7.375]), Some([1.75, 4.625, 2.0, 7.375]), Some([1.0, 4.625, 1.25, 7.375])],
    },
    Fin {
        pivot: [1.0, 0.8125, 0.5],
        euler_deg: [24.9981, 0.0, 26.9978],
        from: [15.0, 12.0, 6.0],
        to: [17.0, 34.0, 10.0],
        faces: [Some([5.25, 3.875, 5.0, 4.375]), Some([5.0, 4.375, 4.75, 3.875]), Some([4.75, 4.375, 5.0, 7.125]), Some([5.5, 4.375, 5.75, 7.125]), Some([5.0, 4.375, 5.5, 7.125]), Some([4.25, 4.375, 4.75, 7.125])],
    },
    Fin {
        pivot: [0.0, 0.8125, 0.5],
        euler_deg: [-24.9981, 0.0, -26.9978],
        from: [-1.0, 12.0, 6.0],
        to: [1.0, 34.0, 10.0],
        faces: [Some([5.25, 3.875, 5.0, 4.375]), Some([5.0, 4.375, 4.75, 3.875]), Some([4.75, 4.375, 5.0, 7.125]), Some([5.5, 4.375, 5.75, 7.125]), Some([5.0, 4.375, 5.5, 7.125]), Some([4.25, 4.375, 4.75, 7.125])],
    },
];

/// Turning hub, four arms and four cups of the anemometer, from the original
/// block model's `top` group. The model lays the four arms out in the four
/// compass directions; turning the whole group about the vertical axis spins
/// them smoothly.
pub const ANEMOMETER_ROTOR: &[Box3] = &[
    Box3 { from: [7.0, 10.5, 7.0], to: [9.0, 12.5, 9.0], faces: [Some([6.0, 0.0, 4.0, 2.0]), Some([4.0, 2.0, 2.0, 0.0]), Some([2.0, 2.0, 4.0, 4.0]), Some([6.0, 2.0, 8.0, 4.0]), Some([4.0, 2.0, 6.0, 4.0]), Some([0.0, 2.0, 2.0, 4.0])] },
    Box3 { from: [7.5, 11.0, 0.0], to: [8.5, 12.0, 7.0], faces: [Some([9.0, 0.0, 8.0, 7.0]), Some([8.0, 7.0, 7.0, 0.0]), Some([7.0, 7.0, 8.0, 8.0]), Some([15.0, 7.0, 16.0, 8.0]), Some([8.0, 7.0, 15.0, 8.0]), Some([0.0, 7.0, 7.0, 8.0])] },
    Box3 { from: [6.5, 11.0, -0.5], to: [7.5, 12.0, 0.5], faces: [Some([4.0, 1.0, 3.0, 2.0]), Some([3.0, 2.0, 2.0, 1.0]), Some([2.0, 2.0, 3.0, 3.0]), Some([4.0, 2.0, 5.0, 3.0]), Some([3.0, 2.0, 4.0, 3.0]), Some([1.0, 2.0, 2.0, 3.0])] },
    Box3 { from: [6.5, 12.0, -0.5], to: [7.5, 13.0, 2.5], faces: [Some([10.0, 3.0, 9.0, 6.0]), Some([9.0, 6.0, 8.0, 3.0]), Some([8.0, 6.0, 9.0, 7.0]), Some([12.0, 6.0, 13.0, 7.0]), Some([9.0, 6.0, 12.0, 7.0]), Some([5.0, 6.0, 8.0, 7.0])] },
    Box3 { from: [6.5, 11.0, 1.5], to: [7.5, 12.0, 2.5], faces: [Some([4.0, 1.0, 3.0, 2.0]), Some([3.0, 2.0, 2.0, 1.0]), Some([2.0, 2.0, 3.0, 3.0]), Some([4.0, 2.0, 5.0, 3.0]), Some([3.0, 2.0, 4.0, 3.0]), Some([1.0, 2.0, 2.0, 3.0])] },
    Box3 { from: [6.5, 10.0, -0.5], to: [7.5, 11.0, 2.5], faces: [Some([7.0, 2.0, 6.0, 5.0]), Some([6.0, 5.0, 5.0, 2.0]), Some([5.0, 5.0, 6.0, 6.0]), Some([9.0, 5.0, 10.0, 6.0]), Some([6.0, 5.0, 9.0, 6.0]), Some([2.0, 5.0, 5.0, 6.0])] },
    Box3 { from: [0.0, 11.0, 7.5], to: [7.0, 12.0, 8.5], faces: [Some([15.0, 1.0, 8.0, 2.0]), Some([8.0, 2.0, 1.0, 1.0]), Some([1.0, 2.0, 8.0, 3.0]), Some([9.0, 2.0, 16.0, 3.0]), Some([8.0, 2.0, 9.0, 3.0]), Some([0.0, 2.0, 1.0, 3.0])] },
    Box3 { from: [-0.5, 11.0, 8.5], to: [0.5, 12.0, 9.5], faces: [Some([13.0, 11.0, 12.0, 12.0]), Some([12.0, 12.0, 11.0, 11.0]), Some([11.0, 12.0, 12.0, 13.0]), Some([13.0, 12.0, 14.0, 13.0]), Some([12.0, 12.0, 13.0, 13.0]), Some([10.0, 12.0, 11.0, 13.0])] },
    Box3 { from: [-0.5, 12.0, 8.5], to: [2.5, 13.0, 9.5], faces: [Some([15.0, 9.0, 12.0, 10.0]), Some([12.0, 10.0, 9.0, 9.0]), Some([9.0, 10.0, 12.0, 11.0]), Some([13.0, 10.0, 16.0, 11.0]), Some([12.0, 10.0, 13.0, 11.0]), Some([8.0, 10.0, 9.0, 11.0])] },
    Box3 { from: [1.5, 11.0, 8.5], to: [2.5, 12.0, 9.5], faces: [Some([13.0, 11.0, 12.0, 12.0]), Some([12.0, 12.0, 11.0, 11.0]), Some([11.0, 12.0, 12.0, 13.0]), Some([13.0, 12.0, 14.0, 13.0]), Some([12.0, 12.0, 13.0, 13.0]), Some([10.0, 12.0, 11.0, 13.0])] },
    Box3 { from: [-0.5, 10.0, 8.5], to: [2.5, 11.0, 9.5], faces: [Some([15.0, 9.0, 12.0, 10.0]), Some([12.0, 10.0, 9.0, 9.0]), Some([9.0, 10.0, 12.0, 11.0]), Some([13.0, 10.0, 16.0, 11.0]), Some([12.0, 10.0, 13.0, 11.0]), Some([8.0, 10.0, 9.0, 11.0])] },
    Box3 { from: [7.5, 11.0, 9.0], to: [8.5, 12.0, 16.0], faces: [Some([9.0, 0.0, 8.0, 7.0]), Some([8.0, 7.0, 7.0, 0.0]), Some([7.0, 7.0, 8.0, 8.0]), Some([15.0, 7.0, 16.0, 8.0]), Some([8.0, 7.0, 15.0, 8.0]), Some([0.0, 7.0, 7.0, 8.0])] },
    Box3 { from: [8.5, 11.0, 15.5], to: [9.5, 12.0, 16.5], faces: [Some([4.0, 1.0, 3.0, 2.0]), Some([3.0, 2.0, 2.0, 1.0]), Some([2.0, 2.0, 3.0, 3.0]), Some([4.0, 2.0, 5.0, 3.0]), Some([3.0, 2.0, 4.0, 3.0]), Some([1.0, 2.0, 2.0, 3.0])] },
    Box3 { from: [8.5, 12.0, 13.5], to: [9.5, 13.0, 16.5], faces: [Some([9.0, 4.0, 8.0, 7.0]), Some([8.0, 7.0, 7.0, 4.0]), Some([7.0, 7.0, 8.0, 8.0]), Some([11.0, 7.0, 12.0, 8.0]), Some([8.0, 7.0, 11.0, 8.0]), Some([4.0, 7.0, 7.0, 8.0])] },
    Box3 { from: [8.5, 11.0, 13.5], to: [9.5, 12.0, 14.5], faces: [Some([4.0, 1.0, 3.0, 2.0]), Some([3.0, 2.0, 2.0, 1.0]), Some([2.0, 2.0, 3.0, 3.0]), Some([4.0, 2.0, 5.0, 3.0]), Some([3.0, 2.0, 4.0, 3.0]), Some([1.0, 2.0, 2.0, 3.0])] },
    Box3 { from: [8.5, 10.0, 13.5], to: [9.5, 11.0, 16.5], faces: [Some([7.0, 3.0, 6.0, 6.0]), Some([6.0, 6.0, 5.0, 3.0]), Some([5.0, 6.0, 6.0, 7.0]), Some([9.0, 6.0, 10.0, 7.0]), Some([6.0, 6.0, 9.0, 7.0]), Some([2.0, 6.0, 5.0, 7.0])] },
    Box3 { from: [9.0, 11.0, 7.5], to: [16.0, 12.0, 8.5], faces: [Some([15.0, 0.0, 8.0, 1.0]), Some([8.0, 1.0, 1.0, 0.0]), Some([1.0, 1.0, 8.0, 2.0]), Some([9.0, 1.0, 16.0, 2.0]), Some([8.0, 1.0, 9.0, 2.0]), Some([0.0, 1.0, 1.0, 2.0])] },
    Box3 { from: [15.5, 11.0, 6.5], to: [16.5, 12.0, 7.5], faces: [Some([4.0, 1.0, 3.0, 2.0]), Some([3.0, 2.0, 2.0, 1.0]), Some([2.0, 2.0, 3.0, 3.0]), Some([4.0, 2.0, 5.0, 3.0]), Some([3.0, 2.0, 4.0, 3.0]), Some([1.0, 2.0, 2.0, 3.0])] },
    Box3 { from: [13.5, 12.0, 6.5], to: [16.5, 13.0, 7.5], faces: [Some([10.0, 3.0, 7.0, 4.0]), Some([7.0, 4.0, 4.0, 3.0]), Some([4.0, 4.0, 7.0, 5.0]), Some([8.0, 4.0, 11.0, 5.0]), Some([7.0, 4.0, 8.0, 5.0]), Some([3.0, 4.0, 4.0, 5.0])] },
    Box3 { from: [13.5, 11.0, 6.5], to: [14.5, 12.0, 7.5], faces: [Some([4.0, 1.0, 3.0, 2.0]), Some([3.0, 2.0, 2.0, 1.0]), Some([2.0, 2.0, 3.0, 3.0]), Some([4.0, 2.0, 5.0, 3.0]), Some([3.0, 2.0, 4.0, 3.0]), Some([1.0, 2.0, 2.0, 3.0])] },
    Box3 { from: [13.5, 10.0, 6.5], to: [16.5, 11.0, 7.5], faces: [Some([9.0, 2.0, 6.0, 3.0]), Some([6.0, 3.0, 3.0, 2.0]), Some([3.0, 3.0, 6.0, 4.0]), Some([7.0, 3.0, 10.0, 4.0]), Some([6.0, 3.0, 7.0, 4.0]), Some([2.0, 3.0, 3.0, 4.0])] },
];

fn face(sprite: &str, uv: Option<[f32; 4]>) -> Option<CubeFace<'_>> {
    uv.map(|uv| CubeFace::new(sprite).with_uv(uv))
}

/// Draw `boxes` under the current pose with `sprite`.
pub fn draw_boxes(draw: &mut dyn BlockEntityDrawContext, sprite: &str, boxes: &[Box3]) {
    for b in boxes {
        let faces = [
            face(sprite, b.faces[0]),
            face(sprite, b.faces[1]),
            face(sprite, b.faces[2]),
            face(sprite, b.faces[3]),
            face(sprite, b.faces[4]),
            face(sprite, b.faces[5]),
        ];
        let _ = draw.cube(b.from, b.to, faces, 0xFF_FF_FF);
    }
}

/// Draw the wind turbine rotor, turned by `rotation_deg` degrees about the
/// vertical axis through the middle of the block. The original renderer
/// turns the shaft group by the interpolated spin angle, so the four tilted
/// blades turn with it.
pub fn draw_turbine_rotor(draw: &mut dyn BlockEntityDrawContext, rotation_deg: f32) {
    draw.push();
    // The original model parent mirrors both horizontal axes, so its local
    // +Y turn runs about world -Y.
    draw.rotate_about([0.0, -1.0, 0.0], rotation_deg, [0.5, 0.0, 0.5]);
    draw_boxes(draw, TURBINE_SPRITE, TURBINE_ROTOR);
    for fin in TURBINE_FINS {
        draw.push();
        let p = fin.pivot;
        // PartPose rotation order: Z, then Y, then X, about the fin pivot.
        // The original model parent maps local X to world -X, local Y to
        // world -Y and local Z to world +Z.
        draw.rotate_about([0.0, 0.0, 1.0], fin.euler_deg[2], p);
        draw.rotate_about([0.0, -1.0, 0.0], fin.euler_deg[1], p);
        draw.rotate_about([-1.0, 0.0, 0.0], fin.euler_deg[0], p);
        let faces = [
            face(TURBINE_SPRITE, fin.faces[0]),
            face(TURBINE_SPRITE, fin.faces[1]),
            face(TURBINE_SPRITE, fin.faces[2]),
            face(TURBINE_SPRITE, fin.faces[3]),
            face(TURBINE_SPRITE, fin.faces[4]),
            face(TURBINE_SPRITE, fin.faces[5]),
        ];
        let _ = draw.cube(fin.from, fin.to, faces, 0xFF_FF_FF);
        draw.pop();
    }
    draw.pop();
}

/// Draw the anemometer rotor, turned by `rotation_deg` degrees about the
/// top pivot, with the small shake tilt `tilt_deg` `[x, z]` the original
/// renderer adds while the cups spin above 45 degrees per tick.
pub fn draw_anemometer_rotor(
    draw: &mut dyn BlockEntityDrawContext,
    rotation_deg: f32,
    tilt_deg: [f32; 2],
) {
    let p = [0.5, 0.71875, 0.5];
    draw.push();
    // Original PartPose order: Z shake, Y spin, X shake. The model parent
    // maps local X to world -X and local Y to world -Y.
    if tilt_deg[1] != 0.0 {
        draw.rotate_about([0.0, 0.0, 1.0], tilt_deg[1], p);
    }
    draw.rotate_about([0.0, -1.0, 0.0], rotation_deg, p);
    if tilt_deg[0] != 0.0 {
        draw.rotate_about([-1.0, 0.0, 0.0], tilt_deg[0], p);
    }
    draw_boxes(draw, ANEMOMETER_SPRITE, ANEMOMETER_ROTOR);
    draw.pop();
}
