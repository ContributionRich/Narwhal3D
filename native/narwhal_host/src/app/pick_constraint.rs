//! Distance and angle constraints at a point prompt (MEASURED help, accurate modeling):
//! with a previous point, typing a number and Enter locks the next point at that
//! distance from it (a negative number locks to its whole multiples); typing `<angle`
//! and Enter locks it to the line through it at that angle in the CPlane. The two
//! combine: a distance typed under an angle lock places the point at once, an angle
//! typed under a distance lock keeps both. Enter under a lock places the locked point
//! at the cursor. A lock belongs to the prompt it was typed at and ends with it.

use super::App;
use crate::snap::{self, Snapped};
use narwhal_pure_core::pickconstraint::{
    parse_constraint, PARSE_KIND_ANGLE, PARSE_KIND_DISTANCE, PARSE_KIND_ERROR,
};

type P3 = [f64; 3];

#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct PickLock {
    /// The prompt and point count it was typed at; a different step drops it.
    key: (String, usize),
    distance: Option<f64>,
    /// Unit direction in the CPlane.
    angle: Option<P3>,
}

/// What a typed line did to the lock.
pub(super) enum Typed {
    /// Not a constraint; the command reads the line.
    Pass,
    /// The lock changed (or the text was refused with this message).
    Held(Option<String>),
    /// Place this point now.
    Place(P3),
}

