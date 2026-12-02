"""Measure and inspect native flyaway repairs against R7 and R17."""

import argparse
from copy import deepcopy
from dataclasses import dataclass
from io import BytesIO
import os
import subprocess
from pathlib import Path
from tempfile import TemporaryDirectory
import uuid

import numpy as np
from PIL import Image, ImageCms, ImageDraw, ImageOps

from benchlib import CASES, CLI, CORPUS, CliError, save, sha, verify_fixture
from measure import boundary_jump, linear, rgb16, repair_metrics
from validate_repair import add_mask, rect


@dataclass(frozen=True)
class Fixture:
    name: str
    source: str | None
    roi: tuple[int, int, int, int]
    background: str = ""
    bright: bool = False
    hint: str = ""


ADDITIONAL_SOURCES = {
    "hayat-amin-white-studio.jpg": {
        "source": "https://commons.wikimedia.org/wiki/File:Hayat_Amin_-_white_background_formal_portrait.jpg",
        "original": "https://upload.wikimedia.org/wikipedia/commons/9/9b/Hayat_Amin_-_white_background_formal_portrait.jpg",
        "author": "Hayat Amin",
        "license": "CC-BY-SA-4.0",
        "license_url": "https://creativecommons.org/licenses/by-sa/4.0/",
        "sha256": "00e90903a0eea9d89708bf6c80670cd098202f689a0f01f2942fcfa6b576df0b",
    },
}


FIXTURES = (
    Fixture("white-studio", None, (0, 0, 192, 164), "white", hint="dark antialiased strand"),
    Fixture("white-studio-portrait", "hayat-amin-white-studio.jpg", (1600, 515, 192, 164),
            hint="controlled dark fine strand near a real white studio hair silhouette"),
    Fixture("window-frame", None, (0, 0, 192, 164), "frame"),
    Fixture("curtain-gradient", None, (0, 0, 192, 164), "curtain", bright=True),
    Fixture("opaque-edge-unresolved", None, (0, 0, 192, 164), "occlusion"),
    Fixture("24mp-skin", "marina-7891.jpg", (1730, 1538, 192, 164)),
    Fixture("24mp-column", "marina-7891.jpg", (2530, 715, 192, 164)),
    Fixture("daylight-window", "front-portrait.jpg", (3630, 1330, 192, 164),
            hint="portrait background with an actual window mullion"),
    Fixture("45mp-clothing", "daphne-huber-45mp.jpg", (3250, 3970, 192, 164), bright=True),
    Fixture("45mp-studio", "darey-45mp.jpg", (3980, 1600, 192, 164), bright=True),
    Fixture("45mp-tree-texture", "daphne-huber-45mp.jpg", (2460, 1240, 192, 164)),
    Fixture("fine-flyaway", "marina-7891.jpg", tuple(CASES["fine-flyaway"]["roi"]), "published"),
    Fixture("boundary-flyaway", "marina-7891.jpg", tuple(CASES["boundary-flyaway"]["roi"]), "published"),
    Fixture("selected-backlit-strand", "red-hair-boundary.jpg", (1515, 295, 275, 260), "annotated",
            hint="one hand-traced bright extension beside the accepted hair silhouette"),
    Fixture("backlit-donor-repair", "red-hair-boundary.jpg", (1515, 295, 275, 260), "annotated",
            hint="narrowed follow-up with a manually verified dark donor"),
    Fixture("wavy-backlit-strands", "red-hair-boundary.jpg", (1515, 295, 275, 260), "preserve",
            hint="loose bright strands against dark surroundings"),
    Fixture("curly-hair-contour", "afro.jpg", (1885, 420, 260, 245), "preserve",
            hint="intentional curls, small frizz and variable contrast"),
    Fixture("loose-hair-pale-background", "bonanni.jpg", (3075, 1030, 260, 245), "preserve",
            hint="intentional loose hair against pale sky"),
)


def photo(path):
    with Image.open(path) as opened:
        frame = ImageOps.exif_transpose(opened).convert("RGB")
        if profile := opened.info.get("icc_profile"):
            frame = ImageCms.profileToProfile(frame, BytesIO(profile), ImageCms.createProfile("sRGB"))
        return frame


