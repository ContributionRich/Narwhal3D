// SPDX-License-Identifier: GPL-3.0-or-later
// The EXACT openNURBS document form of an OCCT master (the app's onbrep.exact_brep):
// native/brep_writer's own ONBREP 1 parser and validation, compiled in-process (its file
// is included unchanged, its main() renamed), then the helper's version-60 archive
// decoded as rhino3dm's CommonObject.Decode does, and re-written as the host's version-80
// object archive. Same text in, same brep out as the app's subprocess route.
#define main narwhal_brep_writer_main_unused
#include "../../brep_writer/main.cpp"
#undef main

#include <cstring>
#include <sstream>

namespace {
char* exact_error(const std::string& message) {
    char* e = static_cast<char*>(onmalloc(message.size() + 1));
    if (e) std::memcpy(e, message.c_str(), message.size() + 1);
    return e;
}
}  // namespace

// `text`: the ONBREP 1 description (geometry_core brep_description_v1). On failure returns
// null and *error is the reason the app records (onbrep.last_error), helper prefix included.
extern "C" uint8_t* nhd_brep_from_description(const char* text, size_t n, size_t* size, char** error) {
    try {
        std::istringstream input(std::string(text, n));
        ON_Brep brep;
        std::string why;
        if (!parse_description(input, brep, why)) {
            *error = exact_error("brep_writer: " + why);
            return nullptr;
        }
        brep.SetTrimTypeFlags(true);
        brep.SetTrimIsoFlags();
        brep.SetTolerancesBoxesAndFlags(false, false, false, false, false, false, false, true);
        ON_wString validation_text;
        ON_TextLog validation_log(validation_text);
        if (!brep.IsValid(&validation_log)) {
            const ON_String narrow(validation_text);
            *error = exact_error(std::string("brep_writer: the brep is NOT valid:\n") +
                                 (narrow.Array() ? narrow.Array() : "(no validation details)"));
            return nullptr;
        }
        ON_Write3dmBufferArchive helper(0, kMaxArchiveBytes, 60, ON::Version());
        if (!helper.WriteObject(brep)) { *error = exact_error("brep_writer: WriteObject failed"); return nullptr; }
        ON_Read3dmBufferArchive decode(helper.SizeOfArchive(), helper.Buffer(), false, 60, ON::Version());
        decode.SetReferencedComponentIndexMapping(false);
        ON_Object* raw = nullptr;
        std::unique_ptr<ON_Object> decoded;
        if (decode.ReadObject(&raw) == 1) decoded.reset(raw); else delete raw;
        if (!ON_Brep::Cast(decoded.get())) {
            *error = exact_error("the archive decoded as something other than a Brep");
            return nullptr;
        }
        ON_Write3dmBufferArchive out(0, 0, 80, ON::Version());
        if (!out.WriteObject(*decoded)) { *error = exact_error("object serialization failed"); return nullptr; }
        *size = out.SizeOfArchive();
        uint8_t* r = static_cast<uint8_t*>(onmalloc(*size ? *size : 1));
        if (!r) throw std::bad_alloc();
        std::memcpy(r, out.Buffer(), *size);
        return r;
    } catch (const std::exception& e) {
        *error = exact_error(e.what());
    } catch (...) {
        *error = exact_error("unknown native failure");
    }
    return nullptr;
}
