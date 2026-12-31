// SPDX-License-Identifier: AGPL-3.0-or-later
//! A small safe layer over the GEOS C API (libgeos_c, the geometry engine GDAL links): the
//! polygon operations of the feature preparation (validity repair, union, intersection,
//! difference, area, ring orientation).  The C API is called directly and not through OGR, so
//! each operation is exactly ONE GEOS call, as in the reference implementation: OGR would add
//! conversions and its own collection handling between the calls.
#![allow(unsafe_code)]

use std::cell::RefCell;
use std::ffi::{c_char, c_int, c_uint, c_void, CStr};

type Ctx = *mut c_void;
type G = *mut c_void;
type CG = *const c_void;
type Seq = *mut c_void;
type CSeq = *const c_void;
type Prep = *const c_void;
type Handler = unsafe extern "C" fn(*const c_char, *mut c_void);

// with the feature `bundled` the crate geos-sys names the libraries
#[cfg_attr(not(feature = "bundled"), link(name = "geos_c"))]
extern "C" {
    fn GEOS_init_r() -> Ctx;
    fn GEOS_finish_r(ctx: Ctx);
    fn GEOSContext_setErrorMessageHandler_r(
        ctx: Ctx,
        h: Option<Handler>,
        user: *mut c_void,
    ) -> Option<Handler>;
    fn GEOSCoordSeq_create_r(ctx: Ctx, size: c_uint, dims: c_uint) -> Seq;
    fn GEOSCoordSeq_setXY_r(ctx: Ctx, s: Seq, idx: c_uint, x: f64, y: f64) -> c_int;
    fn GEOSCoordSeq_getXY_r(ctx: Ctx, s: CSeq, idx: c_uint, x: *mut f64, y: *mut f64) -> c_int;
    fn GEOSCoordSeq_getSize_r(ctx: Ctx, s: CSeq, size: *mut c_uint) -> c_int;
    fn GEOSGeom_createLinearRing_r(ctx: Ctx, s: Seq) -> G;
    fn GEOSGeom_createPolygon_r(ctx: Ctx, shell: G, holes: *mut G, nholes: c_uint) -> G;
    fn GEOSGeom_createCollection_r(ctx: Ctx, t: c_int, geoms: *mut G, n: c_uint) -> G;
    fn GEOSGeom_clone_r(ctx: Ctx, g: CG) -> G;
    fn GEOSGeom_destroy_r(ctx: Ctx, g: G);
    fn GEOSisEmpty_r(ctx: Ctx, g: CG) -> c_char;
    fn GEOSisValid_r(ctx: Ctx, g: CG) -> c_char;
    fn GEOSMakeValid_r(ctx: Ctx, g: CG) -> G;
    fn GEOSGeomTypeId_r(ctx: Ctx, g: CG) -> c_int;
    fn GEOSGetNumGeometries_r(ctx: Ctx, g: CG) -> c_int;
    fn GEOSGetGeometryN_r(ctx: Ctx, g: CG, n: c_int) -> CG;
    fn GEOSUnaryUnion_r(ctx: Ctx, g: CG) -> G;
    fn GEOSIntersection_r(ctx: Ctx, a: CG, b: CG) -> G;
    fn GEOSDifference_r(ctx: Ctx, a: CG, b: CG) -> G;
    fn GEOSUnion_r(ctx: Ctx, a: CG, b: CG) -> G;
    fn GEOSBufferWithStyle_r(
        ctx: Ctx,
        g: CG,
        width: f64,
        quad_segs: c_int,
        cap: c_int,
        join: c_int,
        mitre_limit: f64,
    ) -> G;
    fn GEOSArea_r(ctx: Ctx, g: CG, area: *mut f64) -> c_int;
    fn GEOSPrepare_r(ctx: Ctx, g: CG) -> Prep;
    fn GEOSPreparedGeom_destroy_r(ctx: Ctx, p: Prep);
    fn GEOSPreparedIntersects_r(ctx: Ctx, p: Prep, g: CG) -> c_char;
    fn GEOSPreparedContains_r(ctx: Ctx, p: Prep, g: CG) -> c_char;
    fn GEOSCoordSeq_isCCW_r(ctx: Ctx, s: CSeq, is_ccw: *mut c_char) -> c_int;
    fn GEOSGetExteriorRing_r(ctx: Ctx, g: CG) -> CG;
    fn GEOSGetNumInteriorRings_r(ctx: Ctx, g: CG) -> c_int;
    fn GEOSGetInteriorRingN_r(ctx: Ctx, g: CG, n: c_int) -> CG;
    fn GEOSGeom_getCoordSeq_r(ctx: Ctx, g: CG) -> CSeq;
    fn GEOSGeom_getXMin_r(ctx: Ctx, g: CG, v: *mut f64) -> c_int;
    fn GEOSGeom_getXMax_r(ctx: Ctx, g: CG, v: *mut f64) -> c_int;
    fn GEOSGeom_getYMin_r(ctx: Ctx, g: CG, v: *mut f64) -> c_int;
    fn GEOSGeom_getYMax_r(ctx: Ctx, g: CG, v: *mut f64) -> c_int;
    fn GEOSGeom_createPointFromXY_r(ctx: Ctx, x: f64, y: f64) -> G;
    fn GEOSGeom_createLineString_r(ctx: Ctx, s: Seq) -> G;
    fn GEOSSymDifference_r(ctx: Ctx, a: CG, b: CG) -> G;
    fn GEOSGetCentroid_r(ctx: Ctx, g: CG) -> G;
    fn GEOSPointOnSurface_r(ctx: Ctx, g: CG) -> G;
    fn GEOSContains_r(ctx: Ctx, a: CG, b: CG) -> c_char;
    fn GEOSDistance_r(ctx: Ctx, a: CG, b: CG, d: *mut f64) -> c_int;
    fn GEOSGeomGetX_r(ctx: Ctx, g: CG, x: *mut f64) -> c_int;
    fn GEOSGeomGetY_r(ctx: Ctx, g: CG, y: *mut f64) -> c_int;
    fn GEOSGeomToWKB_buf_r(ctx: Ctx, g: CG, size: *mut usize) -> *mut u8;
    fn GEOSGeomFromWKB_buf_r(ctx: Ctx, wkb: *const u8, size: usize) -> G;
    fn GEOSFree_r(ctx: Ctx, buf: *mut c_void);
}

