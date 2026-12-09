namespace blender {
#pragma once
struct wmWindowManager { void *runtime; struct { void *first, *last; } windows; };
struct wmWindow { void *runtime; char active; };

}
