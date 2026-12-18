// SPDX-License-Identifier: GPL-3.0-or-later
// OURS: Split and Trim of ONE surface (a single face) by cutting curves or surfaces, exactly
// through BRepAlgoAPI_Splitter. The pieces keep the source face's own surface; only the new
// boundaries are the cutter intersections OCCT computes. Each piece is returned as a
// one-face shell. Polysurfaces, a result OCCT's checker rejects, or cutters that do not
// separate the face are refused, never repaired or approximated.
#include <BRepAlgoAPI_Splitter.hxx>
#include <TopoDS_Iterator.hxx>
namespace {
struct SurfaceSplitRefusal {};

TopoDS_Face single_face(const TopoDS_Shape& source) {
  TopTools_IndexedMapOfShape faces;
  TopExp::MapShapes(source, TopAbs_FACE, faces);
  if (faces.Extent() != 1) throw SurfaceSplitRefusal{};
  return TopoDS::Face(faces(1));
}

// The face pieces of `source` cut by every child of `tools`, in OCCT's order.
std::vector<TopoDS_Face> split_face_pieces(const TopoDS_Shape& source, const TopoDS_Shape& tools) {
  exact_shape_budget(source);
  const TopoDS_Face face = single_face(source);
  TopTools_ListOfShape arguments, cutters;
  arguments.Append(face);
  for (TopoDS_Iterator it(tools); it.More(); it.Next()) cutters.Append(it.Value());
  if (cutters.IsEmpty()) throw SurfaceSplitRefusal{};
  BRepAlgoAPI_Splitter splitter;
  splitter.SetArguments(arguments);
  splitter.SetTools(cutters);
  splitter.SetNonDestructive(true);
  splitter.Build();
  if (!splitter.IsDone() || splitter.HasErrors()) throw SurfaceSplitRefusal{};
  std::vector<TopoDS_Face> pieces;
  for (TopExp_Explorer ex(splitter.Shape(), TopAbs_FACE); ex.More(); ex.Next()) {
    const TopoDS_Face piece = TopoDS::Face(ex.Current());
    if (!BRepCheck_Analyzer(piece, true).IsValid()) throw SurfaceSplitRefusal{};
    pieces.push_back(piece);
  }
  if (pieces.size() < 2) throw SurfaceSplitRefusal{};  // the cutters do not separate it
  return pieces;
}

TopoDS_Shape pieces_compound(const std::vector<TopoDS_Face>& pieces) {
  BRep_Builder builder;
  TopoDS_Compound out;
  builder.MakeCompound(out);
  for (const auto& piece : pieces) {
    TopoDS_Shell shell;
    builder.MakeShell(shell);
    builder.Add(shell, piece);
    shell.Closed(false);
    builder.Add(out, shell);
  }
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
    std::vector<TopoDS_Face> pieces =
        split_face_pieces(deserialize_shape(input, length), deserialize_shape(tools, tools_length));
    if (pick != nullptr) {
      const TopoDS_Vertex at = BRepBuilderAPI_MakeVertex(gp_Pnt(pick[0], pick[1], pick[2]));
      std::size_t nearest = 0;
      double best = 0.0;
      for (std::size_t i = 0; i < pieces.size(); ++i) {
        BRepExtrema_DistShapeShape distance(at, pieces[i]);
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
