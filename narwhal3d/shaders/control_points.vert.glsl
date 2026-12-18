
void main()
{
  vec4 p = persmat * vec4(pos, 1.0);
  v_arc = arc;
  if (p.w <= 0.0) {
    /* behind the eye: `location_3d_to_region_2d` gives None, so draw nothing */
    gl_Position = vec4(0.0, 0.0, 2.0, 1.0);
  }
  else {
    /* + 0.01 px: the POST_PIXEL ortho the per-point path draws in, exactly --
     * `ED_region_pixelspace` -> `wmOrtho2_region_pixelspace` -> offset -0.01
     * (wm_subwindow.cc). Without any offset, outlines on whole pixels fell on pixel
     * edges and came out broken. It was + 0.375 (GLA_PIXEL_OFS, the WINDOW ortho's):
     * 0.365 px off, so any marker or dash edge mid-pixel landed a pixel away from the
     * per-point drawing -- MEASURED by uishot's A/B at interface scale 0.95. */
    gl_Position = vec4(p.xy / p.w + (ofs + 0.01) * 2.0 / viewport, 0.0, 1.0);
  }
}
