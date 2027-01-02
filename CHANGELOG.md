# Changelog

All notable public changes are recorded here. Narwhal 3D is an early prerelease; compatibility may change between builds. 0.5 is a fresh start: the first release of the fully native app.

## Unreleased

- **Pyramid, TruncatedPyramid, Torus:** a pyramid's base can be drawn from one side (`Edge`, with `Flip`), be a star (`Star`), stand upright (`Vertical`) or lie square to a curve (`AroundCurve`). With `DirectionConstraint=None` the pyramid leans to the end you pick; otherwise that end follows the base's axis while you pick it, also below the base. TruncatedPyramid shows a preview. Torus has `FixInnerDimension`: the first radius is that of the hole and the second the outer one, as in MeshTorus.
- **Viewport PERSP/ORTHO toggle:** a plain toggle button, only on the Perspective viewport, that switches its look between perspective and orthographic without changing the view: the title and tab stay Perspective, the camera stays where it is, a right drag still orbits and the axis gizmo stays. The chip no longer has a drop-down arrow or menu; the other viewports keep only the Zoom Extents button. The axis gizmo now sits as far below the viewport buttons as it is from the viewport edge.
- **Cone preview:** after the base circle is picked with the mouse, the height step keeps the base radius fixed and only the apex follows the cursor; the preview no longer scales the whole cone. The created cone is unchanged.
- **Catenary ThroughPoint:** the ends can now be at different heights and the through point can be anywhere between them below the line joining them, not only at mid-span; the curve passes through it exactly (within tolerance). A point above that line is refused by name.
- **SplitFace:** the default is now drawing a polyline across the face (Undo drops the last point, Enter splits); each piece stays planar and a closed solid stays closed, in one Undo step. `IsoCurves` splits at a point as before. Splitting a curved face by a polyline is not implemented yet and says so.
- **DimOrdinate:** keeps placing dimensions from the same base point until Enter, each its own Undo step.
- **MoveHole, RotateHole, MirrorHole:** a shaped (non-round) hole, such as a PlaceHole profile, is now refused by name ("not implemented yet") instead of reported as no hole.
- **Viewport title menu:** the **Locked** row now locks and unlocks its viewport (the same as LockViewport) and is ticked while the viewport is locked.
- **Hyperbola:** `ShowAsymptotes=Yes` now draws the two asymptotes in the preview while the end is picked; they are a guide only and are not added to the model.
- **MeshCone / MeshCylinder:** new `DirectionConstraint` option; with `None` the end pick sets the axis direction, so the mesh leans toward it with its base perpendicular to the axis. `Vertical` (the default) keeps the height along the construction plane Z.
- **SoftMove:** takes every preselected curve and untrimmed surface, not just one; they all move with the same falloff about the picked place as one Undo step.
- **ShadeSelected in shaded modes:** ShadeSelected now works in Shaded, Rendered and the other shaded display modes too: only the selected objects are filled, the rest show as wires, as in Wireframe.
- **MeshPlane:** at "Other corner or length" a typed number is the length; the width is asked next (Enter makes a square, or pick a point for the width).
- **SelWindow and SelCrossing:** drag the selection rectangle (press, drag, release) and it is drawn while you drag; clicking two corners still works and shows the rectangle between the clicks.
- **JoinCopy:** joins meshes that touch into one new mesh and keeps the originals, in one Undo step; `JoinDisjointMeshes=Yes` joins meshes that do not touch as well.
- **PlanarUnion:** now takes one-face planar surfaces as well as curves; overlapping planar surfaces merge into one exact planar face with the first surface's properties, as one Undo step.
- **SelConnected:** new command, also on the control-point right-click menu: adds the control points next to each selected one (along u and v on a surface), skipping hidden points.
- **NamedSelections:** saving under a name that is already used now asks Replace or Add instead of silently replacing the set; the new Rename option renames a set.
- **AddGuide and RemoveGuide (native host):** AddGuide draws endless straight guide lines through two picked points, in every view, until Enter; the Near and Int object snaps find them exactly, also where a guide crosses a curve. Guides are no objects: they are not selected, printed, exported or saved. RemoveGuide removes the ones you click, or `All`.
- **Ellipsoid:** `MarkFoci=Yes` in `FromFoci` adds a point object at each focus in the same Undo step, and `AroundCurve` puts the centre on a curve, with the first two axes square to the curve there.
- **New commands:** ShrinkWrap wraps surfaces, polysurfaces, meshes, point clouds and points in one closed all-quad mesh at a target edge length, with Offset, SmoothingIterations, InflateVerticesAndPoints and DeleteInput; QuadRemesh remeshes each closed surface, polysurface or mesh as an all-quad mesh on its surface at a TargetQuadCount or TargetEdgeLength (the dialog options and open objects are not implemented yet); CreateRegions replaces a polysurface by the exact closed solid regions its faces bound, with DeleteInput and OutputLayer.
- **FindText replace:** the new `Replace=` option sets a replacement text; the next search then replaces every match in the visible, unlocked texts, leaders and dimensions, as one Undo step, and selects what changed.
- **InsertPoint on edges:** points picked on mesh edges add vertices, and two points picked in a row on one face are joined by a new edge that splits it (two points on opposite sides of a quad leave two quads). The command keeps running until Enter, and its Undo option removes the last point.
- **Convert Output=Arcs:** curves convert to exact circular arcs (and lines where they are straight) within the tolerance, as one smooth-joined curve; a circle becomes four exact quarter arcs.
- **DimArea:** Type=Leader is now available, and area, length and volume texts use the current annotation style's text height instead of a fixed height of 1.
- **MeshBox:** now has Box's ways of drawing the base: Diagonal, Cube, 3Point, EdgeMidpoint, Vertical and Center. The face counts are the XCount, YCount and ZCount options (default 10) and are kept for the next run, instead of three questions after every height. A number typed at the first prompt sets all three counts, and 0 picks the construction plane origin. Enter at the height uses the width, and a negative height builds the box below the base.
- **MeshSphere:** now has Sphere's ways of placing the sphere: Diameter, Orientation, 2Point, 3Point, 4Point, Tangent, AroundCurve and FitPoints. A new Style option picks UV (VerticalFaces and AroundFaces), Quads (a cube split Subdivisions times, 0 to 6) or Triangles (an icosahedron split Subdivisions times, 0 to 5). Every vertex lies exactly on the sphere, and the style and counts are kept for the next run.
- **Surface and polysurface selection filters:** SelSrf, SelPolysrf, SelOpenSrf, SelClosedSrf, SelOpenPolysrf, SelClosedPolysrf and SelPlanarSrf now classify exact shapes by their real topology: a sphere is a closed surface, a planar surface an open one, and a multi-face solid a polysurface. SelTrimmedSrf and SelUntrimmedSrf skip exact faces whose trim state is not read yet.
- **EvaluateUVPt:** now works on exact surfaces and solids, reporting the (u, v) of the face nearest the picked point on its own surface.
- **SelClosedCrv / SelOpenCrv:** a periodic closed curve is now selected as closed.
- **SelLine:** a straight curve of degree 2 or more with up to four control points is now selected as a line (five or more are not).
- **LinearLight and RectangularLight (native host):** add a light along a line (its start and end) or over a rectangle (a corner, the length and the width, which can be typed). A rectangular light shines square to its rectangle, or with `Target` at a point you pick. In the Rendered display each lights the model as a point light at its middle. Each is one Undo step, saves and reopens, and shows its size in the Properties panel (#99).
- **New command SaveAsTemplate (native host):** saves the whole model as a template (`File > Save as Template...`), by name into the templates folder beside the preferences file or as any `.narwhal` file. The current model keeps its file and its unsaved mark; a name that is taken needs `Overwrite=Yes`. **New** takes a template: `New <name or file>` starts an Untitled model with its units, layers, views and objects. Plain `New` still starts empty (#100).
- **Text Size and Icon Size:** two new settings in the View menu size the interface's text and its icons apart, from 75% to 200% and on top of Interface Scale. Rows, bars and buttons make room for them, the choice applies at once and is kept for the next start. The model view does not change (#179).
- **InsertPoint and PatchSingleFace (native host):** InsertPoint adds a vertex to a mesh at a clicked or typed point on a face and splits the face around it; the shape, the area and the other vertices stay. PatchSingleFace closes a hole with three or four sides with one face; a larger hole is refused with a pointer to FillMeshHole.
- **Clipping plane Section Style:** the Properties panel's new **Section Style** row fills the cut where a clipping plane slices a solid: By Layer (no fill yet), None, Viewport (the object's colour) or a solid colour. The fill is the exact section of the solid, drawn only in the views the plane clips, with its boundary curves; it cannot be picked. Hatch pattern fills are not implemented yet and say so. The section style is saved with the object in .3dm and .narwhal.
- **Helix / Spiral:** the coil now starts at the picked radius point instead of always on the construction plane's X axis; a typed radius keeps its size and takes the pick's direction.
- **Purge:** per-table options typed on the line (for example `Purge Layers=No Groups=No`); empty groups are now purged too.
- **ViewCaptureToFile:** saves BMP, JPG and TIFF files as well as PNG, chosen by the file extension.
- **UnrollSrf:** new `KeepProperties` option; with Yes the flat result keeps the original's name, colour and other properties, not only its layer.
- **Picture:** new `1to1` option; one picked corner places the image at its true size from the resolution (DPI) saved in the PNG or JPEG file (72 DPI when the file has none).
- **UnrollSrf:** a second step now takes curves and points lying on the surface and carries them exactly onto the flat result (any curve on a plane; rings and rulings on a cylinder or cone; text dots not implemented yet), and Explode=No keeps faces joined where they were joined, as one flat polysurface.
- **Block** and **ExplodeBlock** now run in the app: Block turns the selected objects into one instance of a new named block (base point, then name; one Undo step; reusing a name says redefinition is not implemented yet). ExplodeBlock breaks instances down to their objects, nested blocks included, with AllBlocks and GroupOutput.
- **DimAngle:** a curve that is not a straight line is refused by name instead of being measured as its chord, and two lines that do not lie in one plane are refused as skew.
- **Pipe:** on a closed rail it asks for one radius and goes straight to the radius stations, instead of asking for a start and an end radius.
- **Divide:** Length and EqualChordLength measure from the end of the curve you clicked nearest; DeleteRemainder then drops the short piece at the other end.
- **Ellipsoid:** the Diameter, Corner, FromFoci and Vertical options now work, each making an exact NURBS ellipsoid.
- **BoundingBox:** Output=None reports the box's size at the command line and adds nothing.
- **AreaCentroid / VolumeCentroid:** meshes are measured too (a closed mesh for VolumeCentroid) instead of being refused.
- **ArrayLinear:** with Preview=Yes (the default) the copies now follow the cursor at "Second reference point".
- **SelLast:** now selects what Paste, Import and every other command last created, not only drawing commands; objects brought back by Undo or Open do not count.
- **SelLayer:** accepts sublayer paths such as `Parent::Child` and `Parent::*`; a plain name still matches the layer's own name.
- **ProjectToCPlane:** block instances are now projected: the insertion point moves onto the construction plane and the instance moves with it. Surfaces and polysurfaces are still refused by name with the reason.
- **ShowSelected:** while it asks for objects, only the hidden objects are drawn, so they can be clicked; Esc restores the normal display.
- **UnlockSelected:** locked objects can now be clicked at its prompt.
- **HideSwap:** objects on layers that are turned off are no longer hidden.
- **ExtrudeSrfAlongCrv:** the extrusion starts from the end of the path nearer where it was clicked.
- **ExtractWireframe:** now also extracts the isocurves of curved surfaces as exact curves (a sphere gives its equator and a meridian as true arcs, not polylines), takes meshes (each mesh edge becomes a line) and has a `GroupOutput` option that puts the results in one new group.
- **SrfSeam:** new options U, V and Both choose which seam moves; on a torus, U or V now moves only that seam. A direction the surface is not closed in is refused by name.
- **Boolean2Objects:** the result shown is now previewed as the edges of its exact Boolean while you cycle through the results; nothing changes until you accept.
- **New commands:** ThicknessAnalysis false-colours closed solids by their wall thickness, measured on the exact solid (red at `MinDistance` or less, white beyond `MaxDistance`, with a report of the share of each; display only) and ThicknessAnalysisOff turns it off; SphereTangentToThreeSurfaces makes an exact spherical surface of a given radius tangent to three surfaces picked near the tangency points, and says so when no such sphere exists.
- **New commands:** SplitRefitSurface splits a surface along a curve into two untrimmed surfaces with matching edges -- exact along one of the surface's isocurves, with the measured deviation reported (other curves, which need an approximate refit, say they are not implemented yet); FixedLengthCrvEdit drags points on a curve while keeping its length, stored as one Undo step when you press Enter; Splop places objects at a point on a surface, turned to the surface there and sized by a reference sphere and a sphere on the surface (Copy, Flip; bending the objects along the surface is not implemented yet).
- **SetDisplayMode:** new mode `Monochrome`: shaded in one light grey, with the edges and curves in the theme's line colour (black in the light theme), whatever colours the objects have. The selection keeps its colour. It is in the viewport title menu, the Display panel and the toolbar; also for single objects with SetObjectDisplayMode. The Wireframe, Shaded, Ghosted and Monochrome toolbar buttons now set their mode; they set nothing before.
- **Gumball, extruding a face:** with one planar face of a closed solid picked, Ctrl-drag extrudes it: a move arrow (or the extrude dot, without Ctrl) along the arrow, a Move-2D handle along the drag, a scale handle along the face's own normal. Outward adds to the solid, inward cuts it; it stays one airtight object with its name, layer and recipe, in one Undo step. Curved faces, several faces and open polysurfaces are refused by name.
- **Layout and Layouts:** layout pages are part of the document: Layout adds one with a name and a size, and Layouts lists, renames, moves, copies and deletes them. They are saved in the .3dm file, and saving a file that has layout pages no longer changes them (#1779, #1780).
- **BoxEdit:** resize, move and turn the selected objects by the box around them: SizeX, SizeY, SizeZ, Position, Rotation, Uniform and Copy, applied exactly as one step, under Transform > Scale.
- **OffsetMultiple:** one click sets the side for every curve: open curves offset toward the click, closed curves go inside when the click is inside one, and islands go the opposite way. New Corner, Loose and OffsetCount options; the offsets stay exact.
- **RemapCPlane:** Copy=Yes copies keep the colour and name of their originals.
- **CopyHole:** the prompt no longer offers FromLastPoint, UseLastDistance and UseLastDirection, which are not implemented yet.
- **CreateSolid:** now accepts ordinary NURBS surfaces and polysurfaces, rebuilt exactly (never faceted); faces that cannot be rebuilt exactly are refused with the reason.
- **InsertControlPoint:** now defaults to `ChangeShape=Yes`: the new control point goes where you pick and the curve changes shape, and surfaces take a new row without setting an option first. `ChangeShape=No` still keeps the shape.
- **PushPull:** a typed distance now goes toward the side of the face the cursor is on; `-PushPull` still uses the outward normal.
- **Silhouette:** works in perspective views too, giving exact outline curves from the eye point (a sphere gives one exact circle, cylinders and cones their tangent lines). A torus in perspective is refused by name.
- **Flow:** curves and untrimmed surfaces now deform along a curved base or target curve (Rigid=No), refitted as smooth NURBS within the model tolerance and reporting the largest deviation measured; a result that cannot be fitted is refused by name. Solids along a curved curve still need Rigid=Yes.
- **New commands:** MeshPatch makes a mesh from curves and points -- the input vertices kept exactly, the largest closed curve as its boundary, closed inner curves you pick next as holes, other curves kept as mesh edges (StartingSurface and TrimBack=No are not implemented yet); MoveUntrimmedFace and MoveUntrimmedEdge move a face or an edge of a polysurface by two points with the planar faces around it adjusted exactly, as one Undo step, with a Copy option (stretching curved faces is not implemented yet).
- **MPlane:** the construction plane of the active viewport follows an object: moving, turning, scaling or mirroring the object takes the plane along in the same Undo step, and saved files keep it. UseObjectPlane takes the object's own plane, with Automatic=No the plane waits for `MPlane Refresh`, and `MPlane Detach` returns to the fixed plane. Vertical, ZAxis, Attach, Modify and Show are listed and refused by name. Under View > Construction Plane and Grid (Mobile CPlane).
- **EditPtOn** shows the edit points of the selected curves: points on the curve that are picked, dragged and moved like control points. Moving some of them solves for the control points, so the others stay in place; degree, knots and weights are kept. PointsOn switches a curve back to its control points.
- **PtOffSelected** turns off the points of the selected objects, and of objects with a selected point; other objects keep theirs.
- **RefitTrim:** a `Degree` below the surface's own degree is now refused by name, saying the surface's degree, instead of being silently raised.
- **MatchAnnotation:** its select prompts only take texts, leaders and dimensions; other objects cannot be picked while it runs.
- Delete or Backspace with a curve control point selected now removes only that point and rebuilds the curve, as one Undo step; it no longer deletes the whole curve. Surface and mesh points are refused by name.
- **Select mesh faces by value:** SelMeshFacesByArea, SelMeshFacesByAspectRatio, SelMeshFacesByDraftAngle and SelMeshFacesByEdgeLength sub-select the mesh faces the matching ExtractMeshFacesBy commands would take, under Edit > Select; nothing is changed.
- **New selection commands:** SelU, SelV and SelUV add the rows of control points in the u, v or both directions through the selected control points; SelDimOrdinate selects ordinate dimensions and SelDimCentermark centermark objects.
- **SplitKink:** the pieces keep the original curve's layer, colour, name and user text.
- **ScaleTextHeight:** now scales each text's model space scale (text and arrowheads are drawn larger) and keeps its text height property, as the reference help describes.
- **PointGrid:** makes one point cloud object instead of separate points.
- **OneView:** a bare `OneView` shows its options on the command prompt (Enabled, Angle, UpdateCPlane, ReturnCPlaneToTop, ViewLabel, MaximizePerspective); Enter applies them, Esc changes nothing.
- **PrintDisplay:** `Color=Print` (the default) draws objects in their print colours while print display is on; `Color=Display` keeps the normal colours.
- **Fix:** the Properties panel scrolls. When an object has more rows than fit (for example a clipping plane or a long details list), the mouse wheel over the panel scrolls it and a scrollbar appears. A new selection starts back at the top.
- **Fix:** messages from openNURBS (audit, named views, failed reads and writes) no longer come out as random characters now and then.
- **FitCurveToSurface:** adjusts curves so that they lie on a surface (trimmed or not) within Tolerance, degree kept, and reports the largest measured deviation. Deformation=Free pulls a curve to the nearest points of the surface (control points are added where it needs them), Deformation=Rigid only moves and turns it. A curve that cannot meet the tolerance or reaches past the border of the surface is named and nothing changes. Under Curve > Modify.
- **ExtrudeSrfToBoundary (native host):** extrudes a surface until it meets a boundary surface, which trims it exactly: a square up to a sloped plane gives an airtight solid of six planes. `Solid=No` keeps only the walls and `DeleteInput=Yes` removes the surface. A boundary that does not cover the whole extrusion, cuts the surface itself or folds back over it is refused by name.
- **ExtrudeSrf ToBoundary (native host):** pick a surface instead of a distance and it ends the extrusion, trimmed exactly. `Solid`, `DeleteInput` and a picked `Direction` apply; `BothSides`, and a boundary that does not cover the whole extrusion, are refused by name.
- **Fix:** every command runs when typed with the `_` or `-` prefix (`_TruncatedCone` was "Unknown command").
- **Make2D:** new options `ObjectProperties=FromInputObjects|ByOutputLayers|MaintainSourceLayers`, `SceneSilhouette` (outlines on a heavier `Make2D::Silhouettes` layer) and `GroupOutput` (one group per source object). `ClippingPlaneIntersections`, `ViewportRectangle` and `RegisterWithPrevious` are listed and say "not implemented yet"; perspective views are still refused.
- **Make2D:** new `View` option draws from a standard view (Top, Bottom, Front, Back, Left, Right) instead of the active one, and `LayerName` sets the parent layer of the drawing (default `Make2D`). Perspective and named views say "not implemented yet".
- **AddNextU, AddNextV, AddPrevU, AddPrevV:** add the neighbouring control point of each selected point, in the u or v direction, to the control point selection (Edit > Control Points).
- **New commands:** DimVolume (the exact volume of a closed surface, polysurface or solid as a leader or text; open or faceted objects are refused), HatchBase (moves the pattern base point of the selected hatches; saved in the file), UnweldVertex (each face round a picked mesh vertex gets its own copy; ModifyNormals) and ContinueInterpCrv (continues an open degree 3 curve through picked points with an exact interpolated part joined tangent at the end; Close and EndTangent are not implemented yet).
- **DimVolume and ContinueInterpCrv, more input:** DimVolume now measures closed meshes (the mesh's exact volume) and closed extrusions; SubD is refused by name. ContinueInterpCrv gains Close (a periodic curve through the old curve's knot points and the new points; the old part is re-fitted, not kept exactly) and EndTangent (pick a direction for the end), and continues rational curves and degree 1 or odd-degree curves exactly; even-degree curves are refused by name.
- **SoftTransform:** while it is on, moving mesh vertices or control points takes the points around them along, fading to nothing at a radius (`Enable`, `Radius`, `Shape=Smooth|Linear|Sphere|Sharp`). PointsOn now shows the vertices of meshes, and they can be dragged or moved with the Gumball, Move, Rotate and Scale in one Undo step. The corners of exact solids and the points of cages take nothing along. Under Transform > Deform.
- **ExtractLineTypeSegments:** the dashes of a curve's linetype become separate exact curves (dots become points), each an exact piece of the original curve; pattern lengths follow the linetype's units (millimetres, or model units for model-distance linetypes) and the linetype scales. Options DeleteInput, GroupOutput and OutputLayer; one Undo step. Under Curve > Derive and Extract.
- **Maelstrom (native host):** twists objects around an axis in one Undo step: by the full angle inside a first radius, less and less up to a second radius, and not at all beyond it. Points, mesh vertices and what lies inside the first radius move exactly; other curves and untrimmed surfaces follow within the model tolerance and say how far they are off (or keep their control-point structure with PreserveStructure=Yes). Solids, polysurfaces and trimmed surfaces turn as they are with Rigid=Yes (#1884).
- **ImportAnnotationStyles:** copies the annotation styles of a .3dm file into the document with all their settings; Overwrite says whether a style of the same name is replaced (#1785).
- **GradientView:** toggle a two-colour gradient background in every viewport that shows the application background (not Rendered, Pen or Artistic), from the View menu; `Top=` and `Bottom=` set the colours, and the choice is kept with the application settings (#1868).
- **CSec:** makes cross-section curves through profile curves: select the profiles in order, then pick the start and end of each section line. Each section is one cubic through the exact crossings, closed unless they lie on a straight line; a line that misses a profile adds nothing and says which one. Also under Curve > Derive and Extract (#1869).
- **RepairMesh (native host):** checks one mesh step by step for degenerate faces, duplicate faces, unwelded edges, non-manifold edges and naked edges, and repairs only what you accept. No vertex is moved. One Undo step.
- **Clipping plane Objects Clipped and Views Clipped:** the Properties panel now has an **Objects Clipped** row (All, Include Selected or Exclude Selected, with lists of objects and layers: "Add objects" picks them on the command line) and a **Views Clipped** row that turns the plane on or off in each viewport, plus **Reset Views**. Objects left out by the lists stay whole in the clipped views. With custom depth on, the plane shows a dotted depth line and a depth point you can drag to change the depth. Each edit is one Undo step, and the lists are saved in .3dm and .narwhal.
- **Clipping plane Label:** a named clipping plane can show its name in the viewports: the Properties panel's new **Label** row picks None, Dot or Text. The choice is one Undo step and is saved with the plane in .3dm and .narwhal.
- **TextMask (native host):** a mask behind the text of the selected texts, leaders and dimensions, in the view's background or a solid colour, with a margin; Enter toggles it. It hides what lies behind the text, is saved in both file formats, and is under Drafting (#1839).
- New app icon and logo: the final narwhal N icon with a yellow tusk on a teal blueprint tile, used for the app, window, desktop and Windows icons and the README.
- **Exit:** closing the window while a file is still opening, or while an exact operation, Library insert or AI request is running, now cancels that work and exits within a couple of seconds instead of waiting for it. A Save in progress still finishes first, and nothing that finishes after you close is applied to the document.
- **CurvatureCircle:** picking a surface now shows its curvature (principal, Gaussian and mean) at the picked point instead of being refused; `MarkCurvature=Yes` carries over.
- **Rotate / Rotate3D:** `UseLastCenter` and `UseLastAxis` now reuse the centre or axis of the previous rotation.
- **CrvDeviation:** draws its deviation marks (minimum in green, maximum in red, the overlap ends) joined by indicator lines until Enter, and reports the overlap ends on both curves.
- **Untrim:** the option is now `AllSimilar`; with `AllSimilar=Yes` a picked hole edge removes every hole of the surface (a polysurface face says it is not available yet).
- **TweenCurves:** the tween curves are previewed at the accept step, and clicking an end of either curve flips the direction (the preview follows each click).
- **Tube:** `Diameter` works: both wall sizes are typed as diameters (`Radius` switches back).
- **ExtrudeCrvToPoint / ExtrudeCrvTapered:** `SplitAtTangents` is listed and says it is not available yet, instead of being an unknown option.
- **Tube:** `BothSides=Yes` draws the tube both ways from its base, twice as long, and `WallThickness` at the second wall sets that wall from the first radius minus the thickness.
- **UntrimBorder:** preselected surfaces all lose their outer trim at once, their holes kept, in one Undo step.
- **SelMesh:** SelMesh, SelOpenMesh and SelClosedMesh no longer select SubD objects; SelSubD and its open/closed variants still do.
- **New commands:** EMap shades surfaces and polysurfaces with a reflected built-in environment to judge their smoothness (display only) and EMapOff turns it off; PlaceHole cuts holes shaped by a closed planar curve into a planar face of a solid, to a depth or through and turned by an angle, in one Undo step; AlignMeshVertices is another name of AlignVertices, which gains `NakedEdgesOnly` to align only the vertices on naked edges.
- **Torus, Tube:** the base circle can come from `2Point`, `3Point`, `Vertical`, `AroundCurve`, `Tangent` or `FitPoints`; for a Torus it is the middle line of the ring, for a Tube the first of its two walls. Tube takes its sizes as diameters with `Diameter`. With `DirectionConstraint=None` a Tube leans to the end you pick, and a Torus tilts so that its ring runs through the point picked for its radius.
- **Torus, Tube, TruncatedCone:** Torus takes its sizes as diameters with `Diameter`; Tube has `BothSides`, which runs the height both ways from the base. TruncatedCone has the options of Cone: `Diameter`, `Circumference` and `Area` for both sizes, a base from `2Point`, `3Point`, `Vertical`, `AroundCurve`, `Tangent` or `FitPoints`, `DirectionConstraint` and `ProjectOsnap`. The height of a Tube or TruncatedCone can now be picked in the viewport along its axis.
- **Sphere, Cone, Cylinder:** `Tangent` takes the circle touching two or three picked curves (the sphere's great circle, or the base of the cone or cylinder). Cone and Cylinder have `DirectionConstraint`: `Vertical` keeps the end above the base, `None` lets the solid lean to the point you pick. `ProjectOsnap` switches that setting without leaving the command.
- **Drape:** lay one smooth degree-3 surface over the visible, unlocked surfaces, solids and meshes inside a rectangle in a parallel view, under Surface > Create Directly or from Curves. It passes through the points where rays along the view direction first meet the objects, and the measured deviation between them is reported. Its control points are Spacing apart, or with AutoSpacing=No there are U by V of them (#1770).
- **Sweep1 and Sweep2:** `Point` ends the surface exactly in a point at the end of the rail (a circle along a straight line becomes a cone). `ChainEdges` takes several connected surface edges as one rail: a click takes the edge and those that go on from it smoothly (`ChainContinuity`, `Direction`), Enter ends the rail. On Sweep1, `ClosedSweep` goes on from the last cross-section to the first round a closed rail (two to 32 cross-sections). Sweep2 `ClosedSweep` is not implemented yet.
- **Viewport controls:** every pane's top-right shows a magnifier that zooms the pane to its objects and a PERSP/ORTHO chip that toggles the pane's projection (its chevron opens a small pane menu: projection, standard views, Zoom Extents/Selected, Grid); the viewport title menu's Set View submenu now switches its pane between Top, Front, Right, Perspective and the other standard views. The axis gizmo stays in perspective panes by default, with an opt-in Options setting ("Axis gizmo in parallel views too") to show it in orthogonal panes as well; a gizmo click never changes a pane's projection.
- **BooleanSplit:** when the same solids are both split and cutting, the part they share is made once instead of twice.
- **BooleanSplit:** the cutting objects can now be the same objects picked to split; the pick is no longer refused. Other commands (for example Sweep1 rail and cross-sections) still refuse an earlier pick.
- **InsertKnot:** type a parameter value to put a knot exactly there; `Undo` takes back the last knot and keeps the command running.
- **MergeCrv:** merges any number of curves connected end to end. New `Tolerance` (ends up to that far apart merge) and `Roundness` options; `Roundness=0` joins corners as they are (rounding a corner is not implemented yet).
- **SetPt:** remembers its options, so running it again offers the last settings.
- **ArrayCrv:** the distance prompt now offers `Items`, which goes back to typing the number of items.
- **SimplifyCrv:** where a line meets an arc, or two arcs meet, at a very small kink, the arc is adjusted so the join is exactly tangent, staying within the tolerance.
- **RoundHole:** `Direction=Pick` works: pick a base point and a second point, and the holes are drilled along that direction.
- **Connect:** now the curve command: pick two curves near their ends and they are extended along their end directions (or a straight end trimmed back) until they meet, every piece staying exact. `Join=Yes` makes one curve. `ExtendArcsBy=Arc`, `ExtendOtherCurvesBy=Smooth`, `SubCrv` and trimming a curved end back say they are not implemented yet. Surfaces are connected with ConnectSrf.
- **PointsOn:** with nothing selected it asks for the objects instead of doing nothing.
- **ExtractSubCrv:** new `Copy` option (`Copy=No` takes the part out of the curve, leaving its remaining pieces). `Join=Yes` and `OutputLayer=Current` are listed but not implemented yet.
- **OrientOnSrf:** with `Copy=Yes` it keeps asking for target points until Enter, one copy per point, all undone in one step. New `Scale` (`Prompt`, `Uniform`, `XYZ`) and `Rotation` (`Prompt`, `Angle` about the surface normal at the target) options; `OnSurface`, `Rigid`, `ConstrainNormal` and `IP` say they are not implemented yet.
- **MakePeriodic:** `Smooth=Yes` smooths kinks, so a closed curve with a sharp seam can be made periodic (its control points stay, the curve moves off them); `Smooth=No` keeps the shape exactly as before.
- **ExtrudeCrv:** `SplitAtTangents=Yes` now works (it was accepted and ignored): every joint of the curve becomes a joined edge between two walls, so a line gives a plane and an arc a cylinder. An arc or ellipse on its own keeps one wall.
- **HBar:** the handlebar editor. Pick a place on a curve or an untrimmed surface, then drag the place or the ends of its tangent (two bars on a surface); `Undo` takes back the last move and Enter ends with one Undo step. Degree, knots and weights stay, closed curves stay closed and smooth joints stay smooth. Under Curve > Modify.
- **EndBulge:** on a surface, after the place near the edge you can pick the start and end of an area along the edge (Enter edits the whole edge); the change tapers off to nothing at each end of the area.
- **RebuildUV:** `ReTrim=Yes` now works on trimmed surfaces, including single trimmed faces that came in as exact solids: the rebuilt surface keeps its outer boundary and its holes.
- **Heightfield:** `Output=Interpolate` makes a surface that passes through every sample, and `VertexColors=Yes` (with `Output=Mesh`) colours each mesh vertex from the image.
- **RevolvedHole:** `Flip` turns the hole the other way along its axis, so the other side of the profile goes into the solid.
- **SelRectangular:** `SelectThroughObjects=No` leaves out objects hidden behind others in a shaded view.
- **ReplaceEdge:** `KeepTrimObjects=No` deletes the picked replacement curve in the same Undo step.
- **RebuildUV:** takes `Type=Normal` (other types say they are not available yet) and `ReTrim=No`, which rebuilds a trimmed surface whole without its trims.
- **ExtrudeMesh:** `Basis=WCS|UVN` with `Direction=Free|X|Y|Z|V|N` (N moves each vertex along its normal), `SetBasePoint`, and a distance picked in the viewport or typed as a point.
- **Heightfield:** `Output=Mesh` makes a quad mesh with its vertices at the samples; a surface takes at most 10000 samples and reports its sample count.
- **LayerBook:** every layer is a page now, counted from 1 from the top of the Layers panel; type a layer number to jump to it (negative numbers count from the last layer), and header layers (names ending in `>`) are skipped. New `Stop` option: quits on the current layer, and the next LayerBook continues from it. `Advanced` is listed but not implemented yet.
- **TCone:** now runs TruncatedCone, with its prompts and options; the TCone name still works.
- **TextObject:** the outputs carry the text, font, height, italic and bold as user text. New options `Rotation`, `Horizontal` (Left/Center/Right) and `Vertical` (Bottom/Middle/Top) alignment, `GroupOutput` and `GroupGlyphOutput`. `Bold` and `Italic` are listed; `Yes` is not implemented yet (choose a bold or italic font file with `Font`).
- **PrintDisplay:** the width factor is now called `Scale` (`Thickness` still works). New options `Color=Display`, `Viewport=Model` and `Scope=Document`; `Color=Print`, `Viewport=Layout`, `Scope=Global` and `DetailBorder` are refused as not implemented yet.
- **Make2D:** `Layout=ThirdAngle` and `Layout=FirstAngle` make four-view drawings from World Top, Front and Right (or Left), in the US or European layout; the fourth view is the active view when it is a parallel one (a perspective fourth view is not implemented yet).
- **HatchScale:** the document hatch scale and its Enable hatch scaling switch are now saved in the .3dm annotation settings, where other programs that read 3dm files see them. Files saved by the earlier build keep their setting and are moved to the new place on the next save.
- **ExtrudeMesh:** with nothing selected, pick mesh faces or boundary edges to extrude (`EdgeLoop` picks a whole boundary loop), then type the distance. Faces move out with walls joining them to the rest of the mesh; edges grow outward. A selected mesh still extrudes whole.
- **SetSurfaceTangent:** pick the surface edge, then a base point and a direction point (typed `Edge=` and `Direction=` still work).
- **Heightfield:** choose the image file, then pick the two corners on the construction plane (the rectangle keeps the image's proportions) or type a length. Typed corners still work.
- **SelBoundary:** `SelectionMode=InvertWindow` and `InvertCrossing` select what lies outside the boundary; `Precise=Yes` tests the exact boundary, `Precise=No` allows about half a pixel round it.
- **RemoveKnot:** on surfaces, `Direction=Both` takes the nearest knot line in either direction and `Toggle` swaps U and V; `Undo` puts back the last knot removed without leaving the command.
- **Lasso:** `Undo` removes the last lasso point.
- **SelFence:** `Curve` uses an existing curve as the fence.
- **ReplaceEdge:** the prompt is now "Select surface edges to delete"; `Mode=ReplaceWithLine` replaces the picked edge with the straight line between its ends (`SelectCurve` still picks a curve; `ExtendSideEdges` is not implemented yet).
- **Inset:** the distance can be picked as two points as well as typed.
- **MeshIntersect:** prompts "Select the objects."; `CoplanarFaces=Polylines` adds the outlines of regions where meshes lie on each other and `CoplanarFaces=Meshes` adds those regions as a mesh (`Drop`, the default, leaves them out); `Tolerance=Auto|Literal`.
- **RebuildUV:** rebuilds to degree 3 by default, as documented; `CurrentLayer=Yes` puts a kept-input copy on the current layer.
- **RevolvedHole:** pick the base point on the profile curve and the axis is taken from the curve's two ends, as in the reference (no axis pick); the hole stays exact. Picking the base point off the curve still asks for the axis.
- **EndBulge:** `PreserveOtherEnd=None|Position|Tangency|Curvature` keeps that continuity at the other end, raising a single-span curve's degree exactly when it needs more control points.
- **PointCloud:** takes meshes too (every vertex exactly, with its vertex colours); UsePointColors keeps the input points' and meshes' colours; with one point cloud selected first, Add puts more points into it and Remove takes picked points out (Output=Points or PointCloud). The DeleteInput option is gone: the inputs stay.
- **FoldFace:** now asks for the start and end of a folding axis on the face and the rotation angles of faces A and B (Symmetrical: one angle); the face splits along the axis and both halves turn exactly, the solid stays closed. An axis along an edge folds the whole face. The Copy option is gone.
- **SelectionFilter:** new SubDs, PointClouds, Hatches and Others types; point clouds no longer pass the Points filter and hatches no longer pass Annotations. ControlPoints and SubObjects say they are not implemented yet.
- **ReducePointCloud:** remove a number (or a Percent) of points, picked at random, from one point cloud; every kept point stays exactly as it was, with its colour and normal, in one Undo step. Under Curve > Points and Basic Curves.
- **ZoomTarget:** pick a view centre and a window corner; the centre becomes the target and the window fills the view (also Zoom Target). Under View > Camera and Viewports.
- **RefitTrim:** now refits the surface so the picked trimmed edge, which must cross the full U or V range, becomes an untrimmed edge (an exact B-spline, never facets), and reports the max deviation from the original edge; `Degree` sets the degree in the fitting direction (never below the surface's own). The old trim re-projection is gone. Surfaces with holes or other trims, faces of polysurfaces, CreateBeziers, DeleteInput=No, ShowGrips and EditKnots are refused or reported as not implemented yet.
- **VariableFilletSrf, VariableChamferSrf and VariableOffsetSrf handles:** after picking the surfaces, handles appear with a live preview; pick, drag or type each value, AddHandle / CopyHandle / RemoveHandle / SetAll / LinkHandles (and Flip for the offset), then Enter builds the exact result. Handles added along a fillet edge set the radius exactly there. FromTwoPoints (two picked points give the value) and FromCurve (the exact curvature radius of a curve at the picked place) set a handle; the options are named Radius and ChamferDistance (Radii= / Distances= still work). VariableOffsetSrf: AddHandle / CopyHandle place handles inside the surface, which passes exactly through each one; Tolerance is checked on the result, and Solid=Yes closes it into an airtight solid with exact side faces. InfinitePlane and SideTangency are refused by name (not implemented yet).
- **Patch options:** SamplePointSpacing (samples every given distance along each curve, at least 8 per curve, count reported) and PreserveEdges (holds the starting surface's boundary in place); StartingSurfacePull is refused by name. The result stays one exact NURBS surface.
- **FlowAlongSrf (native host):** carries objects from beside a base surface to the same places beside a target surface, each surface picked near the corners that belong together, in one Undo step. Between two flat, evenly parametrised surfaces the flow is exact for every kind of object. Otherwise points and mesh vertices go exactly to their places, curves and untrimmed surfaces are fitted within the model tolerance (or keep their structure) and say how far they are off, and solids move as they are with Rigid=Yes. Options: Copy, Rigid, PreserveStructure. Under Transform > Deform.
- **AutoAlignCPlane:** with `Enabled=Yes` the construction plane goes to the selected planar curve, surface or solid face by itself, and back when nothing planar is selected. `Mode` turns its axes with the object, the world or the view. Under View > Construction Plane and Grid.
- **SoftMove (native host):** moves a place on a curve or an untrimmed surface and lets the control points within Radius follow, the less the farther they are (Falloff=Smooth or Linear), in one Undo step. Degree, knots and weights stay. Copy=Yes leaves the original. Trimmed surfaces, polysurfaces and solids are refused by name. Under Transform > Deform (#1826).
- **DrapePt:** lay a grid of points over the visible surfaces, solids and meshes inside a rectangle in a parallel view, under Curve > Points and Basic Curves. Each point is the exact first hit of a ray along the view direction; the points are Spacing apart, or with AutoSpacing=No there are U by V of them (#1771).
- **ClippingPlane options:** `3Point`, `EdgeMidpoint`, `Vertical` and `Center` draw the clipping plane's rectangle as the Rectangle command's options do (see below for `AroundCurve` and `CustomDepth`). Pictures are now clipped too.
- **ClippingPlane AroundCurve and CustomDepth:** `AroundCurve` stands the clipping plane perpendicular to a picked curve, centred on it; `CustomDepth` / `Depth=` keep only a slab of that thickness behind the plane visible. The depth is saved with the plane in .3dm and .narwhal.
- **Clipping plane properties:** a selected clipping plane's Properties rows show Custom Depth and Depth, and clicking Flip Direction or Custom Depth flips the clipped side or turns custom depth on or off (one Undo step).
- **RemovePerFaceColors:** removes the face colours stored in solids, surfaces, SubDs and meshes, for example from an imported .3dm file; they keep their object colour and everything else.
- **Stitch (native host):** merges naked mesh vertices within Tolerance (default the document tolerance) across the selected meshes, joining meshes that meet into one mesh; reports the merged count and the naked edges that remain, as one Undo step (#1746).
- **PushPull:** moves planar faces of a closed solid along their normals by a typed or clicked distance; the faces around them extend or trim exactly and the solid stays closed (DeleteInput; BothSides, curved faces and curved slanted neighbours are not implemented yet).
- **SetObjectDisplayMode (native host):** the selected objects draw in a display mode of their own, in the active viewport or in all, whatever mode the viewport is in; UseViewport takes it back. The mode is saved with the file, and picking and snapping follow it (#1757).
- **New command MergeFaces:** connected mesh faces that lie in one plane become fewer faces of the same shape, for whole meshes or for the faces you click, under Mesh > Mesh Edit (#1790).
- **SelSolid, SelAnnotation, SelNonPlanarSrf and SelKinked:** select every closed solid (closed surfaces, polysurfaces and meshes), every text, dimension, leader and dot, the surfaces that are not flat within a tolerance, or the curves with a kink sharper than an angle tolerance; under Edit > Select (#1831, #1832, #1833, #1855).
- **ZoomWindow:** zoom the view to a rectangle picked in it; under View > Camera and Viewports (#1821).
- **CurvatureCircle and ShowKnots:** CurvatureCircle reports the radius of curvature at a picked point on a curve, from the exact curve; `MarkCurvature=Yes` adds the point and the exact curvature circle as one Undo step, and where the radius is infinite (a straight part) it reports that and marks only the point. ShowKnots shows a marker at every knot of the selected curves, re-made whenever they change; `Off` hides them. Both are under Analyze > Inspect; surfaces are not implemented yet and say so (#1849, #1850).
- **MatchAnnotation:** gives the selected texts, leaders and dimensions the annotation style and text height of another annotation, in one Undo step; their points and text stay, and other objects are skipped and counted. Under Drafting (#1862).
- **CameraLens:** sets the lens length in mm of the active perspective view; parallel views are refused. Under View > Camera and Viewports (#1825).
- **EdgeContinuity (native host):** how two faces meet along an edge they share, or along two naked edges beside each other: the largest distance, angle and difference in curvature, measured on the exact surfaces, and the class reached (G0, G1, G2) with the tolerances used. The command line tells them and a marker shows the worst place of each edge, until Enter or Esc. Nothing in the document changes (#1560).
- **New commands:** SelSubD, SelOpenSubD and SelClosedSubD select all, open or closed SubD objects; WalkAbout walks through the model with the arrow keys in a perspective viewport at a constant eye height.
- **ShortPath (native host):** the shortest curve on a surface between two points: select a surface, polysurface or solid, then pick the start and the end. The path may cross a seam or a pole; one that would leave the face or cross a hole is refused. Fitted within tolerance, with the length and the largest deviation reported; an exact line on a plane. Under Curve > Derive and Extract (#91).
- **Purge:** takes a type, so only that is purged: `Purge Groups`, `Annotation Styles`, `Bitmaps`, `Block Definitions`, `Hatch Patterns`, `Layers`, `Linetypes` or `Materials`, each as one Undo step that says how many went. Anything in use stays. `Textures` and `Environments` are refused by name, because the document has no such table. `Purge` alone works as before (#67).
- **SetUserText and GetUserText:** text set with `AttachTo=Object` is now saved with the geometry in `.narwhal` and `.3dm` files (it was lost on reopening), and stays on the object when it is moved, copied or edited. GetUserText takes `AttachTo=Object` too, to read it (#68, #199).
- **CPlane, more options:** `Surface` has `IgnoreTrims=Yes`, which takes the closest point on the whole surface, also outside its trims. `All=Yes` now works with every option and changes all viewports in one Undo step: Elevation moves each plane along its own normal, Rotate turns them about the same axis, View makes each parallel to its own view, the other options give every viewport the same plane, and Undo and Redo walk the last construction plane change of any viewport.
- **SelBrush, SelClippingPlaneInViewport:** SelBrush selects what a brush touches while you drag it over objects (`Width` in pixels; a click takes what lies under the brush). SelClippingPlaneInViewport selects the clipping planes that are on and clip the active viewport.

## Unreleased

- **Mesh edge sub-objects:** Ctrl+Shift click or a Ctrl+Shift window picks individual mesh edges, drawn in the sub-object highlight; no Undo step.
- **SelMeshEdges:** sub-select mesh edges by break angle (`GreaterThan`, `LessThan`), unwelded seams or naked edges, under Edit > Select.
- **SelEdgeLoop:** pick mesh edges to sub-select the loop each runs in, straight through vertices with four edges and stopping at naked or non-manifold edges; Enter accepts. No Undo step.

## Unreleased

- **New commands:** SelMeshPart selects the mesh faces connected to a picked face up to naked or unwelded edges; SelControlPointRegion selects every control point between the selected or picked limits; PointCloudContour makes planar contour polylines through points and point clouds; RibbonOffset offsets a closed curve and makes an exact ruled surface between the curve and its offset.

## Unreleased

- **DraftAnglePoint (native host):** places a point where a surface reaches a given draft angle to the pull direction (the CPlane Z axis unless `PullDirection` is typed), solved on the exact surface near the pick. `Edge=Yes` is refused as not implemented yet.
- **RemoveAllNakedMicroEdges (native host):** removes naked edges shorter than the absolute tolerance from surfaces and polysurfaces in one Undo step; all other edges stay exactly as they are, and an object with nothing to remove is left unchanged.
- **New commands:** Fullscreen fills the screen with the viewports (Esc returns); DragCopy leaves a copy behind while dragging objects with the Gumball, in the same Undo step as the drag; Balloon adds a numbered balloon leader, numbered in turn through the document.
- **Radius and Diameter:** `SubCrv` measures only a part of a curve: choose the curve, then the start and the end of the part. The curve itself stays as it is. On a closed curve the part follows the curve's own direction.
- **BlendCrv:** blends now also start at surface edges and at parts of curves (#44). `Edges` picks a surface edge: the blend leaves it square to the edge and follows the surface in tangent and curvature; typing it again goes back to curves. `SubCrv` picks a curve and the start and end of a part of it, and the blend goes on from that end; the curve is not changed. `ShowCurvature` turns the curvature graph of the result on. An edge shared by two faces, a seam, and G3 or G4 at an edge are refused by name.

## Unreleased

- **Offset:** `SubCrv` works. Pick a curve, then the start and end of the part you want, and only that part is offset, exactly; the curve itself does not change. At the side prompt `SubCrv` asks for the part of the curve you already chose.

## Unreleased

- **Rotate and Rotate3D:** `UseLastCenter` and `UseLastAxis` take the center or axis of the last rotation, and Rotate3D `SurfaceNormal` turns objects about the normal of a surface at a picked point (#61).
- **Fix:** Mirror `Object` mirrors across the plane of the picked planar surface or face, typed or clicked, and refuses a curved one. Move `Normal` moves along the picked surface's normal. Both used the construction plane's normal before (#61).

## Unreleased

- **Patch:** picking curves or surface edges that lie exactly on each other no longer ends the program; each counts once.
- **Conic SubCrv (native host, #38):** after `Tangent` or `Perpendicular`, `SubCrv` picks a curve and the start and end of a part of it; the conic then follows only that part, also where other curves cross it. The curve itself is only read and the conic stays one exact rational quadratic.
- **ExtrudeCrv ToBoundary (native host):** pick a surface instead of a distance and it ends the extrusion, trimmed exactly. A closed planar curve gives a solid, an open curve its walls. `BothSides`, `SplitAtTangents` and a boundary that does not cover the whole extrusion are refused by name.
- **ShowZBuffer:** show the active viewport's depth buffer as greys, nearest white and farthest black, and back again (display only).
- **AI reads:** the document summary has a `revision` that changes with every change, Undo and Redo and stays the same while nothing changes, and `narwhal_components` returns the selected faces, edges and vertices by object, kind and index (#83).

## 0.5.2

Released 2026-12-31. A 0.4 installation does not update itself to 0.5. Download 0.5 once by hand.

- **Windows portable ZIP:** a top-level `Narwhal3D.exe` (with the app icon) starts the app; `Narwhal3D.cmd` still works. The portable self-update only accepts packages that contain it.
- **Fix:** the Windows (MinGW) build of the geometry kernel compiles again.
- **Region selection:** SelRectangular, SelCircular and Lasso take `SelectionMode=InvertWindow` (objects completely outside) and `InvertCrossing` (objects partly or completely outside).
- **FitSrf:** `Tolerance=0` now fits at the document tolerance instead of being refused.
- **RebuildCrvNonUniform:** the tolerance option is now called `RequestedTolerance` (the old name still works when typed).
- **ConvertDots:** the point output choice is shown as `Output=Point`.
- **HatchScale:** now sets the document's model space hatch scale (`Scaling=Enabled|Disabled|Toggle`), as in document properties, instead of editing each hatch. Every patterned hatch redraws at that scale; the hatch objects and their exact boundaries are unchanged. One Undo step.
- **OneView:** turns on single-window modelling: the Perspective view is maximized and its CPlane snaps to the World Top, Bottom, Front, Back, Right or Left plane as you rotate toward it. Options `Enabled`, `Angle` (1-44), `UpdateCPlane`, `ReturnCPlaneToTop` and `MaximizePerspective`; `OneView Enabled=No` turns it off. ViewLabel and Named CPlane snapping are not implemented yet.
- **PointGrid:** a rectangular grid or 3-D matrix of points on the construction plane, with X, Y and Z point counts; one Undo removes every point.
- **ScaleByPlane:** scale selected objects by separate factors along the axes of the active construction plane or a world plane; curves and solids stay exact (a scaled circle is an exact ellipse).
- **ScaleTextHeight:** scale the text height of selected text, leaders and dimensions by a factor; their anchors stay where they are.
- **NextViewport:** make the next viewport the active one, wrapping from the last to the first.
- **LayerBook:** page through the layers that hold objects, one layer shown at a time (Next, Previous, First, Last); Enter or Esc shows everything again. Display only: layer settings, saves and Undo are untouched. Under Tools > Layers.
- **ShadeSelected:** in a wireframe viewport, draw the selected objects shaded while the rest stays wireframe; run again to turn it off. Under View > Camera and Viewports and the viewport View menu.
- **SelCircle, SelArc and SelNonPlanarCrv:** select exact circles, exact open circular arcs, or curves that do not lie in one plane, under Edit > Select.
- **SelEllipse, SelPeriodic, SelRational, SelSingleSpan and SelDegree:** select exact ellipses (IncludeCircles adds circles), periodic curves and surfaces, curves and surfaces with unequal weights, single-span curves, or curves and surfaces of a typed degree (Curves and Surfaces options), under Edit > Select.
- **Compact layout by default (#1815):** the category strip is shorter with icon-only buttons, a category name shows as a tooltip on hover, and the viewports get the freed height. Change it under Options > Appearance ("Compact layout (smaller toolbars)", "Show toolbar labels"); both are remembered between sessions.
- **SplitKink:** split curves at their kinks (corners sharper than AngleTolerance); every piece is the exact part of the curve, and a smooth curve is left alone.
- **EqualizeKnots:** renumber a curve's knots 0, 1, 2, ... when they are already equally spaced, so the shape stays exactly the same; curves with unequal spacing are refused rather than reshaped.
- **TCone:** a truncated cone from a base centre, base radius, top point and top radius: one exact cone face and two flat discs (equal radii give an exact cylinder); Solid=No makes the open side surface.
- **ChamferCorners:** chamfer every corner of a polyline with exact straight segments (Distance1 and Distance2); a corner the distances do not fit is left sharp and named.
- Developer builds without the geometry kernel link again.
- **New surface commands:** RebuildUV (rebuild an untrimmed surface in one direction; the other keeps its knots and control-point count exactly, planar stays planar), FitSrf (refit within a tolerance with fewer control points, reporting the measured deviation) and SetSurfaceTangent (turn the cross-boundary tangent along an untrimmed edge to a direction; the edge stays exactly) and Heightfield (a surface or points from a PNG or JPEG image, heights = grey value times Height exactly; Output=Mesh not implemented yet). Trimmed and rational inputs are refused by name.
- **ViewCaptureToFile:** asks for the file name when none is typed (Enter opens the file chooser), and has two new options: Scale multiplies the image size, and TransparentBackground=Yes leaves out the view's background and grid. It is in the View menu (#1799).
- **Region selection:** SelRectangular, SelCircular, SelFence and Lasso select by a rectangle, a circle, a fence or a drawn loop in the active viewport (Window or Crossing), under Edit > Select.
- **FlatShade:** toggle faceted lighting in the active viewport, from the View menu or the viewport menu (display only).
- **New solid and surface commands:** Inset (an exact inner face on a planar face, with Depth), SolidRepair (sews small gaps between faces and reports what closed), ReplaceEdge (a surface edge becomes a curve lying on the surface) and ModelBasePoint (the document's base point, saved with it).
- **Mesh tools:** ExtrudeMesh (an open mesh extruded into a closed mesh), MeshIntersect (polylines where meshes cross) and MeshRepair (degenerate faces, normals, holes and unused vertices, each step reported), under Mesh > Mesh Edit.
- **SelBoundary:** select the objects inside a closed planar curve as seen in the active viewport (points, curves and meshes).
- **ConvertDots:** turn text dots into points or text objects.
- **Backspace deletes:** the Backspace key (the Mac "delete" key) deletes the selected objects like the Delete key when the command line is empty and no text field has focus; with text on the line it still edits the text (fixes #1764).
- **Connected mesh faces:** ExtractConnectedMeshFaces and SelConnectedMeshFaces with AngleTolerance=0 take only the faces coplanar with the picked one (180 takes every connected face).
- **Extract mesh faces as a copy:** ExtractDuplicateMeshFaces and ExtractMeshFacesByArea/AspectRatio/DraftAngle/EdgeLength gain MakeCopy; ExtractMeshPart and ExtractConnectedMeshFaces show MakeCopy (DeleteInput=No still works).
- **Mesh face outlines:** ExtractMeshFacesByArea/AspectRatio/DraftAngle/EdgeLength and ExtractConnectedMeshFaces gain BorderOnly (polylines around the chosen faces; the mesh is kept), and ExtractMeshPart gains BorderOnly (line segments).
- **ExtractMeshFacesByDraftAngle:** the angle is measured from the viewport camera direction (Enter at the direction prompt), not the CPlane Z; ViewDirection returns to it after two picked points.
- **Extract mesh faces by picking:** ExtractConnectedMeshFaces gains Mode=LessThan/GreaterThan and MeasureAngle (two picked faces set the angle); ExtractMeshFacesByArea gains SelectSmallestFace, SelectLargestFace and RangeFromFace (the picked face's area plus or minus 10%).
- **ExtractMeshPart:** stops at unwelded edges by default; ExtractWholeDisjointParts=Yes takes the whole touching piece, and ExtractToNonManifoldEdges=Yes also stops at non-manifold edges.
- **InsertEditPoint SubCrv:** pick two places on the curve to limit the new edit points to that part.
- **Point clouds:** point clouds are now drawn in every display mode, picked and snapped to at their points, moved exactly, kept with their colours and normals through .3dm and .narwhal saves, and reported by What and Properties.
- **PointCloud and SelPtCloud:** PointCloud makes one point cloud from selected points and point clouds (DeleteInput); SelPtCloud selects every point cloud (#1738). Point Cloud is under Curve > Points and Basic Curves, Select Point Clouds under Edit > Select.
- **Point clouds as input:** ExtractPt makes a point per cloud point, MeshFromPoints meshes a cloud's points, and Patch fits through them.
- **VariableFilletSrf:** an exact rolling-ball fillet between two surfaces whose radius varies along the edge (`Radii=r1,r2,...`), with TrimAndJoin to trim the surfaces or join them with the fillet into one polysurface (#1716).
- **VariableChamferSrf:** an exact ruled chamfer between two planar surfaces whose distance from the edge varies from one end to the other, trimming both surfaces (#1717).
- **VariableOffsetSrf:** offset a four-cornered planar surface by a different distance at each corner into one exact NURBS surface; the corner offsets are measured and reported (#1718).
- **More commands:** ShowOsnap shows or hides the Osnap panel; NoEcho runs the next command without echoing its prompts on the command line; DimRecenterText moves dimension text back to its default position; DollyZoom changes the perspective lens while keeping the subject the same size.
- **IntersectTwoSets (native host):** select one set of curves, surfaces or solids, then a second set, and every object of the first is intersected exactly with every object of the second, never two objects of the same set. The new points and curves are one Undo step (#91).
- **MatchMeshEdge:** closes gaps between the naked edges of one or several meshes by moving vertices no farther than DistanceToAdjust, with Mode=VertexToVertex, VertexToEdge or EdgeToEdge (#1747).
- **ScalePositions:** moves the selected objects apart or together from a base point by a typed factor or two reference points; each object, and each group as a whole, keeps its size and orientation. Also under Transform > Scale.
- **OffsetMesh (native host):** a mesh with every vertex moved `Distance` along its vertex normal, in double precision. `Solid=Yes` joins the two into one closed mesh with side faces at the naked edges, `BothSides=Yes` offsets to both sides, `DeleteInput=Yes` removes the original. One Undo step.
- **DevLoft (native host):** a developable surface between two open rails: exact between lines in one plane, equal or scaled arcs and other rails of one shape; elsewhere the second edge is fitted along the rulings within the tolerance and the distance is reported. The rulings are shown before Enter makes the surface, and rails that no developable surface joins are refused by reason.
- **Clipping planes (native host):** `ClippingPlane` adds a clipping plane from two corners in the active construction plane; it hides what is in front of it in the viewports it names (`Viewports=All`, `Active` or view names) and never cuts the geometry. `DisableClippingPlane` turns selected planes off and `SelClippingPlane` selects them all. Clipping planes save and reopen in .3dm and .narwhal, move with Move and the Gumball, and Undo in one step.
- **Lights (native host):** `PointLight`, `DirectionalLight` and `Spotlight` add lights, drawn as widgets you can pick and move; `SelLight` selects every light. When the document has lights that are on, the Rendered display is lit by them instead of the headlight. `SetViewToSpotlight` looks through a spotlight and `SetSpotlightToView` aims one from the active view (`NewSpotlight` adds one). Lights save and reopen in .3dm and .narwhal.
- **ClippingPlane options:** `3Point`, `EdgeMidpoint`, `Vertical` and `Center` draw the clipping plane's rectangle as the Rectangle command's options do (`AroundCurve` and `CustomDepth` are not implemented yet and say so). Pictures are now clipped too.
- **Light on/off:** click a selected light's On row in the Properties panel to turn it off or on (one Undo step).
- **DirectionalLight:** asks for the target first, then the light's location.
- **Make2D (native host):** the visible lines of surfaces, solids and polysurfaces as a flat drawing on the world XY plane, seen from the active parallel view or along the construction plane; hidden lines and tangent edges on request, the hidden ones on a layer of their own. Every edge keeps its exact projection; outlines of free-form surfaces are fitted and reported as approximate.
- **TextObject:** makes a line of text into exact curves, planar surfaces or solids, from the built-in Ubuntu Light or a font file (#1751).
- **Sweep1 and other multi-step picks:** a later pick step no longer takes an object already picked in an earlier step (the rail could be picked again as a cross section).
- **Earlier picks stay highlighted:** objects picked at an earlier prompt of a multi-step command stay drawn highlighted until the command ends.
- **Control-point drag preview:** dragging picked control points with the Gumball moves only the selected points and ghosts the deformed curve or surface while dragging (fixes #1589, thanks to the contributor of #1616).
- **SelectionFilter:** limits clicks, window and crossing selection and the typed selection commands to chosen object types (Points, Curves, Surfaces, Polysurfaces, Meshes, Annotations, Lights, Blocks); Disable restores normal picking (#1741).
- **Closed curve seam grips:** editing the grips of a closed curve keeps it closed, including at its seam, and a grip drag never previews the whole curve moving.
- **Mesh precision:** document meshes keep double-precision vertices through moves, saves and reopening.
- **Mesh face commands:** ExtractConnectedMeshFaces, ExtractDuplicateMeshFaces, ExtractMeshFacesByArea, ExtractMeshFacesByAspectRatio, ExtractMeshFacesByDraftAngle, ExtractMeshFacesByEdgeLength and DeleteMeshFaces.
- **Mesh collapse and weld:** CollapseMeshFace, CollapseMeshFacesByArea, CollapseMeshFacesByEdgeLength, CollapseMeshFacesByAspectRatio, Unweld, UnweldEdge and WeldEdge.
- **Mesh splitting:** MeshBooleanSplit, SplitMeshWithCurve and MeshSelfIntersect.
- **Selection commands:** SelConnectedMeshFaces, SelNakedMeshEdgePt, SelSelfIntersectingCrv, SelLeader, SelDimLinear, SelDimAngular, SelDimRadial and SelLinetype, under Edit > Select.
- **Surface edge commands:** RemoveEdge, MergeAllEdges, ExtractPipedCurve and ConnectSrf (planar surfaces; curved surfaces are not implemented yet).
- **Mesh boolean options:** DeleteInput (and WeldVertices Tolerance) can be typed at the selection prompt, and DeleteInput is remembered for the session for the mesh and planar booleans.
- **ExtrudeCrvAlongCrv ToBoundary on curved paths** and **FilletSrf Extend=Yes on curved surfaces**, both exact through OCCT (an exact curved G2 blend is still not implemented).
- **New mesh commands:** ExtractMeshPart separates the disjoint piece of a mesh under the picked face (DeleteInput); ExtractNonManifoldMeshEdges copies edges shared by three or more faces out as exact lines.
- **InterpCrv StartTangent / EndTangent:** set the start and end direction of an interpolated curve from a direction point; the curve still passes exactly through every point.
- **FilletEdge FromTwoPoints:** the distance between two picked points becomes the fillet radius, the same exact fillet as a typed radius.
- **More commands:** ZoomNaked and ZoomNonManifold zoom to the naked or non-manifold edges of the selection; CopyCPlaneToAll copies the active construction plane to every viewport; DraftAngleAnalysis false-colours surfaces by draft angle (display only) and DraftAngleAnalysisOff removes the colours.
- **Draw order:** points take a draw order too; in a mixed selection, surfaces, solids and meshes are ignored rather than refusing the whole command, and the selection prompt does not pick them.
- **ArrayCrvOnSrf:** a path curve clicked nearer its end starts the copies at that end.
- **EndBulge:** `Continuity1` and `Continuity2` set the continuity at each end separately (typing `Continuity` sets both).
- **MeshSplit:** lines and polylines cut meshes, extruded along the construction plane's Z; curved cutting curves still refuse by name.
- **PlanarDifference / PlanarIntersection:** now work on planar surfaces as well as closed curves, giving exact planar faces; results take the first object's layer, colour and other attributes. Surfaces with holes and curve/surface mixes are refused by name.
- **Patch:** meshes are patched through their vertices; `StartingSurface=Yes` asks for the starting surface on its own and `DeleteInput=Yes` deletes it; `Stiffness` accepts values above 1 (stiffer, flatter), with the deviation still reported.
- **New commands:** UnjoinEdge (split a polysurface along picked edges into naked edges, nothing moves), SetLinetype (set the selected objects' linetype by name, ByLayer or ByParent) and OneView (show only the active viewport, run again to restore the layout).
- **RevolvedHole (native host):** cuts holes into a planar face of a solid by revolving a profile curve about the face's normal at each picked point, as one exact Boolean: straight and round pieces of the profile give planes, cylinders, cones, spheres and tori. All holes of a run are one Undo step. Option DeleteInput.
- **RebuildCrvNonUniform (native host):** rebuilds curves with knots placed where the curve bends most, until they are within `RequiredTolerance` or have `MaxPointCount` points. End points and sharp corners are kept exactly, and the largest measured deviation is always reported.
- **FilletSrfCrv (native host):** a fillet between a surface and a curve: a ball of constant radius touches the surface and rests on the curve. A plane and a parallel line give an exact cylinder, other pairs one fitted surface with its largest deviation reported. Options Radius and Trim. One Undo step.
- **FilletSrfToRail (native host):** a fillet between two surfaces that touches the first one along a given curve on it. Two planes and a straight rail give an exact cylinder; other surfaces and rails one fitted surface with its largest deviation reported. Options ExtendToEdges and Trim. One Undo step.
- **FilletSrf options:** `BlendType=G2Blend` builds an exact curvature-continuous (G2) quintic fillet between two planar surfaces, and `Extend=Yes` extends the fillet to the longer surface; `Trim=No` keeps both inputs untrimmed. `Join=Yes` and curved surfaces still refuse by name.
- **Draw order:** BringToFront, SendToBack, BringForward, SendBackward and ClearDrawOrder for curves, hatches and annotations; the order is saved with the file.
- **RebuildEdges (native host):** edges of surfaces and polysurfaces that are farther than the tolerance from their faces get new curves from the trims of those faces: exact on planes and along u or v, else approximate and named so. Surfaces and all other edges stay as they are, and every run is one Undo step.
- **New commands:** Repeat, SystemInfo, and Help > About Narwhal 3D.
- **SelOpenMesh and SelClosedMesh:** select the meshes with a naked edge, or those whose every edge has two faces; also under Edit > Select.
- **UntrimBorder:** gives a trimmed surface its natural outer boundary back and keeps its holes; a face of a polysurface comes out of it first; KeepTrimObjects adds the old boundary as curves.
- **SetView:** the standard world views keep the construction plane's origin and set only its axes.
- **Prompts:** Move, Scale and Mirror show the options of each step; Scale offers <1>; a two-point Mirror line of zero length is ignored silently; Circle Tangent offers FromFirstPoint at the second prompt; FillMeshHole prompts and messages are clearer.
- **Faster orbiting:** the pointer shape is set only when it changes and silhouettes of curved and filleted objects are found much faster, so orbiting large models stays smooth.
- **PlanarUnion (native host):** unites closed curves in one plane into the outer and inner boundary curves of all they enclose, made of exact pieces of them. A curve that is a boundary already stays as it is. Option DeleteInput; one Undo step.
- **InsertEditPoint (native host):** adds an edit point to a curve at every picked place, without changing its shape. Undo takes the last pick back, and the whole run is one Undo step.
- **Fix:** closing the window while the display was still building no longer crashes on exit.
- **Packaging:** the Windows ZIP and Setup ship every helper program and the toolbar icons the Linux build ships.
- **Lighter display meshes (native host):** in a build without the exact kernel, the side of a cylinder or a cone and a fillet are drawn as a grid that follows the surface to the same screen tolerance, with the surface's own normals. A cylinder takes 236 triangles instead of 8,332, so large scenes draw faster and need far less graphics memory (#1264).
- **JoinEdge (native host):** pick two naked edges that lie farther apart than Join bridges and they become one shared edge: two surfaces or polysurfaces become one, or a slit in one object closes. The largest separation is shown, with a Yes/No question when it is above the document tolerance. No surface or curve is moved or refitted; the joined edge gets a tolerance that covers the separation, and that value is reported. Edges that correspond only partly are refused. The result keeps the first object's layer and attributes, and one run is one Undo step (#1545).
- **AlignVertices (native host):** the vertices of the selected meshes that lie closer together than `DistanceToAdjust` (0.01 at first) move to one place: the first vertex's, or their average with `AverageVertices=Yes`. Nothing is welded: vertices and faces keep their number and order, and normals, colours and texture coordinates stay. One run is one Undo step; `SelectVertices` and `SelectNakedEdges` say "not implemented yet" (#1518).
- **Fix:** View > Theme > Dark works when the menu opens over the command box at a larger interface scale; the click no longer goes to the command line.
- **Fix:** a .3dm with a plain surface, opened and then saved as .narwhal, saves in the exact build (#1614).
- **New commands:** InterpCrvOnSrf draws a smooth curve through points on a surface, and ExtendCrvOnSrf extends a curve on a surface to the surface edge.
- **Menus:** every command the native host runs can now be reached from a menu.
- **SetView:** typing SetView alone asks for the view and its options, `SetView CPlane <view>` sets the construction plane, and TwoPointPerspective says "not implemented yet".
- **New command:** Patch fits one exact NURBS surface through picked curves and points, reports how far the surface lies from them, and is one Undo step (#1587).
- **Options:** CloseCrv's default tolerance is the document tolerance; Helix offers Mode=Turns and ReverseTwist=No.
- **DivideAlongCreases (native host):** each selected untrimmed surface is divided exactly where it turns sharply (`SplitAtKinks=Yes`), and with `SplitAtTangents=Yes` also where it could be divided and stays smooth. The pieces keep the surface's own control points and knots and become one polysurface with shared edges, which takes the surface's place in one Undo step. Trimmed surfaces and polysurfaces say "not implemented yet" (#1582).
- **FilletSrf on any surfaces:** FilletSrf now fillets any pair of surfaces exactly — planes, cylinders, NURBS, trimmed or untrimmed — and `Join=Yes` makes the trimmed surfaces and the fillet one polysurface. G2Blend and Extend stay planar-only and say so (#1588).
- **New commands:** ApplyMeshUVN maps meshes and points from the world XY plane onto a surface (#1623); MakeUniformUV gives a surface uniform knots in U, V or both, keeping its control points (#1630).
- **Mesh booleans:** MeshBooleanUnion, MeshBooleanDifference and MeshBooleanIntersection for closed meshes (#1649-#1651), and WeldVertices welds mesh vertices that lie within a tolerance, or the ones you pick (#1652).
- **PlanarDifference and PlanarIntersection:** 2-D booleans of closed coplanar curves, built from exact pieces of the inputs (#1643, #1644).
- **Gumball:** Snappy dragging now snaps move-arrow and plane drags too; object snaps win over the grid.
- **Repeat:** restarts commands typed with `_`, `!` or `'` in front, and `*Name` works behind them.
- **Options:** RailRevolve's Enter takes the CPlane Z axis; CurveBoolean offers DeleteInput None/All; MergeSrf has Roundness and a tolerance floor; Stretch takes Length=, Bend takes Angle=, and a preselected Symmetry curve joins at its start.
- **PDF Pictures on Windows.** Placing a PDF page as a Picture now works on Windows as it does on Linux and macOS: the Windows build ships its own PDF renderer (with its licences and source) and runs it inside a resource-limited Windows job. PDF Picture images were also stored under a folder relative to the working directory on Windows; they now go in your local application data folder.
- **Extend:** one smart command for curves and surfaces — `Extend` on a selected surface takes the surface branch (`ExtendSrf` stays as its alias), rectangularly trimmed single faces (e.g. from PlanarSrf) can be extended, and a surface edge shows three pull points (middle and both corners): pulling a corner tapers the extension to nothing at the far corner.
- **MeshOutline (native host):** the outline of the selected meshes, surfaces and polysurfaces as seen in the active parallel view, drawn as closed polylines on its construction plane, holes included, in one Undo step. Meshes are used as they are, so their outline is exact; surfaces and polysurfaces go through a render mesh, and the message names that route approximate with its largest distance. Perspective views say "not implemented yet" (#1556).
- **ApplyCrv (native host):** curves and points of the world XY plane are put onto an untrimmed surface: the rectangle that CreateUVCrv drew, or else the rectangle around the selection, stands for the whole surface. The curves on the surface are exact where their degree stays at 9 or below, else fitted within the tolerance and called approximate; the largest deviation is measured either way. What lies outside the surface is cut off. The inputs stay, and one run is one Undo step.
- **New commands:** OffsetCrvOnSrf offsets curves that lie on a surface, exactly where the surface allows and otherwise as a named approximation with its deviation (#1638); ArrayHolePolar copies a hole round a centre on its face, each copy exact (#1647).
- **New commands:** PolylineOnMesh draws a polyline that follows a mesh (#1648), and MeshSplit splits a mesh with another mesh (#1654).
- **MeshSplit with curves and surfaces:** MeshSplit also cuts with curves (lines and polylines along the construction plane Z in any view; curved curves along the view direction of a parallel view) and with surfaces, polysurfaces and solids. Polylines and flat surfaces cut exactly; a curved cut is made of chords, and the message names that route approximate with its largest measured distance (#1654).
- **New command MeshTrim:** cuts one mesh with curves, surfaces, solids or meshes and deletes the part you pick. The mesh stays the same object and the faces beside the cut stay as they are; DeleteInput=Yes also deletes the cutting objects (#1744).
- **New commands:** ArrayCrvOnSrf arrays objects along a curve on a surface, following the surface (#1646), and MeshFromPoints makes a mesh through points (#1653).
- **EndBulge:** adjusts the bulge at the end of a curve exactly, dragging the handle with a live preview, and now also at a picked edge of a surface (#1645).
- **Gumball:** with Object Snap on, a scale handle dragged onto the gumball origin snaps to it and flattens the object.
- **Isolate and CutPlane:** nested Isolate/Unisolate leave nothing hidden, Isolate and IsolateLock ask for objects first, and CutPlane asks for its line when nothing is selected.
- **Options:** CutPlane 3Point; ContinueCurve Close, AutoClose and PersistentClose; FilletCorners on curves made of lines and arcs; Fin taper with SetBasePoint.
- **Options:** ExtrudeCrvAlongCrv SubCurve, ToBoundary and SplitAtTangents; ChamferSrf Extend and Split; ArraySrf Mode=Isocurve with a preview step; ChangeLayer picks from the layer list.
- **Toolbars:** toolbar buttons whose labels did not match the command they run are relabelled (Mesh from points no longer runs ExtractMeshFaces).
- **Menus:** Edit > Draw Order, and menu rows for ApplyCrv, MeshOutline, PolylineOnMesh and ArrayCrvOnSrf.
- **ShrinkTrimmedSrfToEdge (native host):** the surfaces under the trimmed faces of the selected surfaces and polysurfaces are cut back exactly to the bounds of their trims, in U, in V or in both (`Direction`). Trims, edges and face types stay as they are, and it is one Undo step. A surface that ends at its trims already is reported as having nothing to shrink.
- **MakeNonPeriodic (native host):** also takes untrimmed surfaces: every direction a surface is periodic in gets clamped end knots, with exactly the same shape. Trimmed surfaces and polysurfaces are refused by name; `DeleteInput` works as for curves and one run is one Undo step (#1207).
- **RemoveKnot on surfaces:** pick an untrimmed surface, `Direction=U` or `Direction=V` for the way the knot line runs, and a point near it. The knot line goes once when the surface stays within the document tolerance, each as one Undo step; otherwise it stays and the message says how far the surface could have moved.
- **FoldFace, SolidPtOn and RefitTrim (native host):** FoldFace turns a planar face of a solid exactly about one of its edges by an angle (`Copy=Yes` keeps the original), its neighbouring faces extended or trimmed so the solid stays closed; SolidPtOn shows the corners of a solid with planar faces as grips, and dragging them rebuilds the faces at those corners exactly (a four-sided face that cannot stay flat becomes an exact bilinear surface); RefitTrim replaces the trims of a trimmed face with exact projections of its edges within `Tolerance`, the surface unchanged. Curved faces are refused (not implemented yet); each change is one Undo step (#1726, #1723, #1713).
- **SelAnnotationStyle, SetCurrentAnnotationStyle, AddNgonsToMesh and DeleteMeshNgons (native host):** select the texts, dimensions and leaders of a named annotation style; choose the style new annotations use; group the connected coplanar faces of meshes into n-gons, or remove the n-gons, with faces and vertices unchanged.
- **SelDim, SelDot and SelHatch (native host):** select every visible, unlocked dimension, text dot or hatch; what was selected stays selected (#1733, #1734, #1735).
- **SelVolumeObject (native host):** selects the objects completely inside a closed surface or polysurface. Every object is decided on its exact geometry; what touches the boundary from inside counts as inside, and objects without an exact form are left out by name.
- **Dashed linetypes and print widths in the viewports:** curves draw their linetype pattern (by layer, by parent or their own, as set in Properties), with dashes measured along the curve on screen so they stay put while you pan and zoom. `LinetypeDisplay` turns dashes off and on, and `PrintDisplay` (State=On/Off/Toggle, Thickness) draws print widths. Both are display only, record no Undo step and are saved with the file. The PrintDisplay Color option is not implemented yet.

## 0.5.1

Released 2026-12-29. A quick fix release on top of 0.5.0.

### Highlights

- **Exact kernel on Windows and macOS.** The 0.5.0 Windows and macOS builds shipped without the exact geometry kernel linked into the document core, so exact operations failed there. They are rebuilt with it, and the release checks now refuse a build without it.
- **macOS app (experimental).** Toolbar icons and every helper program the Linux build ships.
- **AI control fixes.** Every advertised tool answers or is refused by name, and several approval and step issues are fixed.
- **Axis gizmo** in perspective viewports, which can be turned off in Options.
- **Display and menu fixes**, including the View > Theme submenu.
- **New commands**, listed below.

A 0.4 installation does not update itself to 0.5. Download 0.5 once by hand.

### All changes

- **New commands:** Crv2View, Match, OrientCrvToEdge, FillMeshHole, ShowEdges, ShowEdgesOff, PlanarMesh, ModifyRadius, AlignProfiles, SoftEditCrv, MoveTargetToObjects, Turntable, Shade, OrientCameraToSrf, RebuildMesh, SplitMeshEdge, CollapseMeshVertex, CollapseMeshEdge and ExtractRenderMesh.
- **Axis gizmo:** perspective viewports show an axis orientation gizmo in place of the view cube; clicking an axis turns the view and keeps it a perspective view. It can be turned off in Options.
- **SetView:** the standard world views (Top, Front, Right and the others) now also set that view's construction plane.
- **Name prompts:** a typed letter or word at a name prompt is taken as the name, not as an option shortcut.
- **Rotate:** with Copy=Yes it keeps asking for another angle until Enter, all copies are one Undo step, and Copy=Yes is remembered for the next Rotate.
- **Remembered options:** Offset remembers its Distance, ExtrudeCrv remembers Solid, Fillet and Chamfer remember all their curve options.
- **Command options:** Box Cube; Curve SubDFriendly and Undo; Revolve start-angle options; BooleanUnion MergeCoplanarFaces; Hatch AllRegions and line patterns; Contour Range, AssignProperties, Output and GroupObjectsByContourPlane; Dim horizontal and vertical dimensions; Paraboloid focal distance readout; Split EdgeLoop and Circle Tangent Point are refused by name until built.
- **Curve picking:** surface edges can be picked as curves in curve commands; ChangeDegree and ExtractPt can take part of a curve.
- **Prompts and selection:** clearer first prompts for Cylinder, Arc, Offset, Join, Sweep1, InterpCrv and Project; Explode and UngroupAll leave the right objects selected; Scale offers its last factor; BooleanIntersection works on one set; Trim and Split prompts match their options.
- **CageEdit:** Global and Local regions; solids, polysurfaces and trimmed surfaces are deformed by the exact kernel; flat cages are NURBS surfaces.
- **Display:** moving objects previews in each pane's display mode, Rendered uses object colours and render materials, and no Wireframe outline is left behind.
- **Fixes:** Library thumbnails load when the panel is open at startup; View > Theme submenus stay open while the pointer moves into them; a sublayer listed before its parent keeps that parent; Connect and Smash results display as the document holds them; Layers > Match Properties asks for the layer to match; wheel zoom to the cursor stays exact over repeated steps.
- **AI/MCP:** every advertised tool answers or is refused by name; the receipt timeline answers; an expired review clears its card and frees the host; transforms can use an earlier step's result; staged steps are shown on the approval card; back-to-back tool calls are not rate-limited; the launcher supports macOS app bundles.
- **Packaging:** Windows and macOS builds now link the exact geometry kernel into the document core, and the build checks it; the macOS app ships its toolbar icons, every helper program the Linux build ships and a PDF renderer built from pinned source, and the welcome window names the installed version.

## 0.5.0

The first release of Narwhal 3D as a single native application. Earlier 0.4 releases are retired; their entries remain below as history.

### Highlights

- **Fully native.** The application is written in Rust, with its own window, viewports, panels and welcome window. It no longer runs on top of another program and needs no interpreter.
- **Exact geometry.** A patched Open CASCADE kernel on every platform; solids stay analytic through editing, saving and reopening.
- **Platforms.** Linux x86_64 AppImage; Windows x86_64 installer and portable ZIP; macOS (experimental) for Apple silicon and Intel.

### New since 0.4.15

- **Curves and surfaces:** RevCloud, LineThroughPt, FitCrv, InsertLineIntoCrv, InsertKink, InsertControlPoint, Weight, ReducePolyline, ConvertToSingleSpans, MakePeriodic, MakeNonPeriodic, RemoveKnot, RemoveControlPoint, RemoveMultiKnot, MakeUniform, CrvSeam, DeleteSubCrv, ExtractSubCrv, MergeCrv, CurveBoolean, Connect, Fair, tangent Circle and Arc, SrfPtGrid, SrfSeam, ExtendSrf, Untrim, ShrinkTrimmedSrf, MergeSrf, RailRevolve, TweenSurfaces, Silhouette, Symmetry, Smash.
- **Solids and meshes:** DeleteFaces, WireCut, FilletEdge/ChamferEdge FaceEdges, Box options, MeshFromLines, 3DFace, MeshPolyline, MeshTorus, MeshEllipsoid, MeshTruncatedCone, FillMeshHoles, TriangulateMesh, SplitDisjointMesh, UnifyMeshNormals, DupMeshHoleBoundary and mesh clean-up tools.
- **Transforms:** Align, ArrayCrv, Shear, ScaleNU, Bend, Taper, Ribbon, SetPt, DragMode.
- **Selection and analysis:** SelBox, SelVolumeSphere, SelChain, SelDupAll, FindText, GCon, PolygonCount, ShowEnds, PointsFromUV.
- **Views and files:** view cube navigation, per-view UndoView/RedoView, SynchronizeViews, SwapView, LockViewport, TiltView, PerspectiveAngle, ViewCaptureToClipboard, Revert, IGESExport.

### Upgrading

A 0.4 installation does not update itself to 0.5. Download 0.5 once by hand. See the [status page](STATUS.md) and [gap inventory](docs/gaps.md) for what is still missing.

### All changes

- **External MCP launcher on macOS:** `narwhal-automation --mcp-launch` now resolves a macOS app bundle (root `Contents/`, executables in `Contents/MacOS/`, manifest under `Resources/packaging/`) and a staged `runtime/macos-<arch>/bin/` tree. It exports `.dylib` core names, starts the private host without handing over to the welcome window, and keeps the inherited AF_UNIX channel on macOS.
- **Mesh (native host):** a new polygon mesh from each selected surface, polysurface or exact solid, at a typed density (0 fewer to 1 more polygons) or a MaxDistance from the surface; the original stays, a solid's mesh is closed, one Undo step.
- **ReduceMesh (native host):** fewer polygons for the selected meshes by a typed percent, by quadric-error edge collapse that keeps naked-edge vertices in place and closed meshes closed; PlanarOnly reduces flat regions only. The result is triangles. One Undo step.
- **MeshToNURB (native host):** each selected mesh as one polysurface of a NURBS surface per face (a triangle collapses one side into a point), tagged mesh-derived so it is never taken for exact geometry; the mesh stays, one Undo step. TrimTriangularFaces=Yes and UseNgons=Yes are not implemented yet.
- **macOS loaded-library identity (#1346):** `application_core` now reads the process's loaded Mach-O image list from dyld and checks each runtime image (OCCT kernels, TBB, rhino3dm, OCP and the geometry core) against the kernel's mapped vnode device and inode, refusing removed, replaced or unidentifiable runtime libraries like the Linux `/proc/self/maps` check.
- **MeshFromLines (native host):** one mesh from selected line segments that meet end to end: each closed region of 3 or 4 segments becomes a triangle or quad, wound alike across shared edges; a square split by a diagonal gives two triangles, the 12 edges of a cube give a closed mesh of 6 quads. Options MaxSidesPerFace (3 or 4; more is not implemented yet) and DeleteInput. One Undo step (#1506).
- **RevCloud (native host):** picked points draw a revision cloud: each edge is divided into equal chords no longer than Length and every chord is an exact circular arc of sweep Angle (90 to 180), bulging outward for a counter-clockwise outline (Flip bulges inward). The arcs are one rational degree-2 curve, closed with Close. The Curve and Divide options are not implemented yet (#1507).
- **Revert (native host):** discards the unsaved changes and reopens the saved file after a Yes/No question; -Revert does not ask. An Untitled or unchanged document is left as it is and the command says so (#1508).
- **3DFace (native host):** one mesh from picked corners, three (PolygonType=Triangle) or four (Quad) per face; a corner picked again is shared. Output=SubD, Append, Ngon and FromEdge are not implemented yet (#1509).
- **AI/MCP object attributes (native host, #1259):** a write of name, layer, colour or user text is now refused before review when the object is locked, hidden or part of a block definition, or the target layer is locked, and a value over a size limit is refused with the limit named.
- **User text keys (native host):** `SetUserText`, `SetDocumentUserText` and Properties match keys without case, as a `.3dm` file does. Before, `part` written after `Part` gave two entries, and one of them was lost on save. The last written spelling is kept.
- **Opening exact solids is faster (native host, #1266):** each stored recipe is rebuilt once when a file is opened, instead of four times (`.narwhal`) or five (`.3dm`), and not again when the view scale changes. `cargo bench --features exact --bench open_solids` measures it on 300 solids.
- **DeleteFaces (native host):** picked faces are removed from exact solids, polysurfaces and meshes in one Undo step. What is left of a solid is its own exact faces (a cylinder's side stays one cylindrical face) and becomes an open polysurface; picking every face deletes the object; a remainder that is no single shell stays as separate exact surfaces. SubD and face-loop picking are not implemented yet (#1484).
- **GCon (native host):** two curves picked near their meeting ends report the end distance, the tangent difference in degrees, both radii of curvature and whether the curves are G0, G1 or G2, evaluated on the exact curves. The document does not change; G3 and G4 are not implemented yet (#1485).
- **MeshEllipsoid and MeshTruncatedCone (native host):** closed polygon meshes with every vertex on the typed ellipsoid (centre and three axes) or truncated cone (base and top circles), with vertical and around face counts, in one Undo step. Other construction modes are not implemented yet (#1486, #1487).
- **WireCut (native host, #1382):** solids are cut by a curve swept through them: select the curve, then the solids, then type or pick the depth (signed along the cut direction), or press Enter to cut through. The cut follows the plane normal of the curve; a line or a non-planar curve cuts along the CPlane normal. The cutter is the exact extrusion of the curve, so a circle leaves a cylindrical face. `KeepAll=No` asks for the part to cut away, and `DeleteInput=No` keeps the solids and the curve. Every piece is a closed solid, the volumes of the pieces add up to the original, and one Undo restores it; a curve that does not cut all the way through is refused and nothing changes. A second cut direction, several curves and `KeepAll=No` with several solids are not implemented yet.
- **Save and reopen (#1268):** the planar faces of a turned solid or surface stay planes under a non-uniform scale or shear. OCCT's own converter declined parallelogram patches, so a turned box became six flat B-spline faces, and a `.3dm` save and reopen could change which faces were planes. A patch is now also judged by its own control points, which bound its deviation from a plane.
- **Save and reopen (#1268):** `native/host_document` reads the numbers of master records and recipes bit for bit in every build. Built without the application, it read some of them one unit in the last place off.
- **AI/MCP faces, edges and vertices (native host, #1261):** a new read, `narwhal.sub_objects`, lists one object's exact faces (surface type and parameters such as radius and axis), edges or vertices, with neighbour indices, in pages of up to 32. Each index is pinned by a `source_revision` that is unchanged by save, reopen and edits to other objects. The `bevel` action of `narwhal.model` now runs in the native host and fillets or chamfers all edges or exactly the edges read. An index read before the solid changed, an unknown index and a single edge of a tangent chain are refused by name before review.
- **LineThroughPt (native host, #352):** one exact line (degree 1, one segment) is fitted through the selected point objects by orthogonal least squares, ending at the extreme projections of the points; repeated points count once. Non-point objects (control points, mesh vertices and other objects are not implemented yet), fewer than two distinct points, coincident points and points with no dominant direction are refused with no change. One Undo step; the Curve menu and the toolbar button run it.
- **AI/MCP blocks (native host, #1260):** two reads, `narwhal.blocks` (definitions with member count, base point, nested definitions and instance counts) and `narwhal.block_instances` (every instance with its 4x4 transform, nested ones included), and two `narwhal.model` actions, `insert_block` (an existing definition at a point, rotation and positive scale) and `create_block` (a new definition from 1 to 64 objects). Each action is a single-step batch with local approval and one Undo step, and geometry stays exact. An unknown definition name, a taken name and locked, hidden or member objects are refused by name before review.
- **FilletEdge / ChamferEdge FaceEdges (native host, #345):** `FaceEdges`, then a click on a face of an exact solid, adds that face's boundary edges to the edge set. Seams and tangent edges (the two faces meet G1 within the document angle tolerance) are left out. A face of another solid than the edges already selected is refused by name and the set stays as it was. `PreviousEdgeSelection`, `TrimAndJoin` and `History` are unchanged.
- **FitCrv (native host, #1370):** selected curves are refitted to a chosen `Degree` (1 to 11, default 3) within a `Tolerance` (default: the document tolerance). The result is a non-rational approximation and is reported as one, with the largest measured deviation and the control point count; the tolerance is never exceeded. Open curves keep their end points, closed curves come out periodic. `DeleteInput=Yes` (default) replaces each curve in place; `No` adds the fit on the same layer. A curve that cannot be fitted within the tolerance with up to 200 control points (a sharp corner at a small tolerance, for instance), or a selected non-curve, refuses the whole run by name. One Undo step.
- **Mesh Tools (native host, #1387, #1389, #1390, #1391, #1392):** five mesh commands, each one Undo step, editing the stored mesh so its vertices, colours, texture data and quads stay. **CullDegenerateMeshFaces** deletes the faces of the selected meshes that have no area once their zero-length edges collapse (a quad with one such edge becomes a triangle) and the vertices left unused; coincident vertices are not welded, and a mesh with no face left is refused rather than deleted. **RebuildMeshNormals** recomputes face and vertex normals from the faces as they wind (it does not turn faces; that is UnifyMeshNormals) and says so when they are current already. **DupMeshEdge** copies picked mesh edges, or with `All` every naked and unwelded edge of the selected meshes, as polylines (joined, broken where three or more meet and at corners sharper than `BreakAngle`, default 20 degrees) or with `Output=Lines` as lines. **ExtractMeshFaces** moves picked faces into a new mesh on the same layer, or copies them with `MakeCopy=Yes`. **SwapMeshEdge** flips the shared diagonal of two triangles, keeping their facing; a boundary edge, a quad, a diagonal that is an edge already or a pair that would fold is refused by name. Mesh edges are picked as the one nearest the cursor on screen, faces as the first one under it. Meshes with n-gons are refused by the commands that change faces.
- **SynchronizeViews (native host, #1402):** every other parallel view takes the active parallel view's target point and scale (world units per pixel, so views of different sizes show objects at the same size); rotations, CPlanes and perspective views stay as they are. With one or a maximized viewport, or a perspective active view, nothing changes. A view change only: no document change and no Undo record.
- **UndoView / RedoView (native host, #1399):** each viewport keeps its own history of view changes (up to 64), stepped back with UndoView (Home on an empty command line) and forward with RedoView (End). A whole drag or a burst of wheel notches is one step; a new view change clears the redo side, and restoring keeps the current viewport size. The view history never touches the document Undo; Open/New or a viewport layout change starts a new history.
- **IsolateLock / UnisolateLock (native host, #1398):** IsolateLock locks every visible, unlocked object except the selected ones, as one Undo step; UnisolateLock unlocks exactly the objects IsolateLock locked. Hidden objects and objects locked beforehand are left alone, and Isolate/Unisolate and IsolateLock/UnisolateLock do not undo each other.
- **ViewCaptureToClipboard (native host, #1401):** the active view is rendered like ViewCaptureToFile (optional `Width=` / `Height=` in pixels) and the image is put on the system clipboard. The command says so when no image clipboard is available; the other capture options are refused as not implemented yet.
- **InsertLineIntoCrv (native host, #1368):** two points picked on a curve (or typed parameters) turn the part between them into a straight line. The kept parts are exact splits of the curve, the result is one curve with the same name and layer, and it is one Undo step. On a closed curve the part that runs in its direction from the first point to the second is replaced. The same point twice is refused.
- **SrfSeam (native host, #1372):** the seam of a closed surface moves to a picked location, with a preview of the new seam isocurve. The surface is a single untrimmed surface closed in U or V (on a torus both seams move), and the change is exact knot insertion and control point rotation in one Undo step. An analytic surface is stored as its exact NURBS form afterwards. Open surfaces, trimmed surfaces, polysurfaces and OCCT solids are refused by name.
- **SrfPtGrid (native host, #1371):** one exact NURBS surface through a rectangular grid of typed or picked points: the number of points in U and V, then the points a row at a time, with `DegreeU`, `DegreeV` (lowered to the count minus one), `ClosedU`, `ClosedV` and `Undo`. The surface interpolates every point (no point is used as a control point, and no mesh is made); a grid that cannot be done is refused by name with no change. The Surface toolbar button "Surface from point grid" now runs it.
- **ArrayCrv (native host, #94):** selected objects are copied along a path curve at equal arc lengths: a number of items (an open curve includes both ends, a closed curve has none doubled at the seam) or one every `Distance`. The end nearer the pick is the start, and `Basepoint` places the copies by a chosen point. `Orientation` is NoRotation, Freeform (the default: the curve's rotation-minimising frame), Roadlike or Stairlike. Every copy is a rigid exact copy (solids keep their analytic faces), and the whole array is one Undo step. `SubCrv` is refused by name for now.
- **Shear (native host, #94):** selected objects slant about a picked origin: a reference point gives the direction in the active CPlane, then a typed angle (degrees, the sign choosing the side) or a picked point gives the shear angle. Lines across the reference direction keep their length and volume is preserved; curves and solids stay exact (a sheared cylinder keeps three faces and its exact volume). `Copy` and `Rigid` as in ScaleNU; angles of 90 degrees or more and `SubCrv` are refused by name. One Undo step.
- **ScaleNU (native host, #94):** selected objects scale by separate X, Y and Z factors about a picked origin, along the active CPlane axes (or World with `WorldCoordinates=Yes`); each factor is typed or given by two reference points (Enter keeps 1). Curves stay exact NURBS (a circle becomes an exact rational ellipse) and solids stay exact (a cylinder keeps three faces, its curved face an exact B-spline, with the exact volume). `Copy` keeps the originals and `Rigid` moves each object by its bounding-box centre without deforming it; the whole command is one Undo step. `SubCrv` and Rigid with Copy are refused by name for now.
- **Align (native host, #94):** selected objects line up by their bounding boxes in the active CPlane (or World with `AlignTo=World`): Bottom, Top, Left, Right, HorizCenter, VertCenter or Concentric, to a picked location or, with Enter, to the overall box. Each object is measured exactly in that plane (curved faces and curves by their true extremes, not a display mesh or control hull) and moved through the exact transform, so solids keep their analytic faces; the whole alignment is one Undo step. The point and grip options (ToCurve, ToLine, ToFitPlane, ToPlane, 3Points) are refused by name for now.
- **MakePeriodic (native host):** a selected closed non-periodic NURBS curve becomes periodic with the same shape and parameterisation (exact collocation solve on the repeating knot pattern, verified by sampling); the input curve is kept unless `DeleteInput` is set. An open curve is refused by name and left untouched, as is a curve whose seam cannot be made periodic exactly. One Undo restores the document. The exact conversion and its tests live in `narwhal_pure_core::make_periodic`.
- **InsertKink (native host):** a point picked on a curve becomes a kink: exact knot insertion gives the curve a control point of its own there, which can be moved to make a corner. The shape, degree and domain stay the same, and each kink is one Undo step. A point that is a kink already, or an end of the curve, is reported and changes nothing.
- **AI Assistant box (native host):** a `narwhal_create_box` proposal now waits on its own approval card (origin, size and units, never auto-approved by Build mode) instead of being retired. Approve creates one exact world-aligned box (six planar faces, airtight, verified volume) named like the Box command's output, as a single Undo step "AI Box"; Cancel, a changed document or more than one box in a turn creates nothing.
- **macOS platform support in the platform layer and welcome launcher (#1342):** `platform_host` gains a `Macos` OS (`.dylib` library names, XDG/`HOME` data and config folders like Linux, available memory from Mach `vm_statistics`), and the welcome launcher maps `macos`/`arm64`/`x86_64` triples and settings paths instead of refusing the platform. The welcome timestamp test now also verifies against BSD `date -r` on macOS. Found while building and testing the native app on macOS for #1342; the exact-geometry (`exact`) build still needs its own macOS port.
- **InsertControlPoint (native host):** a point on a curve gives the curve one more control point there, by exact insertion of a single knot. The shape, degree and domain stay the same and each point is one Undo step. A point that is not on the curve is refused.
- **Weight (native host):** the selected control points of curves and untrimmed surfaces get a typed weight from 0.1 to 10, in one Undo step. The control points stay where they are, a periodic shape stays closed, and the result is exact: a square corner with the weight 0.7071067811865476 is a quarter circle. Anything outside the range is refused and asked for again.
- **ReducePolyline (native host):** the vertices of a polyline within a typed tolerance of the simplified path are removed. The others keep their exact position, the first and last always stay, and a closed polyline stays closed. A tolerance of 0 removes nothing. One run is one Undo step.
- **ConvertToSingleSpans (native host):** a selected multi-span NURBS curve is split exactly at each interior knot (knot insertion) into single-span Bezier curves of the same degree, with no fitting or tolerance; the input curve is kept unless `DeleteInput` is set. A curve already in single-span form is reported and left untouched. One Undo restores the document. The exact split and its tests live in `narwhal_pure_core::single_span`.
- **Symmetry (native host):** pick a curve near an end, or an untrimmed surface near an edge, and a line for the symmetry plane; the object is joined to its exact mirror image, as one Undo step. A curve that crosses the plane is cut there first; a surface edge has to lie on the plane. `Continuity=Tangent` (the default) moves the control points next to the join so that it is smooth and reports how far; `Position` joins it as it is (#1383).
- **SetPt (native host):** the chosen X, Y and Z coordinates of curves, untrimmed surfaces, points and block instances, or of the selected control points, are set to those of a picked location, in World or in the construction plane, in one Undo step. Curves and surfaces stay exact NURBS, a block instance moves by its insertion point, and `Copy=Yes` keeps the originals. Solids, meshes and trimmed surfaces are refused by name.
- **Fair (native host):** evens out the curvature of curves without moving any point of them farther than a typed tolerance, in one Undo step. Degree and knots stay, `PreserveEnds=Position|Tangency|Curvature` says what the ends keep, and the command reports how far the curves moved and how much less their curvature changes. Curves with weights or kinks are refused by name.
- **Bend (native host):** bends curves, untrimmed surfaces and points along a spine, which becomes a circular arc of the same length through a picked point or by a typed angle, in one Undo step. Bent curves and surfaces are NURBS within the model tolerance (`PreserveStructure=Yes` moves their control points only); the command calls them approximate and says how far they are off. `Rigid=Yes` moves each object, solids too, as it is. `LimitToSpine`, `Symmetric` and `Copy` are options (#1437).
- **InsertControlPoint ChangeShape=Yes (native host):** the new control point goes to the picked location and changes the shape; `ChangeShape=No`, the default, keeps the shape as before. An untrimmed surface gets a new row along `Direction=U`, `V` or one of both. The degree stays, a periodic curve stays periodic, and each point is one Undo step (#1436).
- **PointsFromUV (native host):** creates points of a surface, or of the picked face of a polysurface, at typed parameters u and v, evaluated on the exact surface. `Normalized=Yes` takes 0 to 1 instead of the surface's own range, `CreatePoint=No` only reports the location. A value outside the range is asked for again, and all points of one run are one Undo step (#1463).
- **PolygonCount (native host):** reports how many meshes are selected and how many faces, quads, triangles and n-gons they have. For surfaces and solids it reports the triangles they are drawn with, on a line of its own and labelled as display mesh. The document does not change (#1456).
- **TiltView (native host):** turns the active view about its viewing direction, by a typed `Angle` or by steps of 5 degrees with `Left` and `Right`. Camera and target stay where they are, the document does not change, and `UndoView` takes it back. Tilting by dragging is not implemented yet (#1464).
- **ShowEnds (native host):** shows markers at the starts and ends of open curves, the seams of closed curves and the joints of joined curves and polylines. `Zoom` goes from marker to marker, `Mark` adds point objects at the markers shown as one Undo step; without it the document does not change (#1457).
- **MeshPolyline (native host):** makes a mesh of triangles from each selected closed polyline, concave ones too, on exactly the corners of the polyline. Open and curved objects are skipped and counted, a polyline that crosses itself is refused by name, and all meshes of one run are one Undo step. Holes are not cut (#1455).
- **MeshTorus (native host):** draws a closed mesh torus of quads with every vertex on the torus. The base circle is given by center and radius or diameter, `Vertical`, `2Point` or `3Point`, `FixInnerDimension` takes the inner and the outer radius, and `AroundFaces` and `VerticalFaces` set the counts (#1454).
- **SetActiveViewport, SetMaximizedViewport (native host):** type a viewport name (on the same line or at the prompt) to make it the active viewport, or to make it active and maximized. Cameras are not changed and nothing is an Undo step (#1491, #1492).
- **SwapView (native host):** click in another viewport, or type its name, and the two viewports exchange their views (target, direction, projection, lens, construction plane and name); each pane keeps its place, size and display mode (#1493).
- **PerspectiveAngle (native host):** sets half the angle of view across the shorter side of the active perspective view (0 to 90 degrees, exclusive); eye and target stay, parallel views are refused, and `UndoView` takes it back (#1494).
- **LockViewport (native host):** locks or unlocks the active viewport. A locked viewport refuses mouse rotate, pan, zoom and the wheel, and the view commands Zoom, Plan, UndoView, RedoView, TiltView, PerspectiveAngle and SwapView; its title shows Locked. The lock is not saved with the file yet (#1527).
- **DragMode (native host):** control-point drags move on the construction plane (`CPlane`), the world XY plane (`World`) or the plane facing the camera (`View`); `Next` cycles. `ControlPolygon` and `UVN` are not implemented yet (#1528).
- **RefreshShade, ClearAllMeshes (native host):** RefreshShade rebuilds the display meshes of the selected objects from their exact geometry; ClearAllMeshes drops every display mesh and switches every viewport to Wireframe, and a shaded mode builds them again. The document does not change and neither is an Undo step (#1529, #1530).
- **LayerStateManager Import (native host):** reads the layer states of another .3dm file and adds them as one Undo step. A layer is matched by its full path, never by the bare name. One that this document does not have stays in the state by its path and is named on Import and on Restore. A name that is taken gets a number, as `Draft (2)`, and a file that cannot be read is refused by name with no change.
- **AI/MCP change feed (native host):** `narwhal.events_since` lists what changed after a revision (objects, layers, the selection, commands that start or end), and `narwhal.events_wait` waits up to 4 seconds for the next change while the app stays usable. The feed is bounded; a reader that is too far behind gets `resync_required` and no partial list. The in-app agent and the MCP server have the same two tools.
- **Ribbon (native host):** a surface between an open curve and its offset, as one Undo step: pick the curve, then a side. Each line, arc or free-form piece gets one exact ruled face, joined into one polysurface; `Corner=Round`, `Chamfer` and `Smooth` add a face at each outer corner, and `BothSides` joins both sides along the curve. `ThroughPoint` takes the width from the pick, `Loose` keeps the control points of the curve, and `Distance`, `Tolerance`, `InCPlane` and `OutputLayer` work as in Offset. The offset of a free-form curve is fitted within the tolerance, and the message says by how much it is off. Closed curves are refused by name.
- **Keyboard shortcuts (native host):** Options has a `Keyboard...` button: search every command, record, add, clear or reset its shortcut, choose one of three built-in keymaps, import and export. A shortcut that another command already has asks before it is taken. The keymap is kept in `keymap.json` beside the preferences, works at once and after a restart, and the menus show it. A damaged file is named and kept, and the built-in shortcuts work. Shortcuts follow the position of a key, not the letter the keyboard layout prints on it (#1273).
- **Workspace (native host):** saves the arrangement of the window under a name and opens it again: the viewport panes with their display modes, the right dock (open panel, width, closed or floating) and the toolbar tab. `Workspace` also lists, deletes and resets, and imports or exports one as a file. Views that stay keep their angle, and the document is not changed.
- **RemoveMultiKnot (native host):** each repeated knot of the selected curves is reduced to a single one as long as the curve stays within the document tolerance in all, as one Undo step. Repeats that hold a corner stay and are reported. Surfaces are skipped for now.
- **Taper (native host):** curves, untrimmed surfaces and points become evenly thinner or thicker along an axis, by a distance at its start and one at its end, in one Undo step. The result is the exact NURBS of the taper, with corners where an object crosses an end of the axis; only a surface that crosses an end at a slant, or a degree above 5, is approximated within the model tolerance, and the command says so. `Flat`, `Infinite` and `Copy` are options; solids, trimmed surfaces and meshes are refused by name (#94).
- **Saving large files (native host):** a .3dm is put together in memory and written in one go. It is written beside the target and takes its place only when it is complete, so a save that fails leaves the file that was there as it is. On Windows a document of 10,000 objects saves in about a fifth of the time. `cargo bench --bench open_save` measures opening and saving (#1263).
- **Large scenes (native host):** a file with 2,000 solids or more no longer ends the app because one GPU buffer would be larger than 256 MB; the card's own limit counts now. `cargo bench --bench frame_time` measures the frame time with 500, 2,000 and 10,000 solids (#1264).
- **SelBox and SelVolumeSphere (native host):** select what lies in a box on the construction plane, or in a sphere. `SelectionMode` takes what is wholly in, what is in or touches, or the opposite of either. Points, curves and untrimmed surfaces are decided from their exact geometry, trimmed faces by their exact edges and a mesh within the document tolerance.
- **Undo and Redo of layer switches (native host, #1269):** after Undo or Redo of OneLayerOff, OneLayerOn or a restored layer state the views show the objects of the layers that are on; before, they kept showing what the step had left. A test now runs every command from a list of recorded inputs and compares the whole document after Undo, Redo and Undo.
- **Opening a file (native host, #1244):** the display mesh of each visible object is built once, for the views saved with the file; before, it was built two or three times. Hidden objects get none until they are shown. Show, Unlock and the swap commands now also bring back objects that were already hidden when the file was saved.
- **OffsetMultiple (native host):** two or more curves are offset by one distance, each to its own picked side or all to both sides (`BothSides=Yes`), in one Undo step; the inputs stay. Each result is what `Offset` makes of that curve, so lines and arcs stay exact and a fitted curve is named approximate with its largest deviation. A curve that has no offset on its side is named, and the others are made (#1532).
- **MoveUVN (native host):** the selected control points move by a typed distance along the U, V or normal direction (`Direction=U/V/N`) of the curve or untrimmed surface they belong to, in one Undo step. All directions are taken before any point moves; weights, knots and degree stay. A point without that direction, such as the pole of a sphere, stays and is counted (#1533).
- **Stretch (native host):** the part of curves, untrimmed surfaces and points between two planes across a picked axis gets longer or shorter, by a new place for the end of the axis or a typed factor; what lies beyond moves along and what lies before stays, in one Undo step. The result is the exact NURBS of the same degree, with corners where an object crosses an end of the axis. `Copy` is an option; solids, trimmed surfaces, meshes and surfaces that cross an end at a slant are refused by name (#94).
- **CullControlPolygon (native host):** hides the control points on the far side of surfaces while points are on, with the lines of the polygon between them. Which side that is follows each view as it turns. Hidden points cannot be picked in that view, points selected before stay selected, and curves keep all their points. `Enable`, `Disable` or `Toggle`; a session setting that changes no geometry (#1538).
- **MakeNonPeriodic (native host):** a selected periodic curve becomes a clamped curve of the same shape, degree and domain, starting and ending on its own control points. The input is kept unless `DeleteInput` is on, and it is one Undo step. Surfaces are refused by name.
- **ExtendSrf (native host):** pick an untrimmed surface near an edge and type a length. `Type=Smooth` (the default) carries the exact surface on, so a cylinder stays that cylinder; `Type=Line` goes straight on along the tangents. `Merge=No` leaves the added part as a surface of its own (#1213).
- **Untrim (native host):** pick one trim edge of a surface and that trim goes: a hole closes, and an outer trim gives way to the surface's natural bounds while its holes stay. The surface is its own exact surface, never refit; `KeepTrimObjects=Yes` keeps the removed trim as one exact curve. A natural edge is refused by name, and one run is one Undo step. On a polysurface face only a trim that no other face shares an edge of (or, for an outer trim, a vertex) goes, and that face is replaced in place; a shared trim and a closed solid are refused by name. `All=Yes` says "not implemented yet" (#1439).
- **Silhouette (native host):** exact outline curves of the selected surfaces and polysurfaces for the active parallel view, on the current layer: a cylinder's two rulings, a cone's two generators, a sphere's great circle, a torus seen along its axis as its two circles, each cut to its face, plus the edges where a face toward the camera meets one that is not. Perspective views, `InternalEdges=Yes` and outlines that are no analytic curve (a torus seen off its axis, freeform faces) say "not implemented yet" (#1433).
- **Connect (native host):** two flat four-sided surfaces, each picked near an edge, are extended or trimmed back so that both end exactly on the line where their planes cross, in one Undo step. Surfaces in one plane are refused by name; curved and trimmed surfaces are not implemented yet (#1435).
- **Smash (native host):** each selected untrimmed surface gets a flat copy on the world XY plane. A planar surface is moved flat exactly; a curved one is flattened APPROXIMATELY (lengths kept along its middle U isocurve and every V isocurve, so a cylinder unrolls to its exact rectangle) and the measured change of area and edge lengths is reported every time. Trimmed surfaces, polysurfaces and the Explode, Labels and KeepProperties options are not implemented yet (#1432).
- **RemoveKnot (native host):** a point near a knot of a curve takes that knot out once when the curve stays within the document tolerance, each as one Undo step. Otherwise the knot stays and the message says how far the curve could have moved.
- **MergeSrf (native host):** merges two untrimmed surfaces whose edges match end to end into one exact surface on the layer of the first pick, as one Undo step. `Smooth=Yes` moves only the control points beside the seam, by the part `Blend`, and reports how far. Edges that are further apart than `Tolerance` are refused by name (#1214).
- **IGESExport (native host):** the selected solids, surfaces, curves and points are written to an exact IGES file, from the command or from `Export` with an `.igs` or `.iges` name. Solids go out as manifold solids with their planes, cylinders, cones, spheres and tori, or as trimmed surfaces (`Type`). File units, tolerance, author, organization, colour source, highest spline degree and line endings can be set and last for the session. Meshes and other objects without an exact form are left out and named, and what could only be approximated is refused. The file holds no user name, folder or time.
- **ShrinkTrimmedSrf (native host):** the surfaces under the trimmed faces of the selected surfaces and polysurfaces are cut back to just outside their trims, exactly, by inserting knots. Trims, edges, area and a closed solid stay as they are, and it is one Undo step. The message says how many faces of each object were shrunk.
- **CurveBoolean (native host):** select two or more planar curves in one plane and click inside the regions they enclose; a second click excludes a region again. Enter adds a closed curve round each region, or round all of them together with `CombineRegions=Yes`, made of exact pieces of the selected curves. `DeleteInput=Yes` deletes the selected curves. It is one Undo step. Curves that are not planar, lie in different planes or enclose nothing are refused by name.
- **RemoveControlPoint (native host):** the selected control points of curves, or points picked one at a time, are removed. Each goes with the knot in its reach that the curve needs least, and the points around it are placed anew, so a point put in by InsertControlPoint or InsertKnot leaves without a trace. The message says how far the curve moved at most. Removing so many that the degree could not stay is refused by name, and selected points go in one Undo step.
- **MakeUniform (native host):** each selected clamped or periodic curve gets evenly spaced knots over its own domain and keeps its control points, so its shape changes slightly. The curve is replaced in place in one Undo step; a curve that is already uniform is reported unchanged, and surfaces are refused by name.
- **RailRevolve (native host):** revolves a profile curve about an axis while its end follows a rail curve. The result is one exact NURBS surface for any rail; a circle about the axis gives a plain revolve. `ScaleHeight=Yes` stretches the section along the axis where the rail changes height, instead of moving it (#1376).
- **DeleteSubCrv (native host):** pick a start and an end on a curve, or type a length along it from the start, and the part between them is removed. An open curve is replaced by the exact pieces before and after the part, a closed curve by the one piece that is left, in one Undo step.
- **CrvSeam (native host):** select closed curves, then pick a point on any of them to move its seam there; `Flip` reverses the curve adjusted last, `Automatic` lines each seam and direction up with the curve before it, and `Natural` puts every seam back. Moving a seam is exact: a periodic curve stays periodic with one more control point (one knot inserted per period), any other closed curve is cut at the new seam and rejoined, so the shape does not change. Enter applies all changes in one Undo step; open curves are refused by name.
- **UnifyMeshNormals (native host):** the faces of a selected mesh that point the wrong way are turned until the whole mesh agrees, as one Undo step. A closed mesh points outward. Vertices, colours, quads and the face count stay. A mesh that agrees already or has only one side is reported and left alone.
- **SelChain (native host):** pick a curve and every curve connected to it end to end is selected. `ChainContinuity=Tangency` stops at corners, by the exact end tangents and the document's angle tolerance, and `Direction` follows only one end of the curve. Ends connect within the document tolerance. The existing "Select chain" button runs it. MergeCrv also finds the true ends of a curve whose knots go on past them (#1393).
- **MergeCrv (native host):** two curves that meet end to end with one tangent become one curve, as one Undo step. Two lines give one line and two arcs of one circle give one arc; other curves keep their exact shape. Curves that do not meet, or that meet at a corner, are refused. `DeleteInput=No` keeps the inputs.
- **SelDupAll (native host):** selects every visible, unlocked object that is geometrically identical to another one, the first of each group included. It compares objects the way SelDup does. The right click of the "Select duplicate objects" button runs it.
- **TriangulateMesh (native host):** every quad of the selected meshes is split into two triangles along its shorter diagonal, or from its inward corner when it has one. No vertex moves and the faces keep their direction. It is one Undo step, and the existing "Triangulate mesh" button runs it. Other objects are refused by name.
- **SplitDisjointMesh (native host):** each unconnected piece of the selected meshes becomes a mesh of its own with the attributes of the source, as one Undo step. Faces are connected by a shared edge or a welded vertex. No vertex moves; colours, normals and texture data go along, and vertices no face uses are left out. The existing "Split disjoint mesh" button runs it. A mesh of one piece is reported and left alone.
- **DupMeshHoleBoundary (native host):** pick an edge on an open boundary of a mesh, or type a point on it, and the whole loop becomes one closed polyline through the exact mesh vertices, as one Undo step. Holes that touch at a corner stay separate. An edge between two faces is refused by name, and the mesh is not changed. The existing "Duplicate mesh hole boundary" button runs it.
- **View cube navigation (Rust core):** the orientation cube's projection, 3x3 cell hit test, target view quaternion, pointer-plan claim and complete panel draw list (face fills, grid, hover cell and labels, with theme colours) live in `ui_core`. A host paints only the returned draw-list bytes and calls its own axis-view operator for a face-centre click; the native wgpu host wiring is a follow-up. The feature is off until View options enables it.
- **Box options (native host):** Box now offers `Diagonal`, `3Point`, `EdgeMidpoint`, `Vertical` and `Center` at its first prompt, each with a live preview. A base or diagonal without any size is refused and asked for again.
- **FillMeshHoles (native host, #1225):** every hole of the selected meshes is filled with triangles on its own corners, facing as the faces around it do. A border whose triangles would lie on or cross other faces, such as the outline of a flat sheet, stays open and is reported. `KeepOriginal=Yes` makes a filled copy.
- **TweenSurfaces (native host):** a typed number of surfaces between two untrimmed ones, as one Undo step. Surfaces of the same degrees get the same knots by exact knot insertion and are blended by their control points; `MatchMethod=SamplePoints` goes through a grid of sample points instead and also takes surfaces of unlike degrees. When the weights of the two differ, the message says that the blend is not even point by point. The second surface is laid along the first by itself (#1217).
- **ExtractSubCrv (native host, #1206):** the part of a curve between two picked points or typed parameters becomes a new curve on the same layer, cut exactly with the curve's degree and weights. The curve itself stays. A closed curve gives the part that runs in its direction from the first point to the second, also across its seam. The same point twice is refused, and it is one Undo step.
- **Circle and Arc `Tangent` (native host):** pick two curves and press Enter to draw the circle, or its arc, that touches both nearest the two picks. `FromFirstPoint=Yes` keeps the first tangent point exactly where it was picked. A radius typed at the second prompt or a third line fixes the circle instead, and a radius that cannot touch both curves is refused (#467).
- **Axis orientation gizmo (native host):** the view cube is replaced by an axis gizmo in the corner of every perspective viewport: six axis end-points that follow that view's camera and light up under the pointer. Clicking an end-point turns the view to look along that axis (clicking it again turns it to the opposite side), and dragging the gizmo orbits the view. Each change is a view step, so view Undo/Redo and named views work as with the other view commands. Parallel views such as Top or Front have no gizmo. It can be turned off in Options > View: Viewports, with `ViewGizmo` or from View > View options, and the choice is kept between sessions.
- **Customizable keyboard shortcuts (native core):** a versioned keymap document models chords by physical key and portable modifiers (`Primary` is Ctrl on Windows/Linux and Cmd on macOS), with strict JSON validation, per-context and per-platform conflict detection, OS-reserved-chord checks and three presets (Narwhal Default, Classic CAD, Blender-friendly). See [the design](docs/KEYBOARD_CUSTOMIZATION.md). The Settings > Keyboard UI and host keymap application are follow-ups.
- **Driving dimension core (native):** the command core can now infer a planar dimension from a picked point, line, circle, arc or curve pair, offer the alternative interpretations for a quick toggle, and solve Driving dimensions locally with a damped least-squares step. Conflicting, redundant, unsatisfiable or non-convergent dimensions degrade to Reference with a non-modal message and leave geometry unchanged. See [the design](docs/DIMENSION_DRIVING.md).
- **FindText (native host):** a typed text is looked for in text objects, leaders and dimensions as they are shown, and in the values attached to block instances, and the objects that hold it are selected. `CaseSensitive` and `WholeWord` narrow the search. Without a match the selection stays.
- **Workspace layout core (native):** a versioned workspace document now saves and loads panel, toolbar, viewport and active-keymap placements as shareable JSON, with strict validation, reset-to-default and pure docking geometry (edge snapping and dock-target detection) in logical pixels so Hi-DPI and mixed monitors need no stored scale factor. See [the design](docs/WORKSPACES.md). The docking UI, palette and Settings panel are follow-ups.
- **File names in any script on Windows (native host, #1341):** a `.3dm` file whose name or folder has characters outside the system code page, such as Chinese or Cyrillic ones, now opens and saves under its own name. Before, Open answered "cannot read".
- **AI approval card step summary (native host, #1601):** the card that waits for your Allow on a staged AI batch now lists what the batch will do — one line per step (operation and object name, with replace/multi-target intent), capped with an overflow count — instead of only the batch label. The card grows to fit the lines; a missing summary falls back to the label alone.

## 0.4.15 — 2026-11-28

Changes since the published 0.4.14 packages:

- **Standard Exit behavior:** an unchanged document closes directly; unsaved work offers Yes/No/Cancel. No intentionally discards without staging a save or recovery copy. Yes uses normal validated Save and closes only on success; cancellation or failed Save leaves the document open. Title-bar close and update approval use the same guarded flow. Saving and host teardown can still take time.
- **Faster first Save:** Rust now hashes runtime identity files without weakening replacement/loaded-image checks. Final packaged cold Save-on-close UI gaps measured 0.32–0.40 seconds on Linux and 0.33–0.34 seconds on Windows under the unchanged one-second check; large-document timing is not guaranteed.
- **Faster everyday interaction:** ordinary object picking uses viewport display geometry rather than rebuilding exact solids; explicit subobject operations retain exact topology. Properties reuse unchanged exact-source information without duplicate inspection. History witnesses avoid redundant checksum work while preserving byte-identical observations and one Undo history. Cold geometry inspection can still pause.
- **Boolean Difference now publishes multiple exact results atomically**, preserving every independent airtight component, attributes, recipes, Undo/Redo and save/reload instead of refusing a valid multi-solid result.
- **Import native projects:** Import accepts `.narwhal` and merges supported objects, units and document resources into the current model. Unsupported resources are explicitly refused before mutation rather than silently dropped.
- **Curve-editing fixes:** exact Near snapping follows the cursor on detailed curves; copied/exploded curves refine their display by chord tolerance and mesh identity. Deleting a curved PolyCurve joint now uses measured reference behavior and exact SDK/Rust operations. Curved joints must currently be deleted one at a time.
- **Linux Picture can place PDFs:** page 1 is rasterized into a persistent reference image with correct visible-page aspect and physical size; multi-page omissions are reported. The AppImage bundles its renderer. This is not PDF vector import. Windows PDF placement remains unsupported. Picture image assets remain external user-data files and should be backed up with documents.
- **More Rust-backed computation:** SDK-qualified PolyCurve sampling, curve/surface offsets, display grids, DXF curve approximation, closed planar area/centroid measurement, mixed curve intersections and coil/cage regrouping. Numerical acceleration is platform- and SDK-qualified; compatibility paths remain where unqualified. Display tessellation does not replace authoritative analytic geometry.
- **Substantial Python-tooling retirement:** Rust replaces public-source export/audit engines and most native qualification orchestration. The last published conversion checkpoint removed 355,711 Python bytes net, including new PR coverage; actual SDK/host tests remain. Publication now refuses transient private editor/build artifacts rather than accidentally including them.

The Linux AppImage and Windows portable EXE are published from tagged source `dd989017d998f2ccacee17e363d0862d3e1df378`. No macOS build is planned for this release. The Windows EXE is unsigned; Windows graphics acceptance uses a software-OpenGL VM, not a physical GPU. Supported AI workflows remain bounded; this release does not claim new unrestricted AI control or accepted whale/taco design quality.

## 0.4.14 — 2026-11-23

Linux x86-64 AppImage and Windows x86-64 portable EXE, both published from tagged source `58b24e8d4e82380bcb34eca596133c9d6e7b0579`. No macOS build is provided.

Compared with the published 0.4.13 packages:

- Added bounded exact-CAD AI modeling with local Review/Build authority, measured receipts, stable-object edits, Undo/Redo, save/reload, local export and separately consented viewport inspection. Supported actions include exact primitives, curves, loft, extrusion, pipe, revolve, booleans and conservative Join/Cap. Join is not a boolean; disconnected singletons remain separate, and Cap requires planar boundaries and verified airtight output.
- Added explicit rational tensor-product NURBS surface patches: degrees 1–7, at most 32 controls per axis and 256 total, positive homogeneous weights and full knot vectors. Inspection can return bounded nets for single untrimmed surfaces; replacement preserves the object UUID. A patch is not automatically a solid.
- Provider replies now allow up to 16 tool calls. Excess call counts and oversized arguments have distinct diagnostics, with one bounded parser-only corrective retry that preserves confirmed work. Conversation budgets and approval boundaries are unchanged. This addresses the diagnosed limit handling, not a verified reconstruction of any particular reported provider trace.
- Accelerated qualified curve sampling, intersections, closest-point batches and memoized Offset previews in Rust, including Polyline/Rectangle sampling where the loaded SDK passes bit-exact parity. Unqualified platforms/SDKs keep their compatibility routes.
- Improved exact imported-solid edits and Library snapshots, installation/update handling and shell context menus. Continued Rust ownership and retirement of superseded Python computational and acceptance code. The Library tab itself was already included in 0.4.13.

Limits: bounded supported geometry is not general trimmed-surface modeling or full reference-application equivalence. Meshes/SubD are not accepted by exact surface Join. General layer/group automation, unrestricted commands and robust aesthetic design quality remain unqualified. The reference-application VM exposed SDK assembly 8.35.26251.13001 but did not reach an active document; initialization/licensing remains unresolved, not a proven license failure.

Both final packages passed source/version/inventory and native admission, exact geometry and save/reload, Library, TracePicture, and AI integration acceptance. Windows additionally passed cold/warm startup, shortcuts and real 0.4.13-to-0.4.14 upgrade/recovery checks with source-qualified MSVC geometry and automation libraries. Windows graphics acceptance used a software-OpenGL VM, not a physical GPU. The external MCP server is currently Unix-only, distinct from Windows in-app AI. Unqualified numerical platforms retain SDK fallbacks. The supervised Cap/display paths refuse unqualified macOS containment. Two known portable-container libm unit-test differences remain; final packaged SDK/runtime parity and admission checks passed. This is an early prerelease, not general cross-platform or design-quality certification.

- Fixed Library snapshots of edited exact solids whose construction history cannot be replayed. Fixed native Gumball editing for supported imported solids with conservative tolerance metadata, and preserved exact snapshot edits across Save/reload without a second Undo history.
- Source: moved exhaustive Unicode and numeric popup acceptance into mandatory Rust tests while retaining actual host callbacks and metadata coverage. [Scope, qualification and Python retirement](docs/RUST_RETIREMENT_28.md).

- Fixed Library capture of grouped imported extrusions: independent exact snapshots preserve analytic masters and source groups without changing the working model. Fixed exact native-extrusion validation and reopening.
- Source: moved all 6,000 captured editor acceptance transitions into mandatory Rust tests; kept thin live-adapter dispatch and necessary host-boundary coverage. Clarified the repository-wide near-zero-Python contribution requirement. [Scope and measured footprint](docs/RUST_RETIREMENT_27.md).

- Fixed empty-space right-clicks on the top toolbar, command bar and left sidebar leaking into unrelated host context menus; retained layer menus, sidebar alternate actions and viewport right-click behavior.

- Source: required Rust nearest-curve search for packed NURBS and original SDK callbacks; exact per-platform captures, real startup admission and bounded actual-work accounting. Moved selection numerical/ABI acceptance from Python into mandatory Rust tests while retaining real-library host checks. [Scope, measured footprint and qualification](docs/RUST_RETIREMENT_26.md).

- Source: retired obsolete shared DXF decoder adapters and the inactive packed import branch, preserving the required analytic reader route and legacy native ABI with independent Rust coverage. [Scope and checks](docs/RUST_RETIREMENT_25.md).

- Source: required Rust DXF reading, planar-loop triangulation and selected live-preview sampling; removed their Python computational copies. Exact platform-specific captures, explicit native admission and Windows-safe probe transport preserve compatibility. [Qualification and measured tradeoffs](docs/RUST_RETIREMENT_24.md).

- Source: required Rust PDF/AI/SVG and DXF encoders, Tween computations and complete startup admission; removed obsolete shared encoder adapters while preserving ordinary file I/O and exact valid output. [Scope and qualification](docs/RUST_RETIREMENT_23.md).
- Source: replaced Python catenary planning and OBJ serialization with required Rust; retired obsolete STL compatibility adapters and corrected raw binary STL name-prefix handling. [Qualification and measured performance](docs/RUST_RETIREMENT_22.md).
- Source: replaced duplicate Python interpolation/coil math and STL codecs with required Rust implementations. STL import validates destination coordinates before geometry publication. See [qualification and tradeoffs](docs/RUST_RETIREMENT_21.md). These changes are not retroactively included in 0.4.13 downloads.
- Updated release links and contributor/issue guidance: Rust-first computation/tests; unmaintained macOS downloads are no longer promoted.

## 0.4.13 — 2026-11-14

Linux x86_64 AppImage and Windows x86_64 portable EXE, both published from tagged source 95b8decd45384307849add7c47ea6e57372367d4. macOS is not part of this release.

### Library and project workflow

- New **Library** tab: save selected geometry as reusable exact project assets with thumbnails, organize categories, search and tags, and click or drag assets into a viewport. Import/export `.narwhallib` collections to share libraries.
- Native `.narwhal` Save and Open use Rust-owned background job coordination. Loads validate before replacing the scene; cancelled or superseded requests cannot publish a stale document. Foreign-format imports, thumbnail rendering and some geometry publication still run on the main thread.
- Background AutoSave and crash-recovery prompts help recover the newest available session copy after an unclean exit. Edits made during a save keep the document marked modified.

### Commands and interaction

- Fixed ProjectToCPlane failures, repeated Trim operations, and copies of grouped objects, including Gumball Alt-copy creating independent groups.
- Corrected moved-object picking, crossing selection and fillets on joined curves.
- Print and Export follow document units; SVG dimensions and DXF unit metadata are preserved. Plot line widths remain in millimetres. Cached print geometry reduces repeated preview work.
- Zoom 1to1 uses the parallel-view projection and display scale (96 DPI when no explicit DPI is available). Perspective 1to1 and Zoom Dynamic report their unsupported state instead of pretending to work.
- Added the Picture EdgeMidpoint placement option. The previously released TracePicture helper remains included.

### Rust implementation and regression coverage

- Moved more curve sampling, preview, snapping, arc-length inversion and Rebuild/Blend calculations into Rust, preserving exact curve/solid geometry rather than replacing it with display meshes.
- Rust now owns additional coordinate, unit, formula, bearing, SVG-path, alias and macro parsing. Replaced duplicate Python computational engines and migrated their regression corpora into Rust tests; necessary host/UI/kernel integration remains.
- Added exact-bit regression, malformed-input, routing and mutation checks. Platform-specific sampling paths remain qualification-gated; Linux source validation alone does not certify Windows runtime behavior.

This remains an early prerelease. Advanced command options and some performance problems remain open; background I/O does not promise zero pauses for every document.

## 0.4.12 — 2026-11-09

Linux and Windows patch release for 0.4.11. The Linux AppImage and the Windows portable EXE are both built from the tagged v0.4.12 source. No Apple Silicon Mac build has been made for this line.

- **TracePicture works in the AppImage and the Windows EXE.** In 0.4.11 its tracing helper was only in source builds, so in the packages the command said the helper was missing.
- The picture tracer is Narwhal 3D's own `narwhal-picture-trace` helper (`native/picture_trace`). Its VectorCraft license texts and the license texts of its statically linked Rust crates ship in `licenses/`.
- Release checks now run the packaged tracer on a real image, and release acceptance traces a placed picture into closed curves inside the extracted AppImage and EXE, so a missing or broken tracer fails the release instead of shipping.

## 0.4.11 — 2026-11-09

Linux and Windows release. The Linux AppImage is built from the tagged v0.4.11 source; the Windows portable EXE from commit 25572ef7…, which adds one Windows-only Save fix. No Apple Silicon Mac build has been made for this line; the 0.4.8 DMG remains on its release page. Changes since 0.4.10:

### Saving, opening and stability

- Saving a `.narwhal` project no longer refuses the document. If an object's stored construction history or display copy can no longer be proven to match its exact solid (for example after Gumball moves, scaling or a viewport redraw), Save rebuilds that history or display copy from the exact solid and saves. An object whose solid still cannot be validated is kept as its visible geometry, honestly marked as not exact, and named in the Save message. If the project still cannot be written, an interchange `.3dm` copy is written beside it and named in the error.
- Every object Save has to repair is fixed in one pass rather than one at a time (measured: the first Save after moving four solids in a 44-object project, 180 s → 64 s). Open no longer repeats a runtime-identity check for every solid (13 s of a 44-object Open).
- Fixed a crash: closing a Save As dialog on X11 could raise a `BadWindow` error that terminated the application. X11 protocol errors are now logged instead.
- Older projects, including ones saved by earlier 0.4.x builds, continue to open.

### Commands

- FilletEdge gains ChainEdges (AutoChain, ChainContinuity, Direction, AngleTolerance and GapTolerance). Curvature continuity is not built yet and says so.
- New TracePicture: trace cut curves around a placed picture's artwork, with transparency or a picked background colour, an offset (default 0), and a minimum hole size. Its tracing helper is built by the source setup but is not in the AppImage or EXE yet; there the command says so and does nothing.
- New curve Rebuild window showing the original point count and degree.
- New commands and options: JoinCopy, ClearUndo, HideSwap, LockSwap, Mirror Object, Scale Rigid (per object), Rotate UseLastCenter and Rotate3D UseLastAxis, OffsetSrf ThroughPoint, Purge Groups, HandleCurve AutoClose, Intersect InfinitePlane, Ellipse Vertical, Arc ThroughPoint and Midpoint, the Units option on Radius and Diameter, Divide's Split, DeleteRemainder, MarkEnds and GroupOutput, Parabola3Pt Mode=Focus, and InsertKnot Midpoints.
- Offset handles cusps and sharp corners on fitted curves and reports why an offset is refused.
- Trim cuts at the ends of overlapping curves and records how each cut was chosen.
- BooleanDifference keeps the cutting objects by default (DeleteCutters=No).
- ExtrudeCrv and Gumball extrusion accept a mix of closed and open curves: closed curves become solids and open curves become surfaces.
- InterpCrv closes through its picked points.
- MoveEdge, MoveFace and Shell pick the edge or face under the cursor.
- Sketch curve previews draw in the current layer colour, and Circle previews were corrected.

### Selection, display and interface

- A click selects only what is inside the pick area and visible at that pixel. Objects hidden behind other geometry, or visible elsewhere in the view, no longer appear in the selection popup.
- Clicking a group selects the whole group without a popup; Shift-click still reaches its members.
- Pictures with PNG transparency draw transparent instead of black.
- New View > Interface Scale setting, remembered for the next start.
- Bug Report gains "Monitor usage (local)", off by default: it records command durations, failures and interface stalls to a local file. Nothing is uploaded, and no geometry or document content is recorded.
- The welcome window shows again for source launches.

### Performance

- Faster snapping, hover and clicks on large solids: snap sources and solid parts are cached per exact solid, hover culls hidden parts (measured 214 ms → 4 ms), and clicks after a selection change reuse their candidates (about 580 ms → 35 ms).
- Moved into Rust: NURBS curve-pair intersection (Trim, Split, Fillet, CurveBoolean, Extend; 50–100× faster), the Near snap's nearest-point search and the closest-point checks on circles, arcs and lines, batch closest-point queries for Rebuild, closed periodic interpolation, planar face fills, unit scales, discrete object snaps, Gumball handle picking and the Curve control-point preview.
- Display meshes for extruded traced outlines are much faster (13 s → 0.2 s).

### For contributors

- A fresh clone can be set up, launched and tested (`scripts/bootstrap_dev_linux.sh`, `scripts/setup_dev_native.sh`), with `scripts/run_suite.sh` to run one suite and `scripts/fast_checks.sh` for a quick check.
- An AI contributor guide and assistant/MCP capability notes were added.

## 0.4.10 — 2026-11-02

Linux and Windows patch release for 0.4.9. The Linux AppImage and the Windows portable EXE are published for 0.4.10. No Apple Silicon Mac build has been made for this line; the 0.4.8 DMG remains on its release page.

- Fixed: in the 0.4.9 AppImage, a large solid such as a Torus stopped every following command (for example Curve) with `native observation serialization failed or exceeded limit`. The package lacked the exact-save helper, so solids were stored as triangulated stand-ins that exceeded the document observer's limits.
- The Linux AppImage now includes Narwhal's exact-save helper, statically linked with openNURBS. Solids are stored as exact Breps in the document and in saved `.3dm` files, and the bounded multi-section Sweep1 route works in the package. The openNURBS license text ships in `licenses/openNURBS-LICENSE.txt`.
- The Linux package gates now verify the packaged helper, and release acceptance exercises a large solid in the extracted AppImage without any developer override.
- Windows: the portable EXE was added to the 0.4.10 release on 2026-11-04 from source f1ca720d…, with the qualified document observer and the exact-save helper.

## 0.4.9 — 2026-11-02

Changes since the published 0.4.8 release. The Linux AppImage is published for 0.4.9. Windows and Apple Silicon Mac packages for this source are not published yet: the document-observer runtime qualification exists for Linux only, and the release packaging refuses to assemble Windows or Mac without it. The 0.4.8 Windows and Mac packages stay on their release page and are unchanged.

### Command behaviour

- Fixed behaviour and live previews across a large set of commands, including Box, Point, Sphere, ArrayPolar, Helix, Angle, Distance, Orient, Area, Array, Offset, Revolve, Split, drawing, selection and setting commands.
- Added live previews for Pyramid, Torus, Tube, TruncatedCone and Ellipsoid.
- Tapered Pipe builds an exact cone, or an exact swept face with the default blend. The default blend's S-curve law is a Narwhal 3D choice that has not yet been verified against the target CAD behaviour.
- Toolbar and flyout variants now run their command macros; for example, Line from midpoint runs Line with BothSides.
- Setting menu items toggle or prompt for a new value.
- MoveEdge and MoveFace take a selected edge or face; Extend works to boundary objects; Fillet and Chamfer behaviour was corrected.
- AddToGroup, Parabola3Pt direction rules, Polygon Star and Mode, Circle Vertical, Ellipse Diameter and FromFoci, Rectangle and Plane Vertical, Plane 3Point, and Line Perpendicular or Tangent to picked curves.
- Thirteen toolbar variants still report "not implemented": Line normal, Line perpendicular to two curves, Line tangent to two curves, Conic tangent and perpendicular, Circle around curve, Ellipse around curve, Circle through fitted points, loose Project, and BlendCrv Edges. CPlane View, Rotate, Object, Undo and Redo are also not built.

### Other changes

- Move document registry and snapshot tracking into the Rust application core.
- Retire duplicate Python engines and require qualified native application cores.
- Introduce persistent Rust document-session ownership for user text.
- Reviewed in-process Rust acceleration for nearest ACI colour queries and larger
  print-width files, preserving Python validation/I/O and complete compatibility
  fallbacks. Tiny files and cheap exact-colour lookups avoid FFI overhead.
- Refuse text wrapping that cannot progress instead of growing spans indefinitely.
- Keep unregistered native experiments out of exported UI source bundles.
- Track verified command-behaviour findings and remaining exact Divide/Rotate/Arc
  gaps in [the review](docs/reviews/2026-10-30-rust-research.md); these are not all
  implemented commands or changes to existing 0.4.8 release assets.

## 0.4.8

Changes since the published 0.4.7 release. Linux and Windows shipped first; an Apple Silicon Mac DMG was added to the same release on 2026-10-30. There was no 0.4.7 Mac release. See the GitHub release for platform-specific source revisions and qualification notes.

### Release highlights

- Revised welcome/inspector UI, including the Version/update section, refreshed icons, role-aware AI messages and centered AI/Bug Report action labels.
- Automatic selected-object metadata for AI messages, remembered provider-scoped sharing permission with Settings revocation, and explicit OpenAI Responses API support.
- A tool-capable model can request one new world-aligned analytic box/cube. Creation requires separate human approval, a one-use Rust gate and a valid document/Undo boundary; other modeling execution remains unsupported.
- Polygon directional preview/count-memory fixes and bounded CageEdit safety improvements. Full CageEdit deformation parity is not claimed.
- Windows gains a managed portable-EXE format with verified per-user payload caching and outer-executable update staging. The portable ZIP remains available for compatibility with earlier updaters.
- Native window artwork is rebuilt from the current Narwhal logo. The automation library is included in Linux and Windows packages; the external MCP server remains Unix-only.

CageEdit, advanced surfacing and unrestricted AI modeling remain incomplete. Windows packages are unsigned; the Mac preview is ad-hoc-signed but not notarized and needs explicit Gatekeeper approval. Physical GPU coverage remains limited. Corel multiversion conversion is unavailable on Mac.

The Mac addition uses source `93dcc8c985926cd6305a5ef75919209a9318e388`, preserving the original Linux/Windows tag. It includes bounded document-worker containment, a compatible same-version NumPy wheel, relocation-safe bytecode caches and Metal-aware Welcome readiness. Native macOS15 acceptance passed document round trips, GPU rendering, Gumball, launcher readiness and unchanged signed-package inventories.

### Added

- The opt-in read-only MCP entrypoint supports both **2025-11-25** initialization and **2026-07-28** request-local metadata/discovery. Nine bounded metadata reads share Rust schemas with the in-app assistant. Both eras have Linux visible-startup, document-replacement revocation and disconnect/app-survival acceptance. Arbitrary existing-app attachment, Windows transport and mutation tools remain unavailable.
- The AI panel uses native bounded conversation/tool-call policy, explicit metadata-read consent, correlated continuations, logical timeouts and stale-response invalidation on New Chat, settings or document replacement. Circle requests remain proposal-only; the separately approved additive box flow is the only enabled modeling action. Chat Completions-compatible, Anthropic Messages and explicit OpenAI Responses providers are supported. Physical HTTP cancellation is not guaranteed.
- Source builds with the optional exact-Brep writer accept a bounded **2–4-section Freeform Sweep1** route through names or individually ordered whole-curve picks, with direction-alignment markers. That writer is not redistributed, so this route explicitly refuses in the current binary packages. Physical station mapping, source UUID/content checks, one exact open rational result, Undo/Redo and project/STEP verification are covered in the source configuration. Unordered batch picks, multi-section components, arbitrary profiles and multi-section Roadlike remain explicitly unsupported. Existing single-section components and Sweep2 routes are preserved.
- Integrate the bounded Rust/OCCT parallel-section surfacing backend through the internal `bridge.sweep1_parallel` API, with exact master/document/recipe transforms and fresh-process `.narwhal`/`.3dm` round trips. Required-native focused integration passes 17/17. This is not generic multi-section Freeform/Roadlike Sweep1 and is not exposed as a Sweep1 UI option.

### Changed

- The existing AI Assistant Settings button opens a small side-anchored popup, without a new trigger or full-window backdrop. Provider/model discovery, manual IDs, environment-variable credential names and preferences reuse existing services; saved/live settings match after normalization. Focused popup checks pass in normal and narrow windows; discovery transport was mocked, not provider reliability-certified.
- FilletEdge held drags coalesce current section previews instead of rebuilding full fillet solids for each motion. Release validates the latest radius exactly once; later command acceptance reuses that candidate. Section preview is not a validated solid, and failed final validation cannot commit an older candidate.
- Gumball extrusion uses a reusable GPU display guide during held motion and builds exact manufacturing geometry once on release. Focused circle/annulus acceptance retains caps, holes, recipes and one Undo; the guide never becomes document geometry. Preview timing is measured to current-value draw submission, not GPU completion or a universal frame-rate guarantee.

### Fixed

- Portable Windows updates detach without retaining scheduler pipe handles and correctly recognize an already-exited launcher while Windows still retains its process object.
- Welcome completes its loading state after slow startup when the native presentation watchdog fired before the final layout was ready. Both signals are required; an incomplete watchdog frame alone does not announce readiness.
- Guarded surface publication rolls back only its own document/display/master allocations, including auto-renamed meshes. A surviving external edit stays dirty and undoable rather than being hidden by a failed Sweep1 record.
- Refuse self-intersecting prism results rather than relying on closure alone.
- Adapt native Point3d samples in overlap component picking.
- Validate actual decoded multi-resolution ICO images, alpha coverage and corruption instead of using compressed file size as a quality proxy. Restore the existing Undo regression to the current context/model names without removing its assertions.

- FilletEdge grip clicks now open command-line radius input, while a deliberate drag adjusts the radius until release. Enter, numpad Enter, Space and right-click accept the radius subprompt without prematurely committing the whole fillet. Escape restores the current adjustment, and invalid values remain correctable without committing a stale preview.
- FilletEdge's displayed prompt and clickable options now follow edge selection, handle editing and radius input instead of continuing to display the initial selection step.
- Cancel or invalidate held Gumball extrusion guides before release, preventing a canceled drag or changed source from producing an extrusion. The complete focused preview integration passes 98/98; this is not the full project gate.
- Keep Trim's held drag rectangle visible in cutter and remove-parts stages, redraw it during empty-space motion, and clear it on release/Escape. Existing held-motion trimming is preserved; this does not introduce rectangle-based part removal. Focused GUI checks pass 189/189, with legacy drag checks 19/19.

## 0.4.7 — 2026-10-27

Changes since historical public v0.4.6 (`5a40d6d1eee16b26f4e6b5714862c711cafad797`). Release assets are named `Narwhal_3D-0.4.7-x86_64.AppImage` and `Narwhal_3D-0.4.7-Windows-x86_64.zip`. Both use public source revision `94534c954dc77f1f1d22f2be6064bedcc8cd1f5b`, source epoch `1793144099`; the release tag stays on that asset-build revision. This documentation follow-up does not repackage the assets. See [checksums and sizes](docs/technical-reference.md#release-source-and-integrity); platform evidence and remaining limitations follow.

### Added

- Loft now lofts any number of curves in the order they are picked, with a Style option: Normal, Loose, Tight, Straight and Uniform. Before, it lofted exactly two curves with a ruled surface and had no options. Normal, Tight and Uniform pass through every curve with chord-length, square-root-chord or uniform spacing, as the reference API defines them. Every result is an exact NURBS surface that can be moved, booleaned after capping, and reloaded.
- Loft aligns its curves automatically. A curve drawn in the opposite direction, or a closed curve whose seam starts elsewhere, no longer folds or twists the surface.
- SrfPt creates a surface from three or four corner points: the exact bilinear patch through four corners, or the exact triangle when Enter is pressed at the fourth.
- CageEdit deforms curves, points, meshes and untrimmed surfaces with a bounding-box control cage. PointCount and Degree can be set per direction. Dragging the cage's points with the normal point tools reshapes every captive object. Only control points move, so a captive circle stays an exact rational curve with the same degree, knots and weights. Each edit is computed from the original shape, so repeated edits never accumulate error. Trimmed surfaces, polysurfaces, solids and the Line, Rectangle and Box control objects say they are not implemented yet.
- The cage volume, loft section alignment and corner checks run in the Rust core. CageEdit has no Python copy of its math: without the Rust core it says so instead of running slowly.
- Sweep1 and Sweep2 accept exact Segment/Edge inputs for both rails and sections. Loft, EdgeSrf and PlanarSrf share the same non-destructive component selection: source curves, surfaces and solids are not split or replaced with viewport meshes.
- FilletEdge supports independent start and end radii on supported edges, with exact kernel geometry and replayable recipes. Radius handles support scalar and endpoint drags and numeric editing; cached section arcs remain available with Preview=No. Invalid candidates are rejected rather than committed. Unequal radii explicitly refuse unsupported closed or multi-edge tangent contours.
- Theme and visibility preferences can be changed in the interface and restored on the next launch. The selected tool category and inspector tab, viewport-tab visibility, Grid Snap, Ortho, object snaps, Gumball settings, AI provider/selection choices and Print settings also persist. AI preferences store the credential environment-variable name, not the secret value; document units and tolerance remain document settings.
- Sidebar tools have authored multiline tooltips describing primary actions, alternate actions and flyouts, with pointer anchoring, a 120 ms hover transition and separate arrow hover feedback.

### Changed

- Redesigned the workspace around a shared light/dark palette: slate chrome, light panels and a grey viewport by default, or charcoal chrome and panels in dark mode. The command line sits in a rounded, framed box; viewport titles use rounded chips with a blue active-view accent. Menus, controls, checkboxes, tooltips and status-bar chips use the same semantic colours. Readability checks retain the 4.5:1 small-text contrast requirement in both themes.
- Tool categories now use a full-height clickable strip and a matching drop-down above the contextual left toolbar. The tool list has a visible draggable scrollbar when it overflows. The inspector has a labelled tab rail; Layers has search, add/more controls, visibility and lock controls, and row menus. Object snaps use a headed list with real checkboxes.
- Bug Report, AI Assistant, AI Settings, Print controls and the native welcome window follow the chosen theme. The physical Print page stays white in either theme.
- The File menu and viewport menu use flat, grouped layouts. Display modes are listed directly with the current one marked. Unavailable actions can be hidden; when shown, they remain visibly unavailable and explain the limitation instead of pretending to work.
- Viewport menus open only from the title arrow. Double-clicking a title or using the corner control maximizes/restores the viewport while preserving camera, CPlane and display state.
- The status bar uses consistent toggle chips, a fixed coordinate slot and an Absolute Tolerance readout with a native menu.
- Gumball removes the mid-plane scale square and passive tooltips. Shafts avoid extrusion balls, and filled caps draw above shafts so the controls remain distinct.
- Release tooling records and verifies the new native UI patch inputs. The Windows engineering builder can explicitly rebuild a cached runtime; resume-packaging rejects missing or stale native provenance rather than treating an old executable as current.

### Fixed

- PlanarSrf, ExtrudeSrf and EdgeSrf command checks now run in the test suite. They had silently stopped running, which hid a test that named its surface after a command option.
- Restore Delete and command-field editing in the redesigned shell.
- Gumball-created curve extrusions now scale correctly after being displayed. Nonuniform transforms operate on a detached exact master without inherited display triangulation; source geometry, smooth surfaces, recipes and Undo remain intact. Refused or failed Gumball transforms report the failure instead of claiming a successful scale.
- Keep startup viewport layout and title-chip padding correct at higher interface scales instead of producing stray viewplanes or mismatched title hit areas.
- Draw tooltips and popups after native area borders through a window-level overlay, eliminating seams when an overlay crosses viewport boundaries.
- Filter finite CPlane grids in pixel space and use the same antialiasing path for preview and committed lines. Correct UI PNG colour-space handling and scaling.
- Ctrl+Shift component picking accepts openNURBS point coordinates and preserves pick order, so sequential rail and section choices reach the command correctly.
- Start the layer colour picker's HSV Value at 255 and leave the layer unchanged until the colour is confirmed.
- Include SrfPt in the representation audit without exemptions; focused audit coverage includes all six geometry gates.

### Packaging and platform limitations

- The Linux 0.4.7 AppImage has been built and its inventory verified. All 290 bundled ELFs require at most GLIBC 2.28, below the GLIBC 2.35 release ceiling. The portable runtime and welcome contain the current native UI patches; the separate GLIBC 2.43 source-development executables must not ship.
- Final Linux source release gates, including the full suite, and AppDir/extracted-AppImage verification passed. Actual shipping-archive NVIDIA/OpenGL acceptance passed Gumball mouse extrusion then scale (24/24), rendering (47/47), preferences write/restore (183/193 checks), window overlays (105/105), component/fillet interaction (74/74), and shell interaction (73/73). All 28 meshed-master transform/round-trip combinations passed; clean-copy and overlay mutations went RED, then restored paths passed. The package inventory and archive digest stayed unchanged. Pristine Ubuntu-desktop and optional GPU-backend acceptance remain open; the AppImage is unsigned.
- Windows remains an unsigned, portable early preview, not an installer. The 0.4.7 engineering build completed using a verified, unchanged native runtime; directory and ZIP verifiers passed. Actual extracted-final-ZIP WinBoat acceptance passed Gumball mouse press/drag/release (24/24), preferences write/restore (184/194 checks), window overlays (112/112), all 28 meshed-master transform/round-trip combinations, and all six representation gates. GUI acceptance used temporary Mesa llvmpipe software rendering, not a simulated UI; it is not physical-GPU certification. The temporary driver was removed and the exact package inventory restored; no test driver ships. Physical-GPU acceptance, complete internal PE identity cleanup, installer/file associations and optional signing remain open.

## 0.4.6 — 2026-10-24

Changes from 0.4.5:

### Added

- Make points, edges and faces movable on every kind of solid. Moves were refused on cylinders, cones, tubes, extruded circles and ellipses, spheres, tori, and any face with a hole.
  - A wall that closes on itself through a seam is rebuilt as the exact ruled surface between its rims. A cylinder whose top slides sideways becomes an exact oblique cylinder.
  - Faces with holes are rebuilt as one smooth surface that keeps every hole.
  - Cone tips and sphere poles move, stretching the surface smoothly.
  - A move that carries every vertex translates the solid exactly.
  - Moving a circle's single point carries the whole circle.

  A test covers 20 kinds of solid with every part moved in six directions (2,094 moves). The one remaining refusal is a sideways ellipsoid pole stretch, which OCCT's self-intersection check cannot certify for that surface.
- Make points, edges and faces movable on open surfaces and polysurfaces, not just solids. Planar surfaces (with or without holes), lofts, edge surfaces, Sweep1, Sweep2, open pipes, open extrusions, open cones and partial revolves previously refused every move. Each edit is sewn back together and must keep the same boundary. A curved wall between two rims keeps its curvature when one rim moves: moving the end of a bent pipe no longer straightens the tube, and moving the rim of a revolved arc no longer flattens its bulge. A new test covers 15 kinds of surface (1,008 moves).
- Make Revolve exact. A revolved curve is now an exact OCCT shape with a `revolve` recipe, so it can be moved part by part, booleaned, exported and reloaded exactly. Before this it was a display-only surface with no kernel shape. A full turn of a closed profile becomes a closed solid; a revolved rectangle is two planes and two cylinders with the exact ring volume. An open cone (`Solid=No`) is now an exact revolve as well.
- Move every point, edge and face of extruded profiles with any number of segments. Previously caps with more than six edges were refused, so extrusions of profiles with arcs, such as a keyhole, could not move anything across the cap plane. Arcs that continue each other tangentially keep their tangency when a shared point moves.

### Changed

- Finished moves are certified best-first, which brings a lifted fillet face from 9 s to under 1 s.
- Edge-length and volume measurements use adaptive integration, which is accurate for rational B-splines.
- The Revolve command reports a clear message instead of failing when a curve cannot be revolved exactly.
- Every native Narwhal component in the AppImage is now built in a glibc 2.28 container, so the whole package requires at most glibc 2.28 (0.4.5 needed 2.35 for some components).

### Fixed

- Route curved faces, edges, and vertices on exact extrusion solids through the certified Rust/OCCT local-move core instead of obsolete recipe-specific blanket refusals.
- Move vertices out of six-edge extrusion caps by rebuilding one exact composite NURBS cap from all six real boundary curves; no triangular or planar subdivision is introduced.
- Prevent six-edge point edits from freezing the window on first release by trying the topology-oriented exact partition before the exhaustive fallback; the reported exact solve drops from about 14 seconds to 2 seconds.
- Rebuild a six-edge cap lifted by a point edit as one smooth exact bicubic NURBS height field over the original cap plane instead of a folded composite patch. A new Rust solver fits the surface; OCCT builds the exact face with planar p-curves and edge tolerances that are re-measured to bound the true surface gap. Multi-span curved edges attached to the moved point now bend smoothly along their whole length instead of kinking in their last span. On the reported model the cap area matches the reference result within 0.1%, and the edit commits in about 1.2 seconds instead of 3.6.
- Keep sequential point edits on a curved cap smooth and fast. A cap that is already a fitted surface is now refit over its original plane, which is recovered from its unmoved straight edges. Before this, a second point on it could not be moved, and moving the first point back folded the cap and took 7–15 seconds. The fitted cap now stays on one side of its curved edges, so the solid check no longer stalls (one edit took 139 seconds). Edge tolerances are measured against the part size and no longer grow with each edit. Lines and arcs on the cap stay analytic. A saved model whose edit history was recorded by an earlier build still rebuilds its exact geometry, because each moved point is matched by its exact position.
- Lifted arcs on an extruded cap now rise with continuous curvature, so the rebuilt cap meets them closely, and translated arcs keep their identity check through an accurate arc-length measure. On the reported multi-arc model all 400 checked moves succeed.
- The welcome window's update check no longer gives up after four seconds on a slower connection (it failed about half the time on an ordinary home connection), and a failed check now logs its real cause, such as a DNS, TLS or timeout error.
- Restore live Gumball extrusion previews after the direct-edit preview optimization removed a shared throttle constant; unexpected candidate failures now stay inside the drag and no longer poison the modal operator.

## 0.4.5 — 2026-10-23

Changes from 0.4.4:

### Added

- Add exact Rust/OCCT local movement for all box faces, edges, and vertices, repeated edits of the resulting curved NURBS solids, axial cylinder caps, and axial circular cylinder rims.
- Allow Sweep1 and Sweep2 rail prompts to select exact analytic/NURBS edges directly from surfaces and solids without converting rails to viewport meshes.
- Apply Grid Snap to Gumball translation independently of Snappy/Smooth object snapping, including native U/V/W lattice snapping for free three-dimensional Perspective movement.
- Check GitHub releases asynchronously after the native welcome window paints, show concise release news, and offer an explicit SHA-256-verified update action. AppImages replace atomically; Windows portable updates validate and stage the ZIP, wait for Narwhal to exit, and retain rollback recovery.

### Changed

- Use a complete prospective boundary wireframe—not an expensive rebuilt shaded solid—for point, edge, and face drag previews; exact geometry is solved once on release.
- Display only real analytic BRep boundary curves after solid-part edits; remove the experimental fake midpoint U/V surface lines.
- Prefer a smooth exact direct-edit result whenever one exists, while accepting a real NURBS crease only when the requested edit has no smooth candidate and all exactness, topology, validity, self-intersection, and airtightness certificates pass.

### Fixed

- Restore live drag previews for points, boundary curves, and faces; edge movement stretches every incident real boundary from both moved endpoints.
- Keep Grid Snap from flattening point/edge/face movement onto the bottom plane in Perspective, snap Gumball translation by grid increments, and allow axis-constrained height stages such as Box to complete.
- Prevent a point-edited solid followed by Gumball scaling from entering OCCT's crash-prone optional `ShapeFix_Shape` recognition pass; the exact transformed NURBS must still be valid and airtight.
- Rebuild deferred Scale1D, Scale2D, and Scale3D commits from canonical double-precision drag state instead of accumulated float32 preview matrices.
- Keep exact `local_move` results editable on subsequent operations instead of reporting a generic curved-solid limitation.
- Move faces, edges, and vertices on repeatedly edited and selectively filleted curved NURBS solids through the certified native OCCT core, with valid airtight results and deterministic recipe replay.
- Move points, boundary curves, and the whole surface of standalone one-face Sweep1 BReps, preserving one valid exact face and honestly reporting that an open surface is not airtight.
- Resolve selective fillet/chamfer edges by persisted geometric signatures rather than unstable topology indices.
- Close sub-tolerance UV trim endpoint round-off in the source-built `.3dm` BRep writer while preserving exact 3-D edges and surfaces.
- Load source-built Rust cores from normal development launches when packaged runtime copies are absent.

## 0.4.4 — 2026-10-22

### Fixed

- Restore the native welcome window in both Linux and Windows packages. The 0.4.3 assemblers omitted `narwhal-welcome`, and the Windows launcher bypassed it entirely.
- Route normal Windows startup through `narwhal-welcome.exe` with the adjacent runtime/bootstrap contract while retaining direct deterministic headless/version test routes.
- Require and marker-verify every resolver-backed native component: Linux and Windows packages now each fail assembly unless all 9/9 mandatory native libraries/helpers are present.
- Expand package completeness checks across application and launch source, icons/resources, licenses, locked Python distributions, document/project workers, launcher entry points and explicitly named optional exclusions.

### Measured startup note

- Winboat measured the deterministic headless package at 4.08 seconds after deleting application bytecode and 2.03 seconds immediately warm. Release packages continue to exclude generated `.pyc`; the restored welcome presents native feedback while the runtime initializes and waits for the UI-ready marker before fading.

## 0.4.3 — 2026-10-22

### Added

- Add exact NURBS `Helix`, variable-radius/flat `Spiral`, rational `Conic`, exact quadratic `Parabola`/`Parabola3Pt`, rational `Hyperbola`, tolerance-qualified `Catenary`, `CurveThroughPolyline`, `CurveThroughPt`, `TweenCurves`, C1 `HandleCurve`, and `CurveThroughSrfControlPt`, with live previews and explicit refusals for unsupported construction modes.
- Add `Snap`, `SetSnap`, and `SnapSize`; Grid Snap is computed in Rust on each viewport's active CPlane, yields to exact object snaps, is bypassed by typed coordinates, and can be suspended with Alt.
- Add an AI Assistant panel with bounded selected-object context, transcript/input state, asynchronous OpenAI, Anthropic and OpenAI-compatible transport, model discovery, local-server support, timeout/size limits, and environment-variable-only credentials. It does not execute model-proposed commands.
- Add a Finder-runnable macOS build/evidence collector that returns separate sanitized Build and Report archives. It remains an unsigned, unnotarized source build rather than a Mac release.
- Add native Windows Explorer Open/Save dialogs and Yes/No/Cancel message boxes. Open, Save/Save As, Import, Export, Picture, command Print and print-dialog output all use the centralized Windows backend.
- Add a native MSVC build/package path for the Rust exact-geometry core against pinned OCCT 8.0.1 wheel DLLs, including a real airtight BinTools move probe.
- Add amber command-option activation letters derived from the same key map used by matching; alphabetic shortcuts are visible and digits remain numeric input. Thanks to EXOgreen in PR #21.
- Add Space-to-repeat for the last command when the command line is idle and empty; Space remains literal while typing or during a command. Thanks to EXOgreen in PR #20.

### Changed

- Rework `FilletEdge`/`ChamferEdge` into direct 3D edge selection with Shift-add/Ctrl-remove, tangent-contour disclosure, transient highlights, radius grip/label, exact cached preview, and second-Enter commit—never a mesh fallback.
- Move curved B-rep face/edge/vertex editing into a Rust-owned OCCT ABI with exact BinTools payloads, generation-checked edit sessions, LIVE preview certification and stricter COMMIT certification. Unsupported or crease-producing edits refuse explicitly.
- Improve measured native curved-part updates from roughly 1.38 s to 542 ms for faces and 1.13 s to 240 ms for five-edge live updates; vertex live updates measure roughly 140–190 ms.
- Preserve tangent boundaries between distinct fillet faces in Shaded mode while still hiding same-face periodic seams.
- Extend exact planar-face movement through nested fillet recipes by changing the underlying primitive and replaying exact modifiers.
- Preserve modern DXF SPLINE geometry, source layers, true RGB colours and physical inch/mm size through Import/Export; DXF Print emits exact cubic SPLINE entities instead of polylines.
- Extend CDR v15 reading for metadata-less packages, page-size recovery, nested group transforms and correct outline semantics.
- Emit genuine compressed nine-entry CDR v15 packages accepted by real CorelDRAW, with correct document/layer graphs, physical units, previews, Hairline output, object bounds, and black no-outline registration fills.
- Move command-prefix/fuzzy completion, coil planning/previews, large curve interpolation, Catenary planning and surface skinning into measured-winning Rust paths while retaining complete compatibility fallbacks where specified.
- Keep direct packed OBJ/DXF consumption and compatible-tween native generation disabled where complete materialization did not clear the project's 10% production threshold.
- Generate complete audited public roots containing the geometry/platform/Grid Snap sources and focused tests while excluding binaries, targets and private fixtures.

### Fixed

- Fix sequential viewport selections for `TweenCurves`, `CurveThroughSrfControlPt`, and `Offset`, including preselected-first workflows.
- Prevent selected-object control points and overlays from leaking onto Print preview sheets.
- Center the native welcome window on the application's actual monitor, including negative-origin multi-monitor layouts.
- Make Windows document validation workers distinguish Blender from embedded `python.exe` and preserve structured refusal reasons.
- Make resumable Windows builds reuse an already verified pinned OCCT checkout offline and report success only after the final package ZIP is inventoried and hashed.

### Packaging and known limitations

- Publish Linux x86_64 AppImage and unsigned Windows x86_64 portable ZIP from one audited source root. Windows signing, installer/file associations, complete internal runtime PE resource replacement, and physical-GPU/real-window acceptance remain open.
- The Windows portable package includes native document, CDR, supervisor, selection, Grid Snap/pure, Explorer-dialog/platform, and exact geometry components.
- The macOS helper remains source-only; no macOS binary is published.

## 0.4.2 — 2026-10-19

### Added

- Add the dependency-free Rust pure-core source and package its measured-winning paths on Linux and Windows.
- Add the built-in `.narwhal` project format: a Rust-validated atomic container with the complete document payload and checksum-protected exact OCCT BReps for every analytic master. `.3dm` remains interchange.
- Add pinned multi-version CDR support and opt-in v17 Export/Print through the supervised bundled Rust helper.
- Add an experimental macOS 14+ source-build kit for Apple Silicon and Intel contributors; it remains unsigned, unnotarized, native-architecture-only, and unaccepted as a release.

### Changed

- Fuse STL parsing and first-seen vertex welding in Rust for large mesh imports, measured 3.8–4.3× faster at 1k–100k triangles.
- Batch exact-curve coarse pick projection in Rust, measured 2.02× faster while retaining exact curve refinement.
- Return compact native snap-reach indices, measured 9.65× faster on 11,325 cached entries with 16 nearby hits.
- Resolve native discrete snaps before Near fallback, avoiding about 121 ms of unnecessary exact refinement on the measured 270-target mixed-mode hit.
- Keep packed SVG Import experimental because complete curve construction improved only 3–7%, below the required 10% production threshold.

## 0.4.1 — 2026-10-16

### Added

- Add a native startup welcome window with New-model unit choices, Open, Recent Files, About, immediate close, interaction pinning, and ready-state progress.
- Add a checked Rust CorelDRAW v15 reader/writer so supported `.cdr` Import, Open, Export, and Print no longer require external software.
- Preserve CDR source layers, per-object colours, ordinary plot widths, and exact 0.003-inch Hairline; use TraceDraw only as an explicit fallback for other generations/unsupported structures, never malformed input.
- Add a bounded Rust converter supervisor with process-tree teardown and behavior-equivalent Python fallback.
- Add unsigned Linux x86_64 AppImage and Windows x86_64 portable prerelease packages from one audited public source revision.

### Changed

- Move selection projection, crossing tests, point/control-point picking, snapping distance/coarse rejection, curve hover, Near queries, AABB reduction, and high-cardinality matrix preparation into checked Rust paths where available.
- Defer the first native window presentation until the Narwhal interface is ready, replacing the previous startup flash with the welcome workflow.
- Give sidebar flyout commands distinct icons, labels, hover descriptions, and actions.
- Keep release numbering on the early `0.4.x` prerelease line.

### Fixed

- Restore endpoint, midpoint, and related object snaps on individual sections of joined curves.
- Add drag-over Trim so a gesture can remove every crossed segment instead of requiring one click per piece.
- Keep the welcome window open after user interaction, close it promptly on request, and ensure New/Open actions appear above it before dismissal.
- Correct CDR Import/Open plot-width and Hairline propagation and preserve same-layer colour conflicts explicitly.
- Rebuild the Linux native runtime against glibc 2.28 so the AppImage no longer requires the host's glibc 2.43.

## 0.4.0 — 2026-10-12

### Added

- Add CorelDRAW `.cdr` Import, non-3dm Open, Export, Print, and Print Setup routes through an optional local TraceDraw CLI. CDR output defaults to genuine version 17 for CorelDRAW 2015/X7 and remains readable by 2016/X8.
- Preserve TraceDraw page geometry, source layers, colours, transforms, and disconnected compound paths through structured `.tdraw` data instead of a lossy intermediate SVG.
- Add exact document Cut, Copy, and Paste with layers, materials, groups, attributes, recipes, fresh identities, repeated paste, and Undo/Redo support.
- Restore 22 public-neutral built-in command aliases.

### Changed

- Expand the desktop menus to 532 detailed leaves: 169 runnable commands, Recent Files, and 362 individually named `(Not implemented)` actions.
- Give every viewport title a visible, separately clickable dropdown arrow while retaining independent title activation and maximize behavior.
- Keep sidebar tooltips beside their icons and reflow open flyouts when dock dimensions change.
- Extrude selected nested closed planar profiles as exact solids with holes; disjoint regions produce separate solids. Gumball extrusion uses the same region backend.

### Fixed

- Preserve imported Picture textures and original UV registration through Split, Trim, and exact projection to the active construction plane.
- Prevent accumulated float32 Gumball rotation previews from entering the non-uniform OCCT transform path when released.
- Keep selected visible control points eligible for Point object snaps.
- Increase viewport-only sampling where small many-span NURBS curves otherwise displayed as sharp segments, without changing document geometry.
- Retry viewport tessellation at one bounded coarser setting when a valid exact split surface initially yields no display triangles.
- Collapse only geometrically equivalent duplicate profile loops before exact region extrusion.
- Import `.3dm` files into the already-open document with source layers, unit scaling, and selection of every imported object.
- Make pending command enum values, including Orient scale modes, clickable in the command bar.
- Draw live line and curve previews above reference Picture images.

### Packaging note

- The AppImage does not yet bundle TraceDraw. CDR commands report the missing optional dependency unless `tracedraw-cli` is installed on `PATH` or in Narwhal's converter runtime directory. A bundled converter requires an immutable release or reproducible pinned source build for both Linux and Windows.

## 0.3.0 — 2026-10-12

### Added

- Complete fifteen-tab toolbar workspace, 37-cell left palette, and 28 linked command flyouts.
- Five-column floating icon flyouts with command tooltips, implementation status, click-away dismissal, and reliable anchors after redraw.
- Expanded contributor-authored icon set covering 555 of 561 runtime symbols.
- Responsive left toolbar and right dock layouts with fixed-size toolbar icons.

### Changed

- Refreshed the README Loft demonstration with the current interface and visible pointer movement.
- Improved large-selection and grouped-curve Gumball performance while preserving display/document transform coherence.
- Expanded public contributor guidance, issue organization, roadmap, feature-gap inventory, and privacy-preserving bug reporting.
- Updated the natively branded Linux x86_64 AppImage build.

### Platform note

- A Windows binary is not included. It requires a native Windows build, packaging, verification, and real Windows GUI/GPU validation before publication.

## 0.2.1 — 2026-10-11

### Added

- Comprehensive public roadmap and feature-gap inventory.
- Public support, security, governance, conduct, pull-request, and issue-triage documents.
- Token-free in-app GitHub bug-report workflow and bug issue form.
- Bug-report logo and privacy-reviewed browser submission flow.
- Focused UI, performance, import/export, and feature issue forms.

## 0.2.0

### Added

- Expanded original CAD menu and toolbar organization.
- Dense favorites palette and licensed command icon artwork.
- Explicit `Not implemented` roadmap actions.

### Changed

- Project-owned legacy identifiers migrated to Narwhal naming.
- Public provenance audit strengthened.

## 0.1.0

### Added

- Initial Linux x86_64 AppImage preview.
- Command-driven NURBS CAD workflow, exact solid kernel integration, public tests, and release verification.
