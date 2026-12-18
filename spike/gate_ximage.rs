//! Gate-only X11 capture. No desktop/root fallback: require one PID/size match.
use std::ffi::{CString, c_char, c_int, c_long, c_uint, c_ulong, c_void};
use std::{env, fs, ptr};
type Window = c_ulong;
#[link(name = "X11")]
unsafe extern "C" {
    fn XOpenDisplay(name: *const c_char) -> *mut c_void;
    fn XCloseDisplay(d: *mut c_void) -> c_int;
    fn XDefaultRootWindow(d: *mut c_void) -> Window;
    fn XQueryTree(
        d: *mut c_void,
        w: Window,
        root: *mut Window,
        parent: *mut Window,
        children: *mut *mut Window,
        count: *mut c_uint,
    ) -> c_int;
    fn XGetGeometry(
        d: *mut c_void,
        w: Window,
        root: *mut Window,
        x: *mut c_int,
        y: *mut c_int,
        width: *mut c_uint,
        height: *mut c_uint,
        border: *mut c_uint,
        depth: *mut c_uint,
    ) -> c_int;
    fn XInternAtom(d: *mut c_void, name: *const c_char, only: c_int) -> c_ulong;
    fn XGetWindowProperty(
        d: *mut c_void,
        w: Window,
        atom: c_ulong,
        offset: c_long,
        length: c_long,
        delete: c_int,
        requested: c_ulong,
        actual: *mut c_ulong,
        format: *mut c_int,
        count: *mut c_ulong,
        after: *mut c_ulong,
        data: *mut *mut u8,
    ) -> c_int;
    fn XFree(p: *mut c_void) -> c_int;
    fn XGetWindowAttributes(d: *mut c_void, w: Window, attrs: *mut Attributes) -> c_int;
    fn XTranslateCoordinates(
        d: *mut c_void,
        src: Window,
        dst: Window,
        x: c_int,
        y: c_int,
        dx: *mut c_int,
        dy: *mut c_int,
        child: *mut Window,
    ) -> c_int;
    fn XGetImage(
        d: *mut c_void,
        w: Window,
        x: c_int,
        y: c_int,
        width: c_uint,
        height: c_uint,
        planes: c_ulong,
        format: c_int,
    ) -> *mut XImage;
    fn XGetPixel(image: *mut XImage, x: c_int, y: c_int) -> c_ulong;
    fn XDestroyImage(image: *mut XImage) -> c_int;
}
#[repr(C)]
struct Attributes {
    x: c_int,
    y: c_int,
    width: c_int,
    height: c_int,
    border: c_int,
    depth: c_int,
    visual: *mut c_void,
    root: Window,
    class: c_int,
    bit_gravity: c_int,
    win_gravity: c_int,
    backing_store: c_int,
    backing_planes: c_ulong,
    backing_pixel: c_ulong,
    save_under: c_int,
    colormap: c_ulong,
    map_installed: c_int,
    map_state: c_int,
    all_events: c_long,
    your_events: c_long,
    no_events: c_long,
    override_redirect: c_int,
    screen: *mut c_void,
}
unsafe fn rectangle(d: *mut c_void, w: Window, root: Window) -> Option<(i32, i32, i32, i32)> {
    let mut attrs: Attributes = unsafe { std::mem::zeroed() };
    if unsafe { XGetWindowAttributes(d, w, &mut attrs) } == 0 || attrs.map_state != 2 {
        return None;
    }
    let (mut x, mut y, mut child) = (0, 0, 0);
    if unsafe { XTranslateCoordinates(d, w, root, 0, 0, &mut x, &mut y, &mut child) } == 0 {
        return None;
    }
    Some((x, y, attrs.width, attrs.height))
}
fn overlaps(a: (i32, i32, i32, i32), b: (i32, i32, i32, i32)) -> bool {
    a.0 < b.0 + b.2 && b.0 < a.0 + a.2 && a.1 < b.1 + b.3 && b.1 < a.1 + a.3
}
#[repr(C)]
struct XImage {
    width: c_int,
    height: c_int,
    xoffset: c_int,
    format: c_int,
    data: *mut c_char,
    byte_order: c_int,
    bitmap_unit: c_int,
    bitmap_bit_order: c_int,
    bitmap_pad: c_int,
    depth: c_int,
    bytes_per_line: c_int,
    bits_per_pixel: c_int,
    red_mask: c_ulong,
    green_mask: c_ulong,
    blue_mask: c_ulong,
}
fn channel(pixel: c_ulong, mask: c_ulong) -> u8 {
    let max = mask >> mask.trailing_zeros();
    (((pixel & mask) >> mask.trailing_zeros()) * 255 / max) as u8
}
fn crc(bytes: &[u8]) -> u32 {
    let mut c = !0u32;
    for &b in bytes {
        c ^= u32::from(b);
        for _ in 0..8 {
            c = (c >> 1) ^ (0xedb88320 & (0u32.wrapping_sub(c & 1)));
        }
    }
    !c
}
fn chunk(out: &mut Vec<u8>, tag: &[u8; 4], bytes: &[u8]) {
    out.extend_from_slice(&(bytes.len() as u32).to_be_bytes());
    let start = out.len();
    out.extend_from_slice(tag);
    out.extend_from_slice(bytes);
    let sum = crc(&out[start..]);
    out.extend_from_slice(&sum.to_be_bytes());
}
fn png(width: u32, height: u32, rgb: &[u8]) -> Result<Vec<u8>, String> {
    if width == 0
        || height == 0
        || width > 16384
        || height > 16384
        || rgb.len() != width as usize * height as usize * 3
    {
        return Err("invalid image dimensions/bytes".into());
    }
    let mut raw = Vec::new();
    for row in rgb.chunks_exact(width as usize * 3) {
        raw.push(0);
        raw.extend_from_slice(row);
    }
    let mut z = vec![0x78, 0x01];
    let blocks = raw.chunks(65535);
    let total = blocks.len();
    for (i, b) in blocks.enumerate() {
        z.push(u8::from(i + 1 == total));
        let n = b.len() as u16;
        z.extend_from_slice(&n.to_le_bytes());
        z.extend_from_slice(&(!n).to_le_bytes());
        z.extend_from_slice(b);
    }
    let (mut a, mut b) = (1u32, 0u32);
    for &v in &raw {
        a = (a + u32::from(v)) % 65521;
        b = (b + a) % 65521;
    }
    z.extend_from_slice(&((b << 16) | a).to_be_bytes());
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut header = Vec::new();
    header.extend_from_slice(&width.to_be_bytes());
    header.extend_from_slice(&height.to_be_bytes());
    header.extend_from_slice(&[8, 2, 0, 0, 0]);
    chunk(&mut out, b"IHDR", &header);
    chunk(&mut out, b"IDAT", &z);
    chunk(&mut out, b"IEND", &[]);
    Ok(out)
}
unsafe fn pid(d: *mut c_void, w: Window, atom: c_ulong) -> Option<u32> {
    let (mut actual, mut format, mut count, mut after, mut data) = (0, 0, 0, 0, ptr::null_mut());
    let status = unsafe {
        XGetWindowProperty(
            d,
            w,
            atom,
            0,
            1,
            0,
            6,
            &mut actual,
            &mut format,
            &mut count,
            &mut after,
            &mut data,
        )
    };
    let value = if status == 0 && actual == 6 && format == 32 && count == 1 && !data.is_null() {
        Some(unsafe { *data.cast::<c_ulong>() } as u32)
    } else {
        None
    };
    if !data.is_null() {
        unsafe {
            XFree(data.cast());
        }
    }
    value
}
unsafe fn children(d: *mut c_void, w: Window) -> Vec<Window> {
    let (mut root, mut parent, mut list, mut count) = (0, 0, ptr::null_mut(), 0);
    if unsafe { XQueryTree(d, w, &mut root, &mut parent, &mut list, &mut count) } == 0 {
        return vec![];
    }
    let result = if count == 0 {
        vec![]
    } else {
        unsafe { std::slice::from_raw_parts(list, count as usize) }.to_vec()
    };
    if !list.is_null() {
        unsafe {
            XFree(list.cast());
        }
    }
    result
}
unsafe fn geometry(d: *mut c_void, w: Window) -> Option<(u32, u32, u32)> {
    let (mut root, mut x, mut y, mut width, mut height, mut border, mut depth) =
        (0, 0, 0, 0, 0, 0, 0);
    if unsafe {
        XGetGeometry(
            d,
            w,
            &mut root,
            &mut x,
            &mut y,
            &mut width,
            &mut height,
            &mut border,
            &mut depth,
        )
    } == 0
    {
        None
    } else {
        Some((width, height, depth))
    }
}
fn unique(matches: &[Window]) -> Result<Window, String> {
    if matches.len() != 1 {
        return Err(format!(
            "expected exactly one PID/physical-size X11 client, found {}",
            matches.len()
        ));
    }
    Ok(matches[0])
}
unsafe fn capture(
    d: *mut c_void,
    process: u32,
    width: u32,
    height: u32,
) -> Result<Vec<u8>, String> {
    let root = unsafe { XDefaultRootWindow(d) };
    let name = CString::new("_NET_WM_PID").unwrap();
    let atom = unsafe { XInternAtom(d, name.as_ptr(), 1) };
    if atom == 0 {
        return Err("X server has no client PID atom".into());
    }
    let top = unsafe { children(d, root) };
    let mut pending = top.clone();
    let mut matches = vec![];
    let mut visited = 0;
    while let Some(w) = pending.pop() {
        visited += 1;
        if visited > 4096 {
            return Err("X window tree exceeds capture bound".into());
        }
        if unsafe { rectangle(d, w, root) }.is_some()
            && unsafe { pid(d, w, atom) } == Some(process)
            && unsafe { geometry(d, w) } == Some((width, height, 24))
        {
            matches.push(w);
        }
        pending.extend(unsafe { children(d, w) });
    }
    let w = unique(&matches)?;
    let rect = unsafe { rectangle(d, w, root) }.ok_or("client not viewable")?;
    let (sw, sh, _) = unsafe { geometry(d, root) }.ok_or("missing root geometry")?;
    if rect.0 < 0
        || rect.1 < 0
        || i64::from(rect.0) + i64::from(rect.2) > i64::from(sw)
        || i64::from(rect.1) + i64::from(rect.3) > i64::from(sh)
    {
        return Err("client is clipped by the X screen".into());
    }
    let index = top
        .iter()
        .position(|&candidate| candidate == w)
        .ok_or("client is reparented; private unwindowed Xvfb required")?;
    for &other in &top[index + 1..] {
        if unsafe { rectangle(d, other, root) }.is_some_and(|r| overlaps(rect, r)) {
            return Err("client is occluded by another X window".into());
        }
    }

    // XGetImage uses client pixels, not root coordinates: DPI, borders, and position
    // cannot silently shift the crop. X errors (unmapped/off-screen) fail the process.
    let image = unsafe { XGetImage(d, w, 0, 0, width, height, !0, 2) };
    if image.is_null() {
        return Err("XGetImage refused the client rectangle".into());
    }
    let masks = unsafe { ((*image).red_mask, (*image).green_mask, (*image).blue_mask) };
    if masks != (0xff0000, 0xff00, 0xff) {
        unsafe {
            XDestroyImage(image);
        }
        return Err("unsupported X11 color masks".into());
    }
    let mut rgb = Vec::with_capacity(width as usize * height as usize * 3);
    for y in 0..height {
        for x in 0..width {
            let p = unsafe { XGetPixel(image, x as c_int, y as c_int) };
            rgb.extend_from_slice(&[
                channel(p, masks.0),
                channel(p, masks.1),
                channel(p, masks.2),
            ]);
        }
    }
    unsafe {
        XDestroyImage(image);
    }
    png(width, height, &rgb)
}
fn run() -> Result<(), String> {
    if env::var("NARWHAL_GATE_XIMAGE").as_deref() != Ok("1") {
        return Err("requires NARWHAL_GATE_XIMAGE=1".into());
    }
    let args: Vec<_> = env::args().collect();
    if args.len() != 5 {
        return Err("usage: gate-ximage PID PHYSICAL_WIDTH PHYSICAL_HEIGHT OUTPUT.png".into());
    }
    let process = args[1].parse().map_err(|_| "invalid PID")?;
    let width = args[2].parse::<u32>().map_err(|_| "invalid width")?;
    let height = args[3].parse::<u32>().map_err(|_| "invalid height")?;
    if process == 0 || width == 0 || height == 0 || width > 16384 || height > 16384 {
        return Err("invalid capture bounds".into());
    }
    let d = unsafe { XOpenDisplay(ptr::null()) };
    if d.is_null() {
        return Err("cannot open private X display".into());
    }
    let result = unsafe { capture(d, process, width, height) };
    unsafe {
        XCloseDisplay(d);
    }
    fs::write(&args[4], result?).map_err(|e| e.to_string())
}
fn main() {
    if let Err(e) = run() {
        eprintln!("gate-ximage: {e}");
        std::process::exit(1);
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[link(name = "X11")]
    unsafe extern "C" {
        fn XCreateSimpleWindow(
            d: *mut c_void,
            p: Window,
            x: c_int,
            y: c_int,
            w: c_uint,
            h: c_uint,
            b: c_uint,
            border: c_ulong,
            bg: c_ulong,
        ) -> Window;
        fn XMapWindow(d: *mut c_void, w: Window) -> c_int;
        fn XDestroyWindow(d: *mut c_void, w: Window) -> c_int;
        fn XChangeProperty(
            d: *mut c_void,
            w: Window,
            property: c_ulong,
            kind: c_ulong,
            format: c_int,
            mode: c_int,
            data: *const u8,
            n: c_int,
        ) -> c_int;
        fn XCreateGC(d: *mut c_void, w: Window, mask: c_ulong, values: *mut c_void) -> *mut c_void;
        fn XFreeGC(d: *mut c_void, gc: *mut c_void) -> c_int;
        fn XSetForeground(d: *mut c_void, gc: *mut c_void, color: c_ulong) -> c_int;
        fn XFillRectangle(
            d: *mut c_void,
            w: Window,
            gc: *mut c_void,
            x: c_int,
            y: c_int,
            width: c_uint,
            height: c_uint,
        ) -> c_int;
        fn XSync(d: *mut c_void, discard: c_int) -> c_int;
    }
    #[test]
    #[ignore = "requires an isolated, unwindowed 24-bit Xvfb"]
    fn x11_client_pixels_and_refusals() {
        unsafe {
            let d = XOpenDisplay(ptr::null());
            assert!(!d.is_null(), "private X display required");
            let root = XDefaultRootWindow(d);
            let w = XCreateSimpleWindow(d, root, 37, 43, 4, 3, 0, 0, 0);
            let atom = XInternAtom(d, c"_NET_WM_PID".as_ptr(), 0);
            let process = c_ulong::from(std::process::id());
            XChangeProperty(d, w, atom, 6, 32, 0, (&process as *const c_ulong).cast(), 1);
            XMapWindow(d, w);
            XSync(d, 0);
            let gc = XCreateGC(d, w, 0, ptr::null_mut());
            XSetForeground(d, gc, 0xff0000);
            XFillRectangle(d, w, gc, 0, 0, 4, 1);
            XSetForeground(d, gc, 0x0000ff);
            XFillRectangle(d, w, gc, 0, 1, 4, 2);
            XSync(d, 0);
            let image = capture(d, process as u32, 4, 3).unwrap();
            // Independent fixed PNG/stored-DEFLATE layout for this tiny fixture.
            assert_eq!(
                &image[48..61],
                &[0, 255, 0, 0, 255, 0, 0, 255, 0, 0, 255, 0, 0]
            );
            assert_eq!(
                &image[61..74],
                &[0, 0, 0, 255, 0, 0, 255, 0, 0, 255, 0, 0, 255]
            );
            assert!(
                capture(d, process as u32, 7, 3).is_err(),
                "DPI/size mismatch refused"
            );
            assert!(
                capture(d, process as u32 + 1, 4, 3).is_err(),
                "wrong PID refused"
            );
            let second = XCreateSimpleWindow(d, root, 100, 100, 4, 3, 0, 0, 0);
            XChangeProperty(
                d,
                second,
                atom,
                6,
                32,
                0,
                (&process as *const c_ulong).cast(),
                1,
            );
            XMapWindow(d, second);
            XSync(d, 0);
            assert!(
                capture(d, process as u32, 4, 3).is_err(),
                "same-size windows refused"
            );
            XDestroyWindow(d, second);
            XSync(d, 0);
            let occluder = XCreateSimpleWindow(d, root, 38, 44, 2, 2, 0, 0, 0);
            XMapWindow(d, occluder);
            XSync(d, 0);
            assert!(
                capture(d, process as u32, 4, 3).is_err(),
                "occluded client refused"
            );
            XDestroyWindow(d, occluder);
            XFreeGC(d, gc);
            XDestroyWindow(d, w);
            XCloseDisplay(d);
        }
    }
    #[test]
    fn overlap_is_physical_not_scaled() {
        assert!(overlaps((100, 50, 1000, 700), (1099, 50, 20, 20)));
        assert!(!overlaps((100, 50, 1000, 700), (1100, 50, 20, 20)));
        assert!(!overlaps((100, 50, 1000, 700), (100, 750, 20, 20)));
    }
    #[test]
    fn selection_fails_closed() {
        assert!(unique(&[]).is_err());
        assert!(unique(&[7, 9]).is_err());
        assert_eq!(unique(&[9]).unwrap(), 9);
    }
    #[test]
    fn color_channels_are_not_swapped() {
        assert_eq!(channel(0x123456, 0xff0000), 0x12);
        assert_eq!(channel(0x123456, 0xff00), 0x34);
        assert_eq!(channel(0x123456, 0xff), 0x56);
    }
    #[test]
    fn png_dimensions_and_crc() {
        let p = png(1, 2, &[255, 0, 0, 0, 0, 255]).unwrap();
        assert_eq!(&p[16..24], &[0, 0, 0, 1, 0, 0, 0, 2]);
        assert_eq!(crc(b"123456789"), 0xcbf43926);
        assert!(png(2, 1, &[0; 3]).is_err());
        assert!(png(0, 0, &[]).is_err());
    }
}
