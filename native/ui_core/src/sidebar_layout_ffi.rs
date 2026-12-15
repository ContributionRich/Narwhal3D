//! C ABI for the left tool palette layout (sidebar-layout ABI 1, A4).
//!
//! One JSON request in, one JSON reply out, with the two-call sizing protocol
//! of `narwhal_ui_content_read`: call with a null `output` to learn
//! `*required`, then again with a buffer of exactly that capacity.
//!
//! Ops (all metrics explicit; rects `[x0,y0,x1,y1]`, cells `[i,x0,y0,x1,y1]`):
//! - 0 `tooltip_box_at` {pointer|null, widths, linecount, window, scale} -> rect|null
//! - 1 `sidebar_tooltip_layout` {cell, text_width, window, gap, pad, line_height} -> rect
//! - 2 `flyout_popup_layout` {anchor, count, window, columns, cell, gap, margin,
//!   title_h, overlap} -> {panel, title, cells}
//! - 3 `sidebar_columns` {width, cell} -> int
//! - 4 `sidebar_grid_x` {width, columns, cell} -> number
//! - 5 `sidebar_rows` {n, columns} -> int
//! - 6 `sidebar_height` {n, columns, cell} -> number
//! - 7 `sidebar_cells` {n, x0, y_top, columns >= 1, cell} -> cells
//! - 8 `sidebar_flyout_box` {cell, pad, mark, hot} -> rect
//! - 9 `sidebar_action_at` {x, y, cells, links, pad, mark, hot} -> [i, "command"|"flyout"]|null
//! - 10 `hit_cells` {x, y, cells} -> int|null
//!
//! Status: 0 ok, 1 bad pointer/arguments, 2 malformed request, 3 size limit.

use crate::sidebar_layout::*;
use serde_json::{json, Value};

const MAX_BYTES: usize = 1024 * 1024;
const MAX_CELLS: i64 = 100_000;

type R<T> = Result<T, u32>;

fn num(v: &Value, key: &str) -> R<f64> {
    v.get(key)
        .and_then(Value::as_f64)
        .filter(|f| f.is_finite())
        .ok_or(2u32)
}

fn int(v: &Value, key: &str) -> R<i64> {
    v.get(key).and_then(Value::as_i64).ok_or(2u32)
}

fn pair(v: &Value) -> R<[f64; 2]> {
    match v.as_array().map(Vec::as_slice) {
        Some([a, b]) => Ok([
            a.as_f64().filter(|f| f.is_finite()).ok_or(2u32)?,
            b.as_f64().filter(|f| f.is_finite()).ok_or(2u32)?,
        ]),
        _ => Err(2),
    }
}

fn rect_of(v: &Value) -> R<Rect> {
    let a = v.as_array().ok_or(2u32)?;
    if a.len() != 4 {
        return Err(2);
    }
    let mut r = [0.0; 4];
    for (k, item) in a.iter().enumerate() {
        r[k] = item.as_f64().filter(|f| f.is_finite()).ok_or(2u32)?;
    }
    Ok(r)
}

fn cell_of(v: &Value) -> R<Cell> {
    let a = v.as_array().ok_or(2u32)?;
    if a.len() != 5 {
        return Err(2);
    }
    let index = a[0].as_i64().ok_or(2u32)?;
    let rect = rect_of(&Value::Array(a[1..].to_vec()))?;
    Ok(Cell { index, rect })
}

fn cells_of(v: &Value) -> R<Vec<Cell>> {
    v.as_array().ok_or(2u32)?.iter().map(cell_of).collect()
}

fn cell_json(c: &Cell) -> Value {
    json!([c.index, c.rect[0], c.rect[1], c.rect[2], c.rect[3]])
}

fn cells_json(cells: &[Cell]) -> Value {
    Value::Array(cells.iter().map(cell_json).collect())
}

fn count(v: &Value, key: &str) -> R<i64> {
    let n = int(v, key)?;
    if n > MAX_CELLS {
        return Err(3);
    }
    Ok(n)
}

