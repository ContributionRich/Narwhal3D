
void main()
{
  if (dash > 0.0 && mod(v_arc, dash + gap) >= dash) {
    discard;
  }
  /* Blender's `blender_srgb_to_framebuffer_space`, which the builtin UNIFORM_COLOR
   * shader applies and a Python shader cannot include: our colours are sRGB, and the
   * viewport's overlay target is an sRGB buffer that expects LINEAR writes. Blender
   * sets the builtin `srgbTarget` uniform on bind. MEASURED without it: the navy
   * control-point outline came out visibly lighter than the per-point drawing. */
  vec4 c = color;
  if (srgbTarget) {
    vec3 s = max(c.rgb, vec3(0.0));
    c.rgb = mix(s * (1.0 / 12.92), pow((s + 0.055) * (1.0 / 1.055), vec3(2.4)),
                step(vec3(0.04045), s));
  }
  fragColor = c;
}
