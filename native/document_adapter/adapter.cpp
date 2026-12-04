// Native document adapter (#234 slices): executes ONE claimed native command effect
// (CREATE_POINT or DELETE_OBJECTS) against the LIVE rhino3dm File3dm without running Narwhal Python.
//
// Boundaries (see README.md):
//  * rhino3dm memory is written ONLY by rhino3dm's own original pybind callables,
//    called through the CPython C API. This extension's private openNURBS copy only
//    READS the borrowed model (index witness + verification), exactly like the
//    document observer. No document pointer survives a call; the GIL stays held.
//  * The application core is the already-loaded library (RTLD_NOLOAD): one registry,
//    one session table. Rust owns the session protocol and the registry revision.
//  * History (Undo) and display remain Python SDK boundaries outside this module.
// Compile ONLY against the pinned rhino3dm source and matching openNURBS headers.
#include "bindings.h"
#include <pybind11/conduit/pybind11_conduit_v1.h>
#include "command_core.h"
#include <cmath>
#include <cstdint>
#include <cstring>
#include <initializer_list>
#include <map>
#include <set>
#include <stdexcept>
#include <string>
#include <utility>
#include <vector>
#include <dlfcn.h>

#ifndef ADAPTER_FAULT
// Qualification-only fault builds; never staged. 1 = fail after insertion,
// 2 = fail at publication, 3 = fail after insertion AND skip the compensating delete.
// For DELETE_OBJECTS, "insertion" reads "the first deletion" and the compensating
// step is the re-add.
#define ADAPTER_FAULT 0
#endif