pub(crate) fn request(op: u32, q: &Value) -> R<Value> {
    Ok(match op {
        0 => {
            let pointer = match q.get("pointer") {
                Some(Value::Null) => None,
                Some(p) => Some(pair(p)?),
                None => return Err(2),
            };
            let widths: Vec<f64> = q
                .get("widths")
                .and_then(Value::as_array)
                .ok_or(2u32)?
                .iter()
                .map(|w| w.as_f64().filter(|f| f.is_finite()).ok_or(2u32))
                .collect::<R<_>>()?;
            let window = pair(q.get("window").ok_or(2u32)?)?;
            match tooltip_box_at(
                pointer,
                &widths,
                int(q, "linecount")?,
                window,
                num(q, "scale")?,
            ) {
                Some(r) => json!(r),
                None => Value::Null,
            }
        }
        1 => json!(sidebar_tooltip_layout(
            &cell_of(q.get("cell").ok_or(2u32)?)?.rect,
            num(q, "text_width")?,
            pair(q.get("window").ok_or(2u32)?)?,
            num(q, "gap")?,
            num(q, "pad")?,
            num(q, "line_height")?,
        )),
        2 => {
            let layout = flyout_popup_layout(
                pair(q.get("anchor").ok_or(2u32)?)?,
                count(q, "count")?,
                pair(q.get("window").ok_or(2u32)?)?,
                FlyoutMetrics {
                    columns: int(q, "columns")?,
                    cell: num(q, "cell")?,
                    gap: num(q, "gap")?,
                    margin: num(q, "margin")?,
                    title_h: num(q, "title_h")?,
                    overlap: num(q, "overlap")?,
                },
            );
            json!({"panel": layout.panel, "title": layout.title,
                   "cells": cells_json(&layout.cells)})
        }
        3 => json!(sidebar_columns(num(q, "width")?, num(q, "cell")?)),
        4 => json!(sidebar_grid_x(
            num(q, "width")?,
            int(q, "columns")?,
            num(q, "cell")?
        )),
        5 => json!(sidebar_rows(int(q, "n")?, int(q, "columns")?)),
        6 => json!(sidebar_height(
            int(q, "n")?,
            int(q, "columns")?,
            num(q, "cell")?
        )),
        7 => {
            let columns = int(q, "columns")?;
            if columns < 1 {
                return Err(2);
            }
            cells_json(&sidebar_cells(
                count(q, "n")?,
                num(q, "x0")?,
                num(q, "y_top")?,
                columns,
                num(q, "cell")?,
            ))
        }
        8 => json!(sidebar_flyout_box(
            &cell_of(q.get("cell").ok_or(2u32)?)?.rect,
            num(q, "pad")?,
            num(q, "mark")?,
            num(q, "hot")?,
        )),
        9 => {
            let links: Vec<bool> = q
                .get("links")
                .and_then(Value::as_array)
                .ok_or(2u32)?
                .iter()
                .map(|b| b.as_bool().ok_or(2u32))
                .collect::<R<_>>()?;
            match sidebar_action_at(
                num(q, "x")?,
                num(q, "y")?,
                &cells_of(q.get("cells").ok_or(2u32)?)?,
                &links,
                num(q, "pad")?,
                num(q, "mark")?,
                num(q, "hot")?,
            ) {
                Some((i, Part::Command)) => json!([i, "command"]),
                Some((i, Part::Flyout)) => json!([i, "flyout"]),
                None => Value::Null,
            }
        }
        10 => match hit_cells(
            num(q, "x")?,
            num(q, "y")?,
            &cells_of(q.get("cells").ok_or(2u32)?)?,
        ) {
            Some(i) => json!(i),
            None => Value::Null,
        },
        _ => return Err(2),
    })
}

#[no_mangle]
pub extern "C" fn narwhal_ui_sidebar_layout_abi() -> u32 {
    1
}

/// # Safety
/// `input` must be readable for `input_len` bytes; `output`, when nonnull, must
/// be writable for `capacity` bytes and must not overlap `input`; `required`
/// must be a writable `usize`.
#[no_mangle]
pub unsafe extern "C" fn narwhal_ui_sidebar_layout_query(
    op: u32,
    input: *const u8,
    input_len: usize,
    output: *mut u8,
    capacity: usize,
    required: *mut usize,
) -> u32 {
    if required.is_null()
        || input.is_null()
        || input_len == 0
        || (output.is_null() && capacity != 0)
    {
        return 1;
    }
    unsafe { *required = 0 };
    if input_len > MAX_BYTES || capacity > MAX_BYTES {
        return 3;
    }
    let input = unsafe { std::slice::from_raw_parts(input, input_len) };
    let Ok(query) = serde_json::from_slice::<Value>(input) else {
        return 2;
    };
    let bytes = match request(op, &query) {
        Ok(v) => v.to_string().into_bytes(),
        Err(status) => return status,
    };
    unsafe { *required = bytes.len() };
    if output.is_null() {
        return 0;
    }
    if capacity < bytes.len() {
        return 3;
    }
    unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), output, bytes.len()) };
    0
}
