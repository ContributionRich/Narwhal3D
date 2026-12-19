//! #204 catalog C ABI. One process-wide catalog, so every check runs under one lock.
use narwhal_command_core::catalog::{Catalog, Executor, HostFacts, Provider};
use narwhal_command_core::*;
use std::mem::size_of;
use std::ptr;
use std::sync::Mutex;

static SERIAL: Mutex<()> = Mutex::new(());

struct Out {
    key: Vec<u8>,
    name: Vec<u8>,
    reason: Vec<u8>,
    record: CatalogEntry,
}

impl Out {
    fn new(capacity: usize) -> Box<Self> {
        let mut out = Box::new(Out {
            key: vec![0xAA; capacity],
            name: vec![0xAA; capacity],
            reason: vec![0xAA; capacity],
            record: CatalogEntry {
                version: ABI_VERSION,
                size: size_of::<CatalogEntry>() as u32,
                index: u32::MAX,
                executor: u32::MAX,
                command: u32::MAX,
                provider: u32::MAX,
                key: ptr::null_mut(),
                key_capacity: capacity,
                key_len: usize::MAX,
                name: ptr::null_mut(),
                name_capacity: capacity,
                name_len: usize::MAX,
                reason: ptr::null_mut(),
                reason_capacity: capacity,
                reason_len: usize::MAX,
            },
        });
        out.record.key = out.key.as_mut_ptr();
        out.record.name = out.name.as_mut_ptr();
        out.record.reason = out.reason.as_mut_ptr();
        out
    }
    fn key(&self) -> &str {
        std::str::from_utf8(&self.key[..self.record.key_len]).unwrap()
    }
    fn name(&self) -> &str {
        std::str::from_utf8(&self.name[..self.record.name_len]).unwrap()
    }
    fn reason(&self) -> &str {
        std::str::from_utf8(&self.reason[..self.record.reason_len]).unwrap()
    }
}

const ALL: [u8; 8] = [1, 2, 3, 4, 5, 6, 7, 8];

fn config(adapter: u32, loaded: &[u8]) -> CatalogConfig {
    let mut providers = [0u8; LATE_PROVIDERS];
    providers[..loaded.len()].copy_from_slice(loaded);
    CatalogConfig {
        version: ABI_VERSION,
        size: size_of::<CatalogConfig>() as u32,
        document_adapter: adapter,
        provider_count: loaded.len() as u32,
        providers,
    }
}

fn configure(adapter: u32, loaded: &[u8]) -> i32 {
    unsafe { nc_catalog_configure(&config(adapter, loaded)) }
}

fn without(id: u32) -> Vec<u8> {
    ALL.iter()
        .copied()
        .filter(|p| u32::from(*p) != id)
        .collect()
}

fn resolve(typed: &str) -> (i32, Box<Out>) {
    let mut out = Out::new(128);
    let status = unsafe { nc_catalog_resolve(typed.as_ptr(), typed.len(), &mut out.record) };
    (status, out)
}

fn alias(typed: &str) -> (i32, u32, u32, String, String) {
    let (mut options, mut message) = (vec![0u8; 256], vec![0u8; 256]);
    let mut record = CatalogAlias {
        version: ABI_VERSION,
        size: size_of::<CatalogAlias>() as u32,
        implemented: u32::MAX,
        prefix: u32::MAX,
        options: options.as_mut_ptr(),
        options_capacity: options.len(),
        options_len: 0,
        message: message.as_mut_ptr(),
        message_capacity: message.len(),
        message_len: 0,
    };
    let status = unsafe { nc_catalog_alias(typed.as_ptr(), typed.len(), &mut record) };
    (
        status,
        record.implemented,
        record.prefix,
        String::from_utf8(options[..record.options_len].to_vec()).unwrap(),
        String::from_utf8(message[..record.message_len].to_vec()).unwrap(),
    )
}

