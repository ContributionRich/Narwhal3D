use flate2::read::ZlibDecoder;
use serde::Serialize;
use std::collections::BTreeMap;
use std::io::Read;

const UNITS_PER_MM: f64 = 10_000.0;
const MAX_EXPANDED: usize = 256 * 1024 * 1024;
const MAX_RECORDS: usize = 500_000;
const MAX_NODES: usize = 2_000_000;
const MAX_OBJECTS: usize = 100_000;
const MAX_PATHS: usize = 500_000;
const MAX_LAYER_BYTES: usize = 64 * 1024 * 1024;
const MAX_LAYER_NAME_BYTES: usize = 1024 * 1024;
const MAX_DEPTH: usize = 256;

type Point = [f64; 2];
type Bezier = [Point; 4];
type Transform = [f64; 6];

#[derive(Clone)]
struct Node {
    tag: [u8; 4],
    kind: [u8; 4],
    payload: Vec<u8>,
    children: Vec<Node>,
}

#[derive(Serialize)]
pub struct Drawing {
    pub width_mm: f64,
    pub height_mm: f64,
    pub version: u16,
    pub objects: Vec<Object>,
}

#[derive(Serialize)]
pub struct Object {
    pub paths: Vec<Path>,
    pub layer: String,
    pub rgb: [u8; 3],
    pub width_mm: f64,
    pub hairline: bool,
}

#[derive(Serialize)]
pub struct Path {
    pub beziers: Vec<Bezier>,
    pub closed: bool,
}

fn bytes<const N: usize>(data: &[u8], offset: usize) -> Result<[u8; N], String> {
    let end = offset.checked_add(N).ok_or("CDR field offset overflow")?;
    data.get(offset..end)
        .ok_or_else(|| "short CDR field".to_owned())?
        .try_into()
        .map_err(|_| "short CDR field".to_owned())
}

fn u16_at(data: &[u8], offset: usize) -> Result<u16, String> {
    Ok(u16::from_le_bytes(bytes(data, offset)?))
}

fn u32_at(data: &[u8], offset: usize) -> Result<u32, String> {
    Ok(u32::from_le_bytes(bytes(data, offset)?))
}

fn i32_at(data: &[u8], offset: usize) -> Result<i32, String> {
    Ok(i32::from_le_bytes(bytes(data, offset)?))
}

fn f64_at(data: &[u8], offset: usize) -> Result<f64, String> {
    Ok(f64::from_le_bytes(bytes(data, offset)?))
}

fn records(
    data: &[u8],
    start: usize,
    end: usize,
    lengths: Option<&[u32]>,
    count: &mut usize,
    depth: usize,
) -> Result<Vec<Node>, String> {
    if depth > MAX_DEPTH {
        return Err("CDR RIFF nesting is too deep".to_owned());
    }
    if end > data.len() || start > end {
        return Err("invalid CDR record range".to_owned());
    }
    let mut result = Vec::new();
    let mut pos = start;
    while pos + 8 <= end {
        *count += 1;
        if *count > MAX_RECORDS {
            return Err("CDR has too many records".to_owned());
        }
        let tag = bytes(data, pos)?;
        let raw_length = usize::try_from(u32_at(data, pos + 4)?).map_err(|_| "length overflow")?;
        let length = if let Some(table) = lengths {
            table
                .get(raw_length)
                .copied()
                .map(|value| value as usize)
                .unwrap_or(raw_length)
        } else {
            raw_length
        };
        let stop = pos
            .checked_add(8)
            .and_then(|value| value.checked_add(length))
            .ok_or("CDR record length overflow")?;
        if stop > end || stop <= pos {
            return Err("invalid CDR RIFF record length".to_owned());
        }
        let is_container = (&tag == b"LIST" || &tag == b"RIFF") && length >= 4;
        let mut kind = [0; 4];
        if is_container {
            kind.copy_from_slice(&data[pos + 8..pos + 12]);
        }
        // v7+ `stlt` is an opaque style table whose bytes are not RIFF children.
        let opaque = is_container && (&kind == b"cmpr" || &kind == b"stlt");
        let payload = if !is_container || opaque {
            data[pos + 8..stop].to_vec()
        } else {
            Vec::new()
        };
        let children = if is_container && !opaque {
            records(data, pos + 12, stop, lengths, count, depth + 1)?
        } else {
            Vec::new()
        };
        let node = Node {
            tag,
            kind,
            payload,
            children,
        };
        result.push(node);
        pos = stop.checked_add(length & 1).ok_or("CDR padding overflow")?;
        if pos > end {
            return Err("CDR record is missing its padding byte".to_owned());
        }
    }
    if pos != end && (end - pos >= 8 || data[pos..end].iter().any(|byte| *byte != 0)) {
        return Err("trailing invalid CDR record bytes".to_owned());
    }
    Ok(result)
}

fn inflate(data: &[u8], limit: usize) -> Result<Vec<u8>, String> {
    let mut decoder = ZlibDecoder::new(data);
    let mut out = Vec::new();
    decoder
        .by_ref()
        .take((limit + 1) as u64)
        .read_to_end(&mut out)
        .map_err(|error| format!("invalid CDR compressed stream: {error}"))?;
    if out.len() > limit {
        return Err("CDR compressed stream exceeds the limit".to_owned());
    }
    Ok(out)
}

fn decompress(
    node: &Node,
    count: &mut usize,
    expanded_total: &mut usize,
) -> Result<Vec<Node>, String> {
    let payload = &node.payload;
    if payload.len() < 30 || &payload[..4] != b"cmpr" {
        return Err("invalid compressed CDR list".to_owned());
    }
    let span = u32_at(payload, 4)? as usize;
    let expected = u32_at(payload, 8)? as usize;
    let compressed_size = span
        .checked_sub(8)
        .ok_or("invalid CDR compression lengths")?;
    let zstart = 28usize;
    if zstart.checked_add(span).ok_or("compression overflow")? > payload.len() {
        return Err("invalid CDR compression lengths".to_owned());
    }
    let remaining = MAX_EXPANDED
        .checked_sub(*expanded_total)
        .ok_or("CDR expanded data exceeds the limit")?;
    let record_data = inflate(&payload[zstart..zstart + compressed_size], remaining)?;
    if expected != 0 && record_data.len() != expected {
        return Err("CDR compressed stream has wrong expanded size".to_owned());
    }
    let remaining = MAX_EXPANDED
        .checked_sub(
            expanded_total
                .checked_add(record_data.len())
                .ok_or("CDR expanded-size overflow")?,
        )
        .ok_or("CDR expanded data exceeds the limit")?;
    let length_data = inflate(&payload[zstart + span..], remaining.min(32 * 1024 * 1024))?;
    *expanded_total = expanded_total
        .checked_add(record_data.len())
        .and_then(|value| value.checked_add(length_data.len()))
        .ok_or("CDR expanded-size overflow")?;
    if *expanded_total > MAX_EXPANDED {
        return Err("CDR expanded data exceeds the limit".to_owned());
    }
    if length_data.len() % 4 != 0 {
        return Err("invalid CDR record-length table".to_owned());
    }
    let lengths: Vec<u32> = length_data
        .chunks_exact(4)
        .map(|item| u32::from_le_bytes(item.try_into().unwrap()))
        .collect();
    records(&record_data, 0, record_data.len(), Some(&lengths), count, 0)
}

