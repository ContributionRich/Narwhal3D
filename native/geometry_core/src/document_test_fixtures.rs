//! Exact stock-OCCT fixtures and witnesses for the document and AI host suites.
//!
//! They replace Python OCCT-binding constructions in those suites: each fixture is an
//! exact B-rep returned as trusted BinTools bytes, and each witness reads stock OCCT
//! facts independently of the production code under test. Test-only; the application
//! never calls this entry point.

use crate::*;

extern "C" {
    fn narwhal_occt_adapter_document_test_fixture(
        kind: u32,
        data: *const u8,
        length: usize,
        params: *const f64,
        count: usize,
        output: *mut u8,
        capacity: usize,
        required: *mut usize,
    ) -> i32;
}

/// Highest fixture kind; see `cpp/document_test_fixtures.inc` for each kind.
pub const DOCUMENT_TEST_FIXTURE_KINDS: u32 = 11;
const MAX_FIXTURE_PARAMS: usize = 3 * 4096 + 1;

/// Build test fixture `kind` (1..=11) from an optional trusted shape and parameters.
///
/// Returns the byte length required; call again with that capacity to receive it.
///
/// # Safety
/// Input, parameter and output spans must be live and pairwise disjoint.
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_core_document_test_fixture_v1(
    kind: u32,
    data: *const u8,
    length: usize,
    params: *const f64,
    count: usize,
    output: *mut u8,
    capacity: usize,
) -> i64 {
    if !(1..=DOCUMENT_TEST_FIXTURE_KINDS).contains(&kind)
        || length > MAX_BUFFER_BYTES
        || capacity > MAX_BUFFER_BYTES
        || count > MAX_FIXTURE_PARAMS
        || !span_metadata_is_valid(data, length)
        || !span_metadata_is_valid(params, count)
        || !output_metadata_is_valid(output, capacity)
        || spans_overlap(data, length, output, capacity)
        || spans_overlap(params.cast(), count * 8, output, capacity)
    {
        return ERROR_INVALID_ARGUMENT;
    }
    let mut required = 0;
    let status = unsafe {
        narwhal_occt_adapter_document_test_fixture(
            kind,
            data,
            length,
            params,
            count,
            output,
            capacity,
            &mut required,
        )
    };
    if status != ADAPTER_OK && status != ADAPTER_BUFFER_TOO_SMALL {
        return adapter_error(status);
    }
    if required > MAX_BUFFER_BYTES {
        return ERROR_LIMIT_EXCEEDED;
    }
    required as i64
}