/// GEOS geometry type ids.
pub const LINESTRING: i32 = 1;
pub const LINEARRING: i32 = 2;
pub const POLYGON: i32 = 3;
pub const MULTILINESTRING: i32 = 5;
pub const MULTIPOLYGON: i32 = 6;
pub const COLLECTION: i32 = 7;

/// The geometry type name of a type id, as the reference names it.
pub fn type_name(t: i32) -> &'static str {
    match t {
        0 => "Point",
        1 => "LineString",
        2 => "LinearRing",
        3 => "Polygon",
        4 => "MultiPoint",
        5 => "MultiLineString",
        6 => "MultiPolygon",
        7 => "GeometryCollection",
        _ => "Unknown",
    }
}

/// A GEOS error: the message of the GEOS error handler.
#[derive(Debug, Clone, PartialEq)]
pub struct GeosError(pub String);

impl std::fmt::Display for GeosError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

unsafe extern "C" fn on_error(msg: *const c_char, user: *mut c_void) {
    if msg.is_null() || user.is_null() {
        return;
    }
    // SAFETY: `user` is the RefCell<String> the owning Geos keeps boxed for its lifetime;
    // GEOS calls the handler synchronously from a call made through that Geos.
    let cell = unsafe { &*(user as *const RefCell<String>) };
    let text = unsafe { CStr::from_ptr(msg) }
        .to_string_lossy()
        .into_owned();
    if let Ok(mut s) = cell.try_borrow_mut() {
        *s = text;
    }
}

/// One GEOS context (not shared between threads).
pub struct Geos {
    ctx: Ctx,
    err: Box<RefCell<String>>,
}

