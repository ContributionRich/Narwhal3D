#pragma once
extern bool test_main_thread;
namespace blender {
inline int BLI_thread_is_main() { return ::test_main_thread; }
}
