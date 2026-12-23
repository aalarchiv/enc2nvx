// SPDX-License-Identifier: AGPL-3.0-or-later
//! The one OGR call gdal 0.19 does not wrap: whether a field is set and not null.
//! (`Feature::field` tests only "null", so an UNSET field reads as an empty string or 0.)
#![allow(unsafe_code)]

use gdal::vector::Feature;

/// True when field `idx` of `f` holds a value (set and not null).
pub fn field_has_value(f: &Feature, idx: usize) -> bool {
    let Ok(i) = i32::try_from(idx) else {
        return false;
    };
    // SAFETY: `f` owns a live OGRFeatureH for the lifetime of the borrow, and the C function
    // only reads the feature; an out-of-range index is checked by OGR (returns 0).
    unsafe { gdal_sys::OGR_F_IsFieldSetAndNotNull(f.c_feature(), i) != 0 }
}
