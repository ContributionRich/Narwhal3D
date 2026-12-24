"""TweenCurves compatible control-point interpolation."""
import importlib.util, os, sys, types
import rhino3dm as r3
ROOT=os.path.dirname(os.path.dirname(os.path.abspath(__file__))); pkg=types.ModuleType("narwhal3d"); pkg.__path__=[os.path.join(ROOT,"narwhal3d")]; sys.modules["narwhal3d"]=pkg
def load(name):
    spec=importlib.util.spec_from_file_location("narwhal3d."+name,os.path.join(ROOT,"narwhal3d",name+".py")); mod=importlib.util.module_from_spec(spec); sys.modules["narwhal3d."+name]=mod; setattr(pkg,name,mod); spec.loader.exec_module(mod); return mod
load("cplane"); bridge=load("bridge"); model=load("model"); load("options"); tween=load("native_tween").tween_curves; commands=load("commands")
checks=[]
def check(v,label): checks.append((bool(v),label))
def curve(y,count=4): return r3.NurbsCurve.CreateControlPointCurve([r3.Point3d(i,y,(i%2)*0.5) for i in range(count)],3)
class Ctx:
    def __init__(self,incompatible=False):
        self.model=model.NarwhalModel(); self.model.add_layer("Start",(1,2,3)); self.model.add_layer("End",(4,5,6)); self.made=[]
        self.model.add_object(curve(0),"A",1); self.model.add_object(curve(10,5 if incompatible else 4),"B",2)
    def geom_by_name(self,name):
        oid=self.model.object_id_by_name(name); item=self.model.file.Objects.FindId(oid) if oid else None; return item.Geometry if item else None
    def add_geometry(self,g,base_name,layer_index=None): self.made.append((g,layer_index)); return f"Tween_{len(self.made)}",f"Tween_{len(self.made)}"
    def note_change(self,_label=None): pass

def execute(number=3,flip=False,layer="CurrentLayer",incompatible=False,method="None",samples=100):
    ctx=Ctx(incompatible); cmd=commands.TweenCurvesCmd(); cmd.args=["A","B"]; cmd.opt["Number"]=number; cmd.opt["OutputLayer"]=layer; cmd.opt["MatchMethod"]=method; cmd.opt["SampleNumber"]=samples; cmd._flip=flip; msg,done=cmd.execute(ctx); return ctx,cmd,msg,done
ctx,cmd,msg,done=execute();
check(done and len(ctx.made)==3 and "3 tween curves" in msg,"Number creates every requested compatible tween")
ys=[ctx.made[i][0].Points[0].Y for i in range(3)]
check(all(abs(a-b)<1e-12 for a,b in zip(ys,(2.5,5.0,7.5))),"control points interpolate at evenly spaced fractions")
ctx,cmd,msg,done=execute(number=1,flip=True); g=ctx.made[0][0]
check(done and g.PointAtEnd.X < g.PointAtStart.X+1.0,"Flip reverses second-curve correspondence before tweening")
ctx,cmd,msg,done=execute(number=1,layer="StartCrv")
check(done and ctx.made[0][1]==1,"OutputLayer=StartCrv inherits the first curve layer")
ctx,cmd,msg,done=execute(incompatible=True)
check(done and not ctx.made and "requires equal degree" in msg,"incompatible ControlPoint inputs refuse explicitly")
ctx,cmd,msg,done=execute(number=1,incompatible=True,method="SamplePoints",samples=25)
sampled=ctx.made[0][0] if ctx.made else None
check(done and sampled is not None and sampled.Degree==3 and len(sampled.Points)==25,
      "SamplePoints tweens structurally incompatible curves through requested samples")
report_a=r3.NurbsCurve.CreateControlPointCurve([
    r3.Point3d(-7.4591,7.6722,0),r3.Point3d(-1.7902,4.6886,0),
    r3.Point3d(-6.223,-2.3017,0),r3.Point3d(-7.3312,-7.6296,0),
    r3.Point3d(-5.7542,-8.7378,0)],3)
report_b=r3.NurbsCurve.CreateControlPointCurve([
    r3.Point3d(7.5017,9.3772,0),r3.Point3d(6.6919,5.4132,0),
    r3.Point3d(7.5017,-10.4854,0)],2)
fixed=tween(report_a,report_b,1,method="SamplePoints",sample_number=64)
check(len(fixed)==1 and fixed[0].Degree==3 and not fixed[0].IsPolyline(),
      "degree/count-incompatible report curves tween successfully with SamplePoints")