#[test]
fn catalog_abi_contract() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    assert_eq!(configure(0, &ALL), OK);

    // The listing is the Rust catalog, in order, with its executors.
    let reference = Catalog::build(&HostFacts::default());
    assert_eq!(nc_catalog_count() as usize, reference.entries().len());
    for (index, want) in reference.entries().iter().enumerate() {
        let mut out = Out::new(64);
        assert_eq!(
            unsafe { nc_catalog_entry(index as u32, &mut out.record) },
            OK
        );
        assert_eq!(
            (out.key(), out.name()),
            (want.key.as_str(), want.name.as_str())
        );
        assert_eq!(
            (out.record.index, out.record.executor),
            (index as u32, EXECUTOR_HOST)
        );
        assert_eq!(out.record.command, 0);
    }
    let mut out = Out::new(64);
    assert_eq!(unsafe { nc_catalog_entry(225, &mut out.record) }, NOT_FOUND);
    assert_eq!(unsafe { nc_catalog_entry(201, &mut out.record) }, NOT_FOUND);

    // Resolution follows the Rust resolver; nothing matched is NOT_FOUND.
    let (status, out) = resolve("m");
    assert_eq!((status, out.key(), out.record.index), (OK, "move", 34));
    assert_eq!(out.record.provider, 0);
    assert_eq!(resolve("bxo").0, NOT_FOUND);
    assert_eq!(resolve("").0, NOT_FOUND);
    assert_eq!(resolve("  ").0, NOT_FOUND);
    let (status, out) = resolve("layer");
    assert_eq!(
        (status, out.record.provider, out.name()),
        (OK, PROVIDER_LAYER, "Layer")
    );

    // Native only with the adapter, and only for command_core's commands.
    assert_eq!(configure(1, &ALL), OK);
    let (_, out) = resolve("MOVE");
    assert_eq!(
        (out.record.executor, out.record.command),
        (EXECUTOR_NATIVE, 7)
    );
    let (_, out) = resolve("point");
    assert_eq!(
        (out.record.executor, out.record.command),
        (EXECUTOR_NATIVE, 1)
    );
    let (_, out) = resolve("line");
    assert_eq!(
        (out.record.executor, out.record.command),
        (EXECUTOR_NATIVE, 8)
    );
    let (_, out) = resolve("circle");
    assert_eq!(
        (out.record.executor, out.record.command),
        (EXECUTOR_NATIVE, 13)
    );
    let (_, out) = resolve("polygon");
    assert_eq!(
        (out.record.executor, out.record.command),
        (EXECUTOR_NATIVE, 19)
    );
    let (_, out) = resolve("box");
    assert_eq!(
        (out.record.executor, out.record.command),
        (EXECUTOR_NATIVE, 14)
    );
    let (_, out) = resolve("cylinder");
    assert_eq!(
        (out.record.executor, out.record.command),
        (EXECUTOR_NATIVE, 15)
    );
    let (_, out) = resolve("extrudecrv");
    assert_eq!(
        (out.record.executor, out.record.command),
        (EXECUTOR_NATIVE, 18)
    );
    let (_, out) = resolve("rectangle");
    assert_eq!(
        (out.record.executor, out.record.command),
        (EXECUTOR_NATIVE, 26)
    );
    let (_, out) = resolve("plane");
    assert_eq!(
        (out.record.executor, out.record.command),
        (EXECUTOR_NATIVE, 27)
    );
    let (_, out) = resolve("curvature");
    assert_eq!(
        (out.record.executor, out.record.command),
        (EXECUTOR_NATIVE, 45)
    );
    // A command command_core does not implement stays the host's.
    let (_, out) = resolve("polyline");
    assert_eq!(
        (out.record.executor, out.record.command),
        (EXECUTOR_HOST, 0)
    );

    // A late module that did not load: its new names are unavailable, by name.
    assert_eq!(configure(0, &without(PROVIDER_FILE)), OK);
    let (status, out) = resolve("saveas");
    assert_eq!((status, out.record.executor), (OK, EXECUTOR_UNAVAILABLE));
    assert_eq!(out.reason(), "the file_commands module did not load");
    let (_, out) = resolve("save");
    assert_eq!(
        (out.record.executor, out.record.provider, out.reason()),
        (EXECUTOR_HOST, 0, "")
    );

    // Refused configurations keep the previous catalog.
    assert_eq!(configure(2, &ALL), MALFORMED);
    assert_eq!(configure(0, &[1, 9]), MALFORMED, "unknown id");
    assert_eq!(
        configure(0, &[0]),
        MALFORMED,
        "the base registry is not late"
    );
    assert_eq!(configure(0, &[3, 3]), MALFORMED, "repeated id");
    let mut bad = config(0, &[1]);
    bad.providers[1] = 2;
    assert_eq!(
        unsafe { nc_catalog_configure(&bad) },
        MALFORMED,
        "unused slot set"
    );
    bad = config(0, &ALL);
    bad.provider_count = 9;
    assert_eq!(
        unsafe { nc_catalog_configure(&bad) },
        MALFORMED,
        "count past capacity"
    );
    bad.provider_count = 8;
    bad.version = ABI_VERSION + 1;
    assert_eq!(unsafe { nc_catalog_configure(&bad) }, VERSION_MISMATCH);
    bad.version = ABI_VERSION;
    bad.size -= 1;
    assert_eq!(unsafe { nc_catalog_configure(&bad) }, MALFORMED);
    assert_eq!(unsafe { nc_catalog_configure(ptr::null()) }, MALFORMED);
    assert_eq!(resolve("saveas").1.record.executor, EXECUTOR_UNAVAILABLE);
    assert_eq!(configure(0, &ALL), OK);

    // Capacity: every length is reported and nothing is copied.
    let mut small = Out::new(3);
    let typed = "ChangeLayer";
    let status = unsafe { nc_catalog_resolve(typed.as_ptr(), typed.len(), &mut small.record) };
    assert_eq!(
        (status, small.record.key_len, small.record.name_len),
        (CAPACITY, 11, 11)
    );
    assert_eq!(small.record.reason_len, 0);
    assert_eq!(small.key, vec![0xAA; 3]);
    assert_eq!(
        small.record.executor,
        u32::MAX,
        "no field written on CAPACITY"
    );

    // Malformed inputs.
    let bytes = [0xffu8, 0xfe];
    let mut out = Out::new(16);
    assert_eq!(
        unsafe { nc_catalog_resolve(bytes.as_ptr(), 2, &mut out.record) },
        MALFORMED
    );
    assert_eq!(
        unsafe { nc_catalog_resolve(ptr::null(), 3, &mut out.record) },
        MALFORMED
    );
    assert_eq!(
        unsafe { nc_catalog_resolve(b"m".as_ptr(), 1, ptr::null_mut()) },
        MALFORMED
    );
    out.record.size += 8;
    assert_eq!(
        unsafe { nc_catalog_resolve(b"m".as_ptr(), 1, &mut out.record) },
        MALFORMED
    );
    let mut out = Out::new(16);
    out.record.key = ptr::null_mut();
    assert_eq!(
        unsafe { nc_catalog_resolve(b"m".as_ptr(), 1, &mut out.record) },
        MALFORMED
    );

    // Aliases: inline options only when implemented, the honest message otherwise.
    assert_eq!(
        alias(" zsa "),
        (OK, 1, '\'' as u32, "All Selected".into(), String::new())
    );
    assert_eq!(
        alias("M"),
        (OK, 1, '!' as u32, String::new(), String::new())
    );
    assert_eq!(
        alias("U"),
        (OK, 1, '_' as u32, String::new(), String::new())
    );
    let unbuilt =
        "PlugInManager -> OptionsPage is not implemented yet (the target command is not built)";
    assert_eq!(
        alias("pluginmanager"),
        (OK, 0, '!' as u32, String::new(), unbuilt.into())
    );
    assert_eq!(alias("move").0, NOT_FOUND);
    assert_eq!(alias("\u{17f}").3, "", "casefold: long s is the S alias");
    assert_eq!(alias("\u{17f}").0, OK);
}

