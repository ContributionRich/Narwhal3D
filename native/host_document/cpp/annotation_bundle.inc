// SPDX-License-Identifier: GPL-3.0-or-later
// Annotation and dimension style bundles (#669, OURS policy): the openNURBS part of
// src/annotation_bundle.rs, included by hostdoc.cpp. Everything here works on bytes the
// caller owns and on private models; no open document is touched.
//
// The stored records are read one by one instead of through ONX_Model, because the model
// reader repairs in silence what a bundle must refuse: an annotation whose dimension style
// is not in the file is moved to the current style, and an override that does not fit is
// dropped (Read3dmReferencedComponentId, Internal_Read3dmDimStyleOverrides).

namespace bundle {

// As in src/annotation_bundle.rs and include/narwhal_annotation_bundle.h.
enum Status { ok = 0, invalid = 3, missing_style = 5, conflict = 6, corrupt = 7, not_found = 13, unsupported = 14 };

// Every refusal that concerns one annotation names that annotation, never the style.
struct Refused : std::runtime_error {
    int status; ON_UUID id;
    Refused(int s, const ON_UUID& i, const std::string& text) : std::runtime_error(text), status(s), id(i) {}
};

std::string text_of(const ON_UUID& id) { char s[37] = {0}; return ON_UuidToString(id, s); }

template <class F> void guarded(int* status, uint8_t* offender, char** error, F&& f) {
    *status = ok;
    try { f(); }
    catch (const Refused& r) { *status = r.status; std::memcpy(offender, &r.id, 16); fail(error, r.what()); }
    catch (const std::exception& e) { *status = corrupt; fail(error, e.what()); }
    catch (...) { *status = corrupt; fail(error, "unknown native failure"); }
}

struct Span { const uint8_t* p = nullptr; size_t n = 0; };

// One object of an archive, read by itself. Notes every UUID it reads, so that what the
// bytes say can be compared with what openNURBS made of them, and which bytes were read at
// all: openNURBS passes over a part whose kind it does not know, such as user text with a
// damaged mark, and no checksum covers those marks. What was not read cannot be carried.
class RecordReader : public ON_Read3dmBufferArchive {
public:
    RecordReader(Span s, int version, unsigned int opennurbs)
        : ON_Read3dmBufferArchive(s.n, s.p, false, version, opennurbs), size_(s.n), read_(s.n, false) {
        SetReferencedComponentIndexMapping(false);   // no tables around a single record
    }
    std::vector<ON_UUID> seen;
    // Every byte up to where the reader stands was read, and no checksum was wrong.
    bool whole() const {
        const auto end = read_.begin() + static_cast<std::ptrdiff_t>(std::min<ON__UINT64>(CurrentPosition(), size_));
        return BadCRCCount() == 0 && std::find(read_.begin(), end, false) == end;
    }
    bool saw(const ON_UUID& id) const { return std::find(seen.begin(), seen.end(), id) != seen.end(); }
protected:
    size_t Internal_ReadOverride(size_t count, void* data) override {
        const auto at_start = static_cast<size_t>(CurrentPosition());
        const size_t got = ON_Read3dmBufferArchive::Internal_ReadOverride(count, data);
        for (size_t i = at_start; i < at_start + got && i < size_; ++i) read_[i] = true;
        // ReadUuid reads 4, 2, 2 and 8 bytes
        static const size_t shape[4] = {4, 2, 2, 8};
        static const size_t at[4] = {0, 4, 6, 8};
        if (got != count || count != shape[part_]) part_ = 0;
        if (got == count && count == shape[part_]) {
            std::memcpy(id_ + at[part_], data, count);
            if (++part_ == 4) { ON_UUID id; std::memcpy(&id, id_, 16); seen.push_back(id); part_ = 0; }
        }
        return got;
    }
    bool Internal_SeekFromCurrentPositionOverride(int offset) override {   // as BoundedReadArchive
        const ON__UINT64 at = CurrentPosition();
        if (offset > 0 && (at > size_ || static_cast<ON__UINT64>(offset) > size_ - at)) return false;
        return ON_Read3dmBufferArchive::Internal_SeekFromCurrentPositionOverride(offset);
    }
private:
    size_t size_, part_ = 0;
    std::vector<bool> read_;
    uint8_t id_[16] = {0};
};

// The object of `reader`; null when it does not read, and whole.
std::unique_ptr<ON_Object> read_object(RecordReader& reader) {
    ON_Object* raw = nullptr;
    const int rc = reader.ReadObject(&raw);
    std::unique_ptr<ON_Object> owned(raw);
    if (rc != 1 || !reader.whole()) owned.reset();
    return owned;
}

// The complete archive of an object; an annotation's style is listed, so that openNURBS
// writes the overrides. `canonical`: without the checksums and copy counts.
Bytes write_object(const ON_Object& object, const ON_UUID& style, bool canonical) {
    std::unique_ptr<ON_Object> copy(object.Duplicate());
    Canonical archive;
    if (style != ON_nil_uuid) list_style(archive, style);
    if (!copy || !archive.WriteObject(*copy)) throw std::runtime_error("object serialization failed");
    if (canonical) return archive.take();
    const auto* d = static_cast<const uint8_t*>(archive.Buffer());
    return Bytes(d, d + archive.SizeOfArchive());
}

// ---- the records of a .3dm archive ------------------------------------------------------

struct Record { ON_UUID id = ON_nil_uuid; bool annotation = false; Span geometry; };
struct Style { std::unique_ptr<ON_DimStyle> style; bool damaged = false; };
struct Scan {
    int version = 0;
    unsigned int opennurbs = ON::Version();
    std::vector<Style> styles;
    std::vector<Record> records;
    std::vector<const Style*> styles_with(const ON_UUID& id) const {
        std::vector<const Style*> out;
        for (const auto& s : styles) if (s.style->Id() == id) out.push_back(&s);
        return out;
    }
};

struct Chunk { uint32_t code = 0; int64_t value = 0; Span body; size_t next = 0; };

// The chunk at `at` of an archive of version 50 or later (8-byte lengths).
Chunk chunk_at(Span s, size_t at) {
    if (at > s.n || s.n - at < 12) throw Refused(corrupt, ON_nil_uuid, "the .3dm archive is cut off");
    Chunk c;
    std::memcpy(&c.code, s.p + at, 4); std::memcpy(&c.value, s.p + at + 4, 8);
    c.next = at + 12;
    if (c.code & TCODE_SHORT) return c;
    if (c.value < 0 || static_cast<uint64_t>(c.value) > s.n - c.next)
        throw Refused(corrupt, ON_nil_uuid, "the .3dm archive is cut off");
    c.body = Span{s.p + c.next, static_cast<size_t>(c.value)};
    c.next += c.body.n;
    return c;
}

template <class F> void each_record(Span table, uint32_t code, F&& f) {
    for (size_t at = 0; at < table.n;) {
        const Chunk c = chunk_at(table, at);
        if (c.code == TCODE_ENDOFTABLE) return;
        if (c.code == code) f(c.body);
        at = c.next;
    }
    throw Refused(corrupt, ON_nil_uuid, "a table of the .3dm archive has no end");
}

ON_UUID attributes_id(Span s, size_t at, const Scan& scan) {
    RecordReader reader(Span{s.p + at, s.n - at}, scan.version, scan.opennurbs);
    ON__UINT32 code = 0; ON__INT64 value = 0;
    ON_3dmObjectAttributes a;
    if (!reader.BeginRead3dmBigChunk(&code, &value)) return ON_nil_uuid;
    const bool good = a.Read(reader);
    reader.EndRead3dmChunk(true);
    return good ? a.m_uuid : ON_nil_uuid;
}

Scan scan_archive(Span s) {
    static const char magic[] = "3D Geometry File Format ";
    if (s.n < 32 || std::memcmp(s.p, magic, 24) != 0) throw Refused(corrupt, ON_nil_uuid, "these bytes are not a .3dm archive");
    Scan scan;
    scan.version = std::atoi(std::string(reinterpret_cast<const char*>(s.p) + 24, 8).c_str());
    // Before version 60 overrides were styles of the table and styles had another class.
    if (scan.version < 60 || scan.version > archive_3dm_version)
        throw Refused(unsupported, ON_nil_uuid, "bundles need a .3dm archive of version 6, 7 or 8");
    bool objects = false;
    for (size_t at = 32; at < s.n;) {
        const Chunk c = chunk_at(s, at);
        if (c.code == TCODE_ENDOFFILE) break;
        if (c.code == TCODE_PROPERTIES_TABLE) {
            for (size_t k = 0; k < c.body.n;) {
                const Chunk p = chunk_at(c.body, k);
                if (p.code == TCODE_ENDOFTABLE) break;
                if (p.code == TCODE_PROPERTIES_OPENNURBS_VERSION) scan.opennurbs = static_cast<unsigned int>(p.value);
                k = p.next;
            }
        } else if (c.code == TCODE_DIMSTYLE_TABLE) {
            each_record(c.body, TCODE_DIMSTYLE_RECORD, [&](Span body) {
                RecordReader reader(body, scan.version, scan.opennurbs);
                ON_Object* raw = nullptr;
                const int rc = reader.ReadObject(&raw);
                std::unique_ptr<ON_Object> owned(raw);
                ON_DimStyle* style = ON_DimStyle::Cast(owned.get());
                if (!style) return;   // its annotations are refused: the style is missing
                owned.release();
                Style entry;
                entry.style.reset(style);
                entry.damaged = rc != 1 || !reader.whole();
                scan.styles.push_back(std::move(entry));
            });
        } else if (c.code == TCODE_OBJECT_TABLE) {
            objects = true;
            each_record(c.body, TCODE_OBJECT_RECORD, [&](Span body) {
                Record r;
                for (size_t k = 0; k < body.n;) {
                    if (body.n - k < 12) break;   // the record's own checksum
                    const Chunk p = chunk_at(body, k);
                    if (p.code == TCODE_OBJECT_RECORD_TYPE) r.annotation = p.value == ON::annotation_object;
                    else if (p.code == TCODE_OPENNURBS_CLASS) r.geometry = Span{body.p + k, p.next - k};
                    else if (p.code == TCODE_OBJECT_RECORD_ATTRIBUTES) r.id = attributes_id(body, k, scan);
                    else if (p.code == TCODE_OBJECT_RECORD_END) break;
                    k = p.next;
                }
                scan.records.push_back(r);
            });
        }
        at = c.next;
    }
    if (!objects) throw Refused(corrupt, ON_nil_uuid, "the .3dm archive has no object table");
    return scan;
}

// ---- annotations and styles on their own ------------------------------------------------

struct Annotation {
    ON_UUID id = ON_nil_uuid, style = ON_nil_uuid;
    bool overridden = false;
    std::unique_ptr<ON_Object> owned;   // ON_Annotation's own destructor is protected
    const ON_Annotation* object = nullptr;
};

// The annotation in `s` with the style id the bytes name, whether or not that style exists.
// openNURBS gives an annotation another style when the archive lists no style of that id, so
// the record is read twice: once to collect its UUIDs, then with all of them listed.
Annotation annotation_from(Span s, const ON_UUID& id, int version, unsigned int opennurbs) {
    const std::string name = "annotation " + text_of(id);
    RecordReader first(s, version, opennurbs);
    if (!read_object(first)) throw Refused(corrupt, id, name + " is damaged and does not read back");
    RecordReader reader(s, version, opennurbs);
    std::vector<ON_UUID> listed;
    for (const ON_UUID& u : first.seen)
        if (u != ON_nil_uuid && std::find(listed.begin(), listed.end(), u) == listed.end()) {
            listed.push_back(u);
            list_style(reader, u);
        }
    auto object = read_object(reader);
    ON_Annotation* a = ON_Annotation::Cast(object.get());
    if (!a) throw Refused(object ? unsupported : corrupt, id, name + (object ? " is of a kind openNURBS does not know as an annotation" : " is damaged and does not read back"));
    Annotation out;
    out.owned = std::move(object);
    out.object = a;
    out.id = id;
    out.style = a->DimensionStyleId();
    if (out.style == ON_nil_uuid || !first.saw(out.style)) throw Refused(missing_style, id, name + " names no dimension style");
    out.overridden = a->HasDimensionStyleOverrides();
    // The record names the style, and then the override names it as its parent. openNURBS
    // drops an override that does not fit, and gives one of another style this parent.
    const bool stored = reader.saw(ON_CLASS_ID(ON_DimStyle));
    if (stored != out.overridden || (stored && std::count(reader.seen.begin(), reader.seen.end(), out.style) < 2))
        throw Refused(corrupt, id, "the style overrides of " + name + " do not belong to its dimension style");
    return out;
}

bool is_system_style(const ON_UUID& id) { return id != ON_nil_uuid && ON_DimStyle::SystemDimstyleFromId(id).Id() == id; }

Bytes canonical_of(const Annotation& a) { return write_object(*a.object, a.style, true); }
// A style's index is its place in a table, not part of the style.
Bytes canonical_of(const ON_DimStyle& s) {
    ON_DimStyle copy(s);
    copy.ClearIndex();
    return write_object(copy, ON_nil_uuid, true);
}

size_t user_data_count(const ON_Object& o) {
    size_t n = 0;
    for (const ON_UserData* u = o.FirstUserData(); u; u = u->Next()) ++n;
    return n;
}
// The override style itself. DimensionStyle(parent) would rewrite it to fit the parent, and
// the member is private; an explicit instantiation may name it (as document_mirror does).
template <auto Member, class Tag> struct Expose { friend constexpr auto exposed(Tag) { return Member; } };
struct OverrideTag { friend constexpr auto exposed(OverrideTag); };
template struct Expose<&ON_Annotation::m_override_dimstyle, OverrideTag>;
const ON_DimStyle* override_of(const ON_Annotation& a) { return a.*exposed(OverrideTag{}); }

// The annotation's archive, read back and compared before it leaves.
Bytes carried(const Annotation& a) {
    const Bytes bytes = write_object(*a.object, a.style, false);
    const Annotation back = annotation_from(Span{bytes.data(), bytes.size()}, a.id, archive_3dm_version, ON::Version());
    const ON_DimStyle *was = override_of(*a.object), *is = override_of(*back.object);
    if (back.style != a.style || back.overridden != a.overridden || canonical_of(back) != canonical_of(a)
        || user_data_count(*back.object) != user_data_count(*a.object)
        || (was && is && user_data_count(*was) != user_data_count(*is)))
        throw Refused(corrupt, a.id, "annotation " + text_of(a.id) + " does not read back the same");
    return bytes;
}

// ---- bundles as the Rust side passes them -----------------------------------------------
// u32 style count, per style: id, u8 system, archive; u32 annotation count, per annotation:
// id, style id, u8 overridden, archive.

struct CarriedStyle { ON_UUID id; bool system; std::unique_ptr<ON_DimStyle> style; };
struct Carried { std::vector<CarriedStyle> styles; std::vector<Annotation> annotations; };

Carried checked(const uint8_t* plan, size_t size) {
    In in{plan, size};
    Carried out;
    struct Raw { ON_UUID id; bool system; Bytes archive; };
    std::vector<Raw> raw;
    for (uint32_t i = in.u32(); i; --i) { Raw r; r.id = in.id(); r.system = in.u8() != 0; r.archive = in.blob(); raw.push_back(std::move(r)); }
    std::set<ON_UUID, UuidLess> done;
    for (uint32_t i = in.u32(); i; --i) {
        const ON_UUID id = in.id(), style = in.id();
        const bool overridden = in.u8() != 0;
        const Bytes archive = in.blob();
        const auto r = std::find_if(raw.begin(), raw.end(), [&](const Raw& x) { return x.id == style; });
        if (r == raw.end()) throw Refused(missing_style, id, "the dimension style of annotation " + text_of(id) + " is not in the bundle");
        if (done.insert(style).second) {
            RecordReader reader(Span{r->archive.data(), r->archive.size()}, archive_3dm_version, ON::Version());
            auto object = read_object(reader);
            ON_DimStyle* s = ON_DimStyle::Cast(object.get());
            if (!s
                || s->Id() != style || s->ParentIdIsNotNil() || r->system != is_system_style(style)
                || (r->system && canonical_of(*s) != canonical_of(ON_DimStyle::SystemDimstyleFromId(style))))
                throw Refused(corrupt, id, "the dimension style of annotation " + text_of(id) + " is damaged in the bundle");
            object.release();
            out.styles.push_back(CarriedStyle{style, r->system, std::unique_ptr<ON_DimStyle>(s)});
        }
        Annotation a = annotation_from(Span{archive.data(), archive.size()}, id, archive_3dm_version, ON::Version());
        if (a.style != style || a.overridden != overridden)
            throw Refused(corrupt, id, "annotation " + text_of(id) + " is not what the bundle says it is");
        out.annotations.push_back(std::move(a));
    }
    return out;
}

const Record& the_annotation(const Scan& scan, const ON_UUID& id) {
    const Record* found = nullptr;
    for (const Record& r : scan.records)
        if (r.id == id) {
            if (found) throw Refused(invalid, id, "more than one object has the id " + text_of(id));
            found = &r;
        }
    if (!found) throw Refused(not_found, id, "the archive has no object " + text_of(id));
    if (!found->annotation || !found->geometry.n) throw Refused(unsupported, id, "object " + text_of(id) + " is not an annotation");
    return *found;
}

// The style `a` names, in the archive it was read from.
const ON_DimStyle& parent_of(const Scan& scan, const Annotation& a) {
    const auto parents = scan.styles_with(a.style);
    const std::string names = " dimension style " + text_of(a.style) + " of annotation " + text_of(a.id);
    if (parents.size() > 1) throw Refused(invalid, a.id, "the archive holds more than one" + names);
    if (parents.size() == 1) {
        if (parents[0]->damaged) throw Refused(corrupt, a.id, "the" + names + " is damaged");
        if (parents[0]->style->ParentIdIsNotNil()) throw Refused(unsupported, a.id, "the" + names + " is itself an override");
        return *parents[0]->style;
    }
    if (is_system_style(a.style)) return ON_DimStyle::SystemDimstyleFromId(a.style);
    throw Refused(missing_style, a.id, "the archive has no" + names);
}

}  // namespace bundle

