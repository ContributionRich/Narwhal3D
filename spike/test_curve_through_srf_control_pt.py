"""CurveThroughSrfControlPt U/V control-polygon extraction."""
import importlib.util,math,os,sys,types
import rhino3dm as r3
ROOT=os.path.dirname(os.path.dirname(os.path.abspath(__file__)));pkg=types.ModuleType("narwhal3d");pkg.__path__=[os.path.join(ROOT,"narwhal3d")];sys.modules["narwhal3d"]=pkg
def load(n):
 s=importlib.util.spec_from_file_location("narwhal3d."+n,os.path.join(ROOT,"narwhal3d",n+".py"));m=importlib.util.module_from_spec(s);sys.modules["narwhal3d."+n]=m;setattr(pkg,n,m);s.loader.exec_module(m);return m
load("cplane");load("bridge");model=load("model");load("options");commands=load("commands");checks=[]
from narwhal3d import kernel,nearest
def check(v,l):checks.append((bool(v),l))
def surface():
 s=r3.NurbsSurface.Create(3,False,4,3,4,3)
 for i,v in enumerate((0,0,0,1,1,1)):s.KnotsU[i]=v
 for i,v in enumerate((0,0,1,1)):s.KnotsV[i]=v
 for u in range(4):
  for v in range(3):s.Points[u,v]=r3.Point4d(u,v,u*v*.25,1)
 return s
def open_3face_polysurface():
 pc=r3.PolyCurve()
 for x0,bulge in ((0.0,0.5),(3.0,1.2),(6.0,0.3)):
  pc.Append(r3.NurbsCurve.CreateControlPointCurve([
   r3.Point3d(x0,0.0,0.0),r3.Point3d(x0+1.0,bulge,0.0),
   r3.Point3d(x0+2.0,bulge,0.0),r3.Point3d(x0+3.0,0.0,0.0)],3))
 return r3.Extrusion.Create(pc,4.0,False).ToBrep(True)
def _cp_xyz(cp):
 w=cp.W or 1.0;return (cp.X/w,cp.Y/w,cp.Z/w)
def _curve_ctrl_pts(crv):
 nc=crv.ToNurbsCurve() if hasattr(crv,"ToNurbsCurve") else crv
 return [_cp_xyz(nc.Points[i]) for i in range(len(nc.Points))]
def _rows_close(actual,expected,tol=1e-12):
 return len(actual)==len(expected) and all(math.dist(a,b)<=tol for a,b in zip(actual,expected))
class Ctx:
 def __init__(self):self.model=model.NarwhalModel();self.model.add_object(surface(),"S",0);self.made=[]
 def geom_by_name(self,n):
  oid=self.model.object_id_by_name(n);return self.model.file.Objects.FindId(oid).Geometry if oid else None
 def add_geometry(self,g,b,layer_index=None):self.made.append(g);return "id",f"{b}_{len(self.made)}"
 def note_change(self,_=None):pass
class _GeomCtx:
 def __init__(self,geoms,subobjects=()):
  self._geoms=dict(geoms);self._subobjects=list(subobjects);self.made=[];self.cleared=False
 def geom_by_name(self,n):return self._geoms.get(n)
 def add_geometry(self,g,b,layer_index=None):self.made.append(g);return "id",f"{b}_{len(self.made)}"
 def note_change(self,_=None):pass
 def selected_subobjects(self):return list(self._subobjects)
 def clear_subobject_selection(self):self._subobjects.clear();self.cleared=True
def execute(direction="U",kind="ControlPoint"):
 c=Ctx();cmd=commands.CurveThroughSrfControlPtCmd();cmd.args=["S",(1.05,1.02,.24)];cmd.opt["Direction"]=direction;cmd.opt["CurveType"]=kind;msg,done=cmd.execute(c);return c,cmd,msg,done