namespace {
constexpr unsigned max_rows = 100000;
constexpr size_t max_name = 4096;
constexpr size_t reply_capacity = 64 * 1024;
constexpr const char* capsule_name = "Narwhal3D.DocumentAdapter.v1";
using Bytes = std::vector<unsigned char>;
using JsonAbi = ptrdiff_t (*)(const uint8_t*, size_t, uint8_t*, size_t);
using ObserveAbi = ptrdiff_t (*)(const uint8_t*, size_t, const uint8_t*, size_t, uint8_t*, size_t);
using U32Abi = uint32_t (*)();

PyObject* AdapterError = nullptr;       // base class
PyObject* Refused = nullptr;            // nothing changed (document, registry, session claim aside)
PyObject* Compensated = nullptr;        // insertion undone, index verified, session resolved FAILED
PyObject* CompensationFailed = nullptr; // registry owner invalidated; session left for the host
PyObject* NotNative = nullptr;          // Refused: the geometry is Python-owned (masters, recipes,
                                        // tags); nothing changed, the claimed effect stays pending
unsigned long long sdk_call_count = 0;  // diagnostic: SDK boundary calls made by this module

struct Failure : std::runtime_error {
    PyObject* kind;
    Failure(PyObject* k, const std::string& message) : std::runtime_error(message), kind(k) {}
};

struct Adapter {
    void* handle = nullptr;
    decltype(&nc_session_claim) claim = nullptr;
    decltype(&nc_session_resolve) resolve = nullptr;
    decltype(&nc_session_effect_names) effect_names = nullptr;
    JsonAbi registry_json = nullptr;
    ObserveAbi registry_observe = nullptr;
    // Strong references to rhino3dm's ORIGINAL pybind callables (never Python code).
    PyObject* objects_get = nullptr;
    PyObject* add_point = nullptr;
    PyObject* remove = nullptr;
    PyObject* attributes_type = nullptr;
    PyObject* attributes_init = nullptr;
    PyObject* name_set = nullptr;
    PyObject* layer_set = nullptr;
    PyObject* find_id = nullptr;
    PyObject* object_geometry = nullptr;
    PyObject* object_attributes = nullptr;
    PyObject* add = nullptr;
    PyObject* mode_set = nullptr;
    PyObject* mode_type = nullptr;
    PyObject* translation = nullptr;
    PyObject* geometry_transform = nullptr;
    PyObject* duplicate = nullptr;
    PyObject* user_string_count = nullptr;
    unsigned long main_thread = 0;
    ~Adapter() {
        Py_XDECREF(objects_get); Py_XDECREF(add_point); Py_XDECREF(remove);
        Py_XDECREF(attributes_type); Py_XDECREF(attributes_init);
        Py_XDECREF(name_set); Py_XDECREF(layer_set);
        Py_XDECREF(find_id); Py_XDECREF(object_geometry); Py_XDECREF(object_attributes); Py_XDECREF(add);
        Py_XDECREF(mode_set); Py_XDECREF(mode_type);
        Py_XDECREF(translation); Py_XDECREF(geometry_transform); Py_XDECREF(duplicate);
        Py_XDECREF(user_string_count);
        if (handle) dlclose(handle);   // drops only the NOLOAD reference taken by open()
    }
};

void capsule_release(PyObject* capsule) noexcept {
    auto* adapter = static_cast<Adapter*>(PyCapsule_GetPointer(capsule, capsule_name));
    if (adapter) delete adapter; else PyErr_Clear();
}

// ---------------------------------------------------------------- index witness
void append(Bytes& out, const void* data, size_t size) {
    const auto* begin = static_cast<const unsigned char*>(data);
    out.insert(out.end(), begin, begin + size);
}
void u32(Bytes& out, uint32_t value) {
    const unsigned char data[] = {
        static_cast<unsigned char>(value), static_cast<unsigned char>(value >> 8),
        static_cast<unsigned char>(value >> 16), static_cast<unsigned char>(value >> 24)};
    append(out, data, sizeof(data));
}

struct Row { std::string id, name; };

// Byte-identical to the observer's NWIDX01 index (observer.cpp observe_impl, full=false):
// the registry receives exactly the witness format it already admits.
Bytes index_bytes(const ONX_Model& model, std::vector<Row>* rows) {
    if (model.ActiveAndDeletedComponentCount(ON_ModelComponent::Type::RenderLight) != 0)
        throw Failure(Refused, "render-light documents are not implemented yet");
    const unsigned count = model.ActiveComponentCount(ON_ModelComponent::Type::ModelGeometry);
    if (count > max_rows) throw Failure(Refused, "document row limit");
    Bytes output;
    append(output, "NWIDX01\0", 8);
    u32(output, count);
    ONX_ModelComponentIterator iterator(model, ON_ModelComponent::Type::ModelGeometry);
    unsigned seen = 0;
    for (auto ref = iterator.FirstComponentReference(); !ref.IsEmpty(); ref = iterator.NextComponentReference()) {
        if (++seen > count) throw std::runtime_error("document membership changed during indexing");
        // ON_ClassId::Cast compares per-library class registries; matched C++ RTTI
        // checks the actual pinned cross-module type (as the observer does).
        const auto* component = dynamic_cast<const ON_ModelGeometryComponent*>(ref.ModelComponent());
        if (!component) throw std::runtime_error("unsupported native model component");
        const auto* attributes = component->Attributes(nullptr);
        if (!attributes || !component->Geometry(nullptr)) throw std::runtime_error("incomplete native object");
        char id[37] = {};
        ON_UuidToString(attributes->m_uuid, id);
        append(output, id, 36);
        const ON_String name(attributes->m_name);
        const auto length = static_cast<size_t>(name.Length());
        if (length > max_name) throw Failure(Refused, "document name limit");
        u32(output, static_cast<uint32_t>(length));
        append(output, name.Array(), length);
        if (rows) rows->push_back({std::string(id, 36), std::string(name.Array() ? name.Array() : "", length)});
    }
    if (seen != count) throw std::runtime_error("document membership changed during indexing");
    return output;
}

uint32_t read_u32(const Bytes& data, size_t at) {
    if (at > data.size() || data.size() - at < 4) throw std::runtime_error("truncated index witness");
    return data[at] | (data[at + 1] << 8) | (data[at + 2] << 16) | (uint32_t(data[at + 3]) << 24);
}

// Decode a witness THIS module produced (bounds-checked regardless).
std::vector<Row> decode(const Bytes& data) {
    std::vector<Row> rows;
    const uint32_t count = read_u32(data, 8);
    size_t at = 12;
    for (uint32_t i = 0; i < count; ++i) {
        if (data.size() - at < 36) throw std::runtime_error("truncated index witness");
        Row row;
        row.id.assign(reinterpret_cast<const char*>(&data[at]), 36);
        const uint32_t length = read_u32(data, at + 36);
        at += 40;
        if (data.size() - at < length) throw std::runtime_error("truncated index witness");
        row.name.assign(reinterpret_cast<const char*>(&data[at]), length);
        at += length;
        rows.push_back(std::move(row));
    }
    return rows;
}

const ONX_Model& borrow_model(PyObject* file) {
    // Borrowed for this call only; the GIL stays held and the pointer never escapes.
    auto* bound = pybind11_conduit_v1::get_type_pointer_ephemeral<BND_ONXModel>(file);
    if (!bound) {
        if (PyErr_Occurred()) PyErr_Clear();
        throw Failure(Refused, "compatible rhino3dm File3dm required");
    }
    if (!bound->m_model) throw Failure(Refused, "native model unavailable");
    return *bound->m_model;
}

// ---------------------------------------------------------------- registry ABI
std::string json_text(const std::string& value) {
    std::string out = "\"";
    for (unsigned char c : value) {
        if (c == '"' || c == '\\') { out += '\\'; out += static_cast<char>(c); }
        else if (c < 0x20) { char buf[8]; std::snprintf(buf, sizeof(buf), "\\u%04x", c); out += buf; }
        else out += static_cast<char>(c);
    }
    return out + "\"";
}

struct Reply { bool ok = false; std::string code; uint64_t revision = 0; bool has_revision = false; bool pending = false; };

Reply parse_reply(ptrdiff_t written, const Bytes& buffer) {
    if (written < 0 || static_cast<size_t>(written) > buffer.size())
        throw std::runtime_error("registry reply did not fit");
    const std::string text(reinterpret_cast<const char*>(buffer.data()), static_cast<size_t>(written));
    Reply reply;
    reply.ok = text.find("\"status\":\"ok\"") != std::string::npos;
    if (!reply.ok) {
        const auto at = text.find("\"code\":\"");
        reply.code = at == std::string::npos ? "invalid_reply" : text.substr(at + 8, text.find('"', at + 8) - (at + 8));
        return reply;
    }
    const auto at = text.find("\"revision\":");
    if (at != std::string::npos) {
        size_t i = at + 11; uint64_t value = 0; bool digits = false;
        while (i < text.size() && text[i] >= '0' && text[i] <= '9') {
            const uint64_t digit = static_cast<uint64_t>(text[i] - '0');
            if (value > (UINT64_MAX - digit) / 10) throw std::runtime_error("registry revision overflow");
            value = value * 10 + digit; digits = true; ++i;
        }
        reply.revision = value; reply.has_revision = digits;
    }
    reply.pending = text.find("\"pending\":true") != std::string::npos;
    return reply;
}

Reply registry(const Adapter& a, const std::string& request) {
    Bytes out(reply_capacity);
    const auto written = a.registry_json(reinterpret_cast<const uint8_t*>(request.data()), request.size(),
                                         out.data(), out.size());
    return parse_reply(written, out);
}

Reply publish(const Adapter& a, uint64_t owner, uint64_t revision, const std::string& id,
              const std::string& label, const Bytes& index) {
    const std::string header = "{\"op\":\"publish\",\"owner\":" + std::to_string(owner) + ",\"revision\":"
        + std::to_string(revision) + ",\"binds\":[{\"id\":" + json_text(id) + ",\"display\":" + json_text(label) + "}]}";
    Bytes out(reply_capacity);
    const auto written = a.registry_observe(reinterpret_cast<const uint8_t*>(header.data()), header.size(),
                                            index.data(), index.size(), out.data(), out.size());
    return parse_reply(written, out);
}

// Membership-only publication (a deletion has no display binds): the observed
// `index` operation, one revision step.
Reply publish_index(const Adapter& a, uint64_t owner, uint64_t revision, const Bytes& index) {
    const std::string header = "{\"op\":\"index\",\"owner\":" + std::to_string(owner) + ",\"revision\":"
        + std::to_string(revision) + "}";
    Bytes out(reply_capacity);
    const auto written = a.registry_observe(reinterpret_cast<const uint8_t*>(header.data()), header.size(),
                                            index.data(), index.size(), out.data(), out.size());
    return parse_reply(written, out);
}

// `find_name` (the registry's own case-insensitive, first-in-logical-order rule, as
// the Python Delete uses). Returns "" when no object has that name.
std::string find_name(const Adapter& a, uint64_t owner, const std::string& name) {
    Bytes out(reply_capacity);
    const std::string request = "{\"op\":\"find_name\",\"owner\":" + std::to_string(owner) + ",\"name\":"
        + json_text(name) + "}";
    const auto written = a.registry_json(reinterpret_cast<const uint8_t*>(request.data()), request.size(),
                                         out.data(), out.size());
    const Reply reply = parse_reply(written, out);
    if (!reply.ok) throw Failure(Refused, "registry find_name refused: " + reply.code);
    const std::string text(reinterpret_cast<const char*>(out.data()), static_cast<size_t>(written));
    const auto at = text.find("\"id\":");
    if (at == std::string::npos) throw std::runtime_error("registry find_name reply has no id");
    if (text.compare(at + 5, 4, "null") == 0) return {};
    if (text.size() < at + 6 + 37 || text[at + 5] != '"' || text[at + 42] != '"')
        throw std::runtime_error("registry find_name reply has a malformed id");
    return text.substr(at + 6, 36);
}

// ---------------------------------------------------------------- session ABI
struct Resolution { int32_t status; std::string message; };

Resolution resolve(const Adapter& a, NcSession session, const NcClaim& claim, uint32_t outcome,
                   uint64_t revision, std::string text) {
    // Native text is bounded and NUL-free; keep a valid UTF-8 prefix.
    for (auto& c : text) if (c == '\0') c = '?';
    if (text.size() > NC_MAX_TEXT) {
        size_t cut = NC_MAX_TEXT;
        while (cut > 0 && (static_cast<unsigned char>(text[cut]) & 0xC0) == 0x80) --cut;
        text.resize(cut);
    }
    NcEffectResult result{};
    result.version = NC_ABI_VERSION; result.size = sizeof(NcEffectResult);
    result.request = claim.request; result.effect = claim.effect;
    result.document_revision = revision; result.outcome = outcome;
    result.text = text.empty() ? nullptr : reinterpret_cast<const uint8_t*>(text.data());
    result.text_len = text.size();
    std::vector<uint8_t> prompt(2 * NC_MAX_TEXT), message(2 * NC_MAX_TEXT);
    NcReply reply{};
    reply.version = NC_ABI_VERSION; reply.size = sizeof(NcReply);
    reply.prompt = prompt.data(); reply.prompt_capacity = prompt.size();
    reply.message = message.data(); reply.message_capacity = message.size();
    const int32_t status = a.resolve(session, &result, &reply);
    if (status != NC_OK) return {status, {}};
    return {status, std::string(reinterpret_cast<const char*>(message.data()), reply.message_len)};
}

// ---------------------------------------------------------------- SDK boundary
// The ONLY way this module changes rhino3dm state: rhino3dm's own original
// callables, invoked through the C API. Returns a new reference or nullptr.
PyObject* sdk(PyObject* callable, PyObject* args) {
    ++sdk_call_count;
    return PyObject_Call(callable, args, nullptr);
}

std::string take_python_error(const char* fallback) {
    if (!PyErr_Occurred()) return fallback;
    PyObject *type, *value, *trace;
    PyErr_Fetch(&type, &value, &trace);
    std::string text = fallback;
    if (type) {
        text += ": ";
        text += reinterpret_cast<PyTypeObject*>(type)->tp_name;
    }
    Py_XDECREF(type); Py_XDECREF(value); Py_XDECREF(trace);
    return text;
}

bool is_pybind_builtin(PyObject* f) {
    if (!f || !PyCFunction_Check(f)) return false;
    PyObject* self = PyCFunction_GET_SELF(f);
    return self && std::strstr(Py_TYPE(self)->tp_name, "pybind11_detail_function_record") != nullptr;
}

PyObject* admit_callable(PyObject* originals, const char* key) {
    PyObject* value = PyDict_GetItemString(originals, key);  // borrowed
    if (!value) throw Failure(Refused, std::string("original callable missing: ") + key);
    if (PyFunction_Check(value) || PyObject_HasAttrString(value, "__code__"))
        throw Failure(Refused, std::string("original '") + key + "' is a Python function; only rhino3dm's pybind callables are admitted");
    PyObject* target = value;
    if (PyInstanceMethod_Check(value)) target = PyInstanceMethod_GET_FUNCTION(value);
    if (!is_pybind_builtin(target))
        throw Failure(Refused, std::string("original '") + key + "' is not a rhino3dm pybind callable");
    Py_INCREF(value);
    return value;
}

PyObject* admit_type(PyObject* originals) {
    PyObject* value = PyDict_GetItemString(originals, "attributes_type");
    if (!value || !PyType_Check(value)) throw Failure(Refused, "original 'attributes_type' must be rhino3dm.ObjectAttributes");
    auto* type = reinterpret_cast<PyTypeObject*>(value);
    PyTypeObject* base = type;
    while (base && !std::strstr(base->tp_name, "pybind11_object")) base = base->tp_base;
    // A Python-level __new__ override would replace tp_new with a bytecode slot.
    if (!base || !type->tp_new || type->tp_new != base->tp_new)
        throw Failure(Refused, "original 'attributes_type' is not an unmodified pybind11 type");
    Py_INCREF(value);
    return value;
}

template <class T> T symbol(void* handle, const char* name) {
    void* address = dlsym(handle, name);
    if (!address) throw Failure(Refused, std::string("application core lacks ") + name);
    return reinterpret_cast<T>(address);
}

Adapter& adapter_of(PyObject* capsule) {
    auto* adapter = static_cast<Adapter*>(PyCapsule_GetPointer(capsule, capsule_name));
    if (!adapter) { PyErr_Clear(); throw Failure(Refused, "document adapter handle required"); }
    if (PyThread_get_thread_ident() != adapter->main_thread)
        throw Failure(Refused, "document adapter requires the main thread");
    return *adapter;
}

PyObject* raise(const Failure& failure) {
    PyErr_SetString(failure.kind, failure.what());
    return nullptr;
}

// ---------------------------------------------------------------- module API
PyObject* open_adapter(PyObject*, PyObject* args) {
    const char* core_path;
    PyObject* originals;
    if (!PyArg_ParseTuple(args, "sO!", &core_path, &PyDict_Type, &originals)) return nullptr;
    try {
#if !defined(__linux__)
        throw Failure(Refused, "document adapter is qualified on Linux only");
#endif
        static const std::set<std::string> keys = {"objects_get", "add_point", "delete", "attributes_type",
                                                   "attributes_init", "name_set", "layer_set", "find_id",
                                                   "object_geometry", "object_attributes", "add",
                                                   "mode_set", "mode_type", "translation",
                                                   "geometry_transform", "duplicate", "user_string_count"};
        PyObject *key, *value; Py_ssize_t position = 0;
        while (PyDict_Next(originals, &position, &key, &value)) {
            const char* text = PyUnicode_Check(key) ? PyUnicode_AsUTF8(key) : nullptr;
            if (!text || !keys.count(text)) { PyErr_Clear(); throw Failure(Refused, "unknown original callable key"); }
        }
        auto adapter = std::make_unique<Adapter>();
        {
            PyObject* threading = PyImport_ImportModule("threading");
            PyObject* main = threading ? PyObject_CallMethod(threading, "main_thread", nullptr) : nullptr;
            PyObject* ident = main ? PyObject_GetAttrString(main, "ident") : nullptr;
            const unsigned long main_ident = ident ? PyLong_AsUnsignedLong(ident) : 0;
            Py_XDECREF(ident); Py_XDECREF(main); Py_XDECREF(threading);
            if (PyErr_Occurred()) return nullptr;
            if (main_ident != PyThread_get_thread_ident())
                throw Failure(Refused, "document adapter requires the main thread");
            adapter->main_thread = main_ident;
        }
        adapter->objects_get = admit_callable(originals, "objects_get");
        adapter->add_point = admit_callable(originals, "add_point");
        adapter->remove = admit_callable(originals, "delete");
        adapter->attributes_init = admit_callable(originals, "attributes_init");
        adapter->name_set = admit_callable(originals, "name_set");
        adapter->layer_set = admit_callable(originals, "layer_set");
        adapter->attributes_type = admit_type(originals);
        adapter->find_id = admit_callable(originals, "find_id");
        adapter->object_geometry = admit_callable(originals, "object_geometry");
        adapter->object_attributes = admit_callable(originals, "object_attributes");
        adapter->add = admit_callable(originals, "add");
        adapter->mode_set = admit_callable(originals, "mode_set");
        adapter->translation = admit_callable(originals, "translation");
        adapter->geometry_transform = admit_callable(originals, "geometry_transform");
        adapter->duplicate = admit_callable(originals, "duplicate");
        adapter->user_string_count = admit_callable(originals, "user_string_count");
        {
            PyObject* type = PyDict_GetItemString(originals, "mode_type");  // borrowed
            if (!type || !PyType_Check(type)
                || std::strcmp(reinterpret_cast<PyTypeObject*>(type)->tp_name, "rhino3dm._rhino3dm.ObjectMode") != 0)
                throw Failure(Refused, "original 'mode_type' must be rhino3dm.ObjectMode");
            Py_INCREF(type);
            adapter->mode_type = type;
        }
        // rhino3dm converts returned UUIDs with uuid.UUID; import it now so an apply
        // never runs import machinery (the UUID constructor itself is stdlib code).
        PyObject* uuid = PyImport_ImportModule("uuid");
        if (!uuid) return nullptr;
        Py_DECREF(uuid);
        // NEVER load a second copy: refuse unless the core is already in this process.
        adapter->handle = dlopen(core_path, RTLD_NOW | RTLD_NOLOAD);
        if (!adapter->handle)
            throw Failure(Refused, "application core is not loaded in this process; the adapter never loads a second copy");
        if (symbol<U32Abi>(adapter->handle, "nc_abi_version")() != NC_ABI_VERSION
            || symbol<U32Abi>(adapter->handle, "narwhal_object_registry_abi")() != 1
            || symbol<U32Abi>(adapter->handle, "narwhal_object_observation_abi")() != 1)
            throw Failure(Refused, "application core ABI mismatch");
        adapter->claim = symbol<decltype(&nc_session_claim)>(adapter->handle, "nc_session_claim");
        adapter->resolve = symbol<decltype(&nc_session_resolve)>(adapter->handle, "nc_session_resolve");
        adapter->effect_names = symbol<decltype(&nc_session_effect_names)>(adapter->handle, "nc_session_effect_names");
        adapter->registry_json = symbol<JsonAbi>(adapter->handle, "narwhal_object_registry_json");
        adapter->registry_observe = symbol<ObserveAbi>(adapter->handle, "narwhal_object_registry_observe");
        PyObject* capsule = PyCapsule_New(adapter.get(), capsule_name, capsule_release);
        if (capsule) adapter.release();
        return capsule;
    } catch (const Failure& failure) {
        return raise(failure);
    } catch (const std::exception& error) {
        PyErr_SetString(AdapterError, error.what());
        return nullptr;
    }
}

struct Apply {
    Adapter& a;
    PyObject* file;
    NcSession session;
    NcClaim claim{};
    uint64_t owner;
    std::string label;
    int layer;
    Bytes before;
    PyObject* table = nullptr;
    ~Apply() { Py_XDECREF(table); }