#[test]
fn provider_ids_cover_every_late_provider_once() {
    let mut seen = Vec::new();
    for (provider, _) in narwhal_command_core::catalog::LATE {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let bit = match provider {
            Provider::Import => PROVIDER_IMPORT,
            Provider::Solid => PROVIDER_SOLID,
            Provider::Surface => PROVIDER_SURFACE,
            Provider::File => PROVIDER_FILE,
            Provider::Print => PROVIDER_PRINT,
            Provider::Export => PROVIDER_EXPORT,
            Provider::Display => PROVIDER_DISPLAY,
            Provider::Layer => PROVIDER_LAYER,
            Provider::Commands => unreachable!(),
        };
        assert!(!seen.contains(&bit));
        seen.push(bit);
        assert_eq!(configure(0, &without(bit)), OK);
        let reference = Catalog::build(&HostFacts {
            failed_providers: vec![(*provider, String::new())],
            late_order: narwhal_command_core::catalog::LATE
                .iter()
                .map(|(p, _)| *p)
                .filter(|p| p != provider)
                .collect(),
            ..HostFacts::default()
        });
        for (index, want) in reference.entries().iter().enumerate() {
            let mut out = Out::new(64);
            assert_eq!(
                unsafe { nc_catalog_entry(index as u32, &mut out.record) },
                OK
            );
            let unavailable = matches!(want.executor, Executor::Unavailable(_));
            assert_eq!(
                out.record.executor == EXECUTOR_UNAVAILABLE,
                unavailable,
                "{}",
                want.key
            );
        }
        assert_eq!(configure(0, &ALL), OK);
    }
    assert_eq!(seen, (1..=8).collect::<Vec<u32>>(), "ids follow LATE order");
}

#[test]
fn the_reported_registration_order_is_the_listing_order() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    // spike/test_export_cmd.py's measured order: Export first, then the rest.
    assert_eq!(configure(0, &[6, 1, 2, 3, 4, 5, 7, 8]), OK);
    let mut out = Out::new(64);
    assert_eq!(unsafe { nc_catalog_entry(192, &mut out.record) }, OK);
    assert_eq!(unsafe { nc_catalog_entry(176, &mut out.record) }, OK);
    assert_eq!(
        (out.key(), out.record.provider),
        ("export", PROVIDER_EXPORT)
    );
    assert_eq!(unsafe { nc_catalog_entry(193, &mut out.record) }, OK);
    assert_eq!(out.key(), "import");
    assert_eq!(nc_catalog_count(), 225);
    assert_eq!(unsafe { nc_catalog_entry(177, &mut out.record) }, OK);
    assert_eq!(out.key(), "import");
    assert_eq!(nc_catalog_count(), 201);
    assert_eq!(configure(0, &ALL), OK);
}