def synthetic(kind, w, h):
    x, y = np.meshgrid(np.arange(w), np.arange(h))
    if kind == "white":
        l = 235 + .04*x + .03*y
    elif kind == "frame":
        edge = x - 0.30*y - 78
        l = 161 + .13*y + 66*np.clip(1-np.abs(edge)/2.4, 0, 1) - 34*(edge > 3)
    elif kind == "curtain":
        l = 100 + .22*y + 16*np.sin((x - .15*y) / 13) + 4*np.sin((x - .15*y)/1.9)
    else:
        # Visible steps on the two sides terminate at incompatible heights.
        l = np.where(x < 95, np.where(y < 70, 20, 210), np.where(y < 100, 235, 36))
    pixels = np.clip(l[..., None] + np.array([0, -4, -9]), 0, 255)
    return np.rint(pixels).astype(np.uint8)


def distances(path, roi):
    x, y, w, h = roi
    gx, gy = np.meshgrid(np.arange(w) + x + .5, np.arange(h) + y + .5)
    distance = np.full((h,w), np.inf)
    width = np.zeros((h,w))
    for (x0,y0,w0), (x1,y1,w1) in zip(path, path[1:]):
        dx,dy = (x1-x0, y1-y0)
        t = np.clip(((gx-x0)*dx + (gy-y0)*dy) / (dx*dx+dy*dy), 0, 1)
        d = np.hypot(gx-x0-t*dx, gy-y0-t*dy)
        width = np.where(d < distance, w0+(w1-w0)*t, width)
        distance = np.minimum(distance,d)
    return distance, width


def inputs(case, source, temporary):
    x,y,w,h = case.roi
    if case.background == "preserve":
        return source, None, None, None, None
    if case.background == "annotated":
        # Independently traced on the native crop before running any repair.
        traced = [(112,2,2.9),(121,4,3.0),(130,7,3.3),(140,10,3.2),(150,13,3.0),
                  (161,16,2.7),(171,19,2.6),(180,23,2.2),(190,29,2.0),
                  (200,34,1.7),(211,42,1.3),(220,48,1.0)]
        guard = (x+143,y+37,65,14)
        if case.name == "backlit-donor-repair":
            traced = traced[5:]
        return source, None, [(x+a+.5,y+b+.5,width) for a,b,width in traced], guard, None
    if case.background == "published":
        data = CASES[case.name]["settings"]["strokes"][0]
        stroke = data.get("stroke", data)
        path = [(p["x"],p["y"],2*(stroke["brush"]["radius"]-1)) for p in stroke["path"]]
        protected = tuple(CASES[case.name]["protections"][0]["rect"].values()) if "protections" in CASES[case.name] else None
        return source, None, path, protected, None
    original = photo(source) if source else None
    clean = np.array(original.crop((x,y,x+w,y+h))) if source else synthetic(case.background,w,h)
    if case.background == "occlusion":
        path = [(x+95.5, y+v+.5, 3.0) for v in range(28,134,5)]
    else:
        path = [(x+v+.5,y+68.0+0.0022*(v-83)**2+0.13*v,
                 1.2 + 3.0*np.sin((v-22)/145*np.pi)**2) for v in range(22,168,4)]
    dist,width = distances(path,case.roi)
    alpha = np.clip(width/2 + .4 - dist,0,1) * (.34 if case.bright else .58)
    floor = np.array([233,221,207] if case.bright else [33,27,24])
    defective = np.rint(clean*(1-alpha[...,None]) + floor*alpha[...,None]).astype(np.uint8)
    region = Image.fromarray(defective)
    if original:
        original.paste(region,(x,y))
    else:
        original = region
    inserted = temporary / "defect.png"
    original.save(inserted, compress_level=1)
    # Protect an adjacent control and one small piece of the defect.
    protected = (x+86,y+68,7,9) if case.background != "occlusion" else (x+74,y+74,5,5)
    return inserted, clean, path, protected, alpha > 0


