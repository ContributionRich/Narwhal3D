//! Bounded, borrowed decoding of the read-only NWOBS01 openNURBS host boundary and
//! the NWIDX02 membership index (id, name and the exact-master key each object's
//! geometry names, A1 step 4). The retired NWIDX01 index (no master keys) is refused
//! by name: nothing produces it any more.
//! Archive bytes are opaque witnesses, NOT substitutes for exact kernel geometry.
//! Parsing does not publish registry state or establish full-document authority.
use std::collections::HashSet;

pub const MAX_BATCH: usize = 128 * 1024 * 1024;
pub const MAX_ARCHIVE: usize = 16 * 1024 * 1024;
pub const MAX_ROWS: usize = 100_000;
pub const MAX_NAME: usize = 4096;
/// Longest master key a witness may carry (the master store's own key bound).
pub const MAX_MASTER_KEY: usize = 256;

#[derive(Debug, PartialEq, Eq)]
pub struct Object<'a> {
    pub id: &'a str,
    pub name: &'a str,
    pub geometry: &'a [u8],
    pub attributes: &'a [u8],
    /// The exact-master key the geometry names (index witness only; "" = none).
    pub master: &'a str,
    pub compact: Option<([u64; 2], [u8; 32])>,
}

struct Reader<'a> {
    remaining: &'a [u8],
}
impl<'a> Reader<'a> {
    fn take(&mut self, size: usize) -> Result<&'a [u8], &'static str> {
        if size > self.remaining.len() {
            return Err("observation_truncated");
        }
        let (value, rest) = self.remaining.split_at(size);
        self.remaining = rest;
        Ok(value)
    }
    fn u32(&mut self) -> Result<usize, &'static str> {
        let bytes: [u8; 4] = self.take(4)?.try_into().expect("exact length");
        usize::try_from(u32::from_le_bytes(bytes)).map_err(|_| "observation_length")
    }
    fn blob(&mut self, max: usize) -> Result<&'a [u8], &'static str> {
        let size = self.u32()?;
        if size > max {
            return Err("observation_field_limit");
        }
        self.take(size)
    }
}

/// Decode one complete batch. No bytes or pointers are retained beyond its borrow.
/// Duplicate/noncanonical/nil UUIDs and incomplete/oversized fields refuse before
/// any registry operation. Native archive validity is the observer's responsibility;
/// this parser neither reconstructs geometry nor treats arbitrary input as trusted.
pub fn decode(bytes: &[u8]) -> Result<Vec<Object<'_>>, &'static str> {
    if bytes.starts_with(b"NWWIT01\0") {
        decode_compact(bytes)
    } else {
        decode_kind(bytes, true)
    }
}

/// Membership index batch (ids, names, master keys); never a geometry witness.
pub fn decode_index(bytes: &[u8]) -> Result<Vec<Object<'_>>, &'static str> {
    if bytes.starts_with(b"NWIDX01\0") {
        return Err("observation_index_v1_retired");
    }
    decode_kind(bytes, false)
}

fn decode_kind(bytes: &[u8], full: bool) -> Result<Vec<Object<'_>>, &'static str> {
    if bytes.len() > MAX_BATCH {
        return Err("observation_batch_limit");
    }
    let mut input = Reader { remaining: bytes };
    let expected = if full { b"NWOBS01\0" } else { b"NWIDX02\0" };
    if input.take(8)? != expected {
        return Err("observation_protocol");
    }
    let count = input.u32()?;
    if count > MAX_ROWS {
        return Err("observation_row_limit");
    }
    // 36 UUID bytes, three length words, and two nonempty archive fields.
    // Refuse forged counts before allocating vectors or the duplicate index.
    let minimum_row = if full { 50 } else { 44 };
    if count > input.remaining.len() / minimum_row {
        return Err("observation_truncated");
    }
    let mut rows = Vec::with_capacity(count);
    let mut seen = HashSet::with_capacity(count);
    for _ in 0..count {
        let id = std::str::from_utf8(input.take(36)?).map_err(|_| "invalid_uuid")?;
        super::object_registry::uuid(id)?;
        if !seen.insert(id) {
            return Err("duplicate_uuid");
        }
        let name =
            std::str::from_utf8(input.blob(MAX_NAME)?).map_err(|_| "observation_name_utf8")?;
        if name.contains('\0') {
            return Err("observation_name_nul");
        }
        let (geometry, attributes) = if full {
            let geometry = input.blob(MAX_ARCHIVE)?;
            let attributes = input.blob(MAX_ARCHIVE)?;
            if geometry.is_empty() || attributes.is_empty() {
                return Err("observation_empty_archive");
            }
            (geometry, attributes)
        } else {
            (&[][..], &[][..])
        };
        let master = if full {
            ""
        } else {
            let key = input.blob(MAX_MASTER_KEY)?;
            if !key.iter().all(u8::is_ascii_graphic) {
                return Err("observation_master_key");
            }
            std::str::from_utf8(key).expect("ascii")
        };
        rows.push(Object {
            id,
            name,
            geometry,
            attributes,
            master,
            compact: None,
        });
    }
    if !input.remaining.is_empty() {
        return Err("observation_trailing_bytes");
    }
    Ok(rows)
}