impl Geos {
    pub fn new() -> Geos {
        // SAFETY: plain constructor; the handler's user pointer is the boxed RefCell owned by
        // the returned value and outlives the context (the context is finished in Drop first).
        unsafe {
            let ctx = GEOS_init_r();
            assert!(!ctx.is_null(), "GEOS_init_r failed");
            let err = Box::new(RefCell::new(String::new()));
            GEOSContext_setErrorMessageHandler_r(
                ctx,
                Some(on_error),
                &*err as *const RefCell<String> as *mut c_void,
            );
            Geos { ctx, err }
        }
    }

    fn error(&self) -> GeosError {
        GeosError(self.err.borrow().clone())
    }

    fn wrap(&self, g: G) -> Result<Geom<'_>, GeosError> {
        if g.is_null() {
            Err(self.error())
        } else {
            Ok(Geom { geos: self, g })
        }
    }

    /// A 2D coordinate sequence (owned by the caller until handed to a constructor).
    fn seq(&self, pts: &[(f64, f64)]) -> Result<Seq, GeosError> {
        let n = c_uint::try_from(pts.len()).map_err(|_| GeosError("too many points".into()))?;
        // SAFETY: the sequence is filled within its size.
        unsafe {
            let s = GEOSCoordSeq_create_r(self.ctx, n, 2);
            if s.is_null() {
                return Err(self.error());
            }
            for (k, &(x, y)) in pts.iter().enumerate() {
                GEOSCoordSeq_setXY_r(self.ctx, s, k as c_uint, x, y);
            }
            Ok(s)
        }
    }

    /// A geometry from its WKB (`Geom::to_wkb`): how a geometry moves to another thread's
    /// context, coordinates and structure unchanged.
    pub fn from_wkb(&self, wkb: &[u8]) -> Result<Geom<'_>, GeosError> {
        // SAFETY: GEOS reads `wkb.len()` bytes of the slice and returns an owned geometry.
        let g = unsafe { GEOSGeomFromWKB_buf_r(self.ctx, wkb.as_ptr(), wkb.len()) };
        self.wrap(g)
    }

    pub fn point(&self, x: f64, y: f64) -> Result<Geom<'_>, GeosError> {
        // SAFETY: plain constructor.
        let g = unsafe { GEOSGeom_createPointFromXY_r(self.ctx, x, y) };
        self.wrap(g)
    }

    pub fn line(&self, pts: &[(f64, f64)]) -> Result<Geom<'_>, GeosError> {
        let s = self.seq(pts)?;
        // SAFETY: the constructor takes ownership of the sequence.
        let g = unsafe { GEOSGeom_createLineString_r(self.ctx, s) };
        self.wrap(g)
    }

    /// A polygon from closed rings of 2D points (shell first); the rings are taken as given.
    pub fn polygon(&self, rings: &[Vec<(f64, f64)>]) -> Result<Geom<'_>, GeosError> {
        let mut made: Vec<G> = Vec::with_capacity(rings.len());
        // SAFETY: every sequence is filled within its size and handed to the ring constructor,
        // which takes ownership (on failure GEOS frees it); the rings are handed to the
        // polygon constructor, which takes ownership of all of them.
        unsafe {
            for r in rings {
                let s = match self.seq(r) {
                    Ok(s) => s,
                    Err(e) => {
                        for g in made {
                            GEOSGeom_destroy_r(self.ctx, g);
                        }
                        return Err(e);
                    }
                };
                let ring = GEOSGeom_createLinearRing_r(self.ctx, s);
                if ring.is_null() {
                    let e = self.error();
                    for g in made {
                        GEOSGeom_destroy_r(self.ctx, g);
                    }
                    return Err(e);
                }
                made.push(ring);
            }
            if made.is_empty() {
                return Err(GeosError("polygon without a shell".into()));
            }
            let shell = made[0];
            let mut holes: Vec<G> = made[1..].to_vec();
            let g = GEOSGeom_createPolygon_r(
                self.ctx,
                shell,
                holes.as_mut_ptr(),
                holes.len() as c_uint,
            );
            self.wrap(g)
        }
    }

    /// A geometry collection of copies of `parts`.
    pub fn collection(&self, parts: &[&Geom<'_>]) -> Result<Geom<'_>, GeosError> {
        self.collection_of(COLLECTION, parts)
    }

    /// A MultiLineString of copies of the line strings `parts`.
    pub fn multilinestring(&self, parts: &[&Geom<'_>]) -> Result<Geom<'_>, GeosError> {
        self.collection_of(MULTILINESTRING, parts)
    }

    /// The rectangle polygon of the reference's `box()`: (x1, y0), (x1, y1), (x0, y1), (x0, y0).
    pub fn rect(&self, x0: f64, y0: f64, x1: f64, y1: f64) -> Result<Geom<'_>, GeosError> {
        self.polygon(&[vec![(x1, y0), (x1, y1), (x0, y1), (x0, y0), (x1, y0)]])
    }

    /// A MultiPolygon of copies of the polygons `parts`.
    pub fn multipolygon(&self, parts: &[&Geom<'_>]) -> Result<Geom<'_>, GeosError> {
        self.collection_of(MULTIPOLYGON, parts)
    }

    fn collection_of(&self, t: i32, parts: &[&Geom<'_>]) -> Result<Geom<'_>, GeosError> {
        // SAFETY: clones are owned by us until handed to the collection constructor, which
        // takes ownership of the array's geometries (not of the array).
        unsafe {
            let mut gs: Vec<G> = Vec::with_capacity(parts.len());
            for p in parts {
                let c = GEOSGeom_clone_r(self.ctx, p.g);
                if c.is_null() {
                    let e = self.error();
                    for g in gs {
                        GEOSGeom_destroy_r(self.ctx, g);
                    }
                    return Err(e);
                }
                gs.push(c);
            }
            let g = GEOSGeom_createCollection_r(self.ctx, t, gs.as_mut_ptr(), gs.len() as c_uint);
            self.wrap(g)
        }
    }

    /// The union of `parts` the way the reference does it: one GEOSUnaryUnion of a geometry
    /// collection of them.
    pub fn union_all(&self, parts: &[&Geom<'_>]) -> Result<Geom<'_>, GeosError> {
        self.collection(parts)?.unary_union()
    }
}

impl Default for Geos {
    fn default() -> Self {
        Geos::new()
    }
}

impl Drop for Geos {
    fn drop(&mut self) {
        // SAFETY: the context was created by GEOS_init_r and every geometry borrowing it is
        // dropped before (lifetimes).
        unsafe { GEOS_finish_r(self.ctx) }
    }
}

/// An owned GEOS geometry.
pub struct Geom<'a> {
    geos: &'a Geos,
    g: G,
}

impl Drop for Geom<'_> {
    fn drop(&mut self) {
        // SAFETY: `g` is owned by this value.
        unsafe { GEOSGeom_destroy_r(self.geos.ctx, self.g) }
    }
}

impl<'a> Geom<'a> {
    fn ctx(&self) -> Ctx {
        self.geos.ctx
    }

    fn flag(&self, v: c_char) -> Result<bool, GeosError> {
        match v {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(self.geos.error()),
        }
    }

    pub fn is_empty(&self) -> Result<bool, GeosError> {
        // SAFETY: `g` is a live geometry of this context.
        let v = unsafe { GEOSisEmpty_r(self.ctx(), self.g) };
        self.flag(v)
    }

    pub fn is_valid(&self) -> Result<bool, GeosError> {
        // SAFETY: as above.
        let v = unsafe { GEOSisValid_r(self.ctx(), self.g) };
        self.flag(v)
    }

    pub fn type_id(&self) -> i32 {
        // SAFETY: as above.
        unsafe { GEOSGeomTypeId_r(self.ctx(), self.g) }
    }

    pub fn make_valid(&self) -> Result<Geom<'a>, GeosError> {
        // SAFETY: as above; the result is a new owned geometry (or null on error).
        let g = unsafe { GEOSMakeValid_r(self.ctx(), self.g) };
        self.geos.wrap(g)
    }

    pub fn unary_union(&self) -> Result<Geom<'a>, GeosError> {
        // SAFETY: as above.
        let g = unsafe { GEOSUnaryUnion_r(self.ctx(), self.g) };
        self.geos.wrap(g)
    }

    pub fn intersection(&self, o: &Geom<'_>) -> Result<Geom<'a>, GeosError> {
        // SAFETY: both geometries are live and of the same context.
        let g = unsafe { GEOSIntersection_r(self.ctx(), self.g, o.g) };
        self.geos.wrap(g)
    }

    pub fn difference(&self, o: &Geom<'_>) -> Result<Geom<'a>, GeosError> {
        // SAFETY: as above.
        let g = unsafe { GEOSDifference_r(self.ctx(), self.g, o.g) };
        self.geos.wrap(g)
    }

    /// An owned copy.
    pub fn clone_geom(&self) -> Result<Geom<'a>, GeosError> {
        // SAFETY: as above.
        let g = unsafe { GEOSGeom_clone_r(self.ctx(), self.g) };
        self.geos.wrap(g)
    }

    pub fn union(&self, o: &Geom<'_>) -> Result<Geom<'a>, GeosError> {
        // SAFETY: both live, same context.
        let g = unsafe { GEOSUnion_r(self.ctx(), self.g, o.g) };
        self.geos.wrap(g)
    }

    pub fn symmetric_difference(&self, o: &Geom<'_>) -> Result<Geom<'a>, GeosError> {
        // SAFETY: both live, same context.
        let g = unsafe { GEOSSymDifference_r(self.ctx(), self.g, o.g) };
        self.geos.wrap(g)
    }

    /// The buffer of the width `d` (negative: shrunk), round caps, 16 segments a quarter circle;
    /// `mitre`: corners stay corners (limit 5).
    pub fn buffer(&self, d: f64, mitre: bool) -> Result<Geom<'a>, GeosError> {
        const CAP_ROUND: c_int = 1;
        let join = if mitre { 2 } else { 1 };
        // SAFETY: as above.
        let g = unsafe { GEOSBufferWithStyle_r(self.ctx(), self.g, d, 16, CAP_ROUND, join, 5.0) };
        self.geos.wrap(g)
    }

    pub fn centroid(&self) -> Result<Geom<'a>, GeosError> {
        // SAFETY: as above.
        let g = unsafe { GEOSGetCentroid_r(self.ctx(), self.g) };
        self.geos.wrap(g)
    }

    /// A point inside the geometry (the reference's representative point).
    pub fn point_on_surface(&self) -> Result<Geom<'a>, GeosError> {
        // SAFETY: as above.
        let g = unsafe { GEOSPointOnSurface_r(self.ctx(), self.g) };
        self.geos.wrap(g)
    }

    pub fn contains(&self, o: &Geom<'_>) -> Result<bool, GeosError> {
        // SAFETY: as above.
        let v = unsafe { GEOSContains_r(self.ctx(), self.g, o.g) };
        self.flag(v)
    }

    pub fn distance(&self, o: &Geom<'_>) -> Result<f64, GeosError> {
        let mut d = 0.0;
        // SAFETY: valid out pointer.
        let rc = unsafe { GEOSDistance_r(self.ctx(), self.g, o.g, &mut d) };
        if rc == 0 {
            Err(self.geos.error())
        } else {
            Ok(d)
        }
    }

    /// The coordinates of a point.
    pub fn xy(&self) -> Result<(f64, f64), GeosError> {
        let (mut x, mut y) = (0.0, 0.0);
        // SAFETY: valid out pointers.
        let ok = unsafe {
            GEOSGeomGetX_r(self.ctx(), self.g, &mut x) == 1
                && GEOSGeomGetY_r(self.ctx(), self.g, &mut y) == 1
        };
        if ok {
            Ok((x, y))
        } else {
            Err(self.geos.error())
        }
    }

    /// The coordinates of a line string.
    pub fn coords(&self) -> Result<Vec<(f64, f64)>, GeosError> {
        self.ring_coords(self.g)
    }

    pub fn area(&self) -> Result<f64, GeosError> {
        let mut a = 0.0;
        // SAFETY: `a` is a valid out pointer.
        let rc = unsafe { GEOSArea_r(self.ctx(), self.g, &mut a) };
        if rc == 0 {
            Err(self.geos.error())
        } else {
            Ok(a)
        }
    }

    /// The bounding box (xmin, ymin, xmax, ymax).
    pub fn envelope(&self) -> Result<(f64, f64, f64, f64), GeosError> {
        let (mut x0, mut y0, mut x1, mut y1) = (0.0, 0.0, 0.0, 0.0);
        // SAFETY: valid out pointers.
        let ok = unsafe {
            GEOSGeom_getXMin_r(self.ctx(), self.g, &mut x0) == 1
                && GEOSGeom_getYMin_r(self.ctx(), self.g, &mut y0) == 1
                && GEOSGeom_getXMax_r(self.ctx(), self.g, &mut x1) == 1
                && GEOSGeom_getYMax_r(self.ctx(), self.g, &mut y1) == 1
        };
        if ok {
            Ok((x0, y0, x1, y1))
        } else {
            Err(self.geos.error())
        }
    }

    /// Copies of the direct members of a collection (Multi* or GeometryCollection).
    pub fn members(&self) -> Result<Vec<Geom<'a>>, GeosError> {
        // SAFETY: GetGeometryN returns a pointer owned by `g`, cloned before use.
        unsafe {
            let n = GEOSGetNumGeometries_r(self.ctx(), self.g);
            if n < 0 {
                return Err(self.geos.error());
            }
            let mut out = Vec::with_capacity(n as usize);
            for k in 0..n {
                let m = GEOSGetGeometryN_r(self.ctx(), self.g, k);
                if m.is_null() {
                    return Err(self.geos.error());
                }
                out.push(self.geos.wrap(GEOSGeom_clone_r(self.ctx(), m))?);
            }
            Ok(out)
        }
    }

    fn ring_coords(&self, ring: CG) -> Result<Vec<(f64, f64)>, GeosError> {
        // SAFETY: `ring` is a ring owned by `g`; its coordinate sequence is read in bounds.
        unsafe {
            if ring.is_null() {
                return Err(self.geos.error());
            }
            let s = GEOSGeom_getCoordSeq_r(self.ctx(), ring);
            if s.is_null() {
                return Err(self.geos.error());
            }
            let mut n: c_uint = 0;
            if GEOSCoordSeq_getSize_r(self.ctx(), s, &mut n) == 0 {
                return Err(self.geos.error());
            }
            let mut out = Vec::with_capacity(n as usize);
            for k in 0..n {
                let (mut x, mut y) = (0.0, 0.0);
                if GEOSCoordSeq_getXY_r(self.ctx(), s, k, &mut x, &mut y) == 0 {
                    return Err(self.geos.error());
                }
                out.push((x, y));
            }
            Ok(out)
        }
    }

    /// The WKB of this geometry (2D, as built here).
    pub fn to_wkb(&self) -> Result<Vec<u8>, GeosError> {
        // SAFETY: GEOS returns a buffer of `n` bytes it allocated; it is copied, then freed
        // with GEOSFree_r of the same context.
        unsafe {
            let mut n = 0usize;
            let b = GEOSGeomToWKB_buf_r(self.ctx(), self.g, &mut n);
            if b.is_null() {
                return Err(self.geos.error());
            }
            let v = std::slice::from_raw_parts(b, n).to_vec();
            GEOSFree_r(self.ctx(), b as *mut c_void);
            Ok(v)
        }
    }

    /// The coordinates of a ring, reversed if it does not run the way asked for.
    fn ring_oriented(&self, ring: CG, want_ccw: bool) -> Result<Vec<(f64, f64)>, GeosError> {
        let mut pts = self.ring_coords(ring)?;
        if !pts.is_empty() {
            let mut ccw: c_char = 0;
            // SAFETY: ring_coords has checked `ring` and its sequence; valid out pointer.
            let ok = unsafe {
                let s = GEOSGeom_getCoordSeq_r(self.ctx(), ring);
                GEOSCoordSeq_isCCW_r(self.ctx(), s, &mut ccw)
            };
            if ok == 0 {
                return Err(self.geos.error());
            }
            if (ccw != 0) != want_ccw {
                pts.reverse();
            }
        }
        Ok(pts)
    }

    /// The rings of a polygon: the shell counter-clockwise, then the holes clockwise
    /// (as GEOSOrientPolygons, which needs GEOS 3.12).
    pub fn oriented_rings(&self) -> Result<Vec<Vec<(f64, f64)>>, GeosError> {
        // SAFETY: the ring pointers are owned by `g` and read by ring_oriented only.
        unsafe {
            let shell = GEOSGetExteriorRing_r(self.ctx(), self.g);
            let mut out = vec![self.ring_oriented(shell, true)?];
            let n = GEOSGetNumInteriorRings_r(self.ctx(), self.g);
            if n < 0 {
                return Err(self.geos.error());
            }
            for k in 0..n {
                let hole = GEOSGetInteriorRingN_r(self.ctx(), self.g, k);
                out.push(self.ring_oriented(hole, false)?);
            }
            Ok(out)
        }
    }

    /// The prepared form of this geometry (fast repeated predicates).
    pub fn prepare(&self) -> Result<Prepared<'_>, GeosError> {
        // SAFETY: the prepared geometry borrows `g`, which outlives it (lifetime).
        let p = unsafe { GEOSPrepare_r(self.ctx(), self.g) };
        if p.is_null() {
            Err(self.geos.error())
        } else {
            Ok(Prepared { base: self, p })
        }
    }
}

/// A prepared geometry.
pub struct Prepared<'b> {
    base: &'b Geom<'b>,
    p: Prep,
}

impl Drop for Prepared<'_> {
    fn drop(&mut self) {
        // SAFETY: `p` is owned by this value.
        unsafe { GEOSPreparedGeom_destroy_r(self.base.ctx(), self.p) }
    }
}

