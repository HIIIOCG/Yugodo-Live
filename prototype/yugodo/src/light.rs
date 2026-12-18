//! Where the light comes from.
//!
//! One directional light. It is fixed in the world, so the shading stays on
//! the model while the camera orbits. The direction is given as two angles,
//! which is how a person describes it ("from the upper left"):
//!
//! * azimuth: around the vertical axis. 0 is straight in front of the model,
//!   positive is towards the model's left (the right of the picture in the
//!   front view), 180 is behind it.
//! * elevation: above the horizon. 0 is level, 90 would be straight overhead,
//!   negative is from below.

use glam::Vec3;

/// The light the renderer starts with: from the front, above and slightly to
/// the model's left. Kept as a vector so that the default is bit-for-bit what
/// it was before the light became adjustable.
const DEFAULT_DIRECTION: [f32; 3] = [0.3, 0.5, 1.0];

/// Elevation stops short of straight up or down, where the azimuth would
/// stop meaning anything.
pub const MAX_ELEVATION: f32 = 89.0;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Lighting {
    /// Unit vector from the model towards the light, world space.
    direction: Vec3,
}

impl Default for Lighting {
    fn default() -> Self {
        Lighting {
            direction: Vec3::from_array(DEFAULT_DIRECTION).normalize(),
        }
    }
}

/// The window's starting light (the studio stage): a key from the front,
/// higher and a little to the model's left, so the shadow falls on the
/// floor behind the character where the camera sees it.
pub const STUDIO_AZIMUTH: f32 = 22.0;
pub const STUDIO_ELEVATION: f32 = 48.0;

impl Lighting {
    /// The window's starting light ([`STUDIO_AZIMUTH`], [`STUDIO_ELEVATION`]).
    pub fn studio() -> Lighting {
        Lighting::from_angles(STUDIO_AZIMUTH, STUDIO_ELEVATION)
    }

    /// A light from the given angles, in degrees. The azimuth wraps around,
    /// the elevation is limited to plus or minus [`MAX_ELEVATION`], and a
    /// value that is not a number is treated as 0.
    pub fn from_angles(azimuth_degrees: f32, elevation_degrees: f32) -> Lighting {
        let finite = |value: f32| if value.is_finite() { value } else { 0.0 };
        let azimuth = finite(azimuth_degrees).to_radians();
        let elevation = finite(elevation_degrees)
            .clamp(-MAX_ELEVATION, MAX_ELEVATION)
            .to_radians();
        Lighting {
            direction: Vec3::new(
                azimuth.sin() * elevation.cos(),
                elevation.sin(),
                azimuth.cos() * elevation.cos(),
            ),
        }
    }

    /// A light from a direction (from the model towards the light). A unit
    /// vector is kept exactly as given; any other length is normalised. None
    /// for a zero or non-finite vector.
    pub fn from_direction(direction: [f32; 3]) -> Option<Lighting> {
        let vector = Vec3::from_array(direction);
        if !vector.is_finite() || vector.length_squared() < 1e-12 {
            return None;
        }
        let direction = if (vector.length() - 1.0).abs() < 1e-6 {
            vector
        } else {
            vector.normalize()
        };
        Some(Lighting { direction })
    }

    /// Unit vector from the model towards the light.
    pub fn direction(&self) -> Vec3 {
        self.direction
    }

    /// In degrees, between -180 and 180.
    pub fn azimuth_degrees(&self) -> f32 {
        self.direction.x.atan2(self.direction.z).to_degrees()
    }

    /// In degrees, between -[`MAX_ELEVATION`] and [`MAX_ELEVATION`].
    pub fn elevation_degrees(&self) -> f32 {
        self.direction.y.clamp(-1.0, 1.0).asin().to_degrees()
    }

    /// Turn the light by the given number of degrees.
    pub fn turned(&self, azimuth_degrees: f32, elevation_degrees: f32) -> Lighting {
        Lighting::from_angles(
            self.azimuth_degrees() + azimuth_degrees,
            self.elevation_degrees() + elevation_degrees,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-3
    }

    #[test]
    fn the_default_is_the_original_fixed_light() {
        let light = Lighting::default();
        let original = Vec3::new(0.3, 0.5, 1.0).normalize();
        assert_eq!(light.direction(), original);
        // In front, a little to the model's left, well above the horizon.
        // atan(0.3) = 16.699 degrees; asin(0.5 / sqrt(1.34)) = 25.590 degrees.
        assert!(close(light.azimuth_degrees(), 16.699), "{}", light.azimuth_degrees());
        assert!(close(light.elevation_degrees(), 25.590), "{}", light.elevation_degrees());
    }

    #[test]
    fn the_studio_light_is_high_in_front_and_casts_behind() {
        let light = Lighting::studio();
        let d = light.direction();
        assert!((d.length() - 1.0).abs() < 1e-5);
        // In front (towards the camera on +Z) and above: the shadow falls
        // on the floor behind the character.
        assert!(d.z > 0.5 && d.y > 0.6, "{d:?}");
    }

    #[test]
    fn angles_point_where_they_say() {
        let front = Lighting::from_angles(0.0, 0.0).direction();
        assert!((front - Vec3::Z).length() < 1e-6);
        // Positive azimuth: towards +X, the model's left.
        let left = Lighting::from_angles(90.0, 0.0).direction();
        assert!((left - Vec3::X).length() < 1e-6);
        let behind = Lighting::from_angles(180.0, 0.0).direction();
        assert!((behind - Vec3::NEG_Z).length() < 1e-6);
        let above = Lighting::from_angles(0.0, 60.0).direction();
        assert!(above.y > 0.86 && above.z > 0.49 && above.x.abs() < 1e-6);
        let below = Lighting::from_angles(0.0, -30.0).direction();
        assert!(below.y < -0.49);
        for light in [front, left, behind, above, below] {
            assert!(close(light.length(), 1.0));
        }
    }

    #[test]
    fn angles_round_trip_wrap_and_clamp() {
        for (azimuth, elevation) in [(0.0, 0.0), (35.0, 20.0), (-120.0, -45.0), (179.0, 88.0)] {
            let light = Lighting::from_angles(azimuth, elevation);
            assert!(close(light.azimuth_degrees(), azimuth), "{azimuth}");
            assert!(close(light.elevation_degrees(), elevation), "{elevation}");
        }
        // The azimuth wraps; the elevation stops before the pole.
        assert!(close(Lighting::from_angles(270.0, 0.0).azimuth_degrees(), -90.0));
        assert!(close(Lighting::from_angles(-450.0, 0.0).azimuth_degrees(), -90.0));
        assert!(close(
            Lighting::from_angles(10.0, 500.0).elevation_degrees(),
            MAX_ELEVATION
        ));
        assert!(close(
            Lighting::from_angles(10.0, -500.0).elevation_degrees(),
            -MAX_ELEVATION
        ));
        // Values that are not numbers never reach the renderer.
        let odd = Lighting::from_angles(f32::NAN, f32::INFINITY);
        assert!(odd.direction().is_finite());
        assert!(close(odd.direction().length(), 1.0));
    }

    #[test]
    fn turning_adds_to_the_current_angles() {
        let light = Lighting::from_angles(10.0, 20.0).turned(30.0, -50.0);
        assert!(close(light.azimuth_degrees(), 40.0));
        assert!(close(light.elevation_degrees(), -30.0));
        // Turning past the back comes round the other side.
        let round = Lighting::from_angles(170.0, 0.0).turned(20.0, 0.0);
        assert!(close(round.azimuth_degrees(), -170.0));
    }
}
