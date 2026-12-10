/* SPDX-FileCopyrightText: 2026 Narwhal 3D contributors
 *
 * SPDX-License-Identifier: GPL-2.0-or-later */

/* NARWHAL_NATIVE_PAINTER_V1: `_narwhal_painter`, the publication boundary between the
 * application and the native painter. Python only HANDS OVER a finished, Rust-encoded
 * draw list (outside any draw pass) and reads service addresses; the painter itself
 * never calls Python. Temporary host glue until the application core publishes
 * directly through the same C entry points. */

#include <Python.h>

#include "BLI_threads.h"
#include "WM_api.hh"
#include "WM_narwhal_painter.hh"
#include "bpy_narwhal_painter.hh"

namespace blender {

static PyObject *painter_abi(PyObject * /*self*/, PyObject * /*args*/)
{
  return PyLong_FromLong(WM_NARWHAL_PAINTER_ABI);
}

static bool window_key(PyObject *value, uintptr_t *r_key)
{
  const unsigned long long key = PyLong_AsUnsignedLongLong(value);
  if (PyErr_Occurred()) {
    return false;
  }
  *r_key = uintptr_t(key);
  return true;
}

static PyObject *painter_publish(PyObject * /*self*/, PyObject *args)
{
  PyObject *py_window, *py_data;
  unsigned int layer;
  if (!PyArg_ParseTuple(args, "OIO:publish", &py_window, &layer, &py_data)) {
    return nullptr;
  }
  uintptr_t key;
  if (!window_key(py_window, &key)) {
    return nullptr;
  }
  int status;
  if (py_data == Py_None) {
    status = WM_narwhal_painter_publish(key, layer, nullptr, 0);
  }
  else {
    Py_buffer view;
    if (PyObject_GetBuffer(py_data, &view, PyBUF_SIMPLE) != 0) {
      return nullptr;
    }
    status = WM_narwhal_painter_publish(
        key, layer, static_cast<const uint8_t *>(view.buf), size_t(view.len));
    PyBuffer_Release(&view);
  }
  if (status != WM_NARWHAL_PAINTER_OK) {
    return PyErr_Format(PyExc_ValueError, "native painter rejected the draw list (status %d)", status);
  }
  Py_RETURN_NONE;
}

static PyObject *painter_publish_region(PyObject * /*self*/, PyObject *args)
{
  PyObject *py_window, *py_region, *py_data;
  unsigned int slot;
  if (!PyArg_ParseTuple(args, "OOIO:publish_region", &py_window, &py_region, &slot, &py_data)) {
    return nullptr;
  }
  uintptr_t window, region;
  if (!window_key(py_window, &window) || !window_key(py_region, &region)) {
    return nullptr;
  }
  int status;
  if (py_data == Py_None) {
    status = WM_narwhal_painter_publish_region(window, region, slot, nullptr, 0);
  }
  else {
    Py_buffer view;
    if (PyObject_GetBuffer(py_data, &view, PyBUF_SIMPLE) != 0) {
      return nullptr;
    }
    status = WM_narwhal_painter_publish_region(
        window, region, slot, static_cast<const uint8_t *>(view.buf), size_t(view.len));
    PyBuffer_Release(&view);
  }
  if (status != WM_NARWHAL_PAINTER_OK) {
    return PyErr_Format(PyExc_ValueError, "native painter rejected the region list (status %d)", status);
  }
  Py_RETURN_NONE;
}

static PyObject *painter_paint_inline(PyObject * /*self*/, PyObject *args)
{
  PyObject *py_window, *py_region, *py_data;
  if (!PyArg_ParseTuple(args, "OOO:paint_inline", &py_window, &py_region, &py_data)) {
    return nullptr;
  }
  uintptr_t window, region;
  if (!window_key(py_window, &window) || !window_key(py_region, &region)) {
    return nullptr;
  }
  Py_buffer view;
  if (PyObject_GetBuffer(py_data, &view, PyBUF_SIMPLE) != 0) {
    return nullptr;
  }
  const int status = WM_narwhal_painter_paint_inline(
      window, region, static_cast<const uint8_t *>(view.buf), size_t(view.len));
  PyBuffer_Release(&view);
  if (status != WM_NARWHAL_PAINTER_OK) {
    return PyErr_Format(PyExc_ValueError, "native painter refused the inline list (status %d)", status);
  }
  Py_RETURN_NONE;
}

static PyObject *painter_image(PyObject * /*self*/, PyObject *value)
{
  uintptr_t key;
  if (!window_key(value, &key)) {
    return nullptr;
  }
  return PyLong_FromUnsignedLong(WM_narwhal_painter_image(key));
}

static PyObject *painter_window_size(PyObject * /*self*/, PyObject *value)
{
  uintptr_t key;
  if (!window_key(value, &key)) {
    return nullptr;
  }
  int size[2];
  if (!WM_narwhal_painter_window_size(key, size)) {
    Py_RETURN_NONE;
  }
  return Py_BuildValue("(ii)", size[0], size[1]);
}

static PyObject *painter_stats(PyObject * /*self*/, PyObject * /*args*/)
{
  WMNarwhalPainterStats s;
  WM_narwhal_painter_stats(&s);
  return Py_BuildValue("{sKsKsKsKsKsKsKsKsKsI}",
                       "published", (unsigned long long)s.published,
                       "rejected", (unsigned long long)s.rejected,
                       "cleared", (unsigned long long)s.cleared,
                       "painted", (unsigned long long)s.painted,
                       "stale", (unsigned long long)s.stale,
                       "records", (unsigned long long)s.records,
                       "missing_images", (unsigned long long)s.missing_images,
                       "region_painted", (unsigned long long)s.region_painted,
                       "inline_painted", (unsigned long long)s.inline_painted,
                       "last_status", s.last_status);
}

static PyObject *painter_measure_service(PyObject * /*self*/, PyObject *args)
{
  unsigned int font;
  float size;
  if (!PyArg_ParseTuple(args, "If:measure_service", &font, &size)) {
    return nullptr;
  }
  /* (function address, user_data) for the Rust UI core's NarwhalTextMeasure ABI. */
  return Py_BuildValue("(KK)",
                       (unsigned long long)reinterpret_cast<uintptr_t>(&WM_narwhal_text_measure),
                       (unsigned long long)WM_narwhal_text_measure_context(font, size));
}

static PyObject *painter_measure(PyObject * /*self*/, PyObject *args)
{
  const char *text;
  Py_ssize_t len;
  unsigned int font;
  float size;
  if (!PyArg_ParseTuple(args, "s#If:measure", &text, &len, &font, &size)) {
    return nullptr;
  }
  /* Exercise the very same native entry point the Rust core calls. */
  PyObject *unicode = PyUnicode_DecodeUTF8(text, len, "strict");
  if (unicode == nullptr) {
    return nullptr;
  }
  Py_UCS4 *points = PyUnicode_AsUCS4Copy(unicode);
  const Py_ssize_t count = PyUnicode_GetLength(unicode);
  Py_DECREF(unicode);
  if (points == nullptr) {
    return nullptr;
  }
  double width = 0.0;
  const uint32_t status = WM_narwhal_text_measure(
      reinterpret_cast<const uint32_t *>(points),
      size_t(count),
      reinterpret_cast<void *>(WM_narwhal_text_measure_context(font, size)),
      &width);
  PyMem_Free(points);
  if (status != 0) {
    return PyErr_Format(PyExc_ValueError, "native text measurement failed (status %u)", status);
  }
  return PyFloat_FromDouble(width);
}

static PyMethodDef painter_methods[] = {
    {"abi", painter_abi, METH_NOARGS, "Native painter / Draw-list ABI version (4)."},
    {"publish", painter_publish, METH_VARARGS,
     "publish(window_pointer, layer, data_or_None): hand over a Rust-encoded draw list."},
    {"publish_region", painter_publish_region, METH_VARARGS,
     "publish_region(window_pointer, region_pointer, slot, data_or_None): a region-local list."},
    {"paint_inline", painter_paint_inline, METH_VARARGS,
     "paint_inline(window_pointer, region_pointer, data): paint a region-local list now, "
     "inside that region's own draw pass (in place of a host draw callback)."},
    {"image", painter_image, METH_O,
     "image(image_datablock_pointer) -> image id for IMAGE records (0 = not a live image)."},
    {"window_size", painter_window_size, METH_O,
     "window_size(window_pointer) -> (width, height) native pixels, or None."},
    {"stats", painter_stats, METH_NOARGS, "Painter counters."},
    {"measure_service", painter_measure_service, METH_VARARGS,
     "measure_service(font_id, size) -> (function_address, user_data) for the UI core."},
    {"measure", painter_measure, METH_VARARGS,
     "measure(text, font_id, size) -> width via the native BLF measurement service."},
    {nullptr, nullptr, 0, nullptr},
};

static PyModuleDef painter_module = {
    /*m_base*/ PyModuleDef_HEAD_INIT,
    /*m_name*/ "_narwhal_painter",
    /*m_doc*/ "Narwhal 3D native painter publication (NARWHAL_NATIVE_PAINTER_V1).",
    /*m_size*/ 0,
    /*m_methods*/ painter_methods,
    /*m_slots*/ nullptr,
    /*m_traverse*/ nullptr,
    /*m_clear*/ nullptr,
    /*m_free*/ nullptr,
};

PyMODINIT_FUNC BPyInit__narwhal_painter()
{
  return PyModule_Create(&painter_module);
}

}  // namespace blender
