//! SPDX-License-Identifier: GPL-3.0-or-later
//! ReducePointCloud (#1886): removes a number of points, picked at random, from one point
//! cloud.
//!
//! MEASURED (commands/pointcloud.htm#ReducePointCloud): select a point cloud; the prompt
//! tells the current number of points; type the number of points to remove; `Percent`
//! types a percentage instead.
//!
//! Every kept point is exactly an input point, in its input order, with its own colour
//! and normal. The cloud keeps its id and attributes; ONE Undo step. Removing nothing
//! records no Undo step.
//!
//! OURS: the "random" choice is reproducible (a fixed seed, so a run can be checked);
//! removing every point is refused (that would leave an empty cloud); more than one
//! cloud picked is refused; the wording.
use super::*;

const NAME: &str = "ReducePointCloud";

/// ReducePointCloud's state once the cloud is picked.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Session {
    /// The answer is a percentage, not a count.
    pub(super) percent: bool,
    /// The points in the picked cloud.
    pub(super) count: usize,
}

impl Session {
    pub(super) fn options(&self, picked: bool) -> Vec<String> {
        match (picked, self.percent) {
            (true, false) => vec!["Percent".into()],
            _ => Vec::new(),
        }
    }

    pub(super) fn prompt(&self) -> String {
        let what = if self.percent {
            "Percentage of points to remove"
        } else {
            "Number of points to remove"
        };
        format!("{what} (point cloud has {} points)", self.count)
    }
}

/// `n` distinct indices below `len`, picked at random from a fixed seed (OURS).
pub(super) fn removed_indices(len: usize, n: usize) -> Vec<usize> {
    let mut state = 0x9E37_79B9_7F4A_7C15u64 ^ len as u64;
    let mut next = || {
        // splitmix64
        state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    };
    let mut all: Vec<usize> = (0..len).collect();
    for i in 0..n.min(len) {
        let j = i + (next() % (len - i) as u64) as usize;
        all.swap(i, j);
    }
    all.truncate(n.min(len));
    all
}

impl App {
    /// The objects step answered: exactly one point cloud.
    pub(super) fn reduce_cloud_begin(&mut self, ids: Vec<hd::Id>) -> Changed {
        let clouds: Vec<hd::Id> = (ids.iter().copied())
            .filter(|&id| matches!(self.geometry_of(id), Some(Geometry::Points(_))))
            .collect();
        let points = match clouds.as_slice() {
            [id] => match self.geometry_of(*id) {
                Some(Geometry::Points(p)) => p.len(),
                _ => 0,
            },
            [] => return self.curve_tool_say(format!("{NAME}: select a point cloud"), false),
            _ => {
                self.scene.selected.clear();
                return self.curve_tool_say(format!("{NAME}: select one point cloud"), false);
            }
        };
        let r = self.crv_tool.as_mut().expect("running");
        r.first = clouds.first().copied();
        r.set = clouds;
        r.reduce_cloud.count = points;
        self.ask_curve_tool();
        quiet()
    }

    pub(super) fn reduce_cloud_prompt(&self) -> String {
        let r = self.crv_tool.as_ref().expect("running");
        r.reduce_cloud.prompt()
    }

    pub(super) fn reduce_cloud_option(&mut self, opt: &str, value: Option<String>) -> Changed {
        if opt != "Percent" {
            return self.curve_tool_say(format!("{NAME}: {opt} is not implemented yet"), false);
        }
        self.crv_tool
            .as_mut()
            .expect("running")
            .reduce_cloud
            .percent = true;
        match value {
            Some(v) => self.reduce_cloud_input(&v),
            None => {
                self.ask_curve_tool();
                quiet()
            }
        }
    }