    PyObject* objects() {
        if (!table) {
            PyObject* args = PyTuple_Pack(1, file);
            table = args ? sdk(a.objects_get, args) : nullptr;
            Py_XDECREF(args);
            if (!table) throw std::runtime_error(take_python_error("File3dm.Objects failed"));
        }
        return table;
    }

    PyObject* attributes() {
        auto* type = reinterpret_cast<PyTypeObject*>(a.attributes_type);
        PyObject* empty = PyTuple_New(0);
        PyObject* attrs = empty ? type->tp_new(type, empty, nullptr) : nullptr;
        Py_XDECREF(empty);
        if (!attrs) throw std::runtime_error(take_python_error("ObjectAttributes allocation failed"));
        PyObject* name = PyUnicode_DecodeUTF8(label.data(), static_cast<Py_ssize_t>(label.size()), "strict");
        PyObject* index = PyLong_FromLong(layer);
        PyObject* init = PyTuple_Pack(1, attrs);
        PyObject* set_name = name ? PyTuple_Pack(2, attrs, name) : nullptr;
        PyObject* set_layer = index ? PyTuple_Pack(2, attrs, index) : nullptr;
        PyObject* r1 = init ? sdk(a.attributes_init, init) : nullptr;
        PyObject* r2 = r1 && set_name ? sdk(a.name_set, set_name) : nullptr;
        PyObject* r3 = r2 && set_layer ? sdk(a.layer_set, set_layer) : nullptr;
        const bool ok = r3 != nullptr;
        Py_XDECREF(r1); Py_XDECREF(r2); Py_XDECREF(r3);
        Py_XDECREF(init); Py_XDECREF(set_name); Py_XDECREF(set_layer); Py_XDECREF(name); Py_XDECREF(index);
        if (!ok) {
            Py_DECREF(attrs);
            throw std::runtime_error(take_python_error("ObjectAttributes construction failed"));
        }
        return attrs;
    }

    // Undo any insertion through rhino3dm's original Delete and prove the index equals
    // the pre-change witness byte-for-byte. Returns false if that cannot be proven.
    bool compensate() {
        if (PyErr_Occurred()) PyErr_Clear();
        try {
            std::vector<Row> now;
            const Bytes current = index_bytes(borrow_model(file), &now);
            if (current == before) return true;
            // Only additions are ours to undo; ids come from the saved witness,
            // never from the current document.
            std::set<std::string> prior;
            for (const auto& row : decode(before)) prior.insert(row.id);
            for (const auto& row : now) {
                if (prior.count(row.id)) continue;
#if ADAPTER_FAULT == 3
                continue;  // fault build: the compensating delete is skipped
#endif
                PyObject* id = PyUnicode_FromStringAndSize(row.id.data(), static_cast<Py_ssize_t>(row.id.size()));
                PyObject* args = id ? PyTuple_Pack(2, objects(), id) : nullptr;
                PyObject* result = args ? sdk(a.remove, args) : nullptr;
                Py_XDECREF(args); Py_XDECREF(id);
                if (!result) { PyErr_Clear(); return false; }
                Py_DECREF(result);
            }
            return index_bytes(borrow_model(file), nullptr) == before;
        } catch (...) {
            if (PyErr_Occurred()) PyErr_Clear();
            return false;
        }
    }

    [[noreturn]] void fail(const std::string& reason) {
        if (compensate()) {
            const auto resolved = resolve(a, session, claim, NC_OUTCOME_FAILED, claim.effect_revision, reason);
            if (resolved.status != NC_OK)
                throw Failure(AdapterError, reason + "; compensated, but the session refused FAILED ("
                              + std::to_string(resolved.status) + ")");
            throw Failure(Compensated, reason + "; insertion compensated, index verified, session resolved FAILED: "
                          + resolved.message);
        }
        registry(a, "{\"op\":\"invalidate\",\"owner\":" + std::to_string(owner) + "}");
        throw Failure(CompensationFailed, reason + "; compensation FAILED: registry owner invalidated, session left for the host");
    }

