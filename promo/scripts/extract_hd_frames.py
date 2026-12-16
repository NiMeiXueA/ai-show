"""Re-cut the pet's animation frames at 3x resolution for the promo video.

The pack's own frames are 240x228 (sized for the desktop pet). The raw sheets they were cut from are
1536x1024, so we reuse desktop-pet-maker's keying/slicing code with a 3x canvas and write the result
into promo/assets/pet/ - the pet pack itself is left untouched.
"""
import json
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
PACK = ROOT / "pet-packs" / "korean-bbq-helper"
OUT = ROOT / "promo" / "assets" / "pet"
sys.path.insert(0, str(ROOT / "skills" / "desktop-pet-maker" / "scripts"))

import numpy as np  # noqa: E402
from PIL import Image  # noqa: E402
import petgen as pg  # noqa: E402

SCALE = 3
pg.CANVAS_W, pg.CANVAS_H, pg.STAND_H = 240 * SCALE, 228 * SCALE, 182 * SCALE


def main():
    raw = {}
    for k in pg.generated_keys():
        p = PACK / "sheets" / f"{k}.png"
        if p.exists():
            raw[k] = pg.split_frames(pg.key_out(Image.open(p)), pg.ACTIONS[k]["frames"])
    idle_h = float(np.median([f[3] - f[2] for f in raw["idle"]]))
    g = pg.STAND_H / idle_h
    manifest = {"canvas": [pg.CANVAS_W, pg.CANVAS_H], "actions": {}}
    for a in pg.CATALOG["actions"]:
        k = a["key"]
        src = a.get("from", k)
        if not raw.get(src):
            continue
        fr, sa = raw[src], pg.ACTIONS[src]
        heights = [f[3] - f[2] for f in fr]
        if sa.get("upright"):
            want = pg.STAND_H / float(np.median(heights))
        elif sa.get("tallest"):
            want = pg.STAND_H * float(sa["tallest"]) / float(max(heights))
        else:
            want = g
        imgs = pg.place(fr, pg.fit_scale(fr, want), mirror=a.get("mirror", False))
        d = OUT / k
        d.mkdir(parents=True, exist_ok=True)
        for old in d.glob("*.png"):
            old.unlink()
        for i, im in enumerate(imgs):
            im.save(d / f"{i:02d}.png")
        manifest["actions"][k] = {"label": a["label"], "fps": sa["fps"], "n": len(imgs)}
        print(f"{k:18s} {len(imgs)} frames")
    (OUT / "manifest.json").write_text(json.dumps(manifest, ensure_ascii=False, indent=1), encoding="utf-8")
    (OUT / "manifest.js").write_text("window.PET_MANIFEST = " + json.dumps(manifest, ensure_ascii=False) + ";\n",
                                     encoding="utf-8")
    print(f"{len(manifest['actions'])} actions -> {OUT}")


if __name__ == "__main__":
    main()
