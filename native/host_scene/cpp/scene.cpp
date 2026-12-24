// OCCT-only boundary. All shapes here are private decodes, never document handles.
#include <BinTools.hxx>
#include <gp_Pln.hxx>
#include <BRepMesh_IncrementalMesh.hxx>
#include <BRep_Tool.hxx>
#include <BRepTools.hxx>
#include <BRepAdaptor_Surface.hxx>
#include <BRepAdaptor_Curve.hxx>
#include <BRepClass_FaceClassifier.hxx>
#include <BRepCheck_Analyzer.hxx>
#include <GCPnts_TangentialDeflection.hxx>
#include <Geom2dAPI_InterCurveCurve.hxx>
#include <Geom2d_Line.hxx>
#include <Geom_Surface.hxx>
#include <Geom_Curve.hxx>
#include <GeomAdaptor_Curve.hxx>
#include <TopExp.hxx>
#include <TopExp_Explorer.hxx>
#include <TopTools_IndexedMapOfShape.hxx>
#include <TopTools_IndexedDataMapOfShapeListOfShape.hxx>
#include <TopoDS.hxx>
#include <Poly_Triangulation.hxx>
#include <Standard_Version.hxx>
#include <algorithm>
#include <cmath>
#include <sstream>
#include <vector>
#include <memory>
static_assert(OCC_VERSION_MAJOR == 8 && OCC_VERSION_MINOR == 0 && OCC_VERSION_MAINTENANCE == 1, "OCCT 8 required");
using Output = std::vector<double>;
static void point(Output& out, const gp_Pnt& p) { out.insert(out.end(), {p.X(),p.Y(),p.Z()}); }
// DISPLAY ONLY. Chord deflection `tol` AND at most kAngle of turning per segment: the
// deflection alone left a 200 px circle at ~10 degree corners that read as a polygon
// (user report: jaggy solid edges vs today's app). 5 degrees = the host's
// tess::CURVE_MAX_ANGLE_DEG used for curves.
static constexpr double kAngle = 5.0*M_PI/180.0;
static void curve(Output& out, const Handle(Geom_Curve)& c, double a, double b, double tol, const gp_Trsf& tr) {
    GeomAdaptor_Curve adapt(c,a,b);
    GCPnts_TangentialDeflection sample(adapt,a,b,kAngle,tol,2,1.0e-9,tol*1.0e-3);
    if (sample.NbPoints()<2 || sample.NbPoints()>1000000) throw std::runtime_error("curve sampling failed");
    if (out.size()+1+3*size_t(sample.NbPoints())>16000000) throw std::runtime_error("display output limit");
    out.push_back(sample.NbPoints());
    for(int i=1;i<=sample.NbPoints();++i) point(out,sample.Value(i).Transformed(tr));
}
extern "C" void hs_free(Output* p) { delete p; }
extern "C" const double* hs_data(const Output* p) { return p->data(); }
extern "C" size_t hs_size(const Output* p) { return p->size(); }
extern "C" Output* hs_tess(const unsigned char* bytes, size_t len, double tol, unsigned iso_count) noexcept {
 try {
    std::string raw(reinterpret_cast<const char*>(bytes),len);
    std::istringstream stream(raw,std::ios::binary);
    TopoDS_Shape shape;
    BinTools::Read(shape,stream);
    if(shape.IsNull() || !BRepCheck_Analyzer(shape).IsValid()) return nullptr;
    TopTools_IndexedMapOfShape faces,edges;
    TopExp::MapShapes(shape,TopAbs_FACE,faces); TopExp::MapShapes(shape,TopAbs_EDGE,edges);
    if(faces.Extent()>100000 || edges.Extent()>500000) return nullptr;
    BRepTools::Clean(shape);
    BRepMesh_IncrementalMesh mesher(shape,tol,false,0.2,false);
    if(!mesher.IsDone()) return nullptr;
    auto result=std::make_unique<Output>(); auto& out=*result;
    out.push_back(faces.Extent());
    for(int i=1;i<=faces.Extent();++i) {
      auto face=TopoDS::Face(faces(i)); TopLoc_Location loc;
      auto mesh=BRep_Tool::Triangulation(face,loc);
      if(mesh.IsNull()) return nullptr;
      if(out.size()+3+3*size_t(mesh->NbNodes())+3*size_t(mesh->NbTriangles())>16000000) return nullptr;
      out.insert(out.end(),{double(BRepAdaptor_Surface(face).GetType()),double(mesh->NbNodes()),double(mesh->NbTriangles())});
      for(int j=1;j<=mesh->NbNodes();++j) point(out,mesh->Node(j).Transformed(loc.Transformation()));
      for(int j=1;j<=mesh->NbTriangles();++j) { int a,b,c; mesh->Triangle(j).Get(a,b,c); if(face.Orientation()==TopAbs_REVERSED) std::swap(b,c); out.insert(out.end(),{double(a-1),double(b-1),double(c-1)}); }
    }
    // Stable unique topological edges, not triangulation boundaries (seams included).
    // Each edge carries OCCT's seam flag: closed on one of its faces (both sides of
    // that face's periodic boundary). Exact topology, never a mesh guess.
    TopTools_IndexedDataMapOfShapeListOfShape edge_faces;
    TopExp::MapShapesAndAncestors(shape,TopAbs_EDGE,TopAbs_FACE,edge_faces);
    size_t edge_slot=out.size(); out.push_back(0); unsigned edge_count=0;
    for(int i=1;i<=edges.Extent();++i) {
      auto edge=TopoDS::Edge(edges(i)); if(BRep_Tool::Degenerated(edge)) continue;
      TopLoc_Location loc; double a,b; auto c=BRep_Tool::Curve(edge,loc,a,b); if(c.IsNull()) return nullptr;
      bool seam=false; int k=edge_faces.FindIndex(edge);
      if(k>0) for(const auto& f: edge_faces(k)) if(BRep_Tool::IsClosed(edge,TopoDS::Face(f))) { seam=true; break; }
      out.push_back(i-1); out.push_back(seam?1.0:0.0); curve(out,c,a,b,tol,loc.Transformation()); ++edge_count;
    }
    out[edge_slot]=edge_count;
    size_t iso_slot=out.size(); out.push_back(0); unsigned n_isos=0;
    for(int i=1;i<=faces.Extent();++i) {
      auto face=TopoDS::Face(faces(i)); double u0,u1,v0,v1; BRepTools::UVBounds(face,u0,u1,v0,v1);
      if(!std::isfinite(u0+u1+v0+v1)) return nullptr;
      TopLoc_Location loc; auto surface=BRep_Tool::Surface(face,loc);
      for(unsigned axis=0;axis<2;++axis) for(unsigned k=1;k<=iso_count;++k) {
        double fixed=(axis==0?u0:v0)+(axis==0?u1-u0:v1-v0)*k/(iso_count+1);
        double lo=axis==0?v0:u0, hi=axis==0?v1:u1;
        Handle(Geom2d_Line) line=new Geom2d_Line(axis==0?gp_Pnt2d(fixed,0):gp_Pnt2d(0,fixed),axis==0?gp_Dir2d(0,1):gp_Dir2d(1,0));
        std::vector<double> cuts{lo,hi};
        for(TopExp_Explorer ex(face,TopAbs_EDGE);ex.More();ex.Next()) {
          double a,b; auto pc=BRep_Tool::CurveOnSurface(TopoDS::Edge(ex.Current()),face,a,b); if(pc.IsNull()) return nullptr;
          Geom2dAPI_InterCurveCurve intersection(line,pc,1e-9);
          for(int j=1;j<=intersection.NbPoints();++j) { auto p=intersection.Point(j); double t=axis==0?p.Y():p.X(); if(t>lo && t<hi) cuts.push_back(t); }
        }
        std::sort(cuts.begin(),cuts.end());
        for(size_t j=1;j<cuts.size();++j) {
          double a=cuts[j-1],b=cuts[j]; if(b-a<1e-10) continue;
          gp_Pnt2d mid=axis==0?gp_Pnt2d(fixed,(a+b)/2):gp_Pnt2d((a+b)/2,fixed);
          BRepClass_FaceClassifier classify(face,mid,1e-9);
          if(classify.State()!=TopAbs_IN) continue;
          out.push_back(i-1); curve(out,axis==0?surface->UIso(fixed):surface->VIso(fixed),a,b,tol,loc.Transformation()); ++n_isos;
        }
      }
    }
    out[iso_slot]=n_isos;
    // Topological vertices in TopExp::MapShapes order (geometry_core's component numbering).
    TopTools_IndexedMapOfShape vertices; TopExp::MapShapes(shape,TopAbs_VERTEX,vertices);
    out.push_back(vertices.Extent());
    for(int i=1;i<=vertices.Extent();++i) point(out,BRep_Tool::Pnt(TopoDS::Vertex(vertices(i))));
    return result.release();
 } catch(...) { return nullptr; }
}