/// Scheme 1 fingerprints final canonical archive bytes, including backpatches.
pub const FINGERPRINT_SCHEME: u32 = 1;

fn decode_compact(bytes: &[u8]) -> Result<Vec<Object<'_>>, &'static str> {
    if bytes.len() > MAX_BATCH {
        return Err("observation_batch_limit");
    }
    let mut input = Reader { remaining: bytes };
    input.take(8)?;
    if input.u32()? != FINGERPRINT_SCHEME as usize {
        return Err("observation_scheme");
    }
    if input.u32()? != 0 {
        return Err("observation_flags");
    }
    let count = input.u32()?;
    if count > MAX_ROWS {
        return Err("observation_row_limit");
    }
    if count > input.remaining.len() / 88 {
        return Err("observation_truncated");
    }
    let mut rows = Vec::with_capacity(count);
    let mut seen = HashSet::with_capacity(count);
    for _ in 0..count {
        let id = std::str::from_utf8(input.take(36)?).map_err(|_| "invalid_uuid")?;
        super::object_registry::uuid(id)?;
        if !seen.insert(id) {
            return Err("duplicate_uuid");
        }
        let name =
            std::str::from_utf8(input.blob(MAX_NAME)?).map_err(|_| "observation_name_utf8")?;
        if name.contains('\0') {
            return Err("observation_name_nul");
        }
        let g = u64::from_le_bytes(input.take(8)?.try_into().unwrap());
        let a = u64::from_le_bytes(input.take(8)?.try_into().unwrap());
        if g == 0 || a == 0 {
            return Err("observation_empty_archive");
        }
        g.checked_add(a).ok_or("observation_length")?;
        let digest = input.take(32)?.try_into().unwrap();
        rows.push(Object {
            id,
            name,
            geometry: &[],
            attributes: &[],
            master: "",
            compact: Some(([g, a], digest)),
        });
    }
    if !input.remaining.is_empty() {
        return Err("observation_trailing_bytes");
    }
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn batch(ids: &[&str], name: &[u8], geometry: &[u8], attributes: &[u8]) -> Vec<u8> {
        let mut bytes = b"NWOBS01\0".to_vec();
        bytes.extend_from_slice(&(ids.len() as u32).to_le_bytes());
        for id in ids {
            bytes.extend_from_slice(id.as_bytes());
            for field in [name, geometry, attributes] {
                bytes.extend_from_slice(&(field.len() as u32).to_le_bytes());
                bytes.extend_from_slice(field);
            }
        }
        bytes
    }
    const FIRST: &str = "00000000-0000-0000-0000-000000000001";
    const SECOND: &str = "00000000-0000-0000-0000-000000000002";

    #[test]
    fn exact_borrowed_fields_keep_order_and_unicode() {
        let bytes = batch(
            &[SECOND, FIRST],
            "海🐋".as_bytes(),
            &[0, 255, 3],
            &[4, 0, 6],
        );
        let rows = decode(&bytes).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].id, SECOND);
        assert_eq!(rows[1].id, FIRST);
        assert_eq!(rows[0].name, "海🐋");
        assert_eq!(rows[0].geometry, &[0, 255, 3]);
        assert_eq!(rows[0].attributes, &[4, 0, 6]);
        assert!(rows[0].geometry.as_ptr() >= bytes.as_ptr());
        assert!(rows[0].geometry.as_ptr() < bytes.as_ptr().wrapping_add(bytes.len()));
        assert!(decode(&batch(&[], b"", b"g", b"a")).unwrap().is_empty());
    }

    #[test]
    fn every_truncated_prefix_and_trailing_byte_refuses() {
        let bytes = batch(&[FIRST], b"a", b"geometry", b"attributes");
        for end in 0..bytes.len() {
            assert!(decode(&bytes[..end]).is_err(), "accepted prefix {end}");
        }
        let mut trailing = bytes.clone();
        trailing.push(0);
        assert_eq!(decode(&trailing), Err("observation_trailing_bytes"));
        let mut wrong = bytes;
        wrong[6] = b'2';
        assert_eq!(decode(&wrong), Err("observation_protocol"));
    }

    #[test]
    fn identity_duplicate_nil_and_noncanonical_refuse() {
        assert_eq!(
            decode(&batch(&[FIRST, FIRST], b"", b"g", b"a")),
            Err("duplicate_uuid")
        );
        for id in [
            "00000000-0000-0000-0000-000000000000",
            "00000000-0000-0000-0000-00000000000A",
            "00000000_0000-0000-0000-000000000001",
        ] {
            assert_eq!(decode(&batch(&[id], b"", b"g", b"a")), Err("invalid_uuid"));
        }
    }

    #[test]
    fn empty_archives_invalid_names_and_bounds_refuse() {
        assert_eq!(
            decode(&batch(&[FIRST], b"", b"", b"a")),
            Err("observation_truncated")
        );
        assert_eq!(
            decode(&batch(&[FIRST], b"padding", b"g", b"")),
            Err("observation_empty_archive")
        );
        assert_eq!(
            decode(&batch(&[FIRST], b"\xff", b"g", b"a")),
            Err("observation_name_utf8")
        );
        assert_eq!(
            decode(&batch(&[FIRST], b"x\0y", b"g", b"a")),
            Err("observation_name_nul")
        );
        assert_eq!(
            decode(&batch(&[FIRST], &vec![b'x'; MAX_NAME + 1], b"g", b"a")),
            Err("observation_field_limit")
        );
        let mut oversized = batch(&[FIRST], b"", b"g", b"a");
        oversized[52..56].copy_from_slice(&((MAX_ARCHIVE + 1) as u32).to_le_bytes());
        assert_eq!(decode(&oversized), Err("observation_field_limit"));
        oversized[8..12].copy_from_slice(&((MAX_ROWS + 1) as u32).to_le_bytes());
        assert_eq!(decode(&oversized), Err("observation_row_limit"));
        assert_eq!(
            decode(&vec![0; MAX_BATCH + 1]),
            Err("observation_batch_limit")
        );
    }
    #[test]
    fn compact_guards_refuse_independently() {
        let mut bytes = b"NWWIT01\0".to_vec();
        bytes.extend_from_slice(&1u32.to_le_bytes());
        bytes.extend_from_slice(&0u32.to_le_bytes());
        bytes.extend_from_slice(&1u32.to_le_bytes());
        bytes.extend_from_slice(FIRST.as_bytes());
        bytes.extend_from_slice(&1u32.to_le_bytes());
        bytes.push(b'x');
        bytes.extend_from_slice(&1u64.to_le_bytes());
        bytes.extend_from_slice(&1u64.to_le_bytes());
        bytes.extend_from_slice(&[7; 32]);
        assert_eq!(decode(&bytes).unwrap().len(), 1);
        for (offset, value, error) in [
            (8, 2, "observation_scheme"),
            (12, 1, "observation_flags"),
            (16, (MAX_ROWS + 1) as u32, "observation_row_limit"),
        ] {
            let mut bad = bytes.clone();
            bad[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
            assert_eq!(decode(&bad), Err(error));
        }
        let mut bad = bytes.clone();
        bad[60] = 0;
        assert_eq!(decode(&bad), Err("observation_name_nul"));
        for offset in [61, 69] {
            let mut bad = bytes.clone();
            bad[offset..offset + 8].fill(0);
            assert_eq!(decode(&bad), Err("observation_empty_archive"));
        }
        let mut bad = bytes.clone();
        bad[16..20].copy_from_slice(&2u32.to_le_bytes());
        bad.extend_from_slice(&bytes[20..]);
        assert_eq!(decode(&bad), Err("duplicate_uuid"));
        let mut bad = bytes.clone();
        bad.push(0);
        assert_eq!(decode(&bad), Err("observation_trailing_bytes"));
        bytes.resize(MAX_BATCH + 1, 0);
        assert_eq!(decode(&bytes), Err("observation_batch_limit"));
        bytes[..8].copy_from_slice(b"NWIDX02\0");
        assert_eq!(decode_index(&bytes), Err("observation_batch_limit"));
    }

    fn index(rows: &[(&str, &[u8], &[u8])]) -> Vec<u8> {
        let mut bytes = b"NWIDX02\0".to_vec();
        bytes.extend_from_slice(&(rows.len() as u32).to_le_bytes());
        for (id, name, key) in rows {
            bytes.extend_from_slice(id.as_bytes());
            for field in [*name, *key] {
                bytes.extend_from_slice(&(field.len() as u32).to_le_bytes());
                bytes.extend_from_slice(field);
            }
        }
        bytes
    }

    #[test]
    fn index_v2_carries_master_keys_and_v1_is_refused_by_name() {
        let bytes = index(&[(FIRST, b"a", b"m-abc"), (SECOND, b"", b"")]);
        let rows = decode_index(&bytes).unwrap();
        assert_eq!((rows[0].master, rows[1].master), ("m-abc", ""));
        assert_eq!(rows[0].name, "a");
        for end in 0..bytes.len() {
            assert!(
                decode_index(&bytes[..end]).is_err(),
                "accepted prefix {end}"
            );
        }
        let mut v1 = bytes.clone();
        v1[..8].copy_from_slice(b"NWIDX01\0");
        assert_eq!(decode_index(&v1), Err("observation_index_v1_retired"));
        assert_eq!(
            decode_index(&index(&[(FIRST, b"", b"m a")])),
            Err("observation_master_key")
        );
        assert_eq!(
            decode_index(&index(&[(FIRST, b"", &[b'k'; MAX_MASTER_KEY + 1])])),
            Err("observation_field_limit")
        );
        assert!(decode_index(&index(&[(FIRST, b"", &[b'k'; MAX_MASTER_KEY])])).is_ok());
    }
}