/// Safe wrapper used by the native tests below.
pub fn document_test_fixture(kind: u32, shape: &[u8], params: &[f64]) -> Result<Vec<u8>, i64> {
    let (data, length) = if shape.is_empty() {
        (ptr::null(), 0)
    } else {
        (shape.as_ptr(), shape.len())
    };
    let (p, n) = if params.is_empty() {
        (ptr::null(), 0)
    } else {
        (params.as_ptr(), params.len())
    };
    let size = unsafe {
        narwhal_geometry_core_document_test_fixture_v1(kind, data, length, p, n, ptr::null_mut(), 0)
    };
    if size <= 0 {
        return if size == 0 { Ok(Vec::new()) } else { Err(size) };
    }
    let mut out = vec![0u8; size as usize];
    let again = unsafe {
        narwhal_geometry_core_document_test_fixture_v1(
            kind,
            data,
            length,
            p,
            n,
            out.as_mut_ptr(),
            out.len(),
        )
    };
    if again != size {
        return Err(again.min(-1));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doubles(bytes: &[u8]) -> Vec<f64> {
        bytes
            .chunks_exact(8)
            .map(|c| f64::from_le_bytes(c.try_into().unwrap()))
            .collect()
    }

    #[test]
    fn fixture_transport_refuses_bad_arguments() {
        assert_eq!(
            document_test_fixture(0, &[], &[]),
            Err(ERROR_INVALID_ARGUMENT)
        );
        assert_eq!(
            document_test_fixture(12, &[], &[]),
            Err(ERROR_INVALID_ARGUMENT)
        );
        // Kinds that need an input shape refuse without one.
        assert!(document_test_fixture(1, &[], &[]).is_err());
        assert!(document_test_fixture(6, &[], &[0., 1., 0.]).is_err());
        assert!(document_test_fixture(5, &[], &[f64::NAN]).is_err());
    }

    #[test]
    fn fixtures_are_exact_shapes_with_the_requested_geometry() {
        let face = document_test_fixture(6, &[], &[0., 4., 0., 4.]).unwrap();
        let half = document_test_fixture(6, &[], &[0., 2., 0., 4.]).unwrap();
        let split = document_test_fixture(6, &[], &[0., 2., 0., 4., 2., 4., 0., 4.]).unwrap();
        assert_ne!(face, half);
        assert_ne!(face, split);
        // Bezier edges with different middle poles are different exact curves.
        let a = document_test_fixture(5, &[], &[1.]).unwrap();
        let b = document_test_fixture(5, &[], &[3.]).unwrap();
        assert_ne!(a, b);
        assert_eq!(a, document_test_fixture(5, &[], &[1.]).unwrap());
        // The empty compound has no faces and no Z-axis cylinders.
        let empty = document_test_fixture(7, &[], &[]).unwrap();
        assert!(doubles(&document_test_fixture(10, &empty, &[]).unwrap()).is_empty());
        // The wavy cut solid is deterministic and refuses nonsense sizes.
        let wavy = document_test_fixture(9, &[], &[10., 11., 10.]).unwrap();
        assert_eq!(
            wavy,
            document_test_fixture(9, &[], &[10., 11., 10.]).unwrap()
        );
        assert!(document_test_fixture(9, &[], &[10., 2., 10.]).is_err());
    }

    #[test]
    fn cache_flag_fixtures_change_bytes_and_the_oracle_clears_them() {
        let face = document_test_fixture(6, &[], &[0., 4., 0., 4.]).unwrap();
        let marked = document_test_fixture(3, &face, &[]).unwrap();
        assert_eq!(marked.len(), face.len());
        assert_ne!(marked, face);
        let cleared = document_test_fixture(4, &marked, &[]).unwrap();
        assert_ne!(cleared, marked);
        for flag in 0..6 {
            let toggled = document_test_fixture(2, &face, &[flag as f64]).unwrap();
            assert_ne!(toggled, face, "flag {flag}");
            assert_eq!(toggled.len(), face.len(), "flag {flag} changes flags only");
            assert_eq!(cleared.len(), face.len());
        }
        assert!(document_test_fixture(2, &face, &[6.]).is_err());
        // The oracle clears recursively: a face marked inside a compound is cleared too,
        // which top-level clearing alone would leave set.
        let pair = document_test_fixture(6, &[], &[0., 2., 0., 4., 2., 4., 0., 4.]).unwrap();
        let marked_inner = document_test_fixture(3, &pair, &[]).unwrap();
        assert_ne!(marked_inner, pair);
        assert_eq!(
            document_test_fixture(4, &marked_inner, &[]).unwrap(),
            document_test_fixture(4, &pair, &[]).unwrap()
        );
    }

    #[test]
    fn witnesses_read_cylinders_and_point_states() {
        // Each quarter patch of the plane is its own exact face.
        let face = document_test_fixture(6, &[], &[0., 4., 0., 4.]).unwrap();
        let patch = document_test_fixture(8, &face, &[1., 4.]).unwrap();
        assert_ne!(patch, face);
        assert_eq!(patch, document_test_fixture(8, &face, &[1., 4.]).unwrap());
        assert_ne!(patch, document_test_fixture(8, &face, &[2., 4.]).unwrap());
        assert!(document_test_fixture(8, &face, &[4., 4.]).is_err());
        // The wavy solid: a point low inside the box is IN (0), one far away OUT (1).
        let wavy = document_test_fixture(9, &[], &[10., 11., 10.]).unwrap();
        let states = doubles(
            &document_test_fixture(11, &wavy, &[1e-6, 0., 0., 1., 100., 100., 100.]).unwrap(),
        );
        assert_eq!(states, vec![0., 1.]);
        assert!(doubles(&document_test_fixture(10, &wavy, &[]).unwrap()).is_empty());
    }
}
