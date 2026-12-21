// SPDX-License-Identifier: GPL-3.0-or-later
//! Active viewport construction planes are table changes in the ONE document history.
//! OURS: reserved document text, indexed by the existing saved-layout pane slot.
use crate::{Document, Error, Result, Transaction};
/// Origin, X, Y, Z; unit, orthogonal, right-handed axes.
pub type ViewportCPlane = [[f64; 3]; 4];
const KEY: &str = "Narwhal3D:ViewportCPlanes";
fn valid(p: &ViewportCPlane) -> bool {
    let dot = |a: [f64; 3], b: [f64; 3]| (0..3).map(|k| a[k] * b[k]).sum::<f64>();
    p.iter().flatten().all(|v| v.is_finite())
        && p[1..].iter().all(|v| (dot(*v, *v) - 1.0).abs() < 1e-9)
        && dot(p[1], p[2]).abs() < 1e-9
        && (0..3).all(|k| {
            let (i, j) = ((k + 1) % 3, (k + 2) % 3);
            (p[1][i] * p[2][j] - p[1][j] * p[2][i] - p[3][k]).abs() < 1e-9
        })
}
fn read(text: &[(String, String)]) -> Option<Vec<ViewportCPlane>> {
    let raw = &text.iter().find(|(k, _)| k == KEY)?.1;
    let planes: Vec<ViewportCPlane> = serde_json::from_str(raw).ok()?;
    (!planes.is_empty() && planes.len() <= 64 && planes.iter().all(valid)).then_some(planes)
}
fn write(text: &mut Vec<(String, String)>, planes: &[ViewportCPlane]) {
    let raw = serde_json::to_string(planes).expect("validated finite CPlanes");
    if let Some((_, value)) = text.iter_mut().find(|(k, _)| k == KEY) {
        *value = raw;
    } else {
        text.push((KEY.into(), raw));
    }
}
impl Document {
    pub fn viewport_cplanes(&self) -> Option<Vec<ViewportCPlane>> {
        read(&self.document_text)
    }
    /// Bind the current host planes before the first CPlane edit. This metadata alone
    /// is not an edit; the subsequent transaction records both old and new planes.
    pub fn bind_viewport_cplanes(&mut self, planes: &[ViewportCPlane]) -> Result<()> {
        if planes.is_empty() || planes.len() > 64 || !planes.iter().all(valid) {
            return Err(Error::new("refused: invalid viewport construction planes"));
        }
        write(&mut self.document_text, planes);
        Ok(())
    }
}
impl Transaction<'_> {
    /// One active CPlane edit shares the exact same history as solids and properties.
    pub fn set_viewport_cplane(&mut self, pane: usize, plane: ViewportCPlane) -> Result<()> {
        if !valid(&plane) {
            return Err(Error::new("refused: invalid viewport construction plane"));
        }
        self.change_tables(|t| {
            let mut planes = read(&t.document_text)
                .ok_or_else(|| Error::new("refused: viewport construction planes are not bound"))?;
            let value = planes
                .get_mut(pane)
                .ok_or_else(|| Error::new("refused: no such viewport"))?;
            *value = plane;
            write(&mut t.document_text, &planes);
            Ok(())
        })
    }
}
