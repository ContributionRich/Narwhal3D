// Test-only reuse of test_compact_fixture.h's native SDK point-cloud fixture.
// Writes a real host document; no application producer or geometry policy changes.
#include "opennurbs.h"
#include "opennurbs_extensions.h"
#include <cstdio>
int main(int argc, char** argv) {
    if (argc != 2) return 2;
    ON::Begin();
    ONX_Model model;
    for (unsigned row = 0; row < 8; ++row) {
        ON_PointCloud cloud;
        cloud.m_P.Reserve(750000);
        cloud.m_P.SetCount(750000);
        for (unsigned i = 0; i < 750000; ++i)
            cloud.m_P[i] = ON_3dPoint(i, i % 17, i % 31);
        ON_3dmObjectAttributes attributes;
        char id[37];
        std::snprintf(id, sizeof(id), "00000000-0000-0000-0000-%012u", row + 1);
        attributes.m_uuid = ON_UuidFromString(id);
        attributes.m_name = L"native compact fixture";
        attributes.SetUserString(L"tail", L"original");
        if (model.AddModelGeometryComponent(&cloud, &attributes, false).IsEmpty()) return 3;
    }
    return model.Write(argv[1], 80) ? 0 : 4;
}
