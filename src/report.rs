// SPDX-License-Identifier: AGPL-3.0-or-later
//! The conversion report: one row per input feature (written, dropped with a reason code, or
//! skipped by rule), the attributes that are not written with their values, and warnings.
//! input = written + dropped + skipped, nothing vanishes without a word.

use crate::feature::{Age, Pt, Value};

/// The closed list of reason codes.
pub const REASONS: &[&str] = &[
    "unknown-class",
    "primitive-not-written-yet",
    "no-geometry",
    "geometry-type",
    "degenerate-geometry",
    "collapsed-on-grid",
    "invalid-depth",
    "sounding-without-depth",
    "no-class",
    "overlap",
    "attribute-not-of-class",
    "attribute-not-written",
    "attribute-value-out-of-range",
    "newobj-placeholder",
    "collection-object",
    "name-only-area",
    "not-sonar-data",
    "replaced-by-sonar",
    "other-chart-shown",
    "no-variation-value",
    "no-sonar-in-file",
];

/// The state of a row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Pending,
    Written,
    Dropped,
    Skipped,
}

impl Status {
    pub fn name(self) -> Option<&'static str> {
        match self {
            Status::Pending => None,
            Status::Written => Some("written"),
            Status::Dropped => Some("dropped"),
            Status::Skipped => Some("skipped"),
        }
    }
}

/// One input feature.
#[derive(Clone, Debug)]
pub struct Row {
    /// the cell (file stem) the feature comes from
    pub source: String,
    pub index: usize,
    pub cls: String,
    pub status: Status,
    pub reason: Option<&'static str>,
    pub detail: String,
    /// the class an input alias was mapped to
    pub mapped: Option<String>,
    /// (acronym, reason) of the attributes not written, in input order
    pub attrs_not_written: Vec<(String, &'static str)>,
    /// their values (a later value of the same acronym replaces the earlier)
    pub attrs_not_written_detail: Vec<(String, Value)>,
    /// depths, dangers and marks ([`is_vital`]): the name, and the middle of the first part
    pub name: Option<String>,
    pub place: Option<Pt>,
}

impl Row {
    /// The place in degrees (lon, lat), five decimals.
    pub fn lonlat(&self) -> Option<(f64, f64)> {
        let (x, y) = self.place?;
        let (lon, lat) = crate::world::world_to_lonlat(x as f64, y as f64);
        let lon = match lon {
            l if l > 180.0 => l - 360.0,
            l if l < -180.0 => l + 360.0,
            l => l,
        };
        let short = |v: f64| format!("{v:.5}").parse().unwrap_or(v);
        Some((short(lon), short(lat)))
    }

