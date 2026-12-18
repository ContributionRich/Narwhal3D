// SPDX-License-Identifier: GPL-3.0-or-later
// OURS: Split and Trim of a surface, polysurface or solid by cutting curves or surfaces,
// exactly through BRepAlgoAPI_Splitter on the whole shape. The pieces keep the source faces'
// own surfaces; only the new boundaries are the cutter intersections OCCT computes. Each
// piece is one shell (a polysurface piece stays one polysurface). A result OCCT's checker
// rejects, or cutters that do not separate it, are refused, never repaired or approximated.
#include <BRepAlgoAPI_Splitter.hxx>
#include <TopoDS_Iterator.hxx>
#include <TopTools_IndexedDataMapOfShapeListOfShape.hxx>
#include <algorithm>
#include <functional>
namespace {
struct SurfaceSplitRefusal {};

// One piece: the faces a cut leaves connected, as one shell (a polysurface piece).
using Piece = std::vector<TopoDS_Face>;

// The pieces of `source` (a surface, polysurface or solid) cut by every child of `tools`.
// The whole shape is split at once; faces stay together across every edge that is not a cut
// (a section with a cutting surface, or a cutting curve's image), so a polysurface piece stays
// ONE polysurface. OCCT's order.
std::vector<Piece> split_pieces(const TopoDS_Shape& source, const TopoDS_Shape& tools) {
  exact_shape_budget(source);
  TopTools_IndexedMapOfShape source_faces;
  TopExp::MapShapes(source, TopAbs_FACE, source_faces);
  if (source_faces.Extent() < 1) throw SurfaceSplitRefusal{};
  TopTools_ListOfShape arguments, cutters;
  for (int i = 1; i <= source_faces.Extent(); ++i) arguments.Append(source_faces(i));
  for (TopoDS_Iterator it(tools); it.More(); it.Next()) cutters.Append(it.Value());
  if (cutters.IsEmpty()) throw SurfaceSplitRefusal{};
  BRepAlgoAPI_Splitter splitter;
  splitter.SetArguments(arguments);
  splitter.SetTools(cutters);
  splitter.SetNonDestructive(true);
  splitter.Build();
  if (!splitter.IsDone() || splitter.HasErrors()) throw SurfaceSplitRefusal{};
  // The cut edges: sections with cutting surfaces and the images of cutting curves.
  TopTools_IndexedMapOfShape cuts;
  for (TopTools_ListIteratorOfListOfShape it(splitter.SectionEdges()); it.More(); it.Next())
    cuts.Add(it.Value());
  for (TopTools_ListIteratorOfListOfShape t(cutters); t.More(); t.Next())
    for (TopExp_Explorer ex(t.Value(), TopAbs_EDGE); ex.More(); ex.Next()) {
      const TopTools_ListOfShape& images = splitter.Modified(ex.Current());
      if (images.IsEmpty()) cuts.Add(ex.Current());
      for (TopTools_ListIteratorOfListOfShape i(images); i.More(); i.Next()) cuts.Add(i.Value());
    }
  TopTools_IndexedMapOfShape faces;
  TopExp::MapShapes(splitter.Shape(), TopAbs_FACE, faces);
  const int n = faces.Extent();
  std::vector<int> parent(static_cast<std::size_t>(n));
  for (int i = 0; i < n; ++i) parent[static_cast<std::size_t>(i)] = i;
  std::function<int(int)> root = [&](int i) {
    while (parent[static_cast<std::size_t>(i)] != i) i = parent[static_cast<std::size_t>(i)] = parent[static_cast<std::size_t>(parent[static_cast<std::size_t>(i)])];
    return i;
  };
  TopTools_IndexedDataMapOfShapeListOfShape edge_faces;
  TopExp::MapShapesAndAncestors(splitter.Shape(), TopAbs_EDGE, TopAbs_FACE, edge_faces);
  for (int e = 1; e <= edge_faces.Extent(); ++e) {
    if (cuts.Contains(edge_faces.FindKey(e))) continue;
    int first = -1;
    for (TopTools_ListIteratorOfListOfShape f(edge_faces(e)); f.More(); f.Next()) {
      const int k = faces.FindIndex(f.Value()) - 1;
      if (k < 0) continue;
      if (first < 0) first = k; else parent[static_cast<std::size_t>(root(k))] = root(first);
    }
  }
  std::vector<int> order;
  std::vector<Piece> pieces;
  for (int i = 0; i < n; ++i) {
    const int r = root(i);
    auto at = std::find(order.begin(), order.end(), r);
    if (at == order.end()) { order.push_back(r); pieces.emplace_back(); at = order.end() - 1; }
    pieces[static_cast<std::size_t>(at - order.begin())].push_back(TopoDS::Face(faces(i + 1)));
  }
  if (pieces.size() < 2) throw SurfaceSplitRefusal{};  // the cutters do not separate it
  return pieces;
}

TopoDS_Shell shell_of(const Piece& piece) {
  BRep_Builder builder;
  TopoDS_Shell shell;
  builder.MakeShell(shell);
  for (const auto& face : piece) builder.Add(shell, face);
  shell.Closed(BRep_Tool::IsClosed(shell));
  if (!BRepCheck_Analyzer(shell, true).IsValid()) throw SurfaceSplitRefusal{};
  return shell;
}

TopoDS_Shape pieces_compound(const std::vector<Piece>& pieces) {
  BRep_Builder builder;
  TopoDS_Compound out;
  builder.MakeCompound(out);
  for (const auto& piece : pieces) builder.Add(out, shell_of(piece));
  return out;
}

std::int32_t write_shape(const TopoDS_Shape& shape, std::uint32_t format, std::uint8_t* output,
                         std::size_t capacity, std::size_t* required) {
  std::ostringstream stream(std::ios::out | std::ios::binary);
  BinTools::Write(shape, stream, false, false, static_cast<BinTools_FormatVersion>(format));
  if (!stream.good()) return kKernelFailure;
  return copy_serialized(stream.str(), output, capacity, required);
}
}  // namespace

