
vec3 preview_offset()
{
  vec3 a = extrusion.xyz;
  a /= max(max(abs(a.x), abs(a.y)), abs(a.z));
  return normalize(a) * extrusion.w;
}
