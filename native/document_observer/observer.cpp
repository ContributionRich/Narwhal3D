// openNURBS host glue. Rust owns the document registry and single history.
// Optional qualified lifetime tokens own no geometry or OCCT shapes; their native
// destructors only flag releases. Pinned-wheel file-wrapper cleanup is opt-in.
// Compile ONLY against the pinned rhino3dm source and matching openNURBS headers.
#ifdef NARWHAL_OBSERVER_NATIVE
#include "opennurbs.h"
#include "opennurbs_extensions.h"
#else
#include "bindings.h"
#include <pybind11/conduit/pybind11_conduit_v1.h>
#endif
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
#ifdef NARWHAL_COMPACT_TEST
    std::chrono::milliseconds skew{0};   // test clock: simulated time already spent
#endif
    std::chrono::steady_clock::time_point now() const {
#ifdef NARWHAL_COMPACT_TEST
        return std::chrono::steady_clock::now() + skew;
#else
        return std::chrono::steady_clock::now();
#endif
    }
    void check() {
        if (now() >= end)
            throw std::runtime_error("compact observation deadline");
        if (cancel && cancel(cancel_context) != 0)
            throw std::runtime_error("compact observation cancelled");
    }
#ifdef NARWHAL_COMPACT_TEST
    void (*interrupt)() = nullptr;
    uint64_t interrupt_at = 0;
    bool fast_crc = true;
