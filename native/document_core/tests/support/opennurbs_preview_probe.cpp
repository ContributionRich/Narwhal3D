// SPDX-License-Identifier: GPL-3.0-or-later
//
// Provenance of the openNURBS preview records in `support/mod.rs`, and an independent
// cross-check of the document core's preview writer against the official openNURBS
// reader. Not built by the test suite (it links openNURBS, obtained separately). Build:
//   g++ -std=c++17 -I<opennurbs-src> opennurbs_preview_probe.cpp -o probe \
//     -Wl,--start-group libopennurbsStatic.a libandroid_uuid.a \
//     libopennurbs_public_freetype.a libzlib.a -Wl,--end-group -lpthread
//   probe write <out.3dm> 12 8 24        # then cut its preview record (see support)
//   probe read <file.3dm> [pixels.ppm]   # CRC/critical errors, objects and preview
//   probe units <file.3dm>               # CRC/critical errors and the model unit (#484)
#include "opennurbs.h"
#include <cstdio>
#include <cstdlib>
#include <string>

static int write_model(const char* path, int w, int h, int bpp) {
  ONX_Model model;
  ON_WindowsBitmap& bmp = model.m_properties.m_PreviewImage;
  if (!bmp.Create(w, h, bpp)) { std::printf("create failed\n"); return 2; }
  for (int j = 0; j < h; j++) {
    unsigned char* row = bmp.Bits(j);  // scan line j; j = 0 is the bottom row
    for (int i = 0; i < w; i++) {
      int top = h - 1 - j;
      unsigned char r = (unsigned char)(i * 7), g = (unsigned char)(top * 11), b = (unsigned char)(i ^ top);
      if (bpp == 24) { row[3*i] = b; row[3*i+1] = g; row[3*i+2] = r; }
      else { row[4*i] = b; row[4*i+1] = g; row[4*i+2] = r; row[4*i+3] = 0; }
    }
  }
  ON_LineCurve line(ON_3dPoint(0,0,0), ON_3dPoint(10,0,0));
  model.AddModelGeometryComponent(&line, nullptr);
  ON_TextLog log;
  bool ok = model.Write(path, 8, &log);
  std::printf("write %s\n", ok ? "ok" : "FAILED");
  return ok ? 0 : 1;
}

static int read_model(const char* path, const char* ppm) {
  FILE* fp = ON::OpenFile(path, "rb");
  if (!fp) return 2;
  ON_BinaryFile archive(ON::archive_mode::read3dm, fp);
  ONX_Model model;
  ON_TextLog log;
  bool ok = model.Read(archive, &log);
  int objects = 0;
  ONX_ModelComponentIterator it(model, ON_ModelComponent::Type::ModelGeometry);
  for (const ON_ModelComponent* c = it.FirstComponent(); c; c = it.NextComponent()) objects++;
  const ON_WindowsBitmap& bmp = model.m_properties.m_PreviewImage;
  std::printf("read=%d bad_crc=%u critical=%u objects=%d preview=%dx%d bpp=%d\n", ok ? 1 : 0,
              archive.BadCRCCount(), archive.CriticalErrorCount(), objects,
              bmp.Width(), bmp.Height(), bmp.BitsPerPixel());
  ON::CloseFile(fp);
  if (ppm && bmp.Width() > 0) {
    FILE* out = std::fopen(ppm, "wb");
    int w = bmp.Width(), h = bmp.Height() < 0 ? -bmp.Height() : bmp.Height();
    std::fprintf(out, "P6\n%d %d\n255\n", w, h);
    for (int top = 0; top < h; top++) {
      int j = bmp.Height() > 0 ? h - 1 - top : top;
      for (int i = 0; i < w; i++) { ON_Color c = bmp.Pixel(i, j); unsigned char p[3] = {(unsigned char)c.Red(), (unsigned char)c.Green(), (unsigned char)c.Blue()}; std::fwrite(p, 1, 3, out); }
    }
    std::fclose(out);
  }
  return ok ? 0 : 1;
}

static int read_units(const char* path) {
  FILE* fp = ON::OpenFile(path, "rb");
  if (!fp) return 2;
  ON_BinaryFile archive(ON::archive_mode::read3dm, fp);
  ONX_Model model;
  ON_TextLog log;
  bool ok = model.Read(archive, &log);
  const ON_UnitSystem& unit = model.m_settings.m_ModelUnitsAndTolerances.m_unit_system;
  const ON_String name(unit.UnitSystemName());
  std::printf("read=%d bad_crc=%u critical=%u unit=%u meters_per_unit=%.17g name=%s\n", ok ? 1 : 0,
              archive.BadCRCCount(), archive.CriticalErrorCount(),
              static_cast<unsigned int>(unit.UnitSystem()), unit.MetersPerUnit(ON_DBL_QNAN),
              static_cast<const char*>(name));
  ON::CloseFile(fp);
  return ok ? 0 : 1;
}

int main(int argc, char** argv) {
  ON::Begin();
  std::string mode = argc > 1 ? argv[1] : "";
  int rc = 2;
  if (mode == "write" && argc == 6) rc = write_model(argv[2], std::atoi(argv[3]), std::atoi(argv[4]), std::atoi(argv[5]));
  else if (mode == "read" && argc >= 3) rc = read_model(argv[2], argc > 3 ? argv[3] : nullptr);
  else if (mode == "units" && argc == 3) rc = read_units(argv[2]);
  ON::End();
  return rc;
}
