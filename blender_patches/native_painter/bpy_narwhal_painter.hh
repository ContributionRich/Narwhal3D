/* SPDX-FileCopyrightText: 2026 Narwhal 3D contributors
 *
 * SPDX-License-Identifier: GPL-2.0-or-later */
#pragma once

#include <Python.h>

namespace blender {

/* NARWHAL_NATIVE_PAINTER_V1: built-in `_narwhal_painter` publication module. */
PyMODINIT_FUNC BPyInit__narwhal_painter();

}  // namespace blender