fn collect<'a>(nodes: &'a [Node], tag: &[u8; 4], out: &mut Vec<&'a Node>) {
    for node in nodes {
        if &node.tag == tag {
            out.push(node);
        }
        collect(&node.children, tag, out);
    }
}

fn all<'a>(nodes: &'a [Node], tag: &[u8; 4]) -> Vec<&'a Node> {
    let mut out = Vec::new();
    collect(nodes, tag, &mut out);
    out
}

fn args(payload: &[u8]) -> Result<(u32, BTreeMap<u32, &[u8]>), String> {
    if payload.len() < 20 {
        return Err("short CDR loda record".to_owned());
    }
    let total = u32_at(payload, 0)? as usize;
    let count = u32_at(payload, 4)? as usize;
    let offsets_at = u32_at(payload, 8)? as usize;
    let types_at = u32_at(payload, 12)? as usize;
    let kind = u32_at(payload, 16)?;
    if total < 20 || total > payload.len() || count > 4096 {
        return Err("invalid CDR loda header".to_owned());
    }
    let table_bytes = count.checked_mul(4).ok_or("loda overflow")?;
    let offsets_end = offsets_at.checked_add(table_bytes).ok_or("loda overflow")?;
    let types_end = types_at.checked_add(table_bytes).ok_or("loda overflow")?;
    if offsets_at < 20
        || types_at < 20
        || offsets_end > total
        || types_end > total
        || (offsets_at < types_end && types_at < offsets_end)
    {
        return Err("invalid CDR loda argument table".to_owned());
    }
    let arguments_at = offsets_end.max(types_end);
    let mut offsets = Vec::with_capacity(count);
    let mut types = Vec::with_capacity(count);
    for index in 0..count {
        offsets.push(u32_at(payload, offsets_at + index * 4)? as usize);
        types.push(u32_at(payload, types_at + index * 4)?);
    }
    types.reverse();
    let mut result = BTreeMap::new();
    for index in 0..count {
        let offset = offsets[index];
        let stop = offsets.get(index + 1).copied().unwrap_or(total);
        if offset < arguments_at || offset > stop || stop > total {
            return Err("invalid CDR loda argument offset".to_owned());
        }
        if types[index] == 0x03e8 && stop - offset > MAX_LAYER_NAME_BYTES {
            return Err("CDR layer name exceeds the limit".to_owned());
        }
        if result
            .insert(types[index], &payload[offset..stop])
            .is_some()
        {
            return Err("duplicate CDR loda argument type".to_owned());
        }
    }
    Ok((kind, result))
}

fn layer_name(layer: &Node, fallback: &str) -> Result<String, String> {
    for node in all(&layer.children, b"loda") {
        let (kind, values) = args(&node.payload)?;
        if kind != 0 {
            continue;
        }
        if let Some(raw) = values.get(&0x03e8) {
            if raw.len() > MAX_LAYER_NAME_BYTES || raw.len() % 2 != 0 {
                return Err("invalid or oversized CDR layer name".to_owned());
            }
            let words: Vec<u16> = raw
                .chunks_exact(2)
                .map(|item| u16::from_le_bytes(item.try_into().unwrap()))
                .take_while(|value| *value != 0)
                .collect();
            let name = String::from_utf16(&words).map_err(|_| "invalid UTF-16 CDR layer name")?;
            if !name.is_empty() {
                return Ok(name);
            }
        }
    }
    Ok(fallback.to_owned())
}

fn rgb(data: &[u8], offset: usize) -> [u8; 3] {
    let Ok(model) = u16_at(data, offset) else {
        return [0; 3];
    };
    let Ok(value) = u32_at(data, offset + 8) else {
        return [0; 3];
    };
    if model == 5 {
        return [
            ((value >> 16) & 255) as u8,
            ((value >> 8) & 255) as u8,
            (value & 255) as u8,
        ];
    }
    if model == 2 || model == 3 {
        let scale = if model == 2 { 100.0 } else { 255.0 };
        let channels = [
            (value & 255) as f64,
            ((value >> 8) & 255) as f64,
            ((value >> 16) & 255) as f64,
        ];
        let key = ((value >> 24) & 255) as f64;
        return channels.map(|channel| {
            (255.0 * (1.0 - (channel + key).min(scale) / scale)).round_ties_even() as u8
        });
    }
    [0; 3]
}

fn outlines(nodes: &[Node]) -> BTreeMap<u32, ([u8; 3], f64, bool)> {
    let mut result = BTreeMap::new();
    for node in all(nodes, b"outl") {
        let data = &node.payload;
        if data.len() < 20 {
            continue;
        }
        let Ok(id) = u32_at(data, 0) else { continue };
        let (mut pos, mut skip, mut field_id) = (4usize, 0usize, 0u32);
        for _ in 0..64 {
            let Some(next) = pos.checked_add(skip) else {
                break;
            };
            pos = next;
            if pos + 8 > data.len() {
                break;
            }
            field_id = u32_at(data, pos).unwrap_or(0);
            skip = u32_at(data, pos + 4).unwrap_or(0) as usize;
            pos += 8;
            if field_id == 1 {
                break;
            }
        }
        if field_id != 1 || pos + 76 > data.len() {
            continue;
        }
        let line_type = u16_at(data, pos).unwrap_or(0);
        // Bit 0 means no outline. Bit 0x20 is only scale-with-object and is not
        // an outline-presence flag (real Corel v15 commonly emits 0x0002).
        if line_type & 0x01 != 0 {
            continue;
        }
        let width = i32_at(data, pos + 6).unwrap_or(0) as f64 / UNITS_PER_MM;
        let color = rgb(data, pos + 64);
        result.insert(id, (color, width, (width - 0.0762).abs() < 1e-9));
    }
    result
}

fn own_transform_records<'a>(nodes: &'a [Node], result: &mut Vec<&'a Node>) {
    for node in nodes {
        if &node.tag == b"trfd" {
            result.push(node);
        }
        if &node.tag == b"LIST" && (&node.kind == b"obj " || &node.kind == b"grp ") {
            continue;
        }
        own_transform_records(&node.children, result);
    }
}

fn transform(node: &Node) -> Result<Transform, String> {
    let mut records = Vec::new();
    own_transform_records(&node.children, &mut records);
    for record in records {
        let data = &record.payload;
        if data.len() < 20 {
            continue;
        }
        let count = u32_at(data, 4).unwrap_or(0) as usize;
        let offsets_at = u32_at(data, 8).unwrap_or(usize::MAX as u32) as usize;
        if count == 0
            || offsets_at
                .checked_add(count * 4)
                .is_none_or(|end| end > data.len())
        {
            continue;
        }
        let offset = u32_at(data, offsets_at).unwrap_or(usize::MAX as u32) as usize;
        if offset.checked_add(64).is_none_or(|end| end > data.len())
            || u16_at(data, offset + 8).unwrap_or(0) != 0x08
        {
            continue;
        }
        if let Ok(values) = (0..6)
            .map(|index| f64_at(data, offset + 16 + index * 8))
            .collect::<Result<Vec<_>, _>>()
        {
            if values.iter().any(|value| !value.is_finite()) {
                return Err("CDR transform contains a non-finite value".to_owned());
            }
            return Ok([
                values[0],
                values[1],
                values[2] / UNITS_PER_MM,
                values[3],
                values[4],
                values[5] / UNITS_PER_MM,
            ]);
        }
    }
    Ok([1.0, 0.0, 0.0, 0.0, 1.0, 0.0])
}

