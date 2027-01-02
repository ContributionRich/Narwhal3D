//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! What is still whole in a damaged `.3dm` archive (#2019), and a new archive of it.
//!
//! [`salvage`] walks the tables as `audit_3dm` does and notes every record whose chunks fit
//! together. Where the walk meets something that is no record it looks for the next whole
//! object record, or the next whole table. [`Salvage::archive`] copies the noted records,
//! byte for byte, into a new archive. Whether a record's content is right (checksums inside
//! a class, valid geometry) is for the reader of that archive to say.

use crate::audit_3dm::{
    audit_3dm_bytes_with_options, read_chunk, read_u32_le, scan_object_record,
    scan_opennurbs_class, verify_chunk_crc, Audit3dmReport, AuditOptions, Chunk, TableKind,
    MAX_TABLE_RECORDS, TCODE_COMMENTBLOCK, TCODE_ENDOFFILE, TCODE_ENDOFTABLE,
    TCODE_HISTORYRECORD_TABLE, TCODE_LAYER_TABLE, TCODE_OBJECT_RECORD, TCODE_OBJECT_TABLE,
    TCODE_OPENNURBS_CLASS, TCODE_PROPERTIES_OPENNURBS_VERSION, TCODE_PROPERTIES_TABLE,
    TCODE_SETTINGS_TABLE, TCODE_SETTINGS_UNITSANDTOLS,
};
use std::ops::Range;

const HEADER: usize = 32;

/// A table that holds no objects: the records of it that are whole.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SalvagedTable {
    pub kind: TableKind,
    tcode: u32,
    records: Vec<Range<usize>>,
}

/// What of a file can be copied, as places in the file.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Salvage {
    length_size: usize,
    /// The archive version in the header (80: version 8 files).
    pub version: u32,
    /// The comment chunk every file starts with.
    comment: Option<Range<usize>>,
    /// The record of the openNURBS version that wrote the file is there. Nothing can be read
    /// without it.
    pub writer: bool,
    /// The tables before (`.0 == false`) and after the objects.
    tables: Vec<(bool, SalvagedTable)>,
    pub objects: Vec<Range<usize>>,
    /// Object records that are not whole.
    pub skipped: usize,
    /// More objects may be lost than `skipped` says: a stretch of the file is unreadable.
    pub at_least: bool,
    /// The file ends before its end mark.
    pub cut_off: bool,
    /// Tables of which something is missing (never the object table).
    pub damaged: Vec<TableKind>,
    /// The record of the model's units is there and its checksum is right.
    pub units: bool,
}

/// What [`Salvage::archive`] adds for what is lost.
#[derive(Clone, Copy, Debug, Default)]
pub struct Stand<'a> {
    /// The openNURBS version to name when the file's own record of it is lost.
    pub writer: Option<u32>,
    /// A layer record for when no layer is kept.
    pub layer: Option<&'a [u8]>,
}

struct Walk<'a> {
    bytes: &'a [u8],
    out: Salvage,
}

fn blank_report(bytes: &[u8]) -> Audit3dmReport {
    Audit3dmReport {
        archive_version: None,
        opennurbs_version: None,
        file_size: bytes.len(),
        length_size: None,
        units: None,
        tables: Vec::new(),
        objects: Default::default(),
        errors: Vec::new(),
        omitted_errors: 0,
        unverified_crc_count: 0,
    }
}

const FRAMES_ONLY: AuditOptions = AuditOptions {
    verify_crc: false,
    include_empty_tables: false,
    include_object_breakdown: false,
};

/// The whole records of `bytes`; an error when it is no `.3dm` archive this can read.
pub fn salvage(bytes: &[u8]) -> Result<Salvage, String> {
    let header = audit_3dm_bytes_with_options(bytes, FRAMES_ONLY);
    let Some(length_size) = header.length_size else {
        let why = header.errors.first().map(|e| e.message.clone());
        return Err(why.unwrap_or_else(|| "its header cannot be read".into()));
    };
    let mut walk = Walk {
        bytes,
        out: Salvage {
            length_size,
            version: header.archive_version.unwrap_or_default(),
            ..Default::default()
        },
    };
    walk.file();
    Ok(walk.out)
}