#endif
    void operation() {
#ifdef NARWHAL_COMPACT_TEST
        if (interrupt_at && operations == interrupt_at && interrupt) interrupt();
#endif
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
#ifdef NARWHAL_COMPACT_TEST
        if (spool.budget.fast_crc)
#endif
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

#ifndef NARWHAL_OBSERVER_NATIVE

const RuntimeHashV1& compact_provider(PyObject* capsule) {
    const auto* provider = static_cast<const RuntimeHashV1*>(
        PyCapsule_GetPointer(capsule, "narwhal.runtime_hash.v1"));
    if (!provider) throw std::runtime_error("native runtime hash capsule required");
    if (provider->size != sizeof(RuntimeHashV1) || provider->version != 2
        || !provider->abi || !provider->file || !provider->bytes || provider->abi() != 1)
        throw std::runtime_error("native runtime hash ABI mismatch");
    return *provider;
}
PyObject* observe_compact(PyObject*, PyObject* args) {
    PyObject *obj, *capsule;
    unsigned milliseconds = 120000;
    if (!PyArg_ParseTuple(args, "OO|I", &obj, &capsule, &milliseconds)) return nullptr;
    try {
        if (!milliseconds || milliseconds > 120000)
            throw std::runtime_error("compact observation deadline limit");
        const auto& provider = compact_provider(capsule);
        auto* bound = pybind11_conduit_v1::get_type_pointer_ephemeral<BND_ONXModel>(obj);
        if (!bound || !bound->m_model) throw std::runtime_error("compatible File3dm required");
        // The borrowed table and capsule stay pinned for the synchronous ABI call.
        NwoRequest request{sizeof(NwoRequest), 1, 2, milliseconds,
            bound->m_model.get(), 0, [](void*) { return PyErr_CheckSignals(); }, nullptr};
        NwoBuffer output{};
        const int status = nwo_observe_with_hash_v1(&request, &provider, &output);
        if (status != 0) {
            const char* error = nwo_last_error_v1();
            throw std::runtime_error(error && *error ? error : "native compact observation refused");
        }
        py::object result = py::reinterpret_steal<py::object>(
            PyBytes_FromStringAndSize(reinterpret_cast<const char*>(output.ptr), output.len));
        nwo_free_v1(output);
        if (!result) return nullptr;
        return result.release().ptr();
    } catch (const std::bad_alloc&) { return PyErr_NoMemory(); }
    catch (const std::exception& error) {
        if (!PyErr_Occurred()) PyErr_SetString(PyExc_RuntimeError, error.what());
        return nullptr;
    } catch (...) {
        if (!PyErr_Occurred()) PyErr_SetString(PyExc_RuntimeError, "unknown compact observation failure");
        return nullptr;
    }
}


// A1 step 4: the exact-master key a geometry names (the "Narwhal3D:KernelShape" user
// string; "" when it names none). Read through the user-string list found by its
// userdata UUID and matched C++ RTTI, never ON_ClassId::Cast across libraries. Key
// comparison ignores case, as ON_Object::GetUserString does. A key the registry
// cannot carry (non-ASCII or over 256 bytes) refuses the observation by name.
constexpr size_t max_master_key = 256;
std::string master_key(const ON_Object& geometry) {
    const auto* list = dynamic_cast<const ON_UserStringList*>(
        geometry.GetUserData(ON_CLASS_ID(ON_UserStringList)));
    if (!list) return {};
    const ON_wString wanted(L"Narwhal3D:KernelShape");
    for (int i = 0; i < list->m_e.Count(); ++i) {
        const auto& entry = list->m_e[i];
        if (!ON_wString::EqualOrdinal(entry.m_key, wanted, true)) continue;
        const ON_String value(entry.m_string_value);
        const auto length = static_cast<size_t>(value.Length());
        if (length > max_master_key) throw std::runtime_error("observation master key not admissible");
        std::string key(value.Array() ? value.Array() : "", length);
        for (unsigned char c : key)
            if (c < 0x21 || c > 0x7e) throw std::runtime_error("observation master key not admissible");
        return key;
    }
    return {};
}

// NWOBS02 (only when the pinned runtime-hash capsule is supplied, then always): each
// canonical geometry/attribute witness is either its exact bytes (u32 length, bytes) or
// a DIGEST FIELD -- u32 0xFFFFFFFF, u8 kind (1 = SHA-256), u64 length, 32-byte SHA-256
// over every final canonical byte (the same bytes an exact field would carry), never
// geometry. A field is exact while it fits max_object AND the batch's exact-byte budget;
// otherwise it is digested through the compact private spool (bounded memory window,
// unnamed private file beyond it). Rust fingerprints every NWOBS02 row from the fields'
// lengths and SHA-256s, so the chosen form never changes a row's fingerprint.
constexpr uint32_t digest_field_marker = 0xFFFFFFFFu;
constexpr unsigned char digest_kind_sha256 = 1;
constexpr size_t exact_budget = 64 * 1024 * 1024;
constexpr unsigned field_deadline_ms = 120000;
struct LargeFields {
    const RuntimeHashV1& provider;
    CompactBudget budget;
    std::unique_ptr<CompactSpool> spool;
    size_t exact_left = exact_budget;
    const unsigned deadline_ms;
#ifdef NARWHAL_COMPACT_TEST
    unsigned test_field_cost_ms = 0;   // simulated duration of each digested field
#endif
    LargeFields(const RuntimeHashV1& p, unsigned milliseconds)
        : provider(p), budget(milliseconds), deadline_ms(milliseconds) {}
};
thread_local LargeFields* large_fields = nullptr;   // set only for one GIL-held observe call

void digest_field(Bytes& out, const ON_Object& object) {
    if (!large_fields)
        throw std::runtime_error("observation field over 16 MiB needs the pinned runtime hash (not supplied)");
    auto& large = *large_fields;
    // The cooperative deadline bounds each digested field (one SDK duplicate, one
    // serialization, one hash), not the whole document: a document of several
    // multi-million-vertex meshes exceeded a single 120 s window on a loaded host.
    large.budget.end = large.budget.now() + std::chrono::milliseconds(large.deadline_ms);
    if (!large.spool) large.spool = std::make_unique<CompactSpool>(large.budget);
    else large.spool->reset();
    const uint64_t length = compact_archive(*large.spool, 0, object);
#ifdef NARWHAL_COMPACT_TEST
    large.budget.skew += std::chrono::milliseconds(large.test_field_cost_ms);
#endif
    const auto digest = large.spool->hash(large.provider);
    u32(out, digest_field_marker);
    append(out, &digest_kind_sha256, 1);
    compact_u64(out, length);
    append(out, digest.data(), digest.size());
}

// Returns false only when a canonical archive outgrew `limit`; the caller then releases
// this attempt's duplicate and buffer before the digest pass.
bool exact_archive(Bytes& out, const ON_Object& object, bool raw, bool fast_crc, size_t limit) {
    auto copy = witness_copy(object);
    WitnessArchive buffer(!raw, fast_crc, limit);
    if (!buffer.WriteObject(*copy)) {
        if (!raw && buffer.over_limit) return false;
        throw std::runtime_error("native observation serialization failed or exceeded limit");
    }
    if (raw) {
        blob(out, buffer.Buffer(), buffer.SizeOfArchive());
    } else {
        // The buffer is owned solely by this local archive, never by the document.
        auto* canonical = static_cast<unsigned char*>(const_cast<void*>(buffer.Buffer()));
        const auto size = buffer.SizeOfArchive();
        for (const auto& field : buffer.bookkeeping) {
            if (field.first > size || field.second > size - field.first)
                throw std::runtime_error("invalid native archive bookkeeping boundary");
            std::fill(canonical + field.first, canonical + field.first + field.second, 0);
        }
        // This is a comparison witness, NOT an importable geometry archive. Copy
        // counters and redundant CRC words are not document state; all payload bytes
        // remain. The raw test interface verifies actual archive round trips separately.
        blob(out, canonical, size);
        if (large_fields) large_fields->exact_left -= size;
    }
    return true;
}

void archive(Bytes& out, const ON_Object& object, bool raw, bool fast_crc) {
    const size_t limit = large_fields && !raw ? std::min(max_object, large_fields->exact_left) : max_object;
    if (!exact_archive(out, object, raw, fast_crc, limit)) digest_field(out, object);
}

#ifdef NARWHAL_COMPACT_TEST
#include "test_compact_fixture.h"
#endif

PyObject* observe_impl(PyObject* obj, bool full, bool raw = false, bool fast_crc = true,
                       PyObject* capsule = nullptr) {
    try {
        std::unique_ptr<LargeFields> large;
        if (capsule && full && !raw) large = std::make_unique<LargeFields>(compact_provider(capsule), field_deadline_ms);
        struct Scope {
            explicit Scope(LargeFields* l) { large_fields = l; }
            ~Scope() { large_fields = nullptr; }
        } scope(large.get());
        // The GIL stays held. The borrowed pointer never escapes this call and no
        // geometry or attributes are changed. The loader must additionally pin the
        // rhino3dm build: conduit ABI/type checking is not source-layout provenance.
        auto* bound = pybind11_conduit_v1::get_type_pointer_ephemeral<BND_ONXModel>(obj);
        if (!bound) {
            if (!PyErr_Occurred()) PyErr_SetString(PyExc_TypeError, "compatible File3dm required");
            return nullptr;
        }
        const ONX_Model* model = bound->m_model.get();
        if (!model) throw std::runtime_error("native model unavailable");
        // Render lights are NOT object rows: ONX_Model files them in their own table, which
        // rhino3dm's File3dm.Objects lists after the geometry but cannot find (FindId) or
        // delete (Delete) -- both search model geometry only (bnd_extensions.cpp). Like layers
        // and settings, that table is outside this observation and passes through the SDK
        // untouched; object_count gives the host the matching model-geometry count.
        const unsigned count = model->ActiveComponentCount(ON_ModelComponent::Type::ModelGeometry);
        if (count > max_rows) throw std::runtime_error("observation row limit");
        Bytes output;
        // Pre-size from the previous observation of the same kind (only a capacity
        // hint, never content): regrowing a ~20 MB vector cost ~14% of observe().
        static size_t last_size[3] = {0, 0, 0};
        const int kind = raw ? 0 : full ? 1 : 2;
        output.reserve(std::min(max_batch, last_size[kind] + last_size[kind] / 8 + 4096));
        const char* magic = raw ? "NWRAW01\0" : large ? "NWOBS02\0" : full ? "NWOBS01\0" : "NWIDX02\0";
        append(output, magic, 8);
        u32(output, count);
        ONX_ModelComponentIterator iterator(*model, ON_ModelComponent::Type::ModelGeometry);
        unsigned seen = 0;
        for (auto ref = iterator.FirstComponentReference(); !ref.IsEmpty(); ref = iterator.NextComponentReference()) {
            if (++seen > count) throw std::runtime_error("observation membership changed");
            // ON_ClassId::Cast compares per-library class registry identities.
            // C++ RTTI checks the actual pinned cross-module type instead.
            const auto* component = dynamic_cast<const ON_ModelGeometryComponent*>(ref.ModelComponent());
            if (!component) throw std::runtime_error("unsupported native model component");
            const auto* geometry = component->Geometry(nullptr);
            const auto* attributes = component->Attributes(nullptr);
            if (!geometry || !attributes) throw std::runtime_error("incomplete native object");
            char id[37] = {};
            ON_UuidToString(attributes->m_uuid, id);
            append(output, id, 36);
            const ON_String name(attributes->m_name);
            const auto name_length = static_cast<size_t>(name.Length());
            if (name_length > max_name) throw std::runtime_error("observation name limit");
            blob(output, name.Array(), name_length);
            if (full) {
                archive(output, *geometry, raw, fast_crc);
                archive(output, *attributes, raw, fast_crc);
            } else {
                const auto key = master_key(*geometry);
                blob(output, key.data(), key.size());
            }
        }
        if (seen != count) throw std::runtime_error("observation membership changed");
        last_size[kind] = output.size();
        return PyBytes_FromStringAndSize(reinterpret_cast<const char*>(output.data()),
                                        static_cast<Py_ssize_t>(output.size()));
    } catch (const std::bad_alloc&) {
        return PyErr_NoMemory();
    } catch (const std::exception& error) {
        PyErr_SetString(PyExc_RuntimeError, error.what());
        return nullptr;
    } catch (...) {
        PyErr_SetString(PyExc_RuntimeError, "unknown native observation failure");
        return nullptr;
    }
}

// The number of object rows an observation lists: active model geometry (no lights).
PyObject* object_count(PyObject*, PyObject* obj) {
    try {
        auto* bound = pybind11_conduit_v1::get_type_pointer_ephemeral<BND_ONXModel>(obj);
        if (!bound) {
            if (!PyErr_Occurred()) PyErr_SetString(PyExc_TypeError, "compatible File3dm required");
            return nullptr;
        }
        if (!bound->m_model) throw std::runtime_error("native model unavailable");
        return PyLong_FromUnsignedLong(bound->m_model->ActiveComponentCount(ON_ModelComponent::Type::ModelGeometry));
    } catch (const std::exception& error) {
        PyErr_SetString(PyExc_RuntimeError, error.what());
        return nullptr;
    }
}

PyObject* observe(PyObject*, PyObject* args) {
    PyObject *obj, *capsule = nullptr;
    if (!PyArg_ParseTuple(args, "O|O", &obj, &capsule)) return nullptr;
    return observe_impl(obj, true, false, true, capsule == Py_None ? nullptr : capsule);
}
PyObject* index(PyObject*, PyObject* obj) { return observe_impl(obj, false); }
PyObject* raw_observe(PyObject*, PyObject* obj) { return observe_impl(obj, true, true); }
PyObject* observe_reference(PyObject*, PyObject* obj) { return observe_impl(obj, true, false, false); }

// A1 step 4: an NWIDX02 witness of exactly the named objects that are in the document
// (in the order named; a missing id is simply not listed), for the registry's
// `masters` operation. `ids` is a tuple of canonical UUID strings.
PyObject* masters(PyObject*, PyObject* args) {
    PyObject *obj, *ids;
    if (!PyArg_ParseTuple(args, "OO!", &obj, &PyTuple_Type, &ids)) return nullptr;
    try {
        auto* bound = pybind11_conduit_v1::get_type_pointer_ephemeral<BND_ONXModel>(obj);
        if (!bound) {
            if (!PyErr_Occurred()) PyErr_SetString(PyExc_TypeError, "compatible File3dm required");
            return nullptr;
        }
        if (!bound->m_model) throw std::runtime_error("native model unavailable");
        const auto count = PyTuple_GET_SIZE(ids);
        if (count < 0 || static_cast<size_t>(count) > max_rows) throw std::runtime_error("observation row limit");
        Bytes rows;
        uint32_t listed = 0;
        std::set<std::string> seen;
        for (Py_ssize_t i = 0; i < count; ++i) {
            Py_ssize_t size = 0;
            const char* text = PyUnicode_AsUTF8AndSize(PyTuple_GET_ITEM(ids, i), &size);
            if (!text) return nullptr;
            if (size != 36) throw std::runtime_error("observation id must be a canonical UUID");
            const std::string id(text, 36);
            if (!seen.insert(id).second) continue;
            auto ref = bound->m_model->ComponentFromId(ON_ModelComponent::Type::ModelGeometry, ON_UuidFromString(id.c_str()));
            const auto* component = dynamic_cast<const ON_ModelGeometryComponent*>(ref.ModelComponent());
            if (!component) continue;                      // not in the document
            const auto* geometry = component->Geometry(nullptr);
            const auto* attributes = component->Attributes(nullptr);
            if (!geometry || !attributes) throw std::runtime_error("incomplete native object");
            char canonical[37] = {};
            ON_UuidToString(attributes->m_uuid, canonical);
            append(rows, canonical, 36);
            const ON_String name(attributes->m_name);
            const auto name_length = static_cast<size_t>(name.Length());
            if (max_name < name_length) throw std::runtime_error("observation name limit");
            blob(rows, name.Array(), name_length);
            const auto key = master_key(*geometry);
            blob(rows, key.data(), key.size());
            ++listed;
        }
        Bytes output;
        append(output, "NWIDX02\0", 8);
        u32(output, listed);
        append(output, rows.data(), rows.size());
        return PyBytes_FromStringAndSize(reinterpret_cast<const char*>(output.data()),
                                        static_cast<Py_ssize_t>(output.size()));
    } catch (const std::bad_alloc&) {
        return PyErr_NoMemory();
    } catch (const std::exception& error) {
        PyErr_SetString(PyExc_RuntimeError, error.what());
        return nullptr;
    }
}

PyObject* copy_attributes(PyObject*, PyObject* args) {
    PyObject *source_obj, *holder_obj;
    const char* id;
    if (!PyArg_ParseTuple(args, "OsO", &source_obj, &id, &holder_obj)) return nullptr;
    try {
        auto* source = pybind11_conduit_v1::get_type_pointer_ephemeral<BND_ONXModel>(source_obj);
        if (!source) return nullptr;
        auto* holder = pybind11_conduit_v1::get_type_pointer_ephemeral<BND_ONXModel>(holder_obj);
        if (!holder) return nullptr;
        if (!source->m_model || !holder->m_model || source->m_model == holder->m_model)
            throw std::runtime_error("a separate private attribute holder is required");
        if (holder->m_model->ActiveComponentCount(ON_ModelComponent::Type::ModelGeometry) >= max_rows)
            throw std::runtime_error("attribute holder limit");
        auto ref = source->m_model->ComponentFromId(ON_ModelComponent::Type::ModelGeometry, ON_UuidFromString(id));
        auto* component = dynamic_cast<const ON_ModelGeometryComponent*>(ref.ModelComponent());
        if (!component || !component->Attributes(nullptr)) throw std::runtime_error("source attributes missing");
        // BND_CommonObject RTTI is hidden by rhino3dm. Obtain a target wrapper via
        // its supported API instead. The holder's dummy points ONLY own attributes;
        // they are never document geometry, queried as shapes, or exported.
        auto table = py::reinterpret_borrow<py::object>(holder_obj).attr("Objects");
        auto source_table = py::reinterpret_borrow<py::object>(source_obj).attr("Objects");
        py::object source_attributes = source_table.attr("FindId")(std::string(id)).attr("Attributes");
        auto key = table.attr("AddPoint")(0.0, 0.0, 0.0, source_attributes);
        std::string target_id = py::str(key);
        auto target_ref = holder->m_model->ComponentFromId(ON_ModelComponent::Type::ModelGeometry, ON_UuidFromString(target_id.c_str()));
        auto* target = dynamic_cast<const ON_ModelGeometryComponent*>(target_ref.ModelComponent());
        if (!target || !target->Attributes(nullptr)) throw std::runtime_error("attribute holder creation failed");
        // The destination object was just created in a private holder, not a document.
        auto* target_attributes = const_cast<ON_3dmObjectAttributes*>(target->Attributes(nullptr));
        // Preserve userdata copied by the ORIGINAL binding. Cross-library ON class
        // registries cannot safely duplicate arbitrary userdata, even with matching
        // layouts. Moving the already-copied list needs no class-ID conversion.
        ON_3dmObjectAttributes saved_userdata;
        saved_userdata.MoveUserData(*target_attributes);
        *target_attributes = *component->Attributes(nullptr);
        target_attributes->PurgeUserData();
        target_attributes->MoveUserData(saved_userdata);
        for (const auto* item = component->Attributes(nullptr)->FirstUserData(); item; item = item->Next()) {
            if (auto* copied = target_attributes->GetUserData(item->m_userdata_uuid))
                copied->m_userdata_copycount = item->m_userdata_copycount;
        }
        py::object result = table.attr("FindId")(key).attr("Attributes");
        return result.release().ptr();
    } catch (py::error_already_set& error) {
        error.restore();
        return nullptr;
    } catch (const std::bad_alloc&) {
        return PyErr_NoMemory();
    } catch (const std::exception& error) {
        PyErr_SetString(PyExc_RuntimeError, error.what());
        return nullptr;
    } catch (...) {
        PyErr_SetString(PyExc_RuntimeError, "native attribute copy failed");
        return nullptr;
    }
}



// Native lease: no Python calls, geometry pointers or allocations on release.
struct LeaseEntry { std::string key; std::atomic<bool> released{false}; std::weak_ptr<struct Lease> weak; };
struct Lease {
    LeaseEntry* entry;
    explicit Lease(LeaseEntry* value):entry(value){}
    ~Lease() noexcept { entry->released.store(true,std::memory_order_release); }
};
struct LeaseState { std::map<std::string,std::unique_ptr<LeaseEntry>> entries; };
LeaseState& leases() { static auto* value=new LeaseState; return *value; }
const ON_UUID lease_uuid=ON_UuidFromString("ce3bc21d-7639-439b-8535-635f2c5b7d51");
class MasterLeaseData : public ON_UserData {
public:
    std::shared_ptr<Lease> lease;
    const ON_ClassId* host_userdata_class=nullptr;
    MasterLeaseData() { m_userdata_uuid=lease_uuid; m_userdata_copycount=1; m_application_uuid=ON_nil_uuid; }
    MasterLeaseData(const MasterLeaseData& other):ON_UserData(other),lease(other.lease),host_userdata_class(other.host_userdata_class){}
    // Unregistered, nonarchived subclass. The wheel's native CopyUserData must
    // recognize its OWN ON_UserData base; the observer's separate registry cannot.
    const ON_ClassId* ClassId() const override { return host_userdata_class; }
    ON_Object* Internal_DeepCopy() const override { return new MasterLeaseData(*this); }
    bool Archive() const override { return false; }
    bool Transform(const ON_Xform&) override { return true; }
};

ON_Geometry* exact_brep(PyObject* obj) {
    auto type=py::module_::import("rhino3dm").attr("Brep");
    if (reinterpret_cast<PyObject*>(Py_TYPE(obj))!=type.ptr())
        throw std::runtime_error("exact Brep required");
    auto* info=py::detail::get_type_info(Py_TYPE(obj));
    if (!info || !info->cpptype) throw std::runtime_error("registered native type unavailable");
    auto* pointer=pybind11_conduit_v1::get_raw_pointer_ephemeral(obj,info->cpptype);
    if (!pointer) throw py::error_already_set();
    auto* geometry=static_cast<BND_Brep*>(pointer)->GeometryPointer();
    if (!geometry || !dynamic_cast<const ON_Brep*>(geometry))
        throw std::runtime_error("native Brep unavailable");
    return const_cast<ON_Geometry*>(geometry);
}
void pin_address(const void* address) {
    static auto* pinned=new std::set<const void*>;
    if(pinned->count(address))return;

#ifdef _WIN32
    HMODULE module;
    if(!GetModuleHandleExW(GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS|GET_MODULE_HANDLE_EX_FLAG_PIN,
        reinterpret_cast<LPCWSTR>(address),&module))throw std::runtime_error("cannot pin native ownership library");
#else
    Dl_info info{};
    if(!dladdr(address,&info) || !info.dli_fname ||
       !dlopen(info.dli_fname,RTLD_NOW|RTLD_NODELETE))throw std::runtime_error("cannot pin native ownership library");
#endif

    pinned->insert(address);
}
void require_main_thread() {
#ifdef _WIN32
    throw std::runtime_error("native master lifetime is NOT_QUALIFIED on Windows; retain strong ownership");
#endif
    auto ident=py::module_::import("threading").attr("main_thread")().attr("ident");
    if(PyLong_AsUnsignedLongLong(ident.ptr())!=PyThread_get_thread_ident())
        throw std::runtime_error("master lifetime operations require the main thread");
}
PyObject* lease_bind(PyObject*,PyObject* args) {
    PyObject* obj;const char* id;
    if(!PyArg_ParseTuple(args,"Os",&obj,&id))return nullptr;
    try {
        if(!id[0] || std::strlen(id)>128)throw std::runtime_error("invalid lease id");
        require_main_thread();
        auto* geometry=exact_brep(obj);
        auto data=std::make_unique<MasterLeaseData>();
        for(auto* item=geometry->FirstUserData();item && !data->host_userdata_class;item=item->Next()) {
            if(dynamic_cast<MasterLeaseData*>(item)) continue;
            for(auto* cls=item->ClassId();cls;cls=cls->BaseClass()) {
                if(std::strcmp(cls->ClassName(),"ON_UserData")==0) {
                    data->host_userdata_class=cls;break;
                }
            }
        }
        if(!data->host_userdata_class)throw std::runtime_error("host-native userdata base unavailable");
        pin_address(reinterpret_cast<const void*>(&pin_address));
        pin_address(data->host_userdata_class);
        auto& entries=leases().entries;
        auto found=entries.find(id);
        if(found!=entries.end()) {
            data->lease=found->second->weak.lock();
            if(!data->lease)throw std::runtime_error("released lease cannot be resurrected");
        } else {
            auto entry=std::make_unique<LeaseEntry>();entry->key=id;
            data->lease=std::make_shared<Lease>(entry.get());entry->weak=data->lease;
            entries.emplace(id,std::move(entry));
        }
        auto* old=geometry->GetUserData(lease_uuid);
        if(old && !dynamic_cast<MasterLeaseData*>(old))throw std::runtime_error("foreign ownership userdata");
        if(old && !geometry->DetachUserData(old))throw std::runtime_error("ownership detach refused");
        if(!geometry->AttachUserData(data.get())) {
            if(old)geometry->AttachUserData(old);
            throw std::runtime_error("ownership attach refused");
        }
        data.release();delete old;
        Py_RETURN_NONE;
    } catch(py::error_already_set& error){error.restore();return nullptr;}
      catch(const std::exception& error){PyErr_SetString(PyExc_RuntimeError,error.what());return nullptr;}
}
PyObject* lease_count(PyObject*,PyObject* obj) {
    try {
        require_main_thread();
        auto* geometry=exact_brep(obj);
        auto* data=dynamic_cast<MasterLeaseData*>(geometry->GetUserData(lease_uuid));
        return PyLong_FromLong(data?data->lease.use_count():0);
    } catch(py::error_already_set& error){error.restore();return nullptr;}
      catch(const std::exception& error){PyErr_SetString(PyExc_RuntimeError,error.what());return nullptr;}
}
PyObject* lease_drain(PyObject*,PyObject*) {
    try {
        require_main_thread();
        auto output=py::list();auto& entries=leases().entries;
        for(auto it=entries.begin();it!=entries.end();) {
            if(it->second->released.load(std::memory_order_acquire)) {
                output.append(py::str(it->first));it=entries.erase(it);
            }else ++it;
        }
        return output.release().ptr();
    } catch(py::error_already_set& error){error.restore();return nullptr;}
      catch(const std::exception& error){PyErr_SetString(PyExc_RuntimeError,error.what());return nullptr;}
}
constexpr const char* capsule_name="Narwhal3D.MasterLease.v1";
void capsule_release(PyObject* capsule) noexcept {
    auto* held=static_cast<std::shared_ptr<Lease>*>(PyCapsule_GetPointer(capsule,capsule_name));
    if(held)delete held;
    else PyErr_Clear();
}
PyObject* lease_hold(PyObject*,PyObject* obj) {
    try {
        require_main_thread();
        auto* data=dynamic_cast<MasterLeaseData*>(exact_brep(obj)->GetUserData(lease_uuid));
        if(!data || !data->lease)throw std::runtime_error("native master ownership is missing");
        auto held=std::make_unique<std::shared_ptr<Lease>>(data->lease);
        auto* capsule=PyCapsule_New(held.get(),capsule_name,capsule_release);
        if(capsule)held.release();
        return capsule;
    } catch(py::error_already_set& error){error.restore();return nullptr;}
      catch(const std::exception& error){PyErr_SetString(PyExc_RuntimeError,error.what());return nullptr;}
}

constexpr const char* native_capsule_name="Narwhal3D.NativeMasterOwner.v1";
void native_capsule_release(PyObject* capsule) noexcept {
    auto* held=static_cast<std::unique_ptr<ON_Object>*>(PyCapsule_GetPointer(capsule,native_capsule_name));
    if(held)delete held;else PyErr_Clear();
}
PyObject* lease_hold_native(PyObject*,PyObject* obj) {
    try {
        require_main_thread();auto* geometry=exact_brep(obj);
        if(!dynamic_cast<MasterLeaseData*>(geometry->GetUserData(lease_uuid)))throw std::runtime_error("native master ownership is missing");
        auto held=std::make_unique<std::unique_ptr<ON_Object>>(geometry->Duplicate());
        if(!*held || !dynamic_cast<MasterLeaseData*>((*held)->GetUserData(lease_uuid)))throw std::runtime_error("native ownership did not survive original-runtime duplicate");
        auto* capsule=PyCapsule_New(held.get(),native_capsule_name,native_capsule_release);
        if(capsule)held.release();return capsule;
    } catch(py::error_already_set& error){error.restore();return nullptr;}
      catch(const std::exception& error){PyErr_SetString(PyExc_RuntimeError,error.what());return nullptr;}
}
PyObject* lease_thread_release(PyObject*,PyObject* capsule) {
    try {
        require_main_thread();
        if(PyCapsule_IsValid(capsule,native_capsule_name)) {
            auto* held=static_cast<std::unique_ptr<ON_Object>*>(PyCapsule_GetPointer(capsule,native_capsule_name));
            std::thread worker([value=std::move(*held)]() mutable {value.reset();});
            {py::gil_scoped_release release;worker.join();}
            Py_RETURN_NONE;
        }
        auto* held=static_cast<std::shared_ptr<Lease>*>(PyCapsule_GetPointer(capsule,capsule_name));
        if(!held)return nullptr;
        auto owned=std::move(*held);
        std::thread worker([value=std::move(owned)]() mutable { value.reset(); });
        {py::gil_scoped_release release;worker.join();}
        Py_RETURN_NONE;
    } catch(py::error_already_set& error){error.restore();return nullptr;}
      catch(const std::exception& error){PyErr_SetString(PyExc_RuntimeError,error.what());return nullptr;}
}

// The pinned wheel allocates both child BND wrappers in FileObjectFromCompRef,
// returns them reference_internal, but BND_FileObject has no owning destructor.
// Claim the otherwise-leaked wrappers only after the Python parent is dead.
struct FileOwner {
    BND_FileObject* identity;
    BND_GeometryBase* geometry;
    BND_3dmObjectAttributes* attributes;
    PyObject* weak;
};
std::set<BND_FileObject*>& claimed_files(){static auto* p=new std::set<BND_FileObject*>;return *p;}
constexpr const char* file_owner_name="Narwhal3D.FileObjectOwner.v1";
void file_owner_release(PyObject* capsule) noexcept {
    auto* owner=static_cast<FileOwner*>(PyCapsule_GetPointer(capsule,file_owner_name));
    if(!owner){PyErr_Clear();return;}
    // Manual/detached finalizer invocation while its parent is alive must never
    // free a child still reachable through the parent. Conservatively leak then.
    PyObject* parent=nullptr;
    const int alive=PyWeakref_GetRef(owner->weak,&parent);
    if(alive==0){delete owner->geometry;delete owner->attributes;}
    else if(alive<0)PyErr_Clear();
    Py_XDECREF(parent);
    claimed_files().erase(owner->identity);
    Py_DECREF(owner->weak);delete owner;
}
PyObject* file_owner(PyObject*,PyObject* obj) {
    try {
        require_main_thread();
        auto type=py::module_::import("rhino3dm").attr("File3dmObject");
        if(reinterpret_cast<PyObject*>(Py_TYPE(obj))!=type.ptr())throw std::runtime_error("exact File3dmObject required");
        auto* bound=pybind11_conduit_v1::get_type_pointer_ephemeral<BND_FileObject>(obj);
        if(!bound)return nullptr;
        if(claimed_files().count(bound))Py_RETURN_NONE;
        if(!bound->m_geometry || !bound->m_attributes)throw std::runtime_error("native file-object children unavailable");
        pin_address(reinterpret_cast<const void*>(&pin_address));
        pin_address(bound->m_geometry->GeometryPointer()->ClassId());
        auto* weak=PyWeakref_NewRef(obj,nullptr);if(!weak)return nullptr;
        auto owner=std::make_unique<FileOwner>(FileOwner{bound,bound->m_geometry,bound->m_attributes,weak});
        auto* raw=PyCapsule_New(owner.get(),file_owner_name,file_owner_release);
        if(!raw){Py_DECREF(weak);return nullptr;}
        owner.release();py::object capsule=py::reinterpret_steal<py::object>(raw);
        claimed_files().insert(bound);
        auto finalizer=py::module_::import("weakref").attr("finalize")(py::handle(obj),py::module_::import("builtins").attr("id"),capsule);
        finalizer.attr("atexit")=false;
        Py_RETURN_NONE;
    } catch(py::error_already_set& error){error.restore();return nullptr;}
      catch(const std::exception& error){PyErr_SetString(PyExc_RuntimeError,error.what());return nullptr;}
}

PyObject* lease_key(PyObject*,PyObject* obj) {
    try {
        require_main_thread();
        auto* data=dynamic_cast<MasterLeaseData*>(exact_brep(obj)->GetUserData(lease_uuid));
        if(!data)Py_RETURN_NONE;
        return PyUnicode_FromString(data->lease->entry->key.c_str());
    } catch(py::error_already_set& error){error.restore();return nullptr;}
      catch(const std::exception& error){PyErr_SetString(PyExc_RuntimeError,error.what());return nullptr;}
}
PyObject* lease_unbind(PyObject*,PyObject* obj) {
    try {
        require_main_thread();auto* geometry=exact_brep(obj);
        auto* data=geometry->GetUserData(lease_uuid);
        if(data && !dynamic_cast<MasterLeaseData*>(data))throw std::runtime_error("foreign master lifetime userdata");
        if(data){if(!geometry->DetachUserData(data))throw std::runtime_error("master lifetime detach refused");delete data;}
        Py_RETURN_NONE;
    } catch(py::error_already_set& error){error.restore();return nullptr;}
      catch(const std::exception& error){PyErr_SetString(PyExc_RuntimeError,error.what());return nullptr;}
}
PyObject* lease_hold_key(PyObject*,PyObject* obj) {
    try {
        require_main_thread();auto key=py::cast<std::string>(py::handle(obj));
        auto found=leases().entries.find(key);if(found==leases().entries.end())Py_RETURN_NONE;
        auto lease=found->second->weak.lock();if(!lease)Py_RETURN_NONE;
        auto held=std::make_unique<std::shared_ptr<Lease>>(std::move(lease));
        auto* capsule=PyCapsule_New(held.get(),capsule_name,capsule_release);
        if(capsule)held.release();return capsule;
    } catch(py::error_already_set& error){error.restore();return nullptr;}
      catch(const std::exception& error){PyErr_SetString(PyExc_RuntimeError,error.what());return nullptr;}
}
PyObject* lease_stats(PyObject*,PyObject*) {
    try {
        require_main_thread();size_t pending=0;long owners=0;
        for(const auto& entry:leases().entries){pending+=entry.second->released.load(std::memory_order_acquire);owners+=entry.second->weak.use_count();}
        return Py_BuildValue("{sK,sK,sK,sL}","entries",static_cast<unsigned long long>(leases().entries.size()),"pending",static_cast<unsigned long long>(pending),"file_owners",static_cast<unsigned long long>(claimed_files().size()),"owners",static_cast<long long>(owners));
    } catch(py::error_already_set& error){error.restore();return nullptr;}
      catch(const std::exception& error){PyErr_SetString(PyExc_RuntimeError,error.what());return nullptr;}
}
PyObject* master_lifetime_abi(PyObject*,PyObject*) {
#ifdef _WIN32
    return PyLong_FromLong(0);
#else
    return PyLong_FromLong(1);
#endif
}
PyMethodDef methods[] = {
    {"master_lifetime_abi", master_lifetime_abi, METH_NOARGS, "Master lifetime ABI; zero on unqualified platforms."},
    {"lease_key", lease_key, METH_O, "Native ownership identity, independent of persisted tags."},
    {"lease_unbind", lease_unbind, METH_O, "Detach only this geometry ownership token."},
    {"lease_hold_key", lease_hold_key, METH_O, "Explicit owner for opaque registry rollback payload."},
    {"lease_stats", lease_stats, METH_NOARGS, "Native lifetime inventory; no geometry serialization."},
    {"lease_hold_native", lease_hold_native, METH_O, "Qualified lifetime: explicit native-copy owner; tests original-runtime destruction."},
    {"file_owner", file_owner, METH_O, "Qualified lifetime: own pinned wheel file-object wrappers until parent GC."},
    {"lease_hold", lease_hold, METH_O, "Qualified lifetime: explicit owner for serialized payload."},
    {"lease_thread_release", lease_thread_release, METH_O, "Qualified lifetime: release on native thread without GIL."},
    {"lease_bind", lease_bind, METH_VARARGS, "Qualified lifetime: bind native lease."},
    {"lease_count", lease_count, METH_O, "Qualified lifetime: native ownership count."},
    {"lease_drain", lease_drain, METH_NOARGS, "Qualified lifetime: drain native releases."},
    {"raw_observe", raw_observe, METH_O, "Test-only raw native archives, not registry witnesses."},
    {"observe_compact", observe_compact, METH_VARARGS, "Explicit NWWIT01 producer; requires pinned native runtime-hash capsule v1."},
#ifdef NARWHAL_COMPACT_TEST
    {"compact_fixture", compact_fixture, METH_VARARGS, "Qualification-only native SDK fixture."},
    {"digest_deadline_fixture", digest_deadline_fixture, METH_VARARGS, "Qualification-only NWOBS02 per-field deadline seam."},
#endif
    {"observe_reference", observe_reference, METH_O, "Test-only original CRC-enabled witness writer; byte parity oracle."},
    {"object_count", object_count, METH_O, "Count the object rows an observation lists (model geometry; render lights are not rows)."},
    {"index", index, METH_O, "Read the NWIDX02 UUID/name/master-key index; does not serialize geometry."},
    {"masters", masters, METH_VARARGS, "NWIDX02 witness of the named objects (master keys); does not serialize geometry."},
    {"copy_attributes", copy_attributes, METH_VARARGS, "Copy complete attributes into a private native holder."},
    {"observe", observe, METH_VARARGS, "Read a bounded NWOBS01/NWOBS02 host observation; does not certify registry authority."},
    {nullptr, nullptr, 0, nullptr}
};
PyModuleDef module = {PyModuleDef_HEAD_INIT, "_narwhal_document_observer", nullptr, -1, methods};
#endif // CPython host integration
} // namespace

#ifndef NARWHAL_OBSERVER_NATIVE
PyMODINIT_FUNC PyInit__narwhal_document_observer() {
    ON::Begin();
    return PyModule_Create(&module);
}

#endif
