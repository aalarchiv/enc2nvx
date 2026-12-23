// SPDX-License-Identifier: AGPL-3.0-or-later
//! Geographic coordinates -> world units.

/// World units per degree of longitude (360 degrees = 40 076 600 units).
pub const UNITS_PER_DEG: f64 = 111323.8889;
/// Sphere radius of the projection.
pub const RADIUS: f64 = 6378388.0;
/// Latitude factor of the projection.
pub const LAT_K: f64 = 1.0067642927;

/// lon / lat in degrees -> unrounded world coordinates.
pub fn lonlat_to_world_f(lon: f64, lat: f64) -> (f64, f64) {
    let mx = lon * UNITS_PER_DEG;
    let latp = (lat.to_radians().tan() / LAT_K).atan();
    let my = RADIUS * (std::f64::consts::PI / 4.0 + latp / 2.0).tan().ln();
    (mx, my)
}

/// lon / lat in degrees -> world units, rounded half to even.
pub fn lonlat_to_world(lon: f64, lat: f64) -> (i64, i64) {
    let (mx, my) = lonlat_to_world_f(lon, lat);
    (mx.round_ties_even() as i64, my.round_ties_even() as i64)
}

/// [`lonlat_to_world`] of a position from an input file; None when it is not on the globe
/// (damaged data): the tiling could not end with it.  Longitudes may run past 180 degrees.
pub fn checked_world(lon: f64, lat: f64) -> Option<(i64, i64)> {
    // false for NaN, too
    (lon.abs() <= 360.0 && lat.abs() <= 90.0).then(|| lonlat_to_world(lon, lat))
}

/// World units -> lon / lat in degrees.
pub fn world_to_lonlat(mx: f64, my: f64) -> (f64, f64) {
    let lon = mx / UNITS_PER_DEG;
    let lat = ((my / RADIUS).sinh() * LAT_K).atan().to_degrees();
    (lon, lat)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn origin_and_full_turn() {
        assert_eq!(lonlat_to_world(0.0, 0.0), (0, 0));
        assert_eq!(lonlat_to_world(360.0, 0.0).0, 40_076_600);
    }

    #[test]
    fn a_position_off_the_globe_is_refused() {
        assert_eq!(
            checked_world(180.5, 54.0),
            Some(lonlat_to_world(180.5, 54.0))
        );
        for (lon, lat) in [
            (1e308, 0.0),
            (-361.0, 0.0),
            (0.0, 90.1),
            (f64::NAN, 0.0),
            (0.0, f64::NAN),
            (f64::INFINITY, 0.0),
        ] {
            assert_eq!(checked_world(lon, lat), None, "{lon} {lat}");
        }
    }
}