impl Walk<'_> {
    fn chunk(&self, at: usize, limit: usize) -> Option<Chunk> {
        read_chunk(self.bytes, self.out.length_size, at, limit).ok()
    }

    fn tcode(&self, at: usize) -> Option<u32> {
        read_u32_le(self.bytes, at)
    }

    fn whole_object(&self, c: Chunk) -> bool {
        let mut r = blank_report(self.bytes);
        scan_object_record(self.bytes, self.out.length_size, c, FRAMES_ONLY, &mut r);
        c.tcode == TCODE_OBJECT_RECORD && r.errors.is_empty()
    }

    fn whole_class(&self, c: Chunk) -> bool {
        let mut r = blank_report(self.bytes);
        scan_opennurbs_class(self.bytes, self.out.length_size, c, FRAMES_ONLY, &mut r);
        r.errors.is_empty()
    }

    fn damaged(&mut self, kind: TableKind) {
        if kind != TableKind::Object && !self.out.damaged.contains(&kind) {
            self.out.damaged.push(kind);
        }
    }

    fn file(&mut self) {
        let mut at = HEADER;
        let mut seen_objects = false;
        loop {
            let Some(tcode) = self.tcode(at) else {
                self.out.cut_off = true;
                return;
            };
            if tcode == TCODE_ENDOFFILE {
                return;
            }
            let inside = at + 4 + self.out.length_size;
            let first = if seen_objects {
                None
            } else if tcode == TCODE_OBJECT_RECORD {
                Some(at)
            } else if tcode == TCODE_OBJECT_TABLE || self.object_at(inside).is_some() {
                // Whatever the mark says: a table with an object in it is the objects'.
                Some(inside)
            } else {
                None
            };
            if let Some(first) = first {
                seen_objects = true;
                match self.objects(first) {
                    Some(end) => at = end,
                    None => return,
                }
                continue;
            }
            let kind = TableKind::from_tcode(tcode);
            let stop = match (kind, self.chunk(at, self.bytes.len())) {
                (Some(kind), Some(c)) if c.is_long => match self.table(kind, c, seen_objects) {
                    Ok(end) => {
                        at = end;
                        continue;
                    }
                    Err(stop) => stop,
                },
                (None, Some(c)) if tcode == TCODE_COMMENTBLOCK => {
                    if at == HEADER {
                        self.out.comment = Some(c.start..c.end);
                    }
                    at = c.end;
                    continue;
                }
                (kind, _) => {
                    if let Some(kind) = kind {
                        self.damaged(kind);
                    }
                    at + 1
                }
            };
            match self.next_part(stop, seen_objects) {
                Some(next) => at = next,
                None => {
                    self.out.at_least |= !seen_objects;
                    self.out.cut_off = !self.ends_with_mark();
                    return;
                }
            }
        }
    }

    fn ends_with_mark(&self) -> bool {
        let long = 4 + 2 * self.out.length_size;
        let at = self.bytes.len().checked_sub(long);
        at.and_then(|at| self.tcode(at)) == Some(TCODE_ENDOFFILE)
    }

    /// The next place where a whole table or, before the objects, an object record starts.
    fn next_part(&self, from: usize, seen_objects: bool) -> Option<usize> {
        (from..self.bytes.len().saturating_sub(3)).find(|&at| {
            let Some(tcode) = self.tcode(at) else {
                return false;
            };
            if tcode == TCODE_OBJECT_RECORD {
                return !seen_objects && self.object_at(at).is_some();
            }
            let Some(kind) = TableKind::from_tcode(tcode) else {
                return false;
            };
            if kind == TableKind::Object {
                let first = at + 4 + self.out.length_size;
                return !seen_objects && self.object_at(first).is_some();
            }
            (self.chunk(at, self.bytes.len())).is_some_and(|c| c.is_long && self.ends_in_mark(c))
        })
    }

    /// A table's records end in its end mark, exactly at the table's end.
    fn ends_in_mark(&self, table: Chunk) -> bool {
        let mut at = table.data;
        while let Some(c) = self.chunk(at, table.end) {
            if c.tcode == TCODE_ENDOFTABLE {
                return c.end == table.end;
            }
            if c.end <= at {
                return false;
            }
            at = c.end;
        }
        false
    }

    fn object_at(&self, at: usize) -> Option<Chunk> {
        (self.tcode(at) == Some(TCODE_OBJECT_RECORD)).then_some(())?;
        let c = self.chunk(at, self.bytes.len())?;
        self.whole_object(c).then_some(c)
    }

    /// The object records from `at` on; the place after the table's end mark, or `None`
    /// when the file holds no more.
    fn objects(&mut self, mut at: usize) -> Option<usize> {
        loop {
            if let Some(c) = self.object_at(at) {
                self.out.objects.push(c.start..c.end);
                at = c.end;
                continue;
            }
            if self.tcode(at) == Some(TCODE_ENDOFTABLE) {
                return Some(self.chunk(at, self.bytes.len())?.end);
            }
            if at >= self.bytes.len() {
                self.out.cut_off = true;
                return None;
            }
            self.out.skipped += 1;
            // Only its inside is broken when another record, or the end mark, follows it.
            let outer = self.chunk(at, self.bytes.len()).filter(|c| {
                let next = self.tcode(c.end);
                c.tcode == TCODE_OBJECT_RECORD
                    && (self.object_at(c.end).is_some() || next == Some(TCODE_ENDOFTABLE))
            });
            if let Some(c) = outer {
                at = c.end;
                continue;
            }
            let bytes = self.bytes;
            let next = (at + 1..bytes.len()).find(|&p| self.object_at(p).is_some());
            match next {
                Some(p) => {
                    self.out.at_least = true;
                    at = p;
                }
                None => {
                    // A record cut in two by the end of the file is one; anything else may
                    // hide more, and tables that are whole may follow.
                    let past_end = self.tcode(at) == Some(TCODE_OBJECT_RECORD)
                        && self.chunk(at, bytes.len()).is_none()
                        && !self.ends_with_mark();
                    self.out.at_least |= !past_end;
                    let after = self.next_part(at + 1, true);
                    self.out.cut_off = after.is_none() && !self.ends_with_mark();
                    return after;
                }
            }
        }
    }

    /// Notes a table's records. The place after it, or (`Err`) where it stops being one.
    fn table(
        &mut self,
        kind: TableKind,
        table: Chunk,
        after_objects: bool,
    ) -> Result<usize, usize> {
        if kind == TableKind::Object {
            // A second table of objects is not in any file openNURBS writes.
            self.out.at_least = true;
            return Ok(table.end);
        }
        let user = kind == TableKind::User;
        if !user && (self.out.tables.iter()).any(|(_, t)| t.kind == kind) {
            self.damaged(kind);
            return Ok(table.end);
        }
        let mut records = Vec::new();
        let mut whole = false;
        let mut good = true;
        let mut at = table.data;
        for _ in 0..MAX_TABLE_RECORDS {
            let Some(c) = self.chunk(at, table.end) else {
                break;
            };
            if c.tcode == TCODE_ENDOFTABLE {
                whole = c.end == table.end;
                at = c.end;
                break;
            }
            let class = self.tcode(c.data) == Some(TCODE_OPENNURBS_CLASS) && c.is_long;
            let keep = if class {
                (self.chunk(c.data, c.end)).is_some_and(|inner| self.whole_class(inner))
            } else if kind == TableKind::Settings && c.tcode == TCODE_SETTINGS_UNITSANDTOLS {
                // Wrong units would put every object at a wrong size.
                let mut r = blank_report(self.bytes);
                self.out.units = verify_chunk_crc(self.bytes, c, &mut r);
                self.out.units
            } else {
                true
            };
            self.out.writer |=
                kind == TableKind::Properties && c.tcode == TCODE_PROPERTIES_OPENNURBS_VERSION;
            if keep {
                records.push(c.start..c.end);
            }
            good &= keep;
            at = c.end;
        }
        good &= whole;
        if !good {
            self.damaged(kind);
        }
        // A user table without one of its records means nothing to its owner.
        if good || !user {
            let tcode = table.tcode;
            let t = SalvagedTable {
                kind,
                tcode,
                records,
            };
            self.out.tables.push((after_objects, t));
        }
        if whole {
            Ok(at)
        } else {
            Err(at)
        }
    }
}