def authored(case, path, version):
    if case.background == "published":
        settings = deepcopy(CASES[case.name]["settings"])
        if version == 3:
            for element in settings["strokes"]:
                stroke = element.get("stroke", element)
                for p, (_, _, width) in zip(stroke["path"], path, strict=True):
                    p["radius"] = width / 2 + 1
        return settings
    values = [{"x":x,"y":y,**({"radius":width/2+1} if version == 3 else {})} for x,y,width in path]
    stroke = {"id":str(uuid.uuid5(uuid.NAMESPACE_URL,case.name)),
              "brush":{"radius":max(p[2] for p in path)/2+1,"hardness":.8,"spacing":.23},
              "path":values}
    if case.name == "backlit-donor-repair":
        x,y,_ = path[0]
        return {"tool":"clone","source":{"type":"input"},"strokes":[{"stroke":stroke,
                "donor":{"type":"point","point":{"x":x+165,"y":y}}}]}
    return {"tool":"inpaint","strokes":[stroke]}


def native(cli, phase, name, roi, dest):
    x,y,w,h = roi
    cli.run(phase,"inspect","roi",name,"--x",x,"--y",y,"--width",w,"--height",h,"--bits",16,"-o",dest)
    return rgb16(dest,(w,h))


def measurements(clean, before, after, defect, protect, path, case, version):
    dist,width = distances(path,case.roi)
    potential = dist <= max(max(p[2] for p in path)/2+1.52, 2.42)
    variable = dist <= width/2+1.52
    changes = np.any(before != after,axis=2)
    a,b = linear(before),linear(after)
    luma = lambda pixels: pixels @ [.2126,.7152,.0722]
    la,lb = map(luma,(a,b))
    output = {
        "protected_changes": int(np.count_nonzero(protect & changes)),
        "outside_maximum_support_changes": int(np.count_nonzero(changes & ~potential)),
        "outside_tapered_support_changes": int(np.count_nonzero(changes & ~variable)),
        "changed_pixels": int(np.count_nonzero(changes)),
        "boundary_gradient_change_p95": boundary_jump(la,lb,potential,protect),
    }
    if clean is None:
        definition = CASES.get(case.name, {"settings":{"tool":"inpaint"},
                                          "intent":"Remove a selected flyaway", "expected":"Reduce the bright strand"})
        output.update(repair_metrics(la,lb,case.roi,definition,None,dist))
        return output
    ref = linear(clean.astype(np.uint16)*257)
    lr = luma(ref)
    good = defect & ~protect
    output["defect_mae_before"], output["defect_mae_after"] = [
        float(np.mean(np.abs(value[good]-ref[good]))) for value in (a,b)
    ]
    ring = (dist < 5) & ~protect & ~defect
    output["intact_context_mae"] = float(np.mean(np.abs(b[ring]-ref[ring])))
    output["clean_boundary_gradient_error_p95"] = boundary_jump(lr,lb,potential,protect)
    reference_x,reference_y = np.gradient(lr)
    after_x,after_y = np.gradient(lb)
    dot = reference_x*after_x + reference_y*after_y
    rm = np.hypot(reference_x,reference_y)
    am = np.hypot(after_x,after_y)
    oriented = (rm > .007) & potential & ~protect
    score = np.divide(dot,rm*am,out=np.zeros_like(dot),where=(rm*am)>1e-9)
    output["gradient_direction_cosine"] = float(np.mean(score[oriented])) if oriented.any() else None
    output["version"] = version
    return output


def detector_accuracy(data, path, case):
    candidates = data["candidates"]
    if path is None:
        return {"total":len(candidates), "unreviewed":sum(c["status"]=="unreviewed" for c in candidates)}
    x,y,w,h = case.roi
    target = np.array([(p[0],p[1]) for p in path])
    # Uniform length samples along the independent authored ground-truth polyline.
    traced = np.concatenate([np.linspace(a,b,max(2,int(np.linalg.norm(b-a))+1)) for a,b in zip(target,target[1:])])
    distance, _ = distances(path,case.roi)
    points = [np.array([(p["x"],p["y"]) for p in c["path"]]) for c in candidates]
    nearest = [np.array([distance[int(py-y),int(px-x)] for px,py in p]) for p in points]
    matching = [p for p,d in zip(points,nearest) if (d <= 3.0).mean() >= .5]
    covered = np.zeros(len(traced),dtype=bool)
    for candidate in matching:
        for point in candidate:
            covered |= np.linalg.norm(traced-point,axis=1) <= 3
    outside = sum(int((d > 3).sum()) for d in nearest)
    total = sum(map(len,nearest))
    false_positives = {(int(px-x),int(py-y)) for points_, distances_ in zip(points,nearest)
                       for (px,py),d in zip(points_,distances_) if d > 3}
    negatives = np.count_nonzero(distance > 3)
    return {"total":len(candidates),"matching":len(matching),
            "other_responses":len(candidates)-len(matching),
            "candidate_point_precision":1-outside/total if total else None,
            "candidate_point_false_discovery_fraction":outside/total if total else None,
            "false_positive_rate":len(false_positives)/negatives if negatives else None,
            "path_recall":float(covered.mean()),"path_miss_rate":float(1-covered.mean())}