fn compose(parent: Transform, child: Transform) -> Transform {
    let [a, b, tx, d, e, ty] = parent;
    let [f, g, ux, h, i, uy] = child;
    [
        a * f + b * h,
        a * g + b * i,
        a * ux + b * uy + tx,
        d * f + e * h,
        d * g + e * i,
        d * ux + e * uy + ty,
    ]
}

fn line_bezier(start: Point, end: Point) -> Bezier {
    [
        start,
        [
            start[0] + (end[0] - start[0]) / 3.0,
            start[1] + (end[1] - start[1]) / 3.0,
        ],
        [
            start[0] + 2.0 * (end[0] - start[0]) / 3.0,
            start[1] + 2.0 * (end[1] - start[1]) / 3.0,
        ],
        end,
    ]
}

fn path_data(
    data: &[u8],
    page_w: f64,
    page_h: f64,
    transform: Transform,
    total_nodes: &mut usize,
) -> Result<Vec<Path>, String> {
    if data.len() < 4 {
        return Ok(Vec::new());
    }
    let count = u16_at(data, 0)? as usize;
    let need = 4usize
        .checked_add(count.checked_mul(8).ok_or("path overflow")?)
        .and_then(|value| value.checked_add(count))
        .ok_or("path overflow")?;
    if count == 0 || need > data.len() {
        return Err("invalid CDR path node table".to_owned());
    }
    *total_nodes = total_nodes
        .checked_add(count)
        .ok_or("CDR path-node count overflow")?;
    if *total_nodes > MAX_NODES {
        return Err("CDR has too many path nodes".to_owned());
    }
    let [a, b, tx, d, e, ty] = transform;
    let mut points = Vec::with_capacity(count);
    for index in 0..count {
        let at = 4 + index * 8;
        let x = i32_at(data, at)? as f64 / UNITS_PER_MM;
        let y = i32_at(data, at + 4)? as f64 / UNITS_PER_MM;
        points.push([
            a * x + b * y + tx + page_w / 2.0,
            d * x + e * y + ty + page_h / 2.0,
        ]);
    }
    let types = &data[4 + count * 8..need];
    let mut paths = Vec::new();
    let mut beziers = Vec::new();
    let mut controls = Vec::new();
    let (mut start, mut current): (Option<Point>, Option<Point>) = (None, None);
    let mut closed = false;
    let finish = |paths: &mut Vec<Path>, beziers: &mut Vec<Bezier>, closed: &mut bool| {
        if !beziers.is_empty() {
            paths.push(Path {
                beziers: std::mem::take(beziers),
                closed: *closed,
            });
        }
        *closed = false;
    };
    for (point, node_type) in points.into_iter().zip(types.iter().copied()) {
        let command = node_type & 0xc0;
        let closes = node_type & 0x08 != 0;
        match command {
            0x00 => {
                finish(&mut paths, &mut beziers, &mut closed);
                controls.clear();
                start = Some(point);
                current = Some(point);
            }
            0x40 if current.is_some() => {
                beziers.push(line_bezier(current.unwrap(), point));
                current = Some(point);
                controls.clear();
                closed = closes;
            }
            0xc0 => controls.push(point),
            0x80 if current.is_some() => {
                let curve = if controls.len() >= 2 {
                    [
                        current.unwrap(),
                        controls[controls.len() - 2],
                        controls[controls.len() - 1],
                        point,
                    ]
                } else {
                    [current.unwrap(), current.unwrap(), point, point]
                };
                beziers.push(curve);
                current = Some(point);
                controls.clear();
                closed = closes;
            }
            _ => {}
        }
        if closes {
            if let (Some(current_point), Some(start_point)) = (current, start) {
                if current_point != start_point {
                    beziers.push(line_bezier(current_point, start_point));
                    current = start;
                }
            }
        }
    }
    finish(&mut paths, &mut beziers, &mut closed);
    Ok(paths)
}

fn object(
    node: &Node,
    layer: &str,
    styles: &BTreeMap<u32, ([u8; 3], f64, bool)>,
    page_w: f64,
    page_h: f64,
    inherited: Transform,
    total_nodes: &mut usize,
) -> Result<Object, String> {
    for loda in all(&node.children, b"loda") {
        let (kind, values) = args(&loda.payload)?;
        let Some(shape) = values.get(&0x1e) else {
            continue;
        };
        if kind != 3 {
            continue;
        }
        let outline_id = values
            .get(&0x0a)
            .and_then(|data| u32_at(data, 0).ok())
            .unwrap_or(0);
        let fill_id = values
            .get(&0x14)
            .and_then(|data| u32_at(data, 0).ok())
            .unwrap_or(0);
        let (mut color, width, hairline) =
            styles
                .get(&outline_id)
                .copied()
                .unwrap_or(([0, 0, 0], 0.0, false));
        if !width.is_finite() || width < 0.0 {
            return Err("invalid CDR outline width".to_owned());
        }
        if !styles.contains_key(&outline_id) && fill_id != 0 {
            color = [0, 0, 0];
        }
        let paths = path_data(
            shape,
            page_w,
            page_h,
            compose(inherited, transform(node)?),
            total_nodes,
        )?;
        if !paths.is_empty() {
            return Ok(Object {
                paths,
                layer: layer.to_owned(),
                rgb: color,
                width_mm: width,
                hairline,
            });
        }
    }
    Err("the CDR contains an unsupported non-curve object".to_owned())
}

#[allow(clippy::too_many_arguments)]
fn collect_objects(
    nodes: &[Node],
    layer: &str,
    styles: &BTreeMap<u32, ([u8; 3], f64, bool)>,
    page_w: f64,
    page_h: f64,
    inherited: Transform,
    depth: usize,
    objects: &mut Vec<Object>,
    total_nodes: &mut usize,
    total_paths: &mut usize,
    total_layer_bytes: &mut usize,
) -> Result<(), String> {
    if depth > MAX_DEPTH {
        return Err("CDR group nesting is too deep".to_owned());
    }
    for node in nodes {
        if &node.tag != b"LIST" {
            continue;
        }
        if &node.kind == b"obj " {
            if objects.len() >= MAX_OBJECTS {
                return Err("CDR has too many objects".to_owned());
            }
            *total_layer_bytes = total_layer_bytes
                .checked_add(layer.len())
                .ok_or("CDR layer-size overflow")?;
            if *total_layer_bytes > MAX_LAYER_BYTES {
                return Err("CDR reconstructed layer data exceeds the limit".to_owned());
            }
            let value = object(node, layer, styles, page_w, page_h, inherited, total_nodes)?;
            *total_paths = total_paths
                .checked_add(value.paths.len())
                .ok_or("CDR path-count overflow")?;
            if *total_paths > MAX_PATHS {
                return Err("CDR reconstructed data exceeds the limit".to_owned());
            }
            objects.push(value);
        } else if &node.kind == b"grp " {
            let group_transform = compose(inherited, transform(node)?);
            collect_objects(
                &node.children,
                layer,
                styles,
                page_w,
                page_h,
                group_transform,
                depth + 1,
                objects,
                total_nodes,
                total_paths,
                total_layer_bytes,
            )?;
        }
    }
    Ok(())
}

