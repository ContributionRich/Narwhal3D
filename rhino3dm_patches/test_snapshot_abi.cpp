// Actual CPython/SDK ABI integration: Python only constructs the SDK handle.
#include <Python.h>
#include <dlfcn.h>
#include <cstring>
#include <stdexcept>
#include <string>
using Sink = int (*)(void*, const unsigned char*, size_t);
using Entry = int (*)(PyObject*, Sink, void*);
static std::string retained;
struct Capture { unsigned calls = 0; bool refuse = false; std::string bytes; };
static int sink(void* context, const unsigned char* data, size_t size) {
  auto& c = *static_cast<Capture*>(context); ++c.calls;
  if (c.refuse) return 1; // Interrupt before accepting even one byte.
  if (!data || size < 24 || size > 512u*1024*1024) return 1;
  c.bytes.assign(reinterpret_cast<const char*>(data), size); return 0;
}
static void check(bool value, const char* message) { if (!value) throw std::runtime_error(message); }
static PyObject* run(PyObject*, PyObject* args) {
  PyObject* doc; const char* path;
  if (!PyArg_ParseTuple(args, "Os", &doc, &path)) return nullptr;
  void* image = dlopen(path, RTLD_NOW | RTLD_NOLOAD);
  if (!image) return PyErr_Format(PyExc_RuntimeError, "SDK not already loaded");
  auto entry = reinterpret_cast<Entry>(dlsym(image,"narwhal_rhino3dm_document_snapshot_v1"));
  try {
    check(entry, "missing actual SDK entry"); Capture c;
    check(entry(nullptr,sink,&c)==-1 && !c.calls,"null document rejected before sink");
    check(entry(doc,nullptr,&c)==-1 && !c.calls,"null sink rejected");
    PyObject* wrong[] = {Py_None, Py_True, PyLong_FromLong(1), PyUnicode_FromString("File3dm"), PyDict_New()};
    for (auto* object : wrong) check(entry(object,sink,&c)==-3 && !c.calls,"wrong type rejected");
    for (int i=2;i<5;++i) Py_DECREF(wrong[i]);
    PyThreadState* state = PyEval_SaveThread();
    int result = entry(doc,sink,&c);
    PyEval_RestoreThread(state);
    check(result==-2 && !c.calls,"no GIL rejected before SDK access");
    PyObject* uninitialized = PyObject_CallMethod(reinterpret_cast<PyObject*>(Py_TYPE(doc)), "__new__", "O", Py_TYPE(doc));
    check(uninitialized && !PyErr_Occurred(), "uninitialized SDK handle fixture");
    const int null_handle_result = entry(uninitialized,sink,&c);
    Py_DECREF(uninitialized);
    check((null_handle_result==-3 || null_handle_result==-7) && !c.calls && !PyErr_Occurred(),"uninitialized SDK handle rejected");
    const auto refs = Py_REFCNT(doc);
    check(entry(doc,sink,&c)==0 && c.calls==1,"single complete emission");
    const std::string original = c.bytes;
    retained = original;
    check(original.compare(0,8,"NWDSNAP1")==0,"actual snapshot framing");
    for (unsigned i=0;i<64;++i) {
      c={}; c.refuse=true;
      check(entry(doc,sink,&c)==-6 && c.calls==1 && c.bytes.empty(),"actual sink interruption failclosed");
      c={}; check(entry(doc,sink,&c)==0 && c.calls==1 && c.bytes==original,"repeat after refusal is unchanged");
      check(Py_REFCNT(doc)==refs && !PyErr_Occurred(),"no leaked handle or Python error");
    }
    // The copied snapshot remains owned by the consumer, independent of later calls.
    c.bytes.assign(4096,'x'); check(original.compare(0,8,"NWDSNAP1")==0,"consumer lifetime");
    dlclose(image); Py_RETURN_NONE;
  } catch (const std::exception& error) { dlclose(image); return PyErr_Format(PyExc_AssertionError,"%s",error.what()); }
}
static PyObject* after_destroy(PyObject*, PyObject*) {
  if (retained.size()<24 || retained.compare(0,8,"NWDSNAP1"))
    return PyErr_Format(PyExc_AssertionError,"copied snapshot survives document destruction");
  retained.clear(); Py_RETURN_NONE;
}
static PyMethodDef methods[]={{"run",run,METH_VARARGS,nullptr},{"after_destroy",after_destroy,METH_NOARGS,nullptr},{nullptr,nullptr,0,nullptr}};
static PyModuleDef module={PyModuleDef_HEAD_INIT,"_snapshot_abi_tests",nullptr,-1,methods};
PyMODINIT_FUNC PyInit__snapshot_abi_tests(){return PyModule_Create(&module);}
