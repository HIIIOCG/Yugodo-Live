//! What the characters stand on: a height and a normal at every (x, z) of
//! the world (metres, +Y up).
//!
//! [`Ground`] is all the foot grounding (src/foot_ik.rs) knows about the
//! floor. [`FlatGround`] is the studio floor at y = 0; a terrain or a
//! height field is another implementation of the same trait (`height_at`
//! is enough, the normal and the ray come from it), and the IK code does
//! not change.

use glam::Vec3;

/// Where a ray straight down met the ground.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GroundHit {
    pub point: Vec3,
    /// Unit normal of the ground there (+Y on a level floor).
    pub normal: Vec3,
}

pub trait Ground {
    /// Height of the ground (world y, metres) under or over (x, z). Not
    /// finite: no ground there.
    fn height_at(&self, x: f32, z: f32) -> f32;

    /// Unit normal of the ground at (x, z). The default measures the
    /// slope of [`Ground::height_at`] over 2 cm.
    fn normal_at(&self, x: f32, z: f32) -> Vec3 {
        const STEP: f32 = 0.01;
        let dx = self.height_at(x + STEP, z) - self.height_at(x - STEP, z);
        let dz = self.height_at(x, z + STEP) - self.height_at(x, z - STEP);
        let n = Vec3::new(-dx, 2.0 * STEP, -dz).normalize_or(Vec3::Y);
        if n.is_finite() { n } else { Vec3::Y }
    }

    /// A ray from `from` straight down: where it meets the ground. A point
    /// under the ground is met by the ground above it (the foot is lifted
    /// out); none where there is no ground.
    fn cast_down(&self, from: Vec3) -> Option<GroundHit> {
        let y = self.height_at(from.x, from.z);
        y.is_finite().then(|| GroundHit { point: Vec3::new(from.x, y, from.z), normal: self.normal_at(from.x, from.z) })
    }
}

/// A level floor. The default is the studio floor: y = 0, the height VRM
/// models stand on.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct FlatGround {
    pub height: f32,
}

impl Ground for FlatGround {
    fn height_at(&self, _x: f32, _z: f32) -> f32 {
        self.height
    }

    fn normal_at(&self, _x: f32, _z: f32) -> Vec3 {
        Vec3::Y
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A plane through the origin rising along +X and +Z (tests: what a
    /// terrain would be).
    pub(crate) struct Slope {
        pub x: f32,
        pub z: f32,
    }

    impl Ground for Slope {
        fn height_at(&self, x: f32, z: f32) -> f32 {
            x * self.x + z * self.z
        }
    }

    #[test]
    fn the_flat_ground_is_level_at_its_height_everywhere() {
        let floor = FlatGround::default();
        assert_eq!(floor.height, 0.0);
        for (x, z) in [(0.0, 0.0), (3.5, -2.0), (-1e4, 1e4)] {
            assert_eq!(floor.height_at(x, z), 0.0);
            assert_eq!(floor.normal_at(x, z), Vec3::Y);
        }
        let raised = FlatGround { height: 0.4 };
        assert_eq!(raised.height_at(1.0, 1.0), 0.4);
    }

    #[test]
    fn a_ray_down_meets_the_floor_from_above_and_from_below() {
        let floor = FlatGround::default();
        let hit = floor.cast_down(Vec3::new(0.2, 1.0, -0.3)).unwrap();
        assert_eq!(hit.point, Vec3::new(0.2, 0.0, -0.3));
        assert_eq!(hit.normal, Vec3::Y);
        // A foot under the floor: the same point, so it is lifted out.
        let hit = floor.cast_down(Vec3::new(0.2, -0.05, -0.3)).unwrap();
        assert_eq!(hit.point.y, 0.0);
    }

    #[test]
    fn a_height_field_only_needs_its_height() {
        // The default normal and ray come from `height_at`.
        let slope = Slope { x: 0.5, z: 0.0 };
        let n = slope.normal_at(1.0, 2.0);
        let expected = Vec3::new(-0.5, 1.0, 0.0).normalize();
        assert!((n - expected).length() < 1e-3, "{n:?}");
        let hit = slope.cast_down(Vec3::new(2.0, 5.0, 0.0)).unwrap();
        assert!((hit.point.y - 1.0).abs() < 1e-6);
        // No ground: no hit.
        struct Hole;
        impl Ground for Hole {
            fn height_at(&self, _: f32, _: f32) -> f32 {
                f32::NAN
            }
        }
        assert!(Hole.cast_down(Vec3::ZERO).is_none());
        assert_eq!(Hole.normal_at(0.0, 0.0), Vec3::Y);
    }
}