    PyObject* run() {
        // (a) claim against the registry's CURRENT revision; refusals touch nothing.
        const Reply info = registry(a, "{\"op\":\"info\",\"owner\":" + std::to_string(owner) + "}");
        if (!info.ok || !info.has_revision)
            throw Failure(Refused, "registry owner unavailable: " + info.code);
        if (info.pending) throw Failure(Refused, "registry transaction pending");
        const ONX_Model& model = borrow_model(file);
        claim.version = NC_ABI_VERSION; claim.size = sizeof(NcClaim);
        claim.document_revision = info.revision;
        const int32_t claimed = a.claim(session, &claim);
        if (claimed != NC_OK)
            throw Failure(Refused, "session claim refused (status " + std::to_string(claimed) + "); no SDK call made");
        // (b) only CREATE_POINT executes natively.
        if (claim.effect_kind != NC_EFFECT_CREATE_POINT || claim.effect_revision != info.revision
            || !std::isfinite(claim.point[0]) || !std::isfinite(claim.point[1]) || !std::isfinite(claim.point[2])) {
            resolve(a, session, claim, NC_OUTCOME_FAILED, claim.effect_revision, "unsupported native effect");
            throw Failure(Refused, "unsupported native effect; session resolved FAILED");
        }
        // (c) pre-change witness from the live model.
        before = index_bytes(model, nullptr);
        try {
            // (d) attributes through rhino3dm's own API.
            PyObject* attrs = attributes();
            // (e) the declared SDK boundary: original AddPoint(x, y, z, attributes).
            PyObject* x = PyFloat_FromDouble(claim.point[0]);
            PyObject* y = PyFloat_FromDouble(claim.point[1]);
            PyObject* z = PyFloat_FromDouble(claim.point[2]);
            PyObject* args = x && y && z ? PyTuple_Pack(5, objects(), x, y, z, attrs) : nullptr;
            PyObject* added = args ? sdk(a.add_point, args) : nullptr;
            Py_XDECREF(args); Py_XDECREF(x); Py_XDECREF(y); Py_XDECREF(z); Py_DECREF(attrs);
            if (!added) throw std::runtime_error(take_python_error("AddPoint failed"));
            Py_DECREF(added);  // identity is taken natively below, never from Python
#if ADAPTER_FAULT == 1 || ADAPTER_FAULT == 3
            throw std::runtime_error("injected fault after insertion");
#endif
            // (f) native verification against the live model.
            const std::vector<Row> pre = decode(before);
            std::vector<Row> post;
            const Bytes after = index_bytes(borrow_model(file), &post);
            if (post.size() != pre.size() + 1) throw std::runtime_error("expected exactly one new object");
            std::set<std::pair<std::string, std::string>> prior;
            for (const auto& row : pre) prior.insert({row.id, row.name});
            std::string id;
            size_t unchanged = 0;
            for (const auto& row : post) {
                if (prior.count({row.id, row.name})) ++unchanged;
                else if (id.empty()) id = row.id;
                else throw std::runtime_error("more than one new object");
            }
            if (id.empty() || unchanged != pre.size()) throw std::runtime_error("pre-existing objects changed");
            const ON_UUID uuid = ON_UuidFromString(id.c_str());
            auto ref = borrow_model(file).ComponentFromId(ON_ModelComponent::Type::ModelGeometry, uuid);
            const auto* component = dynamic_cast<const ON_ModelGeometryComponent*>(ref.ModelComponent());
            const auto* geometry = component ? component->Geometry(nullptr) : nullptr;
            const auto* attributes = component ? component->Attributes(nullptr) : nullptr;
            const auto* point = dynamic_cast<const ON_Point*>(geometry);
            if (!point || !attributes) throw std::runtime_error("new object is not a native point");
            const double location[3] = {point->point.x, point->point.y, point->point.z};
            if (std::memcmp(location, claim.point, sizeof(location)) != 0)
                throw std::runtime_error("new point location differs from the claimed point");
            const ON_String name(attributes->m_name);
            if (static_cast<size_t>(name.Length()) != label.size()
                || std::memcmp(name.Array(), label.data(), label.size()) != 0)
                throw std::runtime_error("new point name differs from the label");
            if (attributes->m_layer_index != layer) throw std::runtime_error("new point layer differs from the request");
            if (ON_UuidCompare(attributes->m_uuid, uuid) != 0) throw std::runtime_error("new point identity mismatch");
            // (g) publish: journal mark, then ONE revision step with the display bind.
            const Reply marked = registry(a, "{\"op\":\"mark\",\"owner\":" + std::to_string(owner)
                                             + ",\"ids\":[" + json_text(id) + "],\"moved\":true}");
            if (!marked.ok) throw std::runtime_error("registry mark refused: " + marked.code);
#if ADAPTER_FAULT == 2
            throw std::runtime_error("injected fault at publication");
#endif
            const Reply published = publish(a, owner, info.revision, id, label, after);
            if (!published.ok) throw std::runtime_error("registry publication refused: " + published.code);
            if (!published.has_revision || published.revision != info.revision + 1) {
                // Published but not exactly one step: authority is unknown.
                registry(a, "{\"op\":\"invalidate\",\"owner\":" + std::to_string(owner) + "}");
                throw Failure(CompensationFailed, "registry published an unexpected revision; owner invalidated");
            }
            // (h) acknowledge the effect at the new revision.
            const auto done = resolve(a, session, claim, NC_OUTCOME_APPLIED, published.revision, label);
            if (done.status != NC_OK)
                throw Failure(AdapterError, "published, but the session refused APPLIED (status "
                              + std::to_string(done.status) + ")");
            PyObject* ids = Py_BuildValue("[s#]", id.data(), static_cast<Py_ssize_t>(id.size()));
            PyObject* result = ids ? Py_BuildValue("{sOsKss#}", "added", ids, "revision",
                                                   static_cast<unsigned long long>(published.revision), "message",
                                                   done.message.data(), static_cast<Py_ssize_t>(done.message.size()))
                                   : nullptr;
            Py_XDECREF(ids);
            return result;
        } catch (const Failure& failure) {
            // Post-publication failures carry their own disposition; anything
            // earlier is undone and proven against the pre-change witness.
            if (failure.kind == CompensationFailed || failure.kind == AdapterError) throw;
            fail(failure.what());
        } catch (const std::bad_alloc&) {
            fail("out of memory");
        } catch (const std::exception& error) {
            fail(error.what());
        }
    }
};

PyObject* apply_create_point(PyObject*, PyObject* args) {
    PyObject *capsule, *file, *label;
    unsigned int slot, generation;
    unsigned long long request, effect, owner;
    int layer;
    if (!PyArg_ParseTuple(args, "OOIIKKKUi", &capsule, &file, &slot, &generation, &request, &effect,
                          &owner, &label, &layer))
        return nullptr;
    try {
        Adapter& adapter = adapter_of(capsule);
        Py_ssize_t size = 0;
        const char* text = PyUnicode_AsUTF8AndSize(label, &size);
        if (!text) return nullptr;
        if (size == 0 || static_cast<size_t>(size) > NC_MAX_TEXT || std::memchr(text, 0, static_cast<size_t>(size)))
            throw Failure(Refused, "label must be 1..4096 UTF-8 bytes without NUL");
        if (layer < 0) throw Failure(Refused, "layer index must be non-negative");
        Apply apply{adapter, file, NcSession{slot, generation}, {}, owner, std::string(text, static_cast<size_t>(size)), layer, {}};
        apply.claim.request = request;
        apply.claim.effect = effect;
        return apply.run();
    } catch (const Failure& failure) {
        return raise(failure);
    } catch (const std::bad_alloc&) {
        return PyErr_NoMemory();
    } catch (const std::exception& error) {
        PyErr_SetString(AdapterError, error.what());
        return nullptr;
    }
}

// DELETE_OBJECTS (#234 slice 2). Names come from the session (never the caller),
// ids from the registry. Every target is verified present and captured (its live
// geometry and attributes, through rhino3dm's original getters) BEFORE the first
// deletion, so a failure can be compensated by rhino3dm's own Add with the same id.
struct Victim {
    std::string id;
    PyObject* geometry = nullptr;
    PyObject* attributes = nullptr;
};

struct DeleteApply {
    Adapter& a;
    PyObject* file;
    NcSession session;
    NcClaim claim{};
    uint64_t owner;
    Bytes before;
    std::vector<Row> prior;
    PyObject* table = nullptr;
    std::vector<Victim> victims;
    std::set<std::string> deleted;
    ~DeleteApply() {
        Py_XDECREF(table);
        for (auto& v : victims) { Py_XDECREF(v.geometry); Py_XDECREF(v.attributes); }
    }

    PyObject* objects() {
        if (!table) {
            PyObject* args = PyTuple_Pack(1, file);
            table = args ? sdk(a.objects_get, args) : nullptr;
            Py_XDECREF(args);
            if (!table) throw std::runtime_error(take_python_error("File3dm.Objects failed"));
        }
        return table;
    }

    PyObject* call(PyObject* callable, PyObject* first, PyObject* second, const char* what) {
        PyObject* args = second ? PyTuple_Pack(2, first, second) : PyTuple_Pack(1, first);
        PyObject* result = args ? sdk(callable, args) : nullptr;
        Py_XDECREF(args);
        if (!result) throw std::runtime_error(take_python_error(what));
        return result;
    }

    std::vector<std::string> names() {
        NcEffectNames query{};
        query.version = NC_ABI_VERSION; query.size = sizeof(NcEffectNames);
        query.request = claim.request; query.effect = claim.effect;
        int32_t status = a.effect_names(session, &query);
        std::vector<uint8_t> buffer;
        if (status == NC_CAPACITY) {
            buffer.resize(query.names_len);
            query.names = buffer.data(); query.names_capacity = buffer.size();
            status = a.effect_names(session, &query);
        }
        if (status != NC_OK) throw std::runtime_error("effect names refused (status " + std::to_string(status) + ")");
        std::vector<std::string> out;
        if (query.count == 0) return out;
        std::string all(reinterpret_cast<const char*>(buffer.data()), query.names_len);
        size_t start = 0;
        for (;;) {
            const auto end = all.find('\0', start);
            out.push_back(all.substr(start, end == std::string::npos ? std::string::npos : end - start));
            if (end == std::string::npos) break;
            start = end + 1;
        }
        if (out.size() != query.count) throw std::runtime_error("effect names are malformed");
        return out;
    }

    // Re-add what this call deleted and prove the same rows (id + name) exist again.
    // rhino3dm appends a re-added object, so the physical order may differ: the
    // restored ids are marked moved, exactly as the Python watch marks an Add.
    bool restore() {
        if (PyErr_Occurred()) PyErr_Clear();
        try {
            std::vector<Row> now;
            const Bytes current = index_bytes(borrow_model(file), &now);
            if (current == before) return true;
            std::set<std::string> present;
            for (const auto& row : now) present.insert(row.id);
            std::vector<std::string> restored;
            for (const auto& v : victims) {
                if (!deleted.count(v.id) || present.count(v.id)) continue;
#if ADAPTER_FAULT == 3
                continue;  // fault build: the compensating re-add is skipped
#endif
                PyObject* args = PyTuple_Pack(3, objects(), v.geometry, v.attributes);
                PyObject* result = args ? sdk(a.add, args) : nullptr;
                Py_XDECREF(args);
                if (!result) { PyErr_Clear(); return false; }
                Py_DECREF(result);  // identity is checked natively below
                restored.push_back(v.id);
            }
            std::vector<Row> after;
            index_bytes(borrow_model(file), &after);
            auto key = [](const Row& r) { return r.id + '\n' + r.name; };
            std::multiset<std::string> want, have;
            for (const auto& r : prior) want.insert(key(r));
            for (const auto& r : after) have.insert(key(r));
            if (want != have) return false;
            if (!restored.empty()) {
                std::string ids;
                for (const auto& id : restored) ids += (ids.empty() ? "" : ",") + json_text(id);
                const Reply marked = registry(a, "{\"op\":\"mark\",\"owner\":" + std::to_string(owner)
                                                 + ",\"ids\":[" + ids + "],\"moved\":true}");
                if (!marked.ok) return false;
            }
            return true;
        } catch (...) {
            if (PyErr_Occurred()) PyErr_Clear();
            return false;
        }
    }