// Exact face query, independent of tessellation. Index matches hs_tess's MapShapes.
extern "C" int hs_face_plane(const unsigned char* bytes, size_t len,
                              unsigned index, double* out) noexcept {
 try {
    std::string raw(reinterpret_cast<const char*>(bytes), len);
    std::istringstream stream(raw, std::ios::binary);
    TopoDS_Shape shape;
    BinTools::Read(shape, stream);
    if (shape.IsNull()) return -1;
    TopTools_IndexedMapOfShape faces;
    TopExp::MapShapes(shape, TopAbs_FACE, faces);
    if (index >= unsigned(faces.Extent())) return -1;
    auto face = TopoDS::Face(faces(int(index) + 1));
    BRepAdaptor_Surface surface(face);
    if (surface.GetType() != GeomAbs_Plane) return 0;
    const auto plane = surface.Plane();
    const auto o = plane.Location();
    const auto x = plane.XAxis().Direction();
    auto y = plane.YAxis().Direction();
    if (face.Orientation() == TopAbs_REVERSED) y.Reverse();
    const auto z = x.Crossed(y);
    const double frame[12] = {o.X(), o.Y(), o.Z(), x.X(), x.Y(), x.Z(),
                             y.X(), y.Y(), y.Z(), z.X(), z.Y(), z.Z()};
    std::copy(frame, frame + 12, out);
    return 1;
 } catch (...) { return -1; }
}
