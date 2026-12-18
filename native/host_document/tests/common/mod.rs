// SPDX-License-Identifier: GPL-3.0-or-later
#![allow(dead_code)]
use std::path::PathBuf;

/// A private scratch folder removed on drop.
pub struct Scratch(pub PathBuf);
impl Scratch {
    pub fn new(tag: &str) -> Self {
        let p = std::env::temp_dir().join(format!(
            "nhd-test-{tag}-{}-{}",
            std::process::id(),
            narwhal_host_document::Id::new_random().to_uuid_string()
        ));
        std::fs::create_dir_all(&p).unwrap();
        Scratch(p)
    }
    pub fn file(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The gate runs with openNURBS; a missing glue must fail there, not skip.
pub fn require_opennurbs() -> bool {
    if narwhal_host_document::opennurbs_available() {
        return true;
    }
    assert!(
        std::env::var_os("NARWHAL_HOSTDOC_REQUIRE_OPENNURBS").is_none(),
        "openNURBS glue required but not built"
    );
    eprintln!("skipped: openNURBS glue not built");
    false
}

/// xorshift64*: deterministic, dependency-free.
pub struct Rng(pub u64);
impl Rng {
    pub fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    pub fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}