    /// `54.33012, 10.15000` (latitude first, as map programs take it), or `position unknown`.
    pub fn position(&self) -> String {
        self.lonlat().map_or_else(
            || "position unknown".into(),
            |(lon, lat)| format!("{lat:.5}, {lon:.5}"),
        )
    }
}

/// The classes whose loss can put a boat aground: depths, dangers and the marks that warn of them.
pub fn is_vital(cls: &str) -> bool {
    matches!(
        cls,
        "DEPARE"
            | "DRGARE"
            | "SOUNDG"
            | "WRECKS"
            | "UWTROC"
            | "OBSTRN"
            | "LIGHTS"
            | "LITFLT"
            | "LITVES"
    ) || cls.starts_with("BOY")
        || cls.starts_with("BCN")
}

/// The middle of the bounding box of a part.
pub fn middle(part: &[Pt]) -> Option<Pt> {
    let mid = |v: &dyn Fn(&Pt) -> i64| {
        let (a, b) = (part.iter().map(v).min()?, part.iter().map(v).max()?);
        Some((a + b).div_euclid(2))
    };
    Some((mid(&|p| p.0)?, mid(&|p| p.1)?))
}

/// One warning.
#[derive(Clone, Debug)]
pub struct Warning {
    pub kind: String,
    pub detail: String,
}

/// The report of one conversion.
#[derive(Clone, Debug, Default)]
pub struct Report {
    /// the input as given (the report's "source")
    pub source: String,
    /// the input cells and how old they are
    pub chart_data: Vec<(String, Age)>,
    pub rows: Vec<Row>,
    pub warnings: Vec<Warning>,
}

/// The warning kind of an input error the user chose to ignore (exit code 2).
pub const INPUT_ERROR: &str = "input-error";
/// The warning kind of depths that are not in the chart because their value cannot be right (exit
/// code 2): of a danger that is there without its depth, of some soundings of a group.
pub const UNUSABLE_DEPTH: &str = "unusable-depth";
/// The warning kind of cells left out because their producer withdrew them.
pub const WITHDRAWN: &str = "cell-withdrawn";
/// The warning kind of an input in which even the newest cell is old.
pub const OLD_CHARTS: &str = "old-chart-data";

fn check(reason: &'static str) -> &'static str {
    assert!(REASONS.contains(&reason), "unknown reason code {reason:?}");
    reason
}

impl Report {
    /// A new pending row; returns its number.
    pub fn row(&mut self, index: usize, cls: &str, source: &str) -> usize {
        self.rows.push(Row {
            source: source.to_string(),
            index,
            cls: cls.to_string(),
            status: Status::Pending,
            reason: None,
            detail: String::new(),
            mapped: None,
            attrs_not_written: Vec::new(),
            attrs_not_written_detail: Vec::new(),
            name: None,
            place: None,
        });
        self.rows.len() - 1
    }

    pub fn drop(&mut self, row: usize, reason: &'static str, detail: &str) {
        let r = &mut self.rows[row];
        r.status = Status::Dropped;
        r.reason = Some(check(reason));
        r.detail = detail.to_string();
    }

    /// For the message that nothing is left: `: all 3 feature(s) were left out (no-class 2, overlap 1)`.
    pub fn why_nothing(&self) -> String {
        let mut n: std::collections::BTreeMap<&str, usize> = Default::default();
        for r in self.rows.iter().filter_map(|r| r.reason) {
            *n.entry(r).or_default() += 1;
        }
        if n.is_empty() {
            return String::new();
        }
        let why: Vec<String> = n.iter().map(|(r, k)| format!("{r} {k}")).collect();
        let all = self.rows.len();
        format!(": all {all} feature(s) were left out ({})", why.join(", "))
    }

    /// `64 cell(s); oldest A, issued 2022-12-16; newest B, issued ...`, for the head of the report.
    pub fn age_text(&self) -> Option<String> {
        if self.chart_data.is_empty() {
            return None;
        }
        let dated = || self.chart_data.iter().filter(|(_, a)| a.day().is_some());
        let n = dated().count();
        let mut out = format!("{} input cell(s)", self.chart_data.len());
        if n == 0 {
            return Some(out + ", date unknown");
        }
        let one = |(name, a): &(String, Age)| {
            let mut t = format!("{name}, issued {}", a.issued.as_deref().unwrap_or("?"));
            if let (Some(u), Some(d)) = (a.update, &a.updated) {
                t += &format!(", update {u} of {d}");
            }
            t
        };
        let oldest = dated().min_by_key(|(name, a)| (a.day(), name));
        let newest = dated().min_by_key(|(name, a)| (std::cmp::Reverse(a.day()), name));
        for (what, c) in [("oldest", oldest), ("newest", newest)] {
            if let Some(c) = c {
                out += &format!("; {what}: {}", one(c));
            }
        }
        if n < self.chart_data.len() {
            out += &format!("; {} of unknown date", self.chart_data.len() - n);
        }
        Some(out)
    }

    /// Warns when even the newest cell was issued or updated more than a year before `date`
    /// (`YYYYMMDDHHMMSS`).  One old cell says little: a cell without changes keeps its date.
    pub fn check_age(&mut self, date: &str) {
        let days: Vec<&str> = self
            .chart_data
            .iter()
            .filter_map(|(_, a)| a.day())
            .collect();
        let Some(&newest) = days.iter().max() else {
            return;
        };
        let over = crate::clock::year_after(&newest.replace('-', "")).replace('-', "");
        if over.as_str() >= &date[..8] {
            return;
        }
        let text = if days.len() > 1 && days.iter().all(|d| *d == newest) {
            format!(
                "all {} cells with a date are of {newest}: the chart data is out of date, or its producer \
                 does not keep the dates; look when it was published",
                days.len()
            )
        } else {
            format!(
                "the chart data may be out of date: its newest cell is of {newest}, more than a year \
                 before the chart date; look for a newer edition"
            )
        };
        self.warn(OLD_CHARTS, text);
    }

    /// The dropped depths, dangers and marks.
    pub fn lost(&self) -> impl Iterator<Item = &Row> {
        self.rows
            .iter()
            .filter(|r| r.status == Status::Dropped && is_vital(&r.cls))
    }

    /// Not a loss: skipped by rule (NEWOBJ placeholders, collection objects).
    pub fn skip(&mut self, row: usize, reason: &'static str, detail: &str) {
        let r = &mut self.rows[row];
        r.status = Status::Skipped;
        r.reason = Some(check(reason));
        r.detail = detail.to_string();
    }

    pub fn written(
        &mut self,
        row: usize,
        not_written: Vec<(String, &'static str)>,
        detail: Vec<(String, Value)>,
    ) {
        let r = &mut self.rows[row];
        r.status = Status::Written;
        r.attrs_not_written = not_written;
        if !detail.is_empty() {
            r.attrs_not_written_detail = detail;
        }
    }

    pub fn warn(&mut self, kind: &str, detail: String) {
        self.warnings.push(Warning {
            kind: kind.to_string(),
            detail,
        });
    }
}

/// Report events of work done apart from the report (a worker thread), applied to it later in
/// a fixed order: the report then reads as if the work had been done in that order.
#[derive(Debug, Default)]
pub struct Log {
    events: Vec<Event>,
}

#[derive(Debug)]
enum Event {
    Drop(usize, &'static str, String),
    Warn(String, String),
}

impl Log {
    pub fn drop(&mut self, row: usize, reason: &'static str, detail: &str) {
        self.events
            .push(Event::Drop(row, check(reason), detail.to_string()));
    }

    pub fn warn(&mut self, kind: &str, detail: String) {
        self.events.push(Event::Warn(kind.to_string(), detail));
    }

    pub fn apply(self, rep: &mut Report) {
        for e in self.events {
            match e {
                Event::Drop(row, reason, detail) => rep.drop(row, reason, &detail),
                Event::Warn(kind, detail) => rep.warn(&kind, detail),
            }
        }
    }
}

/// Set `key` in an ordered map: a known key keeps its place.
pub fn set(map: &mut Vec<(String, Value)>, key: &str, v: Value) {
    match map.iter_mut().find(|(k, _)| k == key) {
        Some(slot) => slot.1 = v,
        None => map.push((key.to_string(), v)),
    }
}

/// Counts of one class or of the whole report.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Count {
    pub input: usize,
    pub written: usize,
    pub dropped: usize,
    pub skipped: usize,
}

impl Count {
    fn add(&mut self, s: Status) {
        self.input += 1;
        match s {
            Status::Written => self.written += 1,
            Status::Dropped => self.dropped += 1,
            Status::Skipped => self.skipped += 1,
            Status::Pending => {}
        }
    }

    /// Rows neither written, dropped nor skipped.
    pub fn pending(&self) -> usize {
        self.input - self.written - self.dropped - self.skipped
    }

    fn value(&self, pending: bool) -> Value {
        let mut m = vec![
            ("input".to_string(), Value::Int(self.input as i128)),
            ("written".to_string(), Value::Int(self.written as i128)),
            ("dropped".to_string(), Value::Int(self.dropped as i128)),
            ("skipped".to_string(), Value::Int(self.skipped as i128)),
        ];
        if pending {
            m.push(("pending".to_string(), Value::Int(self.pending() as i128)));
        }
        Value::Map(m)
    }
}

/// The totals: all rows, and per class in the order the classes first occur.
#[derive(Clone, Debug, Default)]
pub struct Totals {
    pub all: Count,
    pub by_class: Vec<(String, Count)>,
}

/// The user hint when seabed areas are written: some plotters draw them as an opaque pattern
/// that hides the depth shading below.
pub const SEABED_HINT: &str = "this card carries seabed (SBDARE) areas: a plotter that draws \
    seabed areas as an opaque pattern hides the depth shading below them; switch its coloured \
    seabed option off to see the depth shading";

fn s(v: &str) -> Value {
    Value::Str(v.to_string())
}

fn int(v: usize) -> Value {
    Value::Int(v as i128)
}

fn opt(v: Option<&str>) -> Value {
    v.map_or(Value::Null, s)
}

impl Report {
    pub fn totals(&self) -> Totals {
        let mut t = Totals::default();
        for r in &self.rows {
            t.all.add(r.status);
            match t.by_class.iter_mut().find(|(c, _)| *c == r.cls) {
                Some((_, c)) => c.add(r.status),
                None => {
                    let mut c = Count::default();
                    c.add(r.status);
                    t.by_class.push((r.cls.clone(), c));
                }
            }
        }
        t
    }

    fn row_value(r: &Row) -> Value {
        let mut m = vec![
            ("source".to_string(), s(&r.source)),
            ("index".to_string(), int(r.index)),
            ("cls".to_string(), s(&r.cls)),
            ("status".to_string(), opt(r.status.name())),
            ("reason".to_string(), opt(r.reason)),
            ("detail".to_string(), s(&r.detail)),
            (
                "attrs_not_written".to_string(),
                Value::List(
                    r.attrs_not_written
                        .iter()
                        .map(|(a, why)| Value::List(vec![s(a), s(why)]))
                        .collect(),
                ),
            ),
            (
                "attrs_not_written_detail".to_string(),
                Value::Map(r.attrs_not_written_detail.clone()),
            ),
        ];
        if let Some(c) = &r.mapped {
            m.push(("mapped".to_string(), s(c)));
        }
        Value::Map(m)
    }

    fn lost_value(r: &Row) -> Value {
        Value::Map(vec![
            ("source".to_string(), s(&r.source)),
            ("index".to_string(), int(r.index)),
            ("cls".to_string(), s(&r.cls)),
            ("reason".to_string(), opt(r.reason)),
            ("name".to_string(), opt(r.name.as_deref())),
            (
                "position".to_string(),
                r.lonlat().map_or(Value::Null, |(lon, lat)| {
                    Value::List(vec![Value::Float(lon), Value::Float(lat)])
                }),
            ),
        ])
    }

    /// The preserved values of attributes no class has a slot for: acronym -> values (at most
    /// `cap` each), acronyms in the order they first occur.
    fn no_slot_values(&self, cap: usize) -> Value {
        let mut agg: Vec<(String, Value)> = Vec::new();
        for r in &self.rows {
            for (acr, why) in &r.attrs_not_written {
                if *why != "no-nav-slot" {
                    continue;
                }
                let v = r.attrs_not_written_detail.iter().find(|(k, _)| k == acr);
                let Some((_, v)) = v else { continue };
                if *v == Value::Null {
                    continue;
                }
                let at = match agg.iter().position(|(k, _)| k == acr) {
                    Some(at) => at,
                    None => {
                        agg.push((acr.clone(), Value::List(Vec::new())));
                        agg.len() - 1
                    }
                };
                if let Value::List(l) = &mut agg[at].1 {
                    if l.len() < cap {
                        l.push(v.clone());
                    }
                }
            }
        }
        Value::Map(agg)
    }

    /// The report JSON as a value tree, keys in the order of the files: what was converted,
    /// dropped, skipped, mapped and not written, warnings and hints.  `head` = the tool, version
    /// and date entries that start it.
    pub fn to_value(&self, head: Vec<(String, Value)>) -> Value {
        let t = self.totals();
        let rows_with = |st: Status| {
            Value::List(
                self.rows
                    .iter()
                    .filter(|r| r.status == st)
                    .map(Self::row_value)
                    .collect(),
            )
        };
        let mut mappings: Vec<String> = self
            .rows
            .iter()
            .filter_map(|r| r.mapped.as_ref().map(|m| format!("{} -> {}", r.cls, m)))
            .collect();
        mappings.sort();
        mappings.dedup();
        let mut not_written: Vec<&str> = self
            .rows
            .iter()
            .flat_map(|r| r.attrs_not_written.iter().map(|(a, _)| a.as_str()))
            .collect();
        not_written.sort_unstable();
        not_written.dedup();
        let detail = self
            .rows
            .iter()
            .filter(|r| !r.attrs_not_written_detail.is_empty())
            .map(|r| {
                Value::Map(vec![
                    ("source".to_string(), s(&r.source)),
                    ("index".to_string(), int(r.index)),
                    ("cls".to_string(), s(&r.cls)),
                    (
                        "attrs".to_string(),
                        Value::Map(r.attrs_not_written_detail.clone()),
                    ),
                ])
            })
            .collect();
        let seabed = t
            .by_class
            .iter()
            .any(|(c, n)| c == "SBDARE" && n.written > 0);
        let mut m = head;
        m.extend([
            ("source".to_string(), s(&self.source)),
            (
                "chart_data".to_string(),
                Value::List(
                    self.chart_data
                        .iter()
                        .map(|(name, a)| {
                            Value::Map(vec![
                                ("name".to_string(), s(name)),
                                ("issued".to_string(), opt(a.issued.as_deref())),
                                ("update".to_string(), a.update.map_or(Value::Null, int)),
                                ("updated".to_string(), opt(a.updated.as_deref())),
                            ])
                        })
                        .collect(),
                ),
            ),
            ("totals".to_string(), t.all.value(true)),
            (
                "by_class".to_string(),
                Value::Map(
                    t.by_class
                        .iter()
                        .map(|(c, n)| (c.clone(), n.value(false)))
                        .collect(),
                ),
            ),
            (
                "lost_depths_and_dangers".to_string(),
                Value::List(self.lost().map(Self::lost_value).collect()),
            ),
            ("drops".to_string(), rows_with(Status::Dropped)),
            ("skipped".to_string(), rows_with(Status::Skipped)),
            (
                "class_mappings".to_string(),
                Value::List(mappings.iter().map(|m| s(m)).collect()),
            ),
            (
                "attrs_not_written".to_string(),
                Value::List(not_written.iter().map(|a| s(a)).collect()),
            ),
            ("attr_not_written_detail".to_string(), Value::List(detail)),
            ("attrs_no_slot".to_string(), self.no_slot_values(200)),
            (
                "warnings".to_string(),
                Value::List(
                    self.warnings
                        .iter()
                        .map(|w| {
                            Value::Map(vec![
                                ("kind".to_string(), s(&w.kind)),
                                ("detail".to_string(), s(&w.detail)),
                            ])
                        })
                        .collect(),
                ),
            ),
            ("extra".to_string(), Value::Map(Vec::new())),
            (
                "plotter_hints".to_string(),
                Value::List(if seabed {
                    vec![s(SEABED_HINT)]
                } else {
                    Vec::new()
                }),
            ),
        ]);
        Value::Map(m)
    }
}

impl Report {
    /// Every row written, dropped or skipped: input = written + dropped + skipped.
    pub fn check(&self) -> Result<Totals, String> {
        let t = self.totals();
        match t.all.pending() {
            0 => Ok(t),
            n => Err(format!(
                "accounting incomplete: {n} row(s) neither written, dropped nor skipped"
            )),
        }
    }

    /// The exit code of a conversion that wrote its output: 0 when nothing was dropped, 2 when
    /// the report names dropped features.  Skipped rows are no loss.
    pub fn exit_code(&self) -> u8 {
        let loss = [INPUT_ERROR, UNUSABLE_DEPTH];
        if self
            .warnings
            .iter()
            .any(|w| loss.contains(&w.kind.as_str()))
        {
            return 2;
        }
        if self.totals().all.dropped == 0 {
            0
        } else {
            2
        }
    }

    /// The report as text: `tool` and `date` head it, then the class table, the class
    /// mappings, the dropped and skipped features, the attributes not written with (up to 60
    /// of) their values, the warnings, the plotter hints and the accounting line.
    pub fn to_text(&self, tool: &str, date: &str) -> String {
        fn name(source: &str) -> &str {
            std::path::Path::new(source)
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("")
        }
        let t = self.totals();
        let mut l: Vec<String> = vec![
            format!("conversion report -- {tool} {}, {date}", crate::VERSION),
            format!("source: {}", self.source),
        ];
        l.extend(self.age_text().map(|t| format!("chart data: {t}")));
        l.push(String::new());
        let lost: Vec<&Row> = self.lost().collect();
        if !lost.is_empty() {
            l.push(format!(
                "NOT IN THE CHART: {} depth(s), danger(s) or mark(s) (input index, class, reason, \
                 latitude and longitude, name):",
                lost.len()
            ));
            for r in lost {
                let line = format!(
                    "  {:<24} #{:<6} {:<12} {:<26} {:<22} {}",
                    name(&r.source),
                    r.index,
                    r.cls,
                    r.reason.unwrap_or(""),
                    r.position(),
                    r.name.as_deref().unwrap_or("")
                );
                l.push(line.trim_end().to_string());
            }
            l.push(String::new());
        }
        l.push(format!(
            "{:<12} {:>8} {:>8} {:>8} {:>8}",
            "class", "input", "written", "dropped", "skipped"
        ));
        let mut classes: Vec<&(String, Count)> = t.by_class.iter().collect();
        classes.sort_by(|a, b| a.0.cmp(&b.0));
        for (c, n) in classes
            .iter()
            .map(|x| (&x.0, &x.1))
            .chain([(&"TOTAL".to_string(), &t.all)])
        {
            l.push(format!(
                "{c:<12} {:>8} {:>8} {:>8} {:>8}",
                n.input, n.written, n.dropped, n.skipped
            ));
        }
        l.push(String::new());
        let mut mapped: std::collections::BTreeMap<(&str, &str), usize> = Default::default();
        for r in &self.rows {
            if let Some(m) = &r.mapped {
                *mapped.entry((r.cls.as_str(), m.as_str())).or_default() += 1;
            }
        }
        if !mapped.is_empty() {
            l.push("class mappings applied (input class -> chart class):".into());
            for ((from, to), n) in &mapped {
                l.push(format!("  {from:<12} -> {to:<10} ({n} feature(s))"));
            }
            l.push(String::new());
        }
        let rows = |st: Status| self.rows.iter().filter(move |r| r.status == st);
        if rows(Status::Dropped).next().is_some() {
            l.push("dropped features (input index, class, reason, detail):".into());
            for r in rows(Status::Dropped) {
                l.push(format!(
                    "  {:<24} #{:<6} {:<12} {:<26} {}",
                    name(&r.source),
                    r.index,
                    r.cls,
                    r.reason.unwrap_or(""),
                    r.detail
                ));
            }
            l.push(String::new());
        }
        if rows(Status::Skipped).next().is_some() {
            l.push("skipped (not losses; input index, class, reason):".into());
            for r in rows(Status::Skipped) {
                l.push(format!(
                    "  {:<24} #{:<6} {:<12} {}",
                    name(&r.source),
                    r.index,
                    r.cls,
                    r.reason.unwrap_or("")
                ));
            }
            l.push(String::new());
        }
        let mut not_written: std::collections::BTreeMap<(&str, &str), usize> = Default::default();
        for r in &self.rows {
            for (a, why) in &r.attrs_not_written {
                *not_written.entry((a.as_str(), why)).or_default() += 1;
            }
        }
        if !not_written.is_empty() {
            l.push(
                "attributes of written features that are not written (reason: \
                 attribute-not-written / attribute-not-of-class / no-nav-slot = no chart class \
                 has a slot for it):"
                    .into(),
            );
            for ((a, why), n) in &not_written {
                l.push(format!("  {a:<12} {why:<26} {n} feature(s)"));
            }
            l.push(String::new());
        }
        let detail: Vec<&Row> = self
            .rows
            .iter()
            .filter(|r| !r.attrs_not_written_detail.is_empty())
            .collect();
        if !detail.is_empty() {
            l.push(
                "attribute VALUES preserved only in this report (not written to the cell; full \
                 list in report.jsn: attr_not_written_detail / attrs_no_slot):"
                    .into(),
            );
            let all: usize = detail
                .iter()
                .map(|r| r.attrs_not_written_detail.len())
                .sum();
            let mut shown = 0;
            'rows: for r in &detail {
                let mut vals: Vec<&(String, Value)> = r.attrs_not_written_detail.iter().collect();
                vals.sort_by(|a, b| a.0.cmp(&b.0));
                for (acr, v) in vals {
                    if shown >= 60 {
                        break 'rows;
                    }
                    l.push(format!(
                        "  {:<24} #{:<6} {:<12} {:<12} = {}",
                        name(&r.source),
                        r.index,
                        r.cls,
                        acr,
                        crate::pyfmt::py_str(v)
                    ));
                    shown += 1;
                }
            }
            if shown >= 60 {
                l.push(format!("  ... ({} more in report.jsn)", all - shown));
            }
            l.push(String::new());
        }
        for w in &self.warnings {
            l.push(format!("warning [{}]: {}", w.kind, w.detail));
        }
        if !self.warnings.is_empty() {
            l.push(String::new());
        }
        if t.by_class
            .iter()
            .any(|(c, n)| c == "SBDARE" && n.written > 0)
        {
            l.push(format!("plotter hint: {SEABED_HINT}"));
            l.push(String::new());
        }
        l.push(format!(
            "input = written + dropped + skipped: {} = {} + {} + {}  -- accounting ok",
            t.all.input, t.all.written, t.all.dropped, t.all.skipped
        ));
        let mut out = l.join("\n");
        out.push('\n');
        out
    }
}

/// `YYYY-MM-DDTHH:MM:SSZ` of a time in seconds since 1970 (UTC; the proleptic Gregorian
/// calendar, days to dates after H. Hinnant's `civil_from_days`).
pub fn utc_stamp(secs: u64) -> String {
    let days = (secs / 86400) as i64;
    let rem = secs % 86400;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        rem / 3600,
        rem / 60 % 60,
        rem % 60
    )
}

/// `YYYY-MM-DDTHH:MM:SSZ` of a checked `YYYYMMDDHHMMSS` date (the report date of a
/// conversion is its chart date).
pub fn date_stamp(d: &str) -> String {
    format!(
        "{}-{}-{}T{}:{}:{}Z",
        &d[0..4],
        &d[4..6],
        &d[6..8],
        &d[8..10],
        &d[10..12],
        &d[12..14]
    )
}

/// The time now as `YYYY-MM-DDTHH:MM:SSZ`.
pub fn now_stamp() -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    utc_stamp(now)
}

