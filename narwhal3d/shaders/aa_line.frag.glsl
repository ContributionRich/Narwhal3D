
void main()
{
  float cov = clamp(halfw + 0.5 - abs(v_d), 0.0, 1.0);
  if (cov <= 0.0) {
    discard;
  }
  /* our colours are sRGB; see `_CP_FRAG_SRC` for why a Python shader converts here */
  vec4 c = color;
  if (srgbTarget) {
    vec3 s = max(c.rgb, vec3(0.0));
    c.rgb = mix(s * (1.0 / 12.92), pow((s + 0.055) * (1.0 / 1.055), vec3(2.4)),
                step(vec3(0.04045), s));
    /* ...and that target BLENDS in linear light, so a part-covered pixel came out far
     * lighter than the same blend in sRGB (the display the old flat line and the reference CAD application
     * give): MEASURED, a 1 px blue line between two rows was (99,103,228) over
     * (156,162,169) -- 0.4 of the way to blue -- and read as faint. This alpha makes a
     * dark line over a lighter ground blend as it would in sRGB (exact for black;
     * OURS for colours, and a light line on a dark ground comes out a little bolder). */
    cov = 1.0 - pow(1.0 - cov, 2.2);
  }
  c.a *= cov;
  fragColor = c;
}
