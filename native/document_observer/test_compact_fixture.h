// Native qualification fixture only, excluded from production builds. Uses the
// real pinned SDK's point-cloud writer, including its length/CRC backpatching.
PyObject* compact_fixture(PyObject*, PyObject* args) {
    PyObject* capsule;
    unsigned points, rows, geometry_tail = 0, attribute_tail = 0, failure = 0;
    if (!PyArg_ParseTuple(args, "OII|III", &capsule, &points, &rows,
                         &geometry_tail, &attribute_tail, &failure)) return nullptr;
    try {
        if (!points || points > 900000 || !rows || rows > 10 || failure > 10)
            throw std::runtime_error("compact fixture bound");
        const auto& provider = compact_provider(capsule);
        ONX_Model model;
        for (unsigned row = 0; row < rows; ++row) {
            ON_PointCloud cloud;
            cloud.m_P.Reserve(points);
            cloud.m_P.SetCount(points);
            for (unsigned i = 0; i < points; ++i)
                cloud.m_P[i] = ON_3dPoint(i, i % 17, i % 31);
            cloud.m_P[points - 1].z += geometry_tail;
            ON_3dmObjectAttributes attributes;
            char id[37];
            std::snprintf(id, sizeof(id), "00000000-0000-0000-0000-%012u", row + 1);
            attributes.m_uuid = ON_UuidFromString(id);
            attributes.m_name = L"native compact fixture";
            attributes.SetUserString(L"tail", attribute_tail ? L"changed" : L"original");
            if (model.AddModelGeometryComponent(&cloud, &attributes, false).IsEmpty())
                throw std::runtime_error("native fixture insertion failed");
        }
        CompactBudget budget(120000);
        budget.cancel = [](void*) { return PyErr_CheckSignals(); };
        budget.interrupt = [] { PyErr_SetInterrupt(); };
        if (failure == 1) budget.disk_limit = 128;
        if (failure == 2) budget.end = std::chrono::steady_clock::now();
        if (failure == 3) budget.writes = compact_writes;
        if (failure == 4) budget.operations = compact_operations;
        if (failure == 5) budget.duplicates = compact_total;
        if (failure == 6) budget.serialized = compact_total;
        if (failure == 7) budget.output_limit = 20;
        if (failure == 8) {
            CompactSpool spool(budget);
            CompactArchive archive(spool, 8);
            if (archive.SeekBackward(1))
                throw std::runtime_error("compact negative seek accepted");
            if (archive.SeekForward(1024 * 1024 * 1024 + 1))
                throw std::runtime_error("compact excessive seek accepted");
            throw std::runtime_error("compact seek boundaries refused");
        }
        if (failure == 9) budget.interrupt_at = 50;
        if (failure == 10) budget.fast_crc = false;
        const auto compact = compact_model(model, provider, budget);
        Bytes legacy;
        if (points < 600000 && rows == 1) {
            append(legacy, "NWOBS01\0", 8); u32(legacy, rows);
            ONX_ModelComponentIterator iterator(model, ON_ModelComponent::Type::ModelGeometry);
            auto ref = iterator.FirstComponentReference();
            const auto* component = dynamic_cast<const ON_ModelGeometryComponent*>(ref.ModelComponent());
            const auto* a = component->Attributes(nullptr);
            char id[37] = {}; ON_UuidToString(a->m_uuid, id);
            append(legacy, id, 36);
            const ON_String name(a->m_name);
            blob(legacy, name.Array(), name.Length());
            archive(legacy, *component->Geometry(nullptr), false, false);
            archive(legacy, *a, false, false);
        }
        return Py_BuildValue("(y#y#KKK)", compact.data(), Py_ssize_t(compact.size()),
            legacy.data(), Py_ssize_t(legacy.size()),
            static_cast<unsigned long long>(budget.serialized),
            static_cast<unsigned long long>(budget.writes),
            static_cast<unsigned long long>(budget.operations));
    } catch (const std::exception& error) {
        if (!PyErr_Occurred()) PyErr_SetString(PyExc_RuntimeError, error.what());
        return nullptr;
    }
}

// NWOBS02 deadline seam: `rows` clouds of 750000 points (each canonical archive past
// 16 MiB) are digested with a `deadline_ms` budget while every digested field advances
// the test clock by `cost_ms`. A per-field deadline passes whenever cost < deadline; a
// whole-observation deadline fails once the fields' summed cost passes it.
PyObject* digest_deadline_fixture(PyObject*, PyObject* args) {
    PyObject* capsule;
    unsigned rows, deadline_ms, cost_ms;
    if (!PyArg_ParseTuple(args, "OIII", &capsule, &rows, &deadline_ms, &cost_ms)) return nullptr;
    try {
        if (!rows || rows > 4 || !deadline_ms || deadline_ms > 120000)
            throw std::runtime_error("digest deadline fixture bound");
        LargeFields large(compact_provider(capsule), deadline_ms);
        large.test_field_cost_ms = cost_ms;
        large.exact_left = 0;   // every field is digested
        struct Scope {
            explicit Scope(LargeFields* l) { large_fields = l; }
            ~Scope() { large_fields = nullptr; }
        } scope(&large);
        Bytes out;
        unsigned digested = 0;
        for (unsigned row = 0; row < rows; ++row) {
            ON_PointCloud cloud;
            cloud.m_P.SetCount(0);
            for (unsigned i = 0; i < 750000; ++i) cloud.m_P.Append(ON_3dPoint(i, row, i % 31));
            archive(out, cloud, false, true);
            ++digested;
        }
        return PyLong_FromUnsignedLong(digested);
    } catch (const std::exception& error) {
        if (!PyErr_Occurred()) PyErr_SetString(PyExc_RuntimeError, error.what());
        return nullptr;
    }
}
