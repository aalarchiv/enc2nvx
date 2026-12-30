// SPDX-License-Identifier: AGPL-3.0-or-later
//! Sonar chart files from sonar survey data (`--sonar`).
//!
//! With its sonar chart option on a plotter takes only the `.nv3` files of a card and draws every
//! pixel from one tile of one file, so an `.nv3` file is a COMPLETE chart: the chart data is
//! compiled a second time with its depths replaced.
//!  * Of the sonar input only depth areas, contours and soundings are used; other classes are
//!    skipped (`not-sonar-data`).
//!  * Inside the sonar coverage (the union of the sonar depth areas) the depths of the chart are
//!    cut away; the sonar features are cut at the land of the chart.  Without depth areas there is
//!    no coverage: the sonar features are added.
//!  * That happens in the tiles whose finest view level is at most `SONAR_LEVEL`; coarser tiles
//!    keep the depths of the chart.
//!  * Only the tiles that hold sonar data are written, and the more detailed tiles that lie on a
//!    written one: wherever the plotter shows an `.nv3` file it has every detail of the card.
//!    Elsewhere, and in the zoomed-out views, there is no `.nv3` data.

use std::collections::{HashMap, HashSet};

use crate::bands::{area_geom, clip_feature};
use crate::feature::Prim;
use crate::geos::{Geom, Geos, GeosError};
use crate::layout::{bbox, BBox, Block, LFeature, Plan};
use crate::prepare::{PCell, PrepareError};
use crate::report::{Report, Status};

const CLASSES: &[&str] = &["DEPARE", "DEPCNT", "SOUNDG"];
const SONAR_LEVEL: i64 = 5;
/// Half side of the box "everywhere", world units.
const WORLD: f64 = 1.2e8;
/// Plotters load an `.nv3` file only when it is dated after 2002-11-25.
pub const MIN_DATE: &str = "20021126000000";

fn is_depth(cls: &str) -> bool {
    CLASSES.contains(&cls)
}

fn gerr(e: GeosError) -> PrepareError {
    PrepareError(format!("GEOS: {}", e.0))
}

/// Takes the cells of the sonar input into the report of the charts: their rows and warnings are
/// appended, the cells are renamed `sonar:<name>`, only depth features stay.
pub fn select(cells: Vec<PCell>, sonar: Report, rep: &mut Report) -> Vec<PCell> {
    let first = rep.rows.len();
    rep.rows.extend(sonar.rows);
    rep.warnings.extend(sonar.warnings);
    for r in first..rep.rows.len() {
        let row = &mut rep.rows[r];
        row.source = format!("sonar:{}", row.source);
        if !is_depth(&row.cls) {
            rep.skip(
                r,
                "not-sonar-data",
                "only DEPARE, DEPCNT, SOUNDG are taken from sonar input",
            );
        }
    }
    cells
        .into_iter()
        .map(|mut c| {
            c.name = format!("sonar:{}", c.name);
            c.features.retain(|f| is_depth(&f.cls));
            for f in &mut c.features {
                f.row += first;
            }
            c
        })
        .collect()
}

/// The features clipped to a region, in parallel, in order.
fn clip_all(feats: &[&LFeature], region: &[u8]) -> Result<Vec<Vec<LFeature>>, PrepareError> {
    let done = crate::par::map(feats.len(), |items| {
        let g = Geos::new();
        let r = match g.from_wkb(region) {
            Ok(r) => r,
            Err(e) => return items.map(|j| (j, Err(e.clone()))).collect(),
        };
        let p = match r.prepare() {
            Ok(p) => p,
            Err(e) => return items.map(|j| (j, Err(e.clone()))).collect(),
        };
        items
            .map(|j| (j, clip_feature(&g, feats[j], &r, &p, false)))
            .collect()
    });
    done.into_iter().map(|r| r.map_err(gerr)).collect()
}

