//! Real model scan size assertions using the production Rust transport decoder.
use narwhal_application_core::observation::decode;
use std::io::Read;
fn main() {
    let path = std::env::args_os()
        .nth(1)
        .expect("compact observation path");
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .unwrap()
        .take(32 * 1024 * 1024 + 1)
        .read_to_end(&mut bytes)
        .unwrap();
    let rows = decode(&bytes).unwrap();
    let mut large = 0;
    let mut total = 0u64;
    for row in &rows {
        let (lengths, _) = row.compact.expect("compact scan required");
        if lengths[0] > 16 * 1024 * 1024 {
            large += 1;
        }
        total = total
            .checked_add(lengths[0])
            .unwrap()
            .checked_add(lengths[1])
            .unwrap();
    }
    assert_eq!(
        large, 8,
        "all native point-cloud objects must exceed the legacy per-object cap"
    );
    assert!(
        total > 128 * 1024 * 1024,
        "real model must exceed the legacy batch cap"
    );
    println!(
        "real compact model bounds GREEN: {} rows; {large} >16MiB objects; {total} source bytes",
        rows.len()
    );
}
