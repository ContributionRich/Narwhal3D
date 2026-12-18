//! Write every golden draw list as `<name>.nwdl` into the directory given as argument,
//! for the reference capture in the current host.
fn main() {
    let dir = std::path::PathBuf::from(std::env::args().nth(1).expect("output directory"));
    std::fs::create_dir_all(&dir).expect("create output directory");
    for list in narwhal_ui_paint_wgpu::golden::all().expect("golden lists") {
        let path = dir.join(format!("{}.nwdl", list.name));
        std::fs::write(&path, &list.bytes).expect("write list");
        println!(
            "{} {}x{} {} bytes",
            path.display(),
            list.width,
            list.height,
            list.bytes.len()
        );
    }
}