impl Salvage {
    /// The tables that are not the objects', with the number of their records.
    pub fn tables(&self) -> Vec<(TableKind, usize)> {
        let tables = self.tables.iter();
        tables.map(|(_, t)| (t.kind, t.records.len())).collect()
    }

    /// The first whole record of the table `kind`.
    pub fn first_record(&self, kind: TableKind) -> Option<Range<usize>> {
        let table = self.tables.iter().find(|(_, t)| t.kind == kind)?;
        table.1.records.first().cloned()
    }

    /// A new archive: the header, the records that `record` keeps (by their table's place in
    /// [`Self::tables`] and their place in it), the objects that `object` keeps (by their
    /// place in [`Self::objects`]). Also where each object record starts in it. Properties
    /// and settings are always there, empty when nothing of them is kept. `stand`:
    /// what takes the place of what is lost.
    pub fn archive(
        &self,
        bytes: &[u8],
        record: impl Fn(usize, usize) -> bool,
        object: impl Fn(usize) -> bool,
        stand: Stand<'_>,
    ) -> (Vec<u8>, Vec<usize>) {
        let mut out = bytes.get(..HEADER).unwrap_or_default().to_vec();
        match self.comment.clone().and_then(|r| bytes.get(r)) {
            Some(comment) => out.extend_from_slice(comment),
            None => {
                out.extend_from_slice(&TCODE_COMMENTBLOCK.to_le_bytes());
                self.number(&mut out, 0);
            }
        }
        let kept = |table: usize| -> Vec<&[u8]> {
            let records = self.tables.get(table).map_or(&[][..], |(_, t)| &t.records);
            (records.iter().enumerate())
                .filter(|(i, _)| record(table, *i))
                .filter_map(|(_, r)| bytes.get(r.clone()))
                .collect()
        };
        let start = [
            (TCODE_PROPERTIES_TABLE, TableKind::Properties),
            (TCODE_SETTINGS_TABLE, TableKind::Settings),
        ];
        for (tcode, kind) in start {
            let place = self.tables.iter().position(|(_, t)| t.kind == kind);
            let mut records = place.map(kept).unwrap_or_default();
            let mut version = Vec::new();
            if let Some(v) = stand
                .writer
                .filter(|_| kind == TableKind::Properties && !self.writer)
            {
                version.extend_from_slice(&TCODE_PROPERTIES_OPENNURBS_VERSION.to_le_bytes());
                self.number(&mut version, v as usize);
                records.insert(0, &version);
            }
            self.put(&mut out, tcode, &records);
        }
        // openNURBS reads the tables in one order: a layer table stands before this one.
        let after_layers = self.tables.iter().position(|(_, t)| {
            !matches!(
                t.kind,
                TableKind::Properties
                    | TableKind::Settings
                    | TableKind::Bitmap
                    | TableKind::TextureMapping
                    | TableKind::Material
                    | TableKind::Linetype
            )
        });
        let layers = |(_, t): &(bool, SalvagedTable)| t.kind == TableKind::Layer;
        let layers = self.tables.iter().position(layers);
        let layer = stand
            .layer
            .filter(|_| layers.is_none_or(|i| kept(i).is_empty()));
        let others = |out: &mut Vec<u8>, after: bool| {
            for (i, (a, t)) in self.tables.iter().enumerate() {
                let first = matches!(t.kind, TableKind::Properties | TableKind::Settings);
                let mut records = kept(i);
                let here = *a == after;
                if let Some(layer) = layer.filter(|_| here && !after && after_layers == Some(i)) {
                    if layers == Some(i) {
                        records.push(layer);
                    } else {
                        self.put(out, TCODE_LAYER_TABLE, &[layer]);
                    }
                }
                // A user table is nothing without all of its records.
                let part = t.kind == TableKind::User && records.len() < t.records.len();
                if here && !first && !part {
                    self.put(out, t.tcode, &records);
                }
            }
        };
        others(&mut out, false);
        let all_before = |i| self.tables.get(i).is_none_or(|(after, _)| *after);
        if let Some(layer) = layer.filter(|_| after_layers.is_none_or(all_before)) {
            self.put(&mut out, TCODE_LAYER_TABLE, &[layer]);
        }
        let mut at = out.len() + 4 + self.length_size;
        let mut starts = Vec::new();
        let mut records = Vec::new();
        for (i, r) in self.objects.iter().enumerate().filter(|(i, _)| object(*i)) {
            let Some(record) = bytes.get(r.clone()) else {
                debug_assert!(false, "object {i} is a place in the file");
                continue;
            };
            starts.push(at);
            at += record.len();
            records.push(record);
        }
        self.put(&mut out, TCODE_OBJECT_TABLE, &records);
        others(&mut out, true);
        // openNURBS looks for this table after the objects and takes the end mark in its
        // place for damage.
        let history = |(_, t): &(bool, SalvagedTable)| t.kind == TableKind::HistoryRecord;
        if self.version >= 4 && !self.tables.iter().any(history) {
            self.put(&mut out, TCODE_HISTORYRECORD_TABLE, &[]);
        }
        let size = out.len() + 4 + 2 * self.length_size;
        out.extend_from_slice(&TCODE_ENDOFFILE.to_le_bytes());
        self.number(&mut out, self.length_size);
        self.number(&mut out, size);
        (out, starts)
    }