    [[noreturn]] void fail(const std::string& reason) {
        if (restore()) {
            const auto resolved = resolve(a, session, claim, NC_OUTCOME_FAILED, claim.effect_revision, reason);
            if (resolved.status != NC_OK)
                throw Failure(AdapterError, reason + "; compensated, but the session refused FAILED ("
                              + std::to_string(resolved.status) + ")");
            throw Failure(Compensated, reason + "; deletion compensated, rows verified, session resolved FAILED: "
                          + resolved.message);
        }
        registry(a, "{\"op\":\"invalidate\",\"owner\":" + std::to_string(owner) + "}");
        throw Failure(CompensationFailed, reason + "; compensation FAILED: registry owner invalidated, session left for the host");
    }

    PyObject* result(const std::vector<std::string>& ids, uint64_t revision, const std::string& message) {
        PyObject* list = PyList_New(0);
        for (const auto& id : ids) {
            PyObject* item = list ? PyUnicode_FromStringAndSize(id.data(), static_cast<Py_ssize_t>(id.size())) : nullptr;
            if (!item || PyList_Append(list, item) < 0) { Py_XDECREF(item); Py_XDECREF(list); return nullptr; }
            Py_DECREF(item);
        }
        PyObject* out = list ? Py_BuildValue("{sOsKss#}", "removed", list, "revision",
                                             static_cast<unsigned long long>(revision), "message",
                                             message.data(), static_cast<Py_ssize_t>(message.size()))
                             : nullptr;
        Py_XDECREF(list);
        return out;
    }

    PyObject* run() {
        // (a) claim against the registry's CURRENT revision; refusals touch nothing.
        const Reply info = registry(a, "{\"op\":\"info\",\"owner\":" + std::to_string(owner) + "}");
        if (!info.ok || !info.has_revision)
            throw Failure(Refused, "registry owner unavailable: " + info.code);
        if (info.pending) throw Failure(Refused, "registry transaction pending");
        borrow_model(file);
        claim.version = NC_ABI_VERSION; claim.size = sizeof(NcClaim);
        claim.document_revision = info.revision;
        const int32_t claim_status = a.claim(session, &claim);
        if (claim_status != NC_OK)
            throw Failure(Refused, "session claim refused (status " + std::to_string(claim_status) + "); no SDK call made");
        auto refuse = [&](const std::string& reason) -> PyObject* {
            resolve(a, session, claim, NC_OUTCOME_FAILED, claim.effect_revision, reason);
            throw Failure(Refused, reason + "; nothing changed, session resolved FAILED");
        };
        if (claim.effect_kind != NC_EFFECT_DELETE_OBJECTS || claim.effect_revision != info.revision)
            return refuse("unsupported native effect");
        // (b) targets: session names -> registry ids (missing names are skipped, as in
        // Python), duplicates once, each verified live in the document.
        std::vector<std::string> ids;
        try {
            std::set<std::string> seen;
            for (const auto& name : names()) {
                const std::string id = find_name(a, owner, name);
                if (!id.empty() && seen.insert(id).second) ids.push_back(id);
            }
            before = index_bytes(borrow_model(file), &prior);
        } catch (const std::exception& error) {
            return refuse(error.what());
        }
        std::set<std::string> live;
        for (const auto& row : prior) live.insert(row.id);
        for (const auto& id : ids)
            if (!live.count(id)) return refuse("registry and document disagree about " + id);
        if (ids.empty()) {
            // Nothing to remove: applied at the base revision, no SDK call.
            const auto done = resolve(a, session, claim, NC_OUTCOME_APPLIED, info.revision, "0");
            if (done.status != NC_OK)
                throw Failure(AdapterError, "the session refused APPLIED (status " + std::to_string(done.status) + ")");
            return result(ids, info.revision, done.message);
        }
        try {
            // (c) capture every target before the first deletion.
            for (const auto& id : ids) {
                PyObject* key = PyUnicode_FromStringAndSize(id.data(), static_cast<Py_ssize_t>(id.size()));
                if (!key) throw std::runtime_error(take_python_error("id conversion failed"));
                PyObject* object = nullptr;
                try { object = call(a.find_id, objects(), key, "FindId failed"); }
                catch (...) { Py_DECREF(key); throw; }
                Py_DECREF(key);
                if (object == Py_None) { Py_DECREF(object); throw std::runtime_error("target vanished before capture"); }
                Victim v{id};
                try {
                    v.geometry = call(a.object_geometry, object, nullptr, "object Geometry failed");
                    v.attributes = call(a.object_attributes, object, nullptr, "object Attributes failed");
                } catch (...) {
                    Py_DECREF(object); Py_XDECREF(v.geometry); Py_XDECREF(v.attributes); throw;
                }
                Py_DECREF(object);
                if (v.geometry == Py_None || v.attributes == Py_None) {
                    Py_DECREF(v.geometry); Py_DECREF(v.attributes);
                    throw std::runtime_error("target has no geometry or attributes");
                }
                victims.push_back(v);
            }
            // (d) the declared SDK boundary: original Delete(id) for each target.
            for (const auto& v : victims) {
                PyObject* key = PyUnicode_FromStringAndSize(v.id.data(), static_cast<Py_ssize_t>(v.id.size()));
                if (!key) throw std::runtime_error(take_python_error("id conversion failed"));
                PyObject* done = nullptr;
                try { done = call(a.remove, objects(), key, "Delete failed"); }
                catch (...) { Py_DECREF(key); throw; }
                Py_DECREF(key);
                Py_DECREF(done);
                deleted.insert(v.id);
#if ADAPTER_FAULT == 1 || ADAPTER_FAULT == 3
                throw std::runtime_error("injected fault after deletion");
#endif
            }
            // (e) native verification: exactly the targets are gone, every other row
            // unchanged and in its original order.
            std::vector<Row> post;
            const Bytes after = index_bytes(borrow_model(file), &post);
            std::vector<Row> expected;
            for (const auto& row : prior) if (!deleted.count(row.id)) expected.push_back(row);
            if (post.size() != expected.size()) throw std::runtime_error("unexpected number of remaining objects");
            for (size_t i = 0; i < post.size(); ++i)
                if (post[i].id != expected[i].id || post[i].name != expected[i].name)
                    throw std::runtime_error("remaining objects changed");
            // (f) publish: journal marks, then ONE revision step.
            std::string marks;
            for (const auto& id : ids) marks += (marks.empty() ? "" : ",") + json_text(id);
            const Reply marked = registry(a, "{\"op\":\"mark\",\"owner\":" + std::to_string(owner)
                                             + ",\"ids\":[" + marks + "],\"moved\":true}");
            if (!marked.ok) throw std::runtime_error("registry mark refused: " + marked.code);
#if ADAPTER_FAULT == 2
            throw std::runtime_error("injected fault at publication");
#endif
            const Reply published = publish_index(a, owner, info.revision, after);
            if (!published.ok) throw std::runtime_error("registry publication refused: " + published.code);
            if (!published.has_revision || published.revision != info.revision + 1) {
                registry(a, "{\"op\":\"invalidate\",\"owner\":" + std::to_string(owner) + "}");
                throw Failure(CompensationFailed, "registry published an unexpected revision; owner invalidated");
            }
            // (g) acknowledge with the removed count at the new revision.
            const auto done = resolve(a, session, claim, NC_OUTCOME_APPLIED, published.revision,
                                      std::to_string(ids.size()));
            if (done.status != NC_OK)
                throw Failure(AdapterError, "published, but the session refused APPLIED (status "
                              + std::to_string(done.status) + ")");
            return result(ids, published.revision, done.message);
        } catch (const Failure& failure) {
            if (failure.kind == CompensationFailed || failure.kind == AdapterError) throw;
            fail(failure.what());
        } catch (const std::bad_alloc&) {
            fail("out of memory");
        } catch (const std::exception& error) {
            fail(error.what());
        }
    }
};

PyObject* apply_delete_objects(PyObject*, PyObject* args) {
    PyObject *capsule, *file;
    unsigned int slot, generation;
    unsigned long long request, effect, owner;
    if (!PyArg_ParseTuple(args, "OOIIKKK", &capsule, &file, &slot, &generation, &request, &effect, &owner))
        return nullptr;
    try {
        Adapter& adapter = adapter_of(capsule);
        DeleteApply apply{adapter, file, NcSession{slot, generation}, {}, owner, {}, {}, nullptr, {}, {}};
        apply.claim.request = request;
        apply.claim.effect = effect;
        return apply.run();
    } catch (const Failure& failure) {
        return raise(failure);
    } catch (const std::bad_alloc&) {
        return PyErr_NoMemory();
    } catch (const std::exception& error) {
        PyErr_SetString(AdapterError, error.what());
        return nullptr;
    }
}

// HIDE/LOCK/SHOW/UNLOCK (#234 slice 3): one object `Mode` attribute per target, written
// only through rhino3dm's original Attributes getter and Mode setter. Every object's
// mode is read natively before and after; a failure restores the previous modes.
struct ModeApply {
    Adapter& a;
    PyObject* file;
    NcSession session;
    NcClaim claim{};
    uint64_t owner;
    PyObject* table = nullptr;
    std::vector<std::pair<std::string, int>> before;   // (id, mode) of every object
    std::vector<std::pair<std::string, int>> written;  // (id, previous mode) of changed targets
    ~ModeApply() { Py_XDECREF(table); }

    PyObject* objects() {
        if (!table) {
            PyObject* args = PyTuple_Pack(1, file);
            table = args ? sdk(a.objects_get, args) : nullptr;
            Py_XDECREF(args);
            if (!table) throw std::runtime_error(take_python_error("File3dm.Objects failed"));
        }
        return table;
    }