// `pick == nullptr`: Split -- every piece. Else Trim -- every piece but the one nearest the
// pick (x, y, z). Output: a compound of one-face shells.
extern "C" std::int32_t narwhal_occt_adapter_surface_split(
    const std::uint8_t* input, std::size_t length, const std::uint8_t* tools, std::size_t tools_length,
    const double* pick, std::uint32_t format, std::uint8_t* output, std::size_t capacity,
    std::size_t* required) noexcept {
  if (input == nullptr || length == 0 || tools == nullptr || tools_length == 0 || required == nullptr ||
      (capacity != 0 && output == nullptr))
    return kInvalidArgument;
  *required = 0;
  try {
    std::vector<Piece> pieces =
        split_pieces(deserialize_shape(input, length), deserialize_shape(tools, tools_length));
    if (pick != nullptr) {
      const TopoDS_Vertex at = BRepBuilderAPI_MakeVertex(gp_Pnt(pick[0], pick[1], pick[2]));
      std::size_t nearest = 0;
      double best = 0.0;
      for (std::size_t i = 0; i < pieces.size(); ++i) {
        BRepExtrema_DistShapeShape distance(at, shell_of(pieces[i]));
        if (!distance.IsDone()) throw SurfaceSplitRefusal{};
        if (i == 0 || distance.Value() < best) { best = distance.Value(); nearest = i; }
      }
      pieces.erase(pieces.begin() + static_cast<std::ptrdiff_t>(nearest));
    }
    return write_shape(pieces_compound(pieces), format, output, capacity, required);
  } catch (const ExactBudgetExceeded&) { return kLimitExceeded;
  } catch (const SurfaceSplitRefusal&) { return kPolicyRefused;
  } catch (const std::invalid_argument&) { return kMalformedBrep;
  } catch (const Standard_Failure&) { return kKernelFailure;
  } catch (...) { return kUnexpectedFailure; }
}

// Child `index` (0-based) of a compound, written alone; kPolicyRefused past the last one.
extern "C" std::int32_t narwhal_occt_adapter_compound_part(
    const std::uint8_t* input, std::size_t length, std::uint32_t index, std::uint32_t format,
    std::uint8_t* output, std::size_t capacity, std::size_t* required) noexcept {
  if (input == nullptr || length == 0 || required == nullptr || (capacity != 0 && output == nullptr))
    return kInvalidArgument;
  *required = 0;
  try {
    const TopoDS_Shape shape = deserialize_shape(input, length);
    if (shape.ShapeType() != TopAbs_COMPOUND) return kPolicyRefused;
    std::uint32_t k = 0;
    for (TopoDS_Iterator it(shape); it.More(); it.Next(), ++k)
      if (k == index) return write_shape(it.Value(), format, output, capacity, required);
    return kPolicyRefused;
  } catch (const std::invalid_argument&) { return kMalformedBrep;
  } catch (const Standard_Failure&) { return kKernelFailure;
  } catch (...) { return kUnexpectedFailure; }
}