def run_polysurface_tests():
 poly=open_3face_polysurface()
 check(len(poly.Faces)==3 and not poly.IsSolid,"fixture is a 3-face open polysurface")
 mid_srf=poly.Faces[1].ToNurbsSurface()
 expected_mid_u=[_cp_xyz(mid_srf.Points.GetControlPoint(u,0)) for u in range(mid_srf.Points.CountU)]
 expected_mid_v=[_cp_xyz(mid_srf.Points.GetControlPoint(1,v)) for v in range(mid_srf.Points.CountV)]
 # 1. Picking the middle face extracts that face's U control-point row within 1e-12.
 c=_GeomCtx({"Poly":poly});cmd=commands.CurveThroughSrfControlPtCmd()
 cmd.args=["Poly",(4.05,1.15,0.1)];cmd.opt["Direction"]="U";cmd.opt["CurveType"]="ControlPoint"
 msg,done=cmd.execute(c)
 actual_u=_curve_ctrl_pts(c.made[0]) if c.made else []
 check(done and len(c.made)==1 and _rows_close(actual_u,expected_mid_u,1e-12),"middle face pick extracts middle-face U control-point row within 1e-12")
 # 2. Direction=V and Toggle on the middle face extract the orthogonal V row within 1e-12.
 c=_GeomCtx({"Poly":poly});cmd=commands.CurveThroughSrfControlPtCmd()
 tmsg,tdone=cmd.on_mode("Toggle",c)
 check(not tdone and cmd.opt["Direction"]=="V" and "Direction=V" in tmsg,"Toggle switches U to V for polysurface")
 cmd.args=["Poly",(4.05,1.15,0.1)];cmd.opt["CurveType"]="ControlPoint"
 msg,done=cmd.execute(c)
 actual_v=_curve_ctrl_pts(c.made[0]) if c.made else []
 check(done and len(c.made)==1 and _rows_close(actual_v,expected_mid_v,1e-12),"toggled Direction=V extracts middle-face V row within 1e-12")
 tmsg2,tdone2=cmd.on_mode("Toggle",c)
 check(not tdone2 and cmd.opt["Direction"]=="U" and "Direction=U" in tmsg2,"second Toggle switches V back to U")
 # 3. Direction=Both and Interpolated on the middle face.
 c=_GeomCtx({"Poly":poly});cmd=commands.CurveThroughSrfControlPtCmd()
 cmd.args=["Poly",(4.05,1.15,0.1)];cmd.opt["Direction"]="Both";cmd.opt["CurveType"]="ControlPoint"
 msg,done=cmd.execute(c)
 check(done and len(c.made)==2 and "2 surface-control curves" in msg,"Direction=Both creates 2 curves on middle face")
 c=_GeomCtx({"Poly":poly});cmd=commands.CurveThroughSrfControlPtCmd()
 cmd.args=["Poly",(4.05,1.15,0.1)];cmd.opt["Direction"]="U";cmd.opt["CurveType"]="Interpolated"
 msg,done=cmd.execute(c)
 icrv=c.made[0] if c.made else None
 check(done and icrv is not None and all(nearest.closest_point_on_curve(icrv,pt).distance<1e-8 for pt in expected_mid_u),"Interpolated curve on middle face passes through its control row")
 # 4. Preselected sub-object face (1-based face 2 = middle face) advances to step 1, starts SelLast batch, and sets surface_pick_target.
 class _DummyModel: pass
 c=_GeomCtx({"Poly":poly},subobjects=[("Poly","face",2)]);c.model=_DummyModel()
 cmd=commands.CurveThroughSrfControlPtCmd()
 check(cmd.surface_pick_target() is None,"surface_pick_target is None before step 1")
 orig_begin_cmd=commands.selection_state.begin_command;begun=[]
 commands.selection_state.begin_command=lambda m:begun.append(m)
 try:
  bmsg,bdone=cmd.begin(c)
 finally:
  commands.selection_state.begin_command=orig_begin_cmd
 check(bmsg is None and not bdone and cmd.step_index==1 and cmd.args==["Poly"] and c.cleared and cmd.surface_pick_target()=="Poly" and begun==[c.model],"preselected sub-object face advances to point step, starts SelLast batch, and targets polysurface")
 cmd.args.append((3.01,0.01,0.01));cmd.opt["Direction"]="U";cmd.opt["CurveType"]="ControlPoint"
 msg,done=cmd.execute(c)
 actual_sub=_curve_ctrl_pts(c.made[0]) if c.made else []
 check(done and len(c.made)==1 and _rows_close(actual_sub,expected_mid_u,1e-12),"preselected sub-object face 2 extracts middle-face row")
 # 4b. Interactive Step 0 sub-object face pick (begin with no preselection -> select face -> feed('')).
 c=_GeomCtx({"Poly":poly});cmd=commands.CurveThroughSrfControlPtCmd()
 bmsg,bdone=cmd.begin(c)
 check(bmsg is None and not bdone and cmd.step_index==0,"begin without preselection stays at step 0")
 c._subobjects.append(("Poly","face",2))
 fmsg,fdone=cmd.feed("",c)
 check(fmsg is None and not fdone and cmd.step_index==1 and cmd.args==["Poly"] and c.cleared and cmd.surface_pick_target()=="Poly","interactive Step 0 sub-object face pick advances to step 1")
 cmd.args.append((3.01,0.01,0.01));cmd.opt["Direction"]="U";cmd.opt["CurveType"]="ControlPoint"
 msg,done=cmd.execute(c)
 actual_step0=_curve_ctrl_pts(c.made[0]) if c.made else []
 check(done and len(c.made)==1 and _rows_close(actual_step0,expected_mid_u,1e-12),"interactive Step 0 sub-object face 2 extracts middle-face row")
 # 4c. Multiple sub-object faces at Step 0 or preselected are explicitly refused.
 c=_GeomCtx({"Poly":poly},subobjects=[("Poly","face",1),("Poly","face",2)]);cmd=commands.CurveThroughSrfControlPtCmd()
 mmsg,mdone=cmd.begin(c)
 check(not mdone and cmd.step_index==0 and "select one face" in (mmsg or "").lower(),"multi-face preselection is explicitly refused")
 c=_GeomCtx({"Poly":poly});cmd=commands.CurveThroughSrfControlPtCmd();cmd.begin(c)
 c._subobjects.extend([("Poly","face",1),("Poly","face",2)])
 mmsg2,mdone2=cmd.feed("",c)
 check(not mdone2 and cmd.step_index==0 and "select one face" in (mmsg2 or "").lower(),"multi-face interactive Step 0 selection is explicitly refused")
 # 5. Out-of-range sub-object face id is refused by name.
 c=_GeomCtx({"Poly":poly},subobjects=[("Poly","face",9)]);cmd=commands.CurveThroughSrfControlPtCmd()
 cmd.begin(c);cmd.args.append((4.0,1.0,0.1));msg,done=cmd.execute(c)
 check(done and not c.made and "out of range" in msg,"out-of-range sub-object face is refused by name")
 # 6. Analytic-master display proxy (e.g. cylinder with OCCT master) is refused by name; proxy is never used.
 cyl_proxy=r3.Cylinder(r3.Circle(r3.Point3d(0,0,0),5.0),10.0).ToBrep(True,True)
 cyl_proxy.SetUserString(kernel.REPRESENTATION_KEY,kernel.ANALYTIC_MASTER)
 c=_GeomCtx({"CylProxy":cyl_proxy});cmd=commands.CurveThroughSrfControlPtCmd()
 cmd.args=["CylProxy",(5.0,0.0,4.0)];cmd.opt["CurveType"]="ControlPoint"
 msg,done=cmd.execute(c)
 check(done and not c.made and "analytic master" in msg.lower(),"analytic-master display proxy is refused by name")
 # 7. Triangulated / mesh-derived proxy is refused by name.
 tri_proxy=r3.Cylinder(r3.Circle(r3.Point3d(0,0,0),5.0),10.0).ToBrep(True,True)
 tri_proxy.SetUserString(kernel.DOCUMENT_FORM_KEY,"triangulated")
 c=_GeomCtx({"TriProxy":tri_proxy});cmd=commands.CurveThroughSrfControlPtCmd()
 cmd.args=["TriProxy",(5.0,0.0,4.0)];cmd.opt["CurveType"]="ControlPoint"
 msg,done=cmd.execute(c)
 check(done and not c.made and "proxy" in msg.lower(),"triangulated proxy is refused by name")
 # 8. Exact openNURBS analytic cylinder (ANALYTIC, not a display proxy) uses its exact rational NURBS side face.
 cyl_exact=r3.Cylinder(r3.Circle(r3.Point3d(0,0,0),5.0),10.0).ToBrep(True,True)
 kernel.tag(cyl_exact,kernel.ANALYTIC)
 side_srf=cyl_exact.Faces[0].ToNurbsSurface()
 expected_cyl_u=[_cp_xyz(side_srf.Points.GetControlPoint(u,0)) for u in range(side_srf.Points.CountU)]
 c=_GeomCtx({"CylExact":cyl_exact});cmd=commands.CurveThroughSrfControlPtCmd()
 cmd.args=["CylExact",(5.0,0.0,1.0)];cmd.opt["Direction"]="U";cmd.opt["CurveType"]="ControlPoint"
 msg,done=cmd.execute(c)
 actual_cyl=_curve_ctrl_pts(c.made[0]) if c.made else []
 check(done and len(c.made)==1 and _rows_close(actual_cyl,expected_cyl_u,1e-12),"exact analytic cylinder side face uses exact NURBS control row within 1e-12")
