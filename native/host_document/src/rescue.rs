// SPDX-License-Identifier: GPL-3.0-or-later
//! Rescue3dmFile (#2019): a sound `.3dm` archive of what can still be read in a damaged
//! one. `narwhal_pure_core::rescue_3dm` finds the records whose chunks fit together;
//! openNURBS reads each object record of them and says whether its checksums are right and
//! its geometry is valid. The others are left out; nothing is repaired.
use crate::{ffi, Error, Id, Result};
use narwhal_pure_core::audit_3dm::TableKind;
use narwhal_pure_core::rescue_3dm::{salvage, Salvage, Stand};
use std::collections::HashSet;

/// The archive version openNURBS writes here; only its files can do without the record of the
/// version that wrote them.
const ARCHIVE_VERSION: u32 = 80;

/// What openNURBS says of one object record (`nhd_check_objects`).
const WHY: [&str; 4] = [
    "wrong checksum",
    "cannot be read",
    "unknown kind of object",
    "not valid",
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rescued {
    /// The new archive.
    pub archive: Vec<u8>,
    /// The object records in it.
    pub objects: usize,
    /// How many were left out, by reason.
    pub skipped: Vec<(&'static str, usize)>,
    /// More may be lost than `skipped` says.
    pub at_least: bool,
    /// The file ends too early.
    pub cut_off: bool,
    /// Tables that are not complete in the archive, by name.
    pub tables: Vec<&'static str>,
    /// The objects in it whose own layer could not be read.
    pub no_layer: HashSet<Id>,
    /// The model's units were read.
    pub units: bool,
}

/// The records of the tables that openNURBS opens the archive with.
struct Tables<'a> {
    salvage: &'a Salvage,
    bytes: &'a [u8],
    stand: Stand<'a>,
    kept: HashSet<(usize, usize)>,
}

impl Tables<'_> {
    fn opens(&self, more: &[(usize, usize)]) -> Result<bool> {
        let (archive, _) = self.salvage.archive(
            self.bytes,
            |t, r| self.kept.contains(&(t, r)) || more.contains(&(t, r)),
            |_| false,
            self.stand,
        );
        ffi::archive_opens(&archive)
    }

    /// Keeps `records`, without the ones that stop openNURBS.
    fn add(&mut self, records: &[(usize, usize)]) -> Result<()> {
        if records.is_empty() {
            return Ok(());
        }
        if self.opens(records)? {
            self.kept.extend(records);
        } else if records.len() > 1 {
            let (a, b) = records.split_at(records.len() / 2);
            self.add(a)?;
            self.add(b)?;
        }
        Ok(())
    }
}

/// What can be read of `bytes`, which may be no object at all. Refused when it is no `.3dm`
/// file, or nothing in it can be read.
pub fn rescue_3dm(bytes: &[u8]) -> Result<Rescued> {
    let s = salvage(bytes).map_err(Error::new)?;
    if !s.writer && s.version != ARCHIVE_VERSION {
        return Err(Error::new(
            "the record of the version that wrote it is damaged, and nothing can be read without it",
        ));
    }
    let of = |(t, (_, n)): (usize, (TableKind, usize))| (0..n).map(move |r| (t, r));
    let every: Vec<Vec<(usize, usize)>> = (s.tables().into_iter().enumerate())
        .map(|t| of(t).collect())
        .collect();
    let mut tables = Tables {
        salvage: &s,
        bytes,
        stand: Stand {
            writer: u32::try_from(ffi::opennurbs_version()?).ok(),
            layer: None,
        },
        kept: HashSet::new(),
    };
    tables.add(&every.concat())?;
    if tables.kept.is_empty() {
        for records in &every {
            tables.add(records)?;
        }
        if !tables.opens(&[])? {
            return Err(Error::new("its header cannot be read"));
        }
    }
    let (kept, mut stand) = (tables.kept, tables.stand);
    let listed = s.tables();
    let is_layer = |t: usize| listed.get(t).is_some_and(|t| t.0 == TableKind::Layer);
    let layers = kept.iter().any(|(t, _)| is_layer(*t));
    let donor = if layers {
        Vec::new()
    } else {
        ffi::layer_archive(i32::try_from(s.version).unwrap_or_default(), "Default")?
    };
    if !layers {
        let found = salvage(&donor).map_err(Error::new)?;
        let record = found.first_record(TableKind::Layer);
        stand.layer = record.and_then(|r| donor.get(r));
    }
    let archive = |object: &dyn Fn(usize) -> bool| {
        s.archive(bytes, |t, r| kept.contains(&(t, r)), object, stand)
    };
    let (all, starts) = archive(&|_| true);
    let starts: Vec<u64> = starts.into_iter().map(|p| p as u64).collect();
    let checked = ffi::check_objects(&all, &starts)?;
    let (checked, rest) = checked.as_chunks::<18>();
    if checked.len() != starts.len() || !rest.is_empty() {
        return Err(Error::new("the object check came back incomplete"));
    }
    drop(all);
    let mut verdicts = Vec::new();
    let mut no_layer = HashSet::new();
    for [verdict, lost, id @ ..] in checked {
        verdicts.push(*verdict);
        if *verdict == 0 && (*lost != 0 || !layers) {
            no_layer.insert(Id(*id));
        }
    }
    let mut skipped = vec![("damaged record", s.skipped)];
    for (i, why) in WHY.iter().enumerate() {
        let n = verdicts.iter().filter(|v| usize::from(**v) == i + 1);
        skipped.push((why, n.count()));
    }
    skipped.retain(|(_, n)| *n > 0);
    let (archive, starts) = archive(&|i| verdicts.get(i) == Some(&0));
    let mut damaged = s.damaged.clone();
    for (i, (kind, n)) in s.tables().into_iter().enumerate() {
        let whole = (0..n).all(|r| kept.contains(&(i, r)));
        if !whole && !damaged.contains(&kind) {
            damaged.push(kind);
        }
    }
    Ok(Rescued {
        archive,
        objects: starts.len(),
        skipped,
        at_least: s.at_least,
        cut_off: s.cut_off,
        no_layer,
        units: s.units,
        tables: damaged.into_iter().map(TableKind::name).collect(),
    })
}