def refined_hair(cli, name, case, panels):
    reference = CASES["mask-red-flyaway-boundary"]["reference"]
    x,y,w,h = reference["roi"]
    vw,vh = reference["view_size"]
    outline = [{"x":x+a*w/vw,"y":y+b*h/vh} for a,b in reference["outline"]]
    mask = cli.request("hair-outline",("masks","resolve",name),
                       {"definition":{"type":"polygon","points":outline}})["mask"]["id"]
    refined = cli.request("hair-refine",("masks","resolve",name),{"definition":{
        "type":"refine","input":mask,"refinement":{"type":"boundary","profile":"hair","roi":rect(case.roi)}
    }})["mask"]["id"]
    roi = ",".join(map(str,case.roi))
    cli.run("hair-boundary","masks","overlay",refined,"--boundary","--roi",roi,
            "-o",panels/f"{case.name}-r8-boundary.png")
    return refined


def evaluate(binary,engine,version,case,source,clean,path,guard,defect,directory,panels):
    directory.mkdir()
    cli = CLI(binary, directory/"session.orp", os.environ | {
        "OPENRETOUCH_CACHE_MIB":"0","RAYON_NUM_THREADS":"4","OPENRETOUCH_MEMORY_MIB":"3072",
    })
    cli.run("create","project","create")
    imported, = cli.run("import","import","--reference",source)
    ident = imported["short_id"]
    before = native(cli,"before",ident,case.roi,directory/"before.png")
    out = {}
    x,y,w,h = case.roi
    target = add_mask(cli,ident,case.roi)
    protections = [{"mask":add_mask(cli,ident,guard),"mode":"hard","strength":1.0}] if guard else []
    masks = {"target":target,"protections":protections}
    if version == 3:
        context = {"hair":refined_hair(cli,ident,case,panels)} if case.background == "annotated" else {}
        set_ = cli.request("detect",("retouch","hair","detect",ident),
                           {"masks":{"target":target},"min_length":12,"threshold":.013,
                            "limit":36,"roi":rect(case.roi),**context})
        out["detection"] = detector_accuracy(set_,path,case)
        overlay = panels/f"{case.name}-{engine}-detection.png"
        cli.run("overlay","retouch","hair","overlay",set_["id"],"-o",overlay)
    if path is None:
        after = native(cli,"after",ident,case.roi,directory/"after.png")
        out["metrics"] = {"changed_pixels": int(np.count_nonzero(np.any(after != before,axis=2)))}
    else:
        try:
            recipe = {"type": "retouch", "parameters": authored(case, path, version), "masks": masks}
            if engine == "current":
                recipe["parameters"]["mode"] = "strand"
            elif engine == "r17":
                recipe["version"] = 3
            revision = cli.request("repair", ("op", "add", ident, "--parameters"), recipe)
            operation = revision["graph"]["operations"][-1]["id"]
            report = cli.run("report","retouch","report",ident,operation)
            out["repair_issues"] = report.get("repair_issues",[])
            out["hair_quality"] = report.get("hair_quality")
            after = native(cli,"after",ident,case.roi,directory/"after.png")
        except CliError as error:
            out["error"] = error.error
            after = before
        protect = np.zeros((h,w),dtype=bool)
        if guard:
            gx,gy,gw,gh = guard
            protect[gy-y:gy-y+gh,gx-x:gx-x+gw] = True
        out["metrics"] = measurements(clean,before,after,defect,protect,path,case,version)
    out["process"] = {e["phase"]:{k:e[k] for k in ("seconds","peak_rss_bytes")}
                      for e in cli.events if e["phase"] in {"before","detect","after","report"}}
    return out,before,after