    struct Object { std::string id, name; int mode; };

    std::vector<Object> read() {
        const ONX_Model& model = borrow_model(file);
        std::vector<Row> rows;
        index_bytes(model, &rows);
        std::vector<Object> out;
        for (const auto& row : rows) {
            auto ref = model.ComponentFromId(ON_ModelComponent::Type::ModelGeometry, ON_UuidFromString(row.id.c_str()));
            const auto* component = dynamic_cast<const ON_ModelGeometryComponent*>(ref.ModelComponent());
            const auto* attributes = component ? component->Attributes(nullptr) : nullptr;
            if (!attributes) throw std::runtime_error("object without attributes");
            out.push_back({row.id, row.name, static_cast<int>(attributes->Mode())});
        }
        return out;
    }

    // Python's str.lower (the C implementation; no bytecode), as commands.py matches names.
    static std::string lower(const std::string& text) {
        PyObject* u = PyUnicode_DecodeUTF8(text.data(), static_cast<Py_ssize_t>(text.size()), "strict");
        PyObject* l = u ? PyObject_CallMethod(u, "lower", nullptr) : nullptr;
        Py_ssize_t size = 0;
        const char* data = l ? PyUnicode_AsUTF8AndSize(l, &size) : nullptr;
        std::string out = data ? std::string(data, static_cast<size_t>(size)) : std::string();
        Py_XDECREF(l); Py_XDECREF(u);
        if (!data) throw std::runtime_error(take_python_error("name case folding failed"));
        return out;
    }

    void set(const std::string& id, int mode) {
        static const char* names[] = {"Normal", "Hidden", "Locked"};
        if (mode < 0 || mode > 2) throw std::runtime_error("unsupported object mode");
        PyObject* key = PyUnicode_FromStringAndSize(id.data(), static_cast<Py_ssize_t>(id.size()));
        PyObject* find = key ? PyTuple_Pack(2, objects(), key) : nullptr;
        PyObject* object = find ? sdk(a.find_id, find) : nullptr;
        Py_XDECREF(find); Py_XDECREF(key);
        if (!object || object == Py_None) {
            Py_XDECREF(object);
            throw std::runtime_error(take_python_error("FindId failed"));
        }
        PyObject* get = PyTuple_Pack(1, object);
        PyObject* attributes = get ? sdk(a.object_attributes, get) : nullptr;
        Py_XDECREF(get); Py_DECREF(object);
        if (!attributes) throw std::runtime_error(take_python_error("object Attributes failed"));
        PyObject* value = PyObject_GetAttrString(a.mode_type, names[mode]);
        PyObject* args = value ? PyTuple_Pack(2, attributes, value) : nullptr;
        PyObject* done = args ? sdk(a.mode_set, args) : nullptr;
        Py_XDECREF(args); Py_XDECREF(value); Py_DECREF(attributes);
        if (!done) throw std::runtime_error(take_python_error("Mode set failed"));
        Py_DECREF(done);
    }

    bool restore() {
        if (PyErr_Occurred()) PyErr_Clear();
        try {
            for (auto it = written.rbegin(); it != written.rend(); ++it) {
#if ADAPTER_FAULT == 3
                continue;  // fault build: the compensating restore is skipped
#endif
                set(it->first, it->second);
            }
            std::vector<std::pair<std::string, int>> now;
            for (const auto& o : read()) now.push_back({o.id, o.mode});
            return now == before;
        } catch (...) {
            if (PyErr_Occurred()) PyErr_Clear();
            return false;
        }
    }

    [[noreturn]] void fail(const std::string& reason) {
        if (restore()) {
            const auto resolved = resolve(a, session, claim, NC_OUTCOME_FAILED, claim.effect_revision, reason);
            if (resolved.status != NC_OK)
                throw Failure(AdapterError, reason + "; compensated, but the session refused FAILED ("
                              + std::to_string(resolved.status) + ")");
            throw Failure(Compensated, reason + "; modes restored, verified, session resolved FAILED: "
                          + resolved.message);
        }
        registry(a, "{\"op\":\"invalidate\",\"owner\":" + std::to_string(owner) + "}");
        throw Failure(CompensationFailed, reason + "; compensation FAILED: registry owner invalidated, session left for the host");
    }

    PyObject* run() {
        const Reply info = registry(a, "{\"op\":\"info\",\"owner\":" + std::to_string(owner) + "}");
        if (!info.ok || !info.has_revision)
            throw Failure(Refused, "registry owner unavailable: " + info.code);
        if (info.pending) throw Failure(Refused, "registry transaction pending");
        borrow_model(file);
        claim.version = NC_ABI_VERSION; claim.size = sizeof(NcClaim);
        claim.document_revision = info.revision;
        const int32_t mode_claim = a.claim(session, &claim);
        if (mode_claim != NC_OK)
            throw Failure(Refused, "session claim refused (status " + std::to_string(mode_claim) + "); no SDK call made");
        auto refuse = [&](const std::string& reason) -> PyObject* {
            resolve(a, session, claim, NC_OUTCOME_FAILED, claim.effect_revision, reason);
            throw Failure(Refused, reason + "; nothing changed, session resolved FAILED");
        };
        const uint32_t kind = claim.effect_kind;
        if (kind < NC_EFFECT_HIDE_OBJECTS || kind > NC_EFFECT_UNLOCK_LOCKED || claim.effect_revision != info.revision)
            return refuse("unsupported native effect");
        // ON::object_mode: 0 normal, 1 hidden, 2 locked (MEASURED as r3.ObjectMode ints).
        const int target = kind == NC_EFFECT_HIDE_OBJECTS ? 1 : kind == NC_EFFECT_LOCK_OBJECTS ? 2 : 0;
        std::vector<Object> objects;
        std::vector<std::string> ids;
        size_t matched_names = 0;
        try {
            objects = read();
            for (const auto& o : objects) before.push_back({o.id, o.mode});
            if (kind == NC_EFFECT_SHOW_HIDDEN || kind == NC_EFFECT_UNLOCK_LOCKED) {
                const int from = kind == NC_EFFECT_SHOW_HIDDEN ? 1 : 2;
                for (const auto& o : objects) if (o.mode == from) ids.push_back(o.id);
            } else {
                NcEffectNames query{};
                query.version = NC_ABI_VERSION; query.size = sizeof(NcEffectNames);
                query.request = claim.request; query.effect = claim.effect;
                std::vector<uint8_t> buffer;
                int32_t status = a.effect_names(session, &query);
                if (status == NC_CAPACITY) {
                    buffer.resize(query.names_len);
                    query.names = buffer.data(); query.names_capacity = buffer.size();
                    status = a.effect_names(session, &query);
                }
                if (status != NC_OK) throw std::runtime_error("effect names refused (status " + std::to_string(status) + ")");
                std::set<std::string> wanted;
                if (query.count) {
                    const std::string all(reinterpret_cast<const char*>(buffer.data()), query.names_len);
                    size_t start = 0;
                    for (;;) {
                        const auto end = all.find('\0', start);
                        wanted.insert(lower(all.substr(start, end == std::string::npos ? std::string::npos : end - start)));
                        if (end == std::string::npos) break;
                        start = end + 1;
                    }
                }
                std::set<std::string> hit;
                for (const auto& o : objects) {
                    const std::string key = lower(o.name);
                    if (wanted.count(key)) { ids.push_back(o.id); hit.insert(key); }
                }
                matched_names = hit.size();
            }
        } catch (const std::exception& error) {
            return refuse(error.what());
        }
        try {
            std::set<std::string> targets(ids.begin(), ids.end());
            for (const auto& o : objects) {
                if (!targets.count(o.id) || o.mode == target) continue;
                set(o.id, target);
                written.push_back({o.id, o.mode});
#if ADAPTER_FAULT == 1 || ADAPTER_FAULT == 3
                throw std::runtime_error("injected fault after deletion");
#endif
            }
            // Native verification: targets carry the new mode, nothing else changed.
            const auto after = read();
            if (after.size() != before.size()) throw std::runtime_error("object membership changed");
            for (size_t i = 0; i < after.size(); ++i) {
                const bool is_target = targets.count(after[i].id) != 0;
                if (after[i].id != before[i].first) throw std::runtime_error("object order changed");
                if (is_target ? after[i].mode != target : after[i].mode != before[i].second)
                    throw std::runtime_error("object modes differ from the request");
            }
            if (!written.empty()) {
                std::string marks;
                for (const auto& w : written) marks += (marks.empty() ? "" : ",") + json_text(w.first);
                const Reply marked = registry(a, "{\"op\":\"mark\",\"owner\":" + std::to_string(owner)
                                                 + ",\"ids\":[" + marks + "],\"moved\":false}");
                if (!marked.ok) throw std::runtime_error("registry mark refused: " + marked.code);
            }
#if ADAPTER_FAULT == 2
            throw std::runtime_error("injected fault at publication");
#endif
            // Hide/Lock report the names applied (silent); Show/Unlock the objects shown/unlocked.
            const size_t count = (kind == NC_EFFECT_SHOW_HIDDEN || kind == NC_EFFECT_UNLOCK_LOCKED) ? ids.size() : matched_names;
            const auto done = resolve(a, session, claim, NC_OUTCOME_APPLIED, info.revision, std::to_string(count));
            if (done.status != NC_OK)
                throw Failure(AdapterError, "applied, but the session refused APPLIED (status "
                              + std::to_string(done.status) + ")");
            PyObject* list = PyList_New(0);
            for (const auto& w : written) {
                PyObject* item = list ? PyUnicode_FromStringAndSize(w.first.data(), static_cast<Py_ssize_t>(w.first.size())) : nullptr;
                if (!item || PyList_Append(list, item) < 0) { Py_XDECREF(item); Py_XDECREF(list); return nullptr; }
                Py_DECREF(item);
            }
            PyObject* out = list ? Py_BuildValue("{sOsKss#}", "changed", list, "revision",
                                                 static_cast<unsigned long long>(info.revision), "message",
                                                 done.message.data(), static_cast<Py_ssize_t>(done.message.size()))
                                 : nullptr;
            Py_XDECREF(list);
            return out;
        } catch (const Failure& failure) {
            if (failure.kind == CompensationFailed || failure.kind == AdapterError) throw;
            fail(failure.what());
        } catch (const std::bad_alloc&) {
            fail("out of memory");
        } catch (const std::exception& error) {
            fail(error.what());
        }
    }
};

PyObject* apply_set_mode(PyObject*, PyObject* args) {
    PyObject *capsule, *file;
    unsigned int slot, generation;
    unsigned long long request, effect, owner;
    if (!PyArg_ParseTuple(args, "OOIIKKK", &capsule, &file, &slot, &generation, &request, &effect, &owner))
        return nullptr;
    try {
        Adapter& adapter = adapter_of(capsule);
        ModeApply apply{adapter, file, NcSession{slot, generation}, {}, owner, nullptr, {}, {}};
        apply.claim.request = request;
        apply.claim.effect = effect;
        return apply.run();
    } catch (const Failure& failure) {
        return raise(failure);
    } catch (const std::bad_alloc&) {
        return PyErr_NoMemory();
    } catch (const std::exception& error) {
        PyErr_SetString(AdapterError, error.what());
        return nullptr;
    }
}

// TRANSLATE_OBJECTS (#234 transform slice). Only UNTAGGED geometry moves natively: any
// user string (a master id, a recipe, a Picture frame, a representation tag...) means
// the object must move through bridge.transform_geometry, so the whole effect is
// refused with NotNative BEFORE any change and the host performs it in Python.
std::vector<std::string> read_effect_names(const Adapter& a, NcSession session, const NcClaim& claim) {
    NcEffectNames query{};
    query.version = NC_ABI_VERSION; query.size = sizeof(NcEffectNames);
    query.request = claim.request; query.effect = claim.effect;
    std::vector<uint8_t> buffer;
    int32_t status = a.effect_names(session, &query);
    if (status == NC_CAPACITY) {
        buffer.resize(query.names_len);
        query.names = buffer.data(); query.names_capacity = buffer.size();
        status = a.effect_names(session, &query);
    }
    if (status != NC_OK) throw std::runtime_error("effect names refused (status " + std::to_string(status) + ")");
    std::vector<std::string> out;
    if (query.count == 0) return out;
    const std::string all(reinterpret_cast<const char*>(buffer.data()), query.names_len);
    size_t start = 0;
    for (;;) {
        const auto end = all.find('\0', start);
        out.push_back(all.substr(start, end == std::string::npos ? std::string::npos : end - start));
        if (end == std::string::npos) break;
        start = end + 1;
    }
    if (out.size() != query.count) throw std::runtime_error("effect names are malformed");
    return out;
}

struct TranslateApply {
    Adapter& a;
    PyObject* file;
    NcSession session;
    NcClaim claim{};
    uint64_t owner;
    PyObject* table = nullptr;
    struct Target { std::string id; PyObject* geometry = nullptr; PyObject* copy = nullptr; PyObject* attributes = nullptr; };
    std::vector<Target> targets;
    std::vector<std::pair<std::string, ON_BoundingBox>> before;  // every object, in order
    std::set<std::string> moved;
    ~TranslateApply() {
        Py_XDECREF(table);
        for (auto& t : targets) { Py_XDECREF(t.geometry); Py_XDECREF(t.copy); Py_XDECREF(t.attributes); }
    }