impl Prepared<'_> {
    pub fn intersects(&self, g: &Geom<'_>) -> Result<bool, GeosError> {
        // SAFETY: both live, same context.
        let v = unsafe { GEOSPreparedIntersects_r(self.base.ctx(), self.p, g.g) };
        self.base.flag(v)
    }

    pub fn contains(&self, g: &Geom<'_>) -> Result<bool, GeosError> {
        // SAFETY: as above.
        let v = unsafe { GEOSPreparedContains_r(self.base.ctx(), self.p, g.g) };
        self.base.flag(v)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sq(x0: f64, y0: f64, s: f64) -> Vec<(f64, f64)> {
        vec![
            (x0, y0),
            (x0 + s, y0),
            (x0 + s, y0 + s),
            (x0, y0 + s),
            (x0, y0),
        ]
    }

    #[test]
    fn difference_area_orientation() {
        let g = Geos::new();
        let a = g.polygon(&[sq(0.0, 0.0, 10.0)]).unwrap();
        let b = g.polygon(&[sq(2.0, 2.0, 2.0)]).unwrap();
        let d = a.difference(&b).unwrap();
        assert_eq!(d.type_id(), POLYGON);
        assert_eq!(d.area().unwrap(), 96.0);
        let r = d.oriented_rings().unwrap();
        assert_eq!(r.len(), 2);
        let signed = |r: &Vec<(f64, f64)>| {
            r.windows(2)
                .map(|w| w[0].0 * w[1].1 - w[1].0 * w[0].1)
                .sum::<f64>()
        };
        assert!(signed(&r[0]) > 0.0, "shell counter-clockwise");
        assert!(signed(&r[1]) < 0.0, "hole clockwise");
        let p = a.prepare().unwrap();
        assert!(p.contains(&b).unwrap());
        assert!(p.intersects(&b).unwrap());
    }

    #[test]
    fn bow_tie_is_repaired() {
        let g = Geos::new();
        // a bow tie is created, is invalid, and is repaired into two lobes
        let bow = g
            .polygon(&[vec![
                (0.0, 0.0),
                (2.0, 2.0),
                (2.0, 0.0),
                (0.0, 2.0),
                (0.0, 0.0),
            ]])
            .unwrap();
        assert!(!bow.is_valid().unwrap());
        let v = bow.make_valid().unwrap();
        assert_eq!(v.type_id(), MULTIPOLYGON);
        assert_eq!(v.members().unwrap().len(), 2);
    }
}