fn mcfg_dimensions(nodes: &[Node]) -> Result<(f64, f64), String> {
    let record = all(nodes, b"mcfg")
        .into_iter()
        .next()
        .ok_or("CDR RIFF has no measurable mcfg page dimensions")?;
    let width = i32_at(&record.payload, 12)? as f64 / UNITS_PER_MM;
    let height = i32_at(&record.payload, 16)? as f64 / UNITS_PER_MM;
    if !(width.is_finite()
        && height.is_finite()
        && 0.0 < width
        && width <= 10_000.0
        && 0.0 < height
        && height <= 10_000.0)
    {
        return Err("CDR mcfg page dimensions are invalid".to_owned());
    }
    Ok((width, height))
}

fn metadata_dimension(metadata: &str, tag: &str) -> Result<f64, String> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let start = metadata
        .find(&open)
        .ok_or("CDR package has no measurable page dimensions")?
        + open.len();
    let end = metadata[start..]
        .find(&close)
        .ok_or("CDR package has no measurable page dimensions")?
        + start;
    let value = metadata[start..end]
        .trim()
        .parse::<u64>()
        .map_err(|_| "invalid CDR page dimension")?;
    Ok(value as f64 / UNITS_PER_MM)
}

pub fn decode(riff: &[u8], metadata: &[u8]) -> Result<Drawing, String> {
    if riff.len() < 22 || &riff[..4] != b"RIFF" || &riff[8..12] != b"CDRF" {
        return Err("not a Corel CDRF RIFF stream".to_owned());
    }
    if u32_at(riff, 4)? as usize != riff.len() - 8 {
        return Err("invalid CDR RIFF size".to_owned());
    }
    let version = if &riff[12..16] == b"vrsn" {
        u16_at(riff, 20)?
    } else {
        0
    };
    if version != 1500 {
        return Err(format!(
            "native CDR reader supports version 15, not {version}"
        ));
    }
    let metadata = if metadata.is_empty() {
        None
    } else {
        Some(std::str::from_utf8(metadata).map_err(|_| "CDR metadata is not UTF-8")?)
    };
    let mut count = 0;
    let outer = records(riff, 12, riff.len(), None, &mut count, 0)?;
    let mut nodes = Vec::new();
    let mut expanded_total = 0;
    for node in outer {
        if &node.tag == b"LIST" && &node.kind == b"cmpr" {
            nodes.extend(decompress(&node, &mut count, &mut expanded_total)?);
        } else if &node.tag != b"vrsn" {
            nodes.push(node);
        }
    }
    let (width, height) = mcfg_dimensions(&nodes).or_else(|_| {
        let metadata = metadata.ok_or("CDR package has no measurable page dimensions")?;
        let width = metadata_dimension(metadata, "PageWidth")?;
        let height = metadata_dimension(metadata, "PageHeight")?;
        if width <= 0.0 || height <= 0.0 {
            return Err("CDR page dimensions must be positive".to_owned());
        }
        Ok((width, height))
    })?;
    let styles = outlines(&nodes);
    let pages: Vec<&Node> = nodes
        .iter()
        .filter(|node| &node.tag == b"LIST" && &node.kind == b"page")
        .collect();
    let drawing_pages: Vec<&Node> = pages
        .into_iter()
        .filter(|page| {
            all(&page.children, b"LIST")
                .iter()
                .any(|node| &node.kind == b"obj ")
        })
        .collect();
    if drawing_pages.len() != 1 {
        return Err(format!(
            "native CDR reader needs one drawing page, found {}",
            drawing_pages.len()
        ));
    }
    let layers: Vec<&Node> = all(&drawing_pages[0].children, b"LIST")
        .into_iter()
        .filter(|node| &node.kind == b"layr")
        .collect();
    let mut objects = Vec::new();
    let mut total_nodes = 0;
    let mut total_paths = 0usize;
    let mut total_layer_bytes = 0usize;
    for (index, layer) in layers.into_iter().enumerate() {
        let name = layer_name(layer, &format!("Layer {}", index + 1))?;
        total_layer_bytes = total_layer_bytes
            .checked_add(name.len())
            .ok_or("CDR layer-size overflow")?;
        if total_layer_bytes > MAX_LAYER_BYTES {
            return Err("CDR reconstructed layer data exceeds the limit".to_owned());
        }
        collect_objects(
            &layer.children,
            &name,
            &styles,
            width,
            height,
            [1.0, 0.0, 0.0, 0.0, 1.0, 0.0],
            0,
            &mut objects,
            &mut total_nodes,
            &mut total_paths,
            &mut total_layer_bytes,
        )?;
    }
    if objects.is_empty() {
        return Err("the CDR contains no supported curve objects".to_owned());
    }
    Ok(Drawing {
        width_mm: width,
        height_mm: height,
        version,
        objects,
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::{
        collect_objects, decode, inflate, layer_name, mcfg_dimensions, object, outlines, path_data,
        records, Node, MAX_LAYER_NAME_BYTES,
    };
    use flate2::{write::ZlibEncoder, Compression};
    use std::collections::BTreeMap;
    use std::io::Write;

    pub(crate) const LEGACY_RIFF_BYTES: &[u8] =
        include_bytes!("../tests/data/legacy_riff_v15_python.bin");
    const LEGACY_RIFF_LEN: usize = 1168;
    const LEGACY_RIFF_SHA256: &str =
        "883e1a0443104303f6e44f198c506058f0a38127ac374c39475f729ac295143f";

    const PYTHON_READER_CAPTURE_JSON: &[u8] =
        include_bytes!("../tests/data/python_reader_capture_v15.json");
    const PYTHON_READER_CAPTURE_LEN: usize = 3987;
    const PYTHON_READER_CAPTURE_SHA256: &str =
        "ccb99ac20fc49ac030008a9ba988bd3332d2e32c7b080826b5b4ef1461ed8bfa";

    fn sha256_hex(data: &[u8]) -> String {
        const K: [u32; 64] = [
            0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
            0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
            0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
            0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
            0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
            0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
            0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
            0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
            0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
            0xc67178f2,
        ];
        let mut h: [u32; 8] = [
            0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
            0x5be0cd19,
        ];
        let bit_len = (data.len() as u64) * 8;
        let mut padded = data.to_vec();
        padded.push(0x80);
        while (padded.len() % 64) != 56 {
            padded.push(0);
        }
        padded.extend_from_slice(&bit_len.to_be_bytes());
        for chunk in padded.chunks_exact(64) {
            let mut w = [0u32; 64];
            for (i, word) in chunk.chunks_exact(4).enumerate() {
                w[i] = u32::from_be_bytes([word[0], word[1], word[2], word[3]]);
            }
            for i in 16..64 {
                let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
                let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
                w[i] = w[i - 16]
                    .wrapping_add(s0)
                    .wrapping_add(w[i - 7])
                    .wrapping_add(s1);
            }
            let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
            for i in 0..64 {
                let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
                let ch = (e & f) ^ ((!e) & g);
                let temp1 = hh
                    .wrapping_add(s1)
                    .wrapping_add(ch)
                    .wrapping_add(K[i])
                    .wrapping_add(w[i]);
                let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
                let maj = (a & b) ^ (a & c) ^ (b & c);
                let temp2 = s0.wrapping_add(maj);
                hh = g;
                g = f;
                f = e;
                e = d.wrapping_add(temp1);
                d = c;
                c = b;
                b = a;
                a = temp1.wrapping_add(temp2);
            }
            h[0] = h[0].wrapping_add(a);
            h[1] = h[1].wrapping_add(b);
            h[2] = h[2].wrapping_add(c);
            h[3] = h[3].wrapping_add(d);
            h[4] = h[4].wrapping_add(e);
            h[5] = h[5].wrapping_add(f);
            h[6] = h[6].wrapping_add(g);
            h[7] = h[7].wrapping_add(hh);
        }
        let mut out = String::with_capacity(64);
        for word in h {
            out.push_str(&format!("{word:08x}"));
        }
        out
    }

    fn calibrate_fixtures(
        legacy_riff: &[u8],
        capture_json: &[u8],
    ) -> Result<serde_json::Value, String> {
        if legacy_riff.len() != LEGACY_RIFF_LEN {
            return Err(format!(
                "legacy RIFF length mismatch: expected {LEGACY_RIFF_LEN}, got {}",
                legacy_riff.len()
            ));
        }
        let riff_hash = sha256_hex(legacy_riff);
        if riff_hash != LEGACY_RIFF_SHA256 {
            return Err(format!(
                "legacy RIFF SHA-256 mismatch: expected {LEGACY_RIFF_SHA256}, got {riff_hash}"
            ));
        }
        if capture_json.len() != PYTHON_READER_CAPTURE_LEN {
            return Err(format!(
                "capture JSON length mismatch: expected {PYTHON_READER_CAPTURE_LEN}, got {}",
                capture_json.len()
            ));
        }
        let capture_hash = sha256_hex(capture_json);
        if capture_hash != PYTHON_READER_CAPTURE_SHA256 {
            return Err(format!(
                "capture JSON SHA-256 mismatch: expected {PYTHON_READER_CAPTURE_SHA256}, got {capture_hash}"
            ));
        }
        let value: serde_json::Value = serde_json::from_slice(capture_json)
            .map_err(|e| format!("invalid capture JSON: {e}"))?;
        let obj = value
            .as_object()
            .ok_or_else(|| "capture root must be a JSON object".to_owned())?;
        if obj.len() != 3
            || !obj.contains_key("about")
            || !obj.contains_key("errors")
            || !obj.contains_key("ok")
        {
            return Err("capture schema mismatch: expected keys about/errors/ok".to_owned());
        }
        let errors = obj["errors"]
            .as_object()
            .ok_or_else(|| "capture errors must be an object".to_owned())?;
        if errors.len() != 15 {
            return Err(format!(
                "capture errors count mismatch: expected 15, got {}",
                errors.len()
            ));
        }
        for (key, entry) in errors {
            let entry_obj = entry
                .as_object()
                .ok_or_else(|| format!("capture error entry `{key}` must be an object"))?;
            if entry_obj.len() != 2
                || !entry_obj.get("python").is_some_and(|v| v.is_string())
                || !entry_obj.get("rust").is_some_and(|v| v.is_string())
            {
                return Err(format!(
                    "capture error entry `{key}` schema mismatch: expected python/rust strings"
                ));
            }
        }
        let ok = obj["ok"]
            .as_object()
            .ok_or_else(|| "capture ok must be an object".to_owned())?;
        if ok.len() != 1 || !ok.contains_key("legacy_riff_no_metadata") {
            return Err("capture ok schema mismatch".to_owned());
        }
        Ok(value)
    }

    pub(crate) fn riff_chunk(tag: &[u8; 4], payload: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(8 + payload.len() + (payload.len() & 1));
        out.extend_from_slice(tag);
        out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        out.extend_from_slice(payload);
        if (payload.len() & 1) == 1 {
            out.push(0);
        }
        out
    }

    fn find_curve_loda_payload(riff: &[u8]) -> usize {
        let mut search_at = 0usize;
        while let Some(rel) = riff[search_at..].windows(4).position(|w| w == b"loda") {
            let loda_at = search_at + rel;
            let payload_at = loda_at + 8;
            if payload_at + 20 <= riff.len() {
                let kind =
                    u32::from_le_bytes(riff[payload_at + 16..payload_at + 20].try_into().unwrap());
                if kind == 3 {
                    return payload_at;
                }
            }
            search_at = loda_at + 4;
        }
        panic!("legacy CDR fixture has no curve object loda");
    }

    fn find_layer_end(
        data: &[u8],
        start: usize,
        end: usize,
        ancestors: &[usize],
    ) -> Option<(usize, Vec<usize>)> {
        let mut pos = start;
        while pos + 8 <= end {
            let length = u32::from_le_bytes(data[pos + 4..pos + 8].try_into().unwrap()) as usize;
            let stop = pos + 8 + length;
            if &data[pos..pos + 4] == b"LIST" && length >= 4 {
                let mut current = ancestors.to_vec();
                current.push(pos);
                if &data[pos + 8..pos + 12] == b"layr" {
                    return Some((stop, current));
                }
                if let Some(found) = find_layer_end(data, pos + 12, stop, &current) {
                    return Some(found);
                }
            }
            pos = stop + (length & 1);
        }
        None
    }

    pub(crate) fn malformed_invalid_loda(legacy: &[u8]) -> Vec<u8> {
        let mut data = legacy.to_vec();
        let payload_at = find_curve_loda_payload(&data);
        let total = u32::from_le_bytes(data[payload_at..payload_at + 4].try_into().unwrap());
        let offsets_at =
            u32::from_le_bytes(data[payload_at + 8..payload_at + 12].try_into().unwrap()) as usize;
        data[payload_at + offsets_at..payload_at + offsets_at + 4]
            .copy_from_slice(&(total + 1).to_le_bytes());
        data
    }

    pub(crate) fn malformed_overlap_loda(legacy: &[u8]) -> Vec<u8> {
        let mut data = legacy.to_vec();
        let payload_at = find_curve_loda_payload(&data);
        data[payload_at + 12..payload_at + 16].copy_from_slice(&20u32.to_le_bytes());
        data
    }

    pub(crate) fn malformed_missing_padding() -> Vec<u8> {
        let mut odd_body = Vec::new();
        odd_body.extend_from_slice(b"CDRF");
        odd_body.extend_from_slice(b"vrsn");
        odd_body.extend_from_slice(&3u32.to_le_bytes());
        odd_body.extend_from_slice(&1500u16.to_le_bytes());
        odd_body.push(b'x');
        let mut out = Vec::new();
        out.extend_from_slice(b"RIFF");
        out.extend_from_slice(&(odd_body.len() as u32).to_le_bytes());
        out.extend_from_slice(&odd_body);
        out
    }

    // Independent frozen depth limit (matching retired Python fixture `RIFF_DEPTH_LIMIT = 256`);
    // intentionally decoupled from production `MAX_DEPTH` so raising or removing the limit
    // cannot resize these test inputs.
    pub(crate) const FROZEN_RIFF_DEPTH_LIMIT: usize = 256;

    fn nested_nest_chunk(levels: usize) -> Vec<u8> {
        let mut nested = riff_chunk(b"JUNK", b"");
        for _ in 0..levels {
            let mut payload = Vec::with_capacity(4 + nested.len());
            payload.extend_from_slice(b"nest");
            payload.extend_from_slice(&nested);
            nested = riff_chunk(b"LIST", &payload);
        }
        nested
    }

    pub(crate) fn nested_riff_with_depth(levels: usize) -> Vec<u8> {
        let nested = nested_nest_chunk(levels);
        let mut body = Vec::new();
        body.extend_from_slice(b"CDRF");
        body.extend_from_slice(&riff_chunk(b"vrsn", &1500u16.to_le_bytes()));
        body.extend_from_slice(&nested);
        let mut out = Vec::new();
        out.extend_from_slice(b"RIFF");
        out.extend_from_slice(&(body.len() as u32).to_le_bytes());
        out.extend_from_slice(&body);
        out
    }

    pub(crate) fn malformed_nested_riff() -> Vec<u8> {
        nested_riff_with_depth(FROZEN_RIFF_DEPTH_LIMIT + 2)
    }

    pub(crate) fn legacy_riff_with_nested_list(levels: usize) -> Vec<u8> {
        let nested = nested_nest_chunk(levels);
        let mut out = Vec::with_capacity(LEGACY_RIFF_BYTES.len() + nested.len());
        out.extend_from_slice(LEGACY_RIFF_BYTES);
        out.extend_from_slice(&nested);
        let riff_len = (out.len() - 8) as u32;
        out[4..8].copy_from_slice(&riff_len.to_le_bytes());
        out
    }

    pub(crate) fn malformed_mixed_object(legacy: &[u8]) -> Vec<u8> {
        let (insertion, ancestors) =
            find_layer_end(legacy, 12, legacy.len(), &[]).expect("legacy CDR has a layr list");
        let unsupported_object = riff_chunk(b"LIST", b"obj ");
        let added = unsupported_object.len();
        let mut mixed = Vec::with_capacity(legacy.len() + added);
        mixed.extend_from_slice(&legacy[..insertion]);
        mixed.extend_from_slice(&unsupported_object);
        mixed.extend_from_slice(&legacy[insertion..]);
        let riff_len = u32::from_le_bytes(mixed[4..8].try_into().unwrap()) + added as u32;
        mixed[4..8].copy_from_slice(&riff_len.to_le_bytes());
        for record_at in ancestors {
            let adjusted_at = record_at + if record_at >= insertion { added } else { 0 };
            let length_at = adjusted_at + 4;
            let old_len = u32::from_le_bytes(mixed[length_at..length_at + 4].try_into().unwrap());
            mixed[length_at..length_at + 4]
                .copy_from_slice(&(old_len + added as u32).to_le_bytes());
        }
        mixed
    }

    pub(crate) fn malformed_no_pages() -> Vec<u8> {
        let mut body = Vec::new();
        body.extend_from_slice(b"CDRF");
        body.extend_from_slice(&riff_chunk(b"vrsn", &1500u16.to_le_bytes()));
        let mut out = Vec::new();
        out.extend_from_slice(b"RIFF");
        out.extend_from_slice(&(body.len() as u32).to_le_bytes());
        out.extend_from_slice(&body);
        out
    }

    #[test]
    fn style_table_list_is_opaque_not_fake_riff_children() {
        let mut data = Vec::new();
        data.extend_from_slice(b"LIST");
        data.extend_from_slice(&12u32.to_le_bytes());
        data.extend_from_slice(b"stlt");
        data.extend_from_slice(&[5, 0, 0, 0, 2, 0, 0, 0]);
        let mut count = 0;
        let nodes = records(&data, 0, data.len(), None, &mut count, 0).unwrap();
        assert_eq!(nodes.len(), 1);
        assert_eq!(&nodes[0].kind, b"stlt");
        assert!(nodes[0].children.is_empty());
        assert_eq!(&nodes[0].payload[..4], b"stlt");
    }

    #[test]
    fn mcfg_dimensions_are_available_without_package_metadata() {
        let mut payload = vec![0u8; 20];
        payload[12..16].copy_from_slice(&3_810_000i32.to_le_bytes());
        payload[16..20].copy_from_slice(&5_715_000i32.to_le_bytes());
        let nodes = vec![Node {
            tag: *b"mcfg",
            kind: [0; 4],
            payload,
            children: Vec::new(),
        }];
        assert_eq!(mcfg_dimensions(&nodes).unwrap(), (381.0, 571.5));
    }

    #[test]
    fn real_v15_outline_presence_uses_bit_zero_not_scale_bit() {
        fn outline_node(id: u32, line_type: u16, width: i32, rgb: u32) -> Node {
            let mut payload = vec![0u8; 88];
            payload[..4].copy_from_slice(&id.to_le_bytes());
            payload[4..8].copy_from_slice(&1u32.to_le_bytes());
            payload[12..14].copy_from_slice(&line_type.to_le_bytes());
            payload[18..22].copy_from_slice(&width.to_le_bytes());
            payload[76..78].copy_from_slice(&5u16.to_le_bytes());
            payload[84..88].copy_from_slice(&rgb.to_le_bytes());
            Node {
                tag: *b"outl",
                kind: [0; 4],
                payload,
                children: Vec::new(),
            }
        }
        let nodes = vec![
            outline_node(1, 0x0002, 1323, 0x00ff0000),
            outline_node(2, 0x0001, 0, 0),
        ];
        let got = outlines(&nodes);
        assert_eq!(got.get(&1), Some(&([255, 0, 0], 0.1323, false)));
        assert!(!got.contains_key(&2));
    }

    #[test]
    fn grouped_object_is_visited_by_the_native_collector() {
        let object_node = Node {
            tag: *b"LIST",
            kind: *b"obj ",
            payload: Vec::new(),
            children: Vec::new(),
        };
        let group = Node {
            tag: *b"LIST",
            kind: *b"grp ",
            payload: Vec::new(),
            children: vec![object_node],
        };
        let mut objects = Vec::new();
        let mut total_nodes = 0;
        let mut total_paths = 0;
        let mut total_layer_bytes = 0;
        let error = collect_objects(
            &[group],
            "Layer 1",
            &Default::default(),
            381.0,
            571.5,
            [1.0, 0.0, 0.0, 0.0, 1.0, 0.0],
            0,
            &mut objects,
            &mut total_nodes,
            &mut total_paths,
            &mut total_layer_bytes,
        )
        .unwrap_err();
        assert!(error.contains("unsupported non-curve object"));
    }

    #[test]
    fn move_close_starts_a_new_open_subpath_without_a_chord() {
        let points = [(0i32, 0i32), (100_000, 0), (200_000, 0), (300_000, 0)];
        let mut data = Vec::new();
        data.extend_from_slice(&(points.len() as u16).to_le_bytes());
        data.extend_from_slice(&[0, 0]);
        for (x, y) in points {
            data.extend_from_slice(&x.to_le_bytes());
            data.extend_from_slice(&y.to_le_bytes());
        }
        data.extend_from_slice(&[0x00, 0x40, 0x08, 0x40]);
        let mut total = 0;
        let paths = path_data(&data, 0.0, 0.0, [1.0, 0.0, 0.0, 0.0, 1.0, 0.0], &mut total).unwrap();
        assert_eq!(paths.len(), 2);
        assert!(paths.iter().all(|path| !path.closed));
        assert!(paths.iter().all(|path| path.beziers.len() == 1));
        assert_eq!(paths[0].beziers[0][3], [10.0, 0.0]);
        assert_eq!(paths[1].beziers[0][0], [20.0, 0.0]);
    }

    #[test]
    fn inflate_stops_at_the_explicit_expansion_limit() {
        let mut encoder = ZlibEncoder::new(Vec::new(), Compression::best());
        encoder.write_all(&vec![0u8; 4096]).unwrap();
        let compressed = encoder.finish().unwrap();
        assert!(inflate(&compressed, 1024).is_err());
    }

    #[test]
    fn oversized_layer_names_are_rejected_before_decoding() {
        let raw = vec![b'a'; MAX_LAYER_NAME_BYTES + 2];
        let total = 28 + raw.len();
        let mut payload = Vec::with_capacity(total);
        payload.extend_from_slice(&(total as u32).to_le_bytes());
        payload.extend_from_slice(&1u32.to_le_bytes());
        payload.extend_from_slice(&20u32.to_le_bytes());
        payload.extend_from_slice(&24u32.to_le_bytes());
        payload.extend_from_slice(&0u32.to_le_bytes());
        payload.extend_from_slice(&28u32.to_le_bytes());
        payload.extend_from_slice(&0x03e8u32.to_le_bytes());
        payload.extend_from_slice(&raw);
        let layer = Node {
            tag: *b"LIST",
            kind: *b"layr",
            payload: Vec::new(),
            children: vec![Node {
                tag: *b"loda",
                kind: [0; 4],
                payload,
                children: Vec::new(),
            }],
        };
        assert!(layer_name(&layer, "Layer 1").is_err());
    }

    #[test]
    fn unsupported_objects_are_not_silently_dropped() {
        let node = Node {
            tag: *b"LIST",
            kind: *b"obj ",
            payload: Vec::new(),
            children: Vec::new(),
        };
        let mut total_nodes = 0;
        assert!(object(
            &node,
            "Layer 1",
            &Default::default(),
            100.0,
            80.0,
            [1.0, 0.0, 0.0, 0.0, 1.0, 0.0],
            &mut total_nodes,
        )
        .is_err());
    }

    #[test]
    fn test_20_fixture_calibration_pins_counts_schema_and_hashes_and_rejects_tampering() {
        let capture = calibrate_fixtures(LEGACY_RIFF_BYTES, PYTHON_READER_CAPTURE_JSON)
            .expect("tracked public fixtures must match pinned lengths, schema, and SHA-256");
        assert_eq!(capture["errors"].as_object().unwrap().len(), 15);
        assert_eq!(capture["ok"].as_object().unwrap().len(), 1);

        // Truncated legacy RIFF fails calibration.
        let truncated_riff = &LEGACY_RIFF_BYTES[..LEGACY_RIFF_BYTES.len() - 1];
        assert!(calibrate_fixtures(truncated_riff, PYTHON_READER_CAPTURE_JSON).is_err());

        // Single-byte edited legacy RIFF fails calibration.
        let mut edited_riff = LEGACY_RIFF_BYTES.to_vec();
        edited_riff[0] ^= 0x01;
        assert!(calibrate_fixtures(&edited_riff, PYTHON_READER_CAPTURE_JSON).is_err());

        // Truncated capture JSON fails calibration.
        let truncated_json = &PYTHON_READER_CAPTURE_JSON[..PYTHON_READER_CAPTURE_JSON.len() - 1];
        assert!(calibrate_fixtures(LEGACY_RIFF_BYTES, truncated_json).is_err());

        // Single-byte edited capture JSON fails calibration.
        let mut edited_json = PYTHON_READER_CAPTURE_JSON.to_vec();
        edited_json[10] ^= 0x01;
        assert!(calibrate_fixtures(LEGACY_RIFF_BYTES, &edited_json).is_err());
    }

    #[test]
    fn test_20_legacy_fixture_matches_hand_derived_drawing_and_frozen_python_capture() {
        let capture = calibrate_fixtures(LEGACY_RIFF_BYTES, PYTHON_READER_CAPTURE_JSON)
            .expect("fixtures calibrated");
        let drawing = decode(LEGACY_RIFF_BYTES, b"").expect("legacy fixture decodes");

        // Compare hand-derived literals independently before comparing against frozen capture.
        assert_eq!(drawing.width_mm, 100.0);
        assert_eq!(drawing.height_mm, 80.0);
        assert_eq!(drawing.version, 1500);
        assert_eq!(drawing.objects.len(), 2);

        let layers: Vec<&str> = drawing.objects.iter().map(|o| o.layer.as_str()).collect();
        assert_eq!(layers, vec!["Cut", "Outline"]);

        let rgbs: Vec<[u8; 3]> = drawing.objects.iter().map(|o| o.rgb).collect();
        assert_eq!(rgbs, vec![[255, 0, 0], [0, 0, 255]]);

        let widths: Vec<f64> = drawing.objects.iter().map(|o| o.width_mm).collect();
        assert_eq!(widths, vec![0.0762, 0.0762]);
        assert!(drawing.objects.iter().all(|o| o.hairline));

        let closed: Vec<bool> = drawing
            .objects
            .iter()
            .flat_map(|o| o.paths.iter().map(|p| p.closed))
            .collect();
        assert_eq!(closed, vec![false, true]);

        assert_eq!(
            drawing.objects[0].paths[0].beziers,
            vec![[[10.0, 20.0], [20.0, 35.0], [30.0, 5.0], [40.0, 20.0]]]
        );
        assert_eq!(
            drawing.objects[1].paths[0].beziers[1],
            [[70.0, 15.0], [70.0, 25.0], [70.0, 35.0], [70.0, 45.0]]
        );

        let actual_json = serde_json::to_value(&drawing).expect("drawing serializes to JSON");
        assert_eq!(actual_json, capture["ok"]["legacy_riff_no_metadata"]);
    }

    #[test]
    fn test_20_malformed_riff_reasons_match_all_recorded_python_capture_rows() {
        let capture = calibrate_fixtures(LEGACY_RIFF_BYTES, PYTHON_READER_CAPTURE_JSON)
            .expect("fixtures calibrated");
        let captured_errors = capture["errors"].as_object().unwrap();

        let truncated = LEGACY_RIFF_BYTES[..LEGACY_RIFF_BYTES.len() - 1].to_vec();
        let invalid_loda = malformed_invalid_loda(LEGACY_RIFF_BYTES);
        let overlap_loda = malformed_overlap_loda(LEGACY_RIFF_BYTES);
        let missing_padding = malformed_missing_padding();
        let nested = malformed_nested_riff();
        let mixed_object = malformed_mixed_object(LEGACY_RIFF_BYTES);
        let no_pages = malformed_no_pages();

        // Three explicitly recorded non-routing compatibility divergences between the
        // retired Python reader and the Rust reader.
        let divergences: BTreeMap<&str, &str> = BTreeMap::from([
            ("truncated/no_metadata", "invalid CDR RIFF size"),
            ("truncated/bad_utf8_metadata", "invalid CDR RIFF size"),
            (
                "no_pages/no_metadata",
                "CDR package has no measurable page dimensions",
            ),
        ]);

        // All 14 malformed-input literal reasons (7 malformed inputs x 2 metadata variants).
        let literal_expected_14: BTreeMap<&str, &str> = BTreeMap::from([
            (
                "invalid_loda/bad_utf8_metadata",
                "CDR metadata is not UTF-8",
            ),
            (
                "invalid_loda/no_metadata",
                "invalid CDR loda argument offset",
            ),
            (
                "missing_padding/bad_utf8_metadata",
                "CDR metadata is not UTF-8",
            ),
            (
                "missing_padding/no_metadata",
                "CDR record is missing its padding byte",
            ),
            (
                "mixed_object/bad_utf8_metadata",
                "CDR metadata is not UTF-8",
            ),
            (
                "mixed_object/no_metadata",
                "the CDR contains an unsupported non-curve object",
            ),
            ("nested/bad_utf8_metadata", "CDR metadata is not UTF-8"),
            ("nested/no_metadata", "CDR RIFF nesting is too deep"),
            ("no_pages/bad_utf8_metadata", "CDR metadata is not UTF-8"),
            (
                "no_pages/no_metadata",
                "CDR package has no measurable page dimensions",
            ),
            (
                "overlap_loda/bad_utf8_metadata",
                "CDR metadata is not UTF-8",
            ),
            (
                "overlap_loda/no_metadata",
                "invalid CDR loda argument table",
            ),
            ("truncated/bad_utf8_metadata", "invalid CDR RIFF size"),
            ("truncated/no_metadata", "invalid CDR RIFF size"),
        ]);
        assert_eq!(literal_expected_14.len(), 14);

        let malformed_cases: [(&str, &[u8]); 7] = [
            ("truncated", &truncated),
            ("invalid_loda", &invalid_loda),
            ("overlap_loda", &overlap_loda),
            ("missing_padding", &missing_padding),
            ("nested", &nested),
            ("mixed_object", &mixed_object),
            ("no_pages", &no_pages),
        ];

        let mut checked_keys = Vec::new();
        for (name, data) in malformed_cases {
            for (meta_name, metadata) in [
                ("no_metadata", &b""[..]),
                ("bad_utf8_metadata", &b"\xff"[..]),
            ] {
                let key = format!("{name}/{meta_name}");
                let actual = match decode(data, metadata) {
                    Err(reason) => reason,
                    Ok(_) => "<decoded>".to_owned(),
                };
                let literal = literal_expected_14[key.as_str()];
                assert_eq!(actual, literal, "literal mismatch for {key}");

                let entry = captured_errors
                    .get(&key)
                    .unwrap_or_else(|| panic!("missing capture key {key}"));
                let expected_from_capture = divergences
                    .get(key.as_str())
                    .copied()
                    .unwrap_or_else(|| entry["python"].as_str().unwrap());
                assert_eq!(
                    actual, expected_from_capture,
                    "capture parity mismatch for {key}"
                );
                assert_eq!(
                    entry["rust"].as_str().unwrap(),
                    actual,
                    "recorded rust reason mismatch for {key}"
                );
                checked_keys.push(key);
            }
        }
        assert_eq!(checked_keys.len(), 14);

        // Also check the 15th row in capture["errors"] so zero fixture rows are skipped.
        let legacy_bad_utf8 = match decode(LEGACY_RIFF_BYTES, b"\xff") {
            Err(reason) => reason,
            Ok(_) => panic!("expected bad UTF-8 metadata refusal"),
        };
        assert_eq!(legacy_bad_utf8, "CDR metadata is not UTF-8");
        assert_eq!(
            captured_errors["legacy/bad_utf8_metadata"]["python"]
                .as_str()
                .unwrap(),
            legacy_bad_utf8
        );
        assert_eq!(
            captured_errors["legacy/bad_utf8_metadata"]["rust"]
                .as_str()
                .unwrap(),
            legacy_bad_utf8
        );
        checked_keys.push("legacy/bad_utf8_metadata".to_owned());
        assert_eq!(checked_keys.len(), captured_errors.len());
    }

    #[test]
    fn test_20_riff_depth_boundary_uses_frozen_limit_and_allows_valid_boundary() {
        // Valid boundary control at the frozen 256-level limit: RIFF tree parsing succeeds
        // on a complete drawing and does not hit the nesting-depth refusal.
        let valid_at_limit = legacy_riff_with_nested_list(FROZEN_RIFF_DEPTH_LIMIT);
        let drawing = decode(&valid_at_limit, b"")
            .expect("256 nested LIST levels must succeed at the depth boundary");
        assert_eq!(drawing.width_mm, 100.0);
        assert_eq!(drawing.height_mm, 80.0);
        assert_eq!(drawing.version, 1500);
        assert_eq!(drawing.objects.len(), 2);

        let pageless_at_limit = nested_riff_with_depth(FROZEN_RIFF_DEPTH_LIMIT);
        let mut count = 0;
        assert!(records(
            &pageless_at_limit,
            12,
            pageless_at_limit.len(),
            None,
            &mut count,
            0,
        )
        .is_ok());
        assert_eq!(
            decode(&pageless_at_limit, b"").err().as_deref(),
            Some("CDR package has no measurable page dimensions")
        );

        // Independent fixed over-limit inputs (257 and 258 levels): must refuse with the
        // RIFF nesting-depth error regardless of any change to production `MAX_DEPTH`.
        for over_levels in [FROZEN_RIFF_DEPTH_LIMIT + 1, FROZEN_RIFF_DEPTH_LIMIT + 2] {
            let over_legacy = legacy_riff_with_nested_list(over_levels);
            assert_eq!(
                decode(&over_legacy, b"").err().as_deref(),
                Some("CDR RIFF nesting is too deep"),
                "valid drawing + {over_levels} LIST levels must refuse"
            );

            let over_pageless = nested_riff_with_depth(over_levels);
            assert_eq!(
                decode(&over_pageless, b"").err().as_deref(),
                Some("CDR RIFF nesting is too deep"),
                "pageless RIFF + {over_levels} LIST levels must refuse"
            );
        }
    }
}