    PyObject* objects() {
        if (!table) {
            PyObject* args = PyTuple_Pack(1, file);
            table = args ? sdk(a.objects_get, args) : nullptr;
            Py_XDECREF(args);
            if (!table) throw std::runtime_error(take_python_error("File3dm.Objects failed"));
        }
        return table;
    }

    PyObject* call(PyObject* callable, std::initializer_list<PyObject*> items, const char* what) {
        PyObject* args = PyTuple_New(static_cast<Py_ssize_t>(items.size()));
        if (!args) throw std::runtime_error(take_python_error(what));
        Py_ssize_t i = 0;
        for (PyObject* item : items) { Py_INCREF(item); PyTuple_SET_ITEM(args, i++, item); }
        PyObject* result = sdk(callable, args);
        Py_DECREF(args);
        if (!result) throw std::runtime_error(take_python_error(what));
        return result;
    }

    std::vector<std::pair<std::string, ON_BoundingBox>> boxes() {
        const ONX_Model& model = borrow_model(file);
        std::vector<Row> rows;
        index_bytes(model, &rows);
        std::vector<std::pair<std::string, ON_BoundingBox>> out;
        for (const auto& row : rows) {
            auto ref = model.ComponentFromId(ON_ModelComponent::Type::ModelGeometry, ON_UuidFromString(row.id.c_str()));
            const auto* component = dynamic_cast<const ON_ModelGeometryComponent*>(ref.ModelComponent());
            const auto* geometry = component ? component->Geometry(nullptr) : nullptr;
            if (!geometry) throw std::runtime_error("object without geometry");
            out.push_back({row.id, geometry->BoundingBox()});
        }
        return out;
    }

    static bool near(double got, double want) {
        return std::fabs(got - want) <= 1e-9 * (1.0 + std::fabs(want));
    }

    // Re-add exact copies of every moved target (same ids), then prove each object's
    // box equals its pre-change box again. Re-added objects are appended: marked moved.
    bool restore() {
        if (PyErr_Occurred()) PyErr_Clear();
        try {
            std::string marks;
            for (const auto& t : targets) {
                if (!moved.count(t.id)) continue;
#if ADAPTER_FAULT == 3
                continue;  // fault build: the compensating re-add is skipped
#endif
                PyObject* key = PyUnicode_FromStringAndSize(t.id.data(), static_cast<Py_ssize_t>(t.id.size()));
                if (!key) return false;
                PyObject* gone = nullptr;
                try { gone = call(a.remove, {objects(), key}, "Delete failed"); } catch (...) { Py_DECREF(key); return false; }
                Py_DECREF(key); Py_DECREF(gone);
                PyObject* added = nullptr;
                try { added = call(a.add, {objects(), t.copy, t.attributes}, "Add failed"); } catch (...) { return false; }
                Py_DECREF(added);
                marks += (marks.empty() ? "" : ",") + json_text(t.id);
            }
            if (!marks.empty()) {
                const Reply marked = registry(a, "{\"op\":\"mark\",\"owner\":" + std::to_string(owner)
                                                 + ",\"ids\":[" + marks + "],\"moved\":true}");
                if (!marked.ok) return false;
            }
            std::map<std::string, ON_BoundingBox> now;
            for (const auto& b : boxes()) now[b.first] = b.second;
            if (now.size() != before.size()) return false;
            for (const auto& b : before) {
                auto it = now.find(b.first);
                if (it == now.end() || it->second.m_min != b.second.m_min || it->second.m_max != b.second.m_max)
                    return false;
            }
            return true;
        } catch (...) {
            if (PyErr_Occurred()) PyErr_Clear();
            return false;
        }
    }

    [[noreturn]] void fail(const std::string& reason) {
        if (restore()) {
            const auto resolved = resolve(a, session, claim, NC_OUTCOME_FAILED, claim.effect_revision, reason);
            if (resolved.status != NC_OK)
                throw Failure(AdapterError, reason + "; compensated, but the session refused FAILED ("
                              + std::to_string(resolved.status) + ")");
            throw Failure(Compensated, reason + "; geometry restored, verified, session resolved FAILED: "
                          + resolved.message);
        }
        registry(a, "{\"op\":\"invalidate\",\"owner\":" + std::to_string(owner) + "}");
        throw Failure(CompensationFailed, reason + "; compensation FAILED: registry owner invalidated, session left for the host");
    }