check("tweencurves" in commands.COMMANDS,"TweenCurves is registered")
# MEASURED (research_all_13 note 175): two preselected lines (y=0, y=4) -> "Press Enter to
# accept options ( Number=1  OutputLayer=CurrentLayer  MatchMethod=None  Flip ):"; Enter
# builds ONE tween from (0,2,0) to (4,2,0).
class FlowCtx(Ctx):
    def __init__(self):
        self.model=model.NarwhalModel(); self.made=[]
        self.model.add_object(r3.LineCurve(r3.Point3d(0,0,0),r3.Point3d(4,0,0)),"L1",0)
        self.model.add_object(r3.LineCurve(r3.Point3d(0,4,0),r3.Point3d(4,4,0)),"L2",0)
    def selected_objects(self): return [types.SimpleNamespace(name=n) for n in ("L1","L2")]
    def select_by_names(self,names): return names
fctx=FlowCtx(); cmd=commands.TweenCurvesCmd(); msg,done=cmd.begin(fctx)
check(not done and not fctx.made and cmd.prompt=="Press Enter to accept options ( Number=1  OutputLayer=CurrentLayer  MatchMethod=None  Flip ):",
      f"preselected curves go straight to the reference CAD application's accept prompt ({cmd.prompt!r})")
msg,done=cmd.feed("",fctx); g=fctx.made[0][0] if fctx.made else None
check(done and len(fctx.made)==1 and g.PointAtStart.DistanceTo(r3.Point3d(0,2,0))<1e-12
      and g.PointAtEnd.DistanceTo(r3.Point3d(4,2,0))<1e-12,f"Enter accepts: one tween at y=2 ({msg!r})")
fctx=FlowCtx(); cmd=commands.TweenCurvesCmd(); cmd.begin(fctx); cmd.feed("MatchMethod=SamplePoints",fctx)
check("SampleNumber" in cmd.prompt,f"SampleNumber appears with SamplePoints ({cmd.prompt!r})")
msg,done=cmd.feed("bogus",fctx)
check(not done and not fctx.made,f"other text at the accept prompt re-prompts ({msg!r})")
# MatchMethod=Refit acceptance (#454): degree-3 6-CV curve vs degree-3 9-CV curve with non-uniform knots.
refit_a=r3.NurbsCurve.CreateControlPointCurve([
    r3.Point3d(0,0,0),r3.Point3d(2,1.5,0.2),r3.Point3d(4,-1.0,0.5),
    r3.Point3d(6,2.0,-0.3),r3.Point3d(8,0.5,0.4),r3.Point3d(10,0,0)],3)
refit_b=r3.NurbsCurve.CreateControlPointCurve([
    r3.Point3d(0,10,0),r3.Point3d(1,12,1.0),r3.Point3d(2.5,8.5,-0.5),
    r3.Point3d(4,11.5,0.8),r3.Point3d(5.5,9.0,0),r3.Point3d(6.5,13.0,-0.6),
    r3.Point3d(7.5,9.5,0.7),r3.Point3d(9,11.0,0.2),r3.Point3d(10,10,0)],3)
for idx,val in enumerate((0.0,0.0,0.0,0.1,0.25,0.42,0.65,0.85,1.0,1.0,1.0)): refit_b.Knots[idx]=val
class RefitCtx(Ctx):
    def __init__(self):
        self.model=model.NarwhalModel(); self.made=[]
        self.model.add_object(refit_a,"A",0); self.model.add_object(refit_b,"B",0)
def run_refit(number=1,method="Refit"):
    rctx=RefitCtx(); c=commands.TweenCurvesCmd(); c.args=["A","B"]
    c.opt["Number"]=number; c.opt["MatchMethod"]=method; c.opt["SampleNumber"]=100
    msg,done=c.execute(rctx); return rctx,msg,done
def is_uniform_knots(crv):
    k=crv.Knots.ToList(); p=crv.Degree; inner=len(crv.Points)-p-1
    if len(k)!=len(crv.Points)+p-1: return False
    lo,hi=k[0],k[-1]; span=hi-lo
    if span<=0: return False
    return (all(abs(x-lo)<1e-10 for x in k[:p])
            and all(abs(x-hi)<1e-10 for x in k[p+inner:])
            and all(abs((k[p+i]-lo)/span-(i+1)/(inner+1))<1e-10 for i in range(inner)))