extern "C" {

uint8_t* nhd_annotation_bundle_extract(const uint8_t* archive, size_t n, const uint8_t* ids, size_t count,
                                       int* status, uint8_t* offender, size_t* size, char** error) {
    uint8_t* r = nullptr;
    bundle::guarded(status, offender, error, [&] {
        const auto scan = bundle::scan_archive(bundle::Span{archive, n});
        Out styles, annotations;
        uint32_t style_count = 0;
        UuidSet carried;
        for (size_t i = 0; i < count; ++i) {
            ON_UUID id; std::memcpy(&id, ids + 16 * i, 16);
            const auto& record = bundle::the_annotation(scan, id);
            const auto a = bundle::annotation_from(record.geometry, id, scan.version, scan.opennurbs);
            const ON_DimStyle& parent = bundle::parent_of(scan, a);
            if (carried.insert(a.style).second) {
                // A system style that the file redefines is the file's own style.
                const bool system = bundle::is_system_style(a.style);
                if (system && bundle::canonical_of(parent) != bundle::canonical_of(ON_DimStyle::SystemDimstyleFromId(a.style)))
                    throw bundle::Refused(bundle::conflict, id, "the archive changes the built-in dimension style of annotation " + bundle::text_of(id));
                ++style_count;
                styles.id(a.style); styles.u8(system ? 1 : 0);
                styles.blob(bundle::write_object(parent, ON_nil_uuid, false));
            }
            annotations.id(id); annotations.id(a.style); annotations.u8(a.overridden ? 1 : 0);
            annotations.blob(bundle::carried(a));
        }
        Out o;
        o.u32(style_count); o.bytes(styles.b.data(), styles.b.size());
        o.u32(static_cast<uint32_t>(count)); o.bytes(annotations.b.data(), annotations.b.size());
        r = give(o.b, size);
    });
    return r;
}

void nhd_annotation_bundle_check(const uint8_t* plan, size_t n, int* status, uint8_t* offender, char** error) {
    bundle::guarded(status, offender, error, [&] { bundle::checked(plan, n); });
}

uint8_t* nhd_annotation_bundle_replace(const uint8_t* archive, size_t n, const uint8_t* plan, size_t plan_size,
                                       int* status, uint8_t* offender, size_t* size, char** error) {
    using namespace bundle;
    uint8_t* r = nullptr;
    guarded(status, offender, error, [&] {
        const Carried in = checked(plan, plan_size);
        const Scan before = scan_archive(Span{archive, n});
        std::map<ON_UUID, const Annotation*, UuidLess> replaced;
        for (const Annotation& a : in.annotations) {
            the_annotation(before, a.id);
            replaced[a.id] = &a;
        }
        // What every annotation of the result has to be. Reading the model would move one
        // whose style is missing to another style, so such a model is refused as it stands.
        std::vector<std::pair<ON_UUID, Bytes>> expected;
        for (const Record& record : before.records) {
            if (!record.annotation) continue;
            const auto it = replaced.find(record.id);
            if (it != replaced.end()) { expected.emplace_back(record.id, canonical_of(*it->second)); continue; }
            const Annotation other = annotation_from(record.geometry, record.id, before.version, before.opennurbs);
            parent_of(before, other);
            expected.emplace_back(record.id, canonical_of(other));
        }
        std::vector<const ON_DimStyle*> added;
        for (const CarriedStyle& s : in.styles) {
            ON_UUID user = ON_nil_uuid;
            for (const Annotation& a : in.annotations) if (a.style == s.id) { user = a.id; break; }
            const auto there = before.styles_with(s.id);
            for (const Style* t : there)
                if (there.size() > 1 || t->damaged || canonical_of(*t->style) != canonical_of(*s.style))
                    throw Refused(conflict, user, "the model has another dimension style " + text_of(s.id) + " than annotation " + text_of(user));
            if (!there.empty() || s.system) continue;
            for (const Style& t : before.styles)
                if (t.style->Name().IsNotEmpty() && t.style->Name().EqualOrdinal(s.style->Name(), true))
                    throw Refused(conflict, user, "the model has another dimension style with the name of the one annotation " + text_of(user) + " needs");
            added.push_back(s.style.get());
        }

        ONX_Model model; std::string why;
        if (!read_bytes(model, Bytes(archive, archive + n), why)) throw Refused(corrupt, ON_nil_uuid, "the model does not read: " + why);
        for (const ON_DimStyle* s : added)
            if (model.AddModelComponent(*s, false).IsEmpty()) throw std::runtime_error("openNURBS refused a dimension style of the bundle");
        for (const Annotation& a : in.annotations) {
            const ON_ModelComponentReference ref = model.ComponentFromId(ON_ModelComponent::Type::ModelGeometry, a.id);
            const auto* g = ON_ModelGeometryComponent::Cast(ref.ModelComponent());
            auto* geometry = g ? const_cast<ON_Geometry*>(g->Geometry(nullptr)) : nullptr;
            if (!geometry) throw Refused(corrupt, a.id, "annotation " + text_of(a.id) + " of the model does not read");
            if (geometry->ClassId() != a.object->ClassId())
                throw Refused(conflict, a.id, "annotation " + text_of(a.id) + " is of another kind in the model");
            // Assigning an annotation leaves its user data behind, so that is copied by itself.
            geometry->PurgeUserData();
            if (!geometry->CopyFrom(a.object)) throw Refused(corrupt, a.id, "annotation " + text_of(a.id) + " could not be replaced");
            if (!geometry->FirstUserData()) geometry->CopyUserData(*a.object, ON_nil_uuid, ON_Object::UserDataConflictResolution::source_object);
        }
        ON_Write3dmBufferArchive out(n, max_stream, 0, ON::Version());
        ON_wString text; ON_TextLog log(text);
        if (!model.Write(out, archive_3dm_version / 10, &log)) throw std::runtime_error("the new model could not be written: " + log_string(text));
        const auto* d = static_cast<const uint8_t*>(out.Buffer());
        const Bytes bytes(d, d + out.SizeOfArchive());

        // Read what was written, record by record, before it is handed out.
        const Scan after = scan_archive(Span{bytes.data(), bytes.size()});
        if (after.records.size() != before.records.size()) throw std::runtime_error("the new model lost an object");
        size_t k = 0;
        for (const Record& record : after.records) {
            if (!record.annotation) continue;
            if (k == expected.size() || record.id != expected[k].first
                || canonical_of(annotation_from(record.geometry, record.id, after.version, after.opennurbs)) != expected[k].second)
                throw Refused(corrupt, record.id, "annotation " + text_of(record.id) + " is not the same in the new model");
            ++k;
        }
        if (k != expected.size()) throw std::runtime_error("the new model lost an annotation");
        auto kept = [&](const ON_DimStyle& s) {
            const auto now = after.styles_with(s.Id());
            if (now.size() != 1 || now[0]->damaged || canonical_of(*now[0]->style) != canonical_of(s))
                throw std::runtime_error("dimension style " + text_of(s.Id()) + " is not the same in the new model");
        };
        for (const Style& s : before.styles) if (!s.damaged && s.style->ParentIdIsNil()) kept(*s.style);
        for (const ON_DimStyle* s : added) kept(*s);
        r = give(bytes, size);
    });
    return r;
}

}  // extern "C"