def sheet(case, columns, output):
    w,h = case.roi[2:]
    board = Image.new("RGB",(len(columns)*(w+3),h+28),"#242424")
    draw = ImageDraw.Draw(board)
    for i,(label,pixels) in enumerate(columns):
        x = i*(w+3)
        draw.text((x+4,6),label,fill="white")
        if pixels is not None:
            board.paste(Image.fromarray(np.uint8((pixels.astype(np.uint32)+128)//257)),(x,28))
    board.save(output)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for flag in ("r7","r17","cli","fixtures","output"):
        parser.add_argument("--"+flag,type=Path,required=True)
    parser.add_argument("--fetch",action="store_true")
    parser.add_argument("--case",action="append",choices=[c.name for c in FIXTURES])
    args = parser.parse_args()
    root = args.output.resolve()
    root.mkdir(parents=True)
    binaries = {label:getattr(args,field).resolve(strict=True)
                for label,field in [("r7","r7"),("r17","r17"),("current","cli")]}
    result = {"binaries_sha256":{k:sha(p) for k,p in binaries.items()},"cases":{}}
    sources = CORPUS | ADDITIONAL_SOURCES
    failure = False
    for case in FIXTURES:
        if args.case and case.name not in args.case:
            continue
        record = sources[case.source] if case.source else None
        try:
            source = verify_fixture(args.fixtures,case.source,args.fetch,record) if record else None
        except (FileNotFoundError, subprocess.SubprocessError) as error:
            result["cases"][case.name] = {"status": "missing_fixture", "source": record,
                                          "error": str(error)}
            print(f"{case.name}: {error}", flush=True)
            failure = True
            continue
        case_record = {"source": record,
                       "roi":case.roi,"note":case.hint,"engines":{}}
        with TemporaryDirectory(prefix=case.name+"-",dir=root) as work:
            stage = Path(work)
            prepared,clean,path,guard,defect = inputs(case,source,stage)
            case_record["reference_path"] = path
            case_record["protected_rect"] = guard
            columns = []
            for label,binary in binaries.items():
                version = 1 if label == "r7" else 3
                data,before,after = evaluate(binary,label,version,case,prepared,clean,path,guard,defect,stage/label,root)
                if not columns:
                    columns = [("Native input",before),("Clean reference",clean.astype(np.uint16)*257 if clean is not None else None)]
                columns.append((label,after))
                case_record["engines"][label] = data
                if label == "current":
                    np.testing.assert_array_equal(after, columns[-2][1], err_msg=case.name)
                    failure |= bool(data["metrics"].get("protected_changes",0) or
                                    data["metrics"].get("outside_maximum_support_changes",0) or "error" in data)
            ir = root/f"{case.name}-native.png"
            sheet(case,columns,ir)
            case_record["native_sheet"] = {"path":ir.name,"sha256":sha(ir)}
        engines = case_record["engines"]
        current = engines["current"]
        metrics = current["metrics"]
        if case.background == "preserve":
            failure |= current["detection"]["total"] != current["detection"]["unreviewed"] or metrics["changed_pixels"] != 0
        if case.background == "occlusion":
            failure |= not current["repair_issues"] or metrics["changed_pixels"] != 0
        if case.background in ("white", "frame", "curtain"):
            failure |= current["detection"]["path_recall"] < .6
            failure |= metrics["defect_mae_after"] > .4 * metrics["defect_mae_before"]
        if case.background == "frame":
            failure |= metrics["defect_mae_after"] >= engines["r7"]["metrics"]["defect_mae_after"]
        result["cases"][case.name] = case_record
        print(case.name,metrics,flush=True)
    if result["binaries_sha256"] != {label:sha(path) for label,path in binaries.items()}:
        raise RuntimeError("a benchmark executable changed during the run")
    result["passed"] = not failure
    save(root/"results.json",result)
    return failure


if __name__ == "__main__":
    raise SystemExit(main())