if __name__=="__main__":
 ctx,cmd,msg,done=execute();curve=ctx.made[0];controls=[(curve.Points[i].X,curve.Points[i].Y,curve.Points[i].Z) for i in range(len(curve.Points))]
 check(done and controls==[(u,1,u*.25) for u in range(4)],"nearest control selects the exact U polygon")
 ctx,cmd,msg,done=execute("V");curve=ctx.made[0];controls=[(curve.Points[i].X,curve.Points[i].Y,curve.Points[i].Z) for i in range(len(curve.Points))]
 check(done and controls==[(1,v,v*.25) for v in range(3)],"Direction=V extracts the orthogonal control polygon")
 ctx,cmd,msg,done=execute("Both");check(done and len(ctx.made)==2 and "2 surface-control curves" in msg,"Direction=Both creates both control polygons")
 ctx,cmd,msg,done=execute("U","Interpolated");curve=ctx.made[0]
 check(done and all(curve.PointAt(curve.Domain.T0+(curve.Domain.T1-curve.Domain.T0)*u/3).DistanceTo(r3.Point3d(u,1,u*.25))<1e-8 for u in range(4)),"Interpolated output passes through the selected control row")
 ctx=Ctx();cmd=commands.CurveThroughSrfControlPtCmd();msg,done=cmd.on_mode("Toggle",ctx);check(not done and cmd.opt["Direction"]=="V","Toggle switches U to V")
 check("curvethroughsrfcontrolpt" in commands.COMMANDS,"CurveThroughSrfControlPt is registered")
 run_polysurface_tests()
 for ok,label in checks:print(f"[{'PASS' if ok else 'FAIL'}] {label}")
 f=sum(not x for x,_ in checks);print(f"\n{len(checks)-f}/{len(checks)} passed");raise SystemExit(1 if f else 0)