    PyObject* run() {
        const Reply info = registry(a, "{\"op\":\"info\",\"owner\":" + std::to_string(owner) + "}");
        if (!info.ok || !info.has_revision)
            throw Failure(Refused, "registry owner unavailable: " + info.code);
        if (info.pending) throw Failure(Refused, "registry transaction pending");
        borrow_model(file);
        claim.version = NC_ABI_VERSION; claim.size = sizeof(NcClaim);
        claim.document_revision = info.revision;
        const int32_t move_claim = a.claim(session, &claim);
        if (move_claim != NC_OK)
            throw Failure(Refused, "session claim refused (status " + std::to_string(move_claim) + "); no SDK call made");
        auto refuse = [&](const std::string& reason) -> PyObject* {
            resolve(a, session, claim, NC_OUTCOME_FAILED, claim.effect_revision, reason);
            throw Failure(Refused, reason + "; nothing changed, session resolved FAILED");
        };
        const double* d = claim.point;
        if (claim.effect_kind != NC_EFFECT_TRANSLATE_OBJECTS || claim.effect_revision != info.revision
            || !std::isfinite(d[0]) || !std::isfinite(d[1]) || !std::isfinite(d[2]))
            return refuse("unsupported native effect");
        std::vector<std::string> ids;
        try {
            std::set<std::string> seen;
            for (const auto& name : read_effect_names(a, session, claim)) {
                const std::string id = find_name(a, owner, name);
                if (!id.empty() && seen.emplace(id).second) ids.push_back(id);
            }
            before = boxes();
        } catch (const std::exception& error) {
            return refuse(error.what());
        }
        std::set<std::string> live;
        for (const auto& b : before) live.insert(b.first);
        for (const auto& id : ids)
            if (live.count(id) == 0) return refuse("registry and document disagree about " + id);
        // Capture and classify every target before the first change.
        try {
            for (const auto& id : ids) {
                PyObject* key = PyUnicode_FromStringAndSize(id.data(), static_cast<Py_ssize_t>(id.size()));
                if (!key) throw std::runtime_error(take_python_error("id conversion failed"));
                PyObject* object = nullptr;
                try { object = call(a.find_id, {objects(), key}, "FindId failed"); } catch (...) { Py_DECREF(key); throw; }
                Py_DECREF(key);
                Target t{id};
                try {
                    t.geometry = call(a.object_geometry, {object}, "object Geometry failed");
                    t.attributes = call(a.object_attributes, {object}, "object Attributes failed");
                } catch (...) { Py_DECREF(object); Py_XDECREF(t.geometry); Py_XDECREF(t.attributes); throw; }
                Py_DECREF(object);
                targets.push_back(t);
                PyObject* count = call(a.user_string_count, {t.geometry}, "UserStringCount failed");
                const long tagged = PyLong_AsLong(count);
                Py_DECREF(count);
                if (tagged != 0)
                    throw Failure(NotNative, id + " carries user strings (master, recipe or tag): it moves only through "
                                  "bridge.transform_geometry; nothing changed, the effect is still pending");
                targets.back().copy = call(a.duplicate, {t.geometry}, "Duplicate failed");
            }
        } catch (const Failure&) {
            throw;  // NotNative: nothing changed and the claimed effect stays for the host
        } catch (const std::exception& error) {
            return refuse(error.what());
        }
        if (targets.empty()) {
            const auto done = resolve(a, session, claim, NC_OUTCOME_APPLIED, info.revision, "0");
            if (done.status != NC_OK)
                throw Failure(AdapterError, "the session refused APPLIED (status " + std::to_string(done.status) + ")");
            return Py_BuildValue("{s[]sKss#}", "moved", "revision", static_cast<unsigned long long>(info.revision),
                                 "message", done.message.data(), static_cast<Py_ssize_t>(done.message.size()));
        }
        try {
            PyObject* dx = PyFloat_FromDouble(d[0]);
            PyObject* dy = PyFloat_FromDouble(d[1]);
            PyObject* dz = PyFloat_FromDouble(d[2]);
            PyObject* xform = nullptr;
            try { xform = (dx && dy && dz) ? call(a.translation, {dx, dy, dz}, "Transform.Translation failed") : nullptr; }
            catch (...) { Py_XDECREF(dx); Py_XDECREF(dy); Py_XDECREF(dz); throw; }
            Py_XDECREF(dx); Py_XDECREF(dy); Py_XDECREF(dz);
            if (!xform) throw std::runtime_error(take_python_error("Transform.Translation failed"));
            for (const auto& t : targets) {
                PyObject* ok = nullptr;
                try { ok = call(a.geometry_transform, {t.geometry, xform}, "Transform failed"); }
                catch (...) { Py_DECREF(xform); throw; }
                const bool applied = ok == Py_True;
                Py_DECREF(ok);
                moved.insert(t.id);
                if (!applied) { Py_DECREF(xform); throw std::runtime_error("rhino3dm refused the transform"); }
#if ADAPTER_FAULT == 1 || ADAPTER_FAULT == 3
                Py_DECREF(xform);
                throw std::runtime_error("injected fault after deletion");
#endif
            }
            Py_DECREF(xform);
            // Native verification: same membership and order; targets moved by exactly
            // the vector (box corners), every other object untouched.
            const auto after = boxes();
            if (after.size() != before.size()) throw std::runtime_error("object membership changed");
            for (size_t i = 0; i < after.size(); ++i) {
                if (after[i].first != before[i].first) throw std::runtime_error("object order changed");
                const auto& b = before[i].second;
                const auto& n = after[i].second;
                if (moved.count(after[i].first)) {
                    for (int k = 0; k < 3; ++k)
                        if (!near(n.m_min[k], b.m_min[k] + d[k]) || !near(n.m_max[k], b.m_max[k] + d[k]))
                            throw std::runtime_error("moved geometry differs from the requested vector");
                } else if (n.m_min != b.m_min || n.m_max != b.m_max) {
                    throw std::runtime_error("an object outside the request changed");
                }
            }
            std::string moves;
            for (const auto& id : ids) moves += (moves.empty() ? "" : ",") + json_text(id);
            const Reply marked = registry(a, "{\"op\":\"mark\",\"owner\":" + std::to_string(owner)
                                             + ",\"ids\":[" + moves + "],\"moved\":false}");
            if (!marked.ok) throw std::runtime_error("registry mark refused: " + marked.code);
#if ADAPTER_FAULT == 2
            throw std::runtime_error("injected fault at publication");
#endif
            const auto done = resolve(a, session, claim, NC_OUTCOME_APPLIED, info.revision, std::to_string(targets.size()));
            if (done.status != NC_OK)
                throw Failure(AdapterError, "applied, but the session refused APPLIED (status "
                              + std::to_string(done.status) + ")");
            PyObject* list = PyList_New(0);
            for (const auto& id : ids) {
                PyObject* item = list ? PyUnicode_FromStringAndSize(id.data(), static_cast<Py_ssize_t>(id.size())) : nullptr;
                if (!item || PyList_Append(list, item) < 0) { Py_XDECREF(item); Py_XDECREF(list); return nullptr; }
                Py_DECREF(item);
            }
            PyObject* out = list ? Py_BuildValue("{sOsKss#}", "moved", list, "revision",
                                                 static_cast<unsigned long long>(info.revision), "message",
                                                 done.message.data(), static_cast<Py_ssize_t>(done.message.size()))
                                 : nullptr;
            Py_XDECREF(list);
            return out;
        } catch (const Failure& failure) {
            if (failure.kind == CompensationFailed || failure.kind == AdapterError) throw;
            fail(failure.what());
        } catch (const std::bad_alloc&) {
            fail("out of memory");
        } catch (const std::exception& error) {
            fail(error.what());
        }
    }
};

PyObject* apply_translate_objects(PyObject*, PyObject* args) {
    PyObject *capsule, *file;
    unsigned int slot, generation;
    unsigned long long request, effect, owner;
    if (!PyArg_ParseTuple(args, "OOIIKKK", &capsule, &file, &slot, &generation, &request, &effect, &owner))
        return nullptr;
    try {
        Adapter& adapter = adapter_of(capsule);
        TranslateApply apply{adapter, file, NcSession{slot, generation}, {}, owner};
        apply.claim.request = request;
        apply.claim.effect = effect;
        return apply.run();
    } catch (const Failure& failure) {
        return raise(failure);
    } catch (const std::bad_alloc&) {
        return PyErr_NoMemory();
    } catch (const std::exception& error) {
        PyErr_SetString(AdapterError, error.what());
        return nullptr;
    }
}

PyObject* index(PyObject*, PyObject* file) {
    try {
        const Bytes bytes = index_bytes(borrow_model(file), nullptr);
        return PyBytes_FromStringAndSize(reinterpret_cast<const char*>(bytes.data()), static_cast<Py_ssize_t>(bytes.size()));
    } catch (const Failure& failure) {
        return raise(failure);
    } catch (const std::exception& error) {
        PyErr_SetString(AdapterError, error.what());
        return nullptr;
    }
}

PyObject* sdk_calls(PyObject*, PyObject*) { return PyLong_FromUnsignedLongLong(sdk_call_count); }
PyObject* fault(PyObject*, PyObject*) { return PyLong_FromLong(ADAPTER_FAULT); }

PyMethodDef methods[] = {
    {"open", open_adapter, METH_VARARGS, "open(core_path, originals) -> adapter; refuses unless the core is loaded."},
    {"apply_create_point", apply_create_point, METH_VARARGS,
     "apply_create_point(adapter, file3dm, slot, generation, request, effect, owner, label, layer) -> dict"},
    {"apply_delete_objects", apply_delete_objects, METH_VARARGS,
     "apply_delete_objects(adapter, file3dm, slot, generation, request, effect, owner) -> dict"},
    {"apply_set_mode", apply_set_mode, METH_VARARGS,
     "apply_set_mode(adapter, file3dm, slot, generation, request, effect, owner) -> dict"},
    {"apply_translate_objects", apply_translate_objects, METH_VARARGS,
     "apply_translate_objects(adapter, file3dm, slot, generation, request, effect, owner) -> dict"},
    {"index", index, METH_O, "NWIDX01 index witness (byte-identical to the observer's index)."},
    {"sdk_calls", sdk_calls, METH_NOARGS, "Diagnostic count of rhino3dm SDK boundary calls."},
    {"fault", fault, METH_NOARGS, "Compiled qualification fault (0 in production builds)."},
    {nullptr, nullptr, 0, nullptr}};
PyModuleDef module = {PyModuleDef_HEAD_INIT, "_narwhal_document_adapter", nullptr, -1, methods, nullptr, nullptr, nullptr, nullptr};
}  // namespace

PyMODINIT_FUNC PyInit__narwhal_document_adapter() {
    ON::Begin();
    PyObject* m = PyModule_Create(&module);
    if (!m) return nullptr;
    AdapterError = PyErr_NewException("_narwhal_document_adapter.AdapterError", PyExc_RuntimeError, nullptr);
    Refused = AdapterError ? PyErr_NewException("_narwhal_document_adapter.Refused", AdapterError, nullptr) : nullptr;
    Compensated = AdapterError ? PyErr_NewException("_narwhal_document_adapter.Compensated", AdapterError, nullptr) : nullptr;
    CompensationFailed = AdapterError ? PyErr_NewException("_narwhal_document_adapter.CompensationFailed", AdapterError, nullptr) : nullptr;
    NotNative = Refused ? PyErr_NewException("_narwhal_document_adapter.NotNative", Refused, nullptr) : nullptr;
    if (!CompensationFailed || !NotNative || PyModule_AddObjectRef(m, "NotNative", NotNative) < 0
        || PyModule_AddObjectRef(m, "AdapterError", AdapterError) < 0
        || PyModule_AddObjectRef(m, "Refused", Refused) < 0 || PyModule_AddObjectRef(m, "Compensated", Compensated) < 0
        || PyModule_AddObjectRef(m, "CompensationFailed", CompensationFailed) < 0) {
        Py_DECREF(m);
        return nullptr;
    }
    return m;
}
