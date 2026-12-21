// Existing exact openNURBS record producer; no Python runtime or object is needed.
#define NARWHAL_DOCUMENT_MIRROR_NO_PYTHON
#include "mirror.cpp"
#include <mutex>
namespace {
void begin_reader_sdk() {
    static std::once_flag started;
    std::call_once(started, [] { ON::Begin(); });
}
}
extern "C" int nwm_read_sdk(const unsigned char* bytes, size_t length,
    int (*sink)(void*, const unsigned char*, size_t), void* context) noexcept {
    try {
        begin_reader_sdk();
        ON_Read3dmBufferArchive archive(length, bytes, false, 0, 0);
        ONX_Model model;
        if (!model.Read(archive) || model.m_3dm_file_byte_count != length || archive.BadCRCCount()) return -4;
        const auto output = records(model);
        return sink(context, output.data(), output.size()) == 0 ? 0 : -5;
    } catch (...) { return -4; }
}
extern "C" int nwm_reader_fixture(unsigned negative, int (*sink)(void*, const unsigned char*, size_t), void* context) noexcept {
    try {
        begin_reader_sdk();
        ONX_Model model;
        const double zero = negative ? -0.0 : 0.0;
        ON_Point point(ON_3dPoint(zero, 1.0, zero));
        ON_3dmObjectAttributes attributes;
        attributes.m_uuid = ON_UuidFromString("11111111-2222-3333-4444-555555555555");
        attributes.m_name = L"Signed zero exact point";
        if (model.AddModelGeometryComponent(&point, &attributes, false).IsEmpty()) return -1;
        ON_Write3dmBufferArchive archive(0, 0, 80, ON::Version());
        if (!model.Write(archive, 8)) return -1;
        return sink(context, static_cast<const unsigned char*>(archive.Buffer()), archive.SizeOfArchive());
    } catch (...) { return -1; }
}
