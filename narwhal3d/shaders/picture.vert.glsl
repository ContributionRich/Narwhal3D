
void main()
{
  uv_interp = texCoord;
  gl_Position = ModelViewProjectionMatrix * vec4(pos, 1.0);
}
