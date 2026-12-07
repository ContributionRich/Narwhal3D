//! Independent final-byte oracle for real SDK observer qualification artifacts.
use narwhal_application_core::observation::decode;
use sha2::{Digest, Sha256};
fn main() {
    let args: Vec<_> = std::env::args().collect();
    assert_eq!(args.len(), 3, "compact and legacy file paths required");
    let compact = std::fs::read(&args[1]).unwrap();
    let legacy = std::fs::read(&args[2]).unwrap();
    let actual = decode(&compact).unwrap();
    let expected = decode(&legacy).unwrap();
    assert_eq!(actual.len(), expected.len());
    for (a, e) in actual.iter().zip(expected.iter()) {
        assert_eq!(a.id, e.id);
        assert_eq!(a.name, e.name);
        let mut hash = Sha256::new();
        hash.update((e.geometry.len() as u64).to_le_bytes());
        hash.update(e.geometry);
        hash.update(e.attributes);
        let digest: [u8; 32] = hash.finalize().into();
        assert_eq!(
            a.compact,
            Some(([e.geometry.len() as u64, e.attributes.len() as u64], digest)),
            "final canonical bytes differ"
        );
    }
    println!("final canonical byte parity GREEN: {} rows", actual.len());
}
