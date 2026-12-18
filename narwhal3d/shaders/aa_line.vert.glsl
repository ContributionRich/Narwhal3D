
void main()
{
  vec4 a = ModelViewProjectionMatrix * vec4(pos, 1.0);
  vec4 b = ModelViewProjectionMatrix * vec4(other, 1.0);
  float perp = (side > 0.0) ? 1.0 : -1.0;
  v_d = perp * (halfw + 1.0);
  /* clip the segment to the near plane (z >= -w) BEFORE projecting: an end behind the
   * eye projects to the wrong side of the screen and would smear the quad across it */
  float da = a.z + a.w;
  float db = b.z + b.w;
  if (da < 0.0 && db < 0.0) {
    gl_Position = vec4(0.0, 0.0, 2.0, 1.0);
    return;
  }
  if (da < 0.0) {
    a = mix(a, b, da / (da - db));
  }
  if (db < 0.0) {
    b = mix(b, a, db / (db - da));
  }
  vec2 half_vp = 0.5 * viewport;
  vec2 sa = a.xy / a.w * half_vp;
  vec2 sb = b.xy / b.w * half_vp;
  vec2 away = sa - sb;
  float len = length(away);
  away = (len > 1e-6) ? away / len : vec2(1.0, 0.0);
  /* the segment's start -> end direction, so `perp` names the same side at both ends */
  vec2 t = (abs(side) > 1.5) ? away : -away;
  vec2 n = vec2(-t.y, t.x);
  /* sideways by half the width + the fringe; lengthways by half the width, so the
   * pieces of a polyline overlap at their joints instead of leaving a notch */
  vec2 o = n * v_d + away * halfw;
  gl_Position = vec4((sa + o) / half_vp, a.z / a.w, 1.0);
}
