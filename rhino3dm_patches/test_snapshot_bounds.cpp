// Compile against the exact effective producer source, not a reimplementation.
#include "bnd_narwhal_snapshot.cpp"
#include <stdexcept>
#include <limits>
using namespace narwhal_snapshot_v1;
static void check(bool ok, const char* label) { if (!ok) throw std::runtime_error(label); }
struct Probe {
  mutable unsigned calls=0;
  mutable bool written=false;
  bool Write(ON_BinaryArchive& a) const { ++calls; char bytes[32]={}; written=a.WriteByte(sizeof(bytes),bytes); return written; }
};
struct Accessible : Archive {
  using Archive::Archive;
  using Archive::Internal_WriteOverride;
};
static PyObject* run(PyObject*, PyObject*) {
  try {
    ON::Begin();
    Builder b; Probe probe;
    b.body.reserve(max_snapshot-header_size);
    b.body.resize(max_snapshot-header_size-section_header_size-16,'x');
    check(b.remaining()==16,"aggregate framing included");
    check(b.add_archive(1,probe)==E_LIMIT && probe.calls==1 && !probe.written,"archive receives remaining aggregate budget");
    check(b.add(1,"0123456789abcdef",16)==0,"exact aggregate boundary admitted");
    probe.calls=0;
    check(b.add_archive(2,probe)==E_LIMIT && probe.calls==0,"zero budget refuses before writer/allocation");
    check(b.add(2,nullptr,0)==E_LIMIT,"section header consumes budget even for empty payload");
    b.body.clear(); b.body.shrink_to_fit();
    Accessible a(32); unsigned char bytes[32]={};
    check(a.WriteByte(16,bytes),"initial bounded write");
    check(a.SeekBackward(8) && a.WriteByte(4,bytes),"backpatch write");
    check(a.SizeOfArchive()==16,"backpatch preserves high water");
    check(a.SeekForward(20) && a.WriteByte(0,bytes),"upstream seek semantics");
    check(a.CurrentPosition()==32 && a.SizeOfArchive()==16,"seek does not inflate archive");
    check(a.Internal_WriteOverride(1,bytes)==0 && a.exceeded,"forward-seek write refused before allocation");
    Accessible overflow(32); check(overflow.WriteByte(1,bytes),"overflow fixture");
    check(overflow.Internal_WriteOverride(std::numeric_limits<size_t>::max(),bytes)==0 && overflow.exceeded,"size_t overflow refused");
    ON_Write3dmBufferArchive reference(0,1024*1024,80,ON::Version()); Archive bounded(1024*1024);
    ON_3dmSettings settings;
    check(settings.Write(reference) && settings.Write(bounded),"real settings writers");
    check(reference.SizeOfArchive()==bounded.SizeOfArchive() &&
          !std::memcmp(reference.Buffer(),bounded.Buffer(),reference.SizeOfArchive()),"exact upstream archive/backpatch bytes preserved");
    Py_RETURN_NONE;
  } catch(const std::exception& error) { return PyErr_Format(PyExc_AssertionError,"%s",error.what()); }
}
static PyMethodDef methods[]={{"run",run,METH_NOARGS,nullptr},{nullptr,nullptr,0,nullptr}};
static PyModuleDef module={PyModuleDef_HEAD_INIT,"_snapshot_bounds_tests",nullptr,-1,methods};
PyMODINIT_FUNC PyInit__snapshot_bounds_tests(){return PyModule_Create(&module);}
