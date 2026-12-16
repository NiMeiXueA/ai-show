"""Tile stills into 2x2 contact sheets with timestamps: python scripts/contact.py out/stills/*.png"""
import sys
from pathlib import Path
from PIL import Image, ImageDraw
files = sorted(sys.argv[1:])
out = Path('out/sheets'); out.mkdir(parents=True, exist_ok=True)
for old in out.glob('*.png'): old.unlink()
for n in range(0, len(files), 4):
    grp = files[n:n + 4]
    sheet = Image.new('RGB', (1920 + 8, 1080 + 8), (255, 0, 255))
    for i, f in enumerate(grp):
        im = Image.open(f).convert('RGB').resize((960, 540), Image.LANCZOS)
        x, y = (i % 2) * 968, (i // 2) * 548
        sheet.paste(im, (x, y))
        d = ImageDraw.Draw(sheet)
        d.rectangle([x, y, x + 90, y + 22], fill=(0, 0, 0))
        d.text((x + 6, y + 5), Path(f).stem, fill=(255, 255, 0))
    p = out / f'sheet{n // 4:02d}.png'
    sheet.save(p)
    print(p)
