// openNURBS host glue. Rust owns the document registry and single history.
// Optional qualified lifetime tokens own no geometry or OCCT shapes; their native
// destructors only flag releases. Pinned-wheel file-wrapper cleanup is opt-in.
// Compile ONLY against the pinned rhino3dm source and matching openNURBS headers.
#include "opennurbs.h"
#include "opennurbs_extensions.h"
#include "observer_abi.h"
#include <algorithm>
#include <cstdint>
#include <cstring>
#include <limits>
#include <memory>
#include <stdexcept>
#include <vector>
#include <map>
#include <atomic>
#include <thread>
#include <set>
#include <array>
#include <chrono>
#include <cstdio>
#include <cerrno>
#ifndef _WIN32
#include <unistd.h>
#include <sys/stat.h>
#include <fcntl.h>
#endif
#ifdef _WIN32
#include <windows.h>
#else
#include <dlfcn.h>
#endif

namespace {
constexpr size_t max_batch = 128 * 1024 * 1024;
constexpr size_t max_object = 16 * 1024 * 1024;
constexpr unsigned max_rows = 100000;
constexpr size_t max_name = 4096;
using Bytes = std::vector<unsigned char>;

void append(Bytes& out, const void* data, size_t size) {
    if (size > max_batch - out.size())
        throw std::runtime_error("observation batch limit");
    if (size == 0) return;
    if (!data) throw std::runtime_error("null observation source");
    const auto* begin = static_cast<const unsigned char*>(data);
    out.insert(out.end(), begin, begin + size);
}

void u32(Bytes& out, uint32_t value) {
    const unsigned char data[] = {
        static_cast<unsigned char>(value), static_cast<unsigned char>(value >> 8),
        static_cast<unsigned char>(value >> 16), static_cast<unsigned char>(value >> 24)};
    append(out, data, sizeof(data));
}

void blob(Bytes& out, const void* data, size_t size) {
    if (size > std::numeric_limits<uint32_t>::max())
        throw std::runtime_error("observation field limit");
    u32(out, static_cast<uint32_t>(size));
    append(out, data, size);
}

class WitnessArchive : public ON_Write3dmBufferArchive {
public:
    WitnessArchive(bool canonical, bool fast_crc, size_t limit = max_object)
        : ON_Write3dmBufferArchive(0, limit, 80, ON::Version()),
          skip_crc(canonical && fast_crc), limit(limit) {}
    std::vector<std::pair<size_t, size_t>> bookkeeping;
    const bool skip_crc;
    const size_t limit;
    bool over_limit = false;   // the archive outgrew `limit` (not any other failure)
protected:
    size_t Internal_WriteOverride(size_t count, const void* data) override {
        if (CurrentPosition() > limit || count > limit - CurrentPosition()) {
            over_limit = true;
            return 0;
        }
        // Pinned SDK WriteBuffer calls UpdateCRC AFTER this virtual write. A
        // witness already zeroes those words below, so avoid computing them.
        // Chunk framing/limits and every payload byte remain unchanged; raw
        // archives and the test reference path retain normal SDK checksums.
        if (skip_crc) EnableCRCCalculation(false);
        ON_3DM_BIG_CHUNK chunk;
        const auto position = CurrentPosition();
        if (count == 8 && GetCurrentChunk(chunk) > 0 && chunk.m_bLongChunk
            && position + count == chunk.m_start_offset) {
            // EndWrite3dmChunk rewrites the length after writing its CRC. The
            // actual archive stack identifies these fields, including nested
            // geometry; do not pattern-match arbitrary geometry bytes.
            const auto crc = chunk.SizeofCRC();
            if (crc && chunk.m_end_offset >= crc)
                bookkeeping.emplace_back(static_cast<size_t>(chunk.m_end_offset - crc), static_cast<size_t>(crc));
            if (chunk.m_typecode == TCODE_OPENNURBS_CLASS_USERDATA_HEADER)
                bookkeeping.emplace_back(static_cast<size_t>(chunk.m_start_offset + 32), 4);
        }
        return ON_Write3dmBufferArchive::Internal_WriteOverride(count, data);
    }
};

std::unique_ptr<ON_Object> witness_copy(const ON_Object& object) {
    // Userdata may request DeleteAfterWrite. Serialize a private native duplicate,
    // never the document object. Virtual duplication stays in the original runtime.
    std::unique_ptr<ON_Object> copy(object.Duplicate());
    if (!copy) throw std::runtime_error("native observation duplication failed");
    // Solidity and bounding-box queries lazily fill serialized Brep caches.
    // Evaluate those native queries on the private copy so a later read cannot
    // look like a document edit. Do not overwrite topology/orientation fields.
    if (auto* brep = dynamic_cast<ON_Brep*>(copy.get())) (void)brep->IsSolid();
    if (auto* brep = dynamic_cast<ON_Brep*>(copy.get())) (void)brep->BoundingBox();
    for (const auto* item = object.FirstUserData(); item; item = item->Next()) {
        if (item->IsUnknownUserData())
            throw std::runtime_error("unknown native userdata observation not implemented yet");
        auto* copied = copy->GetUserData(item->m_userdata_uuid);
        if (!copied) throw std::runtime_error("native userdata cannot be copied for observation");
        copied->m_userdata_copycount = item->m_userdata_copycount;
    }
    return copy;
}

// Compact producer: final-byte, private-spool transport.
// SDK serialization/seek overrides must live beside openNURBS in C++; SHA stays
// in Rust. The explicitly supplied capsule is NOT provenance admission: its trusted
// loader must first source-qualify/pin both binaries, own this exact-layout struct
// and keep it, its name and function-code owners alive for the entire GIL-held call.
// No provider pointer, descriptor, archive or document pointer is retained.
// Capsule name: narwhal.runtime_hash.v1; size=sizeof(RuntimeHashV1), version=2.
// Version 2 adds `bytes` (narwhal_runtime_hash_bytes_v1): the same SHA256 in memory.
// File signature is the existing narwhal_runtime_hash_file_v1 ABI (POSIX fd here).
// Deadline/signal checks are cooperative at native callback/operation boundaries;
// no unsafe interruption inside SDK Duplicate/WriteObject or the Rust hash call.
using RuntimeHashV1 = NwoHashProvider;
constexpr uint64_t compact_disk = 1024ull * 1024 * 1024;
constexpr uint64_t compact_total = 4ull * 1024 * 1024 * 1024;
constexpr uint64_t compact_writes = 8ull * 1024 * 1024 * 1024;
constexpr uint64_t compact_operations = 16ull * 1024 * 1024;
constexpr uint64_t compact_duplicate = 256ull * 1024 * 1024;
constexpr uint64_t compact_output = 32ull * 1024 * 1024;
struct CompactBudget {
    int (*cancel)(void*) = nullptr;
    void* cancel_context = nullptr;
    uint64_t writes = 0, operations = 0, serialized = 0, duplicates = 0;
    uint64_t disk_limit = compact_disk, output_limit = compact_output;
    std::chrono::steady_clock::time_point end;
    explicit CompactBudget(unsigned milliseconds)
        : end(std::chrono::steady_clock::now() + std::chrono::milliseconds(milliseconds)) {}
    std::chrono::steady_clock::time_point now() const {
        return std::chrono::steady_clock::now();
    }
    void check() {
        if (now() >= end)
            throw std::runtime_error("compact observation deadline");
        if (cancel && cancel(cancel_context) != 0)
            throw std::runtime_error("compact observation cancelled");
    }
    void operation() {
        // Deadline/signal polling is cooperative: every 256 SDK operations is
        // well under a millisecond apart, without a clock read and signal poll per byte run.
        if ((operations & 255) == 0) check();
        if (++operations > compact_operations)
            throw std::runtime_error("compact observation operation limit");
    }
    void charge_write(uint64_t count) {
        operation();
        if (count > compact_writes - writes)
            throw std::runtime_error("compact observation write traffic limit");
        writes += count;
    }
};

// No named spool survives creation. No environment-selected directory, symlink,
// pathname re-open, shared scratch or retained archive. All error exits close it.
class CompactSpool {
    int fd_ = -1;
public:
    CompactBudget& budget;
    uint64_t size = 0;
    explicit CompactSpool(CompactBudget& b) : budget(b) {
#ifdef _WIN32
        throw std::runtime_error("compact spool not qualified on Windows yet");
#endif
    }
    // The private file is created only when a row outgrows the in-memory window: most rows
    // never touch it (per-row file syscalls made compact slower than legacy on small parts).
    void open_file() {
        if (fd_ >= 0) return;
#ifndef _WIN32
        // Linux O_TMPFILE creates an unnamed inode atomically: no unlink race or
        // named residue, even if creation/admission fails. Unsupported FS refuses.
        fd_ = open("/tmp", O_TMPFILE | O_RDWR | O_CLOEXEC, 0600);
        if (fd_ < 0) throw std::runtime_error("private compact spool creation failed");
        struct stat st{};
        if (fstat(fd_, &st) != 0 || !S_ISREG(st.st_mode)
            || st.st_nlink != 0 || st.st_uid != geteuid() || (st.st_mode & 077) != 0) {
            close(fd_); fd_ = -1;
            throw std::runtime_error("private compact spool admission failed");
        }
#else
        // HANDLE privacy/delete semantics need their own actual-host qualification.
        throw std::runtime_error("compact spool not qualified on Windows yet");
#endif
    }
    ~CompactSpool() {
#ifndef _WIN32
        if (fd_ >= 0) close(fd_);
#endif
    }
    CompactSpool(const CompactSpool&) = delete;
    CompactSpool& operator=(const CompactSpool&) = delete;
    void write(uint64_t offset, const void* data, size_t count) {
        budget.charge_write(count);
        if (offset > budget.disk_limit || count > budget.disk_limit - offset)
            throw std::runtime_error("compact observation disk limit");
        // Write-behind window: the SDK writes a few bytes at a time, and one pwrite per
        // field cost ~2 s for a 17 MB archive. Writes inside or appending to the window
        // are copied in memory; any other offset (a backpatch into flushed bytes) flushes
        // and goes straight to the file. The final file bytes are unchanged.
        const auto* bytes = static_cast<const unsigned char*>(data);
        const uint64_t end = window_base + window.size();
        if (offset >= window_base && offset <= end && offset + count <= window_base + window_limit) {
            if (window.capacity() < window_limit) window.reserve(window_limit);  // once per spool
            const size_t inside = static_cast<size_t>(std::min<uint64_t>(count, end - offset));
            std::memcpy(window.data() + (offset - window_base), bytes, inside);
            window.insert(window.end(), bytes + inside, bytes + count);   // append, no zero-fill
            size = std::max(size, offset + count);
            return;
        }
        flush();
        if (offset == window_base && count <= window_limit) {
            window.insert(window.end(), bytes, bytes + count);   // empty after flush
            size = std::max(size, offset + count);
            return;
        }
        raw_write(offset, bytes, count);
        window_base = size;
    }
    // One spool serves a whole observation: reopening an O_TMPFILE per row dominated
    // small-object models. Truncation discards the previous row's bytes entirely.
    void reset() {
#ifndef _WIN32
        if (fd_ >= 0 && ftruncate(fd_, 0) != 0) throw std::runtime_error("compact spool reset failed");
#endif
        spilled = false;
        size = 0;
        window.clear();
        window_base = 0;
    }
    void flush() {
        if (window.empty()) return;
        raw_write(window_base, window.data(), window.size());
        window_base += window.size();
        window.clear();
    }
private:
    static constexpr size_t window_limit = 8 * 1024 * 1024;
    std::vector<unsigned char> window;
    uint64_t window_base = 0;
    bool spilled = false;          // this row's bytes reached the file
    void raw_write(uint64_t offset, const unsigned char* p, size_t count) {
        open_file();
        spilled = true;
#ifndef _WIN32
        size_t done = 0;
        while (done < count) {
            budget.operation();
            const size_t block = std::min(count - done, size_t(64 * 1024));
            const auto n = pwrite(fd_, p + done, block, static_cast<off_t>(offset + done));
            if (n < 0 && errno == EINTR) continue;
            if (n <= 0) throw std::runtime_error("compact spool write failed");
            done += static_cast<size_t>(n);
        }
        size = std::max(size, offset + count);
#else
        (void)offset; (void)p; (void)count;
        throw std::runtime_error("compact spool unavailable");
#endif
    }
public:
    std::array<unsigned char, 32> hash(const RuntimeHashV1& provider) {
        budget.check();
        if (!spilled && window_base == 0 && window.size() == size) {
            // Whole row still in memory: the same SHA256 over the same final bytes.
            std::array<unsigned char, 32> result{};
            if (provider.bytes(window.data(), size, result.data(), result.size()) != 0)
                throw std::runtime_error("compact runtime hash failed");
            budget.check();
            return result;
        }
        flush();
#ifndef _WIN32
        struct stat before{}, after{};
        if (fstat(fd_, &before) || before.st_nlink || !S_ISREG(before.st_mode)
            || static_cast<uint64_t>(before.st_size) != size)
            throw std::runtime_error("compact spool pre-hash admission failed");
        std::array<unsigned char, 32> result{};
        if (provider.file(static_cast<uintptr_t>(fd_), size, result.data(), result.size()) != 0)
            throw std::runtime_error("compact runtime hash failed");
        if (fstat(fd_, &after) || before.st_dev != after.st_dev || before.st_ino != after.st_ino
            || before.st_size != after.st_size || after.st_nlink
            || before.st_mtim.tv_sec != after.st_mtim.tv_sec
            || before.st_mtim.tv_nsec != after.st_mtim.tv_nsec
            || before.st_ctim.tv_sec != after.st_ctim.tv_sec
            || before.st_ctim.tv_nsec != after.st_ctim.tv_nsec)
            throw std::runtime_error("compact spool changed while hashing");
        budget.check();
        return result;
#else
        throw std::runtime_error("compact spool unavailable");
#endif
    }
};

class CompactArchive final : public ON_BinaryArchive {
    CompactSpool& spool;
    const uint64_t base, end_limit;
    uint64_t position = 0;
public:
    uint64_t length = 0;
    CompactArchive(CompactSpool& s, uint64_t offset, uint64_t remaining = compact_total)
        : ON_BinaryArchive(ON::archive_mode::write3dm), spool(s), base(offset),
          end_limit(std::min(s.budget.disk_limit, offset + remaining)) {
        SetArchive3dmVersion(80);
        ON_SetBinaryArchiveOpenNURBSVersion(*this, ON::Version());
    }
    bool AtEnd() const override { return position == length; }
    bool Flush() override { spool.budget.check(); return true; }
protected:
    ON__UINT64 Internal_CurrentPositionOverride() const override { return position; }
    bool Internal_SeekFromCurrentPositionOverride(int offset) override {
        spool.budget.operation();
        if ((offset < 0 && uint64_t(-int64_t(offset)) > position)
            || (offset > 0 && uint64_t(offset) > spool.budget.disk_limit - position)) return false;
        position = uint64_t(int64_t(position) + offset);
        return true;
    }
    bool Internal_SeekToStartOverride() override {
        spool.budget.operation(); position = 0; return true;
    }
    size_t Internal_ReadOverride(size_t, void*) override { return 0; }
    size_t Internal_WriteOverride(size_t count, const void* data) override {
            EnableCRCCalculation(false);
        ON_3DM_BIG_CHUNK chunk;
        const auto start = CurrentPosition();
        const bool backpatch = count == 8 && GetCurrentChunk(chunk) > 0
            && chunk.m_bLongChunk && start + count == chunk.m_start_offset;
        if (base + position > end_limit || count > end_limit - (base + position))
            throw std::runtime_error("compact observation disk or serialized total limit");
        spool.write(base + position, data, count);
        position += count;
        length = std::max(length, position);
        if (backpatch) {
            const unsigned char zero[4] = {};
            auto normalize = [&](uint64_t offset, size_t n) {
                if (n > sizeof(zero) || offset > length || n > length - offset)
                    throw std::runtime_error("invalid compact archive bookkeeping boundary");
                spool.write(base + offset, zero, n);
            };
            const auto crc = chunk.SizeofCRC();
            if (crc != 0 && chunk.m_end_offset >= crc)
                normalize(chunk.m_end_offset - crc, static_cast<size_t>(crc));
            if (TCODE_OPENNURBS_CLASS_USERDATA_HEADER == chunk.m_typecode)
                normalize(chunk.m_start_offset + 32, 4);
        }
        return count;
    }
};

void compact_u64(Bytes& out, uint64_t value) {
    unsigned char b[8];
    for (unsigned i = 0; i < 8; ++i) b[i] = static_cast<unsigned char>(value >> (8 * i));
    append(out, b, 8);
}
uint64_t compact_archive(CompactSpool& spool, uint64_t base, const ON_Object& object) {
    spool.budget.check();
    // SDK SizeOf is a preflight, not a custom geometry estimator. Duplicate only
    // one object at a time; the qualification process additionally caps RSS/AS.
    const uint64_t bytes = object.SizeOf();
    if (bytes > compact_duplicate || bytes > compact_total - spool.budget.duplicates)
        throw std::runtime_error("compact observation native duplication limit");
    spool.budget.duplicates += bytes;
    auto copy = witness_copy(object);
    spool.budget.check();
    CompactArchive archive(spool, base, compact_total - spool.budget.serialized);
    if (!archive.WriteObject(*copy) || !archive.length)
        throw std::runtime_error("compact native serialization failed");
    if (archive.length > compact_total - spool.budget.serialized)
        throw std::runtime_error("compact observation serialized total limit");
    spool.budget.serialized += archive.length;
    spool.budget.check();
    return archive.length;
}

Bytes compact_model(const ONX_Model& model, const RuntimeHashV1& provider, CompactBudget& budget) {
    budget.check();
    // Render lights are NOT object rows: ONX_Model files them in their own table, which
    // rhino3dm's File3dm.Objects lists after the geometry but cannot find (FindId) or
    // delete (Delete) -- both search model geometry only (bnd_extensions.cpp). Like layers
    // and settings, that table is outside this observation and passes through the SDK
    // untouched; object_count gives the host the matching model-geometry count.
    const unsigned count = model.ActiveComponentCount(ON_ModelComponent::Type::ModelGeometry);
    if (count > max_rows) throw std::runtime_error("observation row limit");
    Bytes output;
    std::unique_ptr<CompactSpool> spool_owner;   // one private spool per observation
    append(output, "NWWIT01\0", 8);
    u32(output, 1); u32(output, 0); u32(output, count);
    ONX_ModelComponentIterator iterator(model, ON_ModelComponent::Type::ModelGeometry);
    unsigned seen = 0;
    for (auto ref = iterator.FirstComponentReference(); !ref.IsEmpty(); ref = iterator.NextComponentReference()) {
        budget.check();
        if (++seen > count) throw std::runtime_error("observation membership changed");
        const auto* component = dynamic_cast<const ON_ModelGeometryComponent*>(ref.ModelComponent());
        if (!component) throw std::runtime_error("unsupported native model component");
        const auto* geometry = component->Geometry(nullptr);
        const auto* attributes = component->Attributes(nullptr);
        if (!geometry || !attributes) throw std::runtime_error("incomplete native object");
        char id[37] = {};
        ON_UuidToString(attributes->m_uuid, id);
        // UTF-8 cannot be shorter than this SDK wide-unit count. Bound the
        // conversion allocation before materializing even a refused name.
        if (attributes->m_name.Length() > static_cast<int>(max_name))
            throw std::runtime_error("observation name limit");
        const ON_String name(attributes->m_name);
        const auto name_length = static_cast<size_t>(name.Length());
        if (name_length > max_name) throw std::runtime_error("observation name limit");
        const uint64_t row_size = 36 + 4 + name_length + 16 + 32;
        if (output.size() > budget.output_limit || row_size > budget.output_limit - output.size())
            throw std::runtime_error("compact observation output limit");
        // One private spool per observation, emptied per row: a fresh O_TMPFILE (open,
        // admission fstat, close) per row cost more than small rows' serialization.
        if (!spool_owner) spool_owner = std::make_unique<CompactSpool>(budget);
        else spool_owner->reset();
        CompactSpool& spool = *spool_owner;
        const unsigned char zero[8] = {};
        spool.write(0, zero, 8);
        const uint64_t geometry_length = compact_archive(spool, 8, *geometry);
        const uint64_t attributes_length = compact_archive(spool, 8 + geometry_length, *attributes);
        unsigned char prefix[8];
        for (unsigned i = 0; i < 8; ++i) prefix[i] = static_cast<unsigned char>(geometry_length >> (8 * i));
        spool.write(0, prefix, 8);
        const auto digest = spool.hash(provider); // final canonical bytes ONLY
        append(output, id, 36);
        blob(output, name.Array(), name_length);
        compact_u64(output, geometry_length);
        compact_u64(output, attributes_length);
        append(output, digest.data(), digest.size());
    }
    if (seen != count) throw std::runtime_error("observation membership changed");
    budget.check();
    return output;
}

} // namespace
