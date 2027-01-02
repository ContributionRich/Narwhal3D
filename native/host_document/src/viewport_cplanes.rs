// SPDX-License-Identifier: GPL-3.0-or-later
//! Active viewport construction planes are table changes in the ONE document history.
//! OURS: reserved document text, indexed by the existing saved-layout pane slot.
use crate::{Document, Error, Result, Transaction};
/// Origin, X, Y, Z; unit, orthogonal, right-handed axes.
pub type ViewportCPlane = [[f64; 3]; 4];
const KEY: &str = "Narwhal3D:ViewportCPlanes";
pub(crate) fn valid(p: &ViewportCPlane) -> bool {
    let dot = |a: [f64; 3], b: [f64; 3]| (0..3).map(|k| a[k] * b[k]).sum::<f64>();
    p.iter().flatten().all(|v| v.is_finite())
        && p[1..].iter().all(|v| (dot(*v, *v) - 1.0).abs() < 1e-9)
        && dot(p[1], p[2]).abs() < 1e-9
        && (0..3).all(|k| {
            let (i, j) = ((k + 1) % 3, (k + 2) % 3);
            (p[1][i] * p[2][j] - p[1][j] * p[2][i] - p[3][k]).abs() < 1e-9
        })
}
pub(crate) fn read_planes(text: &[(String, String)]) -> Option<Vec<ViewportCPlane>> {
    let raw = &text.iter().find(|(k, _)| k == KEY)?.1;
    let planes: Vec<ViewportCPlane> = serde_json::from_str(raw).ok()?;
    (!planes.is_empty() && planes.len() <= 64 && planes.iter().all(valid)).then_some(planes)
}
pub(crate) fn write_planes(text: &mut Vec<(String, String)>, planes: &[ViewportCPlane]) {
    let raw = serde_json::to_string(planes).expect("validated finite CPlanes");
    if let Some((_, value)) = text.iter_mut().find(|(k, _)| k == KEY) {
        *value = raw;
    } else {
        text.push((KEY.into(), raw));
    }
}
impl Document {
    pub fn viewport_cplanes(&self) -> Option<Vec<ViewportCPlane>> {
        read_planes(&self.document_text)
    }
    /// Bind the current host planes before the first CPlane edit. This metadata alone
    /// is not an edit; the subsequent transaction records both old and new planes.
    pub fn bind_viewport_cplanes(&mut self, planes: &[ViewportCPlane]) -> Result<()> {
        if planes.is_empty() || planes.len() > 64 || !planes.iter().all(valid) {
            return Err(Error::new("refused: invalid viewport construction planes"));
        }
        write_planes(&mut self.document_text, planes);
        Ok(())
    }
    /// The planes of viewports that take the place of all earlier ones. None of them
    /// follows an object (`viewport_mplanes`): the links were those of the earlier ones.
    pub fn replace_viewport_cplanes(&mut self, planes: &[ViewportCPlane]) -> Result<()> {
        self.bind_viewport_cplanes(planes)?;
        crate::viewport_mplanes::unlink_all(&mut self.document_text);
        Ok(())
    }
}
impl Transaction<'_> {
    /// One active CPlane edit shares the exact same history as solids and properties.
    /// A plane that followed an object (`viewport_mplanes`) no longer does.
    pub fn set_viewport_cplane(&mut self, pane: usize, plane: ViewportCPlane) -> Result<()> {
        if !valid(&plane) {
            return Err(Error::new("refused: invalid viewport construction plane"));
        }
        self.change_tables(|t| {
            place(&mut t.document_text, pane, plane)?;
            crate::viewport_mplanes::link(&mut t.document_text, pane, None);
            Ok(())
        })
    }
}
/// `pane` gets the valid `plane`; returns the one it had.
pub(crate) fn place(
    text: &mut Vec<(String, String)>,
    pane: usize,
    plane: ViewportCPlane,
) -> Result<ViewportCPlane> {
    let mut planes = read_planes(text)
        .ok_or_else(|| Error::new("refused: viewport construction planes are not bound"))?;
    let value = planes
        .get_mut(pane)
        .ok_or_else(|| Error::new("refused: no such viewport"))?;
    let old = std::mem::replace(value, plane);
    write_planes(text, &planes);
    Ok(old)
}