rctx,rmsg,rdone=run_refit(1,"Refit")
sctx,smsg,sdone=run_refit(1,"SamplePoints")
refitted=rctx.made[0][0] if rctx.made else None
sampled_ref=sctx.made[0][0] if sctx.made else None
tol=rctx.model.absolute_tolerance()
check(rdone and refitted is not None and refitted.IsValid and refitted.Degree==3 and is_uniform_knots(refitted),
      "Refit produces valid degree-3 NURBS with clamped uniform knot vector")
nearest=load("nearest"); native_arclength=load("native_arclength")
prep_s=nearest.PreparedCurve(sampled_ref); along=native_arclength.PreparedLength(refitted); ref_len=along.total
max_dev=max(prep_s.closest(refitted.PointAt(along.parameter_at(ref_len*i/199))).distance for i in range(200))
check(max_dev<=tol,f"Refit deviates from SamplePoints at 200 samples by <= document tolerance ({max_dev:.6g} <= {tol})")
rctx3,_,rdone3=run_refit(3,"Refit")
prep_a=nearest.PreparedCurve(refit_a)
mono=rdone3 and len(rctx3.made)==3 and all(c.Degree==3 and is_uniform_knots(c) for c,_ in rctx3.made)
if mono:
    c0,c1,c2=(x[0] for x in rctx3.made)
    for i in range(50):
        u=i/49.0
        d0,d1,d2=(prep_a.closest(c.PointAt(c.Domain.T0+u*(c.Domain.T1-c.Domain.T0))).distance for c in (c0,c1,c2))
        if not (d0<d1<d2): mono=False; break
check(mono,"Refit Number=3 tweens are strictly monotone in distance to curve A")
def make_lobe_curve(lobes,y_base,amp):
    crv=r3.NurbsCurve(3,False,4,lobes*6+1); crv.Points[0]=r3.Point4d(0.0,y_base,0.0,1.0)
    idx=1
    for k in range(lobes):
        x0=float(k)
        for x,y in ((x0+0.15,y_base),(x0+0.35,y_base+amp),(x0+0.5,y_base+amp),
                    (x0+0.65,y_base+amp),(x0+0.85,y_base),(x0+1.0,y_base)):
            crv.Points[idx]=r3.Point4d(x,y,0.0,1.0); idx+=1
    knots=[0.0,0.0,0.0]
    for k in range(lobes):
        if k>0: knots.extend([float(k)]*3)
        knots.extend([k+0.5]*3)
    knots.extend([float(lobes)]*3)
    for i,kv in enumerate(knots): crv.Knots[i]=kv
    return crv
lobe_a199,lobe_b199=make_lobe_curve(199,0.0,1.5),make_lobe_curve(199,10.0,1.5)
lctx=Ctx(); lctx.model=model.NarwhalModel(); lctx.made=[]
lctx.model.add_object(lobe_a199,"LA",0); lctx.model.add_object(lobe_b199,"LB",0)
lcmd=commands.TweenCurvesCmd(); lcmd.args=["LA","LB"]; lcmd.opt["Number"]=1; lcmd.opt["MatchMethod"]="Refit"
lmsg,ldone=lcmd.execute(lctx)
check(ldone and not lctx.made and "could not converge" in lmsg,
      f"Refit refuses 199-lobe between-samples excursion instead of accepting straight line ({lmsg!r})")
lobe_a19,lobe_b19=make_lobe_curve(19,0.0,0.8),make_lobe_curve(19,10.0,0.8)
ref_lobe=tween(lobe_a19,lobe_b19,1,method="Refit",tolerance=tol,sample_number=20)[0]
prep_rl=nearest.PreparedCurve(ref_lobe)
peak_err=max(prep_rl.closest(r3.Point3d(0.5*(lobe_a19.PointAt(k+0.5).X+lobe_b19.PointAt(k+0.5).X),
                                        0.5*(lobe_a19.PointAt(k+0.5).Y+lobe_b19.PointAt(k+0.5).Y),
                                        0.5*(lobe_a19.PointAt(k+0.5).Z+lobe_b19.PointAt(k+0.5).Z))).distance
             for k in range(19))
check(len(ref_lobe.Points)>4 and peak_err<=tol,
      f"Refit adaptively captures missed 19-lobe excursions within tolerance ({peak_err:.6g} <= {tol})")
for ok,label in checks: print(f"[{'PASS' if ok else 'FAIL'}] {label}")
failed=sum(not x for x,_ in checks); print(f"\n{len(checks)-failed}/{len(checks)} passed"); raise SystemExit(1 if failed else 0)
