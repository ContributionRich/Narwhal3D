// SPDX-License-Identifier: GPL-3.0-or-later
// The .3dm read archive shared by native/host_document/cpp/hostdoc.cpp and doc3dm.cpp.
#pragma once
#include "opennurbs.h"
#include <vector>

// openNURBS skips a chunk it does not read with ON_BinaryArchive::Internal_SeekCur, which
// repeats a seek of at most INT_MAX bytes until the whole distance is covered, and the stock
// buffer archive accepts a seek past its end. A chunk length near 2^63 in a damaged file then
// costs billions of calls (15-20 s on a 34 KB file, found by the .3dm fuzzer, #1267). No read
// ever needs to end past the buffer, so such a seek fails at once and the read is refused.
// The known buffer size is also the limit for element counts (rhino3dm_patches/reader).
class BoundedReadArchive : public ON_Read3dmBufferArchive {
public:
    BoundedReadArchive(size_t size, const void* data)
        : ON_Read3dmBufferArchive(size, data, false, 0, ON::Version()), size_(size) {}
protected:
    bool Internal_SeekFromCurrentPositionOverride(int offset) override {
        const ON__UINT64 at = CurrentPosition();
        if (offset > 0 && (at > size_ || static_cast<ON__UINT64>(offset) > size_ - at)) return false;
        return ON_Read3dmBufferArchive::Internal_SeekFromCurrentPositionOverride(offset);
    }
private:
    size_t size_;
};

// The bytes of `path`; false when it cannot be opened.
inline bool read_file_bytes(const char* path, std::vector<unsigned char>& bytes) {
    FILE* fp = ON::OpenFile(ON_wString(path), L"rb");
    if (!fp) return false;
    char buf[1 << 16];
    size_t k;
    while ((k = fread(buf, 1, sizeof buf, fp)) > 0) bytes.insert(bytes.end(), buf, buf + k);
    ON::CloseFile(fp);
    return true;
}