/// "Everywhere" without the areas, as WKB.
fn without(g: &Geos, areas: &[Geom<'_>]) -> Result<Vec<u8>, GeosError> {
    let refs: Vec<&Geom> = areas.iter().collect();
    g.rect(-WORLD, -WORLD, WORLD, WORLD)?
        .difference(&g.union_all(&refs)?)?
        .to_wkb()
}

/// The replacement of the chart's depths by the sonar features.
pub struct Merge {
    pub feats: Vec<LFeature>,
    rows: HashSet<usize>,
    /// the rows of the depth features some tile keeps after the cut
    kept: HashSet<usize>,
    /// everywhere outside the sonar coverage; None without sonar depth areas
    outside: Option<Vec<u8>>,
}

impl Merge {
    pub fn new(sonar: &[(String, Vec<LFeature>)], rep: &mut Report) -> Result<Merge, PrepareError> {
        let feats: Vec<LFeature> = sonar
            .iter()
            .flat_map(|(_, fs)| fs.iter())
            .filter(|f| !f.parts.is_empty())
            .cloned()
            .collect();
        let g = Geos::new();
        let mut areas = Vec::new();
        for f in &feats {
            if f.cls == "DEPARE" && f.prim == Prim::Area {
                areas.extend(area_geom(&g, &f.parts).map_err(gerr)?);
            }
        }
        let outside = if areas.is_empty() {
            if !feats.is_empty() {
                rep.warn(
                    "sonar-without-depth-areas",
                    "the sonar data has no depth areas (DEPARE): its contours and soundings are \
                     added, the chart's own depths stay"
                        .into(),
                );
            }
            None
        } else {
            Some(without(&g, &areas).map_err(gerr)?)
        };
        Ok(Merge {
            rows: feats.iter().filter_map(|f| f.row).collect(),
            kept: HashSet::new(),
            feats,
            outside,
        })
    }

    fn note(&mut self, feats: &[LFeature]) {
        self.kept.extend(
            feats
                .iter()
                .filter(|f| is_depth(&f.cls))
                .filter_map(|f| f.row),
        );
    }

    /// The chart features with the depths inside the sonar coverage replaced.
    fn merged(&self, feats: &[&LFeature]) -> Result<Vec<LFeature>, PrepareError> {
        let mut out: Vec<LFeature> = Vec::with_capacity(feats.len());
        match &self.outside {
            None => out.extend(feats.iter().map(|f| (*f).clone())),
            Some(region) => {
                let depths: Vec<&LFeature> =
                    feats.iter().copied().filter(|f| is_depth(&f.cls)).collect();
                let mut cut = clip_all(&depths, region)?.into_iter();
                for f in feats {
                    if is_depth(&f.cls) {
                        out.extend(cut.next().unwrap_or_default());
                    } else {
                        out.push((*f).clone());
                    }
                }
            }
        }
        let Some(sb) = self.feats.iter().map(|f| bbox(&f.parts)).reduce(grow) else {
            return Ok(out);
        };
        let g = Geos::new();
        let mut land = Vec::new();
        for f in feats {
            if f.cls == "LNDARE" && f.prim == Prim::Area {
                let b = bbox(&f.parts);
                if b.0 <= sb.2 && b.2 >= sb.0 && b.1 <= sb.3 && b.3 >= sb.1 {
                    land.extend(area_geom(&g, &f.parts).map_err(gerr)?);
                }
            }
        }
        if land.is_empty() {
            out.extend(self.feats.iter().cloned());
        } else {
            let water = without(&g, &land).map_err(gerr)?;
            let refs: Vec<&LFeature> = self.feats.iter().collect();
            out.extend(clip_all(&refs, &water)?.into_iter().flatten());
        }
        Ok(out)
    }

    /// `run(plans, features)` -> (blocks, extent), with the sonar depths in the detailed tiles and
    /// the chart's own in the others.
    pub fn prepare(
        &mut self,
        plans: &[Plan],
        feats: &[&LFeature],
        mut run: impl FnMut(&[Plan], &[&LFeature]) -> Result<(Vec<Block>, BBox), PrepareError>,
    ) -> Result<(Vec<Block>, BBox), PrepareError> {
        let (fine, coarse): (Vec<Plan>, Vec<Plan>) = plans
            .iter()
            .cloned()
            .partition(|p| p.band.zmax <= SONAR_LEVEL);
        let mut blocks = Vec::new();
        let mut extent: Option<BBox> = None;
        if !fine.is_empty() {
            let fs = self.merged(feats)?;
            self.note(&fs);
            let refs: Vec<&LFeature> = fs.iter().collect();
            let (b, e) = run(&fine, &refs)?;
            blocks.extend(b);
            extent = Some(e);
        }
        if !coarse.is_empty() {
            for f in feats {
                self.note(std::slice::from_ref(*f));
            }
            let (b, e) = run(&coarse, feats)?;
            blocks.extend(b);
            extent = Some(extent.map_or(e, |x| grow(x, e)));
        }
        let extent = extent.ok_or_else(|| PrepareError("no tiles".into()))?;
        Ok((blocks, extent))
    }

    pub fn is_sonar(&self, row: usize) -> bool {
        self.rows.contains(&row)
    }

    fn has_sonar(&self, b: &Block) -> bool {
        rows_of(b).any(|r| self.is_sonar(r))
    }

    /// Which blocks of the files are written: those with sonar data, and every more detailed one
    /// (smaller `zmax`) that meets a block to write.
    pub fn blocks_to_write(&self, blocks: &[Block], files: &[&[usize]]) -> HashSet<usize> {
        let mut order: Vec<usize> = files.iter().flat_map(|f| f.iter().copied()).collect();
        order.sort_by_key(|&k| std::cmp::Reverse(blocks[k].plan.band.zmax));
        let mut keep = HashSet::new();
        let mut tiles: Vec<((i64, i64, i64, i64), i64)> = Vec::new();
        for k in order {
            let (b, z) = (blocks[k].plan.bbox, blocks[k].plan.band.zmax);
            let on_written = || {
                tiles
                    .iter()
                    .any(|(t, tz)| z < *tz && b.0 < t.2 && t.0 < b.2 && b.1 < t.3 && t.1 < b.3)
            };
            if self.has_sonar(&blocks[k]) || on_written() {
                keep.insert(k);
                tiles.push((b, z));
            }
        }
        keep
    }

    /// The rows of the features in no block of a written file, before the collapsed ones.
    pub fn account(
        &self,
        blocks: &[Block],
        written: &HashSet<usize>,
        feats: &[&LFeature],
        rep: &mut Report,
    ) {
        // row -> is it in a written file
        let mut seen: HashMap<usize, bool> = HashMap::new();
        for (k, b) in blocks.iter().enumerate() {
            for r in rows_of(b) {
                *seen.entry(r).or_default() |= written.contains(&k);
            }
        }
        for f in feats {
            let Some(r) = f.row else { continue };
            if rep.rows[r].status != Status::Written {
                continue;
            }
            match seen.get(&r) {
                Some(true) => {}
                Some(false) => rep.skip(
                    r,
                    "no-sonar-in-file",
                    "no sonar data in its tiles: they are not in the .nv3 files",
                ),
                None if is_depth(&f.cls) && !self.kept.contains(&r) => {
                    if self.is_sonar(r) {
                        rep.drop(r, "overlap", "sonar feature wholly over the chart's land");
                    } else {
                        rep.skip(r, "replaced-by-sonar", "inside the sonar coverage");
                    }
                }
                None => {}
            }
        }
    }
}

fn rows_of(b: &Block) -> impl Iterator<Item = usize> + '_ {
    b.layers
        .iter()
        .flat_map(|l| l.feats.iter())
        .filter_map(|&i| b.feats[i].row)
}

fn grow(a: BBox, b: BBox) -> BBox {
    (a.0.min(b.0), a.1.min(b.1), a.2.max(b.2), a.3.max(b.3))
}