    fn number(&self, out: &mut Vec<u8>, n: usize) {
        out.extend_from_slice(&(n as u64).to_le_bytes()[..self.length_size]);
    }

    fn put(&self, out: &mut Vec<u8>, tcode: u32, records: &[&[u8]]) {
        out.extend_from_slice(&tcode.to_le_bytes());
        let size: usize = records.iter().map(|r| r.len()).sum();
        self.number(out, size + 4 + self.length_size);
        for r in records {
            out.extend_from_slice(r);
        }
        out.extend_from_slice(&TCODE_ENDOFTABLE.to_le_bytes());
        self.number(out, 0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audit_3dm::{
        audit_3dm_bytes, TCODE_BITMAP_TABLE, TCODE_GROUP_TABLE, TCODE_OBJECT_RECORD_END,
        TCODE_OBJECT_RECORD_TYPE, TCODE_OPENNURBS_CLASS_DATA, TCODE_OPENNURBS_CLASS_END,
        TCODE_OPENNURBS_CLASS_UUID, TCODE_USER_RECORD, TCODE_USER_TABLE, TCODE_USER_TABLE_UUID,
    };
    use crate::nurbs_record::crc32;

    fn writer(v: u32) -> Stand<'static> {
        Stand {
            writer: Some(v),
            ..Default::default()
        }
    }
    fn number(wide: bool, n: usize) -> Vec<u8> {
        (n as u64).to_le_bytes()[..if wide { 8 } else { 4 }].to_vec()
    }
    fn chunk(wide: bool, tcode: u32, parts: &[&[u8]]) -> Vec<u8> {
        let body = parts.concat();
        [&tcode.to_le_bytes()[..], &number(wide, body.len()), &body].concat()
    }
    fn short(wide: bool, tcode: u32) -> Vec<u8> {
        [&tcode.to_le_bytes()[..], &number(wide, 0)].concat()
    }
    fn checked(wide: bool, tcode: u32, body: &[u8]) -> Vec<u8> {
        chunk(wide, tcode, &[body, &crc32(body).to_le_bytes()])
    }
    fn class(wide: bool, data: &[u8]) -> Vec<u8> {
        chunk(
            wide,
            TCODE_OPENNURBS_CLASS,
            &[
                &checked(wide, TCODE_OPENNURBS_CLASS_UUID, &[7; 16]),
                &checked(wide, TCODE_OPENNURBS_CLASS_DATA, data),
                &short(wide, TCODE_OPENNURBS_CLASS_END),
            ],
        )
    }
    fn object(wide: bool, tag: u8) -> Vec<u8> {
        chunk(
            wide,
            TCODE_OBJECT_RECORD,
            &[
                &short(wide, TCODE_OBJECT_RECORD_TYPE),
                &class(wide, &[tag; 40]),
                &short(wide, TCODE_OBJECT_RECORD_END),
                &[0; 4],
            ],
        )
    }
    fn table(wide: bool, tcode: u32, records: &[Vec<u8>]) -> Vec<u8> {
        chunk(
            wide,
            tcode,
            &[&records.concat(), &short(wide, TCODE_ENDOFTABLE)],
        )
    }
    fn units(wide: bool) -> Vec<u8> {
        let mut b = 102i32.to_le_bytes().to_vec();
        b.extend_from_slice(&2u32.to_le_bytes());
        b.extend_from_slice(&[0; 24]);
        b.extend_from_slice(&[0; 20]);
        checked(wide, TCODE_SETTINGS_UNITSANDTOLS, &b)
    }

    /// Properties, settings, two layers, objects 1 to 4, one history record.
    fn file(wide: bool) -> Vec<u8> {
        let version = if wide { "80" } else { "4" };
        let mut b = format!("3D Geometry File Format {version:>8}").into_bytes();
        let layer = |t| chunk(wide, 0x2000_8050, &[&class(wide, &[t; 9]), &[0; 4]]);
        for t in [
            chunk(wide, TCODE_COMMENTBLOCK, &[b"made for a test"]),
            table(wide, TCODE_PROPERTIES_TABLE, &[]),
            table(wide, TCODE_SETTINGS_TABLE, &[units(wide)]),
            table(wide, TCODE_LAYER_TABLE, &[layer(90), layer(91)]),
            table(
                wide,
                TCODE_OBJECT_TABLE,
                &[1, 2, 3, 4].map(|t| object(wide, t)),
            ),
            table(
                wide,
                TCODE_HISTORYRECORD_TABLE,
                &[chunk(wide, 0x2000_807B, &[&class(wide, &[80; 5]), &[0; 4]])],
            ),
        ] {
            b.extend_from_slice(&t);
        }
        let size = b.len() + 4 + 2 * number(wide, 0).len();
        b.extend_from_slice(&TCODE_ENDOFFILE.to_le_bytes());
        b.extend_from_slice(&number(wide, number(wide, 0).len()));
        b.extend_from_slice(&number(wide, size));
        b
    }

    fn find(b: &[u8], tcode: u32, nth: usize) -> usize {
        let t = tcode.to_le_bytes();
        (b.windows(4).enumerate())
            .filter(|(_, w)| *w == t)
            .nth(nth)
            .unwrap()
            .0
    }

    /// The tag of each object record that `s` found in `b`.
    fn tags(s: &Salvage, b: &[u8]) -> Vec<u8> {
        let of = |r: &Range<usize>| {
            (1..=4).find(|t| {
                [false, true]
                    .iter()
                    .any(|w| b[r.clone()] == object(*w, *t)[..])
            })
        };
        s.objects
            .iter()
            .map(|r| of(r).expect("copied whole"))
            .collect()
    }

    /// The copy of everything is an archive without an error, whatever was lost.
    fn sound(s: &Salvage, b: &[u8]) -> Vec<u8> {
        let (out, starts) = s.archive(b, |_, _| true, |_| true, Stand::default());
        let report = audit_3dm_bytes(&out);
        assert!(!report.has_errors(), "{:?}", report.errors);
        assert_eq!(report.objects.total(), s.objects.len());
        for (at, r) in starts.iter().zip(&s.objects) {
            assert_eq!(out[*at..*at + r.len()], b[r.clone()]);
        }
        out
    }

    #[test]
    fn a_healthy_file_is_copied_whole() {
        for wide in [false, true] {
            let b = file(wide);
            let s = salvage(&b).unwrap();
            assert_eq!(tags(&s, &b), [1, 2, 3, 4]);
            assert_eq!((s.skipped, s.at_least, s.cut_off), (0, false, false));
            assert!(s.units && s.damaged.is_empty());
            assert!(sound(&s, &b) == b);
        }
    }

    #[test]
    fn records_and_tables_can_be_left_out() {
        let b = file(true);
        let s = salvage(&b).unwrap();
        assert_eq!(s.version, 80);
        let layers = (s.tables().iter())
            .position(|t| *t == (TableKind::Layer, 2))
            .unwrap();
        let (out, starts) = s.archive(
            &b,
            |t, r| (t, r) != (layers, 0),
            |i| i != 1,
            Stand::default(),
        );
        let t = salvage(&out).unwrap();
        assert_eq!(tags(&t, &out), [1, 3, 4]);
        assert_eq!(starts.len(), 3);
        assert!(t.tables().contains(&(TableKind::Layer, 1)));
        assert!(find(&out, TCODE_LAYER_TABLE, 0) > 0 && !out.windows(9).any(|w| w == [90; 9]));
        // nothing kept: every table is there, empty
        let (out, _) = s.archive(&b, |_, _| false, |_| false, Stand::default());
        let t = salvage(&out).unwrap();
        assert!(t.tables().iter().all(|t| t.1 == 0) && t.tables().len() == 4);
        assert!(!t.units && !audit_3dm_bytes(&out).has_errors());
        // the version that wrote it is named when its record is lost, and only then
        assert!(!s.writer);
        let (out, _) = s.archive(&b, |_, _| true, |_| true, writer(77));
        assert_eq!(audit_3dm_bytes(&out).opennurbs_version, Some(77));
        let t = salvage(&out).unwrap();
        assert!(t.writer);
        let (again, _) = t.archive(&out, |_, _| true, |_| true, writer(78));
        assert!(again == out);
        // no comment: an empty one
        let first = find(&b, TCODE_PROPERTIES_TABLE, 0);
        let bare = [&b[..32], &b[first..]].concat();
        let out = sound(&salvage(&bare).unwrap(), &bare);
        assert_eq!(out[32..44], short(true, TCODE_COMMENTBLOCK));
    }

    #[test]
    fn a_file_cut_off_keeps_what_was_before() {
        for wide in [false, true] {
            let b = file(wide);
            let third = find(&b, TCODE_OBJECT_RECORD, 2);
            for (end, lost) in [(third, 0), (third + 2, 1), (third + 6, 1), (third + 30, 1)] {
                let s = salvage(&b[..end]).unwrap();
                assert_eq!(tags(&s, &b), [1, 2], "cut at +{}", end - third);
                assert!(s.cut_off);
                assert_eq!(s.skipped, lost, "cut at +{}", end - third);
                sound(&s, &b[..end]);
            }
            // before the objects: nothing to recover
            let s = salvage(&b[..find(&b, TCODE_OBJECT_TABLE, 0)]).unwrap();
            assert!(s.objects.is_empty() && s.cut_off);
        }
    }

    #[test]
    fn a_damaged_record_costs_only_itself() {
        for wide in [false, true] {
            let good = file(wide);
            let second = find(&good, TCODE_OBJECT_RECORD, 1);
            // the chunk inside it has a wrong length, or its end mark is gone
            for at in [
                find(&good, TCODE_OPENNURBS_CLASS, 3) + 5,
                find(&good, TCODE_OBJECT_RECORD_END, 1),
            ] {
                let mut b = good.clone();
                b[at] ^= 0x55;
                assert!(at > second && at < find(&good, TCODE_OBJECT_RECORD, 2));
                let s = salvage(&b).unwrap();
                assert_eq!(tags(&s, &b), [1, 3, 4]);
                assert_eq!((s.skipped, s.at_least, s.cut_off), (1, false, false));
                sound(&s, &b);
            }
            // its own length or its mark: the next whole record is looked for
            for (at, value) in [(second + 4, 0xFF), (second + 4, 1), (second, 0)] {
                let mut b = good.clone();
                b[at] = value;
                let s = salvage(&b).unwrap();
                assert_eq!(tags(&s, &b), [1, 3, 4], "byte {at}");
                assert_eq!((s.skipped, s.at_least), (1, true));
                assert_eq!(s.tables().len(), 4, "the history after the objects");
                sound(&s, &b);
            }
            // the last one
            let mut b = good.clone();
            b[find(&good, TCODE_OBJECT_RECORD, 3) + 5] = 0xFF;
            let s = salvage(&b).unwrap();
            assert_eq!(tags(&s, &b), [1, 2, 3]);
            assert_eq!((s.skipped, s.at_least, s.cut_off), (1, true, false));
            assert_eq!(s.tables().len(), 4);
        }
    }

    #[test]
    fn a_damaged_table_does_not_cost_the_objects() {
        for wide in [false, true] {
            let good = file(wide);
            // the layer table's length, then its mark; the object table's the same
            for (tcode, by) in [
                (TCODE_LAYER_TABLE, 5),
                (TCODE_LAYER_TABLE, 0),
                (TCODE_OBJECT_TABLE, 5),
                (TCODE_OBJECT_TABLE, 0),
            ] {
                let mut b = good.clone();
                b[find(&good, tcode, 0) + by] = 0xFF;
                let s = salvage(&b).unwrap();
                assert_eq!(tags(&s, &b), [1, 2, 3, 4], "{tcode:x} +{by}");
                assert_eq!(s.skipped, 0);
                let layers = s.tables().iter().any(|t| t.0 == TableKind::Layer);
                assert_eq!(layers, tcode == TCODE_OBJECT_TABLE);
                sound(&s, &b);
            }
            // one layer
            let mut b = good.clone();
            b[find(&good, TCODE_OPENNURBS_CLASS, 0) + 5] ^= 0x55;
            let s = salvage(&b).unwrap();
            assert_eq!(s.damaged, [TableKind::Layer]);
            assert_eq!(
                audit_3dm_bytes(&sound(&s, &b)).table_count(TableKind::Layer),
                1
            );
            // the units, by their checksum
            let mut b = good.clone();
            b[find(&good, TCODE_SETTINGS_UNITSANDTOLS, 0) + 4 + number(wide, 0).len() + 4] ^= 1;
            let s = salvage(&b).unwrap();
            assert!(!s.units);
            assert_eq!(s.damaged, [TableKind::Settings]);
            assert_eq!(audit_3dm_bytes(&sound(&s, &b)).units, None);
            // the end mark of the file
            let mut b = good.clone();
            let at = b.len() - 4 - 2 * number(wide, 0).len();
            b[at] = 0;
            assert!(salvage(&b).unwrap().cut_off);
        }
    }

    #[test]
    fn a_layer_stands_in_when_none_is_left() {
        let good = file(true);
        let layer = chunk(true, 0x2000_8050, &[&class(true, &[66; 9]), &[0; 4]]);
        let stand = Stand {
            layer: Some(&layer),
            ..Default::default()
        };
        let kinds = |b: &[u8]| -> Vec<u32> {
            let tables = audit_3dm_bytes(b).tables;
            let kept = tables.iter().filter(|t| t.record_count > 0);
            kept.map(|t| t.tcode).collect()
        };
        // one layer is left: none is added
        let s = salvage(&good).unwrap();
        let (out, _) = s.archive(&good, |_, r| r == 0, |_| true, stand);
        assert!(!out.windows(9).any(|w| w == [66; 9]));
        // none kept, no table of layers, and none before or after where it belongs
        let at = find(&good, TCODE_LAYER_TABLE, 0);
        let end = find(&good, TCODE_OBJECT_TABLE, 0);
        let image = table(true, TCODE_BITMAP_TABLE, std::slice::from_ref(&layer));
        let group = table(true, TCODE_GROUP_TABLE, std::slice::from_ref(&layer));
        for (between, expected) in [
            (vec![], vec![TCODE_LAYER_TABLE]),
            (image.clone(), vec![TCODE_BITMAP_TABLE, TCODE_LAYER_TABLE]),
            (group.clone(), vec![TCODE_LAYER_TABLE, TCODE_GROUP_TABLE]),
            (
                [image, good[at..end].to_vec(), group].concat(),
                vec![TCODE_BITMAP_TABLE, TCODE_LAYER_TABLE, TCODE_GROUP_TABLE],
            ),
        ] {
            let b = [&good[..at], &between, &good[end..]].concat();
            let s = salvage(&b).unwrap();
            let layers = s.tables().iter().position(|t| t.0 == TableKind::Layer);
            let (out, starts) = s.archive(&b, |t, _| Some(t) != layers, |_| true, stand);
            assert!(!audit_3dm_bytes(&out).has_errors());
            let mut all = vec![TCODE_SETTINGS_TABLE];
            all.extend(expected);
            all.extend([TCODE_OBJECT_TABLE, TCODE_HISTORYRECORD_TABLE]);
            assert_eq!(kinds(&out), all);
            assert_eq!(find(&out, TCODE_OBJECT_RECORD, 0), starts[0]);
        }
    }

    #[test]
    fn a_user_table_is_kept_whole_or_not_at_all() {
        let wide = true;
        let uuid = checked(wide, TCODE_USER_TABLE_UUID, &[3; 16]);
        let record = chunk(wide, TCODE_USER_RECORD, &[b"its own bytes"]);
        let user = table(wide, TCODE_USER_TABLE, &[uuid, record]);
        let good = file(wide);
        let end = good.len() - 20;
        for (broken, kept) in [(false, 1), (true, 0)] {
            let mut user = user.clone();
            let mark = find(&user, TCODE_ENDOFTABLE, 0);
            user[mark] = if broken { 0 } else { 0xFF };
            let b = [&good[..end], &user, &good[end..]].concat();
            let s = salvage(&b).unwrap();
            assert_eq!(
                (s.tables().iter())
                    .filter(|t| t.0 == TableKind::User)
                    .count(),
                kept
            );
            assert_eq!(s.damaged.is_empty(), !broken);
            assert_eq!(tags(&s, &b), [1, 2, 3, 4]);
        }
    }

    #[test]
    fn what_is_no_3dm_is_refused() {
        for b in [
            &b""[..],
            b"PK\x03\x04 not a model",
            b"3D Geometry File Format    ",
        ] {
            assert!(salvage(b).is_err());
        }
        let mut b = file(true);
        b[24..32].copy_from_slice(b"       1");
        assert!(salvage(&b).unwrap_err().contains("version 1"));
        b[24..32].copy_from_slice(b"     abc");
        assert!(salvage(&b).is_err());
    }

    #[test]
    fn no_damage_makes_it_panic_or_loop() {
        let good = file(true);
        for at in 32..good.len() {
            for value in [0, 0x7F, 0xFF, good[at] ^ 1] {
                let mut b = good.clone();
                b[at] = value;
                let s = salvage(&b).unwrap();
                assert!(s.objects.len() >= 3, "byte {at} = {value}");
                s.archive(&b, |_, _| true, |_| true, Stand::default());
            }
            salvage(&good[..at]).unwrap();
        }
    }
}