    /// A typed count (or percentage); Enter alone cancels.
    pub(super) fn reduce_cloud_input(&mut self, text: &str) -> Changed {
        if text.is_empty() {
            return self.curve_tool_cancel();
        }
        let s = self.crv_tool.as_ref().expect("running").reduce_cloud;
        let n = s.count;
        let remove = if s.percent {
            match text.parse::<f64>() {
                Ok(p) if p.is_finite() && (0.0..100.0).contains(&p) => {
                    (n as f64 * p / 100.0).round() as usize
                }
                Ok(p) if p.is_finite() && p >= 100.0 => n,
                _ => {
                    let e = format!("{NAME}: type a percentage from 0 to below 100");
                    return self.curve_tool_say(e, false);
                }
            }
        } else {
            match text.parse::<usize>() {
                Ok(k) => k,
                Err(_) => {
                    let e = format!("{NAME}: type a whole number of points from 0 to {n}");
                    return self.curve_tool_say(e, false);
                }
            }
        };
        if remove > n {
            let e = format!("{NAME}: the point cloud has only {n} points; nothing removed");
            return self.curve_tool_say(e, false);
        }
        if remove == n {
            let e = format!("{NAME}: removing every point would leave an empty point cloud");
            return self.curve_tool_say(e, false);
        }
        if remove == 0 {
            return self.curve_tool_end(format!("{NAME}: no points removed"), false);
        }
        let id = self
            .crv_tool
            .as_ref()
            .and_then(|r| r.first)
            .expect("picked");
        match self.reduce_cloud_apply(id, remove) {
            Ok(msg) => self.curve_tool_end(msg, true),
            Err(e) => self.curve_tool_end(format!("{NAME}: {e}; nothing changed"), false),
        }
    }