/// The head of a report file written at `date`.
pub fn head_at(date: &str) -> Vec<(String, Value)> {
    vec![
        ("tool".to_string(), s("enc2nvx")),
        ("version".to_string(), s(crate::VERSION)),
        ("date".to_string(), s(date)),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stamps() {
        assert_eq!(utc_stamp(0), "1970-01-01T00:00:00Z");
        assert_eq!(utc_stamp(951_782_400), "2000-02-29T00:00:00Z");
        assert_eq!(utc_stamp(1_798_761_599), "2026-12-31T23:59:59Z");
    }

    #[test]
    fn text_form() {
        let mut r = Report {
            source: "dir/in.geojson".into(),
            ..Default::default()
        };
        let a = r.row(0, "DEPARE", "dir/in");
        let b = r.row(1, "LNDARE", "dir/in");
        r.drop(a, "invalid-depth", "missing DRVAL1+DRVAL2");
        r.rows[a].name = Some("Bay".into());
        r.rows[a].place = Some(crate::world::lonlat_to_world(181.0, 54.0));
        let detail: Vec<(String, Value)> = (0..61)
            .map(|k| (format!("A{k:02}"), Value::Float(1.5)))
            .collect();
        r.written(b, Vec::new(), detail);
        let t = r.to_text("enc2nvx", "2026-12-21T00:00:00Z");
        let l: Vec<&str> = t.lines().collect();
        assert_eq!(l[1], "source: dir/in.geojson");
        assert!(l[3].starts_with("NOT IN THE CHART: 1 "));
        assert!(l[4].ends_with(" invalid-depth              54.00000, -179.00000   Bay"));
        assert_eq!(l[6], "class           input  written  dropped  skipped");
        assert_eq!(l[9], "TOTAL               2        1        1        0");
        assert!(t.contains(
            "\n  in                       #0      DEPARE       invalid-depth              \
             missing DRVAL1+DRVAL2\n"
        ));
        assert!(
            t.contains("\n  in                       #1      LNDARE       A59          = 1.5\n")
        );
        assert!(!t.contains(" A60 "));
        assert!(t.contains("\n  ... (1 more in report.jsn)\n"));
        assert!(t.ends_with("2 = 1 + 1 + 0  -- accounting ok\n"));
        assert_eq!(r.exit_code(), 2);
    }

    #[test]
    fn age_of_the_charts() {
        let mut r = Report::default();
        assert_eq!(r.age_text(), None);
        r.chart_data.push(("G".into(), Age::default()));
        r.check_age("20260101000000");
        assert_eq!(r.age_text().unwrap(), "1 input cell(s), date unknown");
        assert!(r.warnings.is_empty());
        r.chart_data
            .push(("B".into(), Age::new(b"20200229", 0, b"20200229")));
        r.chart_data
            .push(("A".into(), Age::new(b"20190101", 3, b"20250101")));
        // a year to the day is not old, a day more is
        r.check_age("20260101000000");
        assert!(r.warnings.is_empty());
        r.check_age("20260102000000");
        assert_eq!(r.warnings[0].kind, OLD_CHARTS);
        assert_eq!(r.exit_code(), 0);
        assert_eq!(
            r.age_text().unwrap(),
            "3 input cell(s); oldest: B, issued 2020-02-29; newest: A, issued 2019-01-01, \
             update 3 of 2025-01-01; 1 of unknown date"
        );
        // the same old day everywhere
        r.chart_data[1].1 = r.chart_data[2].1.clone();
        r.check_age("20270101000000");
        assert!(r.warnings[1]
            .detail
            .starts_with("all 2 cells with a date are of 2025-01-01:"));
        // no dates
        for bad in ["", "20250229", "2025-1-1", "        "] {
            assert_eq!(Age::new(bad.as_bytes(), 0, b"").day(), None, "{bad:?}");
        }
    }

    #[test]
    fn totals_and_pending() {
        let mut r = Report::default();
        let a = r.row(0, "DEPARE", "c");
        let b = r.row(1, "LNDARE", "c");
        r.row(2, "DEPARE", "c");
        r.drop(a, "invalid-depth", "x");
        r.written(b, Vec::new(), Vec::new());
        let t = r.totals();
        assert_eq!(
            (t.all.input, t.all.written, t.all.dropped, t.all.pending()),
            (3, 1, 1, 1)
        );
        assert_eq!(t.by_class[0].0, "DEPARE");
        assert_eq!(t.by_class[0].1.dropped, 1);
    }
}