fn sub(a: P3, b: P3) -> P3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn add_scaled(a: P3, d: P3, t: f64) -> P3 {
    [a[0] + d[0] * t, a[1] + d[1] * t, a[2] + d[2] * t]
}
fn dot(a: P3, b: P3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

/// `len` locked to `d`: exactly `d`, or for a negative `d` the nearest whole multiple
/// of `|d|` (never zero).
fn locked_length(len: f64, d: f64) -> f64 {
    if d > 0.0 {
        d
    } else {
        let step = -d;
        (len / step).round().max(1.0) * step
    }
}

impl App {
    fn lock_key(&self) -> Option<(String, usize)> {
        let prompt = self.runner.prompt()?.to_string();
        Some((prompt, self.runner.preview_points().len()))
    }

    /// The lock in force at the current prompt, if any.
    pub(super) fn pick_lock_now(&self) -> Option<&PickLock> {
        let lock = self.pick_lock.as_ref()?;
        (Some(&lock.key) == self.lock_key().as_ref()).then_some(lock)
    }

    /// A line typed at a point prompt that has a previous point.
    pub(super) fn pick_lock_typed(&mut self, line: &str) -> Typed {
        if !self.runner.point_prompt() || line.trim().is_empty() {
            return Typed::Pass;
        }
        // A point step that reads a number itself (Conic's rho) keeps it.
        if !self.runner.refuses_text(line) {
            return Typed::Pass;
        }
        let (Some(base), Some(key)) = (self.from(), self.lock_key()) else {
            return Typed::Pass;
        };
        let s: Vec<u32> = line.chars().map(u32::from).collect();
        let unit: Vec<u32> = narwhal_command_core::protocol::Context::default()
            .model_unit
            .chars()
            .map(u32::from)
            .collect();
        let (reply, err) = parse_constraint(&s, &unit, true);
        let mut lock = self.pick_lock_now().cloned().unwrap_or(PickLock {
            key,
            ..Default::default()
        });
        match reply.kind {
            PARSE_KIND_DISTANCE => {
                if let (Some(u), true) = (lock.angle, reply.value > 0.0) {
                    self.pick_lock = None;
                    return Typed::Place(add_scaled(base, u, reply.value));
                }
                lock.distance = Some(reply.value);
            }
            PARSE_KIND_ANGLE => {
                let a = reply.value.to_radians();
                let c = self.runner.cplane;
                lock.angle =
                    Some(add_scaled([0.0; 3], c.x, a.cos())).map(|v| add_scaled(v, c.y, a.sin()));
            }
            PARSE_KIND_ERROR => {
                let msg: String = err
                    .unwrap_or_default()
                    .into_iter()
                    .filter_map(char::from_u32)
                    .collect();
                return Typed::Held(Some(msg));
            }
            _ => return Typed::Pass,
        }
        self.pick_lock = Some(lock);
        Typed::Held(None)
    }

    /// `hit` (the free pick at pixel `x, y`) under the lock in force.
    pub(super) fn pick_locked(&self, x: f64, y: f64, hit: Option<Snapped>) -> Option<Snapped> {
        let Some(lock) = self.pick_lock_now() else {
            return hit;
        };
        let base = self.from()?;
        let point = match lock.angle {
            Some(u) => {
                let camera = self.view_camera(x, y)?;
                let (o, d) = camera.ray(x, y);
                let on = snap::ray_axis_point(o, d, base, u)?;
                let t = dot(sub(on, base), u);
                match lock.distance {
                    Some(dist) => {
                        let len = locked_length(t.abs(), dist);
                        add_scaled(base, u, if t < 0.0 { -len } else { len })
                    }
                    None => on,
                }
            }
            None => {
                let p = hit?.point;
                let v = sub(p, base);
                let len = dot(v, v).sqrt();
                if len <= 1e-12 {
                    return hit;
                }
                let dist = lock.distance?;
                add_scaled(base, v, locked_length(len, dist) / len)
            }
        };
        Some(Snapped { point, kind: None })
    }

    /// Enter under a lock: the locked point at the cursor.
    pub(super) fn pick_lock_enter(&self) -> Option<P3> {
        self.pick_lock_now()?;
        let (x, y) = self.cursor?;
        self.snapped(x, y).map(|s| s.point)
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{four_views, typed};
    use crate::snap;

    fn plain() -> crate::app::App {
        let mut a = four_views();
        a.scene.active = 0;
        for flag in ["osnap", "grid_snap", "ortho"] {
            if a.hud.flag(flag) {
                a.hud.toggle(flag);
            }
        }
        a
    }

    fn last_line(a: &crate::app::App) -> ([f64; 3], [f64; 3]) {
        let c = match &a.scene.doc.objects.last().expect("a line").geometry {
            crate::document::Geometry::Curve(c) => c.clone(),
            g => panic!("{g:?}"),
        };
        let n = c.cvs.len();
        (
            [c.cvs[0], c.cvs[1], c.cvs[2]],
            [c.cvs[n - 4], c.cvs[n - 3], c.cvs[n - 2]],
        )
    }

    fn click_at(a: &mut crate::app::App, p: [f64; 3]) {
        let (x, y) = snap::project(&a.scene.views[0].camera, p).unwrap();
        a.cursor(x, y);
        a.click(x, y);
    }

    fn close(p: [f64; 3], q: [f64; 3]) -> bool {
        (0..3).all(|i| (p[i] - q[i]).abs() < 1e-6)
    }

    /// A typed distance locks the end 4 from the start, toward the click.
    #[test]
    fn typed_distance_then_click() {
        let mut a = plain();
        typed(&mut a, "Line\n0,0,0\n4\n");
        assert_eq!(a.scene.doc.objects.len(), 0, "the distance places nothing");
        click_at(&mut a, [3.0, 3.0, 0.0]);
        let (s, e) = last_line(&a);
        let r = 4.0 / 2f64.sqrt();
        assert!(close(s, [0.0; 3]) && close(e, [r, r, 0.0]), "{e:?}");
    }

    /// A negative distance locks to its whole multiples.
    #[test]
    fn negative_distance_is_incremental() {
        let mut a = plain();
        typed(&mut a, "Line\n0,0,0\n-5\n");
        click_at(&mut a, [12.0, 0.0, 0.0]);
        assert!(
            close(last_line(&a).1, [10.0, 0.0, 0.0]),
            "{:?}",
            last_line(&a)
        );
    }

    /// `<angle` locks to the line at that angle; a typed distance then places it.
    #[test]
    fn angle_then_distance_places() {
        let mut a = plain();
        typed(&mut a, "Line\n1,1,0\n<90\n");
        assert_eq!(a.scene.doc.objects.len(), 0);
        typed(&mut a, "3\n");
        assert!(
            close(last_line(&a).1, [1.0, 4.0, 0.0]),
            "{:?}",
            last_line(&a)
        );
    }

    /// `<angle` then a click lands on the angle line.
    #[test]
    fn angle_then_click_projects() {
        let mut a = plain();
        typed(&mut a, "Line\n0,0,0\n<45\n");
        click_at(&mut a, [4.0, 2.0, 0.0]);
        assert!(
            close(last_line(&a).1, [3.0, 3.0, 0.0]),
            "{:?}",
            last_line(&a)
        );
    }

    /// Distance and angle together; Enter places the locked point at the cursor.
    #[test]
    fn distance_angle_enter() {
        let mut a = plain();
        typed(&mut a, "Line\n0,0,0\n2\n<0\n");
        let (x, y) = snap::project(&a.scene.views[0].camera, [7.0, 1.0, 0.0]).unwrap();
        a.cursor(x, y);
        typed(&mut a, "\n");
        assert!(
            close(last_line(&a).1, [2.0, 0.0, 0.0]),
            "{:?}",
            last_line(&a)
        );
    }

    /// The lock ends with its prompt: the next Polyline point is free.
    #[test]
    fn lock_ends_with_its_prompt() {
        let mut a = plain();
        typed(&mut a, "Polyline\n0,0,0\n2\n");
        click_at(&mut a, [5.0, 0.0, 0.0]);
        let pts = a.runner.preview_points();
        assert!(close(*pts.last().unwrap(), [2.0, 0.0, 0.0]), "{pts:?}");
        assert!(a.pick_lock_now().is_none());
    }
}