    fn reduce_cloud_apply(&mut self, id: hd::Id, remove: usize) -> Result<String, String> {
        self.ensure_authority()?;
        let text = |e: hd::Error| e.message().trim().to_string();
        let a = self.history.authority.as_mut().ok_or("no document")?;
        let bytes = a.doc.geometry_archive(id).map_err(text)?;
        let c = hd::build::point_cloud_parts(&bytes).map_err(text)?;
        let n = c.points.len();
        let gone: std::collections::HashSet<usize> =
            removed_indices(n, remove).into_iter().collect();
        let keep = |k: &usize| !gone.contains(k);
        let points: Vec<P3> = (0..n).filter(keep).map(|k| c.points[k]).collect();
        let colors: Option<Vec<[u8; 3]>> =
            (c.colors.as_ref()).map(|v| (0..n).filter(keep).map(|k| v[k]).collect());
        let normals: Option<Vec<P3>> =
            (c.normals.as_ref()).map(|v| (0..n).filter(keep).map(|k| v[k]).collect());
        let archive =
            hd::build::point_cloud(&points, colors.as_deref(), normals.as_deref()).map_err(text)?;
        let mut object = a.doc.object(id).ok_or("the point cloud is gone")?.clone();
        object.geometry.payload = hd::Payload::Archive(archive);
        a.step(NAME, |t| t.replace_object(object))?;
        self.history.refresh_all(&mut self.scene.doc)?;
        self.scene.rebuild();
        Ok(format!(
            "{NAME}: removed {remove} of {n} points; {} remain",
            points.len()
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::tests::{app, typed};

    fn undos(a: &App) -> usize {
        a.history.authority.as_ref().unwrap().doc.undo_count()
    }

    fn last(a: &App) -> String {
        a.hud.cmd.transcript().last().cloned().unwrap_or_default()
    }

    fn doc(a: &App) -> &hd::Document {
        &a.history.authority.as_ref().unwrap().doc
    }

    /// The app with one point cloud of `n` distinct points, with colours and normals,
    /// on a layer of its own and named, nothing selected.
    fn with_cloud(n: usize) -> (App, hd::Id, Vec<P3>, Vec<[u8; 3]>, Vec<P3>) {
        assert!(hd::opennurbs_available(), "this test must not skip");
        let mut a = app();
        a.ensure_authority().unwrap();
        let points: Vec<P3> = (0..n)
            .map(|k| [k as f64 / 3.0, (k * k) as f64 * 0.01, -(k as f64) * 1e-3])
            .collect();
        let colors: Vec<[u8; 3]> = (0..n).map(|k| [k as u8, (k / 256) as u8, 7]).collect();
        let normals: Vec<P3> = (0..n).map(|k| [0.0, (k as f64).sin(), 1.0]).collect();
        let archive = hd::build::point_cloud(&points, Some(&colors), Some(&normals)).unwrap();
        let au = a.history.authority.as_mut().unwrap();
        let layer = au.layer().unwrap();
        let mut object = au.doc.new_object(archive, layer).unwrap();
        object.attributes.name = "cloud".into();
        let id = au.step("Add", |t| t.add_object(object)).unwrap();
        a.history.refresh_all(&mut a.scene.doc).unwrap();
        a.scene.rebuild();
        a.scene.selected.clear();
        (a, id, points, colors, normals)
    }

    fn parts(a: &App, id: hd::Id) -> hd::build::PointCloudParts {
        let bytes = doc(a).geometry_archive(id).unwrap();
        hd::build::point_cloud_parts(&bytes).unwrap()
    }

    fn select(a: &mut App, id: hd::Id) {
        let k = a
            .scene
            .doc
            .objects
            .iter()
            .position(|o| o.id == id.0)
            .unwrap();
        a.scene.selected = vec![k as u32];
    }

    #[test]
    fn removed_indices_are_distinct_and_in_range() {
        let r = removed_indices(1000, 500);
        let set: std::collections::HashSet<_> = r.iter().copied().collect();
        assert_eq!((r.len(), set.len()), (500, 500));
        assert!(r.iter().all(|&k| k < 1000));
        // Not just the first or last half.
        assert!(r.iter().any(|&k| k < 500) && r.iter().any(|&k| k >= 500));
    }

    /// Acceptance 1: 1000 points, Percent=50 -> 500, each exactly an input point with its
    /// own colour and normal, in input order; same id and attributes; ONE Undo step.
    #[test]
    fn half_of_a_thousand_points_in_one_undo() {
        let (mut a, id, points, colors, normals) = with_cloud(1000);
        let before = doc(&a).object(id).unwrap().attributes.clone();
        let n = undos(&a);
        select(&mut a, id);
        typed(&mut a, "ReducePointCloud\n");
        assert!(
            a.prompt()
                .starts_with("Number of points to remove (point cloud has 1000 points)"),
            "{}",
            a.prompt()
        );
        typed(&mut a, "Percent\n50\n");
        assert_eq!(
            last(&a),
            "ReducePointCloud: removed 500 of 1000 points; 500 remain"
        );
        assert!(a.crv_tool.is_none());
        assert_eq!(undos(&a), n + 1);
        let c = parts(&a, id);
        assert_eq!(c.points.len(), 500);
        let (cc, nn) = (c.colors.unwrap(), c.normals.unwrap());
        let mut from = 0;
        for (k, p) in c.points.iter().enumerate() {
            let at = from
                + points[from..]
                    .iter()
                    .position(|q| q == p)
                    .expect("an input point");
            assert_eq!(
                (cc[k], nn[k]),
                (colors[at], normals[at]),
                "point {k} keeps its own"
            );
            from = at + 1;
        }
        assert_eq!(doc(&a).object(id).unwrap().attributes, before);
        assert_eq!(a.scene.doc.objects.len(), 1);
        typed(&mut a, "Undo\n");
        assert_eq!(parts(&a, id).points.len(), 1000);
    }

    /// A count: exactly that many go.
    #[test]
    fn a_count_removes_that_many() {
        let (mut a, id, ..) = with_cloud(10);
        select(&mut a, id);
        typed(&mut a, "ReducePointCloud\n3\n");
        assert_eq!(
            last(&a),
            "ReducePointCloud: removed 3 of 10 points; 7 remain"
        );
        assert_eq!(parts(&a, id).points.len(), 7);
    }

    /// Acceptance 2: more points than the cloud has is refused; so is all of them;
    /// nothing changes and no Undo step is recorded. Zero removes nothing, no step.
    #[test]
    fn too_many_is_refused_and_zero_records_nothing() {
        let (mut a, id, ..) = with_cloud(10);
        let n = undos(&a);
        select(&mut a, id);
        typed(&mut a, "ReducePointCloud\n11\n");
        assert_eq!(
            last(&a),
            "ReducePointCloud: the point cloud has only 10 points; nothing removed"
        );
        assert!(a.crv_tool.is_some(), "still asking");
        typed(&mut a, "10\n");
        assert!(last(&a).contains("empty point cloud"), "{}", last(&a));
        typed(&mut a, "0\n");
        assert_eq!(last(&a), "ReducePointCloud: no points removed");
        assert!(a.crv_tool.is_none());
        assert_eq!((undos(&a), parts(&a, id).points.len()), (n, 10));
    }

    /// Esc after the pick changes nothing.
    #[test]
    fn esc_changes_nothing() {
        let (mut a, id, ..) = with_cloud(10);
        let n = undos(&a);
        select(&mut a, id);
        typed(&mut a, "ReducePointCloud\n");
        a.key(narwhal_ui_core::routing::Key::Esc, 0, "");
        assert!(a.crv_tool.is_none());
        assert_eq!((undos(&a), parts(&a, id).points.len()), (n, 10));
    }

    /// Something that is not a point cloud is not taken.
    #[test]
    fn not_a_cloud_is_refused() {
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n4,0,0\n");
        a.scene.selected = vec![0];
        typed(&mut a, "ReducePointCloud\n");
        assert_eq!(last(&a), "ReducePointCloud: select a point cloud");
    }
}
